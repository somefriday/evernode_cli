"""Drop a node's pool: evernode forgets it, so that the same node and Safe can make a new one.

Nothing on chain changes. The pool keeps everything it holds, and this node no longer manages,
withdraws or recovers it, so the command first shows what the pool is and holds, warns in red, and
asks. It never deletes a key: the pool's files move into nodes/NAME/dropped/<UTC time>-<type>/,
root-only, beside a record of the pool, so its funds can still be recovered from there. Under the
node's operation and election locks it stops the node's election schedule before it changes
anything: no scheduled run may bid through a pool being forgotten.
"""

import datetime
import json
import os
import shutil
import textwrap

from . import configuration, elections, nominator, process, scripts, storage, ui, wallets

# The setup actions this module answers.
# The setup actions this module answers; denominator.handle_action answers denominator drop itself.
ACTIONS = (("depool", "drop"), ("nominator", "drop"))

# What the warning calls each type's pool.
POOL_NAMES = {"depool": "DePool", "nominator": "nominator contract", "denominator": "denominator pools"}

WARNING = (
    "Dropping the {pool} makes evernode forget {it}. Everything {it} {holds} stays there: your stake, "
    "your stakers' stakes and anything at the elector. This node will no longer manage, withdraw "
    "or recover {it}, and you can lose all of these assets. If you want to do this, first withdraw "
    "the assets and inform your stakers."
)

# The stages at which a node has a DePool evernode made (depool prepare), and can drop it.
DEPOOL_STAGES = ("depool-prepared", "depool-deployed", "ready-for-elections")
# The stages at which a nominator node has a contract recorded (nominator prepare).
NOMINATOR_STAGES = ("nominator-prepared", *nominator.CONTRACT_STAGES)


def question(kind):
    """The question the operator answers before KIND's pool is dropped. --yes skips it, never the warning."""
    return f"Are you sure you want to drop {kind}?"


def warn(store, config, kind):
    """Refuse a node that has no KIND pool to drop; else print what its pool is and holds, then the red
    warning. KIND is the command's group, which the node's validator type must match."""
    facts = {"depool": _depool_facts, "nominator": _nominator_facts, "denominator": _denominator_facts}[kind](store, config)
    for line in facts:
        print(line)
    plural = kind == "denominator"
    text = WARNING.format(pool=POOL_NAMES[kind], it="them" if plural else "it", holds="hold" if plural else "holds")
    ui.alarm(textwrap.wrap(text.replace("Everything them hold", "Everything they hold"), 76))


def _number(value):
    """A getter's integer, answered as a number, a decimal string or a 0x hex string; 0 when absent."""
    if value in (None, ""):
        return 0
    text = str(value)
    return int(text, 16) if text.startswith("0x") else int(text)


def _tokens(nano):
    """Nanotokens in tokens, without trailing zeros."""
    return f"{nano / 1e9:,.9f}".rstrip("0").rstrip(".")


def _require_type(config, kind):
    """Refuse a node whose validator type is not KIND, naming the command for its own pool, if it has one."""
    actual = configuration.validator_type(config)
    if actual != kind:
        hint = f": drop its pool with evernode {actual} drop" if actual in POOL_NAMES else ", which has no pool to drop"
        raise process.OperationError(f"{config['name']} is a {actual} validator{hint}")


def _require_depool(config):
    """The node's DePool profile, if it has a DePool evernode made; else refused."""
    _require_type(config, "depool")
    profile = wallets.node_wallet_profile(config)
    if profile["mode"] != "new":
        raise process.OperationError(
            f"{config['name']}'s DePool was imported (depool verify). evernode drops only a DePool it "
            "made with depool prepare: an imported one has no files here to keep, and this node cannot "
            "make a new one"
        )
    if config.get("setup_stage") not in DEPOOL_STAGES or not profile.get("depool_address"):
        raise process.OperationError(
            f"{config['name']} has no DePool to drop: it is at stage {config.get('setup_stage')}"
        )
    return profile


def _depool_facts(store, config):
    """What the operator reads before the question: the DePool, and what it holds as read now."""
    profile = _require_depool(config)
    address = profile["depool_address"]
    lines = [f"{config['name']}'s DePool: {address}"]
    try:
        state = scripts.read_depool_state(store, config, address, profile["wallet_address"])
    except process.OperationError as exc:
        # A DePool whose constructor failed answers no getter: the main reason to drop one.
        status = _account_status(store, config, address)
        return [*lines, f"  It could not be read ({exc}); its account is {status}."]
    if (state.get("validator_wallet") or "").lower() != profile["wallet_address"].lower():
        lines.append(
            f"  Its validator wallet reads {state.get('validator_wallet')}, not this node's Safe: "
            "it was never constructed."
        )
    rounds = state.get("rounds") or []
    staked = sum(_number(item.get("stake")) for item in rounds)
    participants = max((_number(item.get("participantQty")) for item in rounds), default=0)
    lines += [
        f"  Its own balance: {state.get('self_balance_tokens') or 'unknown'} tokens.",
        f"  Stakes in its rounds: {_tokens(staked)} tokens, from up to {participants} participant(s).",
        f"  This node's own stake in it: {_tokens(_number(state.get('own_total_nanotokens')))} tokens.",
    ]
    return lines


def _account_status(store, config, address):
    try:
        return scripts.read_account_status(store, config, address)
    except process.OperationError:
        return "unreadable too"


def _archive(store, config, kind):
    """A new root-only folder for this drop: nodes/NAME/dropped/<UTC time>-<type>/."""
    dropped = store.node_directory(config["name"]) / "dropped"
    dropped.mkdir(mode=0o700, exist_ok=True)
    storage.validate_private_path(dropped)
    stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    folder = dropped / f"{stamp}-{kind}"
    folder.mkdir(mode=0o700)
    return folder


def _keep(folder, paths):
    """Move each of PATHS that exists into FOLDER: kept, never deleted. Returns the names moved."""
    moved = []
    for path in paths:
        if os.path.lexists(path):
            shutil.move(str(path), str(folder / path.name))
            moved.append(path.name)
    return moved


def _record(folder, record):
    storage.write_private_text_atomically(folder / "record.json", json.dumps(record, indent=2) + "\n")


def drop_depool(store, config):
    """Forget the node's DePool. Its files and a record of it move into the archive, the node's stage
    goes back to wallet-deployed, and depool prepare makes a new DePool, with a new key and address."""
    profile = _require_depool(config)
    name = config["name"]
    elections.disable_node_election_schedule(name)
    keys = store.node_directory(name) / "keys"
    folder = _archive(store, config, "depool")
    # The kit reuses a DePool key it finds: with these moved, depool prepare makes a new one.
    moved = _keep(folder, [
        keys / f"DPKeys_{name}",
        keys / "depool.addr",
        keys / "depool.keys.json",
        keys / "proxy0.addr",
        keys / "proxy1.addr",
        # the deploy message and its log
        *sorted(keys.glob(f"{name}_depool_deploy*")),
    ])
    _record(folder, {
        "dropped_at": datetime.datetime.now(datetime.UTC).isoformat(timespec="seconds"),
        "validator_type": "depool",
        "depool_address": profile["depool_address"],
        "wallet_address": profile["wallet_address"],
        "setup_stage": config.get("setup_stage"),
        "files": moved,
    })
    address = profile["depool_address"]
    profile["depool_address"] = None
    config["wallet"] = profile
    config["setup_stage"] = "wallet-deployed"
    return config, {
        "dropped": "depool",
        "depool_address": address,
        "kept_in": str(folder),
        "stage": config["setup_stage"],
        "next": f"evernode depool prepare -n {name}",
    }


def _require_nominator(config):
    """The node's nominator contract address, if it has one recorded; else refused."""
    _require_type(config, "nominator")
    address = (config.get("settings") or {}).get("NOMINATOR_ADDR")
    if config.get("setup_stage") not in NOMINATOR_STAGES or not address:
        raise process.OperationError(
            f"{config['name']} has no nominator contract to drop: it is at stage {config.get('setup_stage')}"
        )
    return address


def _nominator_facts(store, config):
    """What the operator reads before the question: the contract, its owner, and what it holds as read now."""
    address = _require_nominator(config)
    owner = (config.get("nominator") or {}).get("owner")
    lines = [f"{config['name']}'s nominator contract: {address}", f"  Its owner: {owner or 'unknown'}."]
    try:
        found = nominator.info(store, config)
    except process.OperationError as exc:
        status = _account_status(store, config, address)
        return [*lines, f"  It could not be read ({exc}); its account is {status}."]
    lines += [
        f"  Its state: {found.get('state') or 'unknown'}; its liquid balance: "
        f"{_tokens(_number(found.get('liquid_nanotokens')))} tokens.",
        f"  At the elector to recover: {_tokens(_number(found.get('recoverable_nanotokens')))} tokens; "
        f"stakes there: {json.dumps(found.get('at_elector'))}; open bid: {json.dumps(found.get('open_bid'))}.",
    ]
    return lines


def drop_nominator(store, config):
    """Forget the node's nominator contract. Its prepared files and a record of it move into the archive,
    the contract's settings are cleared from the node and its env.sh, and the stage goes back to where
    nominator prepare runs. The same owner and Safe give the same contract address again."""
    address = _require_nominator(config)
    name = config["name"]
    elections.disable_node_election_schedule(name)
    folder = _archive(store, config, "nominator")
    moved = _keep(folder, [store.node_directory(name) / nominator.WORK_SUBDIRECTORY])
    settings = dict(config.get("settings") or {})
    _record(folder, {
        "dropped_at": datetime.datetime.now(datetime.UTC).isoformat(timespec="seconds"),
        "validator_type": "nominator",
        "nominator_address": address,
        "nominator": config.get("nominator"),
        "settings": {key: settings.get(key) for key in ("NOMINATOR_ADDR", "NOMINATOR_TOOLS_IMAGE", "NOMINATOR_RESERVE")},
        "tools_image": config.get("nominator_tools_image"),
        "setup_stage": config.get("setup_stage"),
        "files": moved,
    })
    cleared = {key: configuration.DEFAULT_ENVIRONMENT[key] for key in ("NOMINATOR_ADDR", "NOMINATOR_TOOLS_IMAGE", "NOMINATOR_RESERVE")}
    config["settings"] = dict(settings, **cleared)
    config.pop("nominator", None)
    config.pop("nominator_tools_image", None)
    configuration.write_node_environment(store.node_directory(name) / "scripts" / "env.sh", cleared)
    mode = wallets.node_wallet_profile(config)["mode"]
    config["setup_stage"] = "wallet-deployed" if mode == "new" else "imported"
    return config, {
        "dropped": "nominator",
        "nominator_address": address,
        "kept_in": str(folder),
        "stage": config["setup_stage"],
        "next": f"evernode nominator prepare -n {name}",
        "note": "With the same owner and Safe, nominator prepare derives the same contract address again",
    }


def _require_denominator(config):
    """The node's recorded pools, if it has any; else refused."""
    from . import denominator  # imports this module for its handler

    _require_type(config, "denominator")
    recorded = denominator.pools(config)
    if config.get("setup_stage") not in (*denominator.STAGES, "ready-for-elections") or not recorded:
        raise process.OperationError(
            f"{config['name']} has no denominator pools to drop: it is at stage {config.get('setup_stage')}"
        )
    return recorded


def _denominator_facts(store, config):
    """What the operator reads before the question: each pool, and what it holds as read now."""
    from . import denominator

    recorded = _require_denominator(config)
    lines = [f"{config['name']}'s denominator pools: " + ", ".join(f"{item['label']} {item['address']}" for item in recorded)]
    try:
        found = denominator.info(store, config)
    except process.OperationError as exc:
        return [*lines, f"  They could not be read ({exc})."]
    for pool in found.get("pools") or []:
        if pool.get("error"):
            lines.append(f"  Pool {pool['pool']}: {pool['error']} (account {pool.get('state')}).")
            continue
        lines.append(
            f"  Pool {pool['pool']}: {pool.get('phase')}; balance {_tokens(_number(pool.get('balance_nanotokens')))} tokens; "
            f"{_number(pool.get('stakers'))} staker(s) with {_tokens(_number(pool.get('stakers_funds_nanotokens')))} tokens; "
            f"validator funds {_tokens(_number(pool.get('validator_funds_nanotokens')))}; "
            f"stake sent {_tokens(_number(pool.get('stake_sent_nanotokens')))}; "
            f"the elector owes {_tokens(_number(pool.get('recoverable_nanotokens')))} tokens."
        )
    return lines


def drop_denominator(store, config):
    """Forget the node's denominator pools. Their prepared files and a record of them move into the archive,
    the pools are cleared from the node's settings and its env.sh, and the stage goes back to where
    denominator prepare runs. The same terms and Safe give the same pool addresses again."""
    from . import denominator

    recorded = _require_denominator(config)
    name = config["name"]
    elections.disable_node_election_schedule(name)
    folder = _archive(store, config, "denominator")
    moved = _keep(folder, [denominator.work_directory(store, config)])
    settings = dict(config.get("settings") or {})
    _record(folder, {
        "dropped_at": datetime.datetime.now(datetime.UTC).isoformat(timespec="seconds"),
        "validator_type": "denominator",
        "pools": recorded,
        "denominator": config.get("denominator"),
        "settings": {key: settings.get(key) for key in configuration.DENOMINATOR_SETTINGS if key in settings},
        "setup_stage": config.get("setup_stage"),
        "files": moved,
    })
    cleared = {key: configuration.DENOMINATOR_SETTINGS[key] for key in ("DENOMINATOR_ADDRS", "DENOMINATOR_TOOLS_IMAGE")}
    config["settings"] = dict(settings, **cleared)
    config.pop("denominator", None)
    configuration.write_node_environment(store.node_directory(name) / "scripts" / "env.sh", cleared)
    mode = wallets.node_wallet_profile(config)["mode"]
    config["setup_stage"] = "wallet-deployed" if mode == "new" else "imported"
    return config, {
        "dropped": "denominator",
        "pools": [{"label": item["label"], "address": item["address"]} for item in recorded],
        "kept_in": str(folder),
        "stage": config["setup_stage"],
        "next": f"evernode denominator prepare -n {name}",
        "note": "With the same terms and Safe, denominator prepare derives the same pool addresses again",
    }
