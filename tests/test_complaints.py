"""evernode complaint: what reaches evernode-vote, and what is refused before it runs."""

import base64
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

from evernode import arguments, cli, voting
from support import make_node_configuration
from test_voting import ADDRESS, FAKE_ENGINE

HASH = "3f9a1b2c" + "0" * 56
# complaint file's own flags, as the engine takes them
FILING = ["--validator", "3f9a1b2c", "--from", "2026-12-08T06:00Z", "--to", "2026-12-08T07:00Z", "--fine-share", "10"]


class ComplaintGroupTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        engine = self.tmp / "evernode-vote"
        engine.write_text(FAKE_ENGINE)
        engine.chmod(0o755)
        self.log = self.tmp / "calls.jsonl"
        for context in (
            patch("evernode.voting.shutil.which", return_value=str(engine)),
            patch.dict(os.environ, {"FAKE_ENGINE_LOG": str(self.log)}),
        ):
            context.start()
            self.addCleanup(context.stop)
        os.environ.pop("EVERNODE_ENDPOINT", None)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def complaint(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("evernode.cli.os.geteuid", return_value=1000),
            patch("evernode.cli.storage.NodeStateStore") as store,
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            code = cli.main(["complaint", *argv])
        store.assert_not_called()
        return code, out.getvalue() + err.getvalue()

    def test_each_command_reaches_the_engine_with_the_endpoint_on_a_pipe_and_no_root(self):
        count = ["count", "--validator", "3f9a1b2c", "--from", "2026-12-08T06:00:00Z", "--to", "2026-12-08T07:00:00Z"]
        simulate = ["simulate", "--validator", "3f9a1b2c", "--fine-share", "10"]
        for argv, expected in ((["list"], ["list"]), (["show", HASH], ["show", HASH]), (count, count), (simulate, simulate)):
            with self.subTest(argv=argv):
                self.log.unlink(missing_ok=True)
                code, _ = self.complaint(*argv, "--endpoint", "http://gql/graphql")
                self.assertEqual(code, 0)
                [call] = self.calls()
                self.assertEqual(call["argv"][:2], ["complaint", "--net"])
                self.assertRegex(call["argv"][2], r"^/dev/fd/\d+$")
                self.assertEqual(call["argv"][3:], expected)
                self.assertEqual(call["net"], {"endpoint": "http://gql/graphql", "nodes": []})
                self.assertEqual(call["wrapped"], "1")

    def test_simulate_compiles_an_elector_folder_and_hands_the_engine_its_code(self):
        files = []
        real = voting.run_engine

        def engine(path, command, rest, net=None):
            current = [Path(item.split("@", 1)[1]) for item in rest if "@" in item]
            self.assertTrue(current and all(item.read_bytes() == b"code" for item in current))
            files.extend(current)
            return real(path, command, rest, net)

        def compile_elector(image, program, work=None, environment=None, timeout=300):
            self.assertEqual(program, voting.ELECTOR_COMPILE)
            return subprocess.CompletedProcess([], 0, base64.b64encode(b"code").decode(), "")

        with patch("evernode.compilers.func.build_image", return_value=("local/evernode-elector-tools:x", True)) as build, \
                patch("evernode.compilers.run", side_effect=compile_elector), \
                patch("evernode.voting.run_engine", side_effect=engine):
            code, out = self.complaint("simulate", "--complaint", HASH, "--elector-code", "bundled")
        self.assertEqual(code, 0, out)
        build.assert_called_once_with("elector", voting.ELECTOR_SOURCE)
        [call] = self.calls()
        self.assertEqual(call["argv"][3:], ["simulate", "--complaint", HASH, "--elector-code", f"@{files[0]}"])
        self.assertFalse(files[0].exists())

    def file(self, *argv, euid=1000):
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("evernode.complaints.os.geteuid", return_value=euid),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            try:
                code = cli.main(["complaint", "file", *FILING, "--endpoint", "http://gql/graphql", *argv])
            except SystemExit as exit:  # argparse's own refusals
                code = exit.code
        return code, out.getvalue() + err.getvalue()

    def managed_node(self, validator_type="solo"):
        """A state directory with one node and its Safe's address."""
        state = self.tmp / "state"
        keys = state / "nodes" / "validator01" / "keys"
        keys.mkdir(parents=True, exist_ok=True)
        (keys / "validator01.addr").write_text(ADDRESS + "\n")
        (state / "nodes" / "validator01" / "node_cfg").mkdir(exist_ok=True)
        (state / "nodes" / "validator01" / "node_cfg" / "config.json").write_text("{}")
        store = MagicMock()
        store.node_directory.side_effect = lambda name: state / "nodes" / name
        store.load_node_config.return_value = make_node_configuration(
            "validator01",
            validator_type=validator_type,
            wallet={"mode": "new", "custodians": 2, "required_signatures": 2, "wallet_address": None, "depool_address": None},
        )
        return state, store

    def test_file_pays_from_one_wallet_named_one_way(self):
        code, out = self.file()
        self.assertEqual(code, 1)
        self.assertIn("complaint file pays for the complaint: name the wallet, -n NAME", out)
        code, out = self.file("-n", "validator01", "--pay-from", "payer.json")
        self.assertEqual(code, 2)
        self.assertIn("argument --pay-from: not allowed with argument -n/--name", out)
        code, out = self.file("-n", "validator01")
        self.assertIn("Use sudo evernode complaint file with -n", out)
        # list has no -n: it goes to the engine, which refuses it
        self.complaint("list", "-n", "validator01")
        self.assertEqual(self.calls()[-1]["argv"][3:], ["list", "-n", "validator01"])
        self.log.unlink()
        self.assertEqual(self.calls(), [])
        # --dry-run pays nothing, so it needs no wallet
        self.assertEqual(self.file("--dry-run")[0], 0)
        [dry] = self.calls()
        self.assertEqual(dry["argv"][3:], ["file", *FILING, "--dry-run"])
        self.assertNotIn("payer", dry["net"])
        # a wallet file that holds its key goes by its path
        wallet = self.tmp / "payer.json"
        wallet.write_text(json.dumps({"name": "payer", "type": "multisig", "address": ADDRESS, "secret": "00" * 32}))
        wallet.chmod(0o600)
        self.assertEqual(self.file("--pay-from", str(wallet), "--yes")[0], 0)
        paid = self.calls()[-1]
        self.assertEqual(paid["argv"][3:], ["file", *FILING, "--yes"])
        self.assertEqual(paid["net"]["payer"], str(wallet.absolute()))

    def test_the_safe_files_under_the_node_s_locks_and_the_engine_takes_the_election_lock(self):
        state, store = self.managed_node()
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=store),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.file("-n", "validator01", euid=0)
        self.assertEqual(code, 0, out)
        store.acquire_operation_lock.assert_called_once_with("validator01")
        [paid] = self.calls()
        argv = paid["argv"]
        self.assertNotIn("--yes", argv)
        self.assertEqual(argv[argv.index("--lock") + 1], str(state / "nodes" / "validator01" / "elections" / "evernode-election.lock"))
        self.assertEqual(paid["net"]["payer"]["address"], ADDRESS)
        self.assertEqual(paid["net"]["payer"]["type"], "multisig")

    def test_a_depool_safe_cannot_file(self):
        _, store = self.managed_node(validator_type="depool")
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=store),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.file("-n", "validator01", euid=0)
        self.assertEqual(code, 1)
        self.assertIn("workchain 0, and the elector takes complaints only from the masterchain: pay with --pay-from FILE", out)
        store.acquire_operation_lock.assert_not_called()
        self.assertEqual(self.calls(), [])

    def cast(self, *argv, euid=1000):
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("evernode.complaints.os.geteuid", return_value=euid),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            try:
                code = cli.main(["complaint", "vote", HASH, "--endpoint", "http://gql/graphql", *argv])
            except SystemExit as exit:  # argparse's own refusals
                code = exit.code
        return code, out.getvalue() + err.getvalue()

    def private(self, name, content):
        path = self.tmp / name
        path.write_text(json.dumps(content))
        path.chmod(0o600)
        return path

    def test_a_vote_needs_keys_and_a_wallet_that_carries_it(self):
        code, out = self.cast()
        self.assertEqual(code, 1)
        self.assertIn("complaint vote signs with validator keys: -n NAME or --all", out)
        ring = self.private("ring.json", {"validator_key_ring": {}})
        code, out = self.cast("--keyring", str(ring))
        self.assertIn("The elector takes votes only as internal messages: --keyring and --control need --relay FILE", out)
        code, out = self.cast("-n", "validator01", "--all")
        self.assertEqual(code, 2)
        self.assertEqual(self.calls(), [])
        relay = self.private("relay.json", {"name": "relay", "type": "multisig", "address": "0:" + "1" * 64, "secret": "00" * 32})
        code, out = self.cast("--keyring", str(ring), "--relay", str(relay), "--yes")
        self.assertEqual(code, 0, out)
        [call] = self.calls()
        self.assertEqual(call["argv"][3:], ["vote", HASH, "--yes"])
        self.assertEqual(call["net"]["nodes"], [{"name": str(ring), "keyring": str(ring.absolute())}])
        self.assertEqual(call["net"]["relay"], str(relay.absolute()))

    def test_a_node_s_safe_carries_its_vote_from_any_workchain(self):
        state, store = self.managed_node(validator_type="depool")
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=store),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.cast("-n", "validator01", euid=0)
        self.assertEqual(code, 0, out)
        store.acquire_operation_lock.assert_called_once_with("validator01")
        [call] = self.calls()
        argv = call["argv"]
        self.assertEqual(argv[argv.index("--lock") + 1], str(state / "nodes" / "validator01" / "elections" / "evernode-election.lock"))
        self.assertEqual(call["net"]["relay"]["address"], ADDRESS)
        self.assertEqual([node["name"] for node in call["net"]["nodes"]], ["validator01"])
        code, out = self.cast("-n", "validator01")
        self.assertIn("Use sudo evernode complaint vote with -n or --all", out)

    def test_each_managed_node_s_safe_carries_its_own_vote(self):
        state, store = self.managed_node(validator_type="depool")
        store.list_node_names.return_value = ["validator01"]
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=store),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.cast("--all", euid=0)
        self.assertEqual(code, 0, out)
        store.acquire_operation_lock.assert_called_once_with("validator01")
        [call] = self.calls()
        argv = call["argv"]
        self.assertEqual(argv[argv.index("--lock") + 1], str(state / "nodes" / "validator01" / "elections" / "evernode-election.lock"))
        self.assertNotIn("relay", call["net"])
        [node] = call["net"]["nodes"]
        self.assertEqual(node["relay"]["address"], ADDRESS)

    def test_the_engine_votes_after_the_answer_and_the_lock(self):
        source = (Path(__file__).resolve().parents[1] / "vote/src/complaint/vote.rs").read_text()
        source = source[: source.index("#[cfg(test)]")]
        self.assertLess(source.index("crate::confirm(&question)"), source.index("hold_lock(path)?"))
        self.assertLess(source.index("hold_lock(path)?"), source.index("carrier.transfer("))

    def collect(self, *argv, euid=1000):
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("evernode.complaints.os.geteuid", return_value=euid),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            code = cli.main(["complaint", "collect", "--endpoint", "http://gql/graphql", *argv])
        return code, out.getvalue() + err.getvalue()

    def test_collect_asks_for_one_wallet_s_credit(self):
        code, out = self.collect("--dry-run")
        self.assertEqual(code, 1)
        self.assertIn("complaint collect asks for one wallet's credit: name it, -n NAME", out)
        self.assertEqual(self.calls(), [])
        state, store = self.managed_node()
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=store),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.collect("-n", "validator01", "--yes", euid=0)
        self.assertEqual(code, 0, out)
        [call] = self.calls()
        self.assertEqual(call["argv"][3:5], ["collect", "--yes"])
        self.assertEqual(call["argv"][call["argv"].index("--lock") + 1], str(state / "nodes" / "validator01" / "elections" / "evernode-election.lock"))
        self.assertEqual(call["net"]["payer"]["address"], ADDRESS)
        _, depool = self.managed_node(validator_type="depool")
        with (
            patch("evernode.complaints.storage.NodeStateStore", return_value=depool),
            patch("evernode.storage.validate_private_path"),
        ):
            code, out = self.collect("-n", "validator01", euid=0)
        self.assertEqual(code, 1)
        self.assertIn("workchain 0, and the elector pays credits only to the masterchain, so it owes this Safe nothing", out)

    def test_the_engine_files_after_the_answer_and_the_lock(self):
        source = (Path(__file__).resolve().parents[1] / "vote/src/complaint/file.rs").read_text()
        asked = source.index("crate::confirm(")
        locked = source.index("hold_lock(path)?")
        paid = source.index("payer.transfer(")
        self.assertLess(asked, locked)
        self.assertLess(locked, paid)

    def test_without_endpoint_it_reads_mainnet(self):
        self.complaint("list")
        [call] = self.calls()
        self.assertEqual(call["net"]["endpoint"], arguments.DEFAULT_ENDPOINT)

    def test_refusals_come_before_the_engine_runs(self):
        for argv, refused in (
            (["list", "--net", "net.json"], "--net: evernode describes the network itself"),
            (["list", "--endpoint", " "], "--endpoint is empty"),
        ):
            with self.subTest(argv=argv):
                code, out = self.complaint(*argv)
                self.assertEqual(code, 1)
                self.assertIn(refused, out)
        self.assertEqual(self.calls(), [])

    def test_help_shows_evernode_s_options_then_the_engine_s(self):
        code, out = self.complaint("show", "--help")
        self.assertEqual(code, 0)
        self.assertIn("--endpoint URL", out)
        [call] = self.calls()
        self.assertEqual(call["argv"], ["complaint", "show", "--help"])
        self.assertIsNone(call["net"])

    def test_an_engine_of_another_release_is_refused(self):
        with patch.dict(os.environ, {"FAKE_ENGINE_VERSION": "evernode-vote 0.0.1"}):
            code, out = self.complaint("list")
        self.assertEqual(code, 1)
        self.assertIn(f"needs evernode-vote {voting.ENGINE_VERSION}", out)


if __name__ == "__main__":
    unittest.main()
