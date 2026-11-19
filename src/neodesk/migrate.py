"""Replace the desktop-menus prototypes with NeoDesk, and undo it (``neodesk migrate [--rollback]``).

Every file changed or moved is first kept as ``<name>.before-neodesk``; a manifest in the state folder records
what was done (with the originals' SHA-256), so a rollback restores the previous state byte-identical. The key
OSD and window switcher prototypes stay: NeoDesk replaces them in v0.2.0.
"""

import hashlib
import json
import re
import shlex
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

from neodesk import config, paths

BACKUP = ".before-neodesk"
MANIFEST = "migration.json"
REPLACED_UNITS = ("desktop-menus", "password-agent", "captive-portal", "file-index")
NEODESK_UNITS = ("neodesk-warm", "neodesk-indexer")
REPLACED_SCRIPTS = (
    "launcher",
    "clock-menu",
    "bt-menu",
    "wifi-menu",
    "audio-menu",
    "battery-menu",
    "captive-portal-helper",
)
WAYBAR_ACTIONS = {  # prototype menu -> the Settings page that replaces it
    "clock-menu": "datetime",
    "bt-menu": "bluetooth",
    "wifi-menu": "network",
    "audio-menu": "sound",
    "battery-menu": "power",
}
_SWAYBG = re.compile(r'^\s*hl\.exec_cmd\("(swaybg [^"]*)"\)\s*(--.*)?\n', re.MULTILINE)
SWAYBG_FITS = {"fill": "fill", "fit": "fit", "center": "centre", "stretch": "stretch", "tile": "fill"}
_START_LINE = re.compile(r"(systemctl --user start )([^\"']*)")
_LAUNCHER_BIND = re.compile(r'hl\.bind\("SUPER \+ SPACE",\s*hl\.dsp\.exec_cmd\("[^"]*/launcher"\)')
NEODESK_LAUNCHER = 'hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher")'

type Systemctl = Callable[[Sequence[str]], int]


class MigrationError(RuntimeError):
    """Nothing was changed (or the rollback stopped); the message says why."""


@dataclass(frozen=True)
class Layout:
    """Where the prototypes live (tests point these at a temporary home)."""

    home: Path
    config_home: Path
    state_dir: Path

    @classmethod
    def of(cls, dirs: paths.XdgDirs) -> Layout:
        """The user's real layout."""
        return cls(dirs.home, dirs.config_home, dirs.state_dir)

    @property
    def hyprland_lua(self) -> Path:
        """Hyprland's configuration."""
        return self.config_home / "hypr" / "hyprland.lua"

    @property
    def waybar(self) -> Path:
        """Waybar's configuration."""
        return self.config_home / "waybar" / "config.jsonc"

    @property
    def units(self) -> Path:
        """The user's systemd units."""
        return self.config_home / "systemd" / "user"

    @property
    def scripts(self) -> Path:
        """The prototypes' launchers."""
        return self.home / ".local" / "bin"

    @property
    def config_file(self) -> Path:
        """NeoDesk's configuration (the wallpaper moves here from swaybg)."""
        return self.config_home / paths.APP_NAME / paths.CONFIG_FILE_NAME

    @property
    def manifest(self) -> Path:
        """What the migration did."""
        return self.state_dir / MANIFEST


def _sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def edit_hyprland(text: str) -> str:
    """hyprland.lua with NeoDesk's launcher and services instead of the prototypes'."""

    def services(match: re.Match[str]) -> str:
        kept = [u for u in match.group(2).split() if u not in REPLACED_UNITS and u not in NEODESK_UNITS]
        return match.group(1) + " ".join([*kept, *NEODESK_UNITS])

    text = _START_LINE.sub(services, text)
    text = _SWAYBG.sub("", text)  # NeoDesk draws the wallpaper now (its settings come from this line)
    return _LAUNCHER_BIND.sub(NEODESK_LAUNCHER, text)


def swaybg_wallpaper(text: str) -> dict[str, str]:
    """[wallpaper] settings equivalent to the swaybg line Hyprland starts (empty when there is none)."""
    match = _SWAYBG.search(text)
    if match is None:
        return {}
    args = shlex.split(match.group(1))[1:]
    options = dict(zip(args[::2], args[1::2], strict=False))
    found: dict[str, str] = {}
    if options.get("-i") or options.get("--image"):
        found |= {"mode": "image", "image": options.get("-i") or options["--image"]}
    if (colour := options.get("-c") or options.get("--color", "")).strip("#"):
        found["colour"] = "#" + colour.strip("#").lower()[:6]
        found.setdefault("mode", "colour")
    if (mode := options.get("-m") or options.get("--mode")) in SWAYBG_FITS:
        found["fit"] = SWAYBG_FITS[mode]
    return found


def edit_waybar(text: str) -> str:
    """Waybar's configuration with each prototype menu replaced by its Settings page."""
    for menu, page in WAYBAR_ACTIONS.items():
        text = re.sub(rf'("on-click":\s*")[^"]*/{re.escape(menu)}(")', rf"\g<1>neodesk settings {page}\g<2>", text)
    return text


class Migration:
    """Applies and rolls back the migration."""

    def __init__(self, layout: Layout, systemctl: Systemctl) -> None:
        """``systemctl`` runs ``systemctl --user`` with the given arguments and returns its status."""
        self.layout, self.systemctl = layout, systemctl

    def done(self) -> bool:
        """Whether the migration has been applied (and not rolled back)."""
        return self.layout.manifest.is_file()

    def _wallpaper_config(self) -> str | None:
        """NeoDesk's config with swaybg's wallpaper, or None when there is nothing to carry over."""
        if not self.layout.hyprland_lua.is_file():
            return None
        found = swaybg_wallpaper(self.layout.hyprland_lua.read_text(encoding="utf-8"))
        if not found:
            return None
        settings = config.load(self.layout.config_file) if self.layout.config_file.is_file() else config.DEFAULT
        for key, value in found.items():
            settings = config.with_value(settings, "wallpaper", key, value)
        return config.render(settings)

    def _plan_edits(self) -> list[tuple[Path, str]]:
        edits = []
        wallpaper = self._wallpaper_config()
        if wallpaper is not None and self.layout.config_file.is_file():
            edits.append((self.layout.config_file, wallpaper))
        for path, edit in ((self.layout.hyprland_lua, edit_hyprland), (self.layout.waybar, edit_waybar)):
            if path.is_file():
                before = path.read_text(encoding="utf-8")
                after = edit(before)
                if after != before:
                    edits.append((path, after))
        return edits

    def _check_ready(self, edits: list[tuple[Path, str]], moves: list[Path]) -> None:
        if self.done():
            msg = f"already migrated (see {self.layout.manifest}); use --rollback first"
            raise MigrationError(msg)
        missing = [u for u in NEODESK_UNITS if self.systemctl(["cat", f"{u}.service"]) != 0]
        if missing:
            msg = f"{', '.join(missing)} not found: install the neodesk package first (nothing was changed)"
            raise MigrationError(msg)
        for path in [*(p for p, _ in edits), *moves]:
            if path.with_name(path.name + BACKUP).exists():
                msg = f"{path.name}{BACKUP} already exists; move it away first so nothing is overwritten"
                raise MigrationError(msg)

    def _moves(self) -> list[Path]:
        candidates = [
            *(self.layout.units / f"{u}.service" for u in REPLACED_UNITS),
            *(self.layout.scripts / s for s in REPLACED_SCRIPTS),
        ]
        return [p for p in candidates if p.is_file()]

    def _stop_prototypes(self, done: list[str]) -> tuple[list[str], list[str]]:
        enabled = [u for u in REPLACED_UNITS if self.systemctl(["is-enabled", "--quiet", f"{u}.service"]) == 0]
        active = [u for u in REPLACED_UNITS if self.systemctl(["is-active", "--quiet", f"{u}.service"]) == 0]
        for unit in active:
            self.systemctl(["stop", f"{unit}.service"])
            done.append(f"stopped {unit}")
        for unit in enabled:
            self.systemctl(["disable", f"{unit}.service"])
        return enabled, active

    def _keep_and_write(
        self, edits: list[tuple[Path, str]], moves: list[Path], wallpaper: str | None, done: list[str]
    ) -> dict[str, dict[str, str]]:
        kept: dict[str, dict[str, str]] = {"edited": {}, "moved": {}, "created": {}}
        for path, after in edits:
            backup = path.with_name(path.name + BACKUP)
            backup.write_bytes(path.read_bytes())
            kept["edited"][str(path)] = _sha(backup)
            path.write_text(after, encoding="utf-8")
            done.append(f"edited {path.name} (kept {backup.name})")
        if wallpaper is not None and not self.layout.config_file.is_file():
            self.layout.config_file.parent.mkdir(parents=True, exist_ok=True)
            self.layout.config_file.write_text(wallpaper, encoding="utf-8")
            kept["created"][str(self.layout.config_file)] = _sha(self.layout.config_file)
            done.append("carried the wallpaper over from swaybg")
        for path in moves:
            kept["moved"][str(path)] = _sha(path)
            path.rename(path.with_name(path.name + BACKUP))
            done.append(f"archived {path.name}")
        return kept

    def run(self) -> list[str]:
        """Migrate; returns what was done. Refuses to run twice, over an existing backup, or without NeoDesk."""
        wallpaper = self._wallpaper_config()  # read before hyprland.lua loses its swaybg line
        edits, moves = self._plan_edits(), self._moves()
        self._check_ready(edits, moves)
        done: list[str] = []
        enabled, active = self._stop_prototypes(done)
        record = {**self._keep_and_write(edits, moves, wallpaper, done), "enabled": enabled, "active": active}
        self.layout.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.layout.manifest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        self.systemctl(["daemon-reload"])
        for unit in NEODESK_UNITS:
            self.systemctl(["enable", "--now", f"{unit}.service"])
            done.append(f"started {unit}")
        return done

    def rollback(self) -> list[str]:
        """Put everything back as it was before the migration (byte-identical)."""
        if not self.done():
            msg = "nothing to roll back: NeoDesk has not migrated this account"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        kept = {**record["edited"], **record["moved"]}
        for name, digest in kept.items():  # check every copy before touching anything
            backup = Path(name).with_name(Path(name).name + BACKUP)
            if not backup.is_file() or _sha(backup) != digest:
                msg = f"{backup} is missing or changed since the migration; nothing was rolled back"
                raise MigrationError(msg)
        done = []
        for unit in NEODESK_UNITS:
            self.systemctl(["disable", "--now", f"{unit}.service"])
        for name in kept:
            path = Path(name)
            path.with_name(path.name + BACKUP).replace(path)
            done.append(f"restored {path.name}")
        done += _remove_created(record.get("created", {}))
        self.systemctl(["daemon-reload"])
        for unit in record["enabled"]:
            self.systemctl(["enable", f"{unit}.service"])
        for unit in record["active"]:
            self.systemctl(["start", f"{unit}.service"])
            done.append(f"started {unit}")
        self.layout.manifest.unlink()
        return done


def _remove_created(created: dict[str, str]) -> list[str]:
    """Delete files the migration created, unless they changed since."""
    done = []
    for name, digest in created.items():
        path = Path(name)
        if path.is_file() and _sha(path) == digest:
            path.unlink()
            done.append(f"removed {path.name} (created by the migration)")
        elif path.is_file():
            done.append(f"kept {path} (changed since the migration)")
    return done
