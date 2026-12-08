"""Complaints against validators: evernode complaint COMMAND.

A complaint asks the elector to fine a validator's stake frozen in one
election. The work is evernode-vote's: it reads the elector's own storage
through a GraphQL endpoint. This module tells it which endpoint, through the
same pipe evernode vote uses, so an endpoint's project key never shows in the
engine's arguments. An --elector-code folder, bundled or a validator's own, is
compiled here first, as for evernode vote.

Reading needs no root, no node and no key.
"""

import contextlib

from . import arguments, process, voting

# The engine's own option this group sets itself.
REFUSED_OPTIONS = {"--net": "evernode describes the network itself; run evernode-vote complaint for a net file"}


def handle_complaint(args):
    """Run one engine complaint command; return its exit code."""
    for option, reason in REFUSED_OPTIONS.items():
        if any(item == option or item.startswith(option + "=") for item in args.args):
            raise process.OperationError(f"{option}: {reason}")
    parser = arguments.build_complaint_option_parser()
    options, rest = parser.parse_known_args(args.args)
    engine = voting.find_engine()
    if "-h" in rest or "--help" in rest:
        parser.print_help()
        print()
        return voting.run_engine(engine, "complaint", [args.command, "--help"])
    net = {"endpoint": voting.vote_endpoint(options), "nodes": []}
    with contextlib.ExitStack() as cleanup:
        rest, _ = voting.compiled_elector_code(rest, cleanup)
        return voting.run_engine(engine, "complaint", [args.command, *rest], net)
