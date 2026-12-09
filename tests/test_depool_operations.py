"""Exercise the real DePool stake operations against a simulated Safe boundary.

These reference functions prompt on /dev/tty and, with more than one required
signature, only print the remaining Sign_Trans.sh command. Both make them
unusable from a managed, detached session, so the managed path is covered here.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "evernode/vendor/ever-validator/scripts"

# Each operation: the call the dispatcher makes, and the DePool state once the
# operation has actually been accepted. Signing is not the effect -- the
# confirmation that executes the wallet transaction ends in an internal message
# the DePool can still refuse -- so a stub that only records signatures would
# not tell a working operation from a silently refused one.
PENDING_WITHDRAWAL = '{"stakes":{"0":"50000000000000"},"total":"50000000000000",' \
                     '"withdrawValue":"100000000000","reinvest":false}'
# The submitting custodian of the fixture, and the value each operation puts
# on its transfer, which is what Submit_And_Identify matches on.
CUSTODIAN_PUBLIC = "8a" + "1d" * 31
CUSTODIAN_CREATOR = str(int(CUSTODIAN_PUBLIC, 16))
# The wallet decides who still owes a signature from a bitmask over custodian
# indices, so the fixture needs a real custodian set: one key file per
# custodian, matched to its index by its own public key and nothing else.
CUSTODIAN_KEYS = [CUSTODIAN_PUBLIC, "b7" + "2e" * 31, "c4" + "3f" * 31]
CUSTODIAN_SET = json.dumps({
    "custodians": [
        {"index": str(index), "pubkey": str(int(public, 16))}
        for index, public in enumerate(CUSTODIAN_KEYS)
    ]
})
SUBMIT_VALUE = {
    "withdraw_part_stake": "500000000",
    "withdraw_entire_stake": "500000000",
    "cancel_withdrawal": "500000000",
    "remove_stake": "100500000000",
    "replenish_depool": "20000000000",
}
BEFORE = '{"stakes":{"0":"50000000000000"},"total":"50000000000000",' \
         '"withdrawValue":"0","reinvest":true}'
OPERATIONS = {
    "withdraw_part_stake": (
        "withdraw_part_stake 0:depool validator 100",
        '{"stakes":{"0":"50000000000000"},"total":"50000000000000",'
        '"withdrawValue":"100000000000","reinvest":true}',
        "20000000000",
    ),
    "withdraw_entire_stake": (
        "withdraw_entire_stake 0:depool validator",
        '{"stakes":{"0":"50000000000000"},"total":"50000000000000",'
        '"withdrawValue":"0","reinvest":false}',
        "20000000000",
    ),
    # A cancellation only makes sense when a withdrawal is actually pending,
    # so this one starts from a different state: its effect is the return to
    # the ordinary one, which would be invisible if it started there.
    "cancel_withdrawal": (
        "cancel_withdrawal 0:depool validator",
        BEFORE,
        "20000000000",
        PENDING_WITHDRAWAL,
    ),
    "remove_stake": (
        "remove_stake 0:depool validator 100",
        '{"stakes":{"0":"49900000000000"},"total":"49900000000000",'
        '"withdrawValue":"0","reinvest":true}',
        "20000000000",
    ),
    "replenish_depool": (
        "replenish_depool 0:depool validator 20",
        BEFORE,
        "39500000000",
    ),
}

HARNESS = r"""
source "$MANAGED_OPS"
source "$OPERATION_SOURCE"
KEYS_DIR="$TEST_ROOT"; INPL_KEYS_DIR="$TEST_ROOT"
INPL_ELECTIONS_WORK_DIR="$TEST_ROOT"; ELECTIONS_WORK_DIR="$TEST_ROOT"
INPL_SafeC_Wallet_ABI=safe.abi; INPL_DePool_ABI=depool.abi; SIG_ID_OPTION=""
# Reading the custodian set needs the wallet ABI on disk, the same as reading
# the pending list does on a real node.
SafeC_Wallet_ABI="$TEST_ROOT/safe.abi"; : >"$SafeC_Wallet_ABI"
CALL_BC=bc; CALL_CLI=fake_cli
Required_Signs=$TEST_REQUIRED
DEPOOL_STAKE_FEE_NANO=500000000
Depool_BalanceThreshold=45000000000; Depool_Self_Balance=20000000000
Current_Depool_Info='{"minStake":"10000000000"}'
MSIG_AMOUNT=100000000000000
MSG_LIFETIME=1
BoldText=""; NormText=""
# The wait polls for real, so keep it quick and bounded well inside the
# subprocess timeout; a hang here is a failure worth seeing, not one to wait on.
EFFECT_POLL_INTERVAL=1; EFFECT_WAIT_MAX=4; EFFECT_MIN_WAIT=1
LC_Send_MSG_Timeout=1
fake_cli() {
    case "$*" in
        '-j body '*) echo '{"Message":"payload"}';;
        '-j decode msg '*) echo '{"Body":"body"}';;
        *' getParameters '*) echo '{"expirationTime":"3600"}';;
        *' getCustodians '*) printf '%s\n' "$TEST_CUSTODIANS";;
        *) echo '{}';;
    esac
}
Get_SC_current_state() { echo "written StateInit of account"; }
# The DePool answers with the operation's effect only once a message that
# executes the wallet transaction has actually been sent.
Accepted() { [[ -f "$TEST_ROOT/accepted" ]]; }
Get_DP_Part_Info() { if Accepted; then echo "$TEST_PART_AFTER"; else echo "$TEST_PART_BEFORE"; fi; }
Get_DP_Parts_List() { echo '{"participants":["0:wallet"]}'; }
Get_DP_Self_Balance() {
    if Accepted; then DP_balance_nT="$TEST_BALANCE_AFTER"; else DP_balance_nT=20000000000; fi
    echo "scale=3; $DP_balance_nT / 1000000000" | bc
}
# The wallet queue: whatever the case staged, plus this operation's own entry
# once it has been delivered. Submit_And_Identify has to find that entry by
# matching its content, so the entry has to be a real one.
Get_MSIG_Trans_List() {
    local extra="[]" mask signs gone=""
    # Custodian 0 submitted, so its bit is set from the start -- which is why
    # counting signatures cannot say which key still owes one.
    mask=$(cat "$TEST_ROOT/mask" 2>/dev/null || echo 1)
    signs=$(cat "$TEST_ROOT/signs" 2>/dev/null || echo 1)
    [[ -f "$TEST_ROOT/executed" ]] && gone=yes
    if [[ -f "$TEST_ROOT/trace" ]] && grep -q submitted "$TEST_ROOT/trace" \
            && [[ $Required_Signs -gt 1 ]]; then
        extra="[{\"id\":\"$TEST_TRANS_ID\",\"creator\":\"$TEST_CREATOR\",\"dest\":\"0:depool\",\"payload\":\"payload\",\"value\":\"$TEST_SUBMIT_VALUE\",\"bounce\":true,\"sendFlags\":\"3\"}]"
    fi
    # A transaction leaves the list when the last signature executes it, which
    # is the only reason it may leave while still inside its lifetime.
    jq -c --argjson extra "$extra" --arg mask "$mask" --arg signs "$signs" \
        --arg req "$Required_Signs" --arg creator "$TEST_CREATOR" --arg gone "$gone" \
        '.transactions += $extra
         | .transactions |= map(. + {confirmationsMask: $mask, signsRequired: $req,
                                     signsReceived: $signs})
         | if $gone == "yes"
           then .transactions |= map(select(.creator != $creator))
           else . end' "$TEST_ROOT/pending.json"
}
# Submit_And_Identify delivers the file and then identifies its own entry by
# content, so the stub is the delivery and the wallet queue answers the rest.
Send_File_To_BC() {
    echo "submitted" >>"$TEST_ROOT/trace"
    # With one required signature the submit transfers inline, so delivery is
    # itself the message that takes effect and no entry is ever created.
    [[ $Required_Signs -le 1 ]] && touch "$TEST_ROOT/accepted"
    printf "%s\n" success
}
Send_MSIG_Trans_Confirmation() {
    local index mask signs
    echo "signed:$1:$3" >>"$TEST_ROOT/trace"
    index=${3#validator_}; index=$(( ${index%%.*} - 1 ))
    mask=$(cat "$TEST_ROOT/mask" 2>/dev/null || echo 1)
    signs=$(cat "$TEST_ROOT/signs" 2>/dev/null || echo 1)
    # A custodian that has already signed is rejected before tvm.accept(), so
    # the wallet is left exactly as it was and no block records the attempt.
    if (( (mask >> index) & 1 ));then
        printf "%s\n" success
        return 0
    fi
    printf "%s\n" "$(( mask | (1 << index) ))" >"$TEST_ROOT/mask"
    printf "%s\n" "$(( signs + 1 ))" >"$TEST_ROOT/signs"
    if [[ $((signs + 1)) -ge $Required_Signs ]];then
        touch "$TEST_ROOT/executed"
        touch "$TEST_ROOT/accepted"
    fi
    printf "%s\n" success
}
echoerr() { echo "$*" >&2; }
"""


@unittest.skipUnless(
    shutil.which("bash") and shutil.which("jq") and shutil.which("bc"),
    "Requires bash, jq and bc",
)
class DePoolOperationTests(unittest.TestCase):
    def run_operation(self, name, *, approved=True, required=2, signing_fails=False,
                      pending=0, pending_value="500000000", refused=False,
                      transaction_id=None, already_effected=False, wallet=None):
        entry = OPERATIONS[name]
        call, after, balance_after = entry[:3]
        before = entry[3] if len(entry) > 3 else BEFORE
        if refused:
            # The wallet transaction executed, but its internal message was
            # refused, so the DePool's state never changes. This is the case no
            # signature count can detect.
            after, balance_after = before, "20000000000"
        if transaction_id is None:
            # A plausible id: SafeMultisigWallet builds it as (now << 32) | lt,
            # so it carries the creation time the deadline is derived from.
            transaction_id = (int(time.time()) << 32) | 1
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "validator.addr").write_text("0:wallet\n")
            # The submitting custodian, whose share of the wallet queue is
            # checked before anything is sent.
            for index, public in enumerate(CUSTODIAN_KEYS, 1):
                (root / f"validator_{index}.keys.json").write_text(
                    json.dumps({"public": public, "secret": f"{index:02d}" * 32})
                )
            # The wallet queue the operation inspects before submitting. It
            # carries our own creator, because an entry another custodian
            # submitted is not ours to resume however well its content matches.
            matching = {
                "id": str(transaction_id), "creator": CUSTODIAN_CREATOR,
                "dest": "0:depool", "payload": "payload", "value": pending_value,
                "bounce": True, "sendFlags": "3",
            }
            (root / "pending.json").write_text(
                json.dumps({"transactions": [matching] * pending})
            )
            if already_effected:
                # An earlier attempt got this transaction confirmed in time, so
                # the DePool already shows the effect before this run starts.
                (root / "accepted").touch()
            program = HARNESS
            if signing_fails:
                program += 'Send_MSIG_Trans_Confirmation() { return 4; }\n'
            if approved:
                program += "export EVERNODE_APPROVED=yes\n"
            if wallet is not None:
                program += f"MSIG_AMOUNT={wallet}\n"
            program += call + "\n"
            result = subprocess.run(
                ["bash", "-c", program],
                capture_output=True,
                text=True,
                stdin=subprocess.DEVNULL,
                timeout=60,
                env=dict(
                    os.environ,
                    TEST_ROOT=str(root),
                    TEST_REQUIRED=str(required),
                    TEST_TRANS_ID=str(transaction_id),
                    TEST_CREATOR=CUSTODIAN_CREATOR,
                    TEST_CUSTODIANS=CUSTODIAN_SET,
                    TEST_SUBMIT_VALUE=SUBMIT_VALUE[name],
                    TEST_PART_BEFORE=before,
                    TEST_PART_AFTER=after,
                    TEST_BALANCE_AFTER=balance_after,
                    MANAGED_OPS=str(SCRIPTS / "managed_ops.shinc"),
                    OPERATION_SOURCE=str(SCRIPTS / f"depool_functions/{name}.shinc"),
                ),
            )
            trace = (root / "trace").read_text() if (root / "trace").exists() else ""
            # The id is generated per run, so normalise it for the assertions.
            return result, trace.replace(str(transaction_id), "<id>")

    def test_every_operation_completes_its_required_signatures(self):
        for name in OPERATIONS:
            with self.subTest(operation=name):
                result, trace = self.run_operation(name)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(trace, "submitted\nsigned:<id>:validator_2.keys.json\n")

    def test_three_signature_wallet_sends_both_remaining_signatures(self):
        result, trace = self.run_operation("withdraw_part_stake", required=3)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            trace,
            "submitted\nsigned:<id>:validator_2.keys.json\n"
            "signed:<id>:validator_3.keys.json\n",
        )

    def test_single_signature_wallet_needs_no_confirmation(self):
        result, trace = self.run_operation("withdraw_entire_stake", required=1)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace, "submitted\n")

    def test_failed_confirmation_is_reported_instead_of_silent_success(self):
        result, _ = self.run_operation("withdraw_part_stake", signing_fails=True)
        self.assertNotEqual(result.returncode, 0)
        # The wallet's own mask never gained the signature, which is the only
        # evidence a confirmation ran: one it refuses is recorded nowhere.
        self.assertIn("never recorded the signature", result.stderr)

    def test_an_exactly_matching_pending_transaction_is_resumed_not_resubmitted(self):
        """Submission and confirmation are separate on-chain messages.

        A run that died between them left a real transaction holding one
        signature; retrying must finish it rather than submit a second transfer.
        """
        for name in ("withdraw_entire_stake", "withdraw_part_stake",
                     "cancel_withdrawal", "replenish_depool"):
            with self.subTest(operation=name):
                value = "20000000000" if name == "replenish_depool" else "500000000"
                result, trace = self.run_operation(name, pending=1, pending_value=value)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(trace, "signed:<id>:validator_2.keys.json\n")
                self.assertNotIn("submitted", trace)

    def test_an_unrelated_pending_transaction_does_not_block_a_new_submission(self):
        result, trace = self.run_operation(
            "withdraw_entire_stake", pending=1, pending_value="999"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace, "submitted\nsigned:<id>:validator_2.keys.json\n")

    def test_two_matching_pending_transactions_are_refused_rather_than_guessed(self):
        result, trace = self.run_operation("withdraw_entire_stake", pending=2)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("More than one pending transaction", result.stderr)
        self.assertEqual(trace, "")

    def test_unapproved_operation_without_a_terminal_does_not_send(self):
        for name in OPERATIONS:
            with self.subTest(operation=name):
                result, trace = self.run_operation(name, approved=False)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(trace, "")

    def test_every_operation_waits_for_its_own_effect(self):
        """Signing to the required count is not the operation.

        The confirmation that executes the wallet transaction ends in an
        internal message the DePool can refuse -- pool closed, below minStake,
        too little attached. Nothing about the signatures differs in that case,
        so an operation that reported on signing reported success for a
        transfer that never arrived.
        """
        for name in OPERATIONS:
            with self.subTest(operation=name):
                result, trace = self.run_operation(name, refused=True)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn("did not take effect", result.stderr)
                # It signed, which is exactly why signing proves nothing.
                self.assertIn("signed:<id>:", trace)

    def test_a_confirmed_effect_is_reported_with_the_wait_it_took(self):
        result, _ = self.run_operation("withdraw_part_stake")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("is confirmed on chain", result.stdout)

    def test_a_single_signature_wallet_ignores_a_stale_pending_entry(self):
        """With one required signature the submit transfers inline and creates
        no pending entry, so a match can only be a leftover from a different
        wallet configuration. Resuming it would skip the submit and then wait
        for an effect nothing produced."""
        result, trace = self.run_operation(
            "withdraw_entire_stake", required=1, pending=1
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace, "submitted\n")

    def test_an_expired_transaction_is_reported_as_unsignable(self):
        """A pending transaction dies an hour after its id was generated, and
        no further signature can revive it. Waiting the full patience would
        only delay a verdict that is already settled."""
        expired = ((int(time.time()) - 7200) << 32) | 1
        # Such a transaction can only be a leftover a retry finds: an id this
        # stale is older than the window a fresh submit is identified within.
        result, _ = self.run_operation(
            "withdraw_part_stake", refused=True, pending=1, transaction_id=expired
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("can no longer be signed", result.stderr)

    def test_an_expired_transaction_whose_effect_landed_still_succeeds(self):
        """The transaction may have been confirmed before it expired, which is
        the state a resumed run finds. One poll must still happen."""
        expired = ((int(time.time()) - 7200) << 32) | 1
        result, _ = self.run_operation(
            "withdraw_part_stake", pending=1, transaction_id=expired,
            already_effected=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("is confirmed on chain", result.stdout)

    def test_the_wait_outlasts_every_message_the_operation_signed(self):
        """What makes a failure report final: by the time it is printed,
        nothing this operation sent can still execute."""
        managed = (SCRIPTS / "managed_ops.shinc").read_text()
        self.assertIn("${MSG_LIFETIME:-60} * 2", managed)
        self.assertIn("export MSG_LIFETIME=60", (SCRIPTS / "env.sh").read_text())
        for path in sorted((SCRIPTS / "depool_functions").glob("*.shinc")):
            with self.subTest(operation=path.name):
                self.assertNotIn("--lifetime 3600", path.read_text())
        # A message without --lifetime takes ever-cli's configured 600 s, far
        # past these waits, so a step reported failed could still execute.
        for name in ("prepare_elections.sh", "take_part_in_elections.sh", "functions.shinc"):
            commands = (SCRIPTS / name).read_text().replace("\\\n", " ").splitlines()
            signed = [line for line in commands if "$CALL_CLI message" in line]
            self.assertTrue(signed, name)
            for line in signed:
                with self.subTest(script=name, message=line.strip()[:60]):
                    self.assertIn('--lifetime "$MSG_LIFETIME"', line)

    def test_a_replenish_the_wallet_cannot_cover_sends_nothing(self):
        """A low DePool no longer stops a replenish, so the wallet is what is checked."""
        result, trace = self.run_operation("replenish_depool", wallet=20000000000)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not cover 20 tokens plus 1 for fees", result.stderr)
        self.assertEqual(trace, "")



@unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "Requires bash and jq")
class OwnStakeTests(unittest.TestCase):
    """The DePool gives a participant's total as a decimal string."""

    def own_stake(self, total):
        program = (
            'source "$MANAGED_OPS"\n'
            "Get_DP_Parts_List() { echo '{\"participants\":[\"0:wallet\"]}'; }\n"
            'Get_DP_Part_Info() { printf \'{"total":"%s"}\\n\' "$TOTAL"; }\n'
            "Get_DP_Own_Stake 0:depool 0:wallet\n"
        )
        return subprocess.run(
            ["bash", "-c", program], capture_output=True, text=True, timeout=30,
            env=dict(os.environ, MANAGED_OPS=str(SCRIPTS / "managed_ops.shinc"), TOTAL=total),
        )

    def test_a_total_is_read_to_the_nanotoken(self):
        for total in ("50000000000000", "10000000000000000", "12345678901234567"):
            with self.subTest(total=total):
                self.assertEqual(self.own_stake(total).stdout, total + "\n")

    def test_a_total_that_is_not_a_decimal_number_is_an_error(self):
        result = self.own_stake("")
        self.assertEqual((result.returncode, result.stdout), (1, ""))


@unittest.skipUnless(
    shutil.which("bash") and shutil.which("jq") and shutil.which("bc"),
    "Requires bash, jq and bc",
)
class PendingTransactionCountTests(unittest.TestCase):
    """stake_to_depool.sh with a 2-of-3 Safe holding N transactions to the DePool.
    It counted them as each entry's number of fields (11), and from two on bash
    failed on the count; with five, an older check of its own stopped every
    operation, including one finishing its own entry, with a reason evernode
    does not show. evernode's own check in each operation decides instead."""

    def dispatch(self, pending, refuse=None):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            shutil.copyfile(SCRIPTS / "stake_to_depool.sh", directory / "stake_to_depool.sh")
            (directory / "depool_functions").mkdir()
            (directory / "depool_functions" / "replenish_depool.shinc").write_text(
                'function replenish_depool() { echo "reached replenish_depool"; }\n' if refuse is None else
                f'function replenish_depool() {{ echo "###-ERROR: {refuse}" >&2; return 1; }}\n'
            )
            (directory / "env.sh").write_text(
                "export VALIDATOR_NAME=validator CALL_BC=bc CALL_CLI=fake_cli\n"
                f'export KEYS_DIR="{directory}/keys" ELECTIONS_WORK_DIR="{directory}" STAKE_MODE=depool\n'
            )
            stubs = LOW_BALANCE_STUBS.replace('echo "1 1"', 'echo "3 2"') + r"""
function Get_MSIG_Trans_List() {
    jq -cn --argjson n "$TEST_PENDING" '{transactions: [range($n) | {id: tostring, dest: "0:depool", value: "1"}]}'
}
"""
            (directory / "functions.shinc").write_text(stubs)
            keys = directory / "keys"
            keys.mkdir()
            (keys / "validator.addr").write_text("0:wallet\n")
            (keys / "validator_1.keys.json").write_text('{"public":"aa","secret":"bb"}')
            return subprocess.run(
                ["bash", str(directory / "stake_to_depool.sh"), "replenish", "--", "--", "20"],
                capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=30,
                env={**os.environ, "TEST_PENDING": str(pending), "TEST_DEPOOL_BALANCE": "50000000000"},
            )

    def test_waiting_transactions_are_counted(self):
        for pending in (1, 2):
            with self.subTest(pending=pending):
                result = self.dispatch(pending)
                self.assertNotIn("syntax error", result.stderr)
                self.assertIn(f"Transactions to DePool:  {pending}\n", result.stdout)
                self.assertIn("reached replenish_depool", result.stdout)

    def test_a_full_queue_is_left_to_the_operations_own_check(self):
        result = self.dispatch(5)
        self.assertNotIn("maximum number of unsigned transactions", result.stdout)
        self.assertIn("reached replenish_depool", result.stdout)

    def test_a_refused_operation_is_followed_by_a_line_that_claims_no_attempt(self):
        """bd-o: the queue check's own reason was followed by "Error replenishing
        depool self balance.", which reads as if a replenishment had been tried."""
        result = self.dispatch(1, refuse="this custodian already has 5 transactions waiting")
        self.assertEqual(result.returncode, 1)
        errors = [l for l in (result.stdout + result.stderr).splitlines() if "###-ERROR" in l]
        self.assertEqual(len(errors), 2, errors)
        self.assertIn("already has 5 transactions waiting", errors[0])
        self.assertIn("Replenishing the DePool's own balance stopped.", errors[1])

# A well-funded Safe, while the DePool's own balance (5 tokens against a
# 45-token threshold) and one proxy (1 token) are below what a stake needs.
LOW_BALANCE_STUBS = r"""
function DispEnvInfo() { :; }
function Determine_Current_Network() { :; }
function echoerr() { echo "$*" >&2; }
function NameToAddr() { echo 0:depool; }
function Require_Node_Console() { :; }
function Get_Account_Custodians_Info() { echo "1 1"; }
function Get_Account_Info() {
    case $1 in
        0:wallet) echo "Active 100000000000";;
        -1:proxy0) echo "${TEST_PROXY0:-Active 1000000000}";;
        *) echo "Active 50000000000";;
    esac
}
function Get_DP_Info() {
    echo '{"poolClosed":false,"balanceThreshold":"45000000000","stakeFee":"500000000","proxies":["-1:proxy0","-1:proxy1"]}'
}
function fake_cli() { echo "{\"value0\":\"${TEST_DEPOOL_BALANCE:-5000000000}\"}"; }
function Get_DP_Rounds() { echo '{}'; }
function Rounds_Sorting_by_ID() {
    echo '[{"id":"1","stake":"0","participantQty":"0"},{"id":"2","stake":"0","participantQty":"0"}]'
}
"""


@unittest.skipUnless(
    shutil.which("bash") and shutil.which("jq") and shutil.which("bc"),
    "Requires bash, jq and bc",
)
class LowBalanceGateTests(unittest.TestCase):
    """A replenish is how a DePool's own balance is restored. The checks that
    keep a stake out of a DePool too low to operate refused it as well, so the
    command failed exactly when it was needed."""

    def dispatch(self, operation, *arguments, **environment):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            shutil.copyfile(
                SCRIPTS / "stake_to_depool.sh", directory / "stake_to_depool.sh"
            )
            # The operations are stubs: reaching one is the result.
            (directory / "depool_functions").mkdir()
            for script, function in (
                ("replenish_depool", "replenish_depool"),
                ("ordinary_stake", "make_ordinary_stake"),
                ("withdraw_entire_stake", "withdraw_entire_stake"),
            ):
                (directory / "depool_functions" / f"{script}.shinc").write_text(
                    f'function {function}() {{ echo "reached {function}"; }}\n'
                )
            (directory / "env.sh").write_text(
                "export VALIDATOR_NAME=validator CALL_BC=bc CALL_CLI=fake_cli\n"
                f'export KEYS_DIR="{directory}/keys"\n'
            )
            (directory / "functions.shinc").write_text(LOW_BALANCE_STUBS)
            keys = directory / "keys"
            keys.mkdir()
            (keys / "validator.addr").write_text("0:wallet\n")
            (keys / "validator_1.keys.json").write_text('{"public":"aa","secret":"bb"}')
            return subprocess.run(
                ["bash", str(directory / "stake_to_depool.sh"), operation, "--", "--", *arguments],
                capture_output=True,
                text=True,
                stdin=subprocess.DEVNULL,
                timeout=30,
                env={**os.environ, **environment},
            )

    def test_a_replenish_runs_while_the_depool_and_a_proxy_are_low(self):
        result = self.dispatch("replenish", "20")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("reached replenish_depool", result.stdout)

    def test_a_stake_is_still_refused_and_pointed_at_the_replenish(self):
        result = self.dispatch("ordinary", "20")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("reached", result.stdout)
        self.assertIn("evernode depool replenish", result.stdout)

    def test_a_withdrawal_runs_while_a_proxy_is_frozen(self):
        """It only records a request in the DePool: no message passes a proxy
        (ELECT-8). A stake is still refused by the same proxy."""
        healthy_depool = {"TEST_DEPOOL_BALANCE": "50000000000", "TEST_PROXY0": "Frozen 0 0"}
        result = self.dispatch("WD-all", **healthy_depool)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("reached withdraw_entire_stake", result.stdout)
        result = self.dispatch("ordinary", "20", **healthy_depool)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Proxy balance is less than", result.stdout)


@unittest.skipUnless(shutil.which("bash"), "Requires bash")
class StakeOperationArgumentTests(unittest.TestCase):
    """WD-all and cancelWithdrawal were unreachable: the mandatory-parameter
    guard demanded four arguments while both accept exactly three, and an
    argument error exited 0 so a caller saw success."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        shutil.copyfile(
            SCRIPTS / "stake_to_depool.sh", self.directory / "stake_to_depool.sh"
        )
        self.marker = self.directory / "reached-dispatch"
        # The real script loads these two before its argument guard. Stubs keep
        # the test on the guard instead of the whole reference environment.
        (self.directory / "env.sh").write_text(
            "export ENV_LOADED=true\n"
            "export VALIDATOR_NAME=validator\n"
            'export KEYS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/keys"\n'
        )
        (self.directory / "functions.shinc").write_text(
            "function DispEnvInfo() { echo stub-env; }\n"
            "function Determine_Current_Network() { echo stub-network; }\n"
            'function echoerr() { echo "$*" >&2; }\n'
            "function NameToAddr() { echo 0:depool; }\n"
            "function Require_Node_Console() { return 0; }\n"
            # Reaching this means the guard passed. It runs in a command
            # substitution, so it records a marker instead of exiting.
            f'function Get_Account_Custodians_Info() {{ touch "{self.marker}"; return 1; }}\n'
        )
        keys = self.directory / "keys"
        keys.mkdir()
        (keys / "validator.addr").write_text("0:wallet\n")
        (keys / "validator_1.keys.json").write_text('{"public":"aa","secret":"bb"}')

    def dispatch(self, *arguments):
        return subprocess.run(
            ["bash", str(self.directory / "stake_to_depool.sh"), *arguments],
            capture_output=True,
            text=True,
            stdin=subprocess.DEVNULL,
            timeout=30,
        )

    def test_withdrawal_operations_pass_the_mandatory_parameter_guard(self):
        for operation in ("WD-all", "cancelWithdrawal"):
            with self.subTest(operation=operation):
                self.marker.unlink(missing_ok=True)
                result = self.dispatch(operation, "--", "--")
                self.assertNotIn("Insufficient parameters", result.stdout)
                self.assertTrue(self.marker.exists(), result.stdout + result.stderr)

    def test_amount_taking_operations_still_pass_the_guard(self):
        for arguments in (("WD-part", "--", "--", "100"), ("ordinary", "--", "--", "50")):
            with self.subTest(arguments=arguments):
                self.marker.unlink(missing_ok=True)
                result = self.dispatch(*arguments)
                self.assertNotIn("Insufficient parameters", result.stdout)
                self.assertTrue(self.marker.exists(), result.stdout + result.stderr)

    def test_an_argument_error_no_longer_reports_success(self):
        result = self.dispatch("WD-all")
        self.assertIn("Insufficient parameters", result.stdout)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.marker.exists())


@unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "Requires bash and jq")
class LostConfirmationTests(unittest.TestCase):
    """A confirmation lives one message lifetime. One that was lost used to be
    waited for until the deadline, up to an hour for a bid, with the election
    lock held all that time."""

    def sign(self, *, lost, deadline):
        """Sign a 2-of-N transaction whose first LOST confirmations never arrive."""
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory)
        program = f"""source "{SCRIPTS / 'managed_ops.shinc'}"
DIR={directory}; echo 1 > "$DIR/mask"
MSG_LIFETIME=1 EFFECT_MIN_WAIT=1 EFFECT_POLL_INTERVAL=1
echoerr() {{ echo "$*" >&2; }}
Get_Pending_Entry() {{
    [[ -f $DIR/executed ]] && return 0
    echo "{{\\"signsReceived\\":\\"1\\",\\"signsRequired\\":\\"2\\",\\"confirmationsMask\\":\\"$(cat "$DIR/mask")\\"}}"
}}
Unsigned_Local_Keys() {{ (( ($3 >> 1) & 1 )) || echo "1 validator_2.keys.json"; }}
Send_MSIG_Trans_Confirmation() {{
    echo sent >> "$DIR/trace"
    [[ $(grep -c sent "$DIR/trace") -gt {lost} ]] && echo 3 > "$DIR/mask" && touch "$DIR/executed"
    return 0
}}
Sign_To_Execution 0:wallet validator 77 $(( $(date +%s) + {deadline} )) "The test"
"""
        result = subprocess.run(["bash", "-c", program], capture_output=True, text=True, timeout=60)
        sends = (directory / "trace").read_text().count("sent") if (directory / "trace").exists() else 0
        return result, sends

    def test_a_lost_confirmation_is_sent_again(self):
        result, sends = self.sign(lost=1, deadline=12)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(sends, 2)
        self.assertIn("sending it again", result.stderr)

    def test_one_the_wallet_keeps_refusing_ends_after_three_sends(self):
        result, sends = self.sign(lost=99, deadline=30)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(sends, 3)
        self.assertIn("never recorded the signature", result.stderr)

    def test_nothing_is_sent_that_could_outlive_the_deadline(self):
        """What makes a failure report final: no message it sent can still execute."""
        result, sends = self.sign(lost=99, deadline=3)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(sends, 1)
        # decided once, before the send: no "sending it again" that is then not sent
        self.assertIn("never recorded the signature", result.stderr)
        self.assertNotIn("sending it again", result.stderr)

    def test_a_wallet_that_needs_several_signatures_gets_room_for_a_resend(self):
        program = f"""source "{SCRIPTS / 'managed_ops.shinc'}"
MSG_LIFETIME=60
echo "$(Signing_Window 1) $(Signing_Window 3) $(Required_Signs=2 Signing_Window)"
"""
        result = subprocess.run(["bash", "-c", program], capture_output=True, text=True, timeout=30)
        self.assertEqual(result.stdout.split(), ["120", "240", "240"])


@unittest.skipUnless(shutil.which("bash"), "Requires bash")
class SubmissionLookTests(unittest.TestCase):
    """What Submit_And_Identify makes of the looks after a submit to a wallet
    that needs several signatures."""

    def submit(self, looks):
        """LOOKS: what each look finds, "status:id", in order."""
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory)
        program = f"""source "{SCRIPTS / 'managed_ops.shinc'}"
DIR={directory} Required_Signs=2 LC_Send_MSG_Timeout=0
echoerr() {{ echo "$*" >&2; }}
sleep() {{ echo "$1" >> "$DIR/sleeps"; }}
Send_File_To_BC() {{ echo sent >> "$DIR/sends"; echo success; }}
Find_Matching_Pending_Trans() {{
    echo look >> "$DIR/looks"
    local looks=({' '.join(looks)}) answer
    answer=${{looks[$(( $(wc -l < "$DIR/looks") - 1 ))]}}
    [[ -n ${{answer#*:}} ]] && echo "${{answer#*:}}"
    return "${{answer%%:*}}"
}}
Submit_And_Identify 0:wallet 0:dest file 5 payload key
"""
        result = subprocess.run(["bash", "-c", program], capture_output=True, text=True, timeout=30)
        count = lambda name: len((directory / name).read_text().splitlines()) if (directory / name).exists() else 0
        sleeps = directory / "sleeps"
        self.sleeps = [int(line) for line in sleeps.read_text().split()] if sleeps.exists() else []
        return result, count("sends"), count("looks")

    def test_a_failed_look_is_no_answer(self):
        """A read-only command rewriting the wallet's state file, or a console
        that failed once, used to end it as if the submit had failed."""
        result, sends, _ = self.submit(["1:", "0:77"])
        self.assertEqual((result.returncode, result.stdout.strip(), sends), (0, "77", 2))

    def test_a_submit_seen_only_after_the_last_send_is_found(self):
        """Accepted in the last seconds of its lifetime, it used to be reported
        as never accepted while it sat in the wallet with one signature."""
        result, sends, looks = self.submit(["0:", "0:", "0:", "0:77"])
        self.assertEqual((result.returncode, result.stdout.strip(), sends, looks), (0, "77", 3, 4))

    def test_two_matching_entries_stop_at_once(self):
        result, sends, _ = self.submit(["2:"])
        self.assertEqual((result.returncode, sends), (1, 1))
        self.assertNotIn("never accepted", result.stderr)

    def test_the_last_look_waits_until_the_submit_can_no_longer_execute(self):
        """It lives MSG_LIFETIME (60 s here) from before the first send, and its
        block needs EFFECT_MIN_WAIT (10 s) to show: "absent" is final only then."""
        result, _, looks = self.submit(["0:", "0:", "0:", "0:"])
        self.assertEqual((result.returncode, looks), (1, 4))
        self.assertGreaterEqual(self.sleeps[-1], 68)

    def test_a_last_look_that_cannot_read_the_wallet_is_no_verdict(self):
        """The console out for that look says nothing about the submission:
        it may have landed, and an operation run again would finish it."""
        result, sends, looks = self.submit(["0:", "0:", "0:", "1:"])
        self.assertEqual((result.returncode, sends, looks), (1, 3, 4))
        self.assertIn("could not be read at the last look", result.stderr)
        self.assertNotIn("never accepted", result.stderr)

    def test_a_submit_that_never_appears_is_reported_after_the_last_look(self):
        result, sends, looks = self.submit(["0:", "0:", "0:", "0:"])
        self.assertEqual((result.returncode, sends, looks), (1, 3, 4))
        self.assertIn("never accepted", result.stderr)


@unittest.skipUnless(shutil.which("bash") and shutil.which("bc"), "Requires bash and bc")
class DePoolDeployFundingRefusalTests(unittest.TestCase):
    """The real DePool_deploy.sh on a DePool funded too little. evernode shows
    only a kit script's ###-ERROR lines, so the amount the DePool needs must be
    on that line: on bd-o the terminal said only "You have not anought
    balance", and the 45 was in the private log."""

    def refusal(self, account):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            shutil.copyfile(SCRIPTS / "DePool_deploy.sh", directory / "DePool_deploy.sh")
            keys = directory / "keys"
            keys.mkdir()
            depool = "0:" + "b" * 64
            (keys / "validator.addr").write_text("0:" + "a" * 64)
            (keys / "depool.addr").write_text(depool)
            (keys / "depool.keys.json").write_text('{"public":"cc","secret":"dd"}')
            (directory / "env.sh").write_text(
                "export VALIDATOR_NAME=validator CALL_BC=bc CALL_CLI=fake_cli\n"
                "export BalanceThresholdT=20 MinStakeT=10 ValidatorAssuranceT=1000\n"
                f'export KEYS_DIR="{keys}" INPL_KEYS_DIR="{keys}"\n'
                f'export ELECTIONS_WORK_DIR="{directory}" INPL_DSCs_DIR="{directory}"\n'
            )
            (directory / "functions.shinc").write_text(
                "function DispEnvInfo() { :; }\n"
                "function Determine_Current_Network() { :; }\n"
                "function Require_Node_Console() { :; }\n"
                "function flock() { :; }\n"
                'function Get_Account_Info() { echo "$TEST_DEPOOL"; }\n'
                "function fake_cli() {\n"
                '    case "$*" in\n'
                "        *'decode stateinit'*) echo '{\"code\":\"te6cc\"}';;\n"
                f'        genaddr*) echo "Raw address: {depool}";;\n'
                "    esac\n"
                "}\n"
            )
            result = subprocess.run(
                ["bash", str(directory / "DePool_deploy.sh")],
                capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=30,
                env={**os.environ, "TEST_DEPOOL": account},
            )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        return [line for line in result.stdout.splitlines() if "###-ERROR" in line]

    def test_too_little_names_what_it_holds_and_needs(self):
        # Two transfers adding up to 45 leave a few nanotokens less: shown, not rounded away.
        errors = self.refusal("Uninit 44999999994 0")
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("holds 44.999999994 tokens; it needs at least 45 to deploy", errors[0])
        errors = self.refusal("Uninit 44000000000 0")
        self.assertIn("holds 44 tokens; it needs at least 45 to deploy", errors[0])
        errors = self.refusal("Uninit 44500000000 0")
        self.assertIn("holds 44.5 tokens;", errors[0])

    def test_an_unfunded_address_names_the_amount(self):
        errors = self.refusal("None 0 0")
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("Fund it with at least 45 tokens", errors[0])
