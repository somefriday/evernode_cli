"""Wallet-profile state and root-only seed recovery helpers."""

import getpass
import json
import os
import re
import signal
import sys
import textwrap
import time

from . import configuration, process, scripts, storage, ui

ADDRESS_PATTERN = re.compile(r"^-?[0-9]+:[0-9a-fA-F]{64}$")


def validate_wallet_profile(profile, *, validator_type="depool"):
    if not isinstance(profile, dict) or set(profile) != {
        "mode",
        "custodians",
        "required_signatures",
        "wallet_address",
        "depool_address",
    }:
        raise process.OperationError("Invalid wallet profile")
    if profile["mode"] not in ("new", "import"):
        raise process.OperationError("Invalid wallet mode")
    if type(profile["custodians"]) is not int or not 1 <= profile["custodians"] <= 31:
        raise process.OperationError("Custodian count must be between 1 and 31")
    if (
        type(profile["required_signatures"]) is not int
        or not 1 <= profile["required_signatures"] <= profile["custodians"]
    ):
        raise process.OperationError(
            "Required signatures must be between 1 and the custodian count"
        )
    for key in ("wallet_address", "depool_address"):
        value = profile[key]
        if value is not None and (
            not isinstance(value, str) or not ADDRESS_PATTERN.fullmatch(value)
        ):
            raise process.OperationError(f"Invalid {key.replace('_', ' ')}")
    # Neither a solo nor a nominator validator has a DePool, so an import of
    # one is complete with just its Safe; requiring a DePool address would
    # make those modes unreachable, and accepting one would describe a
    # contract they never use. A nominator's own contract is not a DePool and
    # is derived rather than supplied.
    if validator_type != "depool" and profile["depool_address"] is not None:
        raise process.OperationError(
            f"A {validator_type} validator has no DePool address"
        )
    if profile["mode"] == "import":
        if profile["wallet_address"] is None:
            raise process.OperationError(
                "An imported validator requires its existing wallet address"
            )
        if validator_type == "depool" and profile["depool_address"] is None:
            raise process.OperationError(
                "An imported validator requires expected wallet and DePool addresses"
            )
    return profile


def node_wallet_profile(config):
    """Validate a saved profile against what this node's type requires."""
    # The type first: it refuses a node node setup has not given a role yet.
    kind = configuration.validator_type(config)
    return validate_wallet_profile(config.get("wallet"), validator_type=kind)


def seed_directory(store, config):
    return store.node_directory(config["name"]) / "keys" / ("MSKeys_" + config["name"])


def ensure_unassigned(store, config, wallet_address=None, depool_address=None):
    """Reject accidentally attaching one wallet/DePool to two local nodes."""
    wanted = {value.lower() for value in (wallet_address, depool_address) if value}
    if not wanted:
        return
    for name in store.list_node_names():
        if name == config["name"]:
            continue
        profile = store.load_node_config(name).get("wallet")
        if not isinstance(profile, dict):
            continue
        assigned = {
            value.lower()
            for value in (profile.get("wallet_address"), profile.get("depool_address"))
            if isinstance(value, str)
        }
        if wanted & assigned:
            raise process.OperationError(
                "Wallet or DePool address is already assigned to managed node " + name
            )


def ensure_owner_is_external(store, config, owner):
    """Refuse an owner wallet that this server already controls.

    The point of nominator staking is that the key able to withdraw the
    principal is not on the validator. An owner address that is one of this
    host's managed wallets would silently give that back.
    """
    wanted = str(owner).lower()
    for name in store.list_node_names():
        saved = store.load_node_config(name)
        profile = saved.get("wallet")
        if not isinstance(profile, dict):
            continue
        for key in ("wallet_address", "depool_address"):
            value = profile.get(key)
            if value and value.lower() == wanted:
                raise process.OperationError(
                    f"{owner} is managed by node {name} on this server, so "
                    "its key is here too. A nominator owner has to be a cold "
                    "wallet this host does not hold."
                )
        held = (saved.get("settings") or {}).get("NOMINATOR_ADDR")
        if held and held.lower() == wanted:
            raise process.OperationError(
                f"{owner} is node {name}'s nominator contract, not a wallet "
                "that can own one"
            )


def read_import_seeds(custodians):
    """Ask for each custodian's phrase at a hidden terminal prompt, nowhere else."""
    if not sys.stdin.isatty():
        raise process.OperationError(
            "Seed import requires an interactive terminal; seed phrases are never accepted as command arguments"
        )
    return [
        getpass.getpass(f"Seed phrase {index}/{custodians}: ")
        for index in range(1, custodians + 1)
    ]


def import_seeds_stored(store, config):
    return (seed_directory(store, config) / f"{config['name']}_seed_1.txt").is_file()


def store_import_seeds(store, config, phrases, *, replace=False):
    """Write phrases only to the files read by Msig-prep.sh, mode 0600."""
    profile = node_wallet_profile(config)
    if len(phrases) != profile["custodians"]:
        raise process.OperationError("Seed phrase count does not match custodian count")
    # Every phrase is checked before any file is written, so a refused one
    # leaves the stored set as it was.
    for phrase in phrases:
        if (
            not isinstance(phrase, str)
            or "\n" in phrase
            or "\r" in phrase
            or len(phrase.split()) < 12
        ):
            raise process.OperationError(
                "Each seed phrase must be a single mnemonic phrase"
            )
    directory = seed_directory(store, config)
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    storage.validate_private_path(directory)
    targets = [
        directory / f"{config['name']}_seed_{index}.txt"
        for index in range(1, len(phrases) + 1)
    ]
    if not replace and any(target.exists() for target in targets):
        raise process.OperationError(
            "Seed files already exist; refusing to replace an imported wallet"
        )
    for target, phrase in zip(targets, phrases):
        if target.exists():
            target.unlink()
        descriptor = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "w") as output:
            output.write(phrase.strip() + "\n")
            output.flush()
            os.fsync(output.fileno())
        storage.validate_private_path(target)


def _public_key_summary(directory, name):
    values = []
    for path in sorted(directory.glob(name + "_*.keys.json")):
        storage.validate_private_path(path)
        try:
            content = json.loads(path.read_text())
        except ValueError:
            continue
        if isinstance(content, dict):
            public = content.get("public") or content.get("public_key")
            if isinstance(public, str):
                values.append(public)
    return values


def _check_new_wallet_files(keys, name, custodians):
    """Catch stale root files before presenting an address to fund."""
    generated = keys / f"MSKeys_{name}"
    for path in (generated, generated / f"{name}.addr"):
        if not path.exists():
            raise process.OperationError(f"Missing prepared wallet file: {path.name}")
        storage.validate_private_path(path)
    root_address = (keys / f"{name}.addr").read_text().strip()
    generated_address = (generated / f"{name}.addr").read_text().strip()
    if root_address.lower() != generated_address.lower():
        raise process.OperationError(
            "Prepared wallet address differs from the root address file"
        )
    for index in range(1, custodians + 1):
        filename = f"{name}_{index}.keys.json"
        root_key = keys / filename
        generated_key = generated / filename
        for path in (root_key, generated_key):
            if not path.is_file():
                raise process.OperationError(f"Missing prepared wallet key {index}")
            storage.validate_private_path(path)
        try:
            same_key = json.loads(root_key.read_text()) == json.loads(
                generated_key.read_text()
            )
        except ValueError as exc:
            raise process.OperationError(
                f"Invalid prepared wallet key {index}"
            ) from exc
        if not same_key:
            raise process.OperationError(
                f"Prepared wallet key {index} differs from the root key file"
            )


def prepare_wallet(store, config, *, imported=False):
    """Use the reference generator and return only non-secret wallet facts."""
    profile = node_wallet_profile(config)
    if imported:
        directory = seed_directory(store, config)
        if not directory.is_dir():
            raise process.OperationError("Missing imported seed file 1")
        storage.validate_private_path(directory)
        for index in range(1, profile["custodians"] + 1):
            seed = directory / f"{config['name']}_seed_{index}.txt"
            if not seed.is_file():
                raise process.OperationError(f"Missing imported seed file {index}")
            storage.validate_private_path(seed)
    scripts.execute_validator_script(
        store,
        config,
        "Msig-prep.sh",
        "--",
        "Safe",
        str(profile["custodians"]),
        str(wallet_workchain(config)),
        timeout=300,
        sensitive=True,
    )
    keys = store.node_directory(config["name"]) / "keys"
    address_file = keys / (config["name"] + ".addr")
    storage.validate_private_path(address_file)
    address = address_file.read_text().strip()
    if not ADDRESS_PATTERN.fullmatch(address):
        raise process.OperationError(
            "Msig-prep.sh did not create a valid wallet address"
        )
    if not imported:
        _check_new_wallet_files(keys, config["name"], profile["custodians"])
    if (
        not imported
        and profile["wallet_address"]
        and address.lower() != profile["wallet_address"].lower()
    ):
        raise process.OperationError(
            "Recovered wallet address does not match the supplied address"
        )
    if imported:
        address = profile["wallet_address"]
        key_directory = seed_directory(store, config)
    else:
        key_directory = keys
    ensure_unassigned(store, config, address, profile["depool_address"])
    return {
        "address": address,
        "public_keys": _public_key_summary(key_directory, config["name"]),
        "key_directory": str(key_directory),
    }


def _safe_mismatch(profile, local_public_keys, observed):
    """Why the Safe read on chain is not the one this node's profile and keys
    describe, or None when it is."""
    expected = (profile["custodians"], profile["required_signatures"])
    found = (observed["custodians"], observed["required_signatures"])
    if found != expected:
        return (
            f"it has {found[0]} custodians and needs {found[1]} signatures, not the "
            f"{expected[0]} and {expected[1]} this node was set up with"
        )
    try:
        local = {int(key.removeprefix("0x"), 16) for key in local_public_keys}
        remote = {int(key.removeprefix("0x"), 16) for key in observed["public_keys"]}
    except (KeyError, TypeError, ValueError):
        return "its custodian keys could not be compared with this node's"
    if len(local) != profile["custodians"] or local != remote:
        return "its custodian keys are not this node's keys"
    return None


def _check_imported_wallet(profile, local_public_keys, observed):
    reason = _safe_mismatch(profile, local_public_keys, observed)
    if reason:
        raise process.OperationError(f"The imported Safe does not match: {reason}")


def _deploy_once(store, config, address, deploy):
    """Run a deploy script unless the account is active already.

    A deploy whose wait ran out, or whose session dropped, may have landed:
    running the command again finds the contract, and the caller checks it,
    instead of failing in the script, which refuses an active account. An
    account that cannot be read is deployed as before, and the script's own
    check decides.
    """
    if scripts.read_account_status(store, config, address) == "Active":
        return
    try:
        deploy()
    except process.OperationError:
        # An earlier run's message can land between the read above and the
        # script's own, which then refuses an account that is deployed after all.
        if scripts.read_account_status(store, config, address) != "Active":
            raise


def require_own_safe(store, config, profile):
    """A deployed Safe must have this node's custodian keys and threshold: its
    address fixes only the code and the first key, not who else signs."""
    name = config["name"]
    address = profile["wallet_address"]
    try:
        observed = scripts.verify_imported_safe(store, config, address)
    except process.OperationError as exc:
        raise process.OperationError(
            f"The Safe {address} is active, but it could not be read ({exc}). The stage "
            f"stays wallet-created: run evernode wallet deploy -n {name} again to check it; "
            "nothing is deployed twice."
        ) from None
    reason = _safe_mismatch(
        profile, _public_key_summary(store.node_directory(name) / "keys", name), observed
    )
    if reason:
        raise process.OperationError(
            f"The Safe {address} is active, but {reason}. The stage stays wallet-created; "
            "this node cannot use that Safe."
        )


def _install_imported_wallet_files(store, config, address):
    """Replace provisional script outputs only after on-chain key verification."""
    name = config["name"]
    keys = store.node_directory(name) / "keys"
    source = seed_directory(store, config)
    storage.validate_private_path(keys)
    storage.validate_private_path(source)
    for index in range(1, config["wallet"]["custodians"] + 1):
        path = source / f"{name}_{index}.keys.json"
        storage.validate_private_path(path)
        try:
            keypair = json.loads(path.read_text())
            if not isinstance(keypair, dict) or not all(
                isinstance(keypair.get(field), str) for field in ("public", "secret")
            ):
                raise ValueError("Invalid keypair")
        except ValueError as exc:
            raise process.OperationError(f"Invalid imported keypair {index}") from exc
        storage.write_json_atomically(keys / path.name, keypair)
    storage.write_private_text_atomically(keys / f"{name}.addr", address + "\n")


def wallet_workchain(config):
    """The workchain this node's Safe belongs in.

    A solo validator stakes straight to the elector, which accepts a stake
    only from the masterchain, so its Safe has to live there. A nominator
    validator's Safe instructs a masterchain contract, which refuses any
    other workchain, so it belongs there too. A DePool validator stakes
    through its DePool and keeps the node's own workchain, where fees are
    lower.
    """
    if configuration.validator_type(config) in ("solo", "nominator", "denominator"):
        return -1
    settings = dict(
        configuration.DEFAULT_ENVIRONMENT, **(config.get("settings") or {})
    )
    return settings["NODE_WC"]


def require_validator_type(config, expected, alternative):
    """Keep DePool actions off a solo validator, and the reverse."""
    actual = configuration.validator_type(config)
    if actual not in (expected if isinstance(expected, tuple) else (expected,)):
        raise process.OperationError(
            f"This node is a {actual} validator; use evernode {alternative}"
        )
    return actual


def _require_stage(config, mode, stage):
    profile = node_wallet_profile(config)
    if profile["mode"] != mode:
        raise process.OperationError(
            f"This action is available only for a {mode} wallet setup"
        )
    if config.get("setup_stage", "node-started") != stage:
        raise process.OperationError(f"This action requires setup stage {stage}")
    return profile


def _read_phrase(path):
    storage.validate_private_path(path)
    phrase = path.read_text().strip()
    if "\n" in phrase or "\r" in phrase or len(phrase.split()) < 12:
        raise process.OperationError(f"Invalid seed phrase file: {path.name}")
    return phrase


def _new_wallet_phrases(store, config, custodians):
    directory = seed_directory(store, config)
    storage.validate_private_path(directory)
    return [
        _read_phrase(directory / f"{config['name']}_seed_{index}.txt")
        for index in range(1, custodians + 1)
    ]


def _depool_seed(store, config):
    path = (
        store.node_directory(config["name"])
        / "keys"
        / ("DPKeys_" + config["name"])
        / "depool_seed.txt"
    )
    return _read_phrase(path)


def wallet_create(store, config):
    profile = _require_stage(config, "new", "node-started")
    details = prepare_wallet(store, config)
    profile["wallet_address"] = details["address"]
    config["wallet"] = profile
    config["setup_stage"] = "wallet-created"
    return (
        config,
        {
            "stage": config["setup_stage"],
            "wallet": details,
            "next": f"Fund {details['address']}, then run: evernode wallet deploy -n {config['name']}",
        },
        _new_wallet_phrases(store, config, profile["custodians"]),
    )


def enter_import_seeds(store, config, *, replace):
    """Ask for the phrases at wallet recover: a create that was interrupted and
    resumed never asked for them, and a phrase typed blind can be wrong."""
    profile = _require_stage(config, "import", "node-started")
    # An existing Safe's custodians and threshold are the chain's. node setup
    # without a terminal records the defaults, and one phrase is asked for
    # each custodian the Safe really has.
    observed = scripts.verify_imported_safe(store, config, profile["wallet_address"])
    found = (observed["custodians"], observed["required_signatures"])
    if found != (profile["custodians"], profile["required_signatures"]):
        print(
            f"The Safe has {found[0]} custodian(s) and needs {found[1]} signature(s); "
            f"setup recorded {profile['custodians']} and {profile['required_signatures']}. "
            "Using the Safe's.",
            file=sys.stderr,
        )
        profile["custodians"], profile["required_signatures"] = found
        config["wallet"] = profile
    store_import_seeds(
        store, config, read_import_seeds(profile["custodians"]), replace=replace
    )


def wallet_recover(store, config):
    profile = _require_stage(config, "import", "node-started")
    try:
        # A phrase that is no mnemonic at all fails in the generator; one that
        # is valid but not a custodian's fails the comparison with the chain.
        details = prepare_wallet(store, config, imported=True)
        observed = scripts.verify_imported_safe(store, config, profile["wallet_address"])
        _check_imported_wallet(profile, details["public_keys"], observed)
    except process.OperationError as exc:
        raise process.OperationError(
            f"{exc}\nIf a phrase was mistyped, type them again: evernode wallet "
            f"recover -n {config['name']} --replace-seeds"
        ) from None
    _install_imported_wallet_files(store, config, profile["wallet_address"])
    config["setup_stage"] = "wallet-recovered"
    return config, {
        "stage": config["setup_stage"],
        "wallet": details,
        "next": f"Run: evernode wallet verify -n {config['name']}",
    }


def wallet_deploy(store, config):
    profile = _require_stage(config, "new", "wallet-created")
    _deploy_once(
        store,
        config,
        profile["wallet_address"],
        lambda: scripts.execute_validator_script(
            store,
            config,
            "Msig_deploy.sh",
            "--",
            "Safe",
            str(profile["custodians"]),
            str(profile["required_signatures"]),
            timeout=600,
            sensitive=True,
        ),
    )
    scripts.wait_for_active_account(
        store, config, profile["wallet_address"], "Safe wallet"
    )
    require_own_safe(store, config, profile)
    config["setup_stage"] = "wallet-deployed"
    return config, {
        "stage": config["setup_stage"],
        "next": next_setup_command(config) or "",
    }


def wallet_verify(store, config):
    profile = _require_stage(config, "import", "wallet-recovered")
    observed = scripts.verify_imported_safe(store, config, profile["wallet_address"])
    local_public_keys = _public_key_summary(
        store.node_directory(config["name"]) / "keys", config["name"]
    )
    _check_imported_wallet(profile, local_public_keys, observed)
    if configuration.validator_type(config) == "denominator":
        # Its pools are derived from this Safe and checked by denominator verify.
        config["setup_stage"] = "imported"
        return config, {
            "stage": config["setup_stage"],
            "wallet": observed,
            "next": f"Run: evernode denominator prepare -n {config['name']}",
        }
    if configuration.validator_type(config) in ("solo", "nominator"):
        # Nothing this CLI manages links these modes to a second contract that
        # verifying the wallet could check: a solo validator stakes from the
        # Safe itself, and a nominator validator's contract is derived from it
        # and checked by 'nominator verify'. So the import ends here.
        config["setup_stage"] = "imported"
        nominator = configuration.validator_type(config) == "nominator"
        return config, {
            "stage": config["setup_stage"],
            "wallet": observed,
            "next": (
                f"Run: evernode nominator prepare -n {config['name']}"
                if nominator
                else f"Run: evernode stake status -n {config['name']} to see what "
                "the elector still holds for this wallet, then evernode stake set"
            ),
        }
    config["setup_stage"] = "wallet-verified"
    return config, {
        "stage": config["setup_stage"],
        "wallet": observed,
        "next": f"Run: evernode depool verify -n {config['name']}",
    }


# wallet send. Before wallet deploy, or wallet recover for an existing Safe,
# the Safe is only an address: there is no contract to sign for.
STAGES_WITHOUT_SAFE = ("preparing", "node-started", "wallet-created")
SEND_ADDRESS = re.compile(r"^(-1|0):[0-9a-f]{64}$")
# Keeps the value in nanotokens inside bash's 64-bit arithmetic.
SEND_MAX_TOKENS = 10**9


def plan_send(config, address, amount):
    """The checks of wallet send that read nothing: a Safe on chain to pay
    from, an address in the masterchain or workchain 0, whole tokens. The
    address comes back in lower case, the form the Safe's pending list holds."""
    profile = node_wallet_profile(config)
    if config.get("setup_stage", "node-started") in STAGES_WITHOUT_SAFE:
        raise process.OperationError(
            "This node's Safe is not on chain yet; run: "
            + (next_setup_command(config) or f"evernode node status -n {config['name']}")
        )
    address = str(address).lower()
    if not SEND_ADDRESS.fullmatch(address):
        raise process.OperationError(
            "The address must be -1: or 0: followed by 64 hex digits"
        )
    if not 1 <= amount <= SEND_MAX_TOKENS:
        raise process.OperationError(
            f"The amount must be whole tokens, from 1 to {SEND_MAX_TOKENS}"
        )
    return {"wallet_address": profile["wallet_address"].lower(), "address": address}


def wallet_send(store, config, *, address, amount, bounce):
    """Send whole tokens from this node's Safe to an address.

    setup_actions._review_send makes every check before the question; the ones
    that read nothing are made again here. The send succeeds once the Safe has
    paid it: whether the address keeps the tokens or bounces them back is not
    read (docs/spec/wallet-operations.md, "Send to an address").

    Once it has started, the send runs to its end. A send stopped in the middle
    can still go out unreported, and running it again then pays twice, so the
    first Ctrl+C only says it goes on and a second one stops it. The program
    runs in its own session, so Ctrl+C reaches only this process, which keeps
    waiting for it.
    """
    plan = plan_send(config, address, amount)
    longest = "3 minutes" if node_wallet_profile(config)["required_signatures"] == 1 else "6 minutes"
    presses = []

    def keep_sending(_signum, _frame):
        presses.append(_signum)
        if len(presses) == 1:
            print(
                f"The send has started and finishes within {longest}; "
                "press Ctrl+C again to stop it anyway.",
                file=sys.stderr,
                flush=True,
            )
            return
        print(
            "Stopped. What the send already handed to the network can still go out: "
            "wait a minute and check the Safe in an explorer before sending again.",
            file=sys.stderr,
            flush=True,
        )
        raise KeyboardInterrupt

    previous = signal.signal(signal.SIGINT, keep_sending)
    try:
        sent = scripts.send_from_safe(
            store, config, plan["wallet_address"], plan["address"], amount * 10**9, bounce
        )
    finally:
        signal.signal(signal.SIGINT, previous)
    return {
        "wallet_address": plan["wallet_address"],
        "address": plan["address"],
        "tokens": amount,
        "bounce": bounce,
        **sent,
        "note": "The Safe has sent it. An explorer shows whether the address kept "
        "it or it bounced back.",
        "next": next_setup_command(config) or "",
    }


def depool_prepare(store, config):
    require_validator_type(config, "depool", "stake")
    profile = _require_stage(config, "new", "wallet-deployed")
    scripts.execute_validator_script(
        store, config, "DePool-prep.sh", timeout=300, sensitive=True
    )
    address_file = store.node_directory(config["name"]) / "keys" / "depool.addr"
    storage.validate_private_path(address_file)
    address = address_file.read_text().strip()
    if not ADDRESS_PATTERN.fullmatch(address):
        raise process.OperationError(
            "DePool-prep.sh did not create a valid DePool address"
        )
    ensure_unassigned(store, config, profile["wallet_address"], address)
    profile["depool_address"] = address
    config["wallet"] = profile
    config["setup_stage"] = "depool-prepared"
    settings = dict(configuration.DEFAULT_ENVIRONMENT, **(config.get("settings") or {}))
    # DePool_deploy.sh refuses a DePool holding less than this.
    funding = 2 * int(settings["BalanceThresholdT"]) + 5
    return (
        config,
        {
            "stage": config["setup_stage"],
            "depool_address": address,
            "next": (
                f"Fund {address} with at least {funding} tokens, then run: "
                f"evernode depool deploy -n {config['name']}"
            ),
        },
        _depool_seed(store, config),
    )


def depool_deploy(store, config):
    require_validator_type(config, "depool", "stake")
    profile = _require_stage(config, "new", "depool-prepared")

    def deploy():
        require_previous_validator_set(config)
        scripts.execute_validator_script(
            store, config, "DePool_deploy.sh", timeout=600, sensitive=True
        )

    _deploy_once(store, config, profile["depool_address"], deploy)
    scripts.wait_for_active_account(
        store, config, profile["depool_address"], "DePool"
    )
    require_constructed_depool(store, config, profile)
    config["setup_stage"] = "depool-deployed"
    return config, {
        "stage": config["setup_stage"],
        "next": f"Run: evernode depool stake-initial -n {config['name']}",
    }


def require_previous_validator_set(config):
    """Refuse a DePool deploy on a network that has had no validator-set switch yet.

    The DePool's constructor reads config param 32, the previous validator set, which a new network has
    only after its first switch. Deployed before that, the constructor fails while the account still
    becomes active: a DePool that can never work, and the tokens sent to deploy it lost with it."""
    from . import nodes  # nodes reaches the console; imported here, where it is needed

    if not nodes.has_chain_parameter(config, 32):
        raise process.OperationError(
            "This network has had no validator-set switch yet, so it has no config param 32, which the "
            "DePool's constructor reads: deployed now, the DePool would be active and never work. Nothing "
            "was sent. Deploy it after the network's first validator-set switch"
        )


def require_constructed_depool(store, config, profile):
    """An active account is not yet a working DePool: a deploy whose constructor
    fails still activates it (on a new network the constructor needs p32, which
    exists only after the first validator-set switch). The DePool is set up only
    once it names this node's Safe as its validator wallet; until then the stage
    stays depool-prepared. An active account cannot be deployed again, so a
    DePool that answers with another wallet is reported as needing a new one,
    rather than reporting success and leaving the stake that follows to fail.
    One that does not answer is only reported: running the command again
    checks it again."""
    address = profile["depool_address"]
    try:
        found = scripts.verify_imported_depool(store, config, address)["validator_wallet"]
    except process.OperationError as exc:
        raise process.OperationError(
            f"The DePool {address} is active, but it did not answer ({exc}). The stage stays "
            f"depool-prepared: run evernode depool deploy -n {config['name']} again to check it; "
            "nothing is deployed twice. A DePool that never answers may not have been "
            "constructed, and then this node needs a new DePool."
        ) from None
    if found.lower() != profile["wallet_address"].lower():
        raise process.OperationError(
            f"The DePool {address} is active, but its constructor did not complete: its validator "
            f"wallet reads {found}, not this node's Safe {profile['wallet_address']}. The stage stays "
            "depool-prepared. An active account cannot be deployed again, so this node needs a new "
            "DePool. On a new network, deploy DePools only after the first validator-set switch: "
            "the constructor needs p32."
        )


def proxy_alarm(index, proxy, status):
    """The red alarm for a proxy that stops the DePool's stakes: Frozen, or
    without code (Nonexist or Uninit: deleted by the chain, or never deployed)."""
    if status == "Frozen":
        ui.alarm([
            f"PROXY {index} OF THE DEPOOL IS FROZEN:",
            proxy,
            "The DePool can neither send a stake through it nor recover one.",
            "Restore it now: send the proxy the state it had when it froze",
            "(its code and data) with tokens to pay its storage debt. While it",
            "stays frozen, the stake that goes through it is stuck and can be lost.",
            "evernode refuses elections and stakes into the DePool until then.",
        ])
    else:
        header = "IS UNINIT" if status == "Uninit" else "DOES NOT EXIST"
        ui.alarm([
            f"PROXY {index} OF THE DEPOOL {header}:",
            proxy,
            "The chain deleted it, or it was never deployed. It cannot be rebuilt:",
            "only the DePool deploys its proxies, and only while it is deployed.",
            "The stake that goes through it cannot come back from the elector.",
            "evernode refuses elections and stakes into the DePool.",
        ])


def require_live_proxies(store, config):
    """Refuse unless both of the DePool's proxies read as Active (ELECT-8). The
    DePool sends each round's stake to the elector, and recovers it, through
    them, and the elector keeps an answer that bounces off a frozen one. Both
    are read before deciding, so each frozen or missing one gets its alarm; one
    that cannot be read may be frozen."""
    profile = node_wallet_profile(config)
    state = scripts.read_depool_state(
        store, config, profile["depool_address"], profile["wallet_address"]
    )
    proxies = state.get("proxies") or []
    if not proxies:
        raise process.OperationError("The DePool's proxies could not be read; nothing was sent")
    statuses = [scripts.read_account_status(store, config, proxy) for proxy in proxies]
    # Right after the DePool is deployed, its proxies may still be on their way.
    deploying = config.get("setup_stage") == "depool-deployed"
    lost = []
    for index, (proxy, status) in enumerate(zip(proxies, statuses)):
        if status == "Frozen" or (status in ("Nonexist", "Uninit") and not deploying):
            proxy_alarm(index, proxy, status)
            lost.append(
                f"Proxy {index} of {config['name']}'s DePool ({proxy}) "
                + ("is frozen; restore it first" if status == "Frozen"
                   else "is uninit and cannot be rebuilt" if status == "Uninit"
                   else "does not exist and cannot be rebuilt")
            )
    if lost:
        raise process.OperationError("; ".join(lost))
    for index, (proxy, status) in enumerate(zip(proxies, statuses)):
        if status != "Active":
            raise process.OperationError(
                f"Proxy {index} of {config['name']}'s DePool ({proxy}) "
                + ("could not be read" if status is None else f"reads as {status}, not Active")
                + "; nothing was sent. Run the command again once it reads as Active"
            )
    return proxies


def fund_proxies(store, config):
    """Before an operation that reaches the elector through the DePool's
    proxies: refuse a proxy that is frozen, uninit or gone (require_live_proxies),
    then top up each one that holds less than 1.92 tokens once it pays the
    storage it owes at the current prices, from the node's Safe, as each run's
    preparation does before the tick. A top-up that fails is refused only when
    the proxy owes more storage than it holds, since the next message to it
    would freeze it; otherwise the proxy still works and each scheduled run
    tries again."""
    proxies = require_live_proxies(store, config)
    profile = node_wallet_profile(config)
    results = scripts.top_up_proxies(store, config, proxies, profile["wallet_address"])
    for index, entry in enumerate(results):
        what = f"Proxy {index} of {config['name']}'s DePool ({entry['proxy']})"
        if entry.get("top_up") == "done":
            print(f"{what} held less than 1.92 tokens once its storage is paid; "
                  "topped up with 5 tokens plus the storage it owes from the Safe.", file=sys.stderr)
        elif entry.get("top_up") == "failed":
            why = "; ".join(entry.get("errors") or []) or "see the node's validator log"
            left = int(entry.get("balance_nanotokens") or 0) - int(entry.get("owed_nanotokens") or 0)
            if left < 0:
                raise process.OperationError(
                    f"{what} could not be topped up ({why}), and it owes more storage than it "
                    "holds, so the DePool's next message to it would freeze it: nothing else was "
                    "sent. Fund the Safe, or send the proxy tokens that do not bounce, then run "
                    "the command again"
                )
            print(f"Warning: {what} could not be topped up ({why}); it still covers the "
                  "storage it owes, and each scheduled run tries again before the tick.",
                  file=sys.stderr)
    return results


def depool_stake_initial(store, config):
    require_validator_type(config, "depool", "stake")
    assurance = str(config.get("settings", {}).get("ValidatorAssuranceT", 50000))
    if config.get("setup_stage") in OPERATIONAL_STAGES:
        raise process.OperationError(
            "Initial stake can be done once in each round. Use "
            f'"evernode depool stake -n {config["name"]} --amount {assurance}" instead'
        )
    _require_stage(config, "new", "depool-deployed")
    fund_proxies(store, config)
    scripts.execute_validator_script(
        store,
        config,
        "stake_to_depool.sh",
        "ordinary",
        "--",
        "--",
        assurance,
        timeout=600,
        sensitive=True,
        # Setup may be retried; do not transfer the assurance twice.
        variables={"EVERNODE_INITIAL_STAKE": "yes"},
    )
    config["setup_stage"] = "ready-for-elections"
    return config, {
        "stage": config["setup_stage"],
        "next": f"Run: evernode election start -n {config['name']}",
    }


OPERATIONAL_STAGES = ("ready-for-elections", "imported")
# The initial stake is sent at depool-deployed, so what it left behind has to be
# readable, and finishable, there too.
DEPLOYED_STAGES = ("depool-deployed",) + OPERATIONAL_STAGES


def _require_operational_depool(config, stages=OPERATIONAL_STAGES):
    """Stake operations need a deployed or imported DePool, in either mode."""
    profile = node_wallet_profile(config)
    if config.get("setup_stage") not in stages:
        raise process.OperationError(
            "Complete wallet/DePool setup before running DePool stake operations"
        )
    if not profile["depool_address"]:
        raise process.OperationError("This node has no DePool address")
    return profile


def depool_info(store, config):
    """Read the DePool, its rounds and this node's own participant stake."""
    require_validator_type(config, "depool", "stake")
    profile = _require_operational_depool(config, DEPLOYED_STAGES)
    observed = scripts.read_depool_state(
        store, config, profile["depool_address"], profile["wallet_address"]
    )
    return config, {
        "depool_address": profile["depool_address"],
        "wallet_address": profile["wallet_address"],
        **observed,
    }


def depool_stake(store, config, *, amount):
    """Add an ordinary stake to this node's DePool from its own Safe.

    A DePool v3 round pipeline holds four rounds, and a completed round's stake
    is reinvested into the current pooling round rather than the next one being
    elected. One stake tranche therefore funds alternating rounds; funding every
    round needs a second tranche.
    """
    require_validator_type(config, "depool", "stake")
    profile = _require_operational_depool(config)
    if amount < 1:
        raise process.OperationError("Stake amount must be at least one token")
    fund_proxies(store, config)
    scripts.execute_validator_script(
        store,
        config,
        "stake_to_depool.sh",
        "ordinary",
        "--",
        "--",
        str(amount),
        timeout=600,
        sensitive=True,
    )
    return config, {
        "operation": "ordinary",
        "depool_address": profile["depool_address"],
        "requested_tokens": amount,
        "note": "The stake joins the DePool's current pooling round",
    }


def require_confirmable(config, group, transaction_id):
    """What signing one named Safe transaction needs, checked before anything
    is read or asked: the validator type the command is for, a finished
    setup, and an id of digits only."""
    if group == "depool":
        require_validator_type(config, "depool", "stake")
        _require_operational_depool(config, DEPLOYED_STAGES)
    else:
        require_validator_type(config, ("solo", "nominator", "denominator"), "depool")
    if config.get("setup_stage") not in DEPLOYED_STAGES:
        raise process.OperationError(
            "This action needs a finished setup; run: "
            + (next_setup_command(config) or "evernode node status")
        )
    if not re.fullmatch(r"[0-9]{1,30}", str(transaction_id)):
        raise process.OperationError("Transaction id must be a decimal number")


def confirm_wallet_transaction(store, config, transaction_id, check):
    """Add the remaining signatures to one explicitly named Safe transaction.

    A multisig transaction that keeps fewer than its required signatures never
    executes and blocks later operations on that wallet, which is the stuck
    state an interrupted election attempt leaves behind. This is a property of
    the Safe, not of a DePool, so a solo validator reaches the same state and
    resolves it the same way. The reference script refuses to sign a list, so
    the operator names the transaction they reviewed.
    """
    profile = node_wallet_profile(config)
    scripts.execute_validator_script(
        store,
        config,
        "Sign_Trans.sh",
        config["name"],
        str(transaction_id),
        timeout=600,
        sensitive=True,
    )
    return config, {
        "operation": "confirm",
        "wallet_address": profile["wallet_address"],
        "transaction_id": str(transaction_id),
        "next": f"Check: evernode {check} -n {config['name']}",
    }


def depool_confirm(store, config, *, transaction_id):
    require_confirmable(config, "depool", transaction_id)
    return confirm_wallet_transaction(store, config, transaction_id, "depool info")


def stake_confirm(store, config, *, transaction_id):
    """A solo or nominator validator's Safe can hold a half-signed transaction too."""
    require_confirmable(config, "stake", transaction_id)
    check = {"nominator": "nominator info", "denominator": "denominator info"}.get(
        configuration.validator_type(config), "stake status"
    )
    return confirm_wallet_transaction(store, config, transaction_id, check)


def depool_withdraw(store, config, *, amount=None, withdraw_all=False, cancel=False):
    """Withdraw this node's own ordinary stake, or cancel a pending withdrawal.

    DePool withdrawals are not immediate: the contract releases a stake when
    the round holding it completes, so the Safe balance changes later.
    """
    require_validator_type(config, "depool", "stake")
    profile = _require_operational_depool(config)
    if sum((amount is not None, withdraw_all, cancel)) != 1:
        raise process.OperationError("Choose exactly one of --amount, --all, --cancel")
    if amount is not None and amount < 1:
        raise process.OperationError("Withdrawal amount must be at least one token")
    # No proxy check, even while one is frozen (ELECT-8): a withdrawal only
    # records a request in the DePool, which pays it from its own rounds, and no
    # message passes a proxy. It is paid when its round completes, which needs
    # the ticks to run again, so nothing arrives until the proxy is restored.
    if withdraw_all:
        operation, extra = "WD-all", ()
    elif cancel:
        operation, extra = "cancelWithdrawal", ()
    else:
        operation, extra = "WD-part", (str(amount),)
    scripts.execute_validator_script(
        store,
        config,
        "stake_to_depool.sh",
        operation,
        "--",
        "--",
        *extra,
        timeout=600,
        sensitive=True,
    )
    return config, {
        "operation": operation,
        "depool_address": profile["depool_address"],
        "requested_tokens": amount,
        "note": (
            "Reinvestment resumed for the next round"
            if cancel
            else "The DePool releases a withdrawn stake when its round completes; "
            "check evernode depool info for the pending withdrawValue"
        ),
    }


def depool_replenish(store, config, *, amount):
    """Top up the DePool's own operating balance from this node's Safe."""
    require_validator_type(config, "depool", "stake")
    profile = _require_operational_depool(config)
    if amount < 1:
        raise process.OperationError("Replenish amount must be at least one token")
    scripts.execute_validator_script(
        store,
        config,
        "stake_to_depool.sh",
        "replenish",
        "--",
        "--",
        str(amount),
        timeout=600,
        sensitive=True,
    )
    return config, {
        "operation": "replenish",
        "depool_address": profile["depool_address"],
        "requested_tokens": amount,
    }


def depool_verify(store, config):
    require_validator_type(config, "depool", "stake")
    profile = _require_stage(config, "import", "wallet-verified")
    observed = scripts.verify_imported_depool(store, config, profile["depool_address"])
    if observed["validator_wallet"].lower() != profile["wallet_address"].lower():
        raise process.OperationError(
            "Imported DePool is linked to a different validator wallet"
        )
    storage.write_private_text_atomically(
        store.node_directory(config["name"]) / "keys" / "depool.addr",
        profile["depool_address"] + "\n",
    )
    config["setup_stage"] = "imported"
    return config, {
        "stage": config["setup_stage"],
        "depool_address": profile["depool_address"],
        "next": f"Run: evernode election start -n {config['name']} when the former node is fenced",
    }



# depool terminate. The DePool's own way to close (DePool.sol terminator): no new stakes, every bid
# refused, each stake back to its owner as its round completes, and once every round is empty the
# next tick makes it self-destruct to the Safe.
TERMINATE_WARNING = (
    "Terminating closes the DePool for good: it takes no new stakes and refuses every bid. Each "
    "stake goes back to its owner as its round completes, which needs ticks while elections are "
    "open, once the stake's hold time has passed. Once every round is empty the DePool deletes "
    "itself and sends what it has left to the Safe. This cannot be undone. Inform your participants "
    "first."
)
# DePoolRounds.sol RoundStep, by number.
ROUND_STEPS = (
    "pre-pooling", "pooling", "waiting for the validator's request", "waiting for the elector to accept the stake",
    "waiting for validation to start", "waiting to learn whether it was elected", "waiting for the unfreeze",
    "waiting for the reward", "completing", "completed",
)
TERMINATE_WAIT, TERMINATE_POLL = 120, 5
# A tick can move a closed DePool only once elections are open and the stake's hold time has
# passed (DePool.sol updateRounds, updateRound2); the DePool adds a minute to the hold time.
TERMINATE_MARGIN = 120
# How soon to tick again while the rounds are moving.
TERMINATE_AGAIN = 120


def _terminate_profile(config):
    """A deployed or imported DePool whose node bids no more."""
    from . import elections  # elections imports this module

    require_validator_type(config, "depool", "stake")
    profile = _require_operational_depool(config, DEPLOYED_STAGES)
    if elections.schedule_can_bid(config):
        raise process.OperationError(
            f"{config['name']}'s elections are on: run evernode election stop -n {config['name']} "
            "first. A run would still bid through the DePool, which a closed DePool refuses"
        )
    return profile


def _depool_or_gone(store, config, profile):
    """The DePool's state, or None once its account is gone."""
    try:
        return scripts.read_depool_state(store, config, profile["depool_address"], profile["wallet_address"])
    except process.OperationError:
        if scripts.read_account_status(store, config, profile["depool_address"]) == "Nonexist":
            return None
        raise


def require_open_depool(store, config):
    """Refuse a DePool that is closed or gone (depool terminate). It refuses every bid, so an
    election schedule for it could only fail, run after run."""
    profile = node_wallet_profile(config)
    name = config["name"]
    state = _depool_or_gone(store, config, profile)
    if state is None:
        raise process.OperationError(
            f"{name}'s DePool is gone: it was terminated, and nothing can be staked through it. "
            f"To start over, run evernode wallet drop -n {name}"
        )
    if state.get("pool_closed"):
        raise process.OperationError(
            f"{name}'s DePool is closed and refuses every bid. Run evernode depool terminate -n {name} "
            f"until it is gone; then, to start over, evernode wallet drop -n {name}"
        )


def _rounds_holding(state):
    """The DePool's rounds that still hold a stake, each with what it waits for."""
    held = []
    for item in state.get("rounds") or []:
        stake = int(str(item.get("stake") or 0), 0)
        step = int(str(item.get("step") or 0), 0)
        # A completed round has paid its stake out.
        if not stake or step == len(ROUND_STEPS) - 1:
            continue
        held.append({
            "round": str(item.get("id")),
            "step": ROUND_STEPS[step] if 0 <= step < len(ROUND_STEPS) else str(step),
            "stake_nanotokens": str(stake),
        })
    return held


# The DePool asks a round's stake back a minute after its own estimate of the hold time, which it
# counts from the new set's start (DePool.sol updateRound2). The elector counts the hold time from
# the block in which it sees the new set, and that block can come later. Asked in between, the
# elector answers that it owes nothing, and the DePool takes that for a fine and counts the stake
# as lost (onFailToRecoverStake). A tick starts that request, and so does the close, which makes
# the DePool tick itself.
ASKED_BACK = (4, 6)  # waiting for validation to start, waiting for the unfreeze


def _require_released(store, config, state):
    """Refuse while the elector still holds the stake of a round of this DePool that has ended."""
    from . import nodes  # as in next_terminate_run

    def number(value):
        return int(str(value or 0), 0)

    def stamp(at):
        return time.strftime("%Y-%m-%d %H:%M:%SZ", time.gmtime(at))

    held = {item["id"]: item["unfreeze_at"] for item in scripts.read_elector_past_elections(store, config)}
    starts = nodes.validator_set_starts(config)
    # A round of the current or the next set has not ended: the DePool does not ask for it yet.
    running = {starts.get("current"), starts.get("next")}
    ended = [
        number(item.get("supposedElectedAt")) for item in state.get("rounds") or []
        if number(item.get("step")) in ASKED_BACK and not number(item.get("completionReason"))
    ]
    ended = [elected for elected in ended if elected in held and elected not in running]
    if not ended:
        return
    last = max(ended, key=held.get)
    name = config["name"]
    raise process.OperationError(
        f"Nothing is sent to {name}'s DePool now: the elector holds the stake of the round that started "
        f"{stamp(last)} until {stamp(held[last])}. A tick before the elector releases it can make the DePool "
        f"count that stake as lost. Run evernode depool terminate -n {name} again at "
        f"{stamp(max(held[last], time.time()) + TERMINATE_MARGIN)}"
    )


def _depool_key(store, config):
    return store.node_directory(config["name"]) / "keys" / "depool.keys.json"


def _require_depool_key(store, config):
    """Only the DePool's deployment key may close it: a DePool depool prepare made has it here."""
    if not _depool_key(store, config).is_file():
        raise process.OperationError(
            f"{config['name']} holds no key for its DePool: an imported DePool's key stays with its "
            "owner. Close it with that key, calling terminator as the DePool's README shows, then run "
            "this command again to move it along"
        )


def review_depool_terminate(store, config):
    """Before the question: refuse what cannot run, print the DePool and, for an open one, the red
    warning. Returns the question, or None for a DePool that is gone, which needs nothing."""
    profile = _terminate_profile(config)
    name, address = config["name"], profile["depool_address"]
    state = _depool_or_gone(store, config, profile)
    if state is None:
        print(f"{name}'s DePool {address} is gone: it returned every stake and sent the rest to the Safe.")
        return None
    closed = bool(state.get("pool_closed"))
    print(f"{name}'s DePool {address}: {'closed' if closed else 'open'}; "
          f"its own balance {state.get('self_balance_tokens') or 'unknown'} tokens.")
    for item in _rounds_holding(state):
        tokens = f"{int(item['stake_nanotokens']) / 1e9:,.9f}".rstrip("0").rstrip(".")
        print(f"  Round {item['round']}: {tokens} tokens, {item['step']}.")
    _require_released(store, config, state)
    if closed:
        return (f"Send {name}'s closed DePool a tick from the Safe, so that its rounds that are due "
                "complete? 1 token goes with it, and the DePool returns the change.")
    _require_depool_key(store, config)
    ui.alarm(textwrap.wrap(TERMINATE_WARNING, 76))
    return "Are you sure you want to terminate depool?"


def _await_closed(store, config, profile):
    deadline = time.monotonic() + TERMINATE_WAIT
    while True:
        state = _depool_or_gone(store, config, profile)
        if state is None or state.get("pool_closed"):
            return state
        if time.monotonic() >= deadline:
            raise process.OperationError(
                f"The terminator call was sent, but the DePool does not read closed after {TERMINATE_WAIT} s. "
                "Run the command again to check: a closed DePool is not called twice"
            )
        time.sleep(TERMINATE_POLL)


def next_terminate_run(config, moved, now=None):
    """When the next tick can move a closed DePool, and whether that is a tick to follow this one
    ("again") or the next window ("window").

    The DePool takes a stake back only after its hold time, and passes a round on only while
    elections are open, so a set's window starts at the later of the two, plus a margin, and lasts
    to the set's end. Inside a window, a run whose tick moved the rounds is followed in 2 minutes:
    a round that completed can then be passed on, or the emptied DePool deleted. Any other run
    waits for the next window."""
    from . import nodes  # nodes reaches the console; imported here, where it is needed

    timing = nodes.fetch_chain_parameter(config, 15)
    current = nodes.fetch_chain_parameter(config, 34)
    since, until = int(current["utime_since"]), int(current["utime_until"])
    held, before = int(timing["stake_held_for"]), int(timing["elections_start_before"])
    length = int(timing["validators_elected_for"])
    now = time.time() if now is None else now
    window = max(until - before, since + held) + TERMINATE_MARGIN
    if now < window:
        return window, "window"
    if moved and now + TERMINATE_AGAIN < until:
        return int(now) + TERMINATE_AGAIN, "again"
    return max(until + length - before, until + held) + TERMINATE_MARGIN, "window"


def depool_terminate(store, config):
    """Under the locks: close the DePool if it is open, top up its proxies, tick it from the Safe,
    and report what its rounds still hold and when the next run can move them. Run again at that
    time, until the DePool is gone."""
    profile = _terminate_profile(config)
    name, address = config["name"], profile["depool_address"]
    # The node's record of it: election start is refused by the chain's reading, and node status
    # names the next step from this.
    closed, ended = dict(config, depool_terminated="closed"), dict(config, depool_terminated="gone")
    gone = {"depool_address": address, "state": "gone",
            "note": "The DePool returned every stake and sent what it had left to the Safe",
            "next": f"To start over: evernode wallet drop -n {name}"}
    state = _depool_or_gone(store, config, profile)
    if state is None:
        return ended, gone
    _require_released(store, config, state)
    result = {"depool_address": address}
    if not state.get("pool_closed"):
        _require_depool_key(store, config)
        scripts.send_depool_terminator(store, config, address)
        result["terminator"] = "sent"
        state = _await_closed(store, config, profile)
        if state is None:
            return ended, {**gone, **result}
    before = _rounds_holding(state)
    try:
        fund_proxies(store, config)
        result["tick"] = scripts.tick_depool(store, config, address, profile["wallet_address"])
    except process.OperationError as exc:
        raise process.OperationError(f"The DePool is closed. {exc}") from None
    state = _depool_or_gone(store, config, profile)
    if state is None:
        return ended, {**gone, **result}
    rounds = _rounds_holding(state)
    moved = "terminator" in result or rounds != before
    at, kind = next_terminate_run(config, moved)
    when = time.strftime("%Y-%m-%d %H:%M:%SZ", time.gmtime(at))
    return closed, {
        **result,
        "state": "closed",
        "rounds": rounds,
        "next": f"Run evernode depool terminate -n {name} again at {when}, "
                + ("in 2 minutes: its rounds moved and can move further now" if kind == "again"
                   else "once elections are open and the stake hold time has passed"),
    }


def next_setup_command(config):
    name = config["name"]
    if not configuration.has_role(config):
        return f"evernode node setup -n {name}"
    if config.get("depool_terminated"):
        # A closed DePool refuses every bid: finishing it, then starting over, is what is left.
        return (f"evernode wallet drop -n {name}" if config["depool_terminated"] == "gone"
                else f"evernode depool terminate -n {name}")
    shared = {
        ("new", "node-started"): f"evernode wallet create -n {name}",
        ("new", "wallet-created"): f"evernode wallet deploy -n {name}",
        ("new", "ready-for-elections"): f"evernode election start -n {name}",
        ("import", "node-started"): f"evernode wallet recover -n {name}",
        ("import", "wallet-recovered"): f"evernode wallet verify -n {name}",
        ("import", "imported"): f"evernode election start -n {name}",
    }
    actions = {
        "depool": {
            ("new", "wallet-deployed"): f"evernode depool prepare -n {name}",
            ("new", "depool-prepared"): f"evernode depool deploy -n {name}",
            ("new", "depool-deployed"): f"evernode depool stake-initial -n {name}",
            ("import", "wallet-verified"): f"evernode depool verify -n {name}",
        },
        # A nominator validator's principal lives in a contract, so the
        # contract has to exist and be checked before a stake means anything.
        "nominator": {
            # The contract's address is derived from this node's Safe, so the
            # Safe comes first and the shared wallet stages apply unchanged.
            # Only once it exists can the contract be prepared.
            ("new", "wallet-deployed"): f"evernode nominator prepare -n {name}",
            ("new", "nominator-prepared"): f"evernode nominator deploy -n {name}",
            ("new", "nominator-deployed"): f"evernode nominator verify -n {name}",
            ("new", "nominator-verified"): f"evernode stake set -n {name} --mode balanced",
            ("import", "imported"): f"evernode nominator prepare -n {name}",
            ("import", "nominator-prepared"): f"evernode nominator deploy -n {name}",
            ("import", "nominator-deployed"): f"evernode nominator verify -n {name}",
            ("import", "nominator-verified"): f"evernode stake set -n {name} --mode balanced",
            ("import", "ready-for-elections"): f"evernode election start -n {name}",
        },
        # A denominator validator's pools are derived from its Safe, then
        # deployed, checked and given the validator's own funds before a bid.
        "denominator": {
            ("new", "wallet-deployed"): f"evernode denominator prepare -n {name}",
            ("new", "denominator-prepared"): f"evernode denominator deploy -n {name}",
            ("new", "denominator-deployed"): f"evernode denominator verify -n {name}",
            ("new", "denominator-verified"): f"evernode denominator deposit -n {name} --amount TOKENS",
            ("import", "imported"): f"evernode denominator prepare -n {name}",
            ("import", "denominator-prepared"): f"evernode denominator deploy -n {name}",
            ("import", "denominator-deployed"): f"evernode denominator verify -n {name}",
            ("import", "denominator-verified"): f"evernode denominator deposit -n {name} --amount TOKENS",
            ("import", "ready-for-elections"): f"evernode election start -n {name}",
        },
        # A solo validator needs a stake on record before it can bid, whether
        # its Safe is new or recovered from phrases; an imported node would
        # otherwise reach elections with no decided amount.
        "solo": {
            ("new", "wallet-deployed"): f"evernode stake set -n {name} --mode balanced",
            ("import", "imported"): f"evernode stake set -n {name} --mode balanced",
            ("import", "ready-for-elections"): f"evernode election start -n {name}",
        },
    }[configuration.validator_type(config)]
    profile = config.get("wallet")
    return (
        {**shared, **actions}.get((profile.get("mode"), config.get("setup_stage")))
        if isinstance(profile, dict)
        else None
    )
