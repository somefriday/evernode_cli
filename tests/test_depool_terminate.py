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

from evernode import cli, process, wallets
from support import make_node_configuration

SAFE = "0:" + "a" * 64
DEPOOL = "0:" + "b" * 64
ROUND_END = 1796691600  # 2026-12-08 01:00:00Z
# A network of 20-minute rounds: elections open 10 minutes before a round ends, stakes are held 10 minutes.
TIMING = {"validators_elected_for": 1200, "elections_start_before": 600, "elections_end_before": 150, "stake_held_for": 600}
SET = {"utime_since": ROUND_END - 1200, "utime_until": ROUND_END}
# The round's window for a tick opens 2 minutes after its elections do: 00:52:00Z.
WINDOW = ROUND_END - 600 + 120
# The set before it started at 00:20:00Z. The elector saw the current set 134 s after its start, so
# it holds the earlier set's stakes until 00:52:14Z.
ENDED = ROUND_END - 2400
RELEASE = SET["utime_since"] + 134 + 600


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
    """ROUNDS are (id, step, stake), then the start of the set the round was elected for and its
    completion reason where a test needs them."""
    def one(number, step, stake, elected=0, reason=0):
        return {"id": str(number), "step": str(step), "stake": str(stake),
                "supposedElectedAt": str(elected), "completionReason": str(reason)}

    return {"pool_closed": closed, "self_balance_tokens": "21.5", "proxies": ["-1:" + "c" * 64, "-1:" + "d" * 64],
            "rounds": [one(*item) for item in rounds]}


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
                      proxies=None, now=ROUND_END - 1000, frozen=()):
        """Run depool terminate; READS are what read_depool_state answers, in order (an exception
        stands for a DePool that cannot be read); FROZEN is the elector's list of the elections whose
        stakes it holds, or the error that reading it raises. Returns (exit code, output, sent mocks)."""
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
            patch("evernode.nodes.fetch_chain_parameter", side_effect=lambda config, number: {15: TIMING, 34: SET}[number]),
            patch("evernode.scripts.read_elector_past_elections",
                  **({"side_effect": frozen} if isinstance(frozen, Exception) else {"return_value": list(frozen)})),
            patch("evernode.nodes.validator_set_starts", return_value={"previous": ENDED, "current": SET["utime_since"]}),
            patch("evernode.wallets.time.time", return_value=now),
            patch("evernode.wallets.time.sleep"),
            patch("evernode.ui.sys.stdin") as stdin,
            patch("builtins.input", return_value=tty_answer or "") as asked,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            stdin.isatty.return_value = tty_answer is not None
            code = cli.main(["depool", "terminate", "-n", "validator01", *flags])
        self.asked, self.stdout = asked, output.getvalue()
        self.saved = store.save_node_config.call_args.args[0] if store.save_node_config.called else None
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
        self.assertIn("needs ticks while elections are open, once the stake's hold time has passed", unframed(out))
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
        # closed before the round's window: the next run is at its start, not at the set change
        self.assertEqual(result["next"], "Run evernode depool terminate -n validator01 again at 2026-12-08 00:52:00Z, "
                                         "once elections are open and the stake hold time has passed")

    def test_the_next_run_follows_the_elections_and_the_hold_time(self):
        def at(now, moved, timing=TIMING):
            with patch("evernode.nodes.fetch_chain_parameter", side_effect=lambda config, number: {15: timing, 34: SET}[number]):
                return wallets.next_terminate_run({}, moved, now=now)

        # before the window: its start, whether or not this run moved anything
        self.assertEqual(at(ROUND_END - 1000, True), (WINDOW, "window"))
        self.assertEqual(at(ROUND_END - 1000, False), (WINDOW, "window"))
        # inside it, after a tick that moved the rounds: again in 2 minutes
        self.assertEqual(at(WINDOW + 30, True), (WINDOW + 150, "again"))
        # inside it, nothing moved: the next set's window
        self.assertEqual(at(WINDOW + 30, False), (WINDOW + 1200, "window"))
        # moved, but the set ends within 2 minutes: the next set's window
        self.assertEqual(at(ROUND_END - 100, True), (WINDOW + 1200, "window"))
        # a hold time longer than the elections: the window waits for it
        longer = dict(TIMING, stake_held_for=900)
        self.assertEqual(at(ROUND_END - 1000, True, longer), (ROUND_END - 1200 + 900 + 120, "window"))
        # rounds of 65,536 s with elections and hold time of 32,768 s: half-way into the round, plus the margin
        long_rounds = {"validators_elected_for": 65536, "elections_start_before": 32768, "stake_held_for": 32768}
        with patch("evernode.nodes.fetch_chain_parameter", side_effect=lambda config, number: {
                15: long_rounds, 34: {"utime_since": 2_000_000, "utime_until": 2_065_536}}[number]):
            self.assertEqual(wallets.next_terminate_run({}, True, now=2_000_100), (2_000_000 + 32768 + 120, "window"))

    def test_a_tick_that_moves_the_rounds_inside_the_window_is_followed_in_two_minutes(self):
        waiting, recovering = [(4, 6, 40000000000000)], [(4, 7, 40000000000000)]
        code, out, _, tick, _ = self.run_terminate(
            "--yes", states=[state(True, waiting), state(True, waiting), state(True, recovering)], now=WINDOW + 30)
        self.assertEqual(code, 0, out)
        tick.assert_called_once()
        self.assertEqual(self.result()["next"], "Run evernode depool terminate -n validator01 again at 2026-12-08 00:54:30Z, "
                                                "in 2 minutes: its rounds moved and can move further now")
        # the same run with nothing moved waits for the next round's window
        code, out, _, _, _ = self.run_terminate(
            "--yes", states=[state(True, waiting), state(True, waiting), state(True, waiting)], now=WINDOW + 30)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.result()["next"], "Run evernode depool terminate -n validator01 again at 2026-12-08 01:12:00Z, "
                                                "once elections are open and the stake hold time has passed")

    def test_nothing_is_sent_while_the_elector_holds_the_stake_of_a_round_that_ended(self):
        waiting = [(4, 6, 40000000000000, ENDED)]
        frozen = [{"id": ENDED, "unfreeze_at": RELEASE}, {"id": SET["utime_since"], "unfreeze_at": ROUND_END + 600}]
        refused = ("Nothing is sent to validator01's DePool now: the elector holds the stake of the round that started "
                   "2026-12-08 00:20:00Z until 2026-12-08 00:52:14Z. A tick before the elector releases it can make "
                   "the DePool count that stake as lost. Run evernode depool terminate -n validator01 again at ")
        # at the time the elections and the hold time alone would name, whether it is open or closed
        for closed in (False, True):
            with self.subTest(closed=closed):
                code, out, terminator, tick, fund = self.run_terminate(
                    "--yes", states=[state(closed, waiting)] * 2, frozen=frozen, now=WINDOW)
                self.assertEqual(code, 1)
                self.assertIn(refused + "2026-12-08 00:54:14Z", out)
                terminator.assert_not_called()
                fund.assert_not_called()
                tick.assert_not_called()
        # refused before the question
        code, out, _, tick, _ = self.run_terminate(states=[state(True, waiting)], frozen=frozen, now=WINDOW, tty_answer="y")
        self.assertEqual(code, 1)
        self.assertIn(refused, out)
        self.asked.assert_not_called()
        tick.assert_not_called()
        # the time has passed but the elector still lists the round: 2 minutes from now
        code, out, _, tick, _ = self.run_terminate(
            "--yes", states=[state(True, waiting)] * 2, frozen=frozen, now=RELEASE + 6)
        self.assertEqual(code, 1)
        self.assertIn(refused + "2026-12-08 00:54:20Z", out)
        tick.assert_not_called()

    def test_a_round_the_elector_released_or_one_that_has_not_ended_gets_its_tick(self):
        current = {"id": SET["utime_since"], "unfreeze_at": ROUND_END + 600}
        cases = {
            "released: the elector lists the round no more": ([(4, 6, 40000000000000, ENDED)], [current]),
            "validating in the current set": ([(4, 6, 40000000000000, SET["utime_since"])], [current]),
            "lost its election, so the elector holds nothing of it": (
                [(4, 6, 40000000000000, ENDED, 6)], [{"id": ENDED, "unfreeze_at": RELEASE}, current]),
            "completed": ([(4, 9, 40000000000000, ENDED)], [{"id": ENDED, "unfreeze_at": RELEASE}, current]),
        }
        for label, (rounds, frozen) in cases.items():
            with self.subTest(label):
                code, out, _, tick, _ = self.run_terminate(
                    "--yes", states=[state(True, rounds)] * 3, frozen=frozen, now=WINDOW)
                self.assertEqual(code, 0, out)
                tick.assert_called_once()

    def test_an_elector_that_cannot_be_read_stops_it_before_anything_is_sent(self):
        code, out, terminator, tick, _ = self.run_terminate(
            "--yes", states=[state(False, [(4, 6, 40000000000000, ENDED)])] * 2,
            frozen=process.OperationError("Could not read the elector's past elections"))
        self.assertEqual(code, 1)
        self.assertIn("Could not read the elector's past elections", out)
        terminator.assert_not_called()
        tick.assert_not_called()

    def test_a_completed_round_is_not_shown_as_holding_a_stake(self):
        code, out, _, _, _ = self.run_terminate("--yes", states=[state(True, [(3, 9, 5), (4, 6, 7)])] * 3)
        self.assertEqual(code, 0, out)
        self.assertEqual([item["round"] for item in self.result()["rounds"]], ["4"])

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

    def test_the_node_records_the_close_and_names_what_is_left_to_do(self):
        held = [(4, 6, 40000000000000)]
        code, out, _, _, _ = self.run_terminate(
            "--yes", states=[state(False, held), state(False, held), state(True, held), state(True, held)])
        self.assertEqual(code, 0, out)
        self.assertEqual(self.saved["depool_terminated"], "closed")
        self.assertEqual(wallets.next_setup_command(self.saved), "evernode depool terminate -n validator01")
        # once it is gone, starting over is what is left
        code, out, _, _, _ = self.run_terminate(config=self.saved, states=[GONE, GONE], status="Nonexist")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.saved["depool_terminated"], "gone")
        self.assertEqual(self.result()["next"], "To start over: evernode wallet drop -n validator01")
        self.assertEqual(wallets.next_setup_command(self.saved), "evernode wallet drop -n validator01")
        # a node that never closed its DePool keeps its own next step
        self.assertEqual(wallets.next_setup_command(depool_node()), "evernode election start -n validator01")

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
