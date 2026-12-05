"""evernode node memory: the change, what it refuses and the container definition."""

import contextlib
import io
import os
import tempfile
import unittest
from unittest.mock import patch

from evernode import configuration, docker, node_memory, process, storage
from evernode.cli import main

from support import make_node_configuration

GIB = 1 << 30


def container(running=True, memory=40 * GIB, swap=80 * GIB):
    """What docker inspect says about a node container that evernode created."""
    return {
        "Id": "c0ffee",
        "State": {"Running": running},
        "HostConfig": {"Memory": memory, "MemorySwap": swap},
    }


class NodeMemoryTests(unittest.TestCase):
    def setUp(self):
        umask = os.umask(0o077)
        self.addCleanup(os.umask, umask)
        guard = patch.object(storage.NodeStateStore, "validate_state_root")
        guard.start()
        self.addCleanup(guard.stop)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = temporary.name
        self.store = storage.NodeStateStore(self.root)
        self.store.node_directory("validator01").mkdir(parents=True)
        self.store.save_node_config(make_node_configuration("validator01"))

    def change(self, found, **ceilings):
        """Run a change against a container in the state FOUND; return the result and docker calls."""
        with patch.object(docker, "inspect_managed_container", return_value=found), patch.object(
            process, "execute_command"
        ) as execute:
            result = node_memory.change(self.store, "validator01", **ceilings)
        return result, [call.args[0] for call in execute.call_args_list]

    def record(self):
        return self.store.load_node_config("validator01")

    def test_a_running_node_gets_more_memory_at_once_and_keeps_its_definition(self):
        definition = self.store.node_directory("validator01") / "compose.json"
        definition.write_text("as written at the last start")
        result, calls = self.change(container(), memory="64G")
        self.assertEqual(
            calls, [["docker", "update", "--memory", "64G", "--memory-swap", "128G", "c0ffee"]]
        )
        self.assertEqual(result["applied"], "now")
        self.assertEqual(result["memory_swap"], "128G")
        self.assertEqual(self.record()["memory"], "64G")
        self.assertNotIn("memory_swap", self.record())
        self.assertEqual(definition.read_text(), "as written at the last start")

    def test_a_stopped_or_missing_container_gets_the_ceiling_at_the_next_start(self):
        result, calls = self.change(container(running=False), memory="32G")
        self.assertEqual(result["applied"], "at the next node start")
        self.assertEqual(calls[0][:4], ["docker", "update", "--memory", "32G"])
        result, calls = self.change(None, memory="48G")
        self.assertEqual(result["applied"], "at the next node start")
        self.assertEqual(calls, [])
        self.assertEqual(self.record()["memory"], "48G")

    def test_a_swap_ceiling_given_is_kept_and_reaches_the_container_definition(self):
        _, calls = self.change(container(), memory_swap="96G")
        self.assertEqual(calls[0][2:6], ["--memory", "40G", "--memory-swap", "96G"])
        _, calls = self.change(container(), memory="64G")
        self.assertEqual(calls[0][2:6], ["--memory", "64G", "--memory-swap", "96G"])
        config = self.record()
        self.assertEqual((config["memory"], config["memory_swap"]), ("64G", "96G"))
        node = docker.build_node_compose_config(config, self.store.node_directory("validator01"))
        self.assertEqual(node["services"]["node"]["memswap_limit"], "96G")

    def test_a_node_without_a_swap_ceiling_keeps_the_definition_it_had(self):
        config = make_node_configuration("validator01")
        node = docker.build_node_compose_config(config, self.store.node_directory("validator01"))
        self.assertEqual(node["services"]["node"]["mem_limit"], "40G")
        self.assertNotIn("memswap_limit", node["services"]["node"])

    def test_refusals_change_neither_the_container_nor_the_record(self):
        self.store.save_node_config(make_node_configuration("validator01", memory_swap="48G"))
        for ceilings, message in (
            ({"memory": "64GB"}, "Invalid ceiling 64GB"),
            ({"memory_swap": "32G"}, "below the memory ceiling"),
            ({"memory": "64G"}, "48G, is below the memory ceiling, 64G"),
            ({"memory": "32G"}, "stop validator01 first"),
        ):
            with self.subTest(ceilings=ceilings):
                with self.assertRaisesRegex(process.OperationError, message):
                    self.change(container(), **ceilings)
                config = self.record()
                self.assertEqual((config["memory"], config["memory_swap"]), ("40G", "48G"))

    def test_the_saved_swap_ceiling_is_checked_on_every_save(self):
        for swap in ("20G", "40", 48):
            with self.subTest(swap=swap), self.assertRaisesRegex(
                process.OperationError, "memory and swap ceiling"
            ):
                self.store.save_node_config(make_node_configuration("validator01", memory_swap=swap))
        self.assertEqual(configuration.memory_bytes("2048M"), 2 * GIB)

    def test_the_command_shows_the_ceilings_and_changes_them_under_the_node_lock(self):
        def run(*words):
            out = io.StringIO()
            with patch("evernode.cli.require_root_privileges"), patch.object(
                docker, "inspect_managed_container", return_value=container()
            ), patch.object(process, "execute_command"), contextlib.redirect_stdout(out):
                code = main(["--state-dir", self.root, "node", "memory", *words])
            return code, out.getvalue()

        code, out = run("-n", "validator01")
        self.assertEqual(code, 0)
        self.assertIn('"memory_swap": "80G"', out)
        self.assertIn('"memory": 42949672960', out)
        with patch.object(self.store.__class__, "acquire_operation_lock", wraps=self.store.acquire_operation_lock) as lock:
            code, out = run("-n", "validator01", "--memory", "64G")
        self.assertEqual(code, 0)
        self.assertIn('"applied": "now"', out)
        lock.assert_called_once_with("validator01")


if __name__ == "__main__":
    unittest.main()
