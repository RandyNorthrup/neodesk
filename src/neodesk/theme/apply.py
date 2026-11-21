"""Apply a theme to every themed surface of the desktop, and restore the user's originals.

The first time NeoDesk themes a surface it *adopts* the user's file: the original is kept once as
``<file>.before-neodesk`` and its colour literals become token references (see :mod:`neodesk.theme.literals`).
After that a theme change rewrites only generated colour files, then asks the running program to reload.
``restore`` puts every original back byte for byte and removes what NeoDesk generated.

This module is the only code that writes themed files.
"""

import abc
import contextlib
import json
import shutil
import subprocess
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from importlib import resources
from pathlib import Path
from typing import TYPE_CHECKING, override

from neodesk import config, paths
from neodesk.helper import client
from neodesk.theme import literals
from neodesk.theme.model import ThemeError
from neodesk.theme.render import icons, kitty

if TYPE_CHECKING:
    from neodesk.theme.model import Theme

BACKUP_SUFFIX = ".before-neodesk"
STATE_FILE = "theme-state.json"
GTK_THEME = "NeoDesk"
GTK_GLASS_THEME = "NeoDesk-Glass"
ICON_THEME = "NeoDesk"
FALLBACK_GTK_THEME = "Adwaita"
GSETTINGS_SCHEMA = "org.gnome.desktop.interface"
PAPIRUS = Path("/usr/share/icons/Papirus-Dark")
COMMAND_TIMEOUT_S = 10
TIMED_OUT = 124  # the exit status reported for a command that did not finish in time (as timeout(1) reports it)
SURFACE_NAMES = config.THEMED_SURFACES


@dataclass(frozen=True)
class Result:
    """Outcome of running one external command."""

    code: int
    out: str


type Runner = Callable[[Sequence[str]], Result]


def run_command(argv: Sequence[str], timeout_s: int = COMMAND_TIMEOUT_S) -> Result:
    """Run ``argv`` (never through a shell); a missing program is exit code 127, no answer in time 124."""
    try:
        proc = subprocess.run(  # noqa: S603 - fixed argument lists built by this module
            list(argv), capture_output=True, text=True, timeout=timeout_s, check=False
        )
    except FileNotFoundError:
        return Result(127, "")
    except subprocess.TimeoutExpired:
        return Result(TIMED_OUT, f"no answer within {timeout_s} s")
    return Result(proc.returncode, proc.stdout.strip())


class SurfaceError(RuntimeError):
    """A surface could not be themed; the message says which and why."""


@dataclass
class Context:
    """Everything a surface needs: where files live, how to run commands, and the persisted adoption state."""

    dirs: paths.XdgDirs
    runner: Runner | None = None  # None: run_command, looked up when used (so tests can replace it)
    icon_source: Path = PAPIRUS
    state: dict[str, dict[str, object]] = field(default_factory=dict)

    def run(self, argv: Sequence[str], timeout_s: int = COMMAND_TIMEOUT_S) -> Result:
        """Run a command for a surface (``timeout_s`` applies to real commands)."""
        if self.runner is not None:
            return self.runner(argv)
        return run_command(argv, timeout_s)

    @property
    def generated_dir(self) -> Path:
        """Generated colour files (Waybar CSS, Hyprland Lua)."""
        return self.dirs.config_home / paths.APP_NAME / "generated"

    @property
    def templates_dir(self) -> Path:
        """Adopted templates the user may edit."""
        return self.dirs.config_home / paths.APP_NAME / "templates"


def _read_text(path: Path) -> str:
    """The text of a file NeoDesk adopts or renders from; text that is not UTF-8 is a surface failure."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeDecodeError as err:
        msg = f"{path} is not UTF-8 text"
        raise SurfaceError(msg) from err


def _packaged(name: str) -> str:
    return resources.files("neodesk.theme.templates").joinpath(name).read_text(encoding="utf-8")


def _backup(ctx: Context, surface: str, target: Path) -> None:
    """Keep the original once; remember whether NeoDesk created the file."""
    record = ctx.state.setdefault(surface, {})
    files = record.setdefault("files", {})
    if not isinstance(files, dict) or str(target) in files:
        return
    backup = target.with_name(target.name + BACKUP_SUFFIX)
    existed = target.exists()
    if existed and not backup.exists():
        shutil.copy2(target, backup)
    files[str(target)] = existed


def _restore_files(ctx: Context, surface: str) -> None:
    files = ctx.state.get(surface, {}).get("files", {})
    if not isinstance(files, dict):
        return
    for target_name, existed in files.items():
        target = Path(target_name)
        backup = target.with_name(target.name + BACKUP_SUFFIX)
        if existed and backup.exists():
            backup.replace(target)
        elif not existed:
            target.unlink(missing_ok=True)


class Surface(abc.ABC):
    """One themed program or file set."""

    name: str

    @abc.abstractmethod
    def adopt(self, ctx: Context, current: Theme) -> None:
        """Take over the user's file once (backup + token references)."""

    @abc.abstractmethod
    def apply(self, ctx: Context, theme: Theme) -> None:
        """Write the theme's colours."""

    @abc.abstractmethod
    def reload(self, ctx: Context) -> None:
        """Tell the running program to pick the change up."""

    @abc.abstractmethod
    def restore(self, ctx: Context) -> None:
        """Put the user's originals back."""

    def after_restore(self, ctx: Context) -> None:
        """Tell the running program about the restored files (by default the same as a reload)."""
        self.reload(ctx)


@dataclass(frozen=True)
class TemplateSurface(Surface):
    """A config file without variables: NeoDesk renders it from an editable template."""

    name: str
    target: Callable[[paths.XdgDirs], Path]
    default_template: str
    reload_argv: tuple[str, ...] = ()

    def _template(self, ctx: Context) -> Path:
        return ctx.templates_dir / self.name

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        target = self.target(ctx.dirs)
        _backup(ctx, self.name, target)
        text = literals.adopt_template(_read_text(target), current) if target.exists() else None
        paths.write_atomic(self._template(ctx), text if text is not None else _packaged(self.default_template))

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        paths.write_atomic(self.target(ctx.dirs), literals.render_template(_read_text(self._template(ctx)), theme))

    @override
    def reload(self, ctx: Context) -> None:
        if self.reload_argv:
            ctx.run(self.reload_argv)

    @override
    def restore(self, ctx: Context) -> None:
        _restore_files(ctx, self.name)
        self._template(ctx).unlink(missing_ok=True)


@dataclass(frozen=True)
class WaybarSurface(Surface):
    """Waybar's style.css imports generated ``@define-color`` names."""

    name: str = "waybar"

    @staticmethod
    def _target(ctx: Context) -> Path:
        return ctx.dirs.config_home / "waybar" / "style.css"

    @staticmethod
    def _colours(ctx: Context) -> Path:
        return ctx.generated_dir / "waybar-colors.css"

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        target = self._target(ctx)
        _backup(ctx, self.name, target)
        body = literals.adopt_css(_read_text(target), current) if target.exists() else None
        header = f'@import url("file://{self._colours(ctx)}");\n'
        paths.write_atomic(target, header + (body if body is not None else _packaged("waybar.css")))

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        paths.write_atomic(self._colours(ctx), literals.css_definitions(theme))

    @override
    def reload(self, ctx: Context) -> None:
        ctx.run(["pkill", "-USR2", "-x", "waybar"])

    @override
    def restore(self, ctx: Context) -> None:
        _restore_files(ctx, self.name)
        self._colours(ctx).unlink(missing_ok=True)


@dataclass(frozen=True)
class HyprlandSurface(Surface):
    """hyprland.lua reads a generated colour table (borders, glow)."""

    name: str = "hyprland"

    @staticmethod
    def _target(ctx: Context) -> Path:
        return ctx.dirs.config_home / "hypr" / "hyprland.lua"

    @staticmethod
    def _table(ctx: Context) -> Path:
        return ctx.generated_dir / "hyprland-colors.lua"

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        target = self._target(ctx)
        if not target.exists():
            msg = f"{target} does not exist; NeoDesk themes an existing Lua Hyprland config only"
            raise SurfaceError(msg)
        _backup(ctx, self.name, target)
        header = f'local {literals.LUA_TABLE} = dofile("{self._table(ctx)}")\n'
        paths.write_atomic(
            self._table(ctx), literals.lua_table(current)
        )  # must exist before Hyprland re-reads its config
        paths.write_atomic(target, header + literals.adopt_lua(_read_text(target), current))

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        paths.write_atomic(self._table(ctx), literals.lua_table(theme))

    @override
    def reload(self, ctx: Context) -> None:
        ctx.run(["hyprctl", "reload"])

    @override
    def restore(self, ctx: Context) -> None:
        _restore_files(ctx, self.name)
        self._table(ctx).unlink(missing_ok=True)


@dataclass(frozen=True)
class KittySurface(Surface):
    """kitty.conf includes a generated colour file last, so its colours win."""

    name: str = "kitty"
    include_name: str = "neodesk-theme.conf"

    def _paths(self, ctx: Context) -> tuple[Path, Path]:
        folder = ctx.dirs.config_home / "kitty"
        return folder / "kitty.conf", folder / self.include_name

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        target, include = self._paths(ctx)
        _backup(ctx, self.name, target)
        _backup(ctx, self.name, include)
        text = _read_text(target) if target.exists() else ""
        separator = "" if not text or text.endswith("\n") else "\n"
        paths.write_atomic(include, kitty.render(current))
        paths.write_atomic(
            target, f"{text}{separator}\n# NeoDesk theme colours (keep last so they win)\ninclude {self.include_name}\n"
        )

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        paths.write_atomic(self._paths(ctx)[1], kitty.render(theme))

    @override
    def reload(self, ctx: Context) -> None:
        ctx.run(["pkill", "-USR1", "-x", "kitty"])

    @override
    def restore(self, ctx: Context) -> None:
        _restore_files(ctx, self.name)


def _gsetting(ctx: Context, key: str) -> str | None:
    result = ctx.run(["gsettings", "get", GSETTINGS_SCHEMA, key])
    return result.out.strip("'") if result.code == 0 else None


def _set_gsetting(ctx: Context, key: str, value: str) -> None:
    """Set a GTK interface setting; setting the current value again forces apps to reload the theme."""
    if _gsetting(ctx, key) == value:
        ctx.run(["gsettings", "set", GSETTINGS_SCHEMA, key, FALLBACK_GTK_THEME])
    ctx.run(["gsettings", "set", GSETTINGS_SCHEMA, key, value])


@dataclass(frozen=True)
class GtkSurface(Surface):
    """NeoDesk's own GTK 3 theme (plus the translucent variant for file managers)."""

    name: str = "gtk"

    @staticmethod
    def _theme_file(ctx: Context, theme_name: str) -> Path:
        return ctx.dirs.data_home / "themes" / theme_name / "gtk-3.0" / "gtk.css"

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        record = ctx.state.setdefault(self.name, {})
        record.setdefault("previous_gtk_theme", _gsetting(ctx, "gtk-theme"))

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        paths.write_atomic(self._theme_file(ctx, GTK_THEME), literals.render_template(_packaged("gtk3.css"), theme))
        paths.write_atomic(
            self._theme_file(ctx, GTK_GLASS_THEME), literals.render_template(_packaged("gtk3-glass.css"), theme)
        )

    @override
    def reload(self, ctx: Context) -> None:
        _set_gsetting(ctx, "gtk-theme", GTK_THEME)

    @override
    def after_restore(self, ctx: Context) -> None:
        """restore() already switched the setting back; reloading would select NeoDesk again."""

    @override
    def restore(self, ctx: Context) -> None:
        previous = ctx.state.get(self.name, {}).get("previous_gtk_theme")
        if isinstance(previous, str):
            ctx.run(["gsettings", "set", GSETTINGS_SCHEMA, "gtk-theme", previous])
        for theme_name in (GTK_THEME, GTK_GLASS_THEME):
            shutil.rmtree(ctx.dirs.data_home / "themes" / theme_name, ignore_errors=True)


@dataclass(frozen=True)
class IconSurface(Surface):
    """A NeoDesk icon theme: Papirus-Dark with folders in the accent colour."""

    name: str = "icons"

    def _dest(self, ctx: Context) -> Path:
        return ctx.dirs.data_home / "icons" / ICON_THEME

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        if not ctx.icon_source.is_dir():
            msg = f"{ctx.icon_source} is not installed (pacman -S papirus-icon-theme); folder colours not themed"
            raise SurfaceError(msg)
        ctx.state.setdefault(self.name, {}).setdefault("previous_icon_theme", _gsetting(ctx, "icon-theme"))

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        dest = self._dest(ctx)
        staging = dest.with_name(f".{ICON_THEME}-new")
        shutil.rmtree(staging, ignore_errors=True)
        directories = []
        for places in sorted(ctx.icon_source.glob("*/places")):
            size_dir = places.parent.name
            written = 0
            for svg in places.iterdir():
                if svg.suffix != ".svg" or icons.is_colour_variant(svg.stem) or svg.is_symlink():
                    continue
                recoloured = icons.recolour(_read_text(svg), size_dir, theme)
                if recoloured is not None:
                    out = staging / size_dir / "places" / svg.name
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_text(recoloured, encoding="utf-8")
                    written += 1
            if written:
                self._link_aliases(places, staging / size_dir / "places")
                directories.append(f"{size_dir}/places")
        paths.write_atomic(staging / "index.theme", self._index(directories))
        old = dest.with_name(f".{ICON_THEME}-old")
        shutil.rmtree(old, ignore_errors=True)
        if dest.exists():
            dest.replace(old)
        staging.replace(dest)
        shutil.rmtree(old, ignore_errors=True)

    @staticmethod
    def _link_aliases(source: Path, out: Path) -> None:
        """Papirus aliases (symlinks) of recoloured icons point at the recoloured copies too."""
        for link in source.iterdir():
            if link.is_symlink():
                target = str(link.readlink())
                if "/" not in target and (out / target).exists() and not (out / link.name).exists():
                    (out / link.name).symlink_to(target)

    @staticmethod
    def _index(directories: list[str]) -> str:
        lines = [
            "[Icon Theme]",
            f"Name={ICON_THEME}",
            "Comment=Papirus-Dark with folders in the NeoDesk theme colour",
            "Inherits=Papirus-Dark,hicolor",
            f"Directories={','.join(directories)}",
            "",
        ]
        for directory in directories:
            size, scale = directory.split("/")[0].split("@") if "@" in directory else (directory.split("/")[0], "1x")
            lines += [
                f"[{directory}]",
                f"Size={size.split('x')[0]}",
                f"Scale={scale.rstrip('x')}",
                "Context=Places",
                "Type=Fixed",
                "",
            ]
        return "\n".join(lines)

    @override
    def reload(self, ctx: Context) -> None:
        _set_gsetting(ctx, "icon-theme", ICON_THEME)

    @override
    def after_restore(self, ctx: Context) -> None:
        """restore() already switched the setting back; reloading would select NeoDesk again."""

    @override
    def restore(self, ctx: Context) -> None:
        previous = ctx.state.get(self.name, {}).get("previous_icon_theme")
        if isinstance(previous, str):
            ctx.run(["gsettings", "set", GSETTINGS_SCHEMA, "icon-theme", previous])
        shutil.rmtree(self._dest(ctx), ignore_errors=True)


@dataclass(frozen=True)
class SddmSurface(Surface):
    """The login screen, themed by the privileged helper (one administrator prompt per change)."""

    name: str = "sddm"
    helper: Path = client.HELPER

    @override
    def adopt(self, ctx: Context, current: Theme) -> None:
        ctx.state.setdefault(self.name, {})["adopted_from"] = current.key

    @override
    def apply(self, ctx: Context, theme: Theme) -> None:
        adopted_from = ctx.state.get(self.name, {}).get("adopted_from", theme.key)
        argv = [client.PKEXEC, str(self.helper), "sddm-theme", str(adopted_from), theme.key]
        result = ctx.run(argv, client.TIMEOUT_S)  # the user may take a while at the password prompt
        if result.code != 0:
            msg = f"login screen not themed (helper exit {result.code}): {result.out or 'authorisation refused'}"
            raise SurfaceError(msg)
        ctx.state.setdefault(self.name, {})["current"] = theme.key  # Lock & login shows which theme it has

    @override
    def reload(self, ctx: Context) -> None:
        """SDDM reads its theme at the next login."""

    @override
    def restore(self, ctx: Context) -> None:
        result = ctx.run([client.PKEXEC, str(self.helper), "sddm-restore"], client.TIMEOUT_S)
        if result.code != 0:
            msg = f"login screen not restored (helper exit {result.code}): {result.out}"
            raise SurfaceError(msg)


def surfaces() -> dict[str, Surface]:
    """Every themed surface by name."""
    found: list[Surface] = [
        WaybarSurface(),
        GtkSurface(),
        IconSurface(),
        HyprlandSurface(),
        TemplateSurface("mako", lambda d: d.config_home / "mako" / "config", "mako.conf", ("makoctl", "reload")),
        KittySurface(),
        TemplateSurface("hyprlock", lambda d: d.config_home / "hypr" / "hyprlock.conf", "hyprlock.conf"),
        TemplateSurface("hyprtoolkit", lambda d: d.config_home / "hypr" / "hyprtoolkit.conf", "hyprtoolkit.conf"),
        SddmSurface(),
    ]
    return {s.name: s for s in found}


def _state_path(dirs: paths.XdgDirs) -> Path:
    return dirs.state_dir / STATE_FILE


def load_state(dirs: paths.XdgDirs) -> dict[str, dict[str, object]]:
    """Adoption records by surface name ({} when nothing was adopted yet); SurfaceError when it is corrupt."""
    try:
        raw = json.loads(_state_path(dirs).read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}
    except ValueError as err:  # not JSON, or not UTF-8
        msg = f"{_state_path(dirs)} is corrupt"
        raise SurfaceError(msg) from err
    if not isinstance(raw, dict) or not all(isinstance(record, dict) for record in raw.values()):
        msg = f"{_state_path(dirs)} is corrupt"
        raise SurfaceError(msg)
    return raw


def _save_state(ctx: Context) -> None:
    paths.write_atomic(_state_path(ctx.dirs), json.dumps(ctx.state, indent=2, sort_keys=True) + "\n")


@dataclass(frozen=True)
class Report:
    """What happened to each surface."""

    done: list[str]
    failed: dict[str, str]
    seconds: float


def _undo_adoption(ctx: Context, name: str, surface: Surface) -> None:
    """Undo an adoption that failed part way (originals back, nothing generated left).

    The next apply then adopts afresh; a record that cannot be undone is kept, so ``neodesk theme restore`` can still
    put the originals back.
    """
    if ctx.state.get(name):
        try:
            surface.restore(ctx)
        except SurfaceError, OSError:
            return
    ctx.state.pop(name, None)


def apply_theme(theme: Theme, enabled: Sequence[str], ctx: Context, adopt_with: Theme) -> Report:
    """Adopt (once) and theme every enabled surface; failures are reported per surface, the rest still run.

    ``adopt_with`` is the theme whose colour literals the user's files currently contain (the configured theme).
    """
    started = time.monotonic()
    done, failed = [], {}
    for name in enabled:
        surface = surfaces()[name]
        adopted = name in ctx.state
        try:
            if not adopted:
                surface.adopt(ctx, adopt_with)
                adopted = True
            surface.apply(ctx, theme)
            surface.reload(ctx)
        except (SurfaceError, OSError, ThemeError) as err:  # ThemeError: a user-edited template is invalid
            failed[name] = str(err)
            if not adopted:
                _undo_adoption(ctx, name, surface)
        else:
            ctx.state.setdefault(name, {})
            done.append(name)
        finally:
            _save_state(ctx)
    return Report(done, failed, time.monotonic() - started)


def restore(ctx: Context) -> Report:
    """Restore every adopted surface's originals and forget the adoption."""
    started = time.monotonic()
    done, failed = [], {}
    for name in [n for n in SURFACE_NAMES if n in ctx.state]:
        surface = surfaces()[name]
        try:
            surface.restore(ctx)
            surface.after_restore(ctx)
        except (SurfaceError, OSError) as err:
            failed[name] = str(err)
            continue
        ctx.state.pop(name)
        done.append(name)
    _save_state(ctx)
    for folder in (ctx.generated_dir, ctx.templates_dir):
        with contextlib.suppress(OSError):
            folder.rmdir()
    return Report(done, failed, time.monotonic() - started)
