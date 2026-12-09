"""Drop a node's Safe and pool: this node forgets them, and goes back to just after node create.

Nothing is sent and no contract is touched. The Safe and the pool keep what they hold, and another
server may manage them now. Only this node's own state decides whether it may drop: it must be out
of the current and the next validator set, its elections must be off, and it must hold no
validator key for the election open now. A solo validator's stake must be back as well: only this
node's keys can recover it. A reading that cannot be made refuses.

No key is deleted. Everything in keys/, and the pool's prepared files, move into
nodes/NAME/dropped/<UTC time>/, root-only, beside a record of what the node was.
"""

import datetime
import json
import os
import re
import shutil
import textwrap
import time

from . import configuration, denominator, elections, nodes, nominator, process, scripts, storage, ui

ACTION = ("wallet", "drop")

# What the question and the warning call each type's pool; a solo validator has none.
POOLS = {"depool": "DePool", "nominator": "nominator contract", "denominator": "denominator pools"}

POOL_WARNING = (
    "Dropping makes this node forget its Safe and its {pool}. Everything they hold stays on chain: "
    "your stake, your stakers' stakes and anything at the elector. This node will no longer manage, "
    "withdraw or recover any of it, and unless another server manages them, you can lose all of "
    "these assets. If you want to do this, first withdraw the assets and inform your stakers."
)
SOLO_WARNING = (
    "Dropping makes this node forget its Safe. Everything it holds stays on chain: your stake and "
    "anything at the elector. This node will no longer manage, withdraw or recover any of it, and "
    "unless another server manages the Safe, you can lose all of these assets. If you want to do "
    "this, first withdraw the assets."
)

# The node's records that its pool's steps wrote, and the pool's settings, with their defaults.
POOL_RECORDS = ("nominator", "nominator_tools_image", "nominator_source", "denominator", "depool_terminated")
NOMINATOR_SETTINGS = {
    key: configuration.DEFAULT_ENVIRONMENT[key] for key in ("NOMINATOR_ADDR", "NOMINATOR_TOOLS_IMAGE", "NOMINATOR_RESERVE")
}
POOL_SETTINGS = {
    **NOMINATOR_SETTINGS,
    **{key: configuration.DENOMINATOR_SETTINGS[key] for key in ("DENOMINATOR_ADDRS", "DENOMINATOR_TOOLS_IMAGE")},
}


def question(config):
    """The question the operator answers before the drop. --yes skips it, never the warning."""
    kind = configuration.validator_type(config)
    if kind == "solo":
        return "Are you sure you want to drop wallet?"
    return f"Are you sure you want to drop wallet and {kind}?"


def _when(seconds):
    return time.strftime("%Y-%m-%d %H:%M:%SZ", time.gmtime(int(seconds)))


def _has_something_to_forget(store, config):
    """A Safe begun: a stage after node-started, or anything in keys/."""
    if config.get("setup_stage", "node-started") not in ("preparing", "node-started"):
        return True
    keys = store.node_directory(config["name"]) / "keys"
    return keys.is_dir() and any(keys.iterdir())


def refuse(store, config):
    """Refuse the drop, naming every reason that applies, unless this node is out of the current
    and the next validator set, its elections are off and it holds no validator key for the
    election open now. Each is this node's own reading: another server that validates with the
    same Safe and pool does so with its own keys."""
    name = config["name"]
    if not _has_something_to_forget(store, config):
        raise process.OperationError(
            f"{name} has no Safe to drop yet; its role can still change: evernode node setup -n {name}"
        )
    statistics = nodes.fetch_node_statistics(config)
    if not nodes.is_node_synchronized(statistics):
        raise process.OperationError(
            f"{name} is not synchronized, so it cannot show that it is out of the validator sets; "
            "drop it once it is"
        )
    reasons = []
    for (field, label), number in zip(nodes.VALIDATOR_SET_FIELDS, (34, 36)):
        value = statistics.get(field)
        if value in nodes.OUTSIDE_VALIDATOR_SET:
            continue
        if value not in elections.TRUE_VALUES:
            raise process.OperationError(
                f"{name}'s console does not say whether it is in the {label} validator set "
                f"({field}: {value!r}), so it cannot be dropped"
            )
        until = nodes.fetch_chain_parameter(config, number)["utime_until"]
        reasons.append(f"it is in the {label} validator set, whose round ends {_when(until)}: wait until then")
    if elections.schedule_can_bid(config):
        reasons.append(f"its elections are on: run evernode election stop -n {name}")
    # The kit makes a validator key for an election just before it bids; one for the election
    # open now means the node applied, or is applying.
    if nodes.validator_keys(store, config) is None:
        raise process.OperationError(
            f"{name}'s validator keys (node_cfg/config.json) cannot be read, so it cannot show "
            "that it has not applied in the open election"
        )
    election = nodes.pending_election(store, config)
    if election is not None:
        reasons.append(
            f"it holds a validator key for the election open now, for the round that starts "
            f"{_when(election)}, so it applied or is applying: wait until the election closes"
        )
    if configuration.validator_type(config) == "solo":
        reasons += _solo_stake_reasons(store, config)
    if reasons:
        raise process.OperationError(
            f"{name} cannot be dropped now:\n" + "\n".join(f"  - {reason}" for reason in reasons)
            + "\nDrop it once none of these applies."
        )


def _solo_stake_reasons(store, config):
    """A solo validator's stake still at the elector, held or owed. Only this node's Safe keys can
    bring it back, so the drop waits for it. A DePool's and a denominator's stakes come back through
    their contracts; a single nominator's through its validator wallet, the Safe the archive keeps,
    or through its owner, who can name another validator or send the request itself.

    Held is read from the elector's own list of past elections, never estimated: the elector
    starts a round's hold time only when it sees the set retire, which a slow switch delays."""
    name = config["name"]
    frozen = {item["id"]: item["unfreeze_at"] for item in scripts.read_elector_past_elections(store, config)}
    starts = nodes.validator_set_starts(config)
    reasons = []
    for item in nodes.elected_rounds(store, config):
        # the current and the next round are named above
        if item["round"] == "previous" and item["utime_since"] in frozen:
            reasons.append(
                f"the elector holds its stake of the round that started {_when(item['utime_since'])} "
                f"until {_when(frozen[item['utime_since']])}: wait until then, then run "
                f"evernode stake recover -n {name}"
            )
    # A hold time longer than a round keeps rounds older than the node's two validator keys reach.
    for election in sorted(set(frozen) - set(starts.values())):
        reasons.append(
            f"the elector still holds the stakes of an older round, which started {_when(election)}, "
            f"until {_when(frozen[election])}, and this node's may be among them: wait until then"
        )
    address = (config.get("wallet") or {}).get("wallet_address")
    if address:
        credit = scripts.read_elector_credit(store, config, address, required=True)
        owed = _number(credit.get("recoverable_nanotokens"))
        if owed:
            reasons.append(f"the elector owes its Safe {_tokens(owed)} tokens: run evernode stake recover -n {name}")
    return reasons


def _number(value):
    """A getter's integer, answered as a number, a decimal string or a 0x hex string; 0 when absent."""
    if value in (None, ""):
        return 0
    text = str(value)
    return int(text, 16) if text.startswith("0x") else int(text)


def _tokens(nano):
    """Nanotokens in tokens, without trailing zeros."""
    return f"{nano / 1e9:,.9f}".rstrip("0").rstrip(".")


def _account_status(store, config, address):
    return scripts.read_account_status(store, config, address) or "unreadable too"


def _safe_facts(store, config):
    profile = config.get("wallet") or {}
    address = profile.get("wallet_address")
    if not address:
        return ["Safe: none recorded."]
    lines = [f"Safe: {address}"]
    try:
        found = scripts.read_wallet_pending(store, config, address)
    except process.OperationError as exc:
        return [*lines, f"  It could not be read ({exc}); its account is {_account_status(store, config, address)}."]
    pending = found.get("pending_transactions") or []
    lines.append(
        f"  {found.get('wallet_status') or 'unknown'}; balance {_tokens(_number(found.get('wallet_balance_nanotokens')))} "
        f"tokens; {len(pending)} unsigned transaction(s)."
    )
    return lines


def _depool_facts(store, config):
    profile = config.get("wallet") or {}
    address = profile.get("depool_address")
    if not address:
        return ["DePool: none recorded."]
    lines = [f"DePool: {address}"]
    try:
        state = scripts.read_depool_state(store, config, address, profile.get("wallet_address"))
    except process.OperationError as exc:
        status = _account_status(store, config, address)
        # terminated and deleted, or never deployed: there is nothing to read, and the kit's error says no more
        if status == "Nonexist":
            return [*lines, "  Its account does not exist: nothing is left in it."]
        return [*lines, f"  It could not be read ({exc}); its account is {status}."]
    rounds = state.get("rounds") or []
    staked = sum(_number(item.get("stake")) for item in rounds)
    participants = max((_number(item.get("participantQty")) for item in rounds), default=0)
    return [
        *lines,
        f"  Its own balance: {state.get('self_balance_tokens') or 'unknown'} tokens.",
        f"  Stakes in its rounds: {_tokens(staked)} tokens, from up to {participants} participant(s).",
        f"  This node's own stake in it: {_tokens(_number(state.get('own_total_nanotokens')))} tokens.",
    ]


def _nominator_facts(store, config):
    address = (config.get("settings") or {}).get("NOMINATOR_ADDR")
    if not address:
        return ["Nominator contract: none recorded."]
    lines = [f"Nominator contract: {address}"]
    try:
        found = nominator.info(store, config)
    except process.OperationError as exc:
        return [*lines, f"  It could not be read ({exc}); its account is {_account_status(store, config, address)}."]
    return [
        *lines,
        f"  {found.get('state') or 'unknown'}; liquid balance {_tokens(_number(found.get('liquid_nanotokens')))} tokens.",
        f"  At the elector to recover: {_tokens(_number(found.get('recoverable_nanotokens')))} tokens; "
        f"stakes there: {json.dumps(found.get('at_elector'))}.",
    ]


def _denominator_facts(store, config):
    recorded = (config.get("denominator") or {}).get("pools") or []
    if not recorded:
        return ["Denominator pools: none recorded."]
    lines = ["Denominator pools: " + ", ".join(f"{item['label']} {item['address']}" for item in recorded)]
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
            f"the elector owes {_tokens(_number(pool.get('recoverable_nanotokens')))} tokens."
        )
    return lines


def warn(store, config):
    """Refuse a node that may not drop; else print what it forgets, as read now, then the red warning."""
    refuse(store, config)
    kind = configuration.validator_type(config)
    lines = _safe_facts(store, config)
    pool_facts = {"depool": _depool_facts, "nominator": _nominator_facts, "denominator": _denominator_facts}
    if kind in pool_facts:
        lines += pool_facts[kind](store, config)
    for line in lines:
        print(line)
    text = POOL_WARNING.format(pool=POOLS[kind]) if kind in POOLS else SOLO_WARNING
    ui.alarm(textwrap.wrap(text, 76))


def _archive(store, config):
    """A new root-only folder for this drop: nodes/NAME/dropped/<UTC time>/."""
    dropped = store.node_directory(config["name"]) / "dropped"
    dropped.mkdir(mode=0o700, exist_ok=True)
    storage.validate_private_path(dropped)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    # A second drop in the same second, after a first one stopped half-way, gets its own folder.
    for number in range(1, 100):
        folder = dropped / (stamp if number == 1 else f"{stamp}-{number}")
        try:
            folder.mkdir(mode=0o700)
            return folder
        except FileExistsError:
            continue
    raise process.OperationError(f"Too many drops of {config['name']} in one second")


def _keep(folder, paths):
    """Move each of PATHS that exists into FOLDER: kept, never deleted. Returns the names moved."""
    moved = []
    for path in paths:
        if os.path.lexists(path):
            shutil.move(str(path), str(folder / path.name))
            moved.append(path.name)
    return moved


def _clear_environment(path, values):
    """Write VALUES into env.sh, only for the keys it already has: a node's env.sh holds the pool
    settings of its own type alone."""
    if not path.exists():
        return
    text = path.read_text()
    present = {
        key: value for key, value in values.items()
        if re.search(r"^(?:export )?" + re.escape(key) + "=", text, re.M)
    }
    if present:
        configuration.write_node_environment(path, present)


def _forgotten(config):
    """The node record as right after node create: no role, no pool records, the nominator settings
    at their defaults, and no denominator settings, which only a denominator's record may hold."""
    forgotten = {key: value for key, value in config.items() if key not in ("validator_type", "wallet", *POOL_RECORDS)}
    if "settings" in config:
        settings = {
            key: value for key, value in (config.get("settings") or {}).items()
            if key not in configuration.DENOMINATOR_SETTINGS
        }
        forgotten["settings"] = dict(settings, **{key: value for key, value in NOMINATOR_SETTINGS.items() if key in settings})
    forgotten["setup_stage"] = "node-started"
    return forgotten


def drop(store, config):
    """Check again, under the node's locks; then remove what is left of the election schedule, move
    the keys and the pool's prepared files into the archive, and take the node back to just after
    node create. Called after warn and the question."""
    refuse(store, config)
    name = config["name"]
    kind = configuration.validator_type(config)
    # Checked before anything moves: a record the store would refuse must not leave a drop half done.
    forgotten = configuration.validate_saved_node_config(_forgotten(config), name)
    directory = store.node_directory(name)
    # A denominator's pools keep their cycle after election stop; with its addresses forgotten
    # and its keys moved it could only fail. The other types have no schedule left.
    elections.disable_node_election_schedule(name)
    folder = _archive(store, config)
    # keys/ stays where it is, because the node's container mounts it: a moved folder would
    # stay mounted, and the next Safe's keys would land in the archive.
    keys = directory / "keys"
    (folder / "keys").mkdir(mode=0o700)
    moved = [f"keys/{item}" for item in _keep(folder / "keys", sorted(keys.iterdir()) if keys.is_dir() else [])]
    moved += _keep(folder, [directory / nominator.WORK_SUBDIRECTORY, directory / denominator.WORK_SUBDIRECTORY])
    profile = config.get("wallet") or {}
    storage.write_private_text_atomically(folder / "record.json", json.dumps({
        "dropped_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "validator_type": kind,
        "wallet": profile,
        "settings": config.get("settings"),
        **{key: config.get(key) for key in POOL_RECORDS},
        "setup_stage": config.get("setup_stage"),
        "files": moved,
    }, indent=2) + "\n")
    _clear_environment(directory / "scripts" / "env.sh", POOL_SETTINGS)
    return forgotten, {
        "dropped": kind,
        "wallet_address": profile.get("wallet_address"),
        "kept_in": str(folder),
        "stage": forgotten["setup_stage"],
        "next": f"evernode node setup -n {name}",
    }
