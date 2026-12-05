"""Show and change the memory ceilings of a node's container.

The ceilings live in the node record, from which each start of a stopped node
builds the container again. A container that exists gets them at once from
docker update, so a running node keeps running. compose.json is left to that
start: a definition rewritten under a running node would make the next
compose up recreate its container.
"""

from . import configuration, docker, process


def default_swap(memory):
    """Docker's memory plus swap ceiling for a container given none: twice its memory."""
    return f"{2 * int(memory[:-1])}{memory[-1]}"


def _container(config):
    return docker.inspect_managed_container(
        configuration.node_container_name(config), config["name"]
    )


def show(store, name):
    """The ceilings in the node record, and the ones Docker applies now, in bytes."""
    config = store.load_node_config(name)
    container = _container(config)
    return {
        "node": name,
        "memory": config["memory"],
        "memory_swap": config.get("memory_swap") or default_swap(config["memory"]),
        "container": {
            "memory": container["HostConfig"]["Memory"],
            "memory_swap": container["HostConfig"]["MemorySwap"],
        } if container else None,
    }


def change(store, name, memory=None, memory_swap=None):
    """Set the memory ceiling, the memory plus swap ceiling, or both.

    The caller holds the node's lock. A running node may only get more memory:
    a lower ceiling than it uses makes the kernel kill it.
    """
    for value in (memory, memory_swap):
        if value is not None and not configuration.MEMORY_PATTERN.fullmatch(value):
            raise process.OperationError(
                f"Invalid ceiling {value}: a whole number with M or G, such as 64G"
            )
    config = store.load_node_config(name)
    memory = memory or config["memory"]
    swap = memory_swap or config.get("memory_swap")
    total = swap or default_swap(memory)
    if configuration.memory_bytes(total) < configuration.memory_bytes(memory):
        raise process.OperationError(
            f"The memory plus swap ceiling, {total}, is below the memory ceiling, {memory}: "
            "give a larger --memory-swap"
        )
    container = _container(config)
    running = bool(container) and container["State"]["Running"]
    if running and configuration.memory_bytes(memory) < container["HostConfig"]["Memory"]:
        raise process.OperationError(
            "A lower memory ceiling can make the kernel kill a running node: "
            f"stop {name} first; the new ceiling applies when it starts"
        )
    if container:
        # Both at once: Docker refuses a memory ceiling above the swap ceiling it has.
        process.execute_command(
            ["docker", "update", "--memory", memory, "--memory-swap", total, container["Id"]]
        )
    config["memory"] = memory
    if swap:
        config["memory_swap"] = swap
    store.save_node_config(config)
    return {
        "node": name,
        "memory": memory,
        "memory_swap": total,
        "applied": "now" if running else "at the next node start",
    }
