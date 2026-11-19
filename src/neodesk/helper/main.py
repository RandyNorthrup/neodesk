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


def _dispatch(args: list[str], env: Environment) -> int:
    match args:
        case ["sddm-theme", from_key, to_key]:
            sddm_theme(from_key, to_key, env)
            return EXIT_OK
        case ["sddm-restore"]:
            sddm_restore(env)
            return EXIT_OK
        case ["sddm-background", path]:
            sddm_background(path, env)
            return EXIT_OK
        case ["remove-package", name]:
            return EXIT_OK if remove_package(name, env) == 0 else EXIT_FAILED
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
