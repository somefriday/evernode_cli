"""Command routing for evernode."""

import contextlib
import os
import shutil
import signal
import subprocess
import sys
import time

from . import (
    arguments,
    complaints,
    configuration,
    creation,
    denominator,
    elections,
    host,
    images,
    log_level,
    node_memory,
    nodes,
    nominator,
    process,
    provisioning,
    resources,
    role,
    setup_actions,
    stake,
    stop_schedule,
    storage,
    ui,
    voting,
    wallets,
)


def require_root_privileges():
    if os.geteuid() != 0:
        raise process.OperationError("Use sudo evernode for host/node management")


def select_node_names(store, args):
    if getattr(args, "all", False):
        if getattr(args, "name", None):
            raise process.OperationError("Use -n or --all, not both")
        return store.list_node_names()
    if getattr(args, "name", None):
        return [configuration.validate_node_name(args.name)]
    names = store.list_node_names()
    if len(names) != 1:
        raise process.OperationError(
            "Select a node with -n NAME"
            if names
            else "No managed nodes. Use evernode node create"
        )
    return names


def handle_image_build(store, args):
    if args.action == "rebuild":
        previous = images.find_image_record(store, args.image)
        inputs = previous["inputs"]
        settings = {
            "node_repo": inputs["node_repo"],
            "node_ref": inputs["node_commit"],
            "cli_repo": inputs["cli_repo"],
            "cli_ref": inputs["cli_commit"],
            "rust_version": inputs["rust_version"],
            "node_features": inputs["node_features"],
            "image_repo": previous["image"].rsplit(":", 1)[0],
            "rebuild": True,
        }
    else:
        settings = {
            "node_repo": args.node_repo or images.DEFAULT_NODE_REPOSITORY,
            "node_ref": args.node_ref or images.DEFAULT_NODE_REF,
            "cli_repo": args.cli_repo or images.DEFAULT_CLI_REPOSITORY,
            "cli_ref": args.cli_ref or images.DEFAULT_CLI_REF,
            "image_repo": args.image_repo or images.DEFAULT_IMAGE_REPOSITORY,
            "rust_version": args.rust_version or images.DEFAULT_RUST_VERSION,
            "rebuild": False,
        }
    ui.print_json_result({"plan": "build managed node image", "settings": settings})
    if args.dry_run:
        return 0
    ui.confirm_operation(args.yes, "Build this Docker image?")
    record, built = images.build_managed_image(store, **settings)
    ui.print_json_result({"image": record, "built": built})
    return 0


def handle_image_removal(store, args):
    if args.image.startswith("-"):
        raise process.OperationError("Invalid image reference")
    ui.print_json_result({"remove_image": args.image})
    if not args.dry_run:
        ui.confirm_operation(args.yes, "Remove this Docker image?")
    images.remove_managed_image(store, args.image, dry_run=args.dry_run)
    return 0


def handle_node_lifecycle(store, args):
    names = select_node_names(store, args)
    if getattr(args, "timeout", 1) < 1:
        raise process.OperationError("Timeout must be positive")
    if args.action == "stop" and (
        args.after_block is not None or args.watch or args.cancel or args.check
    ):
        return handle_scheduled_stop(store, args, names)
    # Resolve/validate metadata for all targets before beginning a batch.
    for name in names:
        store.load_node_config(name)
    if args.action == "remove" and not args.dry_run:
        ui.confirm_operation(
            args.yes,
            "Remove selected containers"
            + (" and delete database/logs" if args.purge_data else "")
            + "? Keys/configuration remain; duties are not cancelled.",
        )
    failed = False
    for name in names:
        ui.print_json_result(
            {
                "action": args.action,
                "node": name,
                "timeout": getattr(args, "timeout", None),
                "purge_data": getattr(args, "purge_data", False),
                "force": getattr(args, "force", False),
            }
        )
        if args.dry_run:
            continue
        try:
            nodes.apply_node_lifecycle_operation(
                store,
                name,
                args.action,
                timeout=getattr(args, "timeout", 30),
                purge_data=getattr(args, "purge_data", False),
                force=getattr(args, "force", False),
            )
            ui.print_json_result({"node": name, "result": "success"})
        except (process.OperationError, OSError, ValueError) as exc:
            failed = True
            ui.print_json_result({"node": name, "result": "failed", "error": str(exc)})
    return 1 if failed else 0


def handle_scheduled_stop(store, args, names):
    """node stop --after-block, --watch and --cancel, and cron's --check."""
    if args.all:
        raise process.OperationError(
            "A stop at a block is scheduled for one node: name it with -n, not --all"
        )
    name = names[0]
    config = store.load_node_config(name)
    if args.check:
        return stop_schedule.check(
            store,
            name,
            read=lambda: nodes.fetch_node_statistics(config),
            stop=lambda timeout, force: nodes.apply_node_lifecycle_operation(
                store, name, "stop", timeout=timeout, force=force
            ),
        )
    if args.watch:
        ui.print_json_result(stop_schedule.describe(store, name))
        return watch_scheduled_stop(store, name)
    if args.cancel:
        ui.print_json_result({"action": "stop", "node": name, "cancel": True})
        if args.dry_run:
            return 0
        with store.acquire_operation_lock(name):
            cancelled = stop_schedule.cancel(store, name)
        ui.print_json_result(
            {"node": name, "result": "cancelled" if cancelled else "no stop scheduled"}
        )
        return 0
    if args.after_block < 1:
        raise process.OperationError("--after-block takes a masterchain block number")
    ui.print_json_result(
        {
            "action": "stop",
            "node": name,
            "after_block": args.after_block,
            "timeout": args.timeout,
            "force": args.force,
        }
    )
    if args.dry_run:
        return 0
    with store.acquire_operation_lock(name):
        # What the stop itself would refuse is refused now, not at the block.
        if not args.force:
            nodes.refuse_stop(store, config)
        offset = stop_schedule.schedule(
            store,
            name,
            args.after_block,
            nodes.fetch_node_statistics(config),
            timeout=args.timeout,
            force=args.force,
        )
    return watch_scheduled_stop(store, name, offset)


def watch_scheduled_stop(store, name, offset=None):
    """Show a scheduled stop until it ends; Ctrl+C ends only the display."""
    try:
        result = stop_schedule.watch(store, name, offset=offset)
    except KeyboardInterrupt:
        print(
            f"Stopped watching; the stop of {name} stays scheduled. See it again "
            f"with evernode node stop -n {name} --watch, remove it with --cancel.",
            file=sys.stderr,
        )
        return 130
    return 0 if result == "stopped" else 1


def handle_node_local_sync(store, args):
    source = configuration.validate_node_name(args.source)
    target = configuration.validate_node_name(args.target)
    plan = nodes.inspect_local_sync(store, source, target)
    ui.print_json_result(plan)
    if args.dry_run:
        return 0
    ui.confirm_operation(
        args.yes, "Stop both nodes and seed the target database from the source?"
    )
    # The copy can take hours with both nodes stopped, so a closed SSH session
    # or a kill takes the same way back as Ctrl+C instead of ending the process.
    for signum in (signal.SIGHUP, signal.SIGTERM):
        signal.signal(signum, signal.default_int_handler)
    ui.print_json_result(nodes.local_sync(store, source, target))
    print(
        f"Database seeded. Wait for sync before continuing: evernode node sync -n {target} --wait"
    )
    return 0


def confirm_script_refresh(plan):
    """Show what a refresh would change, and ask before it is installed."""
    ui.print_json_result(plan)
    question = (
        f"Move {plan['node']} to the kit installed with evernode and install its files?"
        if "source" in plan
        else f"Replace {plan['node']}'s saved scripts with the rendered source?"
    )
    ui.confirm_operation(
        False, question + " Keys, database and elections state are untouched."
    )


def handle_log_level(store, args):
    """Show or switch the log level of the selected nodes."""
    failed = False
    for name in select_node_names(store, args):
        try:
            if args.level is None:
                result = {"node": name, "log_level": log_level.read_level(store, name)}
            else:
                with store.acquire_operation_lock(name):
                    applies = log_level.set_level(store, name, args.level)
                result = {"node": name, "log_level": args.level, "applies": applies}
        # One node's unreadable file is that node's failure; the others still switch.
        except (process.OperationError, OSError, ValueError) as exc:
            failed = True
            result = {"node": name, "result": "failed", "error": str(exc)}
        ui.print_json_result(result)
    return 1 if failed else 0


def handle_node_memory(store, args):
    """Show or change one node's memory ceilings."""
    name = select_node_names(store, args)[0]
    if args.memory is None and args.memory_swap is None:
        ui.print_json_result(node_memory.show(store, name))
        return 0
    with store.acquire_operation_lock(name):
        ui.print_json_result(node_memory.change(store, name, args.memory, args.memory_swap))
    return 0


def handle_script_refresh(store, args):
    """Re-render saved orchestration scripts for the selected nodes."""
    names = select_node_names(store, args)
    failed = False
    for name in names:
        try:
            with store.acquire_operation_lock(name), contextlib.ExitStack() as installing:
                config = store.load_node_config(name)

                def approve(plan):
                    if not args.yes:
                        confirm_script_refresh(plan)
                    # Only the install needs the election lock (a running
                    # election reads these scripts as it goes), and it is taken
                    # after the question, so a prompt left open holds up no run.
                    installing.enter_context(elections.hold_election_lock(store, name))

                plan = provisioning.refresh_node_scripts(
                    store,
                    config,
                    dry_run=args.dry_run,
                    confirm=approve,
                    bundled=args.bundled,
                )
                # A dry run, or an interactive run that found nothing to
                # change, only shows the plan.
                shown_only = args.dry_run or (not args.yes and not plan["changed"])
                if not shown_only:
                    store.save_node_config(config)
                # The runner and the sequence come with evernode, not the kit:
                # a node whose schedule is installed gets this version's. After
                # the record, which a failure here must not leave unsaved.
                if not args.dry_run and elections.node_election_cron_path(name).exists():
                    elections.write_election_programs(store, config)
                ui.print_json_result(plan if shown_only else {"node": name, "refreshed": plan})
        except (process.OperationError, OSError, ValueError) as exc:
            failed = True
            ui.print_json_result({"node": name, "result": "failed", "error": str(exc)})
    return 1 if failed else 0


def describe_election_state(store, config):
    """Read the chain for one node without failing the whole status report."""
    statistics, console_error = None, None
    try:
        statistics = nodes.fetch_node_statistics(config)
    except process.OperationError as exc:
        console_error = str(exc)
    return elections.describe_election_state(store, config, statistics, console_error)


def main(argv=None):
    p = arguments.build_argument_parser()
    args = p.parse_args(
        arguments.normalize_address_arguments(
            sys.argv[1:] if argv is None else argv
        )
    )
    try:
        if args.group is None:
            p.print_help()
            if os.geteuid() == 0:
                print(
                    "Managed nodes:",
                    ", ".join(storage.NodeStateStore(args.state_dir).list_node_names())
                    or "none",
                )
            return 0
        if args.group == "host":
            if args.action == "setup":
                require_root_privileges()
                ui.print_json_result({"plan": host.get_setup_plan()})
                if args.dry_run:
                    return 0
                ui.confirm_operation(args.yes, "Install host dependencies?")
                ui.print_json_result(host.install_host_dependencies())
                return 0
            checks = host.collect_host_dependency_report()
            ui.print_json_result(checks)
            return 0 if host.host_dependencies_available(checks) else 1
        # Only votes with managed nodes' keys need root; voting.py asks for it then.
        if args.group == "vote":
            return voting.handle_vote(args)
        # Reading complaints needs no root and no node.
        if args.group == "complaint":
            return complaints.handle_complaint(args)
        require_root_privileges()
        os.umask(0o077)
        store = storage.NodeStateStore(args.state_dir)
        if args.group == "node" and args.action == "create":
            return creation.handle_node_creation(store, args)
        if args.group == "node" and args.action == "setup":
            return role.handle_node_setup(store, select_node_names(store, args)[0], args)
        if args.group == "node" and args.action == "resources":
            return resources.show_node_resources(store, args.name)
        if args.group in ("wallet", "depool", "stake", "nominator"):
            return setup_actions.handle_setup_action(store, args)
        if args.group == "denominator":
            return denominator.handle_action(store, args)
        if args.group == "node" and args.action == "sync-scripts":
            return handle_script_refresh(store, args)
        if args.group == "node" and args.action == "log-level":
            return handle_log_level(store, args)
        if args.group == "node" and args.action == "memory":
            return handle_node_memory(store, args)
        if args.group == "node" and args.action == "lsync":
            return handle_node_local_sync(store, args)
        if args.group == "node" and args.action == "update":
            name = configuration.validate_node_name(args.name)
            record = (
                None if args.rollback else images.find_image_record(store, args.image)
            )
            blockers = nodes.image_maintenance_blockers(store, name)
            ui.print_json_result(
                {
                    "plan": (
                        "rollback node image" if args.rollback else "update node image"
                    ),
                    "node": name,
                    "image": record["image"] if record else None,
                    "blocked_by": blockers,
                }
            )
            if args.dry_run:
                return 1 if blockers else 0
            ui.confirm_operation(args.yes, "Perform image maintenance on this node?")
            nodes.update_node_image(
                store, name, record, rollback=args.rollback, timeout=args.timeout
            )
            ui.print_json_result(nodes.get_node_status(store.load_node_config(name)))
            return 0
        if args.group == "image":
            if args.action == "list":
                ui.print_json_result(images.list_node_images(store))
                return 0
            if args.action in ("build", "rebuild"):
                return handle_image_build(store, args)
            return handle_image_removal(store, args)
        if args.group == "election":
            if args.action == "list":
                ui.print_json_result(
                    [
                        {
                            "name": n,
                            **describe_election_state(store, store.load_node_config(n)),
                        }
                        for n in store.list_node_names()
                    ]
                )
            elif args.action == "status":
                config = store.load_node_config(
                    configuration.validate_node_name(args.name)
                )
                state = describe_election_state(store, config)
                # A proxy the latest run stopped at gets the same alarm as a refused command.
                for proxy in (state.get("last_run") or {}).get("proxies", []):
                    wallets.proxy_alarm(proxy["index"], proxy["address"], proxy["status"])
                ui.print_json_result({"name": config["name"], **state})
            elif args.action == "start":
                name = configuration.validate_node_name(args.name)
                config = store.load_node_config(name)
                configuration.require_role(config)
                if config.get("setup_stage") not in ("imported", "ready-for-elections"):
                    raise process.OperationError(
                        "Complete wallet/DePool setup before enabling elections"
                    )
                stake.require_recorded_stake(config)
                statistics = nodes.fetch_node_statistics(config)
                behind = nodes.clock_behind(statistics)
                if not nodes.is_node_synchronized(statistics):
                    raise process.OperationError(
                        (nodes.late_clock(behind) if behind > nodes.SYNC_TOLERANCE else "Node is not synchronized")
                        + "; election schedule was not enabled"
                    )
                if behind:
                    print(f"Warning: {nodes.late_clock(behind)}", file=sys.stderr)
                if configuration.validator_type(config) == "depool":
                    wallets.require_open_depool(store, config)
                    wallets.require_live_proxies(store, config)
                if configuration.validator_type(config) == "nominator":
                    nominator.require_tools_image(config)
                if denominator.is_denominator(config):
                    denominator.require_ready(config)
                if args.dry_run:
                    ui.print_json_result({"enable_managed_schedule": name})
                else:
                    ui.confirm_operation(
                        args.yes, "Install this node's election schedule?"
                    )
                    with store.acquire_operation_lock(name):
                        if configuration.validator_type(config) == "depool":
                            # The first run then finds proxies that can carry the
                            # next bid; it would top them up as well, but in the
                            # election window.
                            with elections.hold_election_lock(store, name):
                                wallets.fund_proxies(store, config)
                        if denominator.is_denominator(config):
                            # Also turns bidding back on for a cycle election stop left running.
                            config = denominator.start_bidding(store, config)
                            store.save_node_config(config)
                        else:
                            elections.enable_node_election_schedule(store, config)
                        ui.print_json_result(
                            {
                                "name": name,
                                **describe_election_state(store, config),
                            }
                        )
            elif args.dry_run:
                names = select_node_names(store, args)
                pools = [n for n in names if denominator.is_denominator(store.load_node_config(n))]
                plan = {"disable_managed_schedules": [n for n in names if n not in pools]}
                if pools:
                    plan["stop_bidding_keep_pool_cycle"] = pools
                ui.print_json_result(plan)
            else:
                for n in select_node_names(store, args):
                    with store.acquire_operation_lock(n):
                        config = store.load_node_config(n)
                        if denominator.is_denominator(config):
                            store.save_node_config(denominator.stop_bidding(store, config))
                            print(
                                f"{n}: bidding stopped; the pools' cycle keeps running until every stake is "
                                f"back. Remove it then with evernode denominator retire -n {n}."
                                if elections.node_election_cron_path(n).exists()
                                else f"{n}: bidding stopped; no schedule was installed."
                            )
                            continue
                        elections.disable_node_election_schedule(n)
                        print(
                            f"{n}: managed schedule disabled; existing on-chain duties remain. External jobs are not controlled."
                        )
            return 0
        if args.group == "node" and args.action == "list":
            ui.print_json_result(
                [
                    nodes.get_node_status(store.load_node_config(n))
                    for n in store.list_node_names()
                ]
            )
            return 0
        if args.group == "node" and args.action in (
            "start",
            "stop",
            "restart",
            "remove",
        ):
            return handle_node_lifecycle(store, args)
        names = select_node_names(store, args)
        if (
            getattr(args, "timeout", 1) < 1
            or getattr(args, "interval", 1) < 1
            or getattr(args, "tail", 1) < 0
        ):
            raise process.OperationError(
                "Timeout/interval must be positive; tail must be nonnegative"
            )
        for name in names:
            config = store.load_node_config(name)
            if args.group == "doctor":
                ui.print_json_result(nodes.get_node_status(config))
                directory = store.node_directory(name)
                ui.print_json_result(
                    {
                        "disk_free_bytes": shutil.disk_usage(directory).free,
                        "cron_file_exists": elections.node_election_cron_path(
                            name
                        ).exists(),
                        "hint": "Use logs --component statsd for exporter failures and --component stderr for node failures.",
                    }
                )
            elif args.action == "config":
                ui.print_json_result(config)
            elif args.action == "status":
                ui.print_json_result(nodes.get_node_status(config))
            elif args.action == "sync":
                previous = False
                while True:
                    try:
                        value = nodes.fetch_node_statistics(config)
                    except process.OperationError as exc:
                        if not args.wait or "connection refused" not in str(exc).lower():
                            raise
                        previous = False
                        ui.print_json_result({
                            "name": name,
                            "sync_status": "console_not_ready",
                            "error": str(exc),
                        })
                        time.sleep(args.interval)
                        continue
                    ui.print_json_result(value)
                    behind = nodes.clock_behind(value)
                    if behind > nodes.SYNC_TOLERANCE:
                        # The node holds the newest block; only the clock can fix this, not waiting.
                        print(f"Error: {nodes.late_clock(behind)}", file=sys.stderr)
                        return 2
                    if behind:
                        print(f"Warning: {nodes.late_clock(behind)}", file=sys.stderr)
                    if not args.wait:
                        return 0 if nodes.is_node_synchronized(value) else 2
                    current = nodes.is_node_synchronized(value)
                    if current and previous:
                        return 0
                    previous = current
                    time.sleep(args.interval)
            elif args.action == "logs":
                command = nodes.build_node_log_command(
                    store, config, args.component, tail=args.tail, follow=args.follow
                )
                return subprocess.call(command)
        return 0
    except (process.OperationError, OSError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        # A message already handed to the network cannot be recalled.
        print(
            "Interrupted. Completed changes remain, and a transaction already sent "
            "can still take effect within about a minute: check depool info (or "
            "stake status) after that before running the command again; depool "
            "stake and depool replenish add funds each time they run. Interrupting "
            "logs/sync does not stop the node.",
            file=sys.stderr,
        )
        return 130
