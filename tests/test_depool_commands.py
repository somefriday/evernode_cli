"""Contract checks for the DePool stake-operation and status commands."""

import contextlib
import io
import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path
import unittest.mock
from unittest.mock import patch

from evernode import (
    arguments,
    cli,
    configuration,
    elections,
    process,
    provisioning,
    storage,
    wallets,
)
from support import make_node_configuration


def operational_node(stage="ready-for-elections", name="validator01"):
    return make_node_configuration(
        name,
        setup_stage=stage,
        wallet={
            "mode": "new",
            "custodians": 3,
            "required_signatures": 2,
            "wallet_address": "0:" + "a" * 64,
            "depool_address": "0:" + "b" * 64,
        },
    )


DEPOOL = "0:" + "b" * 64  # operational_node's DePool
PROXIES = ["0:" + "c" * 64, "0:" + "d" * 64]  # what the_safe_holds reads as its proxies


def pending_entry(id_, dest=DEPOOL, value="5000000000"):
    return {"id": id_, "dest": dest, "value": value, "signsReceived": "1", "signsRequired": "2"}


@contextlib.contextmanager
def the_safe_holds(pending=None, depool=None, proxies=None):
    """What a command reads from the chain: the Safe's pending list, the
    elector and config contract, the DePool's proxies (DEPOOL: what reading
    the DePool raises instead) and each proxy's state (PROXIES: those not
    Active, by address; None is a proxy that could not be read)."""
    proxies = proxies or {}
    if pending is None:
        pending = [pending_entry("7701911356660055489"), pending_entry("42")]
    with (
        patch("evernode.setup_actions.scripts.read_wallet_pending",
              return_value={"pending_transactions": pending}),
        patch("evernode.setup_actions.nodes.fetch_special_address",
              side_effect=lambda _, number: "-1:" + ("3" if number == 1 else "5") * 64),
        patch("evernode.scripts.read_depool_state",
              return_value={"proxies": PROXIES}, side_effect=depool),
        patch("evernode.scripts.read_account_status",
              side_effect=lambda _store, _config, address: proxies.get(address, "Active")),
        # Proxies with enough to carry the next bid: topping one up is covered separately.
        patch("evernode.scripts.top_up_proxies",
              side_effect=lambda _store, _config, addresses, _wallet: [
                  {"proxy": address, "status": "Active", "top_up": "none"} for address in addresses]),
    ):
        yield

class WithdrawalCommandTests(unittest.TestCase):
    def run_command(self, *argv, stage="ready-for-elections", pending=None, depool=None, proxies=None):
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.scripts.execute_validator_script") as script,
            patch("evernode.setup_actions.elections.hold_election_lock"),
            the_safe_holds(pending, depool, proxies),
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = operational_node(stage)
            code = cli.main(list(argv))
        return code, script, output.getvalue() + errors.getvalue()

    def test_each_withdrawal_choice_calls_its_own_reference_operation(self):
        cases = {
            ("--amount", "100"): ("WD-part", "--", "--", "100"),
            ("--all",): ("WD-all", "--", "--"),
            ("--cancel",): ("cancelWithdrawal", "--", "--"),
        }
        for flags, expected in cases.items():
            with self.subTest(flags=flags):
                code, script, _ = self.run_command(
                    "depool", "withdraw", "-n", "validator01", "--yes", *flags
                )
                self.assertEqual(code, 0)
                self.assertEqual(script.call_args.args[2:], ("stake_to_depool.sh",) + expected)

    def test_replenish_sends_its_amount_to_the_reference_operation(self):
        code, script, _ = self.run_command(
            "depool", "replenish", "-n", "validator01", "--amount", "25", "--yes"
        )
        self.assertEqual(code, 0)
        self.assertEqual(
            script.call_args.args[2:], ("stake_to_depool.sh", "replenish", "--", "--", "25")
        )

    def test_an_ordinary_stake_top_up_calls_the_reference_operation(self):
        code, script, _ = self.run_command(
            "depool", "stake", "-n", "validator01", "--amount", "50000", "--yes"
        )
        self.assertEqual(code, 0)
        self.assertEqual(
            script.call_args.args[2:],
            ("stake_to_depool.sh", "ordinary", "--", "--", "50000"),
        )
        # Only the setup stage may skip an already present stake.
        self.assertIsNone(script.call_args.kwargs.get("variables"))

    def test_the_initial_stake_is_marked_so_a_retry_does_not_pay_twice(self):
        code, script, _ = self.run_command(
            "depool", "stake-initial", "-n", "validator01", "--yes",
            stage="depool-deployed",
        )
        self.assertEqual(code, 0)
        self.assertEqual(
            script.call_args.kwargs["variables"], {"EVERNODE_INITIAL_STAKE": "yes"}
        )

    def test_a_nonpositive_stake_is_refused(self):
        code, script, text = self.run_command(
            "depool", "stake", "-n", "validator01", "--amount", "0", "--yes"
        )
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("at least one token", text)

    def test_confirming_a_reviewed_transaction_calls_the_signing_script(self):
        code, script, _ = self.run_command(
            "depool", "confirm", "-n", "validator01",
            "--transaction-id", "7701911356660055489", "--yes",
        )
        self.assertEqual(code, 0)
        self.assertEqual(
            script.call_args.args[2:],
            ("Sign_Trans.sh", "validator01", "7701911356660055489"),
        )

    def test_a_transaction_id_that_is_not_a_number_is_refused(self):
        for value in ("abc", "1; rm -rf /", "-1", ""):
            with self.subTest(value=value):
                code, script, text = self.run_command(
                    "depool", "confirm", "-n", "validator01",
                    "--transaction-id", value, "--yes",
                )
                self.assertEqual(code, 1)
                script.assert_not_called()
                # refused before the Safe is read or anything is asked
                self.assertIn("decimal number", text)

    def test_the_confirmation_question_says_what_the_transaction_sends_and_to_whom(self):
        questions = []
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.scripts.execute_validator_script"),
            patch("evernode.setup_actions.elections.hold_election_lock"),
            the_safe_holds([pending_entry("42", value="5500000000")]),
            patch("evernode.setup_actions.ui.confirm_operation",
                  side_effect=lambda _, question: questions.append(question)),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            store.return_value.load_node_config.return_value = operational_node()
            cli.main(["depool", "confirm", "-n", "validator01",
                      "--transaction-id", "42"])
        self.assertEqual(
            questions,
            [f"Sign transaction 42? It sends 5.5 tokens to {DEPOOL} (this node's DePool) "
             "and holds 1 of 2 signatures; signing executes it."],
        )

    def test_a_transaction_that_pays_none_of_the_nodes_contracts_needs_force(self):
        """Every custodian key is on the server, so one wrong id would send
        that transfer wherever it points."""
        stranger = [pending_entry("42", dest="0:" + "e" * 64, value="50000000000000")]
        argv = ("depool", "confirm", "-n", "validator01", "--transaction-id", "42", "--yes")
        code, script, text = self.run_command(*argv, pending=stranger)
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("not one of validator01's own contracts", text)
        code, script, _ = self.run_command(*argv, "--force", pending=stranger)
        self.assertEqual(code, 0)
        script.assert_called_once()

    def test_force_signs_even_when_the_depool_cannot_be_read(self):
        """A broken DePool is one of the cases --force is for, except for a
        transaction to the DePool itself: with its proxies unread, a tick or a
        bid there could make it ask the elector through a frozen one (ELECT-8)."""
        broken = process.OperationError("the DePool did not answer")
        pending = [pending_entry("42"), pending_entry("43", dest=PROXIES[1])]
        for transaction, flags, expected in (("43", (), 1), ("43", ("--force",), 0), ("42", ("--force",), 1)):
            with self.subTest(transaction=transaction, flags=flags):
                code, script, _ = self.run_command(
                    "depool", "confirm", "-n", "validator01", "--transaction-id", transaction, "--yes",
                    *flags, pending=pending, depool=broken,
                )
                self.assertEqual(code, expected)
                self.assertEqual(script.called, expected == 0)

    def test_with_force_an_unreadable_depool_is_shown_as_unchecked(self):
        questions = []
        with patch("evernode.setup_actions.ui.confirm_operation",
                   side_effect=lambda _, question: questions.append(question)):
            self.run_command("depool", "confirm", "-n", "validator01", "--transaction-id", "42",
                             "--force", pending=[pending_entry("42", dest="0:" + "e" * 64)],
                             depool=process.OperationError("the DePool did not answer"))
        self.assertIn("(could not be checked)", questions[0])

    def test_a_frozen_proxy_refuses_a_stake_with_an_alarm(self):
        """No stake goes into rounds that travel through a frozen proxy."""
        for argv, stage in (
            (("depool", "stake", "--amount", "10"), "ready-for-elections"),
            (("depool", "stake-initial"), "depool-deployed"),
        ):
            with self.subTest(command=" ".join(argv)):
                code, script, text = self.run_command(
                    *argv, "-n", "validator01", "--yes", stage=stage, proxies={PROXIES[1]: "Frozen"}
                )
                self.assertEqual(code, 1)
                script.assert_not_called()
                self.assertIn("PROXY 1 OF THE DEPOOL IS FROZEN:", text)
                self.assertIn("the state it had when it froze", text)
                self.assertIn(f"Proxy 1 of validator01's DePool ({PROXIES[1]}) is frozen", text)

    def test_a_proxy_that_cannot_be_read_refuses_a_stake_too(self):
        """It may be frozen; nothing says otherwise until it reads as Active."""
        argv = ("depool", "stake", "-n", "validator01", "--amount", "10", "--yes")
        code, script, text = self.run_command(*argv, proxies={PROXIES[0]: None})
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("could not be read", text)
        self.assertNotIn("PROXY 0", text)
        code, script, text = self.run_command(*argv, depool=lambda *_args, **_kwargs: {"proxies": []})
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("proxies could not be read", text)

    def test_each_frozen_or_missing_proxy_gets_its_alarm(self):
        """Both are read before deciding. One without code was deleted by the
        chain or never deployed, and nothing can rebuild it."""
        code, script, text = self.run_command(
            "depool", "stake", "-n", "validator01", "--amount", "10", "--yes",
            proxies={PROXIES[0]: "Nonexist", PROXIES[1]: "Frozen"},
        )
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("PROXY 0 OF THE DEPOOL DOES NOT EXIST:", text)
        self.assertIn("PROXY 1 OF THE DEPOOL IS FROZEN:", text)
        self.assertIn(f"Proxy 0 of validator01's DePool ({PROXIES[0]}) does not exist", text)

    def test_an_uninit_proxy_is_named_by_its_state(self):
        code, _, text = self.run_command(
            "depool", "stake", "-n", "validator01", "--amount", "10", "--yes", proxies={PROXIES[1]: "Uninit"}
        )
        self.assertEqual(code, 1)
        self.assertIn("PROXY 1 OF THE DEPOOL IS UNINIT:", text)
        self.assertIn(f"Proxy 1 of validator01's DePool ({PROXIES[1]}) is uninit", text)

    def test_right_after_the_depool_deploy_a_missing_proxy_is_still_on_its_way(self):
        code, script, text = self.run_command(
            "depool", "stake-initial", "-n", "validator01", "--yes",
            stage="depool-deployed", proxies={PROXIES[0]: "Nonexist"},
        )
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("reads as Nonexist, not Active", text)
        self.assertNotIn("DOES NOT EXIST", text)

    def test_a_withdrawal_and_a_replenishment_go_ahead_while_a_proxy_is_frozen(self):
        """Each only records a request in the DePool or adds to its balance: no
        message passes a proxy, and nothing is asked of the elector."""
        for argv in (("withdraw", "--all"), ("withdraw", "--amount", "10"), ("withdraw", "--cancel"),
                     ("replenish", "--amount", "10")):
            with self.subTest(command=" ".join(argv)):
                code, script, _ = self.run_command(
                    "depool", *argv, "-n", "validator01", "--yes", proxies=dict.fromkeys(PROXIES, "Frozen")
                )
                self.assertEqual(code, 0)
                script.assert_called_once()

    def test_nothing_to_the_depool_is_signed_while_a_proxy_is_frozen(self):
        """A tick or a bid left pending would make the DePool ask the elector
        through its proxies. A transaction to a proxy, such as the one that
        restores it, is still signed."""
        pending = [pending_entry("42"), pending_entry("43", dest=PROXIES[1])]
        code, script, text = self.run_command(
            "depool", "confirm", "-n", "validator01", "--transaction-id", "42", "--yes",
            pending=pending, proxies={PROXIES[1]: "Frozen"},
        )
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("PROXY 1 OF THE DEPOOL IS FROZEN:", text)
        self.assertIn("finished by running the same depool withdraw or depool replenish again", text)
        # Seen on the test network: a stake left pending there has no way forward and
        # stops every scheduled run until it expires.
        self.assertIn("A stake, a tick or a bid left pending waits until the proxy is restored", text)
        self.assertIn("expires an hour after it was submitted", text)
        code, script, _ = self.run_command(
            "depool", "confirm", "-n", "validator01", "--transaction-id", "43", "--yes",
            pending=pending, proxies={PROXIES[1]: "Frozen"},
        )
        self.assertEqual(code, 0)
        script.assert_called_once()

    def test_election_status_shows_the_alarm_of_the_last_run(self):
        state = {"enabled": True, "last_run": {"started": "t", "ended": "t", "status": 1, "errors": [],
                 "proxies": [{"index": 1, "address": PROXIES[1], "status": "Frozen"}]}}
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.describe_election_state", return_value=state),
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["election", "status", "-n", "validator01"])
        self.assertEqual(code, 0)
        self.assertIn(f"PROXY 1 OF THE DEPOOL IS FROZEN:", errors.getvalue())
        self.assertEqual(json.loads(output.getvalue())["last_run"]["status"], 1)

    def test_a_nominator_without_its_tools_image_cannot_start_elections(self):
        """A bid splices its stake with that image, and an image prune removes it."""
        config = make_node_configuration(
            "validator01", setup_stage="ready-for-elections", validator_type="nominator",
            wallet={"mode": "new", "custodians": 1, "required_signatures": 1,
                    "wallet_address": "-1:" + "a" * 64, "depool_address": None},
            settings={"NOMINATOR_TOOLS_IMAGE": "local/evernode-nominator-tools:abc"},
        )
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.stake.require_recorded_stake"),
            patch("evernode.cli.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.nominator.docker.image_exists", return_value=False),
            patch("evernode.cli.elections.enable_node_election_schedule") as enable,
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = config
            code = cli.main(["election", "start", "-n", "validator01", "--yes"])
        self.assertEqual(code, 1)
        enable.assert_not_called()
        self.assertIn("evernode nominator prepare -n validator01", errors.getvalue())

    def test_a_frozen_proxy_refuses_the_election_schedule_with_an_alarm(self):
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.cli.elections.enable_node_election_schedule") as enable,
            the_safe_holds(proxies={PROXIES[0]: "Frozen"}),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["election", "start", "-n", "validator01", "--yes"])
        self.assertEqual(code, 1)
        enable.assert_not_called()
        self.assertIn("PROXY 0 OF THE DEPOOL IS FROZEN", errors.getvalue())

    def test_a_closed_or_gone_depool_refuses_the_election_schedule(self):
        """It refuses every bid, so a schedule for it could only fail, run after run."""
        gone = process.OperationError("Could not read DePool state")
        cases = [
            ({"pool_closed": True, "proxies": PROXIES}, None, {},
             "validator01's DePool is closed and refuses every bid. Run evernode depool terminate -n validator01 "
             "until it is gone; then, to start over, evernode wallet drop -n validator01"),
            (None, gone, {"0:" + "b" * 64: "Nonexist"},
             "validator01's DePool is gone: it was terminated, and nothing can be staked through it. "
             "To start over, run evernode wallet drop -n validator01"),
        ]
        for read, raised, statuses, refused in cases:
            with self.subTest(refused=refused[:40]):
                with (
                    patch("evernode.cli.require_root_privileges"),
                    patch("evernode.cli.storage.NodeStateStore") as store,
                    patch("evernode.cli.nodes.fetch_node_statistics",
                          return_value={"sync_status": "synchronization_finished",
                                        "timediff": 1, "shards_timediff": 1}),
                    patch("evernode.cli.elections.enable_node_election_schedule") as enable,
                    patch("evernode.scripts.top_up_proxies") as top_up,
                    patch("evernode.scripts.read_depool_state", return_value=read, side_effect=raised),
                    patch("evernode.scripts.read_account_status",
                          side_effect=lambda _store, _config, address: statuses.get(address, "Active")),
                    contextlib.redirect_stdout(io.StringIO()),
                    contextlib.redirect_stderr(io.StringIO()) as errors,
                ):
                    store.return_value.load_node_config.return_value = operational_node()
                    code = cli.main(["election", "start", "-n", "validator01", "--yes"])
                self.assertEqual(code, 1)
                self.assertIn(refused, errors.getvalue())
                enable.assert_not_called()
                top_up.assert_not_called()

    def start_elections(self, top_up, *argv):
        """election start on a DePool node whose proxies read as Active; TOP_UP
        is what the proxy top-up reports for proxy 0 (proxy 1 needs none)."""
        order = []

        def topped(_store, _config, proxies, _wallet):
            order.append("top up")
            return [dict(top_up, proxy=proxies[0]),
                    {"proxy": proxies[1], "status": "Active", "top_up": "none"}]

        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.cli.elections.hold_election_lock",
                  side_effect=lambda *_: contextlib.nullcontext()),
            patch("evernode.cli.elections.enable_node_election_schedule",
                  side_effect=lambda *_: order.append("schedule")),
            patch("evernode.cli.describe_election_state", return_value={}),
            the_safe_holds(),
            patch("evernode.scripts.top_up_proxies", side_effect=topped),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["election", "start", "-n", "validator01", "--yes", *argv])
        return code, order, errors.getvalue()

    def test_low_proxies_are_topped_up_before_the_schedule_is_installed(self):
        """So the first run finds proxies that can carry the next bid."""
        code, order, text = self.start_elections(
            {"status": "Active", "balance_nanotokens": 1900000000, "owed_nanotokens": 0, "top_up": "done"})
        self.assertEqual((code, order), (0, ["top up", "schedule"]), text)
        self.assertIn(f"Proxy 0 of validator01's DePool ({PROXIES[0]}) held less than 1.92 tokens", text)

    def test_a_failed_top_up_of_a_proxy_owing_more_than_it_holds_installs_nothing(self):
        code, order, text = self.start_elections(
            {"status": "Active", "balance_nanotokens": 1000000000, "owed_nanotokens": 3000000000,
             "top_up": "failed", "errors": ["###-ERROR: the wallet holds too little"]})
        self.assertEqual((code, order), (1, ["top up"]), text)
        self.assertIn("owes more storage than it holds", text)
        self.assertIn("the wallet holds too little", text)

    def test_a_failed_top_up_of_a_proxy_that_still_pays_its_way_is_a_warning(self):
        code, order, text = self.start_elections(
            {"status": "Active", "balance_nanotokens": 1900000000, "owed_nanotokens": 100000000,
             "top_up": "failed", "errors": []})
        self.assertEqual((code, order), (0, ["top up", "schedule"]), text)
        self.assertIn("Warning: Proxy 0", text)
        self.assertIn("each scheduled run tries again before the tick", text)

    def test_a_dry_run_tops_up_nothing(self):
        code, order, _ = self.start_elections({"top_up": "done"}, "--dry-run")
        self.assertEqual((code, order), (0, []))

    def test_a_transaction_the_safe_does_not_hold_is_refused(self):
        code, script, text = self.run_command(
            "depool", "confirm", "-n", "validator01", "--transaction-id", "99", "--yes"
        )
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("holds no pending transaction 99", text)

    def test_withdrawal_before_setup_is_complete_sends_nothing(self):
        for stage in ("node-started", "depool-deployed", "wallet-deployed"):
            with self.subTest(stage=stage):
                code, script, text = self.run_command(
                    "depool", "withdraw", "-n", "validator01", "--all", "--yes", stage=stage
                )
                self.assertEqual(code, 1)
                script.assert_not_called()
                self.assertIn("Complete wallet/DePool setup", text)

    def test_an_imported_node_may_also_withdraw(self):
        code, script, _ = self.run_command(
            "depool", "withdraw", "-n", "validator01", "--all", "--yes", stage="imported"
        )
        self.assertEqual(code, 0)
        script.assert_called_once()

    def test_a_nonpositive_amount_is_refused(self):
        for amount in ("0", "-5"):
            with self.subTest(amount=amount):
                code, script, text = self.run_command(
                    "depool", "withdraw", "-n", "validator01", "--amount", amount, "--yes"
                )
                self.assertEqual(code, 1)
                script.assert_not_called()
                self.assertIn("at least one token", text)

    def test_the_withdrawal_choices_are_mutually_exclusive(self):
        parser = arguments.build_argument_parser()
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            parser.parse_args(["depool", "withdraw", "-n", "a", "--all", "--cancel"])
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            parser.parse_args(["depool", "withdraw", "-n", "a"])

    def test_the_confirmation_names_the_effect_of_each_choice(self):
        for flags, expected in [
            (("--all",), "entire ordinary stake"),
            (("--amount", "100"), "100 tokens"),
            (("--cancel",), "Cancel the pending DePool withdrawal"),
        ]:
            with self.subTest(flags=flags):
                questions = []
                with (
                    patch("evernode.cli.require_root_privileges"),
                    patch("evernode.cli.storage.NodeStateStore") as store,
                    patch("evernode.setup_actions.nodes.fetch_node_statistics",
                          return_value={"sync_status": "synchronization_finished",
                                        "timediff": 1, "shards_timediff": 1}),
                    patch("evernode.scripts.execute_validator_script"),
                    patch("evernode.setup_actions.elections.hold_election_lock"),
                    patch("evernode.setup_actions.ui.confirm_operation",
                          side_effect=lambda _, question: questions.append(question)),
                    the_safe_holds(),
                    contextlib.redirect_stdout(io.StringIO()),
                ):
                    store.return_value.load_node_config.return_value = operational_node()
                    cli.main(["depool", "withdraw", "-n", "validator01", *flags])
                self.assertIn(expected, questions[0])

    def test_depool_info_reads_state_without_confirmation_or_scripts(self):
        observed = {"pool_closed": False, "own_total_nanotokens": "1"}
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.scripts.read_depool_state", return_value=observed),
            patch("evernode.scripts.execute_validator_script") as script,
            patch("evernode.setup_actions.ui.confirm_operation") as confirm,
            contextlib.redirect_stdout(io.StringIO()) as output,
        ):
            store.return_value.load_node_config.return_value = operational_node()
            self.assertEqual(cli.main(["depool", "info", "-n", "validator01"]), 0)
        confirm.assert_not_called()
        script.assert_not_called()
        self.assertEqual(json.loads(output.getvalue())["own_total_nanotokens"], "1")


class ElectionStateReportTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.store = storage.NodeStateStore(temporary.name)
        self.config = operational_node()
        (self.store.node_directory(self.config["name"]) / "logs/validator").mkdir(parents=True)

    def describe(self, **arguments):
        with patch("evernode.elections.node_election_cron_path") as path:
            path.return_value.exists.return_value = arguments.pop("enabled", False)
            path.return_value.is_symlink.return_value = False
            path.return_value.read_text.return_value = "# Managed by evernode\n"
            with patch("evernode.elections.cron_daemon_state",
                       return_value=arguments.pop("daemon", "running")):
                return elections.describe_election_state(self.store, self.config, **arguments)

    def test_an_installed_schedule_without_a_cron_daemon_is_reported(self):
        value = self.describe(enabled=True, daemon="not running")
        self.assertTrue(value["enabled"])
        self.assertIn("no cron daemon is running", value["warning"])

    def test_a_running_daemon_adds_no_warning(self):
        self.assertNotIn("warning", self.describe(enabled=True, daemon="running"))

    def test_validating_requires_both_set_membership_and_active_status(self):
        cases = [
            ({"in_current_vset_p34": True, "validation_status": "Active"}, True),
            ({"in_current_vset_p34": True, "validation_status": "Disabled"}, False),
            ({"in_current_vset_p34": False, "validation_status": "Active"}, False),
            ({"in_next_vset_p36": True, "validation_status": "Disabled"}, False),
        ]
        for statistics, expected in cases:
            with self.subTest(statistics=statistics):
                value = self.describe(enabled=True, statistics=statistics)
                self.assertEqual(value["chain"]["validating"], expected)

    def test_the_last_run_is_read_back_from_its_marks(self):
        """Only the latest marked run counts; colour codes and an older run's
        errors are left out, and a proxy alarm it raised is named."""
        log = self.store.node_directory(self.config["name"]) / "logs/validator/election-cron.log"
        log.write_text(
            "=== 2026-11-15 10:00:00 UTC election run started\n###-ERROR(old): stale\n"
            "=== 2026-11-15 10:02:00 UTC election run ended with status 1\n"
            "2026-11-15 10:15:00 UTC skipped: another run or an evernode command holds this node's election lock\n"
            "=== 2026-11-15 10:30:00 UTC election run started\n"
            "\x1b[31;1m###-ERROR(prepare_elections.sh line 455): Proxy1 -1:p1 is frozen\x1b[0m\n"
            "!!! PROXY 0 OF THE DEPOOL IS UNINIT:\n!!! -1:p0\n!!! The chain deleted it\n"
            "!!! PROXY 1 OF THE DEPOOL IS FROZEN:\n!!! -1:p1\n!!! The DePool can neither send\n"
            "=== 2026-11-15 10:31:00 UTC election run ended with status 1\n"
        )
        run = self.describe(enabled=True)["last_run"]
        self.assertEqual((run["started"], run["status"]), ("2026-11-15 10:30:00 UTC", 1))
        self.assertEqual(run["errors"], ["###-ERROR(prepare_elections.sh line 455): Proxy1 -1:p1 is frozen"])
        self.assertEqual(run["proxies"], [{"index": 0, "address": "-1:p0", "status": "Uninit"},
                                          {"index": 1, "address": "-1:p1", "status": "Frozen"}])

    def last(self, text):
        log = self.store.node_directory(self.config["name"]) / "logs/validator/election-cron.log"
        log.write_text(text)
        return self.describe(enabled=True)["last_run"]

    def test_a_run_between_elections_is_idle_not_failed(self):
        """Taken from the test network's logs: a solo run (whose kit prints the
        idle lines as errors) and a DePool run outside the election window."""
        solo = self.last(
            "=== 2026-11-15 14:56:01 UTC election run started\n"
            "###-ERROR(prepare_elections.sh line 285):There is no elections now! Nothing to do!\n"
            "###-ERROR(take_part_in_elections.sh line 196): There are NO elections now! Wait for the next elections.\n"
            "=== 2026-11-15 14:56:04 UTC election run ended with status 1\n")
        depool = self.last(
            "=== 2026-11-15 12:36:01 UTC election run started\n"
            "+++-WARN(prepare_elections.sh line 430):There is no elections now! Just check balances and exit!\n"
            "---INFO(prepare_elections.sh line 646): There is no elections now! Nothing to do!\n"
            "=== 2026-11-15 12:36:02 UTC election run ended with status 1\n")
        for run in (solo, depool):
            self.assertEqual((run["result"], run["errors"]), ("no election open", []))

    def test_a_run_after_its_bid_reports_the_bid(self):
        run = self.last(
            "=== 2026-11-15 13:04:01 UTC election run started\n"
            "---INFO: We have already participated in these elections: (1794748240)\n"
            "=== 2026-11-15 13:04:02 UTC election run ended with status 1\n")
        self.assertEqual((run["result"], run["errors"]), ("already bid in this election", []))

    def test_an_idle_run_that_found_a_problem_is_not_called_idle(self):
        run = self.last(
            "=== 2026-11-15 13:24:01 UTC election run started\n"
            "+++-WARN(prepare_elections.sh line 430):There is no elections now! Just check balances and exit!\n"
            "###-ERROR(prepare_elections.sh line 485): Proxy0 -1:p0 is frozen; restore it before elections continue.\n"
            "=== 2026-11-15 13:24:02 UTC election run ended with status 1\n")
        self.assertIsNone(run["result"])
        self.assertEqual(run["errors"], ["###-ERROR(prepare_elections.sh line 485): Proxy0 -1:p0 is frozen; restore it before elections continue."])

    def test_a_run_stopped_by_a_half_signed_transaction_says_so(self):
        """Every run stops while one waits in the Safe (ELECT-6); the kit says
        why in a warning, not an error line."""
        run = self.last(
            "=== 2026-11-15 12:58:01 UTC election run started\n"
            "+++WARNING(prepare_elections.sh line 218): You have unsigned transactions on the validator address!! Transactions: to elector: 0; To DePool: 1\n"
            "+++-WARNING(prepare_elections.sh line 247): : You have unsigned transactions to DePool on the validator address!! Sign it first before continue!\n"
            "=== 2026-11-15 12:58:02 UTC election run ended with status 4\n")
        self.assertEqual(run["status"], 4)
        self.assertIn("half-signed", run["result"])
        self.assertEqual(run["errors"], ["+++-WARNING(prepare_elections.sh line 247): : You have unsigned transactions to DePool on the validator address!! Sign it first before continue!"])

    def test_an_end_mark_written_after_a_cut_line_is_still_read(self):
        """A run killed while the kit was printing: its end mark follows the cut line."""
        run = self.last(
            "=== 2026-11-15 14:18:01 UTC election run started\n"
            "---INFO: Send tik query to Depool... === 2026-11-15 14:18:06 UTC election run ended with status 143\n")
        self.assertEqual((run["ended"], run["status"]), ("2026-11-15 14:18:06 UTC", 143))

    def test_a_log_without_a_marked_run_reports_none(self):
        self.assertIsNone(self.describe(enabled=True)["last_run"])

    def test_being_elected_for_the_next_round_is_reported_separately(self):
        value = self.describe(enabled=True, statistics={"in_next_vset_p36": True})
        self.assertTrue(value["chain"]["elected_for_next_round"])
        self.assertFalse(value["chain"]["validating"])

    def test_an_unreachable_console_is_reported_instead_of_claimed_idle(self):
        value = self.describe(enabled=True, console_error="container is not running")
        self.assertEqual(value["chain"], {"error": "container is not running"})

    def test_a_schedule_alone_never_implies_validation(self):
        self.assertNotIn("chain", self.describe(enabled=True))


@unittest.skipUnless(shutil.which("bash"), "Requires a POSIX workspace")
class ScriptRefreshTests(unittest.TestCase):
    def setUp(self):
        self.addCleanup(os.umask, os.umask(0o077))
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.root / "source"
        for component in provisioning.SOURCE_COMPONENTS:
            (self.source / component).mkdir(parents=True)
        # env.sh must already declare every managed setting, as upstream's does.
        self.config = operational_node()
        self.config["source_spec"] = {"local": str(self.source), "repo": None, "ref": None}
        declared = configuration.build_node_environment(self.config)
        (self.source / "scripts/env.sh").write_text(
            "".join(f"export {key}=placeholder\n" for key in declared)
        )
        (self.source / "scripts/functions.shinc").write_text("original\n")
        (self.source / "scripts/run.sh").write_text("echo original\n")
        (self.source / "contracts/a.tvc").write_text("contract\n")
        self.store = storage.NodeStateStore(self.root / "state")
        self.directory = self.store.node_directory(self.config["name"])
        for component in provisioning.SOURCE_COMPONENTS:
            (self.directory / component).mkdir(parents=True)
            os.chmod(self.directory / component, 0o700)
        with tempfile.TemporaryDirectory(dir=self.directory) as work:
            staged, _ = provisioning.render_source_snapshot(
                self.store, self.config, Path(work)
            )
            for component in provisioning.SOURCE_COMPONENTS:
                shutil.rmtree(self.directory / component)
                shutil.copytree(staged / component, self.directory / component)
                storage.restrict_workspace_permissions(self.directory / component)

    def test_an_unchanged_source_reports_no_work(self):
        plan = provisioning.refresh_node_scripts(self.store, self.config, dry_run=True)
        self.assertFalse(plan["changed"])
        self.assertEqual(plan["components"]["scripts"]["updated"], [])

    def test_a_changed_source_is_reported_and_installed_with_a_backup(self):
        (self.source / "scripts/functions.shinc").write_text("fixed\n")
        (self.source / "scripts/added.shinc").write_text("new\n")
        (self.source / "scripts/run.sh").unlink()
        plan = provisioning.refresh_node_scripts(self.store, self.config, dry_run=True)
        self.assertEqual(plan["components"]["scripts"]["updated"], ["functions.shinc"])
        self.assertEqual(plan["components"]["scripts"]["added"], ["added.shinc"])
        self.assertEqual(plan["components"]["scripts"]["removed"], ["run.sh"])
        # A dry run changes nothing.
        self.assertEqual((self.directory / "scripts/functions.shinc").read_text(), "original\n")

        applied = provisioning.refresh_node_scripts(self.store, self.config)
        self.assertEqual((self.directory / "scripts/functions.shinc").read_text(), "fixed\n")
        self.assertEqual((self.directory / "scripts/added.shinc").read_text(), "new\n")
        self.assertFalse((self.directory / "scripts/run.sh").exists())
        backup = Path(applied["backup"])
        self.assertEqual((backup / "scripts/functions.shinc").read_text(), "original\n")
        self.assertEqual((backup / "scripts/run.sh").read_text(), "echo original\n")

    def test_refreshing_keeps_the_directory_so_container_mounts_stay_valid(self):
        before = (self.directory / "scripts").stat().st_ino
        (self.source / "scripts/functions.shinc").write_text("fixed\n")
        provisioning.refresh_node_scripts(self.store, self.config)
        self.assertEqual((self.directory / "scripts").stat().st_ino, before)

    def test_refreshed_files_keep_private_permissions(self):
        (self.source / "scripts/functions.shinc").write_text("fixed\n")
        (self.source / "scripts/added.sh").write_text("echo new\n")
        provisioning.refresh_node_scripts(self.store, self.config)
        from stat import S_IMODE
        self.assertEqual(S_IMODE((self.directory / "scripts/functions.shinc").stat().st_mode), 0o600)
        self.assertEqual(S_IMODE((self.directory / "scripts/added.sh").stat().st_mode), 0o700)

    def test_a_subdirectory_emptied_by_the_refresh_is_removed(self):
        extra = self.source / "scripts/extra"
        extra.mkdir()
        (extra / "old.shinc").write_text("old\n")
        provisioning.refresh_node_scripts(self.store, self.config)
        self.assertTrue((self.directory / "scripts/extra/old.shinc").exists())
        shutil.rmtree(extra)
        # Without pruning the empty directory the fingerprint check below fails.
        provisioning.refresh_node_scripts(self.store, self.config)
        self.assertFalse((self.directory / "scripts/extra").exists())

    def test_a_node_without_recorded_source_inputs_is_refused(self):
        self.config["source_spec"] = None
        with self.assertRaisesRegex(process.OperationError, "No saved source inputs"):
            provisioning.refresh_node_scripts(self.store, self.config, dry_run=True)

    def test_a_refresh_records_the_new_source_hashes(self):
        (self.source / "scripts/functions.shinc").write_text("fixed\n")
        provisioning.refresh_node_scripts(self.store, self.config)
        self.assertEqual(
            self.config["source_hashes"]["scripts"],
            storage.calculate_directory_fingerprint(self.directory / "scripts"),
        )

    def test_the_render_that_was_approved_is_the_one_installed(self):
        """A source that moves while the operator reads the plan, as a git
        branch can, must not slip a change past the question."""
        (self.source / "scripts/functions.shinc").write_text("fixed\n")
        shown = []

        def approve(plan):
            shown.append(plan["components"]["scripts"]["updated"])
            (self.source / "scripts/functions.shinc").write_text("unreviewed\n")

        provisioning.refresh_node_scripts(self.store, self.config, confirm=approve)
        self.assertEqual(shown, [["functions.shinc"]])
        self.assertEqual((self.directory / "scripts/functions.shinc").read_text(), "fixed\n")

    def test_a_declined_refresh_installs_nothing(self):
        (self.source / "scripts/functions.shinc").write_text("fixed\n")

        def decline(plan):
            raise process.OperationError("Cancelled; no action taken")

        with self.assertRaisesRegex(process.OperationError, "Cancelled"):
            provisioning.refresh_node_scripts(self.store, self.config, confirm=decline)
        self.assertEqual((self.directory / "scripts/functions.shinc").read_text(), "original\n")
        self.assertFalse((self.directory / ".script-backups").exists())

    def installed_kit(self, change=None):
        """A copy of this node's kit standing in for the one installed with evernode."""
        installed = self.root / "installed"
        shutil.copytree(self.source, installed)
        if change:
            (installed / "scripts/functions.shinc").write_text(change)
        kit = patch.object(configuration, "BUNDLED_KIT", installed)
        kit.start()
        self.addCleanup(kit.stop)
        self.config["project_source"] = str(self.source)
        return installed

    def test_bundled_shows_the_move_and_changes_nothing_in_a_dry_run(self):
        self.installed_kit("fixed\n")
        plan = provisioning.refresh_node_scripts(
            self.store, self.config, dry_run=True, bundled=True
        )
        self.assertEqual(plan["source"], {"from": str(self.source), "to": "bundled"})
        self.assertEqual(plan["components"]["scripts"]["updated"], ["functions.shinc"])
        self.assertTrue(plan["changed"])
        self.assertEqual(self.config["source_spec"]["local"], str(self.source))

    def test_bundled_installs_the_installed_kit_and_records_the_move(self):
        self.installed_kit("fixed\n")
        shown = []
        provisioning.refresh_node_scripts(
            self.store, self.config, confirm=shown.append, bundled=True
        )
        self.assertEqual(len(shown), 1)
        self.assertEqual((self.directory / "scripts/functions.shinc").read_text(), "fixed\n")
        self.assertEqual(self.config["source_spec"], configuration.BUNDLED_SOURCE_SPEC)
        self.assertEqual(self.config["project_source"], "bundled")
        self.assertTrue(self.config["project_commit"].startswith("bundled with evernode "))

    def test_bundled_records_the_move_when_no_file_differs(self):
        self.installed_kit()
        shown = []
        plan = provisioning.refresh_node_scripts(
            self.store, self.config, confirm=shown.append, bundled=True
        )
        self.assertTrue(plan["changed"])
        self.assertEqual(len(shown), 1)
        self.assertNotIn("backup", plan)
        self.assertEqual(self.config["source_spec"], configuration.BUNDLED_SOURCE_SPEC)

    def test_a_declined_move_keeps_the_recorded_source(self):
        self.installed_kit("fixed\n")

        def decline(plan):
            raise process.OperationError("Cancelled; no action taken")

        with self.assertRaisesRegex(process.OperationError, "Cancelled"):
            provisioning.refresh_node_scripts(
                self.store, self.config, confirm=decline, bundled=True
            )
        self.assertEqual(self.config["source_spec"]["local"], str(self.source))

    def test_bundled_on_a_node_already_there_is_a_plain_refresh(self):
        self.installed_kit()
        self.config["source_spec"] = dict(configuration.BUNDLED_SOURCE_SPEC)
        plan = provisioning.refresh_node_scripts(
            self.store, self.config, dry_run=True, bundled=True
        )
        self.assertNotIn("source", plan)
        self.assertFalse(plan["changed"])

    def test_a_local_kit_that_is_gone_names_the_way_out(self):
        shutil.rmtree(self.source)
        with self.assertRaisesRegex(
            process.OperationError, "No election kit at .*node sync-scripts --bundled"
        ):
            provisioning.refresh_node_scripts(self.store, self.config, dry_run=True)


class NodeStatusReportTests(unittest.TestCase):
    """A node whose schedule is installed has finished setup."""

    def status(self, *, enabled, stage="ready-for-elections"):
        from evernode import nodes
        with (
            patch("evernode.nodes.docker.inspect_managed_container", return_value=None),
            patch("evernode.elections.node_election_cron_path") as path,
        ):
            path.return_value.exists.return_value = enabled
            return nodes.get_node_status(operational_node(stage))

    def test_an_operating_node_advertises_no_further_setup_step(self):
        self.assertIsNone(self.status(enabled=True)["next_setup_command"])

    def test_a_node_awaiting_setup_still_names_its_next_step(self):
        value = self.status(enabled=False, stage="depool-deployed")
        self.assertEqual(value["next_setup_command"], "evernode depool stake-initial -n validator01")


class StakeOperationLockTests(unittest.TestCase):
    """A stake operation and a scheduled election sign from the same Safe."""

    def run_action(self, *argv):
        taken = []
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.scripts.execute_validator_script"),
            patch("evernode.scripts.read_depool_state", return_value={}),
            patch("evernode.setup_actions.elections.hold_election_lock") as lock,
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            lock.side_effect = lambda _store, name: taken.append(name) or contextlib.nullcontext()
            store.return_value.load_node_config.return_value = operational_node()
            cli.main(list(argv))
        return taken

    def test_stake_operations_hold_the_election_lock(self):
        for argv in (
            ("depool", "withdraw", "-n", "validator01", "--all", "--yes"),
            ("depool", "withdraw", "-n", "validator01", "--amount", "10", "--yes"),
            ("depool", "replenish", "-n", "validator01", "--amount", "10", "--yes"),
            ("depool", "stake-initial", "-n", "validator01", "--yes"),
        ):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_action(*argv), ["validator01"])

    def test_nominator_prepare_holds_it_because_it_rewrites_env_sh(self):
        """A run sources env.sh again when it bids, so the address and the
        tools image it names must not change in the middle of a run."""
        with patch("evernode.setup_actions.nominator.prepare", return_value=({}, {})):
            taken = self.run_action("nominator", "prepare", "-n", "validator01", "--yes")
        self.assertEqual(taken, ["validator01"])

    def test_read_only_and_verification_actions_do_not_take_it(self):
        for argv in (
            ("depool", "info", "-n", "validator01"),
            ("wallet", "verify", "-n", "validator01"),
        ):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_action(*argv), [])

    def test_a_running_election_blocks_a_stake_operation(self):
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.scripts.execute_validator_script") as script,
            patch("evernode.setup_actions.elections.hold_election_lock",
                  side_effect=process.OperationError("holds validator01's election lock")),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["depool", "withdraw", "-n", "validator01", "--all", "--yes"])
        self.assertEqual(code, 1)
        script.assert_not_called()
        self.assertIn("election lock", errors.getvalue())

    def test_every_question_is_answered_before_the_lock_is_taken(self):
        """While a prompt waits with the lock held, each scheduled run is skipped."""
        events = []
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.setup_actions.nodes.fetch_node_statistics",
                  return_value={"sync_status": "synchronization_finished",
                                "timediff": 1, "shards_timediff": 1}),
            patch("evernode.setup_actions.ui.confirm_operation",
                  side_effect=lambda *_: events.append("confirmed")),
            patch("evernode.setup_actions.stake.ask_mode",
                  side_effect=lambda *_: events.append("mode chosen") or "single"),
            patch("evernode.setup_actions.stake.set_stake", return_value=({}, {})),
            patch("evernode.setup_actions.elections.hold_election_lock",
                  side_effect=lambda *_: events.append("locked") or contextlib.nullcontext()),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            store.return_value.load_node_config.return_value = operational_node()
            cli.main(["stake", "set", "-n", "validator01"])
        self.assertEqual(events, ["confirmed", "mode chosen", "locked"])


class NodeLogCommandTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.store = storage.NodeStateStore(temporary.name)
        self.config = operational_node()
        self.logs = self.store.node_directory(self.config["name"]) / "logs/validator"
        self.logs.mkdir(parents=True)

    def test_a_missing_log_is_reported_clearly(self):
        from evernode import nodes
        with self.assertRaisesRegex(process.OperationError, "No election-cron log yet"):
            nodes.build_node_log_command(self.store, self.config, "election-cron")

    def test_following_still_waits_for_a_log_that_does_not_exist_yet(self):
        from evernode import nodes
        command = nodes.build_node_log_command(
            self.store, self.config, "election-cron", follow=True
        )
        self.assertIn("-F", command)

    def test_an_existing_log_is_read(self):
        from evernode import nodes
        (self.logs / "election-cron.log").write_text("line\n")
        command = nodes.build_node_log_command(self.store, self.config, "election-cron")
        self.assertEqual(command[:3], ["tail", "-n", "100"])


class ScriptRefreshCommandTests(unittest.TestCase):
    def run_refresh(self, *flags, changed=True):
        plan = {"node": "validator01", "changed": changed, "components": {}}

        def render(store, config, *, dry_run=False, confirm=None, bundled=False):
            # As the real one: the question comes only before installing changes.
            if changed and not dry_run and confirm is not None:
                confirm(plan)
            return plan

        self.events = []
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.elections.hold_election_lock",
                  side_effect=lambda *_: self.events.append("locked") or contextlib.nullcontext()),
            patch("evernode.cli.provisioning.refresh_node_scripts",
                  side_effect=render) as refresh,
            patch("evernode.cli.ui.confirm_operation",
                  side_effect=lambda *_: self.events.append("asked")) as confirm,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()),
        ):
            store.return_value.list_node_names.return_value = ["validator01"]
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["node", "sync-scripts", "-n", "validator01", *flags])
        self.output = output.getvalue()
        return code, refresh, confirm

    def test_an_approved_run_renders_the_source_once(self):
        code, refresh, confirm = self.run_refresh("--yes")
        self.assertEqual(code, 0)
        self.assertEqual(refresh.call_count, 1)
        self.assertFalse(refresh.call_args.kwargs["dry_run"])
        self.assertFalse(refresh.call_args.kwargs["bundled"])
        confirm.assert_not_called()
        self.assertEqual(self.events, ["locked"])

    def test_bundled_asks_the_refresh_to_move_the_node(self):
        code, refresh, confirm = self.run_refresh("--bundled", "--yes")
        self.assertEqual(code, 0)
        self.assertTrue(refresh.call_args.kwargs["bundled"])

    def test_a_dry_run_never_applies_anything(self):
        code, refresh, confirm = self.run_refresh("--dry-run")
        self.assertEqual(code, 0)
        self.assertEqual(refresh.call_count, 1)
        self.assertTrue(refresh.call_args.kwargs["dry_run"])
        confirm.assert_not_called()

    def test_an_interactive_run_renders_once_and_asks_before_installing(self):
        code, refresh, confirm = self.run_refresh()
        self.assertEqual(code, 0)
        self.assertEqual(refresh.call_count, 1)
        self.assertFalse(refresh.call_args.kwargs["dry_run"])
        confirm.assert_called_once()
        # The plan is printed before the question, then what was installed.
        self.assertIn('"changed": true', self.output)
        self.assertIn('"refreshed"', self.output)
        # A question left open holds no lock, so scheduled runs go on.
        self.assertEqual(self.events, ["asked", "locked"])

    def test_nothing_is_applied_when_no_file_differs(self):
        code, refresh, confirm = self.run_refresh(changed=False)
        self.assertEqual(code, 0)
        self.assertEqual(refresh.call_count, 1)
        confirm.assert_not_called()
        self.assertEqual(self.events, [])

    def test_a_scheduled_node_gets_the_runner_and_sequence_of_this_version(self):
        for flags, rewritten in ((("--yes",), 1), (("--dry-run",), 0)):
            with (
                self.subTest(flags=flags),
                patch("evernode.cli.elections.node_election_cron_path") as cron,
                patch("evernode.cli.elections.write_election_programs") as write,
            ):
                # The record is saved first, so a write that fails cannot leave
                # the source of a --bundled move unrecorded.
                saved_first = []
                write.side_effect = lambda store, _: saved_first.append(store.save_node_config.called)
                cron.return_value.exists.return_value = True
                code, _, _ = self.run_refresh(*flags)
                self.assertEqual(code, 0)
                self.assertEqual(saved_first, [True] * rewritten)

    def test_a_held_election_lock_fails_the_node_without_stopping_the_batch(self):
        installed = []

        def render(store, config, *, dry_run=False, confirm=None, bundled=False):
            confirm({"changed": True})  # as the real one: just before installing
            installed.append(config["name"])
            return {"changed": True}

        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.cli.elections.hold_election_lock",
                  side_effect=process.OperationError("holds validator01's election lock")),
            patch("evernode.cli.provisioning.refresh_node_scripts", side_effect=render),
            contextlib.redirect_stdout(io.StringIO()) as output,
        ):
            store.return_value.list_node_names.return_value = ["validator01"]
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["node", "sync-scripts", "--all", "--yes"])
        self.assertEqual(code, 1)
        self.assertEqual(installed, [])
        self.assertIn("election lock", output.getvalue())


class ValidatorSetLifecycleGuardTests(unittest.TestCase):
    """Stopping a node that is in a validator set halted the test network.

    A current-set member misses the blocks it owes; a next-set member is
    required for its successor catchain session to reach consensus, so removing
    one from a small set stops the chain permanently.
    """

    def run_lifecycle(self, action, statistics, *flags, pending=None):
        from evernode import nodes
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.nodes.fetch_node_statistics", return_value=statistics),
            patch("evernode.nodes.pending_election", return_value=pending),
            patch("evernode.nodes.stop_node") as stop,
            patch("evernode.nodes.start_node"),
            patch("evernode.nodes.remove_node") as remove,
            patch("evernode.elections.node_election_cron_path") as cron,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()),
        ):
            cron.return_value.exists.return_value = False
            store.return_value.load_node_config.return_value = operational_node()
            argv = ["node", action, "-n", "validator01", *flags]
            if action == "remove":
                argv.append("--yes")  # Only remove asks for confirmation.
            code = cli.main(argv)
        return code, stop, remove, output.getvalue()

    def test_stopping_a_current_set_member_is_refused(self):
        code, stop, _, text = self.run_lifecycle(
            "stop", {"in_current_vset_p34": True, "in_next_vset_p36": False}
        )
        self.assertEqual(code, 1)
        stop.assert_not_called()
        self.assertIn("current validator set", text)
        self.assertIn("--force", text)

    def test_stopping_a_next_set_member_is_refused(self):
        code, stop, _, text = self.run_lifecycle(
            "stop", {"in_current_vset_p34": False, "in_next_vset_p36": True}
        )
        self.assertEqual(code, 1)
        stop.assert_not_called()
        self.assertIn("next validator set", text)

    def test_a_member_of_both_sets_names_both(self):
        _, _, _, text = self.run_lifecycle(
            "stop", {"in_current_vset_p34": True, "in_next_vset_p36": True}
        )
        self.assertIn("current and next validator set", text)

    def test_restart_and_remove_are_guarded_too(self):
        for action in ("restart", "remove"):
            with self.subTest(action=action):
                code, stop, remove, _ = self.run_lifecycle(
                    action, {"in_current_vset_p34": True}
                )
                self.assertEqual(code, 1)
                stop.assert_not_called()
                remove.assert_not_called()

    def test_a_bid_in_an_open_election_refuses_stop_and_remove(self):
        outside = {"in_current_vset_p34": False, "in_next_vset_p36": False}
        for action in ("stop", "remove"):
            with self.subTest(action=action):
                code, stop, remove, text = self.run_lifecycle(
                    action, outside, pending=1_800_000_900
                )
                self.assertEqual(code, 1)
                stop.assert_not_called()
                remove.assert_not_called()
                self.assertIn("election result is not out yet", text)

    def test_a_bid_does_not_hold_up_a_restart(self):
        """A restart is back long before the round it may be elected into."""
        outside = {"in_current_vset_p34": False, "in_next_vset_p36": False}
        with patch("evernode.elections.hold_election_lock", return_value=contextlib.nullcontext()):
            code, stop, _, _ = self.run_lifecycle("restart", outside, pending=1_800_000_900)
        self.assertEqual(code, 0)
        stop.assert_called_once()

    def test_force_stops_a_node_with_a_pending_bid(self):
        outside = {"in_current_vset_p34": False, "in_next_vset_p36": False}
        code, stop, _, _ = self.run_lifecycle("stop", outside, "--force", pending=1_800_000_900)
        self.assertEqual(code, 0)
        stop.assert_called_once()

    def test_force_fences_a_replaced_validator(self):
        code, stop, _, _ = self.run_lifecycle(
            "stop", {"in_current_vset_p34": True}, "--force"
        )
        self.assertEqual(code, 0)
        stop.assert_called_once()

    def test_a_node_outside_every_set_stops_without_force(self):
        code, stop, _, _ = self.run_lifecycle(
            "stop", {"in_current_vset_p34": False, "in_next_vset_p36": False}
        )
        self.assertEqual(code, 0)
        stop.assert_called_once()

    def test_unknown_membership_is_treated_as_a_member(self):
        """Fail closed: anything but an explicit negative counts as membership."""
        for value in ("yes", 1, "true", "True"):
            with self.subTest(value=value):
                code, stop, _, _ = self.run_lifecycle(
                    "stop", {"in_current_vset_p34": value}
                )
                self.assertEqual(code, 1)
                stop.assert_not_called()

    def test_an_unreachable_console_does_not_block_recovery(self):
        """A stopped or broken node must still be removable."""
        from evernode import nodes
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore") as store,
            patch("evernode.nodes.fetch_node_statistics",
                  side_effect=process.OperationError("container is not running")),
            patch("evernode.nodes.pending_election",
                  side_effect=process.OperationError("container is not running")),
            patch("evernode.nodes.stop_node") as stop,
            patch("evernode.elections.node_election_cron_path") as cron,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            cron.return_value.exists.return_value = False
            store.return_value.load_node_config.return_value = operational_node()
            code = cli.main(["node", "stop", "-n", "validator01"])
        self.assertEqual(code, 0)
        stop.assert_called_once()

    def test_starting_a_node_is_never_guarded(self):
        """Starting a set member is how an operator recovers it, never a hazard."""
        _, _, _, text = self.run_lifecycle("start", {"in_current_vset_p34": True})
        self.assertNotIn("validator set", text)


class CronDaemonDetectionTests(unittest.TestCase):
    """An installed schedule runs nothing without a cron daemon."""

    def detect(self, *, pgrep="/usr/bin/pgrep", codes=None, error=None):
        from evernode import elections
        calls = []

        def run(command, **_):
            calls.append(command[-1])
            if error:
                raise error
            return unittest.mock.Mock(returncode=codes.pop(0))

        with (
            patch("evernode.elections.shutil.which", return_value=pgrep),
            patch("evernode.elections.subprocess.run", side_effect=run),
        ):
            return elections.cron_daemon_state(), calls

    def test_a_running_debian_cron_is_detected(self):
        self.assertEqual(self.detect(codes=[0])[0], "running")

    def test_a_running_crond_is_detected_after_cron_misses(self):
        state, calls = self.detect(codes=[1, 0])
        self.assertEqual(state, "running")
        self.assertEqual(calls, ["cron", "crond"])

    def test_no_daemon_at_all_is_reported(self):
        self.assertEqual(self.detect(codes=[1, 1])[0], "not running")

    def test_a_host_without_pgrep_reports_unknown_rather_than_guessing(self):
        self.assertEqual(self.detect(pgrep=None)[0], "unknown")

    def test_a_failing_pgrep_reports_unknown(self):
        self.assertEqual(self.detect(error=OSError("boom"))[0], "unknown")


class DePoolFundingHintTests(unittest.TestCase):
    """depool prepare names what depool deploy will ask for: DePool_deploy.sh
    refuses a DePool holding less than twice its balance threshold plus 5 tokens."""

    def next_step(self, threshold=None):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        store = storage.NodeStateStore(temporary.name)
        settings = dict(configuration.DEFAULT_ENVIRONMENT)
        if threshold is not None:
            settings["BalanceThresholdT"] = threshold
        config = make_node_configuration(
            "validator01", validator_type="depool", setup_stage="wallet-deployed",
            settings=settings,
            wallet={"mode": "new", "custodians": 1, "required_signatures": 1,
                    "wallet_address": "0:" + "a" * 64, "depool_address": None})
        keys = store.node_directory("validator01") / "keys"
        (keys / "DPKeys_validator01").mkdir(parents=True)
        for path, text in ((keys / "depool.addr", "0:" + "b" * 64),
                           (keys / "DPKeys_validator01" / "depool_seed.txt", " ".join(["word"] * 12))):
            path.write_text(text)
            path.chmod(0o600)
        with patch("evernode.scripts.execute_validator_script"), \
                patch("evernode.wallets.ensure_unassigned"):
            _, result, _ = wallets.depool_prepare(store, config)
        return result["next"]

    def test_the_default_threshold_asks_for_45_tokens(self):
        self.assertIn("with at least 45 tokens", self.next_step())

    def test_the_amount_follows_the_configured_threshold(self):
        self.assertIn("with at least 65 tokens", self.next_step(threshold=30))


@unittest.skipUnless(shutil.which("bash") and shutil.which("sleep"), "Requires bash")
class KilledRunMarkTests(unittest.TestCase):
    """A run killed by SIGTERM (a reboot, kill, a stopped service) must not be
    recorded as a clean run, and its end mark must be readable even when the
    kit was in the middle of a line."""

    def test_a_terminated_run_records_the_signal_on_its_own_line(self):
        import signal
        import subprocess
        import time
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory)
        script = directory / "sequence.sh"
        script.write_text("#!/bin/bash\nset -euo pipefail\n" + elections.RUN_MARKS
                          + "printf 'Send tik query to Depool... '\nsleep 30\n")
        log = directory / "election-cron.log"
        with open(log, "w") as output:
            child = subprocess.Popen(["bash", str(script)], stdout=output, stderr=output,
                                     start_new_session=True)
            time.sleep(1)
            os.killpg(child.pid, signal.SIGTERM)
            child.wait(timeout=20)
        run = elections.last_run(log)
        self.assertEqual(run["status"], 143, log.read_text())
        self.assertTrue(any(line.startswith("=== ") and "ended with status 143" in line
                            for line in log.read_text().splitlines()), log.read_text())
