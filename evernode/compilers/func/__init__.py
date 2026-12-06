"""FunC: the one pinned toolchain every FunC contract evernode ships is compiled with.

package.json beside this file is the toolchain's configuration: the Node image it
runs in (config.nodeImage, pinned by digest) and the compiler packages, at exact
versions. package-lock.json pins every package they pull in, with its checksum. To
change a version, edit package.json, then refresh the lockfile here with
'npm install --package-lock-only --ignore-scripts'.

compile.cjs compiles a contract folder; one with a PINNED.json must give the code hash
pinned there. The Dockerfile builds a contract's image around it.
"""

import json
from pathlib import Path
import shutil
import tempfile

from ... import docker, process, storage

TOOLCHAIN = Path(__file__).resolve().parent
TOOLCHAIN_FILES = ("package.json", "package-lock.json", "compile.cjs")
# What an image takes from a contract folder; PINNED.json and tools/ are optional.
CONTRACT_FILES = ("PINNED.json", "contracts", "tools")


def node_image():
    """The Node image the toolchain runs in, as package.json pins it."""
    return json.loads((TOOLCHAIN / "package.json").read_text())["config"]["nodeImage"]


def build_image(name, source, timeout=1800):
    """Build the image of the FunC contract in SOURCE, or reuse one built from the same inputs.

    Returns (tag, built). The tag is a digest of everything the image is built from:
    the recipe, the toolchain with its Node image, and the contract. Changed inputs
    therefore never reuse an older image. The build fails unless the contract
    compiles, and, when it has a PINNED.json, to the code hash pinned there.
    """
    with tempfile.TemporaryDirectory() as directory:
        context = Path(directory)
        stage(Path(source), context)
        tag = f"local/evernode-{name}-tools:" + storage.calculate_directory_fingerprint(context)[:16]
        if docker.image_exists(tag):
            return tag, False
        process.execute_command(
            ["docker", "build", "--tag", tag, "--build-arg", f"NODE_IMAGE={node_image()}", str(context)],
            timeout=timeout,
        )
    return tag, True


def stage(source, context):
    """Copy exactly what the image is built from into the build context CONTEXT.

    A contract folder may hold more: node_modules from a local install, with symlinks
    and hundreds of megabytes, or a developer's scratch files. None of it may reach
    the image or decide its tag.
    """
    if not (source / "contracts").is_dir():
        raise process.OperationError(f"{source} has no contracts/ folder, so it is not a FunC contract")
    shutil.copyfile(TOOLCHAIN / "Dockerfile", context / "Dockerfile")
    (context / "toolchain").mkdir()
    for name in TOOLCHAIN_FILES:
        shutil.copyfile(TOOLCHAIN / name, context / "toolchain" / name)
    (context / "contract").mkdir()
    for name in CONTRACT_FILES:
        item = source / name
        if item.is_dir():
            shutil.copytree(item, context / "contract" / name)
        elif item.is_file():
            shutil.copyfile(item, context / "contract" / name)
