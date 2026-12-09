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
import os
from pathlib import Path
import re
import shutil
import stat
import tempfile

from ... import docker, process, storage

TOOLCHAIN = Path(__file__).resolve().parent
TOOLCHAIN_FILES = ("package.json", "package-lock.json", "compile.cjs")
# What an image takes from a contract folder; PINNED.json and tools/ are optional.
CONTRACT_FILES = ("PINNED.json", "contracts", "tools")
# compile.cjs's refusal of a contract that does not compile to the code hash its PINNED.json pins
PIN_REFUSAL = re.compile(r"the contract compiles to [0-9a-f]{64}, but its PINNED\.json pins [0-9a-f]{64}")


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
        try:
            process.execute_command(
                ["docker", "build", "--tag", tag, "--build-arg", f"NODE_IMAGE={node_image()}", str(context)],
                timeout=timeout,
            )
        except process.OperationError as exc:
            # Docker's log of the build buries the one line that says why the contract was refused
            refusal = PIN_REFUSAL.search(str(exc))
            if refusal is None:
                raise
            raise process.OperationError(f"{source}: {refusal.group(0)}; nothing was built") from exc
    return tag, True


def stage(source, context):
    """Copy exactly what the image is built from into the build context CONTEXT.

    A contract folder may hold more: node_modules from a local install, with symlinks
    and hundreds of megabytes, or a developer's scratch files. None of it may reach
    the image or decide its tag. What is copied must be files and folders only
    (refuse_links).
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
        if not os.path.lexists(item):
            continue
        refuse_links(item)
        # The copies keep a link as a link instead of following it, so the tag's fingerprint
        # would refuse one made inside the folder after the check.
        if item.is_dir():
            shutil.copytree(item, context / "contract" / name, symlinks=True)
        else:
            shutil.copyfile(item, context / "contract" / name, follow_symlinks=False)


def refuse_links(path):
    """Refuse PATH, or anything in it, that is not a regular file or a folder, naming it.

    A link points outside the folder: followed, it would bring a file from anywhere on
    this host into the image. A pipe or a device holds no source.
    """
    mode = path.lstat().st_mode
    if stat.S_ISDIR(mode):
        for item in sorted(path.iterdir()):
            refuse_links(item)
    elif not stat.S_ISREG(mode):
        raise process.OperationError(
            f"{path} is a link or a special file. A contract folder may hold only files and folders, "
            "so that nothing from elsewhere on this host reaches the image"
        )
