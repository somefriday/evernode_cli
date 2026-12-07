"""Dropping a node's pool: evernode forgets it, keeps its files, and the node can make a new one."""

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


def depool_node(stage="ready-for-elections", mode="new", validator_type="depool", depool=DEPOOL):
    return make_node_configuration(
        "validator01",
        validator_type=validator_type,
        setup_stage=stage,
        wallet={
            "mode": mode,
            "custodians": 1,
            "required_signatures": 1,
            "wallet_address": SAFE,
            "depool_address": depool,
        },
    )


def unframed(text):
    """TEXT without the red alarm's frame, on one line."""
    return " ".join(text.replace("!", " ").split())


class DepoolDropTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.node = self.tmp / "nodes" / "validator01"
        self.keys = self.node / "keys"
        (self.keys / "DPKeys_validator01").mkdir(parents=True)
        self.node.chmod(0o700)
        for path, text in {
            "DPKeys_validator01/depool_seed.txt": "word " * 12,
            "DPKeys_validator01/depool.keys.json": "{}",
            "depool.addr": DEPOOL,
            "depool.keys.json": "{}",
            "proxy0.addr": "-1:" + "c" * 64,
            "validator01_1.keys.json": "{}",
        }.items():
            (self.keys / path).write_text(text)
            (self.keys / path).chmod(0o600)

    def drop(self, *flags, config=None, state=None, tty_answer=None):
        """Run depool drop; returns (exit code, output, the saved config or None, the schedule mock)."""
        store = MagicMock()
        store.node_directory.side_effect = lambda name: self.tmp / "nodes" / name
        store.load_node_config.return_value = config or depool_node()
        read = patch("evernode.scripts.read_depool_state",
                     side_effect=state if isinstance(state, Exception) else None,
                     return_value=state if not isinstance(state, Exception) else None)
        with (
            patch("evernode.cli.require_root_privileges"),
            patch("evernode.cli.storage.NodeStateStore", return_value=store),
            patch("evernode.setup_actions.elections.hold_election_lock"),
            patch("evernode.pool_drop.elections.disable_node_election_schedule") as schedule,
            patch("evernode.scripts.read_account_status", return_value="Active"),
            read,
            patch("evernode.ui.sys.stdin") as stdin,
            patch("builtins.input", return_value=tty_answer or "") as asked,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as errors,
        ):
            stdin.isatty.return_value = tty_answer is not None
            code = cli.main(["depool", "drop", "-n", "validator01", *flags])
        saved = store.save_node_config.call_args.args[0] if store.save_node_config.called else None
        self.asked, self.stdout = asked, output.getvalue()
        return code, output.getvalue() + errors.getvalue(), saved, schedule

    def archives(self):
        dropped = self.node / "dropped"
        return sorted(dropped.iterdir()) if dropped.exists() else []

    def test_it_shows_what_the_depool_holds_warns_and_asks(self):
        state = {
            "validator_wallet": SAFE, "self_balance_tokens": "21.5",
            "rounds": [{"stake": "0x9502f9000", "participantQty": "2"}, {"stake": "40000000000000", "participantQty": "1"}],
            "own_total_nanotokens": 40000000000000,
        }
        code, out, saved, schedule = self.drop(state=state, tty_answer="n")
        self.assertEqual(code, 1)
        self.assertIn(f"validator01's DePool: {DEPOOL}", out)
        self.assertIn("Its own balance: 21.5 tokens.", out)
        self.assertIn("Stakes in its rounds: 40,040 tokens, from up to 2 participant(s).", out)
        self.assertIn("This node's own stake in it: 40,000 tokens.", out)
        self.assertIn("you can lose all of these assets", unframed(out))
        self.assertIn("first withdraw the assets and inform your stakers", unframed(out))
        self.asked.assert_called_once_with("Are you sure you want to drop depool? [y/N]: ")
        # answered no: nothing changes
        self.assertIn("Cancelled; no action taken", out)
        self.assertIsNone(saved)
        schedule.assert_not_called()
        self.assertTrue((self.keys / "DPKeys_validator01" / "depool_seed.txt").exists())
        self.assertEqual(self.archives(), [])

    def test_without_a_terminal_it_needs_yes(self):
        code, out, saved, _ = self.drop(state={"validator_wallet": SAFE, "rounds": []})
        self.assertEqual(code, 1)
        self.assertIn("use --yes for explicit noninteractive approval", out)
        self.assertIsNone(saved)

    def test_yes_drops_it_keeps_its_files_and_stops_the_schedule(self):
        code, out, saved, schedule = self.drop("--yes", state={"validator_wallet": SAFE, "rounds": []})
        self.assertEqual(code, 0, out)
        # the warning shows with --yes too; only the question is skipped
        self.assertIn("you can lose all of these assets", unframed(out))
        self.asked.assert_not_called()
        schedule.assert_called_once_with("validator01")
        self.assertEqual((saved["setup_stage"], saved["wallet"]["depool_address"]), ("wallet-deployed", None))
        [folder] = self.archives()
        self.assertTrue(folder.name.endswith("-depool"))
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        # moved, never deleted: the kit finds no DePool key, so depool prepare makes a new one
        self.assertEqual((folder / "DPKeys_validator01" / "depool_seed.txt").read_text(), "word " * 12)
        self.assertFalse((self.keys / "DPKeys_validator01").exists())
        self.assertFalse((self.keys / "depool.addr").exists())
        self.assertTrue((self.keys / "validator01_1.keys.json").exists(), "the Safe's keys stay")
        record = json.loads((folder / "record.json").read_text())
        self.assertEqual((record["depool_address"], record["wallet_address"], record["setup_stage"]),
                         (DEPOOL, SAFE, "ready-for-elections"))
        self.assertEqual(sorted(record["files"]),
                         ["DPKeys_validator01", "depool.addr", "depool.keys.json", "proxy0.addr"])
        result = json.loads(self.stdout[self.stdout.index("{"):])
        self.assertEqual((result["dropped"], result["kept_in"], result["next"]),
                         ("depool", str(folder), "evernode depool prepare -n validator01"))

    def test_a_depool_that_cannot_be_read_is_dropped_after_saying_so(self):
        broken = process.OperationError("Could not read DePool state")
        code, out, saved, _ = self.drop("--yes", state=broken)
        self.assertEqual(code, 0, out)
        self.assertIn("It could not be read (Could not read DePool state); its account is Active.", out)
        self.assertEqual(saved["setup_stage"], "wallet-deployed")

    def test_a_depool_never_constructed_is_named(self):
        code, out, _, _ = self.drop("--yes", state={"validator_wallet": "0:" + "0" * 64, "rounds": []})
        self.assertEqual(code, 0, out)
        self.assertIn("not this node's Safe: it was never constructed.", out)

    def test_nothing_to_drop_is_refused_before_anything_changes(self):
        cases = [
            (depool_node(validator_type="solo", depool=None), "This node is a solo validator"),
            (depool_node(stage="wallet-deployed", depool=None), "has no DePool to drop: it is at stage wallet-deployed"),
            (depool_node(mode="import", stage="imported"), "was imported (depool verify)"),
        ]
        for config, refused in cases:
            with self.subTest(refused=refused):
                code, out, saved, schedule = self.drop("--yes", config=config)
                self.assertEqual(code, 1)
                self.assertIn(refused, out)
                self.assertIsNone(saved)
                schedule.assert_not_called()
        self.assertEqual(self.archives(), [])


if __name__ == "__main__":
    unittest.main()
