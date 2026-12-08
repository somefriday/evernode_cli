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
    net = {"endpoint": voting.vote_endpoint(options, sends=args.command in ("file", "vote")), "nodes": []}
    if args.command == "file":
        return file_complaint(args, options, rest, net, engine)
    if args.command == "vote":
        return vote_complaint(args, options, rest, net, engine)
    with contextlib.ExitStack() as cleanup:
        rest, _ = voting.compiled_elector_code(rest, cleanup)
        return voting.run_engine(engine, "complaint", [args.command, *rest], net)


def file_complaint(args, options, rest, net, engine):
    """complaint file, paid from one wallet: the -n node's Safe or a --pay-from file.

    The engine counts, builds the complaint, tries it on a copy of the elector,
    shows it and asks, then pays. It takes the node's election lock itself, after
    the answer and before it pays, so a question left open holds up no election run.
    """
    if options.yes:
        rest = [*rest, "--yes"]
    if options.pay_from:
        return voting.run_engine(engine, "complaint", ["file", *rest], dict(net, payer=voting.wallet_payer(Path(options.pay_from))))
    if not options.name:
        if "--dry-run" in rest:
            return voting.run_engine(engine, "complaint", ["file", *rest], net)
        raise process.OperationError(
            "complaint file pays for the complaint: name the wallet, -n NAME for that node's Safe "
            "or --pay-from FILE (--dry-run pays nothing)"
        )
    if os.geteuid() != 0:
        raise process.OperationError("Use sudo evernode complaint file with -n: managed nodes are root's")
    store = storage.NodeStateStore(args.state_dir)
    config = store.load_node_config(options.name)
    # A DePool validator's Safe can never file: say so before waiting for any lock.
    voting.require_masterchain_safe(config, takes="the elector takes complaints")
    voting.require_endpoint_network(store, net["endpoint"], [options.name])
    with store.acquire_operation_lock(options.name):
        safe = voting.node_safe(store, store.load_node_config(options.name))
        lock = elections.election_lock_path(store, options.name)
        storage.validate_private_path(lock.parent)
        return voting.run_engine(engine, "complaint", ["file", *rest, "--lock", str(lock)], dict(net, payer=safe))


def vote_complaint(args, options, rest, net, engine):
    """complaint vote: the keys of -n, --all, --keyring and --control, carried by the
    -n node's Safe or the --relay wallet.

    The elector takes a vote only as an internal message, so a wallet carries every
    vote; it may be in any workchain. The node's Safe carries under the node's
    operation lock, and the engine takes the election lock itself, after the answer.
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
    if not options.name:
        raise process.OperationError(
            "The elector takes votes only as internal messages: name the wallet that carries them, "
            "-n NAME for that node's Safe or --relay FILE"
        )
    with store.acquire_operation_lock(options.name):
        net["relay"] = voting.node_safe(store, store.load_node_config(options.name), masterchain=False)
        lock = elections.election_lock_path(store, options.name)
        storage.validate_private_path(lock.parent)
        return voting.run_engine(engine, "complaint", ["vote", *rest, "--lock", str(lock)], net)

