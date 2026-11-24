"""Move from the desktop-menus prototypes to NeoDesk where NeoDesk recreates them, and undo it.

``neodesk migrate [--rollback]``: NeoDesk's launcher, file index, password prompt and captive-portal helper take
over from the prototypes'. The Waybar flyouts (desktop-menus and the *-menu scripts), the key OSD and the window
switcher stay exactly as they are, and Waybar's configuration is never touched.

Every file changed or moved is first kept as ``<name>.before-neodesk``, and a manifest in the state folder records
what was done. An edit is recorded as the exact lines it changed, so a rollback reverses those lines and keeps
whatever else changed in the file since (Settings' own lines, later edits by hand); a file left as the migration
wrote it comes back byte-identical. A rollback checks everything first and changes nothing when a recorded line is
no longer there, or a moved file is back with other content.
"""

import difflib
import hashlib
import itertools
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
# Any key bound to the prototype launcher (Super+Space, and F4 / XF86LaunchB on the owner's keyboard)
_LAUNCHER_COMMAND = re.compile(r'hl\.dsp\.exec_cmd\("[^"]*/\.local/bin/launcher"\)')
NEODESK_LAUNCHER = 'hl.dsp.exec_cmd("neodesk launcher")'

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


@dataclass(frozen=True)
class Hunk:
    """One change to a file: the lines it had before and the lines it has after (each found exactly once)."""

    before: tuple[str, ...]
    after: tuple[str, ...]


def _find(lines: Sequence[str], block: Sequence[str]) -> list[int]:
    """Where ``block`` starts in ``lines`` (whole lines only)."""
    size = len(block)
    return [i for i in range(len(lines) - size + 1) if list(lines[i : i + size]) == list(block)]


def hunks(before: str, after: str) -> list[Hunk]:
    """The changes from ``before`` to ``after``, each with just enough neighbouring lines to be found again."""
    old, new = before.splitlines(keepends=True), after.splitlines(keepends=True)
    found: list[Hunk] = []
    for tag, i1, i2, j1, j2 in difflib.SequenceMatcher(a=old, b=new, autojunk=False).get_opcodes():
        if tag == "equal":
            continue
        start_a, end_a, start_b, end_b = i1, i2, j1, j2
        # Widen with unchanged neighbours until the new lines are found once (a removal has none of its own).
        while end_b == start_b or len(_find(new, new[start_b:end_b])) != 1:
            if end_b < len(new) and (end_b - start_b) % 2 == 0:
                end_a, end_b = end_a + 1, end_b + 1
            elif start_b > 0:
                start_a, start_b = start_a - 1, start_b - 1
            elif end_b < len(new):
                end_a, end_b = end_a + 1, end_b + 1
            else:
                break  # the whole file: found once by definition
        found.append(Hunk(tuple(old[start_a:end_a]), tuple(new[start_b:end_b])))
    return found


def revert(text: str, changes: Sequence[Hunk], name: str) -> str:
    """``text`` with ``changes`` undone; MigrationError (naming ``name``) when a change is no longer there."""
    lines = text.splitlines(keepends=True)
    spans = []
    for change in changes:
        where = _find(lines, change.after)
        if len(where) != 1:
            shown = "".join(change.after).strip() or "(the end of the file)"
            msg = f"{name} no longer has the lines the migration wrote ({shown!r}); nothing was rolled back"
            raise MigrationError(msg)
        spans.append((where[0], where[0] + len(change.after), change.before))
    spans.sort()
    if any(a[1] > b[0] for a, b in itertools.pairwise(spans)):
        msg = f"{name} changed around the migration's lines; nothing was rolled back"
        raise MigrationError(msg)
    for start, end, before in reversed(spans):
        lines[start:end] = before
    return "".join(lines)


def _record(changes: Sequence[Hunk]) -> list[dict[str, list[str]]]:
    return [{"before": list(c.before), "after": list(c.after)} for c in changes]


def _hunks_of(recorded: Sequence[dict[str, list[str]]]) -> list[Hunk]:
    return [Hunk(tuple(c["before"]), tuple(c["after"])) for c in recorded]


@dataclass(frozen=True)
class Undo:
    """What a rollback will write, checked in full before anything is touched."""

    texts: dict[Path, str]  # edited files and their contents once the changes are undone
    moves: dict[Path, Path]  # backup -> original, for files that are not back yet
    duplicates: list[Path]  # backups of moved files that are back with the same content


def plan_undo(record: dict[str, object], backup_suffix: str) -> Undo:
    """Check a manifest against the files as they are now; MigrationError if any of it cannot be undone."""
    if "edited" in record and "changes" not in record:
        msg = "recorded by an older NeoDesk, which could only restore whole files; nothing was rolled back"
        raise MigrationError(msg)
    changes, moved = record.get("changes", {}), record.get("moved", {})
    if not isinstance(changes, dict) or not isinstance(moved, dict):
        msg = "the migration record is damaged; nothing was rolled back"
        raise MigrationError(msg)
    texts: dict[Path, str] = {}
    for name, recorded in changes.items():
        path = Path(name)
        if not path.is_file():
            msg = f"{path} is gone; nothing was rolled back"
            raise MigrationError(msg)
        texts[path] = revert(path.read_text(encoding="utf-8"), _hunks_of(recorded), path.name)
    moves: dict[Path, Path] = {}
    duplicates: list[Path] = []
    for name, digest in moved.items():
        path = Path(name)
        backup = path.with_name(path.name + backup_suffix)
        if not backup.is_file() or _sha(backup) != digest:
            msg = f"{backup} is missing or changed since the migration; nothing was rolled back"
            raise MigrationError(msg)
        if path.exists():
            if not path.is_file() or _sha(path) != digest:
                msg = f"{path} is back with other content; nothing was rolled back"
                raise MigrationError(msg)
            duplicates.append(backup)  # put back by hand already
        else:
            moves[backup] = path
    return Undo(texts, moves, duplicates)


def apply_undo(undo: Undo, backup_suffix: str) -> list[str]:
    """Write what ``plan_undo`` checked; a backup that now matches its file is removed."""
    done = []
    for path, text in undo.texts.items():
        path.write_text(text, encoding="utf-8")
        backup = path.with_name(path.name + backup_suffix)
        if backup.is_file() and backup.read_bytes() == path.read_bytes():
            backup.unlink()
            done.append(f"restored {path.name}")
        else:
            done.append(f"undid the migration's lines in {path.name} (later changes kept; {backup.name} kept)")
    for backup, path in undo.moves.items():
        backup.replace(path)
        done.append(f"restored {path.name}")
    for backup in undo.duplicates:
        backup.unlink()
        done.append(f"{backup.name.removesuffix(backup_suffix)} was already back")
    return done


def edit_hyprland(text: str) -> str:
    """hyprland.lua with NeoDesk's launcher and services instead of the prototypes'."""

    def services(match: re.Match[str]) -> str:
        kept = [u for u in match.group(2).split() if u not in REPLACED_UNITS and u not in NEODESK_UNITS]
        return match.group(1) + " ".join([*kept, *NEODESK_UNITS])

    text = _START_LINE.sub(services, text)
    text = _SWAYBG.sub("", text)  # NeoDesk draws the wallpaper now (its settings come from this line)
    return _LAUNCHER_COMMAND.sub(NEODESK_LAUNCHER, text)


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
    ) -> dict[str, dict[str, object]]:
        kept: dict[str, dict[str, object]] = {"changes": {}, "moved": {}, "created": {}}
        for path, after in edits:
            backup = path.with_name(path.name + BACKUP)
            backup.write_bytes(path.read_bytes())
            kept["changes"][str(path)] = _record(hunks(path.read_text(encoding="utf-8"), after))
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
        """Undo the migration: its lines and moves reversed, the prototypes' services back as they were."""
        if not self.done():
            msg = "nothing to roll back: NeoDesk has not migrated this account"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        undo = plan_undo(record, BACKUP)  # everything is checked before anything is touched
        for unit in NEODESK_UNITS:
            self.systemctl(["disable", "--now", f"{unit}.service"])
        done = apply_undo(undo, BACKUP)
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
        changes: dict[str, object] = {}
        created: dict[str, str] = {}
        for path, after in edits:
            if path.is_file():
                backup = path.with_name(path.name + BAR_BACKUP)
                backup.write_bytes(path.read_bytes())
                changes[str(path)] = _record(hunks(path.read_text(encoding="utf-8"), after))
                done.append(f"edited {path.name} (kept {backup.name})")
                path.write_text(after, encoding="utf-8")
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(after, encoding="utf-8")
                created[str(path)] = _sha(path)
                done.append(f"created {path.name}")
        record = {"changes": changes, "created": created, "waybar_was_running": self.waybar_running()}
        self.layout.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.layout.manifest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        if record["waybar_was_running"]:
            self.stop_waybar()
            done.append("stopped Waybar")
        self.systemctl(["enable", "--now", f"{BAR_UNIT}.service"])
        done.append(f"started {BAR_UNIT}")
        return done

    def rollback(self) -> list[str]:
        """Put Waybar back: the switch's lines undone, NeoDesk's bar off, Waybar started if it was running."""
        if not self.done():
            msg = "nothing to roll back: NeoDesk's bar has not taken over"
            raise MigrationError(msg)
        if (self.layout.state_dir / DESKTOP_MANIFEST).is_file():
            msg = "the prototypes are retired and Waybar's menus need them: run --desktop --rollback first"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        undo = plan_undo(record, BAR_BACKUP)  # everything is checked before anything is touched
        self.systemctl(["disable", "--now", f"{BAR_UNIT}.service"])
        done = [f"stopped {BAR_UNIT}", *apply_undo(undo, BAR_BACKUP)]
        done += _remove_created(record.get("created", {}))
        if record.get("waybar_was_running"):
            self.start_waybar()
            done.append("started Waybar")
        self.layout.manifest.unlink()
        return done


# ── The rest of the desktop: the power menu, window switcher, key OSD and image viewer take over ────────────────────

DESKTOP_BACKUP = ".before-neodesk-desktop"
DESKTOP_MANIFEST = "desktop-migration.json"
PROTOTYPE_UNITS = ("desktop-osd", "desktop-menus")  # the key OSD's and the menus' (power, switcher, flyouts) hosts
PROTOTYPE_SCRIPTS = ("osd", "power-menu", "window-switcher", "image-viewer")
PROTOTYPE_VIEWER = "local.ImageViewer.desktop"
NEODESK_VIEWER = "org.neodesk.ImageViewer.desktop"
_SCRIPT_PATH = (
    r'(?:[^"\s]*/)?\.local/bin/'  # how hyprland.lua names a prototype: ~/.local/bin/x or /home/u/.local/bin/x
)
_KEY_COMMANDS = (
    (re.compile(rf'hl\.dsp\.exec_cmd\("{_SCRIPT_PATH}osd( [^"]*)"\)'), r'hl.dsp.exec_cmd("neodesk osd\1")'),
    (re.compile(rf'hl\.dsp\.exec_cmd\("{_SCRIPT_PATH}power-menu"\)'), 'hl.dsp.exec_cmd("neodesk power-menu")'),
    (
        re.compile(rf'hl\.dsp\.exec_cmd\("{_SCRIPT_PATH}window-switcher( [^"]*)?"\)'),
        r'hl.dsp.exec_cmd("neodesk switcher\1")',
    ),
)
_OSD_COMMENT = re.compile(r"^(--[^\n]*)~/\.local/bin/osd([^\n]*)\(desktop-osd\.service\)", re.MULTILINE)


def edit_desktop_keys(text: str) -> str:
    """hyprland.lua with the keys bound to NeoDesk's commands and the prototypes' services no longer started."""
    for pattern, replacement in _KEY_COMMANDS:
        text = pattern.sub(replacement, text)  # an unmatched group (no arguments) adds nothing
    text = _OSD_COMMENT.sub(r"\1neodesk osd\2(NeoDesk's warm host)", text)

    def services(match: re.Match[str]) -> str:
        return match.group(1) + " ".join(u for u in match.group(2).split() if u not in PROTOTYPE_UNITS)

    return _START_LINE.sub(services, text)


def edit_image_default(text: str) -> str:
    """mimeapps.list with NeoDesk's image viewer wherever the prototype's was named."""
    return re.sub(rf"(?<=[=;]){re.escape(PROTOTYPE_VIEWER)}(?=;|$)", NEODESK_VIEWER, text, flags=re.MULTILINE)


@dataclass(frozen=True)
class DesktopLayout:
    """Where the prototypes and their settings live (tests point these at a temporary home)."""

    home: Path
    config_home: Path
    data_home: Path
    state_dir: Path

    @classmethod
    def of(cls, dirs: paths.XdgDirs) -> DesktopLayout:
        """The user's real layout."""
        return cls(dirs.home, dirs.config_home, dirs.data_home, dirs.state_dir)

    @property
    def hyprland_lua(self) -> Path:
        """Hyprland's configuration (the key bindings and the services it starts)."""
        return self.config_home / "hypr" / "hyprland.lua"

    @property
    def mimeapps(self) -> Path:
        """The user's default apps."""
        return self.config_home / "mimeapps.list"

    @property
    def units(self) -> Path:
        """The user's systemd units."""
        return self.config_home / "systemd" / "user"

    @property
    def scripts(self) -> Path:
        """The prototypes' launchers."""
        return self.home / ".local" / "bin"

    @property
    def viewer_entry(self) -> Path:
        """The prototype viewer's desktop entry."""
        return self.data_home / "applications" / PROTOTYPE_VIEWER

    @property
    def switcher_view(self) -> tuple[Path, Path]:
        """The view the prototype switcher remembered, and where NeoDesk's remembers it."""
        return self.state_dir.parent / "window-switcher" / "view", self.state_dir / "switcher-view"

    @property
    def manifest(self) -> Path:
        """What the switch did."""
        return self.state_dir / DESKTOP_MANIFEST

    @property
    def bar_manifest(self) -> Path:
        """The bar switch's record (Waybar's flyouts need desktop-menus until the bar has taken over)."""
        return self.state_dir / BAR_MANIFEST


class DesktopSwitch:
    """NeoDesk's power menu, switcher, key OSD and viewer in place of the prototypes (``neodesk migrate --desktop``)."""

    def __init__(self, layout: DesktopLayout, systemctl: Systemctl, installed: Callable[[str], bool]) -> None:
        """``systemctl`` runs ``systemctl --user``; ``installed`` says whether a desktop entry id is installed."""
        self.layout, self.systemctl, self.installed = layout, systemctl, installed

    def done(self) -> bool:
        """Whether NeoDesk has taken over from the prototypes (and not been rolled back)."""
        return self.layout.manifest.is_file()

    def _edits(self) -> list[tuple[Path, str]]:
        edits = []
        for path, edit in ((self.layout.hyprland_lua, edit_desktop_keys), (self.layout.mimeapps, edit_image_default)):
            if path.is_file():
                before = path.read_text(encoding="utf-8")
                if (after := edit(before)) != before:
                    edits.append((path, after))
        return edits

    def _moves(self) -> list[Path]:
        candidates = [
            *(self.layout.units / f"{u}.service" for u in PROTOTYPE_UNITS),
            *(self.layout.scripts / s for s in PROTOTYPE_SCRIPTS),
            self.layout.viewer_entry,
        ]
        return [p for p in candidates if p.is_file()]

    def _check_ready(self, edits: list[tuple[Path, str]], moves: list[Path]) -> None:
        if self.done():
            msg = f"the prototypes are already retired (see {self.layout.manifest}); use --desktop --rollback first"
            raise MigrationError(msg)
        if not self.layout.bar_manifest.is_file():
            msg = (
                "switch the bar first (neodesk migrate --bar): Waybar's menus need desktop-menus (nothing was changed)"
            )
            raise MigrationError(msg)
        if self.systemctl(["cat", "neodesk-warm.service"]) != 0 or not self.installed(NEODESK_VIEWER):
            msg = "NeoDesk's warm host or image viewer is not installed: install the neodesk package first"
            msg += " (nothing was changed)"
            raise MigrationError(msg)
        for path in [*(p for p, _ in edits), *moves]:
            if path.with_name(path.name + DESKTOP_BACKUP).exists():
                msg = f"{path.name}{DESKTOP_BACKUP} already exists; move it away first so nothing is overwritten"
                raise MigrationError(msg)

    def run(self) -> list[str]:
        """Retire the prototypes; returns what was done. Refuses before the bar switch, twice, or over a backup."""
        edits, moves = self._edits(), self._moves()
        self._check_ready(edits, moves)
        done: list[str] = []
        active = [u for u in PROTOTYPE_UNITS if self.systemctl(["is-active", "--quiet", f"{u}.service"]) == 0]
        enabled = [u for u in PROTOTYPE_UNITS if self.systemctl(["is-enabled", "--quiet", f"{u}.service"]) == 0]
        for unit in active:
            self.systemctl(["stop", f"{unit}.service"])
            done.append(f"stopped {unit}")
        for unit in enabled:
            self.systemctl(["disable", f"{unit}.service"])
        changes: dict[str, list[dict[str, list[str]]]] = {}
        moved: dict[str, str] = {}
        created: dict[str, str] = {}
        for path, after in edits:
            backup = path.with_name(path.name + DESKTOP_BACKUP)
            backup.write_bytes(path.read_bytes())
            changes[str(path)] = _record(hunks(path.read_text(encoding="utf-8"), after))
            path.write_text(after, encoding="utf-8")
            done.append(f"edited {path.name} (kept {backup.name})")
        for path in moves:
            moved[str(path)] = _sha(path)
            path.rename(path.with_name(path.name + DESKTOP_BACKUP))
            done.append(f"archived {path.name}")
        old_view, new_view = self.layout.switcher_view
        if old_view.is_file() and not new_view.exists():
            new_view.parent.mkdir(parents=True, exist_ok=True)
            new_view.write_bytes(old_view.read_bytes())
            created[str(new_view)] = _sha(new_view)
            done.append("carried the switcher's view over")
        record = {"changes": changes, "moved": moved, "created": created, "enabled": enabled, "active": active}
        self.layout.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.layout.manifest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        self.systemctl(["daemon-reload"])
        return done

    def rollback(self) -> list[str]:
        """Bring the prototypes back: the switch's lines and moves undone, their services as they were."""
        if not self.done():
            msg = "nothing to roll back: the prototypes have not been retired"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        undo = plan_undo(record, DESKTOP_BACKUP)  # everything is checked before anything is touched
        done = apply_undo(undo, DESKTOP_BACKUP)
        done += _remove_created(record.get("created", {}))
        self.systemctl(["daemon-reload"])
        for unit in record.get("enabled", []):
            self.systemctl(["enable", f"{unit}.service"])
        for unit in record.get("active", []):
            self.systemctl(["start", f"{unit}.service"])
            done.append(f"started {unit}")
        self.layout.manifest.unlink()
        return done


# ── File Explorer: NeoDesk's file manager takes over from Thunar ────────────────────────────────────────────────────

EXPLORER_BACKUP = ".before-neodesk-explorer"
EXPLORER_MANIFEST = "explorer-migration.json"
EXPLORER_UNIT = "neodesk-explorer"
EXPLORER_ENTRY = "org.neodesk.FileExplorer.desktop"
EXPLORER_COMMAND = "neodesk explorer"
THUNAR_ENTRIES = ("thunar.desktop", "Thunar.desktop")
FILE_MANAGER_NAME = "org.freedesktop.FileManager1"
# A per-user activation file: the session bus reads $XDG_DATA_HOME's services before /usr/share's (Thunar's).
FILE_MANAGER_SERVICE = (
    "[D-BUS Service]\n"
    f"Name={FILE_MANAGER_NAME}\n"
    "Exec=/usr/bin/neodesk-explorer\n"
    f"SystemdService={EXPLORER_UNIT}.service\n"
)
EXPLORER_KEY = "SUPER + E"  # Windows' File Explorer key (Super+Shift+E, Hyprland's exit, is a different bind)
FOLDERS_KEY = "SUPER + F"  # where NeoDesk's desktop has bound the file manager
EXPLORER_BIND = f'hl.bind("{EXPLORER_KEY}", hl.dsp.exec_cmd("{EXPLORER_COMMAND}"))  -- File Explorer\n'
DEFAULT_SECTION = "[Default Applications]"
MIME_SECTIONS = (DEFAULT_SECTION, "[Added Associations]")
FOLDER_TYPE = "inode/directory"
# A key bound to Thunar: `hl.dsp.exec_cmd("thunar")`, by any path, with or without folders to open.
_THUNAR_COMMAND = re.compile(r'hl\.dsp\.exec_cmd\("(?:[^"\s]*/)?[Tt]hunar((?: [^"]*)?)"\)')
_BIND_KEY = re.compile(r'^\s*hl\.bind\(\s*"([^"]*)"')


def _key(text: str) -> str:
    """A bind's key as Hyprland reads it: modifiers and key, without spaces, in capitals (``SUPER+E``)."""
    return re.sub(r"\s+", "", text).upper()


def _insert_line(lines: list[str], after: int | None, line: str) -> None:
    """Put ``line`` after line ``after`` (at the end when None), keeping every line ended."""
    if after is None:
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        lines.append(line)
        return
    if not lines[after].endswith("\n"):
        lines[after] += "\n"
    lines.insert(after + 1, line)


def edit_explorer_keys(text: str) -> str:
    """hyprland.lua with every key that ran Thunar running File Explorer, and Super+E bound to it.

    MigrationError (nothing changed) when Super+E is bound to something else, or a key runs Thunar with options
    File Explorer does not take. Super+E goes after the Super+F bind (else after the last bind, else at the end).
    """
    lines = text.splitlines(keepends=True)
    folders_bind: int | None = None
    last_bind: int | None = None
    has_explorer_key = False
    for i, line in enumerate(lines):
        bound = _BIND_KEY.match(line)
        if bound is None:
            continue
        last_bind, key = i, _key(bound.group(1))
        if key == _key(EXPLORER_KEY):
            if f'exec_cmd("{EXPLORER_COMMAND}' not in line:
                msg = f"{EXPLORER_KEY} is already bound ({line.strip()}); unbind it first (nothing was changed)"
                raise MigrationError(msg)
            has_explorer_key = True
        if key == _key(FOLDERS_KEY) and folders_bind is None:
            folders_bind = i
        if (match := _THUNAR_COMMAND.search(line)) is None:
            continue
        folders = match.group(1).split()
        if any(word.startswith("-") for word in folders):
            msg = f"a key runs Thunar with options File Explorer does not take ({line.strip()}); nothing was changed"
            raise MigrationError(msg)
        command = " ".join([EXPLORER_COMMAND, *folders])
        lines[i] = f'{line[: match.start()]}hl.dsp.exec_cmd("{command}"){line[match.end() :]}'
    if not has_explorer_key:
        _insert_line(lines, folders_bind if folders_bind is not None else last_bind, EXPLORER_BIND)
    return "".join(lines)


def _folder_handlers(value: str, *, default: bool) -> str:
    """An ``inode/directory`` list with File Explorer in Thunar's place; as the default it also goes first."""
    entries = [e for e in value.split(";") if e]
    if not default and not any(e in THUNAR_ENTRIES for e in entries):
        return value
    if default:
        found = [EXPLORER_ENTRY, *(e for e in entries if e not in THUNAR_ENTRIES and e != EXPLORER_ENTRY)]
    else:
        found = []
        for entry in entries:
            named = EXPLORER_ENTRY if entry in THUNAR_ENTRIES else entry
            if named not in found:
                found.append(named)
    return ";".join(found) + (";" if value.endswith(";") else "")


def edit_folder_default(text: str) -> str:
    """mimeapps.list with File Explorer as the folder default, and in Thunar's place among the added associations."""
    lines = text.splitlines(keepends=True)
    section, defaults_at, has_default = "", None, False
    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("["):
            section = stripped
            if section == DEFAULT_SECTION and defaults_at is None:
                defaults_at = i
            continue
        if section not in MIME_SECTIONS or not stripped.startswith(f"{FOLDER_TYPE}="):
            continue
        content = line.rstrip("\r\n")
        key, value = content.split("=", 1)
        is_default = section == DEFAULT_SECTION
        has_default = has_default or is_default
        lines[i] = f"{key}={_folder_handlers(value, default=is_default)}{line[len(content) :]}"
    if not has_default:
        entry = f"{FOLDER_TYPE}={EXPLORER_ENTRY}\n"
        if defaults_at is None:
            _insert_line(lines, None, ("\n" if lines else "") + f"{DEFAULT_SECTION}\n{entry}")
        else:
            _insert_line(lines, defaults_at, entry)
    return "".join(lines)


@dataclass(frozen=True)
class ExplorerLayout:
    """Where the key binds, the default apps and the user's D-Bus services live (tests use a temporary home)."""

    config_home: Path
    data_home: Path
    state_dir: Path

    @classmethod
    def of(cls, dirs: paths.XdgDirs) -> ExplorerLayout:
        """The user's real layout."""
        return cls(dirs.config_home, dirs.data_home, dirs.state_dir)

    @property
    def hyprland_lua(self) -> Path:
        """Hyprland's configuration (the key binds)."""
        return self.config_home / "hypr" / "hyprland.lua"

    @property
    def mimeapps(self) -> Path:
        """The user's default apps (the folder handler)."""
        return self.config_home / "mimeapps.list"

    @property
    def file_manager_service(self) -> Path:
        """The per-user D-Bus activation file for ``org.freedesktop.FileManager1`` ("show in folder")."""
        return self.data_home / "dbus-1" / "services" / f"{FILE_MANAGER_NAME}.service"

    @property
    def manifest(self) -> Path:
        """What the switch did."""
        return self.state_dir / EXPLORER_MANIFEST


class ExplorerSwitch:
    """File Explorer in place of Thunar, and back (``neodesk migrate --explorer [--rollback]``).

    Folders (the ``inode/directory`` default), "show in folder" (FileManager1) and the keys (Super+E, Super+F) go to
    File Explorer, which runs resident (``neodesk-explorer.service``). Thunar stays installed; Hyprland reloads its
    configuration by itself when the file changes, as for the other switches.
    """

    def __init__(self, layout: ExplorerLayout, systemctl: Systemctl, installed: Callable[[str], bool]) -> None:
        """``systemctl`` runs ``systemctl --user``; ``installed`` says whether a desktop entry id is installed."""
        self.layout, self.systemctl, self.installed = layout, systemctl, installed

    def done(self) -> bool:
        """Whether File Explorer has taken over (and not been rolled back)."""
        return self.layout.manifest.is_file()

    def _edits(self) -> list[tuple[Path, str]]:
        edits = []
        for path, edit in ((self.layout.hyprland_lua, edit_explorer_keys), (self.layout.mimeapps, edit_folder_default)):
            if path.is_file():
                before = path.read_text(encoding="utf-8")
                if (after := edit(before)) != before:
                    edits.append((path, after))
        return edits

    def _creates(self) -> list[tuple[Path, str]]:
        creates = []
        if not self.layout.mimeapps.exists():
            creates.append((self.layout.mimeapps, edit_folder_default("")))
        service = self.layout.file_manager_service
        if not service.exists():
            creates.append((service, FILE_MANAGER_SERVICE))
        elif not service.is_file() or service.read_text(encoding="utf-8") != FILE_MANAGER_SERVICE:
            msg = f"{service} exists and is not File Explorer's; move it away first (nothing was changed)"
            raise MigrationError(msg)
        return creates

    def run(self) -> list[str]:
        """Make File Explorer the file manager; returns what was done. Refuses twice, over a backup, or uninstalled."""
        if self.done():
            msg = f"File Explorer has already taken over (see {self.layout.manifest}); use --explorer --rollback first"
            raise MigrationError(msg)
        unit = f"{EXPLORER_UNIT}.service"
        if self.systemctl(["cat", unit]) != 0 or not self.installed(EXPLORER_ENTRY):
            msg = "File Explorer is not installed (its unit or desktop entry is missing): install the neodesk package"
            raise MigrationError(msg + " first (nothing was changed)")
        edits, creates = self._edits(), self._creates()  # each refusal here comes before any change
        for path, _after in edits:
            if path.with_name(path.name + EXPLORER_BACKUP).exists():
                msg = f"{path.name}{EXPLORER_BACKUP} already exists; move it away first so nothing is overwritten"
                raise MigrationError(msg)
        enabled = self.systemctl(["is-enabled", "--quiet", unit]) == 0
        active = self.systemctl(["is-active", "--quiet", unit]) == 0
        done: list[str] = []
        changes: dict[str, list[dict[str, list[str]]]] = {}
        created: dict[str, str] = {}
        for path, after in edits:
            backup = path.with_name(path.name + EXPLORER_BACKUP)
            backup.write_bytes(path.read_bytes())
            changes[str(path)] = _record(hunks(path.read_text(encoding="utf-8"), after))
            path.write_text(after, encoding="utf-8")
            done.append(f"edited {path.name} (kept {backup.name})")
        for path, text in creates:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            created[str(path)] = _sha(path)
            done.append(f"created {path.name}")
        record = {"changes": changes, "created": created, "enabled": enabled, "active": active}
        self.layout.manifest.parent.mkdir(parents=True, exist_ok=True)
        self.layout.manifest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        self.systemctl(["daemon-reload"])
        self.systemctl(["enable", "--now", unit])
        done.append(f"started {EXPLORER_UNIT}")
        return done

    def rollback(self) -> list[str]:
        """Give folders, "show in folder" and the keys back to Thunar: the switch's lines undone, its files removed."""
        if not self.done():
            msg = "nothing to roll back: File Explorer has not taken over"
            raise MigrationError(msg)
        record = json.loads(self.layout.manifest.read_text(encoding="utf-8"))
        undo = plan_undo(record, EXPLORER_BACKUP)  # everything is checked before anything is touched
        unit = f"{EXPLORER_UNIT}.service"
        done: list[str] = []
        if not record.get("active"):
            self.systemctl(["stop", unit])
            done.append(f"stopped {EXPLORER_UNIT}")
        if not record.get("enabled"):
            self.systemctl(["disable", unit])
        done += apply_undo(undo, EXPLORER_BACKUP)
        done += _remove_created(record.get("created", {}))
        self.systemctl(["daemon-reload"])
        self.layout.manifest.unlink()
        return done
