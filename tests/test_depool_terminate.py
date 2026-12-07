"""Terminating a DePool: only with its elections off and its own key; closed once, then ticked from
the Safe after each validator-set change until it is gone."""

import contextlib
import io
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import MagicMock, patch

from evernode import cli, process
from support import make_node_configuration

SAFE = "0:" + "a" * 64
DEPOOL = "0:" + "b" * 64
ROUND_END = 1796691600  # 2026-12-08 01:00:00Z


def depool_node(stage="ready-for-elections", mode="new", validator_type="depool"):
    return make_node_configuration(
        "validator01",
        phase="console-ready",
        validator_type=validator_type,
        setup_stage=stage,
        wallet={"mode": mode, "custodians": 1, "required_signatures": 1,
                "wallet_address": SAFE, "depool_address": DEPOOL},
    )


def state(closed, rounds=()):
    return {"pool_closed": closed, "self_balance_tokens": "21.5", "proxies": ["-1:" + "c" * 64, "-1:" + "d" * 64],
            "rounds": [{"id": str(number), "step": str(step), "stake": str(stake)} for number, step, stake in rounds]}


GONE = process.OperationError("Could not read DePool state")


def unframed(text):
    return " ".join(text.replace("!", " ").split())


class DepoolTerminateTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.keys = self.tmp / "nodes" / "validator01" / "keys"
        self.keys.mkdir(parents=True)
        (self.keys / "depool.keys.json").write_text("{}")

    def run_terminate(self, *flags, config=None, states=(), bidding=False, tty_answer=None, status="Active",
                      proxies=None):
        """Run depool terminate; READS are what read_depool_state answers, in order (an exception
        stands for a DePool that cannot be read). Returns (exit code, output, sent mocks)."""
        store = MagicMock()
        store.node_directory.side_effect = lambda name: self.tmp / "nodes" / name
        store.load_node_config.return_value = config or depool_node()
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore", return_value=store),
            patch("evernode.setup_actions.scripts.require_node_console"),
            patch("evernode.setup_actions.elections.hold_election_lock"),
            patch("evernode.elections.schedule_can_bid", return_value=bidding),
            patch("evernode.scripts.read_depool_state", side_effect=list(states)),
            patch("evernode.scripts.read_account_status", return_value=status),
            patch("evernode.scripts.send_depool_terminator") as terminator,
            patch("evernode.scripts.tick_depool", return_value={"transaction_id": "7"}) as tick,
            patch("evernode.wallets.fund_proxies", side_effect=proxies) as fund,
            patch("evernode.nodes.fetch_chain_parameter", return_value={"utime_until": ROUND_END}),
            patch("evernode.wallets.time.sleep"),
            patch("evernode.ui.sys.stdin") as stdin,
            patch("builtins.input", return_value=tty_answer or "") as asked,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            stdin.isatty.return_value = tty_answer is not None
            code = cli.main(["depool", "terminate", "-n", "validator01", *flags])
        self.asked, self.stdout = asked, output.getvalue()
        return code, output.getvalue() + errors.getvalue(), terminator, tick, fund

    def result(self):
        return json.loads(self.stdout[self.stdout.index("\n{\n") + 1:] if not self.stdout.startswith("{")
                          else self.stdout)

    def test_refused_while_its_elections_are_on_or_without_a_deployed_depool(self):
        cases = [
            ({"bidding": True}, "validator01's elections are on: run evernode election stop -n validator01 first"),
            ({"config": depool_node(validator_type="solo")}, "This node is a solo validator; use evernode stake"),
            ({"config": depool_node(stage="depool-prepared")}, "Complete wallet/DePool setup"),
        ]
        for keywords, refused in cases:
            with self.subTest(refused=refused):
                code, out, terminator, tick, _ = self.run_terminate("--yes", states=[state(False)], **keywords)
                self.assertEqual(code, 1)
                self.assertIn(refused, out)
                terminator.assert_not_called()
                tick.assert_not_called()

    def test_an_open_depool_is_shown_warned_and_asked_about_and_no_sends_nothing(self):
        code, out, terminator, tick, _ = self.run_terminate(
            states=[state(False, [(4, 6, 40000000000000), (5, 1, 0)])], tty_answer="n")
        self.assertEqual(code, 1)
        self.assertIn(f"validator01's DePool {DEPOOL}: open; its own balance 21.5 tokens.", out)
        self.assertIn("Round 4: 40,000 tokens, waiting for the unfreeze.", out)
        self.assertNotIn("Round 5", out)
        self.assertIn("closes the DePool for good", unframed(out))
        self.assertIn("This cannot be undone. Inform your participants first.", unframed(out))
        self.asked.assert_called_once_with("Are you sure you want to terminate depool? [y/N]: ")
        terminator.assert_not_called()
        tick.assert_not_called()

    def test_yes_closes_it_once_then_ticks_it_and_says_when_to_run_again(self):
        held = [(4, 6, 40000000000000)]
        code, out, terminator, tick, fund = self.run_terminate(
            "--yes", states=[state(False, held), state(False, held), state(True, held), state(True, held)])
        self.assertEqual(code, 0, out)
        terminator.assert_called_once()
        self.assertEqual(terminator.call_args.args[2], DEPOOL)
        fund.assert_called_once()
        tick.assert_called_once()
        self.assertEqual(tick.call_args.args[2:], (DEPOOL, SAFE))
        result = self.result()
        self.assertEqual((result["terminator"], result["state"], result["tick"]), ("sent", "closed", {"transaction_id": "7"}))
        self.assertEqual(result["rounds"], [{"round": "4", "step": "waiting for the unfreeze",
                                             "stake_nanotokens": "40000000000000"}])
        self.assertEqual(result["next"], "Run evernode depool terminate -n validator01 again after the next "
                                         "validator-set change, 2026-12-08 01:00:00Z")

    def test_an_imported_depool_without_its_key_is_not_closed_here(self):
        (self.keys / "depool.keys.json").unlink()
        code, out, terminator, tick, _ = self.run_terminate(
            "--yes", config=depool_node(stage="imported", mode="import"), states=[state(False)])
        self.assertEqual(code, 1)
        self.assertIn("holds no key for its DePool: an imported DePool's key stays with its owner", out)
        self.assertNotIn("closes the DePool for good", unframed(out))
        terminator.assert_not_called()
        tick.assert_not_called()
        # once its owner has closed it, the command moves it along
        code, out, terminator, tick, _ = self.run_terminate(
            "--yes", config=depool_node(stage="imported", mode="import"), states=[state(True), state(True), state(True)])
        self.assertEqual(code, 0, out)
        terminator.assert_not_called()
        tick.assert_called_once()

    def test_a_closed_depool_is_only_ticked(self):
        code, out, terminator, tick, _ = self.run_terminate(states=[state(True)], tty_answer="n")
        self.assertEqual(code, 1)
        self.asked.assert_called_once_with(
            "Send validator01's closed DePool a tick from the Safe, so that its rounds that are due complete? "
            "1 token goes with it, and the DePool returns the change. [y/N]: ")
        tick.assert_not_called()
        code, out, terminator, tick, _ = self.run_terminate("--yes", states=[state(True), state(True), state(True)])
        self.assertEqual(code, 0, out)
        terminator.assert_not_called()
        tick.assert_called_once()

    def test_a_depool_that_is_gone_needs_nothing(self):
        code, out, terminator, tick, _ = self.run_terminate(states=[GONE, GONE], status="Nonexist")
        self.assertEqual(code, 0, out)
        self.asked.assert_not_called()
        self.assertIn("is gone: it returned every stake and sent the rest to the Safe", out)
        self.assertEqual(self.result()["state"], "gone")
        terminator.assert_not_called()
        tick.assert_not_called()

    def test_a_depool_that_cannot_be_read_but_exists_is_refused(self):
        code, out, terminator, tick, _ = self.run_terminate("--yes", states=[GONE], status="Active")
        self.assertEqual(code, 1)
        self.assertIn("Could not read DePool state", out)
        terminator.assert_not_called()
        tick.assert_not_called()

    def test_the_tick_that_lets_it_self_destruct_reports_it_gone(self):
        code, out, _, tick, _ = self.run_terminate("--yes", states=[state(True), state(True), GONE], status="Nonexist")
        self.assertEqual(code, 0, out)
        tick.assert_called_once()
        self.assertEqual(self.result()["state"], "gone")

    def test_a_terminator_that_does_not_close_it_stops_before_the_tick(self):
        with patch("evernode.wallets.TERMINATE_WAIT", 0):
            code, out, terminator, tick, _ = self.run_terminate("--yes", states=[state(False)] * 3)
        self.assertEqual(code, 1)
        terminator.assert_called_once()
        tick.assert_not_called()
        self.assertIn("does not read closed after 0 s. Run the command again to check", out)

    def test_after_closing_a_failure_says_the_depool_is_closed(self):
        code, out, _, tick, _ = self.run_terminate(
            "--yes", states=[state(False), state(False), state(True)],
            proxies=process.OperationError("Proxy 0 of validator01's DePool is frozen; restore it first"))
        self.assertEqual(code, 1)
        self.assertIn("The DePool is closed. Proxy 0 of validator01's DePool is frozen; restore it first", out)
        tick.assert_not_called()


if __name__ == "__main__":
    unittest.main()
