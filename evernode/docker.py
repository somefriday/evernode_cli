"""Inspect owned containers, allocate ports and execute per-node Compose."""

import json
import socket

from . import configuration, process

NODE_OWNERSHIP_LABEL = "org.evernode.manager"
# ever-node keeps every database file open and never raises its own limit. Docker
# can start a container with only 1024 (a Docker 29 host did), which a mainnet
# database outgrows: the node then stops storing blocks and its console stops
# listening. 1048576 is the most a process may have unless the host raised
# fs.nr_open, where a larger value would keep the container from starting.
NODE_OPEN_FILES = 1048576


def ensure_container_names_available(store, proposed):
    """Reject names owned by any Docker container or saved node configuration."""
    names = set(
        process.execute_command(
            ["docker", "ps", "-a", "--format", "{{.Names}}"]
        ).stdout.splitlines()
    )
    for node in store.list_node_names():
        config = store.load_node_config(node)
        names.add(configuration.node_container_name(config))
        names.add(config["statsd"])
    conflicts = names.intersection(proposed)
    if conflicts:
        raise process.OperationError(
            "Container name already in use or reserved: "
            + ", ".join(sorted(conflicts))
            + ". Choose a different validator name."
        )


def select_container_names(store, name):
    """Derive names for a new node; existing nodes always use saved names."""
    name = configuration.validate_node_name(name)
    proposed = ("evernode-" + name, "statsd-" + name)
    ensure_container_names_available(store, proposed)
    return proposed


def inspect_container(name):
    result = process.execute_command(
        ["docker", "container", "inspect", name], check=False
    )
    if result.returncode:
        # Distinguish a missing container from an unavailable daemon.
        process.execute_command(["docker", "info", "--format", "{{.ServerVersion}}"])
        if "No such" in result.stderr:
            return None
        raise process.OperationError(result.stderr.strip())
    return json.loads(result.stdout)[0]


def image_exists(reference):
    """Report whether a locally tagged image is present.

    A missing image and an unreachable daemon are different problems, so the
    daemon is checked before a missing image is reported as absent.
    """
    result = process.execute_command(
        ["docker", "image", "inspect", reference], check=False
    )
    if result.returncode:
        process.execute_command(["docker", "info", "--format", "{{.ServerVersion}}"])
        if "No such image" in result.stderr or "no such image" in result.stderr:
            return False
        raise process.OperationError(result.stderr.strip())
    return True


def inspect_managed_container(name, node):
    obj = inspect_container(name)
    if (
        obj
        and obj.get("Config", {}).get("Labels", {}).get(NODE_OWNERSHIP_LABEL) != node
    ):
        raise process.OperationError(
            f"Container {name} is not managed by this node; refusing to change it"
        )
    return obj


def remove_node_network(config):
    """Remove the network Compose made for one node, once its containers are gone.

    Compose never removes it on its own, and Docker has a finite pool of
    subnets: left behind by every removed node and every failed creation, they
    end with "all predefined address pools have been fully subnetted". Compose
    makes it again when the node is started.
    """
    process.execute_command(
        ["docker", "network", "rm", configuration.node_compose_project(config) + "_node"],
        check=False,
    )


def is_host_port_available(port, protocol):
    kind = socket.SOCK_DGRAM if protocol == "udp" else socket.SOCK_STREAM
    try:
        with socket.socket(socket.AF_INET, kind) as sock:
            sock.bind(("0.0.0.0", port))
    except OSError:
        return False
    # Docker bindings may use firewall forwarding without a listening socket.
    ids = process.execute_command(["docker", "ps", "-aq"]).stdout.split()
    if ids:
        for obj in json.loads(
            process.execute_command(["docker", "inspect", *ids]).stdout
        ):
            if port in _bound_host_ports(obj, protocol):
                return False
    return True


def _bound_host_ports(obj, protocol):
    """Host ports one inspected container binds for this protocol.

    The ports it asked for (a range reserves every port in it), and, while it
    runs, the ones Docker assigned. A binding that names no host port lets
    Docker choose one when the container starts, so it reserves none before.
    """
    ports = set()
    for table in (
        (obj.get("HostConfig") or {}).get("PortBindings"),
        (obj.get("NetworkSettings") or {}).get("Ports"),
    ):
        for key, bindings in (table or {}).items():
            if not key.endswith("/" + protocol):
                continue
            for binding in bindings or []:
                value = str((binding or {}).get("HostPort") or "")
                low, _, high = value.partition("-")
                if low.isdigit() and (high or low).isdigit():
                    ports.update(range(int(low), int(high or low) + 1))
    return ports


def select_available_node_port(store, proposed, protocol, explicit=None):
    field = "adnl_port" if protocol == "udp" else "metrics_port"
    reserved = {store.load_node_config(n)[field] for n in store.list_node_names()}
    for port in [explicit] if explicit is not None else range(proposed, 65536):
        if not 1024 <= port <= 65535:
            raise process.OperationError("Ports must be between 1024 and 65535")
        if port not in reserved and is_host_port_available(port, protocol):
            return port
        if explicit is not None:
            raise process.OperationError(
                f"Port {port}/{protocol} is already used or reserved"
            )
    raise process.OperationError("No free port found")


def build_node_compose_config(config, directory):
    mounts = [
        f"{directory / d}:/ever-node/{d}"
        for d in (
            "scripts",
            "configs",
            "contracts",
            "node_cfg",
            "node_db",
            "keys",
            "elections",
            "logs",
        )
    ]
    compose = {
        "services": {
            "statsd": {
                "image": "prom/statsd-exporter:v0.26.0",
                "container_name": config["statsd"],
                "labels": {NODE_OWNERSHIP_LABEL: config["name"]},
                "restart": "unless-stopped",
                # Default mapping already turns rnode.foo into rnode_foo; no secret or config mounts.
                "ports": [f"127.0.0.1:{config['metrics_port']}:9102"],
                "networks": ["node"],
                "logging": {
                    "driver": "json-file",
                    "options": {"max-size": "20m", "max-file": "3"},
                },
            },
            "node": {
                "image": config["image_id"],
                "container_name": configuration.node_container_name(config),
                "hostname": config["name"],
                "labels": {NODE_OWNERSHIP_LABEL: config["name"]},
                "restart": "unless-stopped",
                "init": True,
                "mem_limit": config["memory"],
                "ulimits": {"nofile": {"soft": NODE_OPEN_FILES, "hard": NODE_OPEN_FILES}},
                "stop_grace_period": "30s",
                "environment": {
                    "STATSD_DOMAIN": config["statsd"],
                    "STATSD_PORT": "9125",
                },
                "ports": [f"{config['adnl_port']}:{config['adnl_port']}/udp"],
                "volumes": mounts,
                # Run only the node: legacy entrypoint enables cron and modifies permissions.
                "entrypoint": ["/bin/bash", "-ec"],
                "command": [
                    "source /ever-node/scripts/env.sh; exec /usr/local/bin/ever-node --configs /ever-node/node_cfg >> /ever-node/logs/node/stdout.log 2>> /ever-node/logs/node/stderr.log"
                ],
                "networks": ["node"],
            },
        },
        "networks": {"node": {}},
    }
    # Only a node given its own swap ceiling (node memory) gets the key, so every
    # other node keeps the definition it has, and Docker's default: twice the memory.
    if "memory_swap" in config:
        compose["services"]["node"]["memswap_limit"] = config["memory_swap"]
    return compose


def execute_node_compose(store, config, *args, timeout=120, sensitive=False):
    return process.execute_command(
        [
            "docker",
            "compose",
            "--project-name",
            configuration.node_compose_project(config),
            "--file",
            store.node_directory(config["name"]) / "compose.json",
            *args,
        ],
        timeout=timeout,
        sensitive=sensitive,
    )
