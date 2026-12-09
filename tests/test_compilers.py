"""The compile setup: one pinned toolchain per language, one image per contract.

What a contract's image is built from, what decides its tag, how programs run in
it, and what the FunC toolchain's configuration pins. The compile tests run the
toolchain's compile.cjs directly, so a checkout can run them without Docker; the
image build repeats the same check.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from evernode import compilers, process
from evernode.compilers import func, solidity, tolk

ROOT = Path(__file__).resolve().parents[1]
FUNC = ROOT / "evernode" / "compilers" / "func"
# Every pinned FunC contract: a folder under vendor/ with a PINNED.json.
CONTRACTS = sorted(path.parent for path in (ROOT / "evernode" / "vendor").glob("*/PINNED.json"))
POOL = ROOT / "evernode" / "vendor" / "nominator-pool"
# The elector has no pin: a validator may replace its source.
ELECTOR = ROOT / "evernode" / "vendor" / "elector"
# What the bundled elector compiles to: build B, which elector_upgrade.md part 3 tested.
ELECTOR_CODE_HASH = "2dfaa64c33cb99234a616faf4bfdbc7c13ee2e7526a55f4f2294e365cc7808f2"
INSTALLED = (FUNC / "node_modules").is_dir() and shutil.which("node")


def staged(source):
    """The files build_image would hand to Docker for SOURCE, relative to the build context."""
    with tempfile.TemporaryDirectory() as directory:
        func.stage(Path(source), Path(directory))
        return sorted(p.relative_to(directory).as_posix() for p in Path(directory).rglob("*") if p.is_file())


def copy_of(source, target):
    shutil.copytree(source, target, ignore=shutil.ignore_patterns("node_modules", "__pycache__"))
    return target


class StagingTests(unittest.TestCase):
    """The image of a contract is built from the recipe, the toolchain and the contract, nothing else."""

    def test_every_pinned_contract_is_found(self):
        self.assertEqual([source.name for source in CONTRACTS], ["nominator-pool", "single-nominator"])

    def test_the_context_is_the_recipe_the_toolchain_and_the_contract(self):
        for source in [*CONTRACTS, ELECTOR]:
            with self.subTest(contract=source.name):
                files = staged(source)
                self.assertEqual(
                    [name for name in files if not name.startswith("contract/")],
                    ["Dockerfile", "toolchain/compile.cjs", "toolchain/package-lock.json", "toolchain/package.json"],
                )
                contract = [name for name in files if name.startswith("contract/")]
                present = {name for name in func.CONTRACT_FILES if (source / name).exists()}
                self.assertEqual({name.split("/")[1] for name in contract}, present)

    def test_a_local_install_beside_the_contract_is_left_out(self):
        """node_modules holds symlinks, which the tag's fingerprint refuses, and is not part of the image."""
        with tempfile.TemporaryDirectory() as directory:
            source = copy_of(POOL, Path(directory) / "contract")
            (source / "node_modules" / ".bin").mkdir(parents=True)
            (source / "node_modules" / ".bin" / "func-js").symlink_to("../somewhere/cli.js")
            self.assertFalse([name for name in staged(source) if "node_modules" in name])

    def test_a_contract_without_tools_is_staged_without_them(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "bare"
            (source / "contracts").mkdir(parents=True)
            (source / "contracts" / "main.fc").write_text("() main() { }\n")
            (source / "PINNED.json").write_text("{}\n")
            self.assertEqual(
                [name for name in staged(source) if name.startswith("contract/")],
                ["contract/PINNED.json", "contract/contracts/main.fc"],
            )

    def test_a_contract_without_a_pin_is_staged_without_one(self):
        self.assertEqual([name for name in staged(ELECTOR) if name.startswith("contract/")],
                         ["contract/contracts/elector-code.fc", "contract/contracts/stdlib.fc"])

    def test_a_folder_without_contracts_is_refused_by_name(self):
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(process.OperationError) as caught:
                staged(directory)
            self.assertIn("contracts/", str(caught.exception))

    def test_a_link_or_a_special_file_in_the_contract_is_refused_by_its_path(self):
        """A link could bring any file on this host into the image, and a pipe holds no source."""
        with tempfile.TemporaryDirectory() as directory:
            secret = Path(directory) / "secret"
            secret.write_text("not a source\n")
            cases = [
                ("contracts/linked.fc", lambda path: path.symlink_to(secret)),
                ("contracts/broken.fc", lambda path: path.symlink_to(Path(directory) / "nowhere")),
                ("contracts/pipe.fc", os.mkfifo),
                ("contracts", lambda path: path.symlink_to(POOL / "contracts", target_is_directory=True)),
                ("tools/linked.cjs", lambda path: path.symlink_to(secret)),
                ("PINNED.json", lambda path: path.symlink_to(secret)),
            ]
            for number, (name, make) in enumerate(cases):
                with self.subTest(item=name):
                    source = copy_of(POOL, Path(directory) / str(number))
                    item = source / name
                    if item.is_dir():
                        shutil.rmtree(item)
                    elif item.exists():
                        item.unlink()
                    make(item)
                    with self.assertRaises(process.OperationError) as caught:
                        staged(source)
                    self.assertIn(f"{item} is a link or a special file", str(caught.exception))


class ImageTests(unittest.TestCase):
    """An image's tag is a digest of every input, so changed inputs never reuse an older image."""

    def tag(self, toolchain, source):
        with patch.object(func, "TOOLCHAIN", toolchain), patch("evernode.docker.image_exists", return_value=True), \
                patch("evernode.process.execute_command") as execute:
            tag, built = func.build_image("pool", source)
        self.assertFalse(built)
        execute.assert_not_called()
        return tag

    def test_every_input_decides_the_tag(self):
        with tempfile.TemporaryDirectory() as directory:
            toolchain = copy_of(FUNC, Path(directory) / "func")
            source = copy_of(POOL, Path(directory) / "pool")
            first = self.tag(toolchain, source)
            self.assertRegex(first, r"^local/evernode-pool-tools:[0-9a-f]{16}$")
            self.assertEqual(self.tag(toolchain, source), first)
            changes = {
                "the recipe": (toolchain / "Dockerfile", "# changed\n"),
                "the lockfile": (toolchain / "package-lock.json", "\n"),
                "the configuration": (toolchain / "package.json", "\n"),
                "the compile script": (toolchain / "compile.cjs", "// changed\n"),
                "a contract source": (source / "contracts" / "pool.fc", ";; changed\n"),
                "the contract's tools": (source / "tools" / "cells.cjs", "// changed\n"),
                "the contract's pin": (source / "PINNED.json", "\n"),
            }
            seen = {first}
            for what, (path, addition) in changes.items():
                with self.subTest(changed=what):
                    path.write_text(path.read_text() + addition)
                    tag = self.tag(toolchain, source)
                    self.assertNotIn(tag, seen)
                    seen.add(tag)

    def test_a_missing_image_is_built_on_the_pinned_node_image(self):
        commands = []

        def build(arguments, timeout):
            self.assertTrue((Path(arguments[-1]) / "Dockerfile").is_file())
            commands.append(arguments)

        with patch("evernode.docker.image_exists", return_value=False), \
                patch("evernode.process.execute_command", side_effect=build):
            tag, built = func.build_image("nominator", POOL)
        self.assertTrue(built)
        self.assertRegex(tag, r"^local/evernode-nominator-tools:[0-9a-f]{16}$")
        command = commands[0]
        self.assertEqual(command[:4], ["docker", "build", "--tag", tag])
        self.assertIn(f"NODE_IMAGE={func.node_image()}", command)
        self.assertFalse(Path(command[-1]).exists(), "the build context is removed afterwards")

    def test_a_contract_off_its_pinned_hash_is_refused_by_that_line_alone(self):
        compiled, pinned = "e4" * 32, "55" * 32
        log = ("#0 building with \"default\" instance using docker driver\n#13 [stage-1 6/6] RUN node compile.cjs\n"
               f"#13 0.334 the contract compiles to {compiled}, but its PINNED.json pins {pinned}\n"
               "ERROR: failed to build: failed to solve: exit code: 1")
        with patch("evernode.docker.image_exists", return_value=False), \
                patch("evernode.process.execute_command", side_effect=process.OperationError(log)):
            with self.assertRaises(process.OperationError) as caught:
                func.build_image("nominator", POOL)
        self.assertEqual(str(caught.exception),
                         f"{POOL}: the contract compiles to {compiled}, but its PINNED.json pins {pinned}; nothing was built")
        # any other failure is passed on as Docker reported it
        with patch("evernode.docker.image_exists", return_value=False), \
                patch("evernode.process.execute_command", side_effect=process.OperationError("no space left on device")):
            with self.assertRaisesRegex(process.OperationError, "^no space left on device$"):
                func.build_image("nominator", POOL)

    def test_a_program_sees_its_work_directory_and_nothing_else(self):
        with patch("evernode.process.execute_command") as execute:
            compilers.run("local/x:1", "true", Path("/state/work"), {"A": 1}, timeout=7)
        self.assertEqual(execute.call_args.args[0], [
            "docker", "run", "--rm", "--network", "none", "-v", "/state/work:/work",
            "-w", compilers.CONTRACT_HOME, "-e", "A=1", "local/x:1", "true",
        ])
        self.assertEqual(execute.call_args.kwargs, {"timeout": 7})

    def test_a_program_without_a_work_directory_mounts_nothing(self):
        with patch("evernode.process.execute_command") as execute:
            compilers.run("local/x:1", "true")
        self.assertEqual(execute.call_args.args[0], [
            "docker", "run", "--rm", "--network", "none", "-w", compilers.CONTRACT_HOME, "local/x:1", "true",
        ])

    def test_tolk_and_solidity_are_not_implemented(self):
        for language in (tolk, solidity):
            with self.subTest(language=language.__name__):
                with self.assertRaises(NotImplementedError):
                    language.build_image("x", POOL)


class ToolchainTests(unittest.TestCase):
    """package.json configures the FunC toolchain; the lockfile and every contract must agree with it."""

    def setUp(self):
        self.package = json.loads((FUNC / "package.json").read_text())
        self.lock = json.loads((FUNC / "package-lock.json").read_text())

    def test_every_version_is_exact_and_the_node_image_is_pinned_by_digest(self):
        for name, version in self.package["dependencies"].items():
            with self.subTest(package=name):
                self.assertRegex(version, r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")
        self.assertRegex(func.node_image(), r"^node:[\w.-]+@sha256:[0-9a-f]{64}$")

    def test_the_lockfile_is_the_one_for_this_configuration(self):
        self.assertEqual(self.lock["packages"][""]["dependencies"], self.package["dependencies"])
        for name, version in self.package["dependencies"].items():
            with self.subTest(package=name):
                self.assertEqual(self.lock["packages"]["node_modules/" + name]["version"], version)

    def test_every_locked_package_has_a_checksum_and_none_runs_an_install_script(self):
        for path, entry in self.lock["packages"].items():
            if path:
                with self.subTest(package=path):
                    self.assertTrue(entry["integrity"].startswith("sha512-"))
                    self.assertNotIn("hasInstallScript", entry)

    def test_the_recipe_installs_from_the_lockfile_and_checks_the_pin(self):
        recipe = (FUNC / "Dockerfile").read_text()
        self.assertIn("RUN npm ci --ignore-scripts", recipe)
        self.assertIn("RUN node compile.cjs . ", recipe)
        self.assertIn(f"WORKDIR {compilers.CONTRACT_HOME}", recipe)

    def test_each_contract_names_its_sources_and_carries_no_toolchain_of_its_own(self):
        for source in CONTRACTS:
            pinned = json.loads((source / "PINNED.json").read_text())
            with self.subTest(contract=source.name):
                self.assertTrue(pinned["sources"])
                for name in pinned["sources"]:
                    self.assertTrue((source / name).is_file(), name)
                self.assertNotIn("compiler", pinned)
                for name in ("package.json", "package-lock.json"):
                    self.assertFalse((source / name).exists(), name)


@unittest.skipUnless(INSTALLED, "the FunC toolchain is not installed in this checkout (npm ci in evernode/compilers/func)")
class CompileTests(unittest.TestCase):
    """compile.cjs, the one compile of a contract: in the image build and in every prepare or vote."""

    def compile(self, source, out):
        return subprocess.run(["node", str(FUNC / "compile.cjs"), str(source), str(out)],
                              capture_output=True, text=True, timeout=300)

    def test_each_contract_compiles_to_its_pinned_hash(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in CONTRACTS:
                with self.subTest(contract=source.name):
                    out = Path(directory) / (source.name + ".boc")
                    result = self.compile(source, out)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    pinned = json.loads((source / "PINNED.json").read_text())
                    compiled = json.loads(result.stdout)
                    self.assertEqual((compiled["codeHash"], compiled["codeHashBase64"]),
                                     (pinned["codeHash"], pinned["codeHashBase64"]))
                    self.assertTrue(out.is_file())

    def test_another_hash_is_refused_and_nothing_is_written(self):
        with tempfile.TemporaryDirectory() as directory:
            source = copy_of(POOL, Path(directory) / "pool")
            pinned = json.loads((source / "PINNED.json").read_text())
            pinned["codeHash"] = "0" * 64
            (source / "PINNED.json").write_text(json.dumps(pinned))
            out = Path(directory) / "code.boc"
            result = self.compile(source, out)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("pins " + "0" * 64, result.stderr)
            self.assertFalse(out.exists())

    def test_the_bundled_elector_compiles_without_a_pin(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "elector.boc"
            result = self.compile(ELECTOR, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)["codeHash"], ELECTOR_CODE_HASH)
            self.assertTrue(out.is_file())

    def test_a_folder_without_a_pin_compiles_stdlib_first_then_by_name(self):
        """The order decides the code: in name order alone, stdlib.fc would come last and give other code."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "unpinned"
            (source / "contracts").mkdir(parents=True)
            (source / "contracts" / "stdlib.fc").write_text("int two() { return 2; }\n")
            (source / "contracts" / "a.fc").write_text("int three() { return two() + 1; }\n")
            (source / "contracts" / "b.fc").write_text("() recv_internal() impure { throw_if(100, three() != 3); }\n")
            out = Path(directory) / "code.boc"
            result = self.compile(source, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            code_hash = json.loads(result.stdout)["codeHash"]
            for order, same in ((["stdlib.fc", "a.fc", "b.fc"], True), (["a.fc", "b.fc", "stdlib.fc"], False)):
                with self.subTest(order=order):
                    pin = {"sources": [f"contracts/{name}" for name in order], "codeHash": code_hash}
                    (source / "PINNED.json").write_text(json.dumps(pin))
                    self.assertEqual(self.compile(source, out).returncode == 0, same)


if __name__ == "__main__":
    unittest.main()
