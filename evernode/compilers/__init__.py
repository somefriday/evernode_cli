"""Compile the contracts evernode ships, each in an image that holds its pinned toolchain.

A contract is a folder:
- its sources, in contracts/;
- PINNED.json, which names the sources in compile order and the code hash they must give.
  The elector has none, since a validator may replace its source: stdlib.fc compiles
  first, the other sources follow by name, and no hash is checked;
- optionally tools/, the contract's own programs that build and read its cells.

Compilation never runs on the host, which needs only Docker and Python. A language
module's build_image(name, source) builds the image of one contract: the language's
pinned toolchain, the contract and its tools. The build fails unless the contract
compiles, to its pinned code hash when it has one, so a usable image of a pinned
contract is evidence that the bytecode is the reviewed one. run() runs programs in
that image.

- func: FunC. Its toolchain and versions are configured in func/package.json.
- tolk, solidity: not implemented; their build_image raises NotImplementedError.
"""

from .. import process

# Where an image keeps the contract and its tools. The kit's scripts run the tools from here.
CONTRACT_HOME = "/opt/nominator"


def run(image, program, work, environment=None, timeout=300):
    """Run a shell program in a contract image, with WORK mounted at /work and no network.

    Nothing else from the host is mounted, so the program sees no key, and with no
    network it cannot reach a chain: signing and broadcasting stay outside.
    """
    command = ["docker", "run", "--rm", "--network", "none", "-v", f"{work}:/work", "-w", CONTRACT_HOME]
    for name, value in (environment or {}).items():
        command += ["-e", f"{name}={value}"]
    return process.execute_command([*command, image, program], timeout=timeout)
