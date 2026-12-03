"""``neodesk-helper``: the only NeoDesk code that runs as root, started through polkit (``pkexec``).

It accepts a fixed set of actions and validates every argument before acting:

* ``sddm-theme FROM TO`` — theme the active SDDM theme's ``Main.qml``. The first run keeps the original as
  ``Main.qml.before-neodesk`` and turns the colours of theme FROM into a root-owned template next to it; later runs
  only re-render that template with theme TO. Both names must be NeoDesk's built-in themes.
* ``sddm-restore`` — put the original ``Main.qml`` back and remove the template.
* ``sddm-background PATH`` — copy one PNG or JPEG image (at most 20 MiB, checked by its first bytes) into the
  active SDDM theme and select it in ``theme.conf.user``.
* ``remove-package NAME`` — ``pacman -Rns`` one installed package that is not protected.

No shell is ever used, no path comes from the caller, and nothing is read from the calling user's files.
"""

import re
import subprocess
import sys
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

from neodesk.theme import literals, model

EXIT_OK = 0
EXIT_REFUSED = 2
EXIT_FAILED = 1
PACKAGE_NAME = re.compile(r"[a-z0-9@_+][a-z0-9@._+-]{0,127}")
THEME_DIR_NAME = re.compile(r"[A-Za-z0-9._-]{1,64}")
QML = "Main.qml"
TEMPLATE_SUFFIX = ".neodesk-template"
BACKUP_SUFFIX = ".before-neodesk"
PACMAN = "/usr/bin/pacman"
MAX_IMAGE_BYTES = 20 * 1024 * 1024
IMAGE_MAGIC = {b"\x89PNG\r\n\x1a\n": ".png", b"\xff\xd8\xff": ".jpg"}
USER_CONF = "theme.conf.user"
BACKGROUND_NAME = "neodesk-background"
COMMAND_TIMEOUT_S = 600
# Packages whose removal would break the system or NeoDesk itself.
PROTECTED = frozenset(
    {
        "base",
        "linux",
        "linux-lts",
        "linux-zen",
        "linux-t2",
        "linux-firmware",
        "glibc",
        "systemd",
        "pacman",
        "sudo",
        "polkit",
        "bash",
        "coreutils",
        "filesystem",
        "hyprland",
        "neodesk",
        "python",
        "gtk4",
        "networkmanager",
        "sddm",
    }
)


SYSTEMCTL = "/usr/bin/systemctl"
DROP_IN = "80-neodesk.conf"
LOGIND_KEYS = frozenset({"HandleLidSwitch", "HandleLidSwitchExternalPower", "HandlePowerKey", "HandleSuspendKey"})
LOGIND_ACTIONS = frozenset(
    {"ignore", "poweroff", "reboot", "suspend", "hibernate", "hybrid-sleep", "suspend-then-hibernate", "lock"}
)
CRITICAL_ACTIONS = frozenset({"PowerOff", "Hibernate", "HybridSleep"})
CHARGE_FILE = "charge_control_end_threshold"
CHARGE_LIMITS = range(50, 101)
FAILLOCK_DENY = range(11)  # 0 turns lockout off
FAILLOCK_UNLOCK_S = range(3601)
TIME_SERVER = re.compile(r"[A-Za-z0-9]([A-Za-z0-9-]{0,62}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,62}[A-Za-z0-9])?)*")
MAX_TIME_SERVERS = 8
IFACE_NAME = re.compile(r"[A-Za-z0-9._-]{1,15}")
MONITOR_MODES = frozenset({"on", "off"})
SERVICE_ACTIONS = frozenset({"start", "stop", "restart", "reload"})
SERVICE_UNIT = re.compile(r"[A-Za-z0-9][A-Za-z0-9@._-]{0,120}\.service")
PROTECTED_STOP_SERVICES = frozenset(
    {
        "dbus.service",
        "dbus-broker.service",
        "polkit.service",
        "sddm.service",
        "systemd-journald.service",
        "systemd-logind.service",
        "systemd-udevd.service",
    }
)
NMCLI = "/usr/bin/nmcli"
IP = "/usr/bin/ip"
IW = "/usr/bin/iw"


class Refused(ValueError):  # noqa: N818 - "refused" is the outcome the caller reports
    """The request is invalid; nothing was done."""


type Runner = Callable[[Sequence[str]], int]


def _run(argv: Sequence[str]) -> int:
    return subprocess.run(list(argv), check=False, timeout=COMMAND_TIMEOUT_S).returncode  # noqa: S603


@dataclass(frozen=True)
class Environment:
    """Where the helper looks; tests point these at a temporary tree."""

    sddm_themes: Path = Path("/usr/share/sddm/themes")
    sddm_configs: tuple[Path, ...] = (
        Path("/usr/lib/sddm/sddm.conf.d"),
        Path("/etc/sddm.conf.d"),
        Path("/etc/sddm.conf"),
    )
    logind_dir: Path = Path("/etc/systemd/logind.conf.d")
    upower_dir: Path = Path("/etc/UPower/UPower.conf.d")
    power_supply: Path = Path("/sys/class/power_supply")
    tmpfiles_dir: Path = Path("/etc/tmpfiles.d")
    faillock_conf: Path = Path("/etc/security/faillock.conf")
    timesyncd_dir: Path = Path("/etc/systemd/timesyncd.conf.d")
    sys_net: Path = Path("/sys/class/net")
    run: Runner = _run


def _config_files(env: Environment) -> list[Path]:
    files: list[Path] = []
    for entry in env.sddm_configs:
        if entry.is_dir():
            files += sorted(entry.glob("*.conf"))
        elif entry.is_file():
            files.append(entry)
    return files


def active_sddm_theme(env: Environment) -> Path:
    """The directory of the SDDM theme named by ``[Theme] Current=`` (later files win, as in SDDM)."""
    current = None
    for path in _config_files(env):
        section = None
        for raw in path.read_text(encoding="utf-8").splitlines():
            line = raw.strip()
            if line.startswith("[") and line.endswith("]"):
                section = line[1:-1].strip()
            elif section == "Theme" and line.split("=", 1)[0].strip() == "Current" and "=" in line:
                current = line.split("=", 1)[1].strip()
    if current is None or not THEME_DIR_NAME.fullmatch(current):
        msg = f"no valid [Theme] Current= in the SDDM configuration (found {current!r})"
        raise Refused(msg)
    folder = env.sddm_themes / current
    if not (folder / QML).is_file():
        msg = f"SDDM theme {current!r} has no {QML}"
        raise Refused(msg)
    return folder


def _builtin(key: str) -> model.Theme:
    try:
        return model.builtin(key)
    except model.ThemeError as err:
        raise Refused(str(err)) from err


def sddm_theme(from_key: str, to_key: str, env: Environment) -> None:
    """Adopt (first run) and render the active SDDM theme with theme ``to_key``."""
    source, target = _builtin(from_key), _builtin(to_key)
    folder = active_sddm_theme(env)
    qml, template, backup = folder / QML, folder / (QML + TEMPLATE_SUFFIX), folder / (QML + BACKUP_SUFFIX)
    if not template.exists():
        original = qml.read_text(encoding="utf-8")
        if not backup.exists():
            backup.write_text(original, encoding="utf-8")
        template.write_text(literals.adopt_template(original, source), encoding="utf-8")
    rendered = literals.render_template(template.read_text(encoding="utf-8"), target)
    temp = folder / (QML + ".neodesk-new")
    temp.write_text(rendered, encoding="utf-8")
    temp.chmod(0o644)
    temp.replace(qml)


def sddm_restore(env: Environment) -> None:
    """Put the original Main.qml back."""
    folder = active_sddm_theme(env)
    backup = folder / (QML + BACKUP_SUFFIX)
    if not backup.exists():
        msg = "the SDDM theme was never themed by NeoDesk (no backup)"
        raise Refused(msg)
    backup.replace(folder / QML)
    (folder / (QML + TEMPLATE_SUFFIX)).unlink(missing_ok=True)


def sddm_background(path_text: str, env: Environment) -> None:
    """Copy a validated image into the active SDDM theme and make it the login background."""
    path = Path(path_text)
    if not path.is_absolute():
        msg = "the image path must be absolute"
        raise Refused(msg)
    try:
        if not path.is_file() or path.stat().st_size > MAX_IMAGE_BYTES:
            msg = f"{path} is not a readable image of at most {MAX_IMAGE_BYTES // 1024**2} MiB"
            raise Refused(msg)
        data = path.read_bytes()
    except OSError as err:
        msg = f"cannot read {path}: {err.strerror}"
        raise Refused(msg) from err
    suffix = next((ext for magic, ext in IMAGE_MAGIC.items() if data.startswith(magic)), None)
    if suffix is None:
        msg = f"{path} is not a PNG or JPEG image"
        raise Refused(msg)
    folder = active_sddm_theme(env)
    for old in folder.glob(f"{BACKGROUND_NAME}.*"):
        old.unlink()
    target = folder / f"{BACKGROUND_NAME}{suffix}"
    target.write_bytes(data)
    target.chmod(0o644)
    conf = folder / USER_CONF
    lines = conf.read_text(encoding="utf-8").splitlines() if conf.exists() else []
    backup = folder / (USER_CONF + BACKUP_SUFFIX)
    if conf.exists() and not backup.exists():
        backup.write_text("\n".join(lines) + "\n", encoding="utf-8")
    lines = [line for line in lines if line.split("=", 1)[0].strip() != "background"]
    if "[General]" not in [line.strip() for line in lines]:
        lines.insert(0, "[General]")
    index = [line.strip() for line in lines].index("[General]")
    lines.insert(index + 1, f"background={target.name}")
    conf.write_text("\n".join(lines) + "\n", encoding="utf-8")
    conf.chmod(0o644)


def remove_package(name: str, env: Environment) -> int:
    """``pacman -Rns`` an installed, unprotected package; returns pacman's exit status."""
    if not PACKAGE_NAME.fullmatch(name):
        msg = f"{name!r} is not a valid package name"
        raise Refused(msg)
    if name in PROTECTED:
        msg = f"{name} is protected: removing it would break the system or NeoDesk"
        raise Refused(msg)
    if env.run([PACMAN, "-Qq", "--", name]) != 0:
        msg = f"{name} is not installed"
        raise Refused(msg)
    return env.run([PACMAN, "-Rns", "--noconfirm", "--", name])


def _set_keys(path: Path, section: str, values: dict[str, str]) -> None:
    """Merge ``values`` into NeoDesk's drop-in ``path`` (one INI section), keeping keys set earlier."""
    current: dict[str, str] = {}
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            key, sep, value = line.partition("=")
            if sep and not line.startswith(("#", "[")):
                current[key.strip()] = value.strip()
    current |= values
    path.parent.mkdir(parents=True, exist_ok=True)
    body = "".join(f"{key}={value}\n" for key, value in sorted(current.items()))
    path.write_text(f"# Written by NeoDesk Settings; change it there.\n[{section}]\n{body}", encoding="utf-8")


def logind(key: str, value: str, env: Environment) -> None:
    """Set what the lid, power and suspend keys do (a logind drop-in), then have logind re-read it."""
    if key not in LOGIND_KEYS or value not in LOGIND_ACTIONS:
        msg = f"{key}={value} is not an allowed logind setting"
        raise Refused(msg)
    _set_keys(env.logind_dir / DROP_IN, "Login", {key: value})
    env.run([SYSTEMCTL, "kill", "--signal=SIGHUP", "systemd-logind.service"])


def critical_action(action: str, env: Environment) -> None:
    """What UPower does when the battery is critically low."""
    if action not in CRITICAL_ACTIONS:
        msg = f"{action!r} is not one of {', '.join(sorted(CRITICAL_ACTIONS))}"
        raise Refused(msg)
    _set_keys(env.upower_dir / DROP_IN, "UPower", {"CriticalPowerAction": action})
    env.run([SYSTEMCTL, "restart", "upower.service"])


def charge_limit(percent_text: str, env: Environment) -> None:
    """Stop charging at ``percent`` (where the battery supports it), now and after every boot."""
    if not percent_text.isdigit() or int(percent_text) not in CHARGE_LIMITS:
        msg = f"the charge limit is {CHARGE_LIMITS.start} to {CHARGE_LIMITS.stop - 1} %"
        raise Refused(msg)
    batteries = sorted(env.power_supply.glob(f"BAT*/{CHARGE_FILE}"))
    if not batteries:
        msg = "this battery has no charge limit"
        raise Refused(msg)
    batteries[0].write_text(percent_text, encoding="utf-8")
    env.tmpfiles_dir.mkdir(parents=True, exist_ok=True)
    (env.tmpfiles_dir / "neodesk-charge-limit.conf").write_text(
        f"# Written by NeoDesk Settings (Power > Battery charge limit).\nw {batteries[0]} - - - - {percent_text}\n",
        encoding="utf-8",
    )


def faillock(deny_text: str, unlock_text: str, env: Environment) -> None:
    """Lock an account after ``deny`` failed passwords, for ``unlock`` seconds (0 = until an admin unlocks it)."""
    if not (deny_text.isdigit() and int(deny_text) in FAILLOCK_DENY):
        msg = f"failed attempts are 0 (off) to {FAILLOCK_DENY.stop - 1}"
        raise Refused(msg)
    if not (unlock_text.isdigit() and int(unlock_text) in FAILLOCK_UNLOCK_S):
        msg = f"the lockout lasts 0 to {FAILLOCK_UNLOCK_S.stop - 1} seconds"
        raise Refused(msg)
    conf = env.faillock_conf
    text = conf.read_text(encoding="utf-8") if conf.exists() else ""
    backup = conf.with_name(conf.name + BACKUP_SUFFIX)
    if conf.exists() and not backup.exists():
        backup.write_text(text, encoding="utf-8")
    kept = [ln for ln in text.splitlines() if ln.split("=")[0].strip().lstrip("# ") not in {"deny", "unlock_time"}]
    conf.write_text("\n".join([*kept, f"deny = {deny_text}", f"unlock_time = {unlock_text}"]) + "\n", encoding="utf-8")


def time_servers(servers_text: str, env: Environment) -> None:
    """Use these NTP servers (space-separated host names; empty: the distribution's defaults)."""
    servers = servers_text.split()
    if len(servers) > MAX_TIME_SERVERS or not all(TIME_SERVER.fullmatch(s) for s in servers):
        msg = f"time servers are up to {MAX_TIME_SERVERS} host names separated by spaces"
        raise Refused(msg)
    _set_keys(env.timesyncd_dir / DROP_IN, "Time", {"NTP": " ".join(servers)})
    env.run([SYSTEMCTL, "try-restart", "systemd-timesyncd.service"])


def wifi_monitor(interface: str, mode: str, env: Environment) -> None:
    """Switch a validated wireless interface between monitor mode (``on``) and managed mode (``off``)."""
    if not IFACE_NAME.fullmatch(interface) or mode not in MONITOR_MODES:
        msg = f"invalid wifi-monitor request: {interface!r} {mode!r}"
        raise Refused(msg)
    iface_dir = env.sys_net / interface
    if not (iface_dir.is_dir() and ((iface_dir / "wireless").exists() or (iface_dir / "phy80211").exists())):
        msg = f"{interface!r} is not a wireless network interface"
        raise Refused(msg)
    steps = (
        [
            [NMCLI, "device", "set", interface, "managed", "no"],
            [IP, "link", "set", interface, "down"],
            [IW, "dev", interface, "set", "type", "monitor"],
            [IP, "link", "set", interface, "up"],
        ]
        if mode == "on"
        else [
            [IP, "link", "set", interface, "down"],
            [IW, "dev", interface, "set", "type", "managed"],
            [IP, "link", "set", interface, "up"],
            [NMCLI, "device", "set", interface, "managed", "yes"],
        ]
    )
    for argv in steps:
        code = env.run(argv)
        if code != 0:
            msg = f"{argv[0]} exited with status {code}"
            raise OSError(msg)


def service(action: str, unit: str, env: Environment) -> None:
    """Start, stop, restart, or reload a validated system systemd ``.service`` unit."""
    if action not in SERVICE_ACTIONS or not SERVICE_UNIT.fullmatch(unit) or ".." in unit:
        msg = f"invalid service request: {action!r} {unit!r}"
        raise Refused(msg)
    if action == "stop" and unit in PROTECTED_STOP_SERVICES:
        msg = f"{unit} is a protected system service and cannot be stopped"
        raise Refused(msg)
    code = env.run([SYSTEMCTL, action, "--", unit])
    if code != 0:
        msg = f"systemctl {action} {unit} exited with status {code}"
        raise OSError(msg)


# Actions that either succeed or raise; each takes its validated text arguments and the environment.
ACTIONS: dict[str, Callable[..., None]] = {
    "sddm-theme": sddm_theme,
    "sddm-restore": sddm_restore,
    "sddm-background": sddm_background,
    "logind": logind,
    "critical-action": critical_action,
    "charge-limit": charge_limit,
    "faillock": faillock,
    "time-servers": time_servers,
    "wifi-monitor": wifi_monitor,
    "service": service,
}
ARITY = {
    "sddm-theme": 2,
    "sddm-restore": 0,
    "sddm-background": 1,
    "logind": 2,
    "critical-action": 1,
    "charge-limit": 1,
    "faillock": 2,
    "time-servers": 1,
    "wifi-monitor": 2,
    "service": 2,
}


def _dispatch(args: list[str], env: Environment) -> int:
    match args:
        case ["remove-package", name]:
            return EXIT_OK if remove_package(name, env) == 0 else EXIT_FAILED
        case [action, *rest] if action in ACTIONS and len(rest) == ARITY[action]:
            ACTIONS[action](*rest, env)
            return EXIT_OK
        case _:
            msg = f"unknown request {args!r}"
            raise Refused(msg)


def main(argv: Sequence[str] | None = None, env: Environment | None = None) -> int:
    """Dispatch one action; exit 2 = refused (nothing done), 1 = the action failed."""
    args = list(sys.argv[1:] if argv is None else argv)
    try:
        return _dispatch(args, env or Environment())
    except Refused as err:
        print(f"neodesk-helper: refused: {err}", file=sys.stderr)
        return EXIT_REFUSED
    except (OSError, model.ThemeError) as err:
        print(f"neodesk-helper: failed: {err}", file=sys.stderr)
        return EXIT_FAILED


if __name__ == "__main__":
    sys.exit(main())
