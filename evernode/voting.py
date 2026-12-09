"""Validator votes on the network configuration: evernode vote COMMAND.

The votes are evernode-vote's, a program built from this repository's vote/
directory. It reaches the chain through a GraphQL endpoint, checks every
proposal and vote against the config contract's rules, dry-runs each message
on the contracts' own code, and follows every vote until the config counts it.
This module only tells it what evernode knows: where a managed node's
validator keys are, and which wallet pays. That description goes through a
pipe, so a seed phrase or an endpoint's project key never shows in the
engine's arguments or environment, and the engine's errors never name the
endpoint. No file holds a seed phrase; a
joined proposal's endpoint is kept in the root-only vote store while it is
open.

Managed nodes vote only through join (vote_schedule.py), which votes in every
round from cron and records each vote. Every payment goes through propose,
which shows the price and asks first.

Without -n or --all this is evernode-vote itself: no root, no node and no
Docker, only an endpoint and the keys named on the command line. The one
exception is an --elector-code folder, bundled or a validator's own, which
compiles in its tools image.

review-elector compiles such a folder, simulates its proposal locally, reads
the current elector (from a managed node's own state through its console with
-n, else through the endpoint), and runs the elector test suite on both.
"""

import base64
import contextlib
import getpass
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from . import arguments, compilers, configuration, docker, elections, process, storage, wallets
from .compilers import func

ENGINE = "evernode-vote"
# The engine release this module speaks to; vote/Cargo.toml has the same version.
ENGINE_VERSION = "0.2.47"
# Set on every engine run: the engine's help then leaves out --net, --lock, --from and
# --secret, which evernode sets itself or refuses (REFUSED_OPTIONS).
ENGINE_WRAPPED = "EVERNODE_VOTE_WRAPPED"
# host setup builds it from the vote/ sources this package carries.
INSTALL = "sudo evernode host setup"
# Commands that read neither the chain nor a key, and those that sign votes.
OFFLINE_COMMANDS = ("burn-key", "mint-wallet")
VOTING_COMMANDS = ("cast", "run", "burn")
# Commands that send to the chain: they name the endpoint when it is the default.
SENDING_COMMANDS = ("propose", *VOTING_COMMANDS)
# Engine options this group sets itself, or keeps off the command line, and its own that are gone.
REFUSED_OPTIONS = {
    "--net": "evernode describes the network itself; run evernode-vote for a net file",
    "--secret": "secrets are never accepted as command arguments",
    "--lock": "evernode names the lock itself: the node's election lock, when a -n node's Safe pays",
    "--from": "pay with -n NAME, from that node's Safe, or --pay-from FILE, which evernode checks",
    "--pay-from-safe": "it is gone: -n NAME pays from that node's Safe",
}
# --elector-code bundled: the elector evernode ships, compiled from vendor/elector. No hash
# is pinned for it: a validator may replace the source.
BUNDLED = "bundled"
ELECTOR_SOURCE = configuration.VENDOR_DIRECTORY / "elector"
REVIEW_ELECTOR = "review-elector"
# Its earlier name, which the voting guide gave validators: still accepted.
EARLIER_NAMES = {"check-elector": REVIEW_ELECTOR}


def handle_vote(args):
    """Run one engine command for evernode vote; return its exit code."""
    args.command = EARLIER_NAMES.get(args.command, args.command)
    for option, reason in REFUSED_OPTIONS.items():
        if any(item == option or item.startswith(option + "=") for item in args.args):
            raise process.OperationError(f"{option}: {reason}")
    # before the option parser, which takes a masterchain address for an option
    payer = wallet_file(args.args, "--pay-from")
    if wallets.ADDRESS_PATTERN.fullmatch(payer):
        raise process.OperationError(
            f"--pay-from {payer}: give the wallet's file, not its address: its type, address and key, as on "
            "the propose page (evernode vote mint-wallet makes one)"
        )
    if args.command in OFFLINE_COMMANDS:
        # They read no chain and no key, so evernode adds no options to them, and
        # mint-wallet's own --name must not be read as evernode's -n.
        return run_engine(find_engine(), args.command, args.args)
    # vote_schedule imports this module, so the import stays inside the call.
    from . import vote_schedule

    if args.command in vote_schedule.COMMANDS:
        options = arguments.build_vote_schedule_parser(args.command).parse_args(args.args)
        return vote_schedule.handle(args, options)
    parser = arguments.build_vote_option_parser()
    options, rest = parser.parse_known_args(args.args)
    if "-h" in rest or "--help" in rest:
        parser.print_help()
        print()
        return run_engine(find_engine(), args.command, ["--help"])
    if args.command in VOTING_COMMANDS and (options.name or options.all):
        raise process.OperationError(managed_vote_refusal(args.command, options, rest))
    if options.pay_from and args.command != "propose":
        raise process.OperationError(
            "--pay-from pays only with propose, which shows the price and asks first. Then "
            "vote for the hash it prints: sudo evernode vote join on a server with managed "
            "nodes, or evernode vote cast --proposal HASH --watch with key files"
        )
    # propose pays from one wallet, named one way: the -n node's Safe, or a wallet file.
    if args.command == "propose" and options.name and options.pay_from:
        raise process.OperationError(
            "Pay from one wallet: -n NAME pays from that node's Safe, --pay-from FILE from "
            "the wallet the file describes; give one of them"
        )
    if args.command == "propose" and not (options.name or options.pay_from) and "--dry-run" not in rest:
        raise process.OperationError(
            "propose pays for the proposal: name the wallet, -n NAME for that node's Safe "
            "or --pay-from FILE (--dry-run pays nothing)"
        )
    paying = args.command == "propose" and bool(options.name or options.pay_from)
    # A relay is a wallet file too: its key spends what carries every vote.
    if any(item == "--relay" or item.startswith("--relay=") for item in rest):
        require_private_wallet(Path(wallet_file(rest, "--relay")))
    if args.command == REVIEW_ELECTOR:
        return review_elector(args, options, rest)
    endpoint = vote_endpoint(options, sends=args.command in SENDING_COMMANDS)
    net = {"endpoint": endpoint, "nodes": []}
    store = None
    if options.name or options.all:
        if os.geteuid() != 0:
            raise process.OperationError(
                "Use sudo evernode vote with -n or --all: managed node keys are root's"
            )
        store = storage.NodeStateStore(args.state_dir)
        names = [options.name] if options.name else store.list_node_names()
        net["nodes"] += managed_key_rings(store, names, skip_missing=options.all)
        require_endpoint_network(store, endpoint, [node["name"] for node in net["nodes"]])
    for kind in ("keyring", "control"):
        # A key ring holds the validator's secret keys, a console file the console's.
        for path in getattr(options, kind):
            require_private_file(Path(path))
        net["nodes"] += [
            {"name": path, kind: str(Path(path).absolute())}
            for path in getattr(options, kind)
        ]
    if args.command in VOTING_COMMANDS and not net["nodes"]:
        raise process.OperationError(
            f"{args.command} signs with validator keys named by file: --keyring FILE or "
            "--control FILE. Managed nodes vote through join"
        )
    engine = find_engine()
    with contextlib.ExitStack() as cleanup:
        rest, _ = compiled_elector_code(rest, cleanup)
        if paying:
            return pay_and_propose(engine, rest, net, store, options)
        code = run_engine(engine, args.command, rest, net)
    if args.command == "status" and code == 0 and os.geteuid() == 0:
        vote_schedule.print_status(args.state_dir)
    return code


def elector_folder(rest):
    """The FunC folder REST's --elector-code names, and how to say it: None for any other value.

    `bundled` is the elector evernode ships; a directory is a folder of the same layout,
    such as a validator's replacement. Anything else, a BOC among them, is the engine's.
    """
    for i, item in enumerate(rest):
        if item.startswith("--elector-code="):
            value = item.split("=", 1)[1]
        elif item == "--elector-code" and i + 1 < len(rest):
            value = rest[i + 1]
        else:
            continue
        if value == BUNDLED:
            return ELECTOR_SOURCE, "bundled elector"
        if Path(value).is_dir():
            return Path(value), f"elector in {value}"
        return None
    return None


# Compiles the elector in its image and prints only the code, in base64. compile.cjs's own line, with
# a code hash, is dropped: the engine prints the hash of the code it is given. The program mounts
# nothing, so it also works with a Docker daemon that does not share this filesystem.
ELECTOR_COMPILE = (
    "node compile.cjs . /tmp/elector.boc > /dev/null && "
    "node -e \"process.stdout.write(require('fs').readFileSync('/tmp/elector.boc').toString('base64'))\""
)


def compiled_elector_code(rest, cleanup):
    """REST with an --elector-code folder replaced by @FILE, the code compiled now, and what it is.

    The folder compiles in its tools image with no pin: the proposal hash is what ties
    code to a vote. The code is written to a temporary directory, which CLEANUP removes
    when the engine has ended. Returns (rest, name): name says what was compiled, and is
    None when REST names no folder.
    """
    found = elector_folder(rest)
    if found is None:
        return rest, None
    folder, name = found
    directory = Path(cleanup.enter_context(tempfile.TemporaryDirectory(prefix="evernode-elector-")))
    tag, _ = func.build_image("elector", folder)
    result = compilers.run(tag, ELECTOR_COMPILE)
    try:
        boc = base64.b64decode(result.stdout.strip(), validate=True)
    except ValueError:
        boc = None
    if not boc:
        raise process.OperationError(f"The {name} did not compile: {result.stdout.strip()[-200:] or 'no output'}")
    (directory / "elector.boc").write_bytes(boc)
    code = f"@{directory / 'elector.boc'}"
    rest = [
        f"--elector-code={code}" if item.startswith("--elector-code=")
        else code if i and rest[i - 1] == "--elector-code" else item
        for i, item in enumerate(rest)
    ]
    return rest, name


def review_elector(args, options, rest):
    """review-elector: a proposal hash against the code an elector folder compiles to, the current elector, and
    what the change does.

    The folder is the bundled elector unless --elector-code names another; a BOC is
    refused, since nothing would tie it to a source. With -n the engine reads the
    current elector and the config from that node's own state, through its console,
    and trusts them as they are: no key and no endpoint are needed. Without -n it
    reads them through the endpoint. The engine then runs its test suite on the
    current elector and on the folder's code, under the network's params.
    """
    if options.all:
        raise process.OperationError("review-elector reads one node: -n NAME, or the endpoint without -n")
    if not any(item == "--elector-code" or item.startswith("--elector-code=") for item in rest):
        rest = ["--elector-code", BUNDLED, *rest]
    if elector_folder(rest) is None:
        raise process.OperationError(
            "review-elector compiles the elector it checks: --elector-code bundled, the default, or a "
            "folder of the same layout. A BOC is refused: nothing would tie it to a source"
        )
    net = {"nodes": []}
    if options.name:
        if options.endpoint is not None:
            raise process.OperationError("review-elector reads the node (-n) or an endpoint (--endpoint), not both")
        if os.geteuid() != 0:
            raise process.OperationError("Use sudo evernode vote review-elector with -n: managed nodes are root's")
        net["nodes"].append(console_node(storage.NodeStateStore(args.state_dir), options.name))
        rest = [*rest, "--node", options.name]
    else:
        net["endpoint"] = vote_endpoint(options)
    engine = find_engine()
    with contextlib.ExitStack() as cleanup:
        rest, source = compiled_elector_code(rest, cleanup)
        return run_engine(engine, REVIEW_ELECTOR, [*rest, "--source", source], net)


def console_node(store, name):
    """The engine's node for reading the chain from a managed node's own state: its console, in its container."""
    container = configuration.node_container_name(store.load_node_config(name))
    obj = docker.inspect_container(container)
    if not obj or obj["State"]["Status"] != "running":
        raise process.OperationError(f"{name}'s container is not running, and review-elector reads the node through it")
    return {"name": name, "exec": ["docker", "exec", container], "console_config": configuration.NODE_CONSOLE_CONFIG}


def managed_vote_refusal(command, options, rest):
    """What to run instead of cast, run or burn with a managed node's keys."""
    nodes = f"-n {options.name}" if options.name else "--all"
    if command == "cast":
        hash_ = next((rest[i + 1] for i, item in enumerate(rest[:-1]) if item == "--proposal"), "HASH")
        return (
            "Managed nodes vote through join, which votes now and in every round "
            f"and records each vote: sudo evernode vote join {nodes} --proposal {hash_}"
        )
    return (
        f"Managed nodes vote through join: propose the change first (sudo evernode vote "
        f"propose -n NAME ..., which pays from that node's Safe, or --pay-from FILE), then "
        f"sudo evernode vote join {nodes} "
        "--proposal HASH with the hash it prints"
    )


def vote_endpoint(options, *, stored=None, sends=False):
    """The GraphQL endpoint: --endpoint, else the one a joined proposal was stored
    with, else mainnet's public endpoint, which a command that sends names first."""
    if os.environ.get("EVERNODE_ENDPOINT"):
        # It named the endpoint once: ignored, it would let another network's votes go to mainnet.
        raise process.OperationError(
            "EVERNODE_ENDPOINT is no longer read: unset it and pass --endpoint URL"
        )
    if options.endpoint is not None and not options.endpoint.strip():
        # A script's unset variable: refused, not read as "use mainnet".
        raise process.OperationError("--endpoint is empty: name the GraphQL endpoint's URL")
    if options.endpoint or stored:
        return options.endpoint or stored
    if sends:
        print(
            f"endpoint: {arguments.DEFAULT_ENDPOINT} (default; --endpoint URL for another network)",
            file=sys.stderr,
        )
    return arguments.DEFAULT_ENDPOINT


def require_endpoint_network(store, endpoint, names):
    """The default endpoint is mainnet's: refuse it for a managed node on another network."""
    if endpoint != arguments.DEFAULT_ENDPOINT:
        return
    for name in names:
        network = store.load_node_config(name)["network"]
        if network != "main":
            raise process.OperationError(
                f"{name} is on {network}, and {endpoint} is mainnet's: "
                "pass its network's endpoint with --endpoint URL"
            )


def managed_key_rings(store, names, *, skip_missing):
    """Managed nodes' key rings, read in place.

    ever-node rewrites node_cfg/config.json in place at every election and
    keeps the mode evernode gave it, so the file on the host always holds the
    current validator keys. --all passes over a removed node and a node that
    has no key ring yet, but not over every node: a join with no key ring to
    vote with is refused.
    """
    if not names:
        raise process.OperationError("No managed nodes. Use evernode node create")
    nodes = []
    for name in names:
        config = store.load_node_config(name)
        # node remove keeps the node's directory, key ring included, but the node no longer validates.
        if skip_missing and config.get("phase") == "removed":
            print(f"{name}: removed; skipped", file=sys.stderr)
            continue
        keyring = store.node_directory(name) / "node_cfg" / "config.json"
        if not keyring.exists():
            if skip_missing:
                print(f"{name}: no key ring yet; skipped", file=sys.stderr)
                continue
            raise process.OperationError(f"{name}: no key ring yet; start its node first")
        storage.validate_private_path(keyring.parent)
        storage.validate_private_path(keyring)
        nodes.append({"name": name, "keyring": str(keyring)})
    if not nodes:
        raise process.OperationError(
            "No managed node has a key ring yet, so none could vote: start the nodes, then join"
        )
    return nodes


# join --keyring: a node's config.json on this host, or CONTAINER:/PATH in a running container.
CONTAINER_KEY_RING = re.compile(r"([A-Za-z0-9][A-Za-z0-9_.-]*):(/.+)")


def key_ring_source(value):
    """A --keyring as join stores it: a container source as given, a file as an absolute path."""
    return value if CONTAINER_KEY_RING.fullmatch(value) else str(Path(value).absolute())


def read_key_ring(source, directory):
    """The engine's node for the key ring of a node evernode does not manage, read now.

    ever-node rewrites its config.json at every election, so every pass reads
    it again. A file on this host is used in place. One in a container is
    copied with docker exec into a private file in `directory`, which the
    caller removes after the pass.
    """
    container = CONTAINER_KEY_RING.fullmatch(source)
    if container:
        try:
            # Its output is the secret key ring: an error shows only docker's own message.
            result = process.execute_command(
                ["docker", "exec", container[1], "cat", container[2]], check=False, timeout=30
            )
        except process.OperationError as exc:
            raise process.OperationError(f"{source}: {exc}") from None
        if result.returncode:
            raise process.OperationError(f"{source}: {result.stderr.strip() or 'docker exec failed'}")
        text = result.stdout
    else:
        try:
            text = Path(source).read_text()
        except OSError as exc:
            raise process.OperationError(f"{source}: {exc.strerror}") from None
    try:
        value = json.loads(text)
    except ValueError:
        value = None
    if not isinstance(value, dict) or "validator_key_ring" not in value:
        raise process.OperationError(
            f"{source} has no validator_key_ring: name the node's config.json"
        )
    if not container:
        return {"name": source, "keyring": source}
    descriptor, path = tempfile.mkstemp(dir=directory, suffix=".json")
    with os.fdopen(descriptor, "w") as stream:
        stream.write(text)
    return {"name": source, "keyring": path}


def pay_and_propose(engine, rest, net, store, options):
    """propose, paid from the wallet evernode was told to use: the -n node's Safe,
    or the wallet a --pay-from file describes.

    A node's Safe pays under the node's operation and election locks, like
    every other spend from it. The engine takes the election lock itself,
    after the operator answered and before it pays, so a question left open
    holds up no election run. A campaign runs for days and must not hold
    them, so join only votes.
    """
    if "--dry-run" in rest:
        return run_engine(engine, "propose", rest, net)
    if options.pay_from:
        return paid_propose(engine, rest, net, options.yes, wallet_payer(Path(options.pay_from)))
    # -n NAME: the node's Safe. A DePool validator's can never pay: say so before waiting for any lock.
    require_masterchain_safe(store.load_node_config(options.name))
    with store.acquire_operation_lock(options.name):
        safe = node_safe(store, store.load_node_config(options.name))
        lock = elections.election_lock_path(store, options.name)
        storage.validate_private_path(lock.parent)
        return paid_propose(engine, [*rest, "--lock", str(lock)], net, options.yes, safe)


def paid_propose(engine, rest, net, yes, payer):
    """Run the engine's propose: it shows the change and its price, asks, and
    pays exactly what it showed, in one process (--yes: without asking).

    `payer` is the description's payer: a wallet file's path, or a wallet's content.
    """
    if yes:
        rest = [*rest, "--yes"]
    return run_engine(engine, "propose", rest, dict(net, payer=payer))


# The fields of a wallet file that hold its key: a secret, key files, or seed phrases (vote/README.md).
WALLET_KEY_FIELDS = ("secret", "keys", "phrases")


def wallet_payer(path):
    """The engine's payer for --pay-from FILE, a wallet file (docs/vote/propose.md).

    The file and the key files it names must be private. It is read in place, never
    copied. A file that holds its key goes to the engine by its path, and the engine
    reads it and checks it. A file without one goes as its content, with the seed
    phrase typed now at a hidden prompt: through the pipe, never written.
    """
    try:
        content = json.loads(path.read_text())
    except OSError as exc:
        raise process.OperationError(f"{path}: {exc.strerror}") from None
    except ValueError:
        content = None
    if not isinstance(content, dict):
        raise process.OperationError(f"{path} is not a wallet file: a JSON object, as on the propose page")
    require_private_wallet(path)
    if any(field in content for field in WALLET_KEY_FIELDS):
        return str(path.absolute())
    if not sys.stdin.isatty():
        raise process.OperationError(
            f"{path} holds no key, so its seed phrase is asked in a terminal; seed "
            "phrases are never accepted as command arguments"
        )
    phrase = getpass.getpass(f"Seed phrase of {content.get('name') or path}: ")
    return dict(content, phrases=[phrase])


def wallet_file(rest, option):
    for i, item in enumerate(rest):
        if item.startswith(option + "="):
            return item.split("=", 1)[1]
        if item == option and i + 1 < len(rest):
            return rest[i + 1]
    return "?"


def require_private_key_ring(source):
    """Refuse a join --keyring source that other users can read, on this host or in its container.

    The mode is only read, never changed: the operator decides. A pass reads
    the key ring without checking again, so a mode changed during a campaign
    does not stop its votes.
    """
    container = CONTAINER_KEY_RING.fullmatch(source)
    if not container:
        require_private_file(Path(source))
        return
    try:
        result = process.execute_command(
            ["docker", "exec", container[1], "stat", "-L", "-c", "%a", container[2]],
            check=False,
            timeout=30,
        )
    except process.OperationError as exc:
        raise process.OperationError(f"{source}: {exc}") from None
    if result.returncode:
        raise process.OperationError(f"{source}: {result.stderr.strip() or 'docker exec failed'}")
    try:
        mode = int(result.stdout.strip(), 8)
    except ValueError:
        raise process.OperationError(
            f"{source}: cannot tell who can read it (stat printed {result.stdout.strip()[:20]!r})"
        ) from None
    if mode & 0o077:
        raise process.OperationError(
            f"{source} holds a secret key and other users can read it: "
            f"docker exec {container[1]} chmod 600 {container[2]}"
        )


def require_private_file(path):
    """Refuse a file that holds a secret key when other users can read it.

    Only the mode is checked, not the owner: the file is made by the operator and read under sudo.
    """
    try:
        mode = path.stat().st_mode
    except OSError:
        return  # the engine says what is wrong with a file it cannot read
    if mode & 0o077:
        raise process.OperationError(
            f"{path} holds a secret key and other users can read it: chmod 600 {path}"
        )


def require_private_wallet(path):
    """A wallet file and the key files it names hold secrets: refuse one that other users can read."""
    try:
        names = json.loads(path.read_text()).get("keys") or []
        names = [name for name in names if isinstance(name, str)]
    except (OSError, ValueError, AttributeError, TypeError):
        return  # the engine says what is wrong with a file it cannot read
    for item in [path, *(path.parent / name for name in names)]:
        require_private_file(item)


# Why a Safe outside the masterchain cannot pay the config contract, and what to do instead.
CONFIG_TAKES = (
    "the config contract takes payment only from the masterchain: pay with --pay-from FILE, "
    "a masterchain wallet's file (evernode vote mint-wallet makes one)"
)


def require_masterchain_safe(config, why=CONFIG_TAKES):
    """The config contract takes payment only from the masterchain, and the elector complaints."""
    configuration.require_role(config)
    # The address decides once the Safe exists: an imported DePool validator's
    # Safe may be in the masterchain whatever workchain its node works in.
    address = config["wallet"].get("wallet_address")
    workchain = int(address.split(":")[0]) if address else wallets.wallet_workchain(config)
    if workchain != -1:
        raise process.OperationError(f"{config['name']}'s Safe is in workchain {workchain}, and {why}")


def node_safe(store, config, masterchain=True):
    """The node's Safe for the engine: its address and every custodian's key file.

    It pays the config contract or files a complaint only from the masterchain; it
    carries complaint votes from any workchain.
    """
    name = config["name"]
    if masterchain:
        require_masterchain_safe(config)
    else:
        configuration.require_role(config)
    keys = store.node_directory(name) / "keys"
    address_file = keys / f"{name}.addr"
    storage.validate_private_path(address_file)
    address = address_file.read_text().strip()
    if not wallets.ADDRESS_PATTERN.fullmatch(address):
        raise process.OperationError(f"{address_file} holds no wallet address")
    custodians = wallets.node_wallet_profile(config)["custodians"]
    key_files = [keys / f"{name}_{i}.keys.json" for i in range(1, custodians + 1)]
    for path in key_files:
        storage.validate_private_path(path)
    return {
        "name": f"{name}'s Safe",
        "type": "multisig",
        "address": address,
        "keys": [str(path) for path in key_files],
    }


def find_engine():
    """The installed engine, if it is the release this evernode speaks to."""
    path = shutil.which(ENGINE)
    if path is None:
        raise process.OperationError(f"{ENGINE} is not installed: run {INSTALL}")
    found = process.execute_command([path, "--version"], timeout=30).stdout.split()
    if found != [ENGINE, ENGINE_VERSION]:
        raise process.OperationError(
            f"{path} is {' '.join(found) or 'unknown'}; this evernode needs "
            f"{ENGINE} {ENGINE_VERSION}: run {INSTALL}"
        )
    return path


def run_engine(engine, command, rest, net=None):
    """Run one engine command in the operator's terminal; return its exit code.

    The network description goes through a pipe that the engine reads as its
    net file, /dev/fd/N. ENGINE_WRAPPED tells the engine evernode runs it: its
    help then leaves out the options evernode sets itself or refuses.
    """
    # What evernode printed comes first; the engine writes to the same terminal.
    sys.stdout.flush()
    environment = dict(os.environ, **{ENGINE_WRAPPED: "1"})
    if net is None:
        child = subprocess.Popen([engine, command, *rest], env=environment)
    else:
        read, write = os.pipe()
        try:
            child = subprocess.Popen(
                [engine, command, "--net", f"/dev/fd/{read}", *rest],
                pass_fds=(read,),
                env=environment,
            )
        except BaseException:
            os.close(write)
            raise
        finally:
            os.close(read)
        try:
            with os.fdopen(write, "w") as pipe:
                json.dump(net, pipe)
        except BrokenPipeError:
            pass  # the engine stopped before reading, and said why
    try:
        return child.wait()
    except KeyboardInterrupt:
        # The interrupt reached the engine as well. What it sent is on chain or
        # not, as it printed; nothing else is left to undo.
        child.wait()
        return 130
