"""evernode complaint: what reaches evernode-vote, and what is refused before it runs."""

import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

from evernode import arguments, cli, voting
from test_voting import FAKE_ENGINE

HASH = "3f9a1b2c" + "0" * 56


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
        for argv, expected in ((["list"], ["list"]), (["show", HASH], ["show", HASH]), (count, count)):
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
