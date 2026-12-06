"""Validate node settings and render the per-node shell environment."""

import ipaddress
import re
import shlex
from pathlib import Path

from . import process

# evernode's own election kit and nominator contract ship inside the package.
# Several commands run scripts only this kit has, so a node gets it unless a
# source flag names another kit. Such a node records its source as bundled,
# not as a path: every render takes the kit of the evernode installed now, so
# the scripts match the code that runs them through upgrades, rollbacks and a
# rebuilt virtual environment.
VENDOR_DIRECTORY = Path(__file__).resolve().parent / "vendor"
BUNDLED_KIT = VENDOR_DIRECTORY / "ever-validator"
BUNDLED_CONTRACT_SOURCE = VENDOR_DIRECTORY / "single-nominator"
# A node's source_spec when it takes the bundled kit: no path, no repository.
BUNDLED_SOURCE_SPEC = {"local": None, "repo": None, "ref": None}
# Cloned only when --project-repo or --project-ref asks for it.
DEFAULT_ORCHESTRATION_REPOSITORY = "https://github.com/Custler/Ever-Validator.git"
NODE_NAME_PATTERN = re.compile(r"^[a-z][a-z0-9-]{0,39}$")
CONTAINER_NAME_PATTERN = re.compile(r"^[a-z0-9][a-z0-9_.-]{0,62}$")
# A container's memory ceiling as Docker reads it: whole mebibytes or gibibytes.
MEMORY_PATTERN = re.compile(r"[1-9][0-9]*[MG]")
MEMORY_UNITS = {"M": 1 << 20, "G": 1 << 30}
VALIDATOR_TYPES = ("depool", "solo", "nominator", "denominator")
# What each validator type is called in the reference scripts' own vocabulary.
STAKE_MODES = {"depool": "depool", "solo": "msig", "nominator": "nominator", "denominator": "denominator"}
# A denominator validator's settings, saved for its nodes only: the pools' terms
# node setup records, the pools and tools image denominator prepare derives, and
# what its messages carry. No other node saves or renders any of them.
DENOMINATOR_SETTINGS = {
    "DENOMINATOR_POOLS": 2,
    "DENOMINATOR_REWARD_SHARE": 40,
    "DENOMINATOR_MAX_STAKERS": 40,
    "DENOMINATOR_MIN_STAKER_STAKE": 1000,
    "DENOMINATOR_MIN_VALIDATOR_STAKE": 1000,
    "DENOMINATOR_ADDRS": "",
    "DENOMINATOR_TOOLS_IMAGE": "",
    "DENOMINATOR_OP_FEE": 2000000000,
    "DENOMINATOR_DEPLOY_VALUE": 12000000000,
    "DENOMINATOR_DEPLOY_MARGIN": 1000000000,
}
# The part of them env.sh gets, for the kit's denominator_cycle.sh.
DENOMINATOR_ENVIRONMENT = ("DENOMINATOR_ADDRS", "DENOMINATOR_TOOLS_IMAGE", "DENOMINATOR_OP_FEE")
DEFAULT_ENVIRONMENT = {
    "NODE_WC": 0,
    "CRONTAB_INTERVAL": 10,
    "DePool_TYPE": "EverX",
    "ValidatorAssuranceT": 50000,
    "MinStakeT": 10,
    "ParticipantRewardFraction": 65,
    "BalanceThresholdT": 20,
    # Solo staking: a fixed per-election stake in tokens, 0 meaning the kit's
    # own balance-splitting mode, and what it leaves on the account for fees.
    "MSIG_FIX_STAKE": 0,
    "VAL_ACC_RESERVED": 50,
    "MAX_FACTOR": 3,
    # Nominator staking: the contract that holds the principal, the cold
    # owner that may withdraw it, what an instruction attaches for gas, what
    # the contract keeps liquid, and the deployment budget. The two deploy
    # values are budgets at one set of network prices, not constants. The
    # reserve is the contract's own: nominator prepare records it from the
    # pinned contract, and this default applies where none is recorded.
    "NOMINATOR_ADDR": "",
    "NOMINATOR_OWNER": "",
    "NOMINATOR_OP_FEE": 2000000000,
    "NOMINATOR_RESERVE": 1000000000,
    "NOMINATOR_DEPLOY_VALUE": 10000000000,
    "NOMINATOR_DEPLOY_MARGIN": 1000000000,
    "NOMINATOR_TOOLS_IMAGE": "",
}


def bundled_kit():
    """The election kit installed with this evernode, refused if it is missing."""
    if not (BUNDLED_KIT / "scripts").is_dir():
        raise process.OperationError(
            f"evernode's election kit is missing from {BUNDLED_KIT}: reinstall "
            "evernode, or name a kit with --project-source"
        )
    return BUNDLED_KIT


def is_bundled_source(source_spec):
    return source_spec == BUNDLED_SOURCE_SPEC


def has_role(config):
    """Whether node setup has given this node its validator role.

    node setup saves the type and the wallet profile together. A node created
    before node setup existed got both from node create, or only the profile
    if it predates the type choice. A node with neither has no role yet.
    """
    return "validator_type" in config or isinstance(config.get("wallet"), dict)


def require_role(config):
    if not has_role(config):
        name = config.get("name", "NAME")
        raise process.OperationError(
            f"{name} has no validator role yet: run evernode node setup -n {name}"
        )


def validator_type(config):
    """How the node stakes. A node created before solo staking existed stakes
    through a DePool; a node without a role has no type, and is refused here
    rather than taken for a DePool validator."""
    require_role(config)
    value = config.get("validator_type", "depool")
    if value not in VALIDATOR_TYPES:
        raise process.OperationError("Invalid validator type in node configuration")
    return value


def validate_node_name(name):
    if not isinstance(name, str) or not NODE_NAME_PATTERN.fullmatch(name):
        raise process.OperationError(
            "Name must start with a lowercase letter and contain only lowercase letters, digits or hyphens (max 40)."
        )
    return name


# The console's configuration inside a node's container: how it reaches the node's control server.
NODE_CONSOLE_CONFIG = "/ever-node/node_cfg/console.json"


def node_container_name(config):
    """Docker node container name; old state used the validator name directly."""
    value = config.get("container_name", config["name"])
    if not isinstance(value, str) or not CONTAINER_NAME_PATTERN.fullmatch(value):
        raise process.OperationError(
            "Invalid node container name in node configuration"
        )
    return value


def node_compose_project(config):
    value = config.get("compose_project", "evernode-" + config["name"])
    if not isinstance(value, str) or not CONTAINER_NAME_PATTERN.fullmatch(value):
        raise process.OperationError(
            "Invalid Compose project name in node configuration"
        )
    return value


def memory_bytes(value):
    """A ceiling such as 40G in bytes, counted as Docker counts it."""
    return int(value[:-1]) * MEMORY_UNITS[value[-1]]


def validate_saved_node_config(value, name):
    """Validate persisted inputs before they reach Docker, a path or a script."""
    if (
        not isinstance(value, dict)
        or value.get("name") != name
        or type(value.get("schema_version")) is not int
        or value["schema_version"] != 1
    ):
        raise process.OperationError("Invalid or unsupported node configuration")
    validate_node_name(name)
    if value.get("statsd") != "statsd-" + name:
        # Preserve saved exporter names, including older numeric names.
        statsd = value.get("statsd")
        if not isinstance(statsd, str) or not CONTAINER_NAME_PATTERN.fullmatch(statsd):
            raise process.OperationError("Invalid exporter name in node configuration")
    node_container_name(value)
    node_compose_project(value)
    if value.get("network") not in ("main", "devnet"):
        raise process.OperationError("Invalid network in node configuration")
    if value.get("validator_type", "depool") not in VALIDATOR_TYPES:
        raise process.OperationError("Invalid validator type in node configuration")
    try:
        ipaddress.IPv4Address(value.get("ip", ""))
    except (ValueError, TypeError):
        raise process.OperationError("Invalid IPv4 in node configuration") from None
    if not isinstance(value.get("memory"), str) or not MEMORY_PATTERN.fullmatch(value["memory"]):
        raise process.OperationError("Invalid memory ceiling in node configuration")
    swap = value.get("memory_swap")
    if swap is not None and (
        not isinstance(swap, str)
        or not MEMORY_PATTERN.fullmatch(swap)
        or memory_bytes(swap) < memory_bytes(value["memory"])
    ):
        raise process.OperationError("Invalid memory and swap ceiling in node configuration")
    for field in ("adnl_port", "metrics_port"):
        if type(value.get(field)) is not int or not 1024 <= value[field] <= 65535:
            raise process.OperationError(f"Invalid {field} in node configuration")
    for field in ("image", "image_id"):
        ref = value.get(field)
        if (
            not isinstance(ref, str)
            or not ref
            or ref.startswith("-")
            or any(c.isspace() or ord(c) < 32 for c in ref)
        ):
            raise process.OperationError(f"Invalid {field} in node configuration")
    if not re.fullmatch(r"sha256:[a-f0-9]{64}", value["image_id"]):
        raise process.OperationError("Saved image must be a Docker image ID")
    if (
        value.get("phase") not in ("preparing", "prepared", "console-ready", "removed")
        or type(value.get("initialized")) is not bool
    ):
        raise process.OperationError("Invalid setup state in node configuration")
    settings = value.get("settings")
    if settings is not None:
        own = set(DENOMINATOR_SETTINGS) if value.get("validator_type") == "denominator" else set()
        if not isinstance(settings, dict) or set(settings) - set(DEFAULT_ENVIRONMENT) - own:
            raise process.OperationError("Invalid saved environment settings")
        if any(
            type(settings[key]) is not type(DENOMINATOR_SETTINGS[key])
            or (isinstance(settings[key], int) and settings[key] < 0)
            for key in own & set(settings)
        ):
            raise process.OperationError("Invalid saved denominator settings")
        # A node saved before a setting existed keeps working on its default.
        settings = dict(DEFAULT_ENVIRONMENT, **settings)
        if (
            settings.get("NODE_WC") not in (-1, 0)
            or not isinstance(settings.get("CRONTAB_INTERVAL"), int)
            or not 1 <= settings["CRONTAB_INTERVAL"] <= 59
        ):
            raise process.OperationError("Invalid saved workchain or cron interval")
        if (
            settings.get("DePool_TYPE") not in ("EverX", "StEver")
            or any(
                type(settings.get(key)) is not int or settings[key] < 0
                for key in ("ValidatorAssuranceT", "MinStakeT", "BalanceThresholdT")
            )
            or type(settings.get("ParticipantRewardFraction")) is not int
            or not 0 <= settings["ParticipantRewardFraction"] <= 100
        ):
            raise process.OperationError("Invalid saved DePool settings")
        if (
            any(
                type(settings.get(key)) is not int or settings[key] < 0
                for key in ("MSIG_FIX_STAKE", "VAL_ACC_RESERVED")
            )
            or type(settings.get("MAX_FACTOR")) is not int
            or not 1 <= settings["MAX_FACTOR"] <= 100
        ):
            raise process.OperationError("Invalid saved solo staking settings")
    source = value.get("source_spec")
    if source is not None:
        if not isinstance(source, dict) or set(source) != {"local", "repo", "ref"}:
            raise process.OperationError("Invalid saved source specification")
        for field, ref in source.items():
            if ref is not None and (
                not isinstance(ref, str)
                or not ref
                or ref.startswith("-")
                or any(ord(c) < 32 for c in ref)
            ):
                raise process.OperationError("Invalid saved source reference")
        if source["local"] is not None and not Path(source["local"]).is_absolute():
            raise process.OperationError("Saved local source path must be absolute")
        # No path and no repository is the bundled kit; a ref needs a repository.
        if not source["local"] and not source["repo"] and source["ref"]:
            raise process.OperationError("Missing saved source repository")
    return value


def write_node_environment(path, values):
    text = path.read_text()
    for key, value in values.items():
        pattern = re.compile(r"^(?:export )?" + re.escape(key) + r"=.*$", re.M)
        assignment = f"export {key}={shlex.quote(str(value))}"
        if not pattern.search(text):
            # These are CLI-only derived names. Current and older upstream
            # env.sh versions need not know them, but they are useful to every
            # rendered node context and do not alter upstream defaults.
            if key not in {
                "COMPOSE_PROJECT_NAME",
                "CRON_MARKER",
                "DOCKER_STATSD_CONTAINER_NAME",
                "METRICS_HOST_PORT",
                # Nominator staking is this CLI's addition, so no upstream
                # env.sh declares it. Appending keeps the mode usable with a
                # project source that predates it.
                "NOMINATOR_ADDR",
                "NOMINATOR_OWNER",
                "NOMINATOR_OP_FEE",
                "NOMINATOR_RESERVE",
                "NOMINATOR_TOOLS_IMAGE",
                # Denominator staking is this CLI's too, rendered for those nodes only.
                *DENOMINATOR_ENVIRONMENT,
            }:
                raise process.OperationError(f"Unsupported project: env.sh lacks {key}")
            text += "\n# Added by evernode-manager\n" + assignment + "\n"
        else:
            text = pattern.sub(lambda _: assignment, text)
    # A scheduled election run may source env.sh at any moment, so it must see
    # the old file or the new one, never a half-written one. storage imports
    # this module, so the import stays inside the call.
    from . import storage

    storage.write_private_text_atomically(path, text)


def build_node_environment(config):
    container = node_container_name(config)
    settings = dict(DEFAULT_ENVIRONMENT, **config.get("settings", {}))
    values = {
        "NETWORK_TYPE": config["network"],
        "RUN_MODE": "docker",
        "NODE_ROLE": "validator",
        "NODE_WC": settings["NODE_WC"],
        # The kit calls solo staking 'msig': the validator's own Safe
        # stakes. Nominator staking keeps the same elector conversation and
        # changes only who sends it, so the kit calls it 'nominator'. A node
        # without a role keeps the kit's own default; nothing runs the election
        # scripts before node setup gives it one.
        "STAKE_MODE": STAKE_MODES[validator_type(config) if has_role(config) else "depool"],
        "FORCE_USE_DAPP": "false",
        "DOCKER_USE_CUSTOM_IMAGE": "true",
        "DOCKER_IMAGE_REPO": config["image"].rsplit(":", 1)[0],
        "RUST_VERSION": "1.90.0",
        "CLI_GIT_COMMIT": "0.44.0",
        "VALIDATOR_NAME": config["name"],
        "COMPOSE_PROJECT_NAME": node_compose_project(config),
        "CRON_MARKER": "evernode-" + config["name"],
        "DOCKER_NODE_CONTAINER_NAME": container,
        "DOCKER_STATSD_CONTAINER_NAME": config["statsd"],
        "NODE_IP_ADDR": config["ip"],
        "ADNL_PORT": config["adnl_port"],
        "RCONSOLE_PORT": 5888,
        "STATSD_DOMAIN": config["statsd"],
        "STATSD_UDP_PORT": 9125,
        "METRICS_HOST_PORT": config["metrics_port"],
        "CRONTAB_INTERVAL": settings["CRONTAB_INTERVAL"],
        "Enable_Node_Autoupdate": "false",
        "Enable_Scripts_Autoupdate": "false",
        "DePool_TYPE": settings["DePool_TYPE"],
        "ValidatorAssuranceT": settings["ValidatorAssuranceT"],
        "MinStakeT": settings["MinStakeT"],
        "ParticipantRewardFraction": settings["ParticipantRewardFraction"],
        "BalanceThresholdT": settings["BalanceThresholdT"],
        "MSIG_FIX_STAKE": settings["MSIG_FIX_STAKE"],
        "VAL_ACC_RESERVED": settings["VAL_ACC_RESERVED"],
        "MAX_FACTOR": settings["MAX_FACTOR"],
        "NOMINATOR_ADDR": settings["NOMINATOR_ADDR"],
        "NOMINATOR_OWNER": settings["NOMINATOR_OWNER"],
        "NOMINATOR_OP_FEE": settings["NOMINATOR_OP_FEE"],
        "NOMINATOR_RESERVE": settings["NOMINATOR_RESERVE"],
        # The election scripts splice the stake into the elector's request with
        # the cell tool, which has to be the image the contract was compiled
        # and hash-checked in.
        "NOMINATOR_TOOLS_IMAGE": settings["NOMINATOR_TOOLS_IMAGE"],
        "IS_ENVIRONMENT_CONFIGURED": "true",
    }
    if has_role(config) and validator_type(config) == "denominator":
        own = dict(DENOMINATOR_SETTINGS, **config.get("settings", {}))
        values.update({key: own[key] for key in DENOMINATOR_ENVIRONMENT})
    return values
