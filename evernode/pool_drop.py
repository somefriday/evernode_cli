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

from . import elections, process, scripts, storage, ui, wallets

# The setup actions this module answers.
ACTIONS = (("depool", "drop"),)

# What the warning calls each type's pool.
POOL_NAMES = {"depool": "DePool"}

WARNING = (
    "Dropping the {pool} makes evernode forget it. Everything it holds stays in it: your stake, "
    "your stakers' stakes and anything at the elector. This node will no longer manage, withdraw "
    "or recover it, and you can lose all of these assets. If you want to do this, first withdraw "
    "the assets and inform your stakers."
)

# The stages at which a node has a DePool evernode made (depool prepare), and can drop it.
DEPOOL_STAGES = ("depool-prepared", "depool-deployed", "ready-for-elections")


def question(kind):
    """The question the operator answers before KIND's pool is dropped. --yes skips it, never the warning."""
    return f"Are you sure you want to drop {kind}?"


def warn(store, config, kind):
    """Refuse a node that has no KIND pool to drop; else print what its pool is and holds, then the red
    warning. KIND is the command's group, which the node's validator type must match."""
    facts = {"depool": _depool_facts}[kind](store, config)
    for line in facts:
        print(line)
    ui.alarm(textwrap.wrap(WARNING.format(pool=POOL_NAMES[kind]), 76))


def _number(value):
    """A getter's integer, answered as a number, a decimal string or a 0x hex string; 0 when absent."""
    if value in (None, ""):
        return 0
    text = str(value)
    return int(text, 16) if text.startswith("0x") else int(text)


def _tokens(nano):
    """Nanotokens in tokens, without trailing zeros."""
    return f"{nano / 1e9:,.9f}".rstrip("0").rstrip(".")


def _require_depool(config):
    """The node's DePool profile, if it has a DePool evernode made; else refused."""
    wallets.require_validator_type(config, "depool", "stake")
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
        keys / f"{name}_depool_deploy.boc",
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
