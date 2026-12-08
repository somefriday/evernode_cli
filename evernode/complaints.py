"""Complaints against validators: evernode complaint COMMAND.

A complaint asks the elector to fine a validator's stake frozen in one
election. The work is evernode-vote's: it reads the elector's own storage
through a GraphQL endpoint. This module tells it which endpoint, through the
same pipe evernode vote uses, so an endpoint's project key never shows in the
engine's arguments. An --elector-code folder, bundled or a validator's own, is
compiled here first, as for evernode vote.

Reading needs no root, no node and no key. Filing pays from the -n node's Safe,
under the node's operation and election locks as every spend from it, or from
the wallet a --pay-from file describes.
"""

import contextlib
import os
from pathlib import Path

from . import arguments, elections, process, storage, voting

# The engine's own option this group sets itself.
REFUSED_OPTIONS = {"--net": "evernode describes the network itself; run evernode-vote complaint for a net file"}


def handle_complaint(args):
    """Run one engine complaint command; return its exit code."""
    for option, reason in REFUSED_OPTIONS.items():
        if any(item == option or item.startswith(option + "=") for item in args.args):
            raise process.OperationError(f"{option}: {reason}")
    parser = arguments.build_complaint_option_parser(args.command)
    options, rest = parser.parse_known_args(args.args)
    engine = voting.find_engine()
    if "-h" in rest or "--help" in rest:
        parser.print_help()
        print()
        return voting.run_engine(engine, "complaint", [args.command, "--help"])
    net = {"endpoint": voting.vote_endpoint(options, sends=args.command in ("file", "vote", "collect")), "nodes": []}
    if args.command in ("file", "collect"):
        return paid(args, options, rest, net, engine)
    if args.command == "vote":
        return vote_complaint(args, options, rest, net, engine)
    with contextlib.ExitStack() as cleanup:
        rest, _ = voting.compiled_elector_code(rest, cleanup)
        return voting.run_engine(engine, "complaint", [args.command, *rest], net)


# Why a Safe outside the masterchain can neither file nor collect.
OUTSIDE_THE_MASTERCHAIN = {
    "file": "the elector takes complaints only from the masterchain: pay with --pay-from FILE, a "
    "masterchain wallet's file (evernode vote mint-wallet makes one)",
    "collect": "the elector pays credits only to the masterchain, so it owes this Safe nothing",
}


def paid(args, options, rest, net, engine):
    """complaint file and collect, for one wallet: the -n node's Safe or a --pay-from file.

    file counts, builds the complaint, tries it on a copy of the elector, shows it
    and asks, then pays; collect asks the elector for the wallet's credit. The
    engine takes the node's election lock itself, after the answer and before it
    sends, so a question left open holds up no election run.
    """
    command = args.command
    if options.yes:
        rest = [*rest, "--yes"]
    if options.pay_from:
        return voting.run_engine(engine, "complaint", [command, *rest], dict(net, payer=voting.wallet_payer(Path(options.pay_from))))
    if not options.name:
        if command == "file" and "--dry-run" in rest:
            return voting.run_engine(engine, "complaint", ["file", *rest], net)
        if command == "file":
            raise process.OperationError(
                "complaint file pays for the complaint: name the wallet, -n NAME for that node's Safe "
                "or --pay-from FILE (--dry-run pays nothing)"
            )
        raise process.OperationError(
            "complaint collect asks for one wallet's credit: name it, -n NAME for that node's Safe "
            "or --pay-from FILE"
        )
    if os.geteuid() != 0:
        raise process.OperationError(f"Use sudo evernode complaint {command} with -n: managed nodes are root's")
    store = storage.NodeStateStore(args.state_dir)
    config = store.load_node_config(options.name)
    # A DePool validator's Safe can never file: say so before waiting for any lock.
    voting.require_masterchain_safe(config, why=OUTSIDE_THE_MASTERCHAIN[command])
    voting.require_endpoint_network(store, net["endpoint"], [options.name])
    with store.acquire_operation_lock(options.name):
        safe = voting.node_safe(store, store.load_node_config(options.name))
        lock = elections.election_lock_path(store, options.name)
        storage.validate_private_path(lock.parent)
        return voting.run_engine(engine, "complaint", [command, *rest, "--lock", str(lock)], dict(net, payer=safe))


def vote_complaint(args, options, rest, net, engine):
    """complaint vote: the keys of -n, --all, --keyring and --control, carried by the
    --relay wallet where one is named, else each managed node's own Safe.

    The elector takes a vote only as an internal message, so a wallet carries every
    vote; it may be in any workchain. A node's Safe carries under the node's
    operation lock, and the engine takes each node's election lock itself, after
    the answer.
    """
    store = None
    if options.name or options.all:
        if os.geteuid() != 0:
            raise process.OperationError("Use sudo evernode complaint vote with -n or --all: managed node keys are root's")
        store = storage.NodeStateStore(args.state_dir)
        names = [options.name] if options.name else store.list_node_names()
        net["nodes"] += voting.managed_key_rings(store, names, skip_missing=options.all)
        voting.require_endpoint_network(store, net["endpoint"], [node["name"] for node in net["nodes"]])
    for kind in ("keyring", "control"):
        # A key ring holds the validator's secret keys, a console file the console's.
        for path in getattr(options, kind):
            voting.require_private_file(Path(path))
        net["nodes"] += [{"name": path, kind: str(Path(path).absolute())} for path in getattr(options, kind)]
    if not net["nodes"]:
        raise process.OperationError(
            "complaint vote signs with validator keys: -n NAME or --all for managed nodes, "
            "--keyring FILE or --control FILE for others"
        )
    if options.yes:
        rest = [*rest, "--yes"]
    if options.relay:
        net["relay"] = voting.wallet_payer(Path(options.relay))
        return voting.run_engine(engine, "complaint", ["vote", *rest], net)
    if options.keyring or options.control:
        raise process.OperationError(
            "The elector takes votes only as internal messages: --keyring and --control need "
            "--relay FILE, the wallet that carries them"
        )
    if options.all:
        # each managed node's vote goes through its own Safe, under that node's locks
        with contextlib.ExitStack() as held:
            locks = []
            for node in sorted(net["nodes"], key=lambda node: node["name"]):
                held.enter_context(store.acquire_operation_lock(node["name"]))
                node["relay"] = voting.node_safe(store, store.load_node_config(node["name"]), masterchain=False)
                lock = elections.election_lock_path(store, node["name"])
                storage.validate_private_path(lock.parent)
                locks += ["--lock", str(lock)]
            return voting.run_engine(engine, "complaint", ["vote", *rest, *locks], net)
    with store.acquire_operation_lock(options.name):
        net["relay"] = voting.node_safe(store, store.load_node_config(options.name), masterchain=False)
        lock = elections.election_lock_path(store, options.name)
        storage.validate_private_path(lock.parent)
        return voting.run_engine(engine, "complaint", ["vote", *rest, "--lock", str(lock)], net)

