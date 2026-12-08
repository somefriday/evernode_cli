"""Run explicitly supported upstream adapters in controlled node contexts."""

import json
import os
import re
import sys
import time

from . import docker, process, storage

HOST_SCRIPTS = {
    "Msig-prep.sh",
    "Msig_deploy.sh",
    "DePool-prep.sh",
    "DePool_deploy.sh",
    "stake_to_depool.sh",
    "Sign_Trans.sh",
    "prepare_elections.sh",
    "take_part_in_elections.sh",
    "part_check.sh",
    # A denominator validator's pools: maintenance, bids and its Safe's messages to them.
    "denominator_cycle.sh",
}

# These two only generate keys, addresses and config files. Every other host
# script reads the chain or sends a message, so it needs the node's console.
# They derive key pairs with the vote engine, which reads a seed phrase on
# standard input: ever-cli takes it only as an argument, which every user of
# the host can read.
OFFLINE_SCRIPTS = {
    "Msig-prep.sh",
    "DePool-prep.sh",
}


def require_node_console(config, attempts=3, interval=5):
    """Refuse an operation whose only transport cannot answer.

    The node's own console is the only transport this CLI uses; there is no
    DApp endpoint to fall back to, because a managed node may be on a private
    network and a public endpoint would at best hang.  An unreachable or
    lagging node therefore stops the operation here, where the reason reaches
    the operator, instead of inside a script whose output is kept in a private
    log.

    A node at the head of the chain still reports a lag as large as the gap
    between two masterchain blocks, so one reading above the tolerance is not
    evidence of a node left behind.  Read again before refusing, and say what
    was seen, so a single slow block cannot abort an election attempt.
    """
    # nodes imports this module, so the import stays inside the call.
    from . import nodes

    for attempt in range(max(1, attempts)):
        statistics = nodes.fetch_node_statistics(config)
        if nodes.is_node_synchronized(statistics):
            behind = nodes.clock_behind(statistics)
            if behind:
                print(f"Warning: {nodes.late_clock(behind)}", file=sys.stderr)
            return
        if attempt + 1 < attempts:
            time.sleep(interval)
    lags = (
        "masterchain lag "
        + str(statistics.get("timediff"))
        + "s, shard lag "
        + str(statistics.get("shards_timediff"))
        + "s"
    )
    behind = nodes.clock_behind(statistics)
    if behind > nodes.SYNC_TOLERANCE:
        # The node holds the newest block: waiting for it to catch up cannot help.
        raise process.OperationError(f"{nodes.late_clock(behind)}, then retry ({lags})")
    raise process.OperationError(
        "Node is not synchronized and its console is the only transport "
        "available; run: evernode node sync -n "
        + config["name"]
        + " --wait (last reading: status "
        + str(statistics.get("node_status", statistics.get("sync_status")))
        + ", "
        + lags
        + ")"
    )


def execute_supported_node_script(store, config, script, *, timeout=180):
    """Run an explicitly supported initialization script in a one-off container.

    Financial scripts require their own reviewed contract before being added.
    No secrets are accepted in argv/env; script failure output stays suppressed.
    """
    if script != "init_scripts/R_gen_init_configs.sh":
        raise process.OperationError("Unsupported script adapter")
    path = store.node_directory(config["name"]) / "scripts" / script
    for parent in (path.parent, path.parent.parent):
        storage.validate_private_path(parent)
    storage.validate_private_path(path)
    task_name = "evernode-init-" + config["name"]
    if docker.inspect_container(task_name):
        raise process.OperationError(
            f"Initialization container {task_name} still exists; inspect it before retrying"
        )
    try:
        return docker.execute_node_compose(
            store,
            config,
            "run",
            "--name",
            task_name,
            "--rm",
            "--no-deps",
            "--workdir",
            "/ever-node/scripts",
            "--entrypoint",
            "/bin/bash",
            "node",
            "/ever-node/scripts/" + script,
            timeout=timeout,
            sensitive=True,
        )
    except BaseException:
        # Killing the Docker client does not stop the server-side container.
        task = docker.inspect_managed_container(task_name, config["name"])
        if task:
            process.execute_command(
                ["docker", "rm", "-f", task_name], timeout=30, sensitive=True
            )
        raise


ANSI_ESCAPE = re.compile(r"\x1b\[[0-9;]*m")
# The reference scripts mark their own diagnostics with these prefixes.
SCRIPT_DIAGNOSTIC = re.compile(r"(###-ERROR|###-WARNING|\+\+\+-WARNING)")
# Twelve or more words in a row is a mnemonic, whatever line it appears on.
MNEMONIC = re.compile(r"(?:\b[a-z]{3,}\b[ \t]+){11,}\b[a-z]{3,}\b")
# There is no DApp mode, so a missing DApp credential is never the reason.
IRRELEVANT_DIAGNOSTIC = re.compile(r"project_id|access_key")


def script_diagnostics(result, limit=10):
    """Return the lines a failing script marked as its own diagnostics.

    Script output is kept off the terminal because a setup command can print a
    seed phrase, but then the one line that says what to do next - which
    transaction still needs signatures, which account is short of funds -
    reaches nobody. Pass on only the lines the script itself marked, without
    anything that could carry a phrase.
    """
    text = (result.stdout or "") + "\n" + (result.stderr or "")
    lines = []
    for line in text.splitlines():
        line = ANSI_ESCAPE.sub("", line).strip()
        if not SCRIPT_DIAGNOSTIC.search(line) or IRRELEVANT_DIAGNOSTIC.search(line):
            continue
        if "seed" in line.lower() or MNEMONIC.search(line):
            continue
        if line not in lines:
            lines.append(line)
    return lines[:limit]


def _record_script_failure(root, script, result):
    """Save a failed script's output privately and return its path."""
    directory = root / "logs" / "validator"
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    name = script.replace("/", "-") + time.strftime("-failed-%Y%m%dT%H%M%SZ.log", time.gmtime())
    path = directory / name
    descriptor = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, "w") as stream:
        for text in (result.stdout, result.stderr):
            stream.write(MNEMONIC.sub("[seed phrase withheld]", text or ""))
    return path


def execute_validator_script(
    store, config, script, *arguments, timeout=300, sensitive=False, variables=None
):
    """Run a reviewed upstream script on the host.

    In Docker mode upstream env.sh intentionally turns its node/CLI calls into
    ``docker exec`` calls.  Running these adapters on the host keeps their
    reference paths and contract logic intact while each workspace stays
    isolated.  User input is passed as argv, never interpolated into a shell.
    """
    if script not in HOST_SCRIPTS:
        raise process.OperationError("Unsupported validator script adapter")
    root = store.node_directory(config["name"])
    path = root / "scripts" / script
    for item in (root, root / "scripts", path):
        storage.validate_private_path(item)
    if script not in OFFLINE_SCRIPTS:
        require_node_console(config)
    else:
        # voting imports this module through wallets, so it is imported here.
        from . import voting

        voting.find_engine()
    environment = os.environ.copy()
    # These scripts otherwise reopen /dev/tty, which is unavailable in the
    # detached process session. The setup command has already collected approval.
    if script in ("DePool_deploy.sh", "stake_to_depool.sh"):
        environment["EVERNODE_APPROVED"] = "yes"
    # Only the names this module sets itself; never caller-supplied secrets.
    for name, value in (variables or {}).items():
        if name not in ("EVERNODE_INITIAL_STAKE",):
            raise process.OperationError(f"Unsupported script variable {name}")
        environment[name] = value
    result = process.execute_command(
        ["bash", path, *arguments],
        cwd=root / "scripts",
        env=environment,
        timeout=timeout,
        sensitive=sensitive,
        check=False,
    )
    if result.returncode:
        # These scripts print addresses, balances and contract state, which is
        # exactly what diagnosing a failure needs, but they are run as
        # sensitive so none of it reaches the terminal. Keep all of it in the
        # node's own private log, and report the lines the script marked as
        # diagnostics so the operator reads the reason without opening a file.
        path = _record_script_failure(root, script, result)
        reported = script_diagnostics(result)
        raise process.OperationError(
            f"{script} failed (exit {result.returncode})"
            + ("\n" + "\n".join(reported) if reported else "")
            + "\nFull output: "
            + str(path)
        )
    return result


def _import_verification_context(store, config):
    root = store.node_directory(config["name"])
    scripts_dir = root / "scripts"
    for item in (
        root,
        scripts_dir,
        scripts_dir / "env.sh",
        scripts_dir / "functions.shinc",
    ):
        storage.validate_private_path(item)
    return scripts_dir


def read_account_status(store, config, address, timeout=60):
    """The account's status as the kit reads it: Active, Uninit, Frozen or
    Nonexist, or None when it cannot be read.

    A deploy goes ahead on None as before, and the deploy script's own check of
    the account decides.
    """
    scripts_dir = _import_verification_context(store, config)
    program = """set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
# A failed read and an account that does not exist both print "None 0 0";
# only the return code tells them apart.
info="$(Get_Account_Info "$EVERNODE_ACCOUNT")"
read -r status _ <<< "$info"
printf "%s\\n" "$status"
"""
    environment = os.environ.copy()
    environment["EVERNODE_ACCOUNT"] = address
    try:
        result = process.execute_command(
            ["bash", "-c", program], cwd=scripts_dir, env=environment, timeout=timeout
        )
    except process.OperationError:
        return None
    lines = result.stdout.strip().splitlines()
    if not lines:
        return None
    return "Nonexist" if lines[-1] == "None" else lines[-1]


def wait_for_active_account(store, config, address, label, timeout=240, interval=5):
    """Wait until a just-deployed contract is Active on chain.

    Deployment is one external message. The account becomes Active only once
    that message executes, so reporting the stage before then lets the next
    documented command run against an account that is still Uninit.
    """
    scripts_dir = _import_verification_context(store, config)
    program = """set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
deadline=$(( $(date +%s) + EVERNODE_WAIT_SECONDS ))
while :; do
    read -r status balance _ <<< "$(Get_Account_Info "$EVERNODE_ACCOUNT")"
    if [[ $status == Active ]];then
        jq -cn --arg s "$status" --arg b "$balance" '{acc_type: $s, balance: $b}'
        exit 0
    fi
    if [[ $(date +%s) -ge $deadline ]];then
        printf "%s\\n" "$status" >&2
        exit 1
    fi
    sleep "$EVERNODE_WAIT_INTERVAL"
done
"""
    environment = os.environ.copy()
    environment["EVERNODE_ACCOUNT"] = address
    environment["EVERNODE_WAIT_SECONDS"] = str(timeout)
    environment["EVERNODE_WAIT_INTERVAL"] = str(interval)
    try:
        result = process.execute_command(
            ["bash", "-c", program],
            cwd=scripts_dir,
            env=environment,
            timeout=timeout + 60,
        )
    except process.OperationError as exc:
        raise process.OperationError(
            f"The {label} at {address} did not become active on chain within "
            f"{timeout}s. Check that it holds enough balance, then run this "
            "command again; a completed deployment is recognized and not repeated."
        ) from exc
    return json.loads((result.stdout.strip().splitlines() or ["{}"])[-1])


def verify_imported_safe(store, config, wallet_address, timeout=300):
    """Read an imported Safe's on-chain custodian keys and threshold."""
    scripts_dir = _import_verification_context(store, config)
    program = """set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
Get_SC_current_state "$EVERNODE_WALLET" >/dev/null
boc="${INPL_ELECTIONS_WORK_DIR}/${EVERNODE_WALLET##*:}.boc"
custodians="$($CALL_CLI -j run --boc "$boc" getCustodians '{}' --abi "$INPL_SafeC_Wallet_ABI")"
parameters="$($CALL_CLI -j run --boc "$boc" getParameters '{}' --abi "$INPL_SafeC_Wallet_ABI")"
jq -cn --argjson c "$custodians" --argjson p "$parameters" \
  '{custodians: $c.custodians, required_signatures: $p.requiredTxnConfirms}'
"""

    environment = os.environ.copy()
    environment["EVERNODE_WALLET"] = wallet_address
    result = process.execute_command(
        ["bash", "-c", program], cwd=scripts_dir, env=environment, timeout=timeout
    )
    try:
        value = json.loads(result.stdout.strip().splitlines()[-1])
        keys = value["custodians"]
        if not isinstance(keys, list) or not keys:
            raise ValueError("No custodians")
        public_keys = []
        for item in keys:
            raw_key = str(item["pubkey"])
            public = int(raw_key, 16 if raw_key.lower().startswith("0x") else 10)
            if not 0 <= public < 2**256:
                raise ValueError("Invalid custodian key")
            public_keys.append(f"{public:064x}")
        signatures = int(value["required_signatures"])
        if not 1 <= signatures <= len(public_keys):
            raise ValueError("Invalid signature threshold")
    except (IndexError, KeyError, TypeError, ValueError) as exc:
        raise process.OperationError(
            "Could not read the Safe's custodians and signature threshold"
        ) from exc
    return {
        "custodians": len(public_keys),
        "required_signatures": signatures,
        "public_keys": public_keys,
    }


SOLO_STAKE_PRELUDE = r"""set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
read -r elector_addr elector_type <<< "$(Get_Current_Elector_Type)"
if [[ $elector_type != fift && $elector_type != solidity ]];then
    echoerr "###-ERROR: unknown elector type ${elector_type}"
    exit 1
fi
# What the elector owes this wallet from rounds that have already finished.
# Owed nothing is the normal state, so a failed read is zero, not a failure
# that aborts the report, unless the caller must know (EVERNODE_CREDIT_REQUIRED).
if ! recoverable=$(Elector_Owes "$EVERNODE_WALLET");then
    if [[ -n ${EVERNODE_CREDIT_REQUIRED:-} ]];then
        echoerr "###-ERROR: could not read what the elector owes ${EVERNODE_WALLET}."
        exit 1
    fi
    recoverable=0
fi
"""

SOLO_STAKE_STATUS = r"""
elections_id="$(Get_Current_Elections_ID)" || elections_id=0
read -r wallet_status wallet_balance _ <<< "$(Get_Account_Info "$EVERNODE_WALLET")"
pending="$(Get_MSIG_Trans_List "$EVERNODE_WALLET")"
jq -cn --arg elector "$elector_addr" --arg type "$elector_type" \
    --arg election "${elections_id:-0}" --arg recoverable "$recoverable" \
    --arg status "$wallet_status" --arg balance "$wallet_balance" \
    --argjson pending "$pending" \
    '{elector: $elector, elector_type: $type, active_election_id: $election,
      recoverable_nanotokens: $recoverable, wallet_status: $status,
      wallet_balance_nanotokens: $balance,
      pending_elector_transactions:
        [$pending.transactions[] | select(.dest == $elector)]}'
"""

# The signing handshake only runs when the wallet needs more than one
# signature, and the threshold is a property of the wallet, not of env.sh: the
# election scripts read it themselves, so a standalone operation has to as well.
READ_SIGNATURE_THRESHOLD = r"""
source ./managed_ops.shinc
signer=${EVERNODE_SIGNER:-$EVERNODE_WALLET}
if ! custodians=$(Get_Account_Custodians_Info "$signer");then
    echoerr "###-ERROR: could not read the wallet's custodians, so it is unknown how many signatures this needs."
    exit 1
fi
read -r Total_Custodians Required_Signs <<< "$custodians"
if [[ ! $Required_Signs =~ ^[0-9]+$ ]] || [[ $Required_Signs -lt 1 ]];then
    echoerr "###-ERROR: the wallet reported no usable signature threshold (${custodians})."
    exit 1
fi
"""

# EVERNODE_WALLET is the account the elector owes. A solo validator's Safe is
# that account and asks the elector itself; a nominator validator's Safe
# (EVERNODE_SIGNER) asks its contract (RECOVER_DEST), which forwards the request
# and receives the stake.
SOLO_STAKE_RECOVER = READ_SIGNATURE_THRESHOLD + r"""
dest=${RECOVER_DEST:-$elector_addr}
value=${RECOVER_VALUE:-1000000000}
if [[ $recoverable -le 0 ]];then
    jq -cn '{recovered_nanotokens: "0", note: "The elector owes this wallet nothing"}'
    exit 0
fi
read -r _ wallet_before _ <<< "$(Get_Account_Info "$EVERNODE_WALLET")"
if ! $CALL_CONS -c "recover_stake ${INPL_ELECTIONS_WORK_DIR}/recover-query.boc";then
    echoerr "###-ERROR: the node could not build a stake recovery request."
    exit 1
fi
payload=$(base64 "${ELECTIONS_WORK_DIR}/recover-query.boc" | tr -d '[:space:]')
if [[ -z $payload ]];then
    echoerr "###-ERROR: the stake recovery request the node built is empty."
    exit 1
fi
request=$(jq -cn --arg dest "$dest" --argjson value "$value" --arg payload "$payload" \
    '{dest: $dest, value: $value, bounce: true, allBalance: false,
      payload: $payload}')
if ! $CALL_CLI message --raw --output "${INPL_ELECTIONS_WORK_DIR}/recover-msg.boc" \
        --lifetime "$MSG_LIFETIME" \
        --sign "${INPL_KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json" ${SIG_ID_OPTION} \
        --abi "$INPL_SafeC_Wallet_ABI" "$signer" submitTransaction \
        "$request" >/dev/null;then
    echoerr "###-ERROR: could not build the wallet transaction for stake recovery."
    exit 1
fi
if ! trans_id=$(Submit_And_Identify "$signer" "$dest" \
        "${INPL_ELECTIONS_WORK_DIR}/recover-msg.boc" "$value" "$payload" \
        "${KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json");then
    echoerr "###-ERROR: the stake recovery request did not reach the wallet."
    exit 1
fi
# Recovered once the elector owes the account less than before and the account
# holds more than before the request, as in a scheduled run.
Complete_And_Await "$trans_id" "$signer" "$VALIDATOR_NAME" \
    "Stake recovery" Effect_Stake_Recovered "$EVERNODE_WALLET" \
    "$recoverable" "$wallet_before" || exit 1
read -r _ wallet_after _ <<< "$(Get_Account_Info "$EVERNODE_WALLET")"
jq -cn --arg requested "$recoverable" --arg before "$wallet_before" \
    --arg after "$wallet_after" --arg id "$trans_id" \
    '{recovered_nanotokens: $requested, transaction_id: $id,
      wallet_balance_before_nanotokens: $before,
      wallet_balance_after_nanotokens: $after}'
"""


WALLET_PENDING = r"""set -eo pipefail
set +u
source ./env.sh
source ./functions.shinc
read -r wallet_status wallet_balance _ <<< "$(Get_Account_Info "$EVERNODE_WALLET")"
pending="$(Get_MSIG_Trans_List "$EVERNODE_WALLET")"
jq -cn --arg status "$wallet_status" \
    --arg balance "$wallet_balance" --argjson pending "$pending" \
    '{wallet_status: $status, wallet_balance_nanotokens: $balance,
      pending_transactions: $pending.transactions}'
"""


def read_wallet_pending(store, config, wallet_address, timeout=300):
    """What a Safe holds and every transaction it has left unsigned.

    A nominator validator's Safe sends to its contract and, once, to the
    contract's deployer; whichever is left half-signed has to be seen to be
    finished, so nothing is filtered by destination.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment["EVERNODE_WALLET"] = wallet_address
    result = process.execute_command(
        ["bash", "-c", WALLET_PENDING],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not read the pending transactions of " + wallet_address
        ) from exc


NOMINATOR_FUND_DEPLOYER = r"""set -eo pipefail
set +u
source ./env.sh
source ./functions.shinc
""" + READ_SIGNATURE_THRESHOLD + r"""
if [[ -z ${FUND_DEST:-} ]] || [[ -z ${FUND_VALUE:-} ]] || [[ -z ${FUND_BUDGET:-} ]];then
    echoerr "###-ERROR: the deployer address, funding value and budget are all required."
    exit 1
fi
# A deployment retried after its funding arrived must not fund the deployer again.
read -r deployer_status deployer_balance _ <<< "$(Get_Account_Info "$FUND_DEST")"
if [[ $deployer_balance =~ ^[0-9]+$ ]] && [[ $deployer_balance -ge $FUND_BUDGET ]];then
    jq -cn --arg status "$deployer_status" --arg balance "$deployer_balance" \
        '{transaction_id: "", deployer_status: $status,
          deployer_balance_nanotokens: $balance, note: "already funded"}'
    exit 0
fi
read -r _ wallet_before _ <<< "$(Get_Account_Info "$EVERNODE_WALLET")"
if [[ $wallet_before -lt $(( FUND_VALUE + 1000000000 )) ]];then
    echoerr "###-ERROR: the wallet holds ${wallet_before} nanotokens, which does not cover ${FUND_VALUE} plus its own fees."
    exit 1
fi
# The deployer does not exist yet, so this transfer must not bounce: a bounce
# would hand the money back and leave nothing to create the contract with.
request=$(jq -cn --arg dest "$FUND_DEST" --argjson value "$FUND_VALUE" \
    '{dest: $dest, value: $value, bounce: false, allBalance: false, payload: ""}')
if ! $CALL_CLI message --raw --output "${INPL_ELECTIONS_WORK_DIR}/nominator-fund.boc" \
        --lifetime "$MSG_LIFETIME" \
        --sign "${INPL_KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json" ${SIG_ID_OPTION} \
        --abi "$INPL_SafeC_Wallet_ABI" "$EVERNODE_WALLET" submitTransaction \
        "$request" >/dev/null;then
    echoerr "###-ERROR: could not build the wallet transaction that funds the deployer."
    exit 1
fi
# The wallet records a transfer without a body as an empty cell, and that is
# what this payment is recognised by among its pending transactions.
empty_body="te6ccgEBAQEAAgAAAA=="
key_file="${KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json"
# A rerun finishes the payment an interrupted run proposed instead of proposing
# a second one. With one signature the payment is never left pending.
trans_id=""
if [[ $Required_Signs -gt 1 ]];then
    trans_id=$(Find_Matching_Pending_Trans "$EVERNODE_WALLET" "$FUND_DEST" \
        "$FUND_VALUE" "$empty_body" "$key_file" "" false) || exit 1
    if [[ -z $trans_id ]];then
        Require_Queue_Space "$EVERNODE_WALLET" "$key_file" || exit 1
    fi
fi
if [[ -z $trans_id ]] && ! trans_id=$(Submit_And_Identify "$EVERNODE_WALLET" "$FUND_DEST" \
        "${INPL_ELECTIONS_WORK_DIR}/nominator-fund.boc" "$FUND_VALUE" "$empty_body" \
        "$key_file" false);then
    echoerr "###-ERROR: the funding transaction did not reach the wallet."
    exit 1
fi
# The budget, not the value sent, is the threshold: the transfer pays its own
# forwarding fee out of what arrives.
Complete_And_Await "$trans_id" "$EVERNODE_WALLET" "$VALIDATOR_NAME" \
    "Funding the nominator deployer" Effect_Account_Balance_At_Least \
    "$FUND_DEST" "$FUND_BUDGET" || exit 1
read -r deployer_status deployer_balance _ <<< "$(Get_Account_Info "$FUND_DEST")"
jq -cn --arg id "${trans_id:-}" --arg status "$deployer_status" \
    --arg balance "$deployer_balance" \
    '{transaction_id: $id, deployer_status: $status,
      deployer_balance_nanotokens: $balance}'
"""


def fund_nominator_deployer(
    store, config, wallet_address, deployer, value, budget, timeout=900
):
    """Send the one-shot deployer its funds from the node's own Safe.

    The Safe is the wallet this mode already uses to instruct the contract, so
    the deployment is signed the same way every other wallet operation is -
    including the multi-custodian handshake, which a deployment needs as much
    as a bid does.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment.update(
        {
            "EVERNODE_WALLET": wallet_address,
            "FUND_DEST": deployer,
            "FUND_VALUE": str(value),
            "FUND_BUDGET": str(budget),
        }
    )
    result = process.execute_command(
        ["bash", "-c", NOMINATOR_FUND_DEPLOYER],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not confirm that the nominator deployer was funded"
        ) from exc


# The proxy top-up each run's preparation makes before the tick, run on its
# own: a proxy that holds less than 1.92 tokens (TOPUP_THRESHOLD in
# prepare_elections.sh) once it pays the storage it owes gets 5 tokens plus
# that storage from the Safe. One JSON line per proxy on stdout; the top-up's
# own progress goes to stderr.
PROXY_TOP_UP = r"""set -o pipefail
set +u
source ./env.sh
source ./functions.shinc
threshold=1920000000
for proxy in "$EVERNODE_PROXY0" "$EVERNODE_PROXY1"; do
    if ! info="$(Get_Account_Info "$proxy")";then
        jq -cn --arg proxy "$proxy" '{proxy: $proxy, status: null, top_up: "none"}'
        continue
    fi
    read -r status balance paid <<< "$info"
    [[ $balance =~ ^[0-9]+$ ]] || balance=0
    owed=$(Proxy_Storage_Owed "$paid")
    top_up=none
    if [[ $status == "Active" ]] && (( balance - owed < threshold ));then
        if top_app_account "$proxy" $((5 * 1000000000)) "$EVERNODE_WALLET" >&2;then
            top_up=done
        else
            top_up=failed
        fi
    fi
    jq -cn --arg proxy "$proxy" --arg status "$status" --argjson balance "$balance" \
        --argjson owed "$owed" --arg top_up "$top_up" \
        '{proxy: $proxy, status: $status, balance_nanotokens: $balance,
          owed_nanotokens: $owed, top_up: $top_up}'
done
"""


def top_up_proxies(store, config, proxies, wallet_address, timeout=1200):
    """Top up the DePool's proxies that run low, as each run's preparation does
    before the tick: one result per proxy, its top_up "none", "done" or
    "failed". The kit's own lines for a top-up that failed come back as
    `errors`."""
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment.update(
        {
            "EVERNODE_WALLET": wallet_address,
            "EVERNODE_PROXY0": proxies[0],
            "EVERNODE_PROXY1": proxies[1],
        }
    )
    result = process.execute_command(
        ["bash", "-c", PROXY_TOP_UP],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        entries = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
    except ValueError as exc:
        raise process.OperationError("Could not read the result of the proxy top-up") from exc
    if len(entries) != len(proxies):
        raise process.OperationError("Could not read the result of the proxy top-up")
    errors = [line.strip() for line in result.stderr.splitlines() if "ERROR" in line]
    for entry in entries:
        if entry.get("top_up") == "failed":
            entry["errors"] = errors
    return entries


ELECTOR_CREDIT_STATUS = r"""
elections_id="$(Get_Current_Elections_ID)" || elections_id=0
jq -cn --arg elector "$elector_addr" --arg type "$elector_type" \
    --arg election "${elections_id:-0}" --arg recoverable "$recoverable" \
    '{elector: $elector, elector_type: $type, active_election_id: $election,
      recoverable_nanotokens: $recoverable}'
"""


def read_elector_credit(store, config, address, timeout=300, *, required=False):
    """Read what the elector owes one address, which need not be a wallet.

    A nominator contract holds the stake, so the credit is recorded against
    the contract rather than against a multisig. This asks only the elector,
    without the multisig getters a Safe would answer. A read that fails counts
    as nothing owed, unless `required`: then it is refused.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment["EVERNODE_WALLET"] = address
    if required:
        environment["EVERNODE_CREDIT_REQUIRED"] = "1"
    result = process.execute_command(
        ["bash", "-c", SOLO_STAKE_PRELUDE + ELECTOR_CREDIT_STATUS],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not read what the elector owes " + address
        ) from exc


KIT_PRELUDE = r"""set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
"""

# The elections whose stakes the elector still holds, each with the time it unfreezes them. The
# elector sets that time itself, when it sees the set retire, so only its own list says when a
# stake is free. A FunC elector lists them in pairs; the Solidity one in its state's map.
ELECTOR_PAST_ELECTIONS = KIT_PRELUDE + r"""
result=$(Get_Current_Elector_Type) || { echoerr "###-ERROR: could not read the elector."; exit 1; }
read -r elector type <<< "$result"
boc="${INPL_ELECTIONS_WORK_DIR}/${elector##*:}.boc"
case $type in
    fift)
        answer=$($CALL_CLI runget --boc "$boc" past_elections_list 2>&1) \
            || { echoerr "###-ERROR: the elector did not list its past elections."; exit 1; }
        past=$(grep "Result:" <<< "$answer" | sed 's/^Result: //' | jq -c '
            def pairs: if . == null then empty else .[0], (.[1] | pairs) end;
            [.[0] | pairs | {id: .[0], unfreeze_at: .[1]}]')
        ;;
    solidity)
        answer=$($CALL_CLI -j run --boc "$boc" get '{}' --abi "${INPL_Elector_ABI}" 2>&1) \
            || { echoerr "###-ERROR: the elector did not list its past elections."; exit 1; }
        past=$(jq -c '[.past_elections | to_entries[] | {id: .key, unfreeze_at: .value.unfreeze_at}]' <<< "$answer")
        ;;
    *)
        echoerr "###-ERROR: unknown elector type ${type}"
        exit 1
        ;;
esac
[[ -n $past ]] || { echoerr "###-ERROR: the elector's past elections could not be read."; exit 1; }
jq -cn --argjson past "$past" '{past_elections: $past}'
"""


def read_elector_past_elections(store, config, timeout=300):
    """The elections whose stakes the elector still holds: each one's id, which is the start of
    the set it elected, and when the elector unfreezes it. Refused when it cannot be read."""
    scripts_dir = _import_verification_context(store, config)
    result = process.execute_command(
        ["bash", "-c", ELECTOR_PAST_ELECTIONS], cwd=scripts_dir, env=os.environ.copy(), timeout=timeout
    )

    def number(value):
        text = str(value)
        return int(text, 16) if text.startswith("0x") else int(text)

    try:
        listed = json.loads(result.stdout.strip().splitlines()[-1])["past_elections"]
        return [{"id": number(item["id"]), "unfreeze_at": number(item["unfreeze_at"])} for item in listed]
    except (IndexError, KeyError, TypeError, ValueError) as exc:
        raise process.OperationError("Could not read the elector's past elections") from exc


# The kit's search answers with an exit code; each one is a different state.
OPEN_BID_STATUS = r"""
status=0
found=$(Elector_ADNL_Search "$EVERNODE_ADNL") || status=$?
case $status in
    0) read -r stake _ <<< "$found"
       jq -cn --arg stake "$stake" '{status: "found", stake: $stake}' ;;
    3) jq -cn '{status: "closed"}' ;;
    4) jq -cn '{status: "absent"}' ;;
    *) jq -cn '{status: "unreadable"}' ;;
esac
"""


def read_open_bid(store, config, adnl, timeout=300):
    """Find the bid made with one validator key in the election open now.

    The elector lists a bid under the key's ADNL address, in the same search
    the election run uses to see whether it has already bid. Returns the
    status (found, absent, closed or unreadable) and, when found, the stake as
    the elector reports it: hex from the FunC elector, decimal from the
    Solidity one.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment["EVERNODE_ADNL"] = adnl
    result = process.execute_command(
        ["bash", "-c", KIT_PRELUDE + OPEN_BID_STATUS],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not read the open election's bids"
        ) from exc


def read_solo_stake_state(store, config, wallet_address, timeout=300):
    """Read what the elector and the Safe say about a solo validator's stake.

    Every value is a getter or an account read, so this is a report: the stake
    the elector still owes this wallet, whether an election is open, the Safe's
    balance, and any transaction to the elector that is still unsigned.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment["EVERNODE_WALLET"] = wallet_address
    result = process.execute_command(
        ["bash", "-c", SOLO_STAKE_PRELUDE + SOLO_STAKE_STATUS],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not read the elector and wallet state for this validator"
        ) from exc


def recover_solo_stake(
    store, config, wallet_address, *, signer=None, destination=None, value=None,
    timeout=900,
):
    """Ask the elector to return finished rounds, and see the balance rise.

    This is the same request the scheduled election preparation makes, sent on
    its own so it does not have to wait for an election window. It submits one
    transaction and signs it through against the wallet's own record of who has
    signed, exactly as every other operation does.

    `wallet_address` is the account the elector owes. A nominator validator
    names its Safe as `signer` and its contract as `destination`, with the
    `value` an instruction to the contract carries.
    """
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment["EVERNODE_WALLET"] = wallet_address
    for name, item in (
        ("EVERNODE_SIGNER", signer), ("RECOVER_DEST", destination), ("RECOVER_VALUE", value),
    ):
        if item is not None:
            environment[name] = str(item)
    result = process.execute_command(
        ["bash", "-c", SOLO_STAKE_PRELUDE + SOLO_STAKE_RECOVER],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
        sensitive=True,
        check=False,
    )
    if result.returncode:
        path = _record_script_failure(
            store.node_directory(config["name"]), "stake-recover", result
        )
        reported = script_diagnostics(result)
        raise process.OperationError(
            "Stake recovery did not complete"
            + ("\n" + "\n".join(reported) if reported else "")
            + "\nFull output: "
            + str(path)
        )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError("Could not read the recovery result") from exc


# wallet send: one transfer from the node's Safe, built, submitted and signed
# as every operation from the Safe is. Its effect is the Safe's own payment: a
# balance below the one before the send. A transfer that bounces back returns
# its value but not its fees, so the effect stays. That holds only for a
# transfer the Safe can pay: one it cannot is dropped without a trace ("ignore
# errors") while the Safe still pays its fees, so the amount has to leave
# behind everything the Safe pays first. Nothing is read at the destination,
# and nothing pending is resumed: a rerun submits a new transfer.
SAFE_SEND = r"""set -eo pipefail
set +u
source ./env.sh
source ./functions.shinc
""" + READ_SIGNATURE_THRESHOLD + r"""
if [[ ! ${SEND_DEST:-} =~ ^(-1|0):[0-9a-f]{64}$ ]] || [[ ! ${SEND_VALUE:-} =~ ^[1-9][0-9]*$ ]] \
        || [[ ${SEND_BOUNCE:-} != true && ${SEND_BOUNCE:-} != false ]];then
    echoerr "###-ERROR: the destination, the value and the bounce flag are all required."
    exit 1
fi
if ! info=$(Get_Account_Info "$EVERNODE_WALLET");then
    echoerr "###-ERROR: could not read the Safe, so nothing was sent."
    exit 1
fi
read -r wallet_status wallet_before last_paid <<< "$info"
if [[ $wallet_status != Active ]] || [[ ! $wallet_before =~ ^[0-9]+$ ]];then
    echoerr "###-ERROR: the Safe reads as ${wallet_status:-unknown}, not Active, so nothing was sent."
    exit 1
fi
# What the Safe pays before the transfer leaves it, kept back from the amount:
# each signature is a message it pays for (about 0.17 token in the masterchain),
# and a masterchain Safe first pays the storage it owes since its last
# transaction, which the balance above does not show yet.
# Shown cut to 3 decimals, not rounded, so the numbers add up to the "at most".
tokens() { awk -v n="$1" 'BEGIN { printf "%.3f", int(n / 1000000) / 1000 }'; }
owed=0
if [[ $EVERNODE_WALLET == -1:* ]];then
    if [[ ! $last_paid =~ ^[1-9][0-9]*$ ]];then
        echoerr "###-ERROR: could not read when the Safe last paid for its storage, so nothing was sent."
        exit 1
    fi
    since=$(( $(date +%s) - last_paid ))
    [[ $since -gt 0 ]] || since=0
    # Counted the way Proxy_Storage_Owed counts a proxy's: a Safe's state rounded
    # up (70 to 75 cells and 34,000 to 35,000 bits with up to 3 custodians) at
    # the masterchain prices in force now, but never less than 0.2 token a day,
    # about twice what a Safe pays at mainnet's prices (0.09 a day).
    owed=$(( since * 200000000 / 86400 ))
    prices="$($CALL_CONS -jc 'getconfig 18' 2>/dev/null | jq -r --argjson now "$(date +%s)" \
        '[.p18[] | select(.utime_since <= $now)] | last | "\(.mc_bit_price_ps_dec) \(.mc_cell_price_ps_dec)"' \
        2>/dev/null)" || prices=""
    if [[ $prices =~ ^[0-9]+\ [0-9]+$ ]];then
        read -r bit_price cell_price <<< "$prices"
        priced=$(echo "($since * (50000 * $bit_price + 100 * $cell_price) + 65535) / 65536" | ${CALL_BC:-bc})
        if [[ $priced =~ ^[0-9]+$ ]];then
            # Past what bash arithmetic holds: far over any balance, which then refuses.
            [[ ${#priced} -lt 19 ]] || priced=999999999999999999
            [[ $priced -le $owed ]] || owed=$priced
        fi
    fi
fi
reserve=$(( Required_Signs * 1000000000 + owed ))
if [[ $wallet_before -lt $(( SEND_VALUE + reserve )) ]];then
    most=$(( (wallet_before - reserve) / 1000000000 ))
    storage=""
    # Under 0.001 token it would read as 0.000: not worth a word.
    [[ $owed -lt 1000000 ]] || storage=" and $(tokens "$owed") for the storage it owes since its last transaction"
    if [[ $most -ge 1 ]];then
        can="It can send at most ${most} tokens now"
    else
        can="It cannot send a whole token now"
    fi
    echoerr "###-ERROR: the Safe holds $(tokens "$wallet_before") tokens and keeps back $(tokens "$reserve"): 1 token for each of the ${Required_Signs} signature(s) it needs${storage}. ${can}, so nothing was sent."
    exit 1
fi
request=$(jq -cn --arg dest "$SEND_DEST" --argjson value "$SEND_VALUE" \
    --argjson bounce "$SEND_BOUNCE" \
    '{dest: $dest, value: $value, bounce: $bounce, allBalance: false, payload: ""}')
if ! $CALL_CLI message --raw --output "${INPL_ELECTIONS_WORK_DIR}/wallet-send.boc" \
        --lifetime "$MSG_LIFETIME" \
        --sign "${INPL_KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json" ${SIG_ID_OPTION} \
        --abi "$INPL_SafeC_Wallet_ABI" "$EVERNODE_WALLET" submitTransaction \
        "$request" >/dev/null;then
    echoerr "###-ERROR: could not build the Safe transaction for the send, so nothing was sent."
    exit 1
fi
# The Safe records a transfer without a body as an empty cell, and that is how
# this one is recognised among its pending transactions.
empty_body="te6ccgEBAQEAAgAAAA=="
key_file="${KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json"
if [[ $Required_Signs -gt 1 ]];then
    Require_Queue_Space "$EVERNODE_WALLET" "$key_file" || exit 1
fi
# The kit's own lines name depool confirm and stake confirm for pending entries
# of stake operations; for a send, signing a waiting one pays a second time.
waiting="A transfer left waiting for signatures expires an hour after it was made: run the send again for a new one, and do not sign the waiting one with depool confirm or stake confirm --force, which would send it too."
if ! trans_id=$(Submit_And_Identify "$EVERNODE_WALLET" "$SEND_DEST" \
        "${INPL_ELECTIONS_WORK_DIR}/wallet-send.boc" "$SEND_VALUE" "$empty_body" \
        "$key_file" "$SEND_BOUNCE");then
    echoerr "###-ERROR: nothing was transferred. ${waiting}"
    exit 1
fi
if ! Complete_And_Await "$trans_id" "$EVERNODE_WALLET" "$VALIDATOR_NAME" \
        "The send" Effect_Account_Balance_At_Most "$EVERNODE_WALLET" \
        "$(( wallet_before - 1 ))";then
    [[ $Required_Signs -le 1 ]] || echoerr "###-ERROR: ${waiting}"
    exit 1
fi
wallet_after=""
if info=$(Get_Account_Info "$EVERNODE_WALLET");then
    read -r _ wallet_after _ <<< "$info"
fi
jq -cn --arg id "${trans_id:-}" --arg before "$wallet_before" \
    --arg after "$wallet_after" \
    '{transaction_id: $id, wallet_balance_before_nanotokens: $before,
      wallet_balance_after_nanotokens: $after}'
"""


def send_from_safe(
    store, config, wallet_address, destination, value, bounce, timeout=900
):
    """Send VALUE nanotokens from the node's Safe to DESTINATION, with or
    without bounce, and return once the Safe has paid it (wallet send)."""
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment.update(
        {
            "EVERNODE_WALLET": wallet_address,
            "SEND_DEST": destination,
            "SEND_VALUE": str(value),
            "SEND_BOUNCE": "true" if bounce else "false",
        }
    )
    result = process.execute_command(
        ["bash", "-c", SAFE_SEND],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
        sensitive=True,
        check=False,
    )
    if result.returncode:
        path = _record_script_failure(
            store.node_directory(config["name"]), "wallet-send", result
        )
        reported = script_diagnostics(result)
        # The program exits 1 where it decides to stop, and the kit reports a
        # failure only once nothing it sent can still go out (OP-3). Any other
        # exit is a program stopped from outside, with a message maybe in flight.
        advice = (
            "Nothing it sent can still go out; if a line above says the state is "
            "unknown, check the Safe in an explorer before sending again."
            if result.returncode == 1
            else "It stopped before it finished: wait a minute and check the Safe "
            "in an explorer before sending again."
        )
        raise process.OperationError(
            "The send did not complete"
            + ("\n" + "\n".join(reported) if reported else "")
            + "\n"
            + advice
            + "\nFull output: "
            + str(path)
        )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError(
            "Could not read the result of the send; check the Safe in an explorer "
            "before sending again"
        ) from exc


def read_depool_state(store, config, depool_address, wallet_address, timeout=300):
    """Read DePool settings, rounds, pending Safe transactions and own stake.

    Every value comes from a contract getter, so this is a read-only operator
    report. A participant that holds no stake is reported, not treated as an
    error, because that is the normal state after a completed withdrawal.
    """
    scripts_dir = _import_verification_context(store, config)
    program = """set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
info="$(Get_DP_Info "$EVERNODE_DEPOOL")"
rounds="$(Get_DP_Rounds "$EVERNODE_DEPOOL")"
pending="$(Get_MSIG_Trans_List "$EVERNODE_WALLET")"
participants="$(Get_DP_Parts_List "$EVERNODE_DEPOOL")"
balance="$(Get_DP_Self_Balance "$EVERNODE_DEPOOL")"
if jq -e --arg wallet "$EVERNODE_WALLET" \
        '.participants | index($wallet) != null' <<< "$participants" >/dev/null; then
    participant="$(Get_DP_Part_Info "$EVERNODE_DEPOOL" "$EVERNODE_WALLET")"
else
    participant='null'
fi
jq -cn --argjson i "$info" --argjson r "$rounds" --argjson p "$pending" \
       --argjson s "$participant" --arg b "$balance" \
  '{depool: $i, rounds: $r, pending: $p, participant: $s, self_balance: $b}'
"""

    environment = os.environ.copy()
    environment["EVERNODE_DEPOOL"] = depool_address
    environment["EVERNODE_WALLET"] = wallet_address
    result = process.execute_command(
        ["bash", "-c", program], cwd=scripts_dir, env=environment, timeout=timeout
    )
    try:
        value = json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError("Could not read DePool state") from exc
    rounds = value.get("rounds")
    rounds = list(rounds.get("rounds", {}).values()) if isinstance(rounds, dict) else []
    participant = value.get("participant")
    pending = value.get("pending")
    pending = pending.get("transactions", []) if isinstance(pending, dict) else []
    return {
        "pool_closed": value.get("depool", {}).get("poolClosed"),
        "validator_wallet": value.get("depool", {}).get("validatorWallet"),
        "self_balance_tokens": value.get("self_balance"),
        "participant_reward_fraction": value.get("depool", {}).get(
            "participantRewardFraction"
        ),
        "proxies": value.get("depool", {}).get("proxies"),
        "rounds": sorted(rounds, key=lambda item: int(item.get("id", 0))),
        "pending_wallet_transactions": pending,
        "own_stake": participant,
        "own_total_nanotokens": (
            participant.get("total") if isinstance(participant, dict) else None
        ),
        "own_pending_withdrawal_nanotokens": (
            participant.get("withdrawValue") if isinstance(participant, dict) else None
        ),
        "own_reinvest": (
            participant.get("reinvest") if isinstance(participant, dict) else None
        ),
    }


# depool terminate: the DePool's own terminator(), which only its deployment key may call. The
# node sends the external message; whether the DePool closed is read back afterwards.
DEPOOL_TERMINATOR = KIT_PRELUDE + r"""
if ! $CALL_CLI message --raw --output "${INPL_ELECTIONS_WORK_DIR}/terminator-msg.boc" \
        --lifetime "$MSG_LIFETIME" --sign "${INPL_KEYS_DIR}/depool.keys.json" ${SIG_ID_OPTION} \
        --abi "$INPL_DePool_ABI" "$EVERNODE_DEPOOL" terminator '{}' >/dev/null;then
    echoerr "###-ERROR: could not build the DePool's terminator call."
    exit 1
fi
result="$(Send_File_To_BC "${INPL_ELECTIONS_WORK_DIR}/terminator-msg.boc")" || exit 1
if [[ $result != success ]];then
    echoerr "###-ERROR: the node did not take the terminator call."
    exit 1
fi
"""

# depool terminate: one ticktock() from the Safe, as each election run's preparation sends it,
# signed through and waited for until the DePool has run it: its account's last storage payment
# is later than before, or the account is gone because the tick let it self-destruct.
DEPOOL_TICK = KIT_PRELUDE + READ_SIGNATURE_THRESHOLD + r"""
value=1000000000
payload="te6ccgEBAQEABgAACCiAmCM="
function Effect_DePool_Ticked() {
    local info status paid
    info=$(Get_Account_Info "$1") || return 2
    read -r status _ paid <<< "$info"
    [[ $status == None ]] && return 0
    [[ $paid =~ ^[0-9]+$ ]] || return 2
    [[ $paid -gt $2 ]]
}
read -r _ _ before <<< "$(Get_Account_Info "$EVERNODE_DEPOOL")"
[[ $before =~ ^[0-9]+$ ]] || before=0
request=$(jq -cn --arg dest "$EVERNODE_DEPOOL" --argjson value "$value" --arg payload "$payload" \
    '{dest: $dest, value: $value, bounce: true, allBalance: false, payload: $payload}')
if ! $CALL_CLI message --raw --output "${INPL_ELECTIONS_WORK_DIR}/tik-msg.boc" \
        --lifetime "$MSG_LIFETIME" \
        --sign "${INPL_KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json" ${SIG_ID_OPTION} \
        --abi "$INPL_SafeC_Wallet_ABI" "$EVERNODE_WALLET" submitTransaction \
        "$request" >/dev/null;then
    echoerr "###-ERROR: could not build the wallet transaction for the DePool's tick."
    exit 1
fi
if ! trans_id=$(Submit_And_Identify "$EVERNODE_WALLET" "$EVERNODE_DEPOOL" \
        "${INPL_ELECTIONS_WORK_DIR}/tik-msg.boc" "$value" "$payload" \
        "${KEYS_DIR}/${VALIDATOR_NAME}_1.keys.json");then
    echoerr "###-ERROR: the tick did not reach the wallet."
    exit 1
fi
Complete_And_Await "$trans_id" "$EVERNODE_WALLET" "$VALIDATOR_NAME" \
    "The DePool's tick" Effect_DePool_Ticked "$EVERNODE_DEPOOL" "$before" || exit 1
jq -cn --arg id "$trans_id" '{transaction_id: $id}'
"""


def _run_depool_program(store, config, program, label, environment_values, timeout):
    """Run one of the DePool programs above; refused with the kit's own error lines."""
    scripts_dir = _import_verification_context(store, config)
    environment = os.environ.copy()
    environment.update(environment_values)
    result = process.execute_command(
        ["bash", "-c", program],
        cwd=scripts_dir,
        env=environment,
        timeout=timeout,
        sensitive=True,
        check=False,
    )
    if result.returncode:
        path = _record_script_failure(store.node_directory(config["name"]), label, result)
        reported = script_diagnostics(result)
        raise process.OperationError(
            f"The DePool's {label.removeprefix('depool-')} did not complete"
            + ("\n" + "\n".join(reported) if reported else "")
            + "\nFull output: "
            + str(path)
        )
    return result


def send_depool_terminator(store, config, depool_address, timeout=300):
    """Send the DePool's terminator(), signed with its deployment key from keys/."""
    _run_depool_program(
        store, config, DEPOOL_TERMINATOR, "depool-terminator", {"EVERNODE_DEPOOL": depool_address}, timeout
    )


def tick_depool(store, config, depool_address, wallet_address, timeout=900):
    """Send the DePool one ticktock() from the Safe and wait until it has run."""
    result = _run_depool_program(
        store, config, DEPOOL_TICK, "depool-tick",
        {"EVERNODE_DEPOOL": depool_address, "EVERNODE_WALLET": wallet_address}, timeout,
    )
    try:
        return json.loads(result.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError) as exc:
        raise process.OperationError("Could not read the result of the DePool's tick") from exc


def verify_imported_depool(store, config, depool_address, timeout=300):
    """Read an imported DePool and check which wallet it uses."""
    scripts_dir = _import_verification_context(store, config)
    program = """set -eo pipefail
# The reference scripts intentionally allow unset optional variables.
set +u
source ./env.sh
source ./functions.shinc
info="$(Get_DP_Info "$EVERNODE_DEPOOL")"
jq -er '.validatorWallet' <<< "$info"
"""

    environment = os.environ.copy()
    environment["EVERNODE_DEPOOL"] = depool_address
    result = process.execute_command(
        ["bash", "-c", program], cwd=scripts_dir, env=environment, timeout=timeout
    )
    lines = result.stdout.strip().splitlines()
    if not lines:
        raise process.OperationError(f"The DePool {depool_address} named no validator wallet")
    return {"address": depool_address, "validator_wallet": lines[-1]}
