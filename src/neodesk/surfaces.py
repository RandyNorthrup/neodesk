"""Every resident NeoDesk surface, created once in the warm host, and the requests that drive them.

Settings, the power menu and the window switcher are built by ``Rest``: the Python warm host (``Surfaces``) has
them beside the dock, the launcher, All applications and the key OSD, and while the native desktop process
(neodesk-shell) has taken those over, its Python helper (``Handover``, run by ``neodesk.handover``) serves Rest
alone.
"""

import logging
from collections.abc import Callable

from gi.repository import Gio, GLib, Gtk

from neodesk import app_overrides, config, config_watch, desktop_entries, ipc, launching, paths
from neodesk.all_apps.window import AllApps
from neodesk.bar import theming
from neodesk.compositor.base import CompositorError
from neodesk.compositor.hyprland import Hyprland
from neodesk.compositor.hyprland_settings import Store as HyprStore
from neodesk.connectivity import Connectivity
from neodesk.dock.window import Dock, resolve_pins
from neodesk.launcher.window import Environment, Launcher
from neodesk.osd import actions as osd_actions
from neodesk.osd.card.window import Osd
from neodesk.osd.players import Players
from neodesk.power_menu import actions as power_actions
from neodesk.power_menu.window import PowerMenu
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import datetime_backend as dtb
from neodesk.settings.backends import default_apps as da
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import fingerprint as fp
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends import network as net
from neodesk.settings.backends import notifications as nt
from neodesk.settings.backends import power as pwr
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.interface import Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about, appearance, datetime_page, dock_page, installed_apps, privacy, wallpaper_page
from neodesk.settings.pages import bluetooth as bluetooth_page
from neodesk.settings.pages import default_apps as default_apps_page
from neodesk.settings.pages import display as display_page
from neodesk.settings.pages import keyboard as keyboard_page
from neodesk.settings.pages import lock as lock_page
from neodesk.settings.pages import network as network_page
from neodesk.settings.pages import notifications as notifications_page
from neodesk.settings.pages import power as power_page
from neodesk.settings.pages import sound as sound_page
from neodesk.settings.window import Settings
from neodesk.switcher.model import View
from neodesk.switcher.window import Switcher
from neodesk.theme import apply, model
from neodesk.ui import latency, prompt
from neodesk.ui.style import Stylesheet
from neodesk.wallpaper.surface import Wallpaper

log = logging.getLogger(__name__)


def _text(args: dict[str, ipc.JsonValue], key: str) -> str:
    value = args.get(key, "")
    return value if isinstance(value, str) else ""


def _switcher_args(args: dict[str, ipc.JsonValue]) -> tuple[View | None, float | None]:
    """The view (None: the one used last) and preview seconds (None: a normal opening) a request asks for."""
    view, preview = _text(args, "view"), args.get("preview")
    if view and view not in View:
        msg = f"switcher: unknown view {view!r} ({', '.join(View)})"
        raise ValueError(msg)
    if preview is not None and (isinstance(preview, bool) or not isinstance(preview, int | float) or preview <= 0):
        msg = f"switcher: preview must be a number of seconds above 0, not {preview!r}"
        raise ValueError(msg)
    return (View(view) if view else None), (float(preview) if preview is not None else None)


def _network(desktop: Desktop) -> net.Network | None:
    try:
        return net.Network(desktop.dirs.home, on_done=desktop.notify)
    except GLib.Error:
        return None  # NetworkManager is not running: the Network page says so


def _bluetooth(desktop: Desktop) -> bt.Bluetooth | None:
    try:
        return bt.Bluetooth(on_done=desktop.notify)
    except GLib.Error:
        return None  # no system bus: the Bluetooth page says so


class Rest:
    """Settings, the power menu and the window switcher, with what they share (the prompt, Wi-Fi, the lights).

    The key OSD is native (neodesk-shell): only the Python warm host, the reference, builds its own (Surfaces).
    """

    def __init__(
        self,
        xdg: paths.XdgDirs,
        compositor: Hyprland,
        desktop: Desktop,
        hypr: HyprStore,
        restyle: appearance.Restyle,
    ) -> None:
        """Create the surfaces (hidden until asked for); ``restyle`` applies a theme chosen in Settings."""
        self.desktop = desktop
        self.compositor = compositor
        self.power_menu = PowerMenu(power_actions.Session(self.compositor).run)
        self.switcher = Switcher(self.compositor, xdg.state_dir)
        self._restyle = restyle
        self.prompt = prompt.Prompt()
        self.lights = lights = osd_actions.system_lights()
        network, bluetooth = _network(self.desktop), _bluetooth(self.desktop)
        self.connectivity = Connectivity(network, bluetooth, self.prompt, self.desktop.changed, self._login_pages)
        sound = sound_page.SoundPage(snd.Sound(xdg.config_home), Interface(Gio.Settings.new(sound_page.SOUND_SCHEMA)))
        self.sound_watch = snd.Watch(self.desktop.changed)
        idle = idl.Idle(xdg.config_home)
        wallpaper = wallpaper_page.Wallpaper(self.desktop)
        apply_theme = appearance.apply_in_background(self.desktop)
        self.settings = Settings(
            [
                appearance.Appearance(self.desktop, Interface(), hypr, self._restyle, apply_theme).spec(),
                dock_page.DockPage(self.desktop, hypr, self.compositor).spec(),
                network_page.NetworkPage(network).spec(),
                bluetooth_page.BluetoothPage(bluetooth, sound).spec(),
                sound.spec(),
                display_page.DisplayPage(
                    dsp.Display(self.compositor.monitors, hypr.set_monitor),
                    dsp.Sunset(xdg.config_home),
                    self.prompt.ask,
                    self.prompt.withdraw,
                ).spec(),
                power_page.PowerPage(pwr.Power(), idle).spec(),
                lock_page.LockPage(
                    lock_page.Sources(
                        self.desktop,
                        idle,
                        fp.Fingerprints(),
                        wallpaper,
                        lock_page.apply_login_in_background(self.desktop),
                    )
                ).spec(),
                notifications_page.NotificationsPage(self.desktop, self._mako(xdg)).spec(),
                keyboard_page.KeyboardPage(
                    kb.Keyboard(hypr, self.compositor.option, xdg.config_home / "hypr" / "hyprland.lua"),
                    lights.keyboard.backlight,
                ).spec(),
                datetime_page.DateTimePage(dtb.DateTime(Interface(), hypr)).spec(),
                installed_apps.InstalledAppsPage(app_overrides.Overrides(xdg)).spec(),
                default_apps_page.DefaultAppsPage(da.DefaultApps(xdg.config_home)).spec(),
                wallpaper.spec(),
                privacy.Privacy(self.desktop).spec(),
                about.About(self.desktop).spec(),
            ]
        )
        self.desktop.on_message.append(self.settings.show_message)
        self.desktop.on_state_changed.append(self.settings.refresh_current)

    def _mako(self, xdg: paths.XdgDirs) -> nt.Notifications:
        def rerender() -> None:  # NeoDesk themes mako: render its template with the current theme
            theme = model.builtin(self.desktop.load().appearance.theme)
            ctx = apply.Context(xdg, state=apply.load_state(xdg))
            report = apply.apply_theme(theme, ["mako"], ctx, theme)
            for problem in report.failed.values():
                self.desktop.notify(problem)

        templates = xdg.config_home / paths.APP_NAME / "templates"
        return nt.Notifications(xdg.config_home / "mako" / "config", templates / "mako", rerender)

    def _login_pages(self) -> bool:
        return self.desktop.load().network.open_login_pages

    def handlers(self, latency_record: latency.Latency) -> dict[str, ipc.Handler]:
        """The requests these surfaces answer, timed from the key press to the frame that shows them."""
        return {
            "power-menu": _timed(
                latency_record,
                "power-menu",
                lambda _args: {"open": self.power_menu.toggle()},
                lambda: self.power_menu.window,
            ),
            "switcher": _timed(
                latency_record,
                "switcher",
                lambda args: {"open": self.switcher.toggle(*_switcher_args(args))},
                lambda: self.switcher.window,
            ),
            "settings": _timed(
                latency_record,
                "settings",
                lambda args: {"open": self.settings.toggle(_text(args, "page") or None)},
                lambda: self.settings.surface.window,
            ),
        }


def _timed(
    latency_record: latency.Latency, kind: str, handler: ipc.Handler, window: Callable[[], Gtk.Window]
) -> ipc.Handler:
    """``handler``, and the time from the key press to the frame that shows what it opened (ui.latency)."""

    def run(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        result = handler(args)
        if not (isinstance(result, dict) and result.get("open") is False):  # nothing appeared when it closed
            latency_record.watch(kind, window(), latency.started_of(args))
        return result

    return run


def _theme_request(restyle: Callable[[model.Theme], None], args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
    """IPC: switch NeoDesk's own colours to the named theme."""
    key = args.get("theme")
    if not isinstance(key, str):
        msg = "theme: expected a theme name"
        raise ValueError(msg)  # noqa: TRY004 - a bad request argument; ipc.dispatch reports ValueErrors
    try:
        restyle(model.builtin(key))
    except model.ThemeError as err:
        raise ValueError(str(err)) from err
    return {"theme": key}


class Surfaces:
    """One session's stylesheet, wallpaper, dock, launcher, switcher, power menu, All applications, Settings, OSD."""

    def __init__(self, xdg: paths.XdgDirs) -> None:
        """Create and show the resident surfaces."""
        cfg = config.load(xdg.config_file)
        self.latency = latency.Latency()  # key-to-screen times, for `neodesk stats`
        self.stylesheet = Stylesheet(model.builtin(cfg.appearance.theme), cfg.appearance)
        theming.use(self.stylesheet.theme)  # the recreated surfaces' rose gold CSS, in the same theme
        self.compositor = Hyprland()
        self.wallpaper = Wallpaper(cfg.wallpaper, str(xdg.home))
        self.wallpaper.show()
        self.launcher = Launcher(Environment(xdg, cfg.search, self.compositor))
        self.dock = Dock(
            self.stylesheet.theme,
            cfg.dock,
            cfg.appearance.animations != "full",
            launching.launch_app,
            self._open_all_apps,
        )
        self.all_apps = AllApps(xdg, on_pins_changed=self._pins_changed)
        GLib.idle_add(self._prepare_all_apps)  # once the session is up, off the critical path
        self.dock.set_pins(resolve_pins(cfg.dock, desktop_entries.installed()))
        self.dock.follow_installed_apps()
        self.dock.show()
        self.desktop = Desktop(xdg)
        self.desktop.on_config_changed.append(self._config_changed)
        self._applied = cfg  # the settings the surfaces show (a save by Settings is applied once, not again)
        self.config_follow = config_watch.Follow(xdg.config_file, self._file_changed, "the warm host")
        hypr = HyprStore(xdg, self.compositor.eval_lua, self.compositor.reload)
        try:
            dock_page.apply_wake_key(hypr, cfg.dock.wake_key)
        except CompositorError:
            log.exception("could not bind the dock key in Hyprland; tapping Super will not open the dock")
        self.rest = Rest(xdg, self.compositor, self.desktop, hypr, self._restyle)
        self.power_menu, self.switcher, self.settings = self.rest.power_menu, self.rest.switcher, self.rest.settings
        self.prompt, self.connectivity = self.rest.prompt, self.rest.connectivity
        self.osd = Osd(self.rest.lights, Players(Gio.bus_get_sync(Gio.BusType.SESSION, None)))

    def _open_all_apps(self) -> None:
        self.all_apps.open()

    def _prepare_all_apps(self) -> bool:
        self.all_apps.prepare()
        return False

    def _pins_changed(self, pinned: tuple[str, ...]) -> None:
        settings = config.with_value(config.load(self.desktop.dirs.config_file), "dock", "pinned", pinned).dock
        self.dock.set_pins(resolve_pins(settings, desktop_entries.installed()))

    def _restyle(self, theme: model.Theme, look: config.AppearanceConfig | None = None) -> None:
        """Every surface in ``theme`` (and the glass ``look``): the stylesheet, the orb and the recreations' CSS."""
        self.stylesheet.use(theme, look)
        self.dock.orb.set_theme(self.stylesheet.theme)
        theming.use(self.stylesheet.theme)

    def _file_changed(self, changed: config.Config) -> None:
        """The config file changed outside Settings (by hand, or another process): apply what differs."""
        if changed == self._applied:
            return  # Settings' own save, already applied
        previous = self._applied
        self._config_changed(changed)
        if changed.appearance != previous.appearance:
            self._restyle(model.builtin(changed.appearance.theme), changed.appearance)

    def _config_changed(self, changed: config.Config) -> None:
        self._applied = changed
        self.dock.apply_settings(changed.dock, desktop_entries.installed())
        self.dock.set_reduced_motion(changed.appearance.animations != "full")  # All applications reads it on opening
        self.launcher.env.settings = changed.search
        self.wallpaper.update(changed.wallpaper)

    def restyle(self, args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: switch NeoDesk's own colours to the named theme."""
        return _theme_request(self._restyle, args)

    def dock_request(self, args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: wake the orb or open/close the dock."""
        match args.get("action"):
            case "wake":
                self.dock.wake()
            case "toggle":
                self.dock.toggle()
            case action:
                msg = f"dock: unknown action {action!r} (wake, toggle)"
                raise ValueError(msg)
        return {"open": self.dock.is_open}

    def handlers(self) -> dict[str, ipc.Handler]:
        """The requests the warm host answers for these surfaces."""

        def timed(kind: str, handler: ipc.Handler, window: Callable[[], Gtk.Window]) -> ipc.Handler:
            return _timed(self.latency, kind, handler, window)

        return {
            "theme": self.restyle,
            "launcher": timed(
                "launcher",
                lambda args: {"open": self.launcher.toggle(_text(args, "query"))},
                lambda: self.launcher.surface.window,
            ),
            "dock": timed("dock", self.dock_request, lambda: self.dock.window),
            "all-apps": timed(
                "all-apps", lambda _args: {"open": self.all_apps.toggle()}, lambda: self.all_apps.surface.window
            ),
            **self.rest.handlers(self.latency),
            "osd": timed("osd", self.osd.request, lambda: self.osd.window),
            "stats": lambda _args: {"latency": self.latency.stats()},
        }


class Handover:
    """The Python helper of the native desktop process: Rest, styled and themed like the native surfaces.

    The native process applies the dock, launcher and wallpaper settings itself; this process follows the config file
    only for the look of its own surfaces, and takes the theme requests the native process passes on.
    """

    def __init__(self, xdg: paths.XdgDirs) -> None:
        """Create the surfaces Rest builds, in the configured theme."""
        cfg = config.load(xdg.config_file)
        self.latency = latency.Latency()
        self.stylesheet = Stylesheet(model.builtin(cfg.appearance.theme), cfg.appearance)
        theming.use(self.stylesheet.theme)
        self.compositor = Hyprland()
        self.desktop = Desktop(xdg)
        self._applied = cfg.appearance
        self.config_follow = config_watch.Follow(xdg.config_file, self._file_changed, "the Python part of NeoDesk")
        hypr = HyprStore(xdg, self.compositor.eval_lua, self.compositor.reload)
        self.rest = Rest(xdg, self.compositor, self.desktop, hypr, self._restyle)

    def _restyle(self, theme: model.Theme, look: config.AppearanceConfig | None = None) -> None:
        """These surfaces in ``theme`` (and the glass ``look``)."""
        self.stylesheet.use(theme, look)
        theming.use(self.stylesheet.theme)

    def _file_changed(self, changed: config.Config) -> None:
        if changed.appearance != self._applied:
            self._applied = changed.appearance
            self._restyle(model.builtin(changed.appearance.theme), changed.appearance)

    def handlers(self) -> dict[str, ipc.Handler]:
        """The requests the native process hands over, a theme to follow, and these surfaces' measurements."""
        return {
            **self.rest.handlers(self.latency),
            "theme": lambda args: _theme_request(self._restyle, args),
            "stats": lambda _args: {"latency": self.latency.stats()},
        }
