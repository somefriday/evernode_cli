"""Host dependency inspection and installation for supported Linux hosts."""

import hashlib
import os
import shutil
import sys
import tempfile
from pathlib import Path

from . import process, voting

JQ_VERSION = "1.7.1"
YQ_VERSION = "4.44.5"
# The tools host setup installs from their releases, not from apt: each one's download for an architecture
# `dpkg --print-architecture` names, and the SHA-256 of that release's build. The kit runs on the host, and
# the distributions' own jq differs (1.6 on Ubuntu 22.04 and Debian 12).
PINNED_TOOLS = {
    "jq": (
        f"https://github.com/jqlang/jq/releases/download/jq-{JQ_VERSION}/jq-linux-{{arch}}",
        {
            "amd64": "5942c9b0934e510ee61eb3e30273f1b3fe2590df93933a93d7c58b81d19c8ff5",
            "arm64": "4dd2d8a0661df0b22f1bb9a1f9830f06b6f3b8f7d91211a1ef5d7c4f06a8b4a5",
        },
    ),
    "yq": (
        f"https://github.com/mikefarah/yq/releases/download/v{YQ_VERSION}/yq_linux_{{arch}}",
        {
            "amd64": "638c4b251c49201fc94b598834b715f8f1c6e9b1854d2820772d2c79f0289002",
            "arm64": "8205dd975725cd13bf8ecb03a9ef48ef64fdffdbf2e23cbdd7a4462c5e386211",
        },
    ),
}
TOOL_DIRECTORY = Path("/usr/local/bin")
REQUIRED_COMMANDS = (
    "docker",
    "git",
    "tail",
    "jq",
    "bc",
    "flock",
    "cron",
    "chronyc",
    "gawk",
    # node lsync copies one node's database to another with rsync, which a
    # minimal server image does not carry.
    "rsync",
    "yq",
)
REQUIRED_SERVICES = ("docker", "cron", "chrony")
# host setup builds the vote engine into this directory, on root's PATH and on cron's.
ENGINE_DIRECTORY = "/usr/local/bin"
# Where setup.py puts the engine's sources in the installed package.
ENGINE_SOURCES = Path(__file__).resolve().parent / "vendor" / "vote"


def _find_command(name):
    """Find a command even when root's PATH omits administrative directories."""
    path = shutil.which(name)
    if path:
        return path
    search_path = os.pathsep.join(
        filter(
            None, [os.environ.get("PATH", ""), "/usr/local/sbin", "/usr/sbin", "/sbin"]
        )
    )
    return shutil.which(name, path=search_path)


def collect_host_dependency_report():
    checks = {
        "platform": sys.platform,
        "root": getattr(os, "geteuid", lambda: -1)() == 0,
        "commands": {x: _find_command(x) for x in REQUIRED_COMMANDS},
    }
    for key, cmd in (
        ("docker", ["docker", "info", "--format", "{{.ServerVersion}}"]),
        ("compose", ["docker", "compose", "version"]),
    ):
        try:
            result = process.execute_command(cmd)
            value = result.stdout.strip()
            if not value:
                raise process.OperationError(
                    result.stderr.strip() or f"{key} returned no usable result"
                )
            checks[key] = value
        except process.OperationError as exc:
            checks[key] = {"error": str(exc)}
    checks["services"] = {}
    for service in REQUIRED_SERVICES:
        try:
            result = process.execute_command(
                ["systemctl", "is-active", service], check=False
            )
            checks["services"][service] = (
                result.stdout.strip() or result.stderr.strip() or "inactive"
            )
        except process.OperationError as exc:
            checks["services"][service] = "error: " + str(exc)
    checks["vote_engine"] = vote_engine()
    checks["note"] = (
        "Read-only check. No package installation, firewall change or pruning."
    )
    return checks


def host_dependencies_available(checks):
    return (
        checks.get("platform") == "linux"
        and all(
            bool(checks.get("commands", {}).get(command))
            for command in REQUIRED_COMMANDS
        )
        and all(isinstance(checks.get(key), str) for key in ("docker", "compose"))
        and all(
            checks.get("services", {}).get(service) == "active"
            for service in REQUIRED_SERVICES
        )
        and isinstance(checks.get("vote_engine"), str)
    )


def vote_engine():
    """The installed vote engine's path, or why evernode vote cannot use it."""
    try:
        return voting.find_engine()
    except process.OperationError as exc:
        return {"error": str(exc)}


def install_vote_engine():
    """Build the vote engine this evernode needs, from the sources it was installed
    with, unless that engine is installed already. Docker's output is shown: the
    build takes minutes."""
    if isinstance(vote_engine(), str):
        return
    if not (ENGINE_SOURCES / "Cargo.toml").is_file():
        raise process.OperationError(
            "This evernode was installed without the vote engine's sources: "
            "install it again with pip from its checkout"
        )
    print(f"Building {voting.ENGINE} {voting.ENGINE_VERSION} with Docker", file=sys.stderr, flush=True)
    process.execute_command(
        ["docker", "build", "--output", ENGINE_DIRECTORY, ENGINE_SOURCES],
        timeout=3600,
        stream=True,
    )
    voting.find_engine()


def _os_release():
    values = {}
    try:
        for line in Path("/etc/os-release").read_text().splitlines():
            if "=" in line:
                key, value = line.split("=", 1)
                values[key] = value.strip().strip("'\"")
    except OSError as exc:
        raise process.OperationError("Cannot read /etc/os-release") from exc
    return values


def _detect_distribution(release):
    distro = release.get("ID", "").strip().lower()
    if distro in ("ubuntu", "debian"):
        return distro
    family = release.get("ID_LIKE", "").lower().split()
    if "ubuntu" in family:
        return "ubuntu"
    if "debian" in family:
        return "debian"
    return ""


def _extract_codename(release, distro):
    codename = release.get("VERSION_CODENAME", "").strip().lower()
    if codename:
        return codename
    version = release.get("VERSION", "")
    if "(" in version and ")" in version:
        return version[version.find("(") + 1 : version.find(")")].strip().lower()
    if distro == "debian":
        return {"13": "trixie", "12": "bookworm", "11": "bullseye"}.get(
            release.get("VERSION_ID", "").strip(), ""
        )
    return ""


def _supported_release():
    release = _os_release()
    distro = _detect_distribution(release)
    codename = _extract_codename(release, distro)
    if distro not in ("ubuntu", "debian") or not codename:
        raise process.OperationError(
            "host setup supports Ubuntu and Debian releases with a known VERSION_CODENAME only"
        )
    return distro, codename


def get_setup_plan():
    distro, _ = _supported_release()
    return (
        "install git, bc, gawk, rsync, cron and chrony; Docker Engine, "
        "Buildx and Compose from Docker's official "
        + distro.title()
        + f" repository when missing; jq {JQ_VERSION} and yq {YQ_VERSION} to {TOOL_DIRECTORY}, "
        + "each only with its pinned SHA-256; then enable docker, cron and chrony; build the vote engine "
        + f"{voting.ENGINE} {voting.ENGINE_VERSION} into {ENGINE_DIRECTORY} with Docker "
        + "unless it is installed"
    )


def _docker_plugin_available(plugin):
    if not _find_command("docker"):
        return False
    try:
        result = process.execute_command(["docker", plugin, "version"], check=False)
    except process.OperationError:
        return False
    return result.returncode == 0


def _configure_docker_repository(distro, codename):
    keyring = Path("/etc/apt/keyrings")
    keyring.mkdir(mode=0o755, parents=True, exist_ok=True)
    process.execute_command(
        [
            "curl",
            "-fsSL",
            f"https://download.docker.com/linux/{distro}/gpg",
            "-o",
            keyring / "docker.asc",
        ],
        timeout=120,
    )
    os.chmod(keyring / "docker.asc", 0o644)
    architecture = process.execute_command(
        ["dpkg", "--print-architecture"]
    ).stdout.strip()
    source = (
        f"deb [arch={architecture} signed-by=/etc/apt/keyrings/docker.asc] "
        f"https://download.docker.com/linux/{distro} {codename} stable\n"
    )
    Path("/etc/apt/sources.list.d/docker.list").write_text(source)
    os.chmod("/etc/apt/sources.list.d/docker.list", 0o644)
    process.execute_command(["apt-get", "update"], timeout=600)


def _install_pinned_tool(name, architecture):
    """Download one of PINNED_TOOLS for this architecture and put it in TOOL_DIRECTORY only if its
    SHA-256 is the pinned one; otherwise the command already there stays as it was."""
    url, digests = PINNED_TOOLS[name]
    expected = digests.get(architecture)
    if expected is None:
        raise process.OperationError(
            f"{name} is pinned for {', '.join(digests)} only, not {architecture}"
        )
    target = TOOL_DIRECTORY / name
    descriptor, partial = tempfile.mkstemp(prefix=f".{name}.", dir=TOOL_DIRECTORY)
    os.close(descriptor)
    try:
        process.execute_command(
            ["curl", "--proto", "=https", "--tlsv1.2", "-fL", url.format(arch=architecture), "-o", partial],
            timeout=300,
        )
        digest = hashlib.sha256(Path(partial).read_bytes()).hexdigest()
        if digest != expected:
            raise process.OperationError(
                f"{name}: the download's SHA-256 is {digest}, not the pinned {expected}; "
                f"{target} is left as it was"
            )
        os.chmod(partial, 0o755)
        os.replace(partial, target)
    finally:
        if os.path.exists(partial):
            os.unlink(partial)
    process.execute_command([str(target), "--version"], timeout=60)


def install_host_dependencies():
    """Install the supported Docker runtime and script dependencies on Ubuntu or Debian."""
    distro, codename = _supported_release()
    process.execute_command(["apt-get", "update"], timeout=600)
    process.execute_command(
        [
            "apt-get",
            "install",
            "-y",
            "ca-certificates",
            "curl",
            "git",
            "bc",
            "gawk",
            "rsync",
            "util-linux",
            "procps",
            "cron",
            "chrony",
        ],
        timeout=600,
    )
    engine_missing = not _find_command("docker")
    compose_missing = not _docker_plugin_available("compose")
    buildx_missing = not _docker_plugin_available("buildx")
    if engine_missing or compose_missing or buildx_missing:
        _configure_docker_repository(distro, codename)
    if engine_missing:
        process.execute_command(
            [
                "apt-get",
                "install",
                "-y",
                "docker-ce",
                "docker-ce-cli",
                "containerd.io",
                "docker-buildx-plugin",
                "docker-compose-plugin",
            ],
            timeout=1200,
        )
    elif compose_missing or buildx_missing:
        packages = ["apt-get", "install", "-y"]
        if buildx_missing:
            packages.append("docker-buildx-plugin")
        if compose_missing:
            packages.append("docker-compose-plugin")
        process.execute_command(packages, timeout=600)
    # one build per architecture: an amd64 download on an arm64 server installs a
    # command that exists and cannot run.
    architecture = process.execute_command(
        ["dpkg", "--print-architecture"]
    ).stdout.strip()
    for name in PINNED_TOOLS:
        _install_pinned_tool(name, architecture)
    process.execute_command(
        ["systemctl", "enable", "--now", "docker", "cron", "chrony"], timeout=120
    )
    install_vote_engine()
    checks = collect_host_dependency_report()
    if not host_dependencies_available(checks):
        raise process.OperationError(
            "Installation finished but a required command, service or the vote "
            "engine is still missing; see: evernode host check"
        )
    return checks
