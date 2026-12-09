"""Dropping a node's Safe and pool: only a node out of every duty may, nothing is sent, every key
is kept, and the node goes back to just after node create."""

import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import MagicMock, patch

from evernode import cli, configuration, process, role, scripts, wallet_drop
from support import make_node_configuration

SAFE = "-1:" + "a" * 64
DEPOOL = "0:" + "b" * 64
NOMINATOR = "-1:" + "c" * 64
POOLS = [{"label": "A", "address": "-1:" + "d" * 64}, {"label": "B", "address": "-1:" + "e" * 64}]
# 2026-12-08 01:00:00Z and 02:00:00Z
ROUND_END, NEXT_ROUND = 1796691600, 1796695200
OUT = {"in_current_vset_p34": False, "in_next_vset_p36": False}
# The published sets: the previous one ran 00:20-00:40Z, the current one runs 00:40-01:00Z.
PREVIOUS, CURRENT = ROUND_END - 2400, ROUND_END - 1200
STARTS = {"previous": PREVIOUS, "current": CURRENT}


def node(validator_type="depool", stage="ready-for-elections", mode="new", **changes):
    settings = {"NOMINATOR_ADDR": NOMINATOR if validator_type == "nominator" else "", "NOMINATOR_RESERVE": 7}
    if validator_type == "denominator":
        settings.update(DENOMINATOR_ADDRS=",".join(item["address"] for item in POOLS), DENOMINATOR_TOOLS_IMAGE="img")
    value = make_node_configuration(
        "validator01",
        phase="console-ready",
        initialized=True,
        validator_type=validator_type,
        setup_stage=stage,
        settings=settings,
        wallet={
            "mode": mode,
            "custodians": 1,
            "required_signatures": 1,
            "wallet_address": SAFE,
            "depool_address": DEPOOL if validator_type == "depool" else None,
        },
    )
    if validator_type == "nominator":
        value.update(nominator={"owner": "0:" + "f" * 64}, nominator_tools_image="nominator-img")
    if validator_type == "denominator":
        value.update(denominator={"pools": POOLS, "bidding": False})
    value.update(changes)
    return value


def unframed(text):
    """TEXT without the red alarm's frame, on one line."""
    return " ".join(text.replace("!", " ").split())


class WalletDropTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.node = self.tmp / "nodes" / "validator01"
        self.keys = self.node / "keys"
        (self.keys / "MSKeys_validator01").mkdir(parents=True)
        (self.keys / "DPKeys_validator01").mkdir()
        (self.node / "scripts").mkdir()
        (self.node / "elections" / "denominator").mkdir(parents=True)
        (self.node / "elections" / "1796688000").mkdir()
        self.node.chmod(0o700)
        for path, text in {
            "MSKeys_validator01/validator01_seed_1.txt": "word " * 12,
            "DPKeys_validator01/depool_seed.txt": "word " * 12,
            "validator01.addr": SAFE,
            "validator01_1.keys.json": "{}",
            "depool.addr": DEPOOL,
            "proxy0.addr": "-1:" + "0" * 64,
        }.items():
            (self.keys / path).write_text(text)
            (self.keys / path).chmod(0o600)
        (self.node / "elections" / "denominator" / "manifest.json").write_text("{}")
        (self.node / "scripts" / "env.sh").write_text(
            f"export NOMINATOR_ADDR={NOMINATOR}\nexport NOMINATOR_RESERVE=7\nexport MSIG_FIX_STAKE=0\n"
        )

    def drop(self, *flags, config=None, statistics=None, bidding=False, election=None, keys=(),
             tty_answer=None, pending=None, later_election=None, elected=(), frozen=(), owed="0",
             depool_read=None, account="Active"):
        """Run wallet drop; returns (exit code, output, the saved config or None, the schedule mock)."""
        store = MagicMock()
        store.node_directory.side_effect = lambda name: self.tmp / "nodes" / name
        store.load_node_config.return_value = config or node()
        # Read twice: before the question, and again under the election lock.
        elections_seen = [election, election if later_election is None else later_election]
        wallet = pending if isinstance(pending, Exception) else None
        # One stack: Python allows 20 nested blocks, and a with statement counts one for each manager.
        with contextlib.ExitStack() as stack:
            enter = stack.enter_context
            enter(patch("evernode.cli.require_root_privileges"))
            enter(patch("evernode.cli.storage.NodeStateStore", return_value=store))
            enter(patch("evernode.setup_actions.scripts.require_node_console"))
            enter(patch("evernode.setup_actions.elections.hold_election_lock"))
            enter(patch("evernode.wallet_drop.nodes.fetch_node_statistics", return_value=dict(statistics or OUT)))
            enter(patch("evernode.wallet_drop.nodes.is_node_synchronized", return_value=True))
            enter(patch("evernode.wallet_drop.nodes.fetch_chain_parameter",
                        side_effect=lambda config, number: {"utime_until": ROUND_END if number == 34 else NEXT_ROUND}))
            enter(patch("evernode.wallet_drop.elections.schedule_can_bid", return_value=bidding))
            enter(patch("evernode.wallet_drop.nodes.validator_keys", return_value=list(keys)))
            enter(patch("evernode.wallet_drop.nodes.pending_election", side_effect=elections_seen))
            schedule = enter(patch("evernode.wallet_drop.elections.disable_node_election_schedule"))
            enter(patch("evernode.scripts.read_wallet_pending", side_effect=wallet,
                        return_value=None if wallet else {"wallet_status": "Active", "wallet_balance_nanotokens": "12500000000",
                                                          "pending_transactions": [{"id": "1"}]}))
            rounds = enter(patch("evernode.wallet_drop.nodes.elected_rounds", return_value=list(elected)))
            enter(patch("evernode.wallet_drop.nodes.validator_set_starts", return_value=dict(STARTS)))
            enter(patch("evernode.scripts.read_elector_past_elections",
                        side_effect=frozen if isinstance(frozen, Exception) else None,
                        return_value=None if isinstance(frozen, Exception) else list(frozen)))
            credit = enter(patch("evernode.scripts.read_elector_credit",
                                 side_effect=owed if isinstance(owed, Exception) else None,
                                 return_value=None if isinstance(owed, Exception) else {"recoverable_nanotokens": owed}))
            enter(patch("evernode.scripts.read_account_status", return_value=account))
            enter(patch("evernode.scripts.read_depool_state", side_effect=depool_read, return_value={
                "self_balance_tokens": "21.5", "own_total_nanotokens": 40000000000000,
                "rounds": [{"stake": "40000000000000", "participantQty": "2"}],
            }))
            enter(patch("evernode.nominator.info", return_value={
                "state": "Active", "liquid_nanotokens": "5000000000", "recoverable_nanotokens": "0", "at_elector": [],
            }))
            enter(patch("evernode.denominator.info", return_value={"pools": [
                {"pool": "A", "phase": "idle", "balance_nanotokens": "2000000000000", "stakers": 3,
                 "stakers_funds_nanotokens": "1000000000000", "validator_funds_nanotokens": "999000000000",
                 "recoverable_nanotokens": "0"},
            ]}))
            stdin = enter(patch("evernode.ui.sys.stdin"))
            asked = enter(patch("builtins.input", return_value=tty_answer or ""))
            output = enter(contextlib.redirect_stdout(io.StringIO()))
            errors = enter(contextlib.redirect_stderr(io.StringIO()))
            stdin.isatty.return_value = tty_answer is not None
            code = cli.main(["wallet", "drop", "-n", "validator01", *flags])
        saved = store.save_node_config.call_args.args[0] if store.save_node_config.called else None
        self.asked, self.stdout, self.rounds, self.credit = asked, output.getvalue(), rounds, credit
        return code, output.getvalue() + errors.getvalue(), saved, schedule

    def archives(self):
        dropped = self.node / "dropped"
        return sorted(dropped.iterdir()) if dropped.exists() else []

    def assert_nothing_changed(self, saved, schedule):
        self.assertIsNone(saved)
        schedule.assert_not_called()
        self.assertEqual(self.archives(), [])
        self.assertTrue((self.keys / "MSKeys_validator01" / "validator01_seed_1.txt").exists())

    def test_each_duty_refuses_alone_and_all_together_in_one_message(self):
        cases = {
            "current": ({"in_current_vset_p34": True, "in_next_vset_p36": False}, False, None,
                        "it is in the current validator set, whose round ends 2026-12-08 01:00:00Z: wait until then"),
            "next": ({"in_current_vset_p34": False, "in_next_vset_p36": True}, False, None,
                     "it is in the next validator set, whose round ends 2026-12-08 02:00:00Z: wait until then"),
            "elections": (OUT, True, None, "its elections are on: run evernode election stop -n validator01"),
            "key": (OUT, False, ROUND_END, "it holds a validator key for the election open now, for the round "
                    "that starts 2026-12-08 01:00:00Z, so it applied or is applying: wait until the election closes"),
        }
        for case, (statistics, bidding, election, reason) in cases.items():
            with self.subTest(case=case):
                code, out, saved, schedule = self.drop("--yes", statistics=statistics, bidding=bidding, election=election)
                self.assertEqual(code, 1)
                self.assertIn("validator01 cannot be dropped now:", out)
                self.assertIn(f"  - {reason}", out)
                self.assertIn("Drop it once none of these applies.", out)
                self.assertNotIn("you can lose", unframed(out), "refused before the warning")
                self.assert_nothing_changed(saved, schedule)
        code, out, saved, schedule = self.drop(
            "--yes", statistics={"in_current_vset_p34": True, "in_next_vset_p36": True}, bidding=True, election=ROUND_END
        )
        self.assertEqual(code, 1)
        for _, _, _, reason in cases.values():
            self.assertIn(f"  - {reason}", out)
        self.assert_nothing_changed(saved, schedule)

    def test_what_cannot_be_read_refuses(self):
        cases = [
            ({"in_current_vset_p34": "unknown", "in_next_vset_p36": False},
             "console does not say whether it is in the current validator set"),
            ({"in_next_vset_p36": False}, "console does not say whether it is in the current validator set"),
        ]
        for statistics, refused in cases:
            with self.subTest(refused=refused):
                code, out, saved, schedule = self.drop("--yes", statistics=statistics)
                self.assertEqual(code, 1)
                self.assertIn(refused, out)
                self.assert_nothing_changed(saved, schedule)
        # The rest straight through the check, which every path runs first.
        store = MagicMock()
        store.node_directory.side_effect = lambda name: self.tmp / "nodes" / name
        with (
            patch("evernode.wallet_drop.nodes.fetch_node_statistics", return_value=dict(OUT)),
            patch("evernode.wallet_drop.nodes.is_node_synchronized", return_value=False),
        ):
            with self.assertRaisesRegex(process.OperationError, "is not synchronized"):
                wallet_drop.refuse(store, node())
        with (
            patch("evernode.wallet_drop.nodes.fetch_node_statistics", return_value=dict(OUT)),
            patch("evernode.wallet_drop.nodes.is_node_synchronized", return_value=True),
            patch("evernode.wallet_drop.elections.schedule_can_bid", return_value=False),
            patch("evernode.wallet_drop.nodes.validator_keys", return_value=None),
        ):
            with self.assertRaisesRegex(process.OperationError, r"validator keys \(node_cfg/config.json\) cannot be read"):
                wallet_drop.refuse(store, node())
        with patch("evernode.wallet_drop.nodes.fetch_node_statistics",
                   side_effect=process.OperationError("Node container is not running")):
            with self.assertRaisesRegex(process.OperationError, "Node container is not running"):
                wallet_drop.refuse(store, node())

    def test_a_node_with_no_safe_begun_has_nothing_to_drop(self):
        for path in sorted(self.keys.iterdir()):
            shutil.rmtree(path) if path.is_dir() else path.unlink()
        code, out, saved, schedule = self.drop("--yes", config=node(stage="node-started"))
        self.assertEqual(code, 1)
        self.assertIn("validator01 has no Safe to drop yet; its role can still change: evernode node setup -n validator01", out)
        self.assertIsNone(saved)
        schedule.assert_not_called()

    def test_it_shows_what_it_forgets_warns_and_asks_and_no_changes_nothing(self):
        code, out, saved, schedule = self.drop(tty_answer="n")
        self.assertEqual(code, 1)
        self.assertIn(f"Safe: {SAFE}", out)
        self.assertIn("Active; balance 12.5 tokens; 1 unsigned transaction(s).", out)
        self.assertIn(f"DePool: {DEPOOL}", out)
        self.assertIn("Stakes in its rounds: 40,000 tokens, from up to 2 participant(s).", out)
        self.assertIn("forget its Safe and its DePool", unframed(out))
        self.assertIn("you can lose all of these assets", unframed(out))
        self.assertIn("first withdraw the assets and inform your stakers", unframed(out))
        self.asked.assert_called_once_with("Are you sure you want to drop wallet and depool? [y/N]: ")
        self.assertIn("Cancelled; no action taken", out)
        self.assert_nothing_changed(saved, schedule)

    def test_the_question_names_the_wallet_and_the_type(self):
        for kind, asked in (
            ("solo", "Are you sure you want to drop wallet? [y/N]: "),
            ("nominator", "Are you sure you want to drop wallet and nominator? [y/N]: "),
            ("denominator", "Are you sure you want to drop wallet and denominator? [y/N]: "),
        ):
            with self.subTest(kind=kind):
                code, out, saved, _ = self.drop(config=node(validator_type=kind), tty_answer="n")
                self.assertEqual(code, 1)
                self.asked.assert_called_once_with(asked)
                self.assertIsNone(saved)

    def test_a_solo_validator_waits_for_its_stake_held_or_owed_by_the_elector(self):
        solo = node(validator_type="solo")
        validated = {"round": "previous", "utime_since": PREVIOUS, "utime_until": CURRENT}
        # The elector saw the set retire 134 s late, so it holds the stake that much past the round's
        # end plus the hold time: its own time is the one named.
        listed = [{"id": PREVIOUS, "unfreeze_at": CURRENT + 600 + 134}, {"id": CURRENT, "unfreeze_at": ROUND_END + 600}]
        held = ("the elector holds its stake of the round that started 2026-12-08 00:20:00Z until 2026-12-08 00:52:14Z: "
                "wait until then, then run evernode stake recover -n validator01")
        owes = "the elector owes its Safe 50,000 tokens: run evernode stake recover -n validator01"
        code, out, saved, schedule = self.drop("--yes", config=solo, elected=[validated], frozen=listed)
        self.assertEqual(code, 1)
        self.assertIn(f"  - {held}", out)
        self.assert_nothing_changed(saved, schedule)
        # unfrozen, not taken back yet
        code, out, saved, schedule = self.drop("--yes", config=solo, elected=[validated], frozen=listed[1:],
                                               owed="50000000000000")
        self.assertEqual(code, 1)
        self.assertIn(f"  - {owes}", out)
        self.assertNotIn("the elector holds", out)
        self.assertEqual(self.credit.call_args.kwargs, {"required": True})
        self.assert_nothing_changed(saved, schedule)
        # listed with the other reasons; the current round is not named twice
        current = {"round": "current", "utime_since": CURRENT, "utime_until": ROUND_END}
        code, out, saved, schedule = self.drop(
            "--yes", config=solo, elected=[validated, current], frozen=listed, owed="50000000000000", bidding=True,
            statistics={"in_current_vset_p34": True, "in_next_vset_p36": False})
        self.assertEqual(code, 1)
        for reason in ("it is in the current validator set", "its elections are on", held, owes):
            self.assertIn(reason, out)
        self.assertEqual(out.count("the elector holds its stake"), 1)
        self.assert_nothing_changed(saved, schedule)
        # back and recovered: the drop goes through
        code, out, saved, _ = self.drop("--yes", config=solo, elected=[validated], frozen=listed[1:])
        self.assertEqual(code, 0, out)
        self.assertEqual(saved["setup_stage"], "node-started")

    def test_other_validators_frozen_rounds_do_not_hold_a_solo_drop(self):
        """The elector always holds the current set's stakes, and the previous set's through its hold
        time: a node that was in neither has nothing there."""
        listed = [{"id": PREVIOUS, "unfreeze_at": CURRENT + 600}, {"id": CURRENT, "unfreeze_at": ROUND_END + 600}]
        code, out, saved, _ = self.drop("--yes", config=node(validator_type="solo"), frozen=listed)
        self.assertEqual(code, 0, out)

    def test_a_round_older_than_the_published_sets_holds_a_solo_drop(self):
        """With a hold time longer than a round, the node's two validator keys no longer reach it."""
        older = PREVIOUS - 1200
        code, out, saved, schedule = self.drop(
            "--yes", config=node(validator_type="solo"), frozen=[{"id": older, "unfreeze_at": ROUND_END + 60}])
        self.assertEqual(code, 1)
        self.assertIn("the elector still holds the stakes of an older round, which started 2026-12-08 00:00:00Z, "
                      "until 2026-12-08 01:01:00Z, and this node's may be among them: wait until then", out)
        self.assert_nothing_changed(saved, schedule)

    def test_a_solo_stake_that_cannot_be_read_refuses(self):
        solo = node(validator_type="solo")
        for keywords, refused in (
            ({"owed": process.OperationError("Could not read what the elector owes " + SAFE)}, "Could not read what the elector owes"),
            ({"frozen": process.OperationError("Could not read the elector's past elections")}, "Could not read the elector's past elections"),
        ):
            with self.subTest(refused=refused):
                code, out, saved, schedule = self.drop("--yes", config=solo, **keywords)
                self.assertEqual(code, 1)
                self.assertIn(refused, out)
                self.assert_nothing_changed(saved, schedule)

    def test_the_other_types_stakes_do_not_hold_the_drop(self):
        validated = {"round": "previous", "utime_since": PREVIOUS, "utime_until": CURRENT}
        listed = [{"id": PREVIOUS, "unfreeze_at": CURRENT + 600}]
        for kind in ("depool", "nominator", "denominator"):
            with self.subTest(kind=kind):
                code, out, saved, _ = self.drop("--yes", config=node(validator_type=kind), elected=[validated],
                                                frozen=listed, owed="50000000000000")
                self.assertEqual(code, 0, out)
                self.rounds.assert_not_called()
                (self.node / "elections" / "denominator").mkdir(exist_ok=True)

    def test_without_a_terminal_it_needs_yes(self):
        code, out, saved, schedule = self.drop()
        self.assertEqual(code, 1)
        self.assertIn("use --yes for explicit noninteractive approval", out)
        self.assert_nothing_changed(saved, schedule)

    def test_yes_moves_every_key_into_the_archive_and_the_node_starts_over(self):
        code, out, saved, schedule = self.drop("--yes")
        self.assertEqual(code, 0, out)
        self.assertIn("you can lose all of these assets", unframed(out), "the warning shows with --yes too")
        self.asked.assert_not_called()
        schedule.assert_called_once_with("validator01")
        [folder] = self.archives()
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        self.assertEqual((folder / "keys").stat().st_mode & 0o777, 0o700)
        # moved, never deleted; keys/ itself stays, because the node's container mounts it
        self.assertEqual((folder / "keys" / "MSKeys_validator01" / "validator01_seed_1.txt").read_text(), "word " * 12)
        self.assertEqual((folder / "keys" / "DPKeys_validator01" / "depool_seed.txt").read_text(), "word " * 12)
        self.assertEqual((folder / "keys" / "validator01_1.keys.json").stat().st_mode & 0o777, 0o600)
        self.assertTrue(self.keys.is_dir())
        self.assertEqual(list(self.keys.iterdir()), [])
        self.assertTrue((self.node / "elections" / "1796688000").is_dir(), "the election history stays")
        record = json.loads((folder / "record.json").read_text())
        self.assertEqual((record["validator_type"], record["wallet"]["wallet_address"], record["setup_stage"]),
                         ("depool", SAFE, "ready-for-elections"))
        self.assertIn("keys/MSKeys_validator01", record["files"])
        # the node is as after node create: no role, no Safe, no pool
        for key in ("validator_type", "wallet", "nominator", "denominator"):
            self.assertNotIn(key, saved)
        self.assertEqual(saved["setup_stage"], "node-started")
        role.require_role_can_be_set(MagicMock(node_directory=lambda name: self.tmp / "nodes" / name), saved)
        result = json.loads(self.stdout[self.stdout.index("\n{\n") + 1:])
        self.assertEqual((result["dropped"], result["wallet_address"], result["kept_in"], result["stage"], result["next"]),
                         ("depool", SAFE, str(folder), "node-started", "evernode node setup -n validator01"))

    def test_a_nominator_and_a_denominator_lose_their_pool_records_and_settings(self):
        code, out, saved, _ = self.drop("--yes", config=node(validator_type="nominator"))
        self.assertEqual(code, 0, out)
        self.assertEqual((saved["settings"]["NOMINATOR_ADDR"], saved["settings"]["NOMINATOR_RESERVE"]), ("", 1000000000))
        self.assertNotIn("nominator_tools_image", saved)
        env = (self.node / "scripts" / "env.sh").read_text()
        self.assertIn("export NOMINATOR_ADDR=''", env)
        self.assertIn("export NOMINATOR_RESERVE=1000000000", env)
        self.assertNotIn("DENOMINATOR_ADDRS", env, "a key env.sh does not hold is not added")
        (self.node / "elections" / "denominator").mkdir(exist_ok=True)
        (self.node / "scripts" / "env.sh").write_text("export DENOMINATOR_ADDRS=x\nexport DENOMINATOR_TOOLS_IMAGE=img\n")
        code, out, saved, schedule = self.drop("--yes", config=node(validator_type="denominator"))
        self.assertEqual(code, 0, out)
        self.assertIn("Pool A: idle; balance 2,000 tokens; 3 staker(s) with 1,000 tokens", out)
        schedule.assert_called_once_with("validator01")
        # Denominator settings belong to a denominator's record only: they go with the role.
        self.assertFalse(set(saved["settings"]) & set(configuration.DENOMINATOR_SETTINGS))
        self.assertFalse((self.node / "elections" / "denominator").exists())
        folder = self.archives()[-1]
        self.assertTrue((folder / "denominator").is_dir())
        self.assertIn("export DENOMINATOR_ADDRS=''", (self.node / "scripts" / "env.sh").read_text())

    def test_the_record_left_is_one_the_store_accepts_for_every_type(self):
        for kind in ("depool", "solo", "nominator", "denominator"):
            with self.subTest(kind=kind):
                code, out, saved, _ = self.drop("--yes", config=node(validator_type=kind))
                self.assertEqual(code, 0, out)
                configuration.validate_saved_node_config(saved, "validator01")

    def test_a_record_the_store_would_refuse_stops_the_drop_before_anything_moves(self):
        with patch("evernode.wallet_drop.configuration.validate_saved_node_config",
                   side_effect=process.OperationError("Invalid saved environment settings")):
            code, out, saved, schedule = self.drop("--yes")
        self.assertEqual(code, 1)
        self.assertIn("Invalid saved environment settings", out)
        self.assert_nothing_changed(saved, schedule)
        self.assertIn(f"export NOMINATOR_ADDR={NOMINATOR}", (self.node / "scripts" / "env.sh").read_text())

    def test_a_terminated_depools_record_goes_with_the_drop(self):
        code, out, saved, _ = self.drop("--yes", config=node(depool_terminated="gone"))
        self.assertEqual(code, 0, out)
        self.assertNotIn("depool_terminated", saved)
        record = json.loads((self.archives()[-1] / "record.json").read_text())
        self.assertEqual(record["depool_terminated"], "gone")

    def test_a_check_that_fails_only_under_the_lock_changes_nothing(self):
        code, out, saved, schedule = self.drop("--yes", election=None, later_election=ROUND_END)
        self.assertEqual(code, 1)
        self.assertIn("you can lose all of these assets", unframed(out), "the first check passed")
        self.assertIn("it holds a validator key for the election open now", out)
        self.assert_nothing_changed(saved, schedule)

    def test_a_depool_that_is_gone_is_said_so_without_the_failed_read(self):
        failed = process.OperationError("###-ERROR: Cannot get DePool state!! In Get_DP_Info()")
        code, out, saved, _ = self.drop("--yes", config=node(depool_terminated="gone"), depool_read=failed, account="Nonexist")
        self.assertEqual(code, 0, out)
        self.assertIn("Its account does not exist: nothing is left in it.", out)
        self.assertNotIn("Get_DP_Info", out)

    def test_what_cannot_be_read_is_said_and_the_drop_goes_on(self):
        code, out, saved, _ = self.drop("--yes", pending=process.OperationError("Could not read the pending transactions"))
        self.assertEqual(code, 0, out)
        self.assertIn("It could not be read (Could not read the pending transactions); its account is Active.", out)
        self.assertEqual(saved["setup_stage"], "node-started")

    def test_an_imported_safe_drops_the_same_way(self):
        code, out, saved, _ = self.drop("--yes", config=node(validator_type="solo", stage="imported", mode="import"))
        self.assertEqual(code, 0, out)
        self.assertNotIn("wallet", saved)
        self.assertEqual(saved["setup_stage"], "node-started")


@unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "Requires bash and jq")
class RequiredCreditReadTests(unittest.TestCase):
    """What the elector owes is read as nothing when the read fails, unless the caller must know."""

    def read(self, owes, required):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        (folder / "env.sh").write_text("")
        (folder / "functions.shinc").write_text(
            "echoerr() { echo \"$@\" >&2; }\n"
            "Get_Current_Elector_Type() { echo '-1:3333 fift'; }\n"
            "Get_Current_Elections_ID() { echo 0; }\n"
            f"Elector_Owes() {{ {owes}; }}\n"
        )
        environment = {"PATH": os.environ["PATH"], "EVERNODE_WALLET": SAFE}
        if required:
            environment["EVERNODE_CREDIT_REQUIRED"] = "1"
        return subprocess.run(["bash", "-c", scripts.SOLO_STAKE_PRELUDE + scripts.ELECTOR_CREDIT_STATUS],
                              cwd=folder, env=environment, capture_output=True, text=True, timeout=30)

    def test_a_failed_read_is_nothing_owed_for_a_report(self):
        result = self.read("return 1", required=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout.strip().splitlines()[-1])["recoverable_nanotokens"], "0")

    def test_a_failed_read_refuses_when_the_caller_must_know(self):
        result = self.read("return 1", required=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"could not read what the elector owes {SAFE}", result.stderr)
        self.assertEqual(result.stdout.strip(), "")

    def test_a_read_that_answers_is_the_same_either_way(self):
        for required in (False, True):
            result = self.read("echo 42", required=required)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout.strip().splitlines()[-1])["recoverable_nanotokens"], "42")


@unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "Requires bash and jq")
class ElectorPastElectionsTests(unittest.TestCase):
    """The elections the elector still holds, read from its own list, for either kind of elector."""

    def read(self, kind, answer, status=0):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        cli_stub = folder / "cli"
        cli_stub.write_text(f"#!/bin/bash\ncat <<'ANSWER'\n{answer}\nANSWER\nexit {status}\n")
        cli_stub.chmod(0o700)
        (folder / "env.sh").write_text(f"CALL_CLI={cli_stub}\nINPL_ELECTIONS_WORK_DIR=/tmp\n")
        kit = (Path(scripts.__file__).parent / "vendor/ever-validator/scripts/functions.shinc").read_text()
        start = kit.index("function Get_Elector_Past_Elections() {")
        (folder / "functions.shinc").write_text(
            "echoerr() { echo \"$@\" >&2; }\n"
            "log_error_stack() { echo \"$@\" >&2; }\n"
            f"Get_Current_Elector_Type() {{ echo '-1:3333 {kind}'; }}\n"
            + kit[start: kit.index("\n}\n", start) + 3]
        )
        with patch("evernode.scripts._import_verification_context", return_value=folder):
            return scripts.read_elector_past_elections(MagicMock(), {"name": "validator01"})

    def test_a_func_electors_list_in_pairs(self):
        answer = ('Running get-method...\nSucceeded.\nResult: [[["1796690467","1796692267","0xf2e6","600"],'
                  '[["1796689267","1796691201","0xab","600"],null]]]')
        self.assertEqual(self.read("fift", answer), [
            {"id": 1796690467, "unfreeze_at": 1796692267}, {"id": 1796689267, "unfreeze_at": 1796691201}])
        self.assertEqual(self.read("fift", "Succeeded.\nResult: [null]"), [])

    def test_an_elector_that_does_not_answer_is_refused(self):
        for kind, answer, status in (("fift", "Error: no state", 1), ("fift", "Succeeded.", 0), ("unknown", "", 0)):
            with self.subTest(kind=kind, answer=answer):
                with self.assertRaises(process.OperationError):
                    self.read(kind, answer, status)


if __name__ == "__main__":
    unittest.main()
