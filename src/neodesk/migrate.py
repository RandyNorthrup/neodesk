"""Move from the desktop-menus prototypes to NeoDesk where NeoDesk recreates them, and undo it.

``neodesk migrate [--rollback]``: NeoDesk's launcher, file index, password prompt and captive-portal helper take
over from the prototypes'. The Waybar flyouts (desktop-menus and the *-menu scripts), the key OSD and the window
switcher stay exactly as they are, and Waybar's configuration is never touched.

Every file changed or moved is first kept as ``<name>.before-neodesk``; a manifest in the state folder records
what was done (with the originals' SHA-256), so a rollback restores the previous state byte-identical.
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
REPLACED_UNITS = ("password-agent", "captive-portal", "file-index")
NEODESK_UNITS = ("neodesk-warm", "neodesk-indexer")
REPLACED_SCRIPTS = ("launcher", "captive-portal-helper")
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
        path = self.layout.hyprland_lua
        if path.is_file():
            before = path.read_text(encoding="utf-8")
            after = edit_hyprland(before)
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


# ── The bar: NeoDesk's bar takes over from Waybar ────────────────────────────────────────────────────────────────────

BAR_BACKUP = ".before-neodesk-bar"
BAR_MANIFEST = "bar-migration.json"
BAR_UNIT = "neodesk-bar"
_WAYBAR_START = re.compile(r'^[ \t]*hl\.exec_cmd\("waybar[^"]*"\)[ \t]*(--[^\n]*)?\n', re.MULTILINE)
WAYBAR_ITEMS = {
    "clock": "clock",
    "bluetooth": "bluetooth",
    "network": "network",
    "pulseaudio": "volume",
    "battery": "battery",
}
BUILT_IN_FLYOUTS = frozenset({"clock-menu", "bt-menu", "wifi-menu", "audio-menu", "battery-menu"})  # desktop-menus'
PREVIEW_KEYS = {
    "width": "preview_width",
    "wallpaper": "preview_wallpaper",
    "wallpaper-fit": "preview_wallpaper_fit",
    "background": "preview_background",
}  # waybar-workspace-preview's options


def strip_jsonc(text: str) -> str:
    """JSON from Waybar's JSONC: comments and trailing commas removed (strings are left alone)."""
    out, i, in_string = [], 0, False
    while i < len(text):
        char = text[i]
        if in_string:
            out.append(char)
            if char == "\\":
                out.append(text[i + 1 : i + 2])
                i += 1
            elif char == '"':
                in_string = False
        elif char == '"':
            in_string = True
            out.append(char)
        elif text.startswith("//", i):
            i = text.find("\n", i)
            if i < 0:
                break
            continue
        elif text.startswith("/*", i):
            i = text.find("*/", i) + 2 if text.find("*/", i) >= 0 else len(text)
            continue
        else:
            out.append(char)
        i += 1
    return re.sub(r",(\s*[}\]])", r"\1", "".join(out))


def bar_settings(waybar: dict[str, object]) -> dict[str, config.Value]:
    """[bar] values equivalent to Waybar's config: its click commands and its thumbnail plugin's options.

    A click that ran one of desktop-menus' flyout scripts is left empty: the bar has that flyout built in.
    """
    found: dict[str, config.Value] = {}
    for module, item in WAYBAR_ITEMS.items():
        settings = waybar.get(module)
        if not isinstance(settings, dict):
            continue
        for click, key in (("on-click", f"{item}_click"), ("on-click-right", f"{item}_right_click")):
            command = settings.get(click)
            if not isinstance(command, str) or key not in config.BarConfig.__dataclass_fields__:
                continue
            script = Path(shlex.split(command)[0]).name if command.strip() else ""
            found[key] = "" if script in BUILT_IN_FLYOUTS else command
    preview = waybar.get("cffi/workspace-preview")
    if isinstance(preview, dict):
        for option, key in PREVIEW_KEYS.items():
            if isinstance(value := preview.get(option), str | int) and not isinstance(value, bool):
                found[key] = value
    return found


@dataclass(frozen=True)
class BarLayout:
    """Where Waybar's and NeoDesk's settings live (tests point these at a temporary home)."""

    config_home: Path
    state_dir: Path

    @property
    def waybar_config(self) -> Path:
        """Waybar's configuration."""
        return self.config_home / "waybar" / "config.jsonc"

    @property
    def hyprland_lua(self) -> Path:
        """Hyprland's configuration (it starts Waybar)."""
        return self.config_home / "hypr" / "hyprland.lua"

    @property
    def config_file(self) -> Path:
        """NeoDesk's configuration."""
        return self.config_home / paths.APP_NAME / paths.CONFIG_FILE_NAME

    @property
    def manifest(self) -> Path:
        """What the switch did."""
        return self.state_dir / BAR_MANIFEST


class BarSwitch:
    """NeoDesk's bar in place of Waybar, and back (``neodesk migrate --bar [--rollback]``)."""

    def __init__(
        self,
        layout: BarLayout,
        systemctl: Systemctl,
        waybar_running: Callable[[], bool],
        stop_waybar: Callable[[], None],
        start_waybar: Callable[[], None],
    ) -> None:
        """``systemctl`` runs ``systemctl --user``; the waybar callables find, stop and start the running Waybar."""
        self.layout, self.systemctl = layout, systemctl
        self.waybar_running, self.stop_waybar, self.start_waybar = waybar_running, stop_waybar, start_waybar

    def done(self) -> bool:
        """Whether NeoDesk's bar has taken over (and not been rolled back)."""
        return self.layout.manifest.is_file()

    def _neodesk_config(self) -> str:
        settings = config.load(self.layout.config_file) if self.layout.config_file.is_file() else config.DEFAULT
        found: dict[str, config.Value] = {}
        if self.layout.waybar_config.is_file():
            text = strip_jsonc(self.layout.waybar_config.read_text(encoding="utf-8"))
            try:
                waybar = json.loads(text)
            except ValueError as err:
                msg = f"{self.layout.waybar_config} could not be read ({err}); nothing was changed"
                raise MigrationError(msg) from err
            found = bar_settings(waybar if isinstance(waybar, dict) else {})
        for key, value in {**found, "enabled": True}.items():
            settings = config.with_value(settings, "bar", key, value)
        return config.render(settings)

    def _plan(self) -> list[tuple[Path, str]]:
        edits = [(self.layout.config_file, self._neodesk_config())]
        if self.layout.hyprland_lua.is_file():
            before = self.layout.hyprland_lua.read_text(encoding="utf-8")
            after = _WAYBAR_START.sub("", before)
            if after != before:
                edits.append((self.layout.hyprland_lua, after))
        return edits

    def run(self) -> list[str]:
        """Switch to NeoDesk's bar; returns what was done. Refuses to run twice, over a backup, or without the unit."""
        if self.done():
            msg = f"the bar has already taken over (see {self.layout.manifest}); use --bar --rollback first"
            raise MigrationError(msg)
        if self.systemctl(["cat", f"{BAR_UNIT}.service"]) != 0:
            msg = f"{BAR_UNIT}.service not found: install the neodesk package first (nothing was changed)"
            raise MigrationError(msg)
        edits = self._plan()
        for path, _after in edits:
            if path.with_name(path.name + BAR_BACKUP).exists():
                msg = f"{path.name}{BAR_BACKUP} already exists; move it away first so nothing is overwritten"
                raise MigrationError(msg)
        done: list[str] = []
        edited: dict[str, str] = {}
        created: dict[str, str] = {}
        for path, after in edits:
            if path.is_file():
                backup = path.with_name(path.name + BAR_BACKUP)
                backup.write_bytes(path.read_bytes())
                edited[str(path)] = _sha(backup)
                done.append(f"edited {path.name} (kept {backup.name})")
                path.write_text(after, encoding="utf-8")
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(after, encoding="utf-8")
                created[str(path)] = _sha(path)
                done.append(f"created {path.name}")
        record = {"edited": edited, "created": created, "waybar_was_running": self.waybar_running()}
        self.layout.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.layout.manifest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        if record["waybar_was_running"]:
            self.stop_waybar()
            done.append("stopped Waybar")
        self.systemctl(["enable", "--now", f"{BAR_UNIT}.service"])
        done.append(f"started {BAR_UNIT}")
        return done

    def rollback(self) -> list[str]:
        """Put Waybar back: the files byte-identical, NeoDesk's bar off, Waybar started if it was running."""
        if not self.done():
            msg = "nothing to roll back: NeoDesk's bar has not taken over"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        for name, digest in record["edited"].items():  # check every copy before touching anything
            backup = Path(name).with_name(Path(name).name + BAR_BACKUP)
            if not backup.is_file() or _sha(backup) != digest:
                msg = f"{backup} is missing or changed since the switch; nothing was rolled back"
                raise MigrationError(msg)
        self.systemctl(["disable", "--now", f"{BAR_UNIT}.service"])
        done = [f"stopped {BAR_UNIT}"]
        for name in record["edited"]:
            path = Path(name)
            path.with_name(path.name + BAR_BACKUP).replace(path)
            done.append(f"restored {path.name}")
        done += _remove_created(record.get("created", {}))
        if record.get("waybar_was_running"):
            self.start_waybar()
            done.append("started Waybar")
        self.layout.manifest.unlink()
        return done
