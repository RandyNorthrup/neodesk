"""Every resident NeoDesk surface, created once in the warm host, and the requests that drive them."""

import logging
from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk import app_overrides, config, desktop_entries, ipc, launching, paths  # noqa: E402
from neodesk.all_apps.window import AllApps  # noqa: E402
from neodesk.bar import bars as bar_surfaces  # noqa: E402
from neodesk.bar import sources as bar_sources  # noqa: E402
from neodesk.compositor.base import CompositorError  # noqa: E402
from neodesk.compositor.hyprland import Hyprland  # noqa: E402
from neodesk.compositor.hyprland_settings import Store as HyprStore  # noqa: E402
from neodesk.connectivity import Connectivity  # noqa: E402
from neodesk.dock.window import Dock, resolve_pins  # noqa: E402
from neodesk.launcher.window import Environment, Launcher  # noqa: E402
from neodesk.settings.backends import bluetooth as bt  # noqa: E402
from neodesk.settings.backends import datetime_backend as dtb  # noqa: E402
from neodesk.settings.backends import default_apps as da  # noqa: E402
from neodesk.settings.backends import display as dsp  # noqa: E402
from neodesk.settings.backends import fingerprint as fp  # noqa: E402
from neodesk.settings.backends import idle as idl  # noqa: E402
from neodesk.settings.backends import keyboard as kb  # noqa: E402
from neodesk.settings.backends import network as net  # noqa: E402
from neodesk.settings.backends import notifications as nt  # noqa: E402
from neodesk.settings.backends import power as pwr  # noqa: E402
from neodesk.settings.backends import sound as snd  # noqa: E402
from neodesk.settings.backends.backlight import Backlight  # noqa: E402
from neodesk.settings.backends.interface import Interface  # noqa: E402
from neodesk.settings.context import Desktop  # noqa: E402
from neodesk.settings.pages import about, appearance, datetime_page, dock_page, installed_apps, privacy, wallpaper_page  # noqa: E402
from neodesk.settings.pages import bluetooth as bluetooth_page  # noqa: E402
from neodesk.settings.pages import default_apps as default_apps_page  # noqa: E402
from neodesk.settings.pages import display as display_page  # noqa: E402
from neodesk.settings.pages import keyboard as keyboard_page  # noqa: E402
from neodesk.settings.pages import lock as lock_page  # noqa: E402
from neodesk.settings.pages import network as network_page  # noqa: E402
from neodesk.settings.pages import notifications as notifications_page  # noqa: E402
from neodesk.settings.pages import power as power_page  # noqa: E402
from neodesk.settings.pages import sound as sound_page  # noqa: E402
from neodesk.settings.window import Settings  # noqa: E402
from neodesk.theme import apply, model  # noqa: E402
from neodesk.ui import prompt  # noqa: E402
from neodesk.ui.style import Stylesheet  # noqa: E402
from neodesk.wallpaper.surface import Wallpaper  # noqa: E402

log = logging.getLogger(__name__)


def _text(args: dict[str, ipc.JsonValue], key: str) -> str:
    value = args.get(key, "")
    return value if isinstance(value, str) else ""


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


class Surfaces:
    """The stylesheet, wallpaper, dock, launcher, All applications and Settings of one session."""

    def __init__(self, xdg: paths.XdgDirs) -> None:
        """Create and show the resident surfaces."""
        cfg = config.load(xdg.config_file)
        self.stylesheet = Stylesheet(model.builtin(cfg.appearance.theme), cfg.appearance)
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
        self.dock.show()
        self.desktop = Desktop(xdg)
        self.desktop.on_config_changed.append(self._config_changed)
        hypr = HyprStore(xdg, self.compositor.eval_lua, self.compositor.reload)
        try:
            dock_page.apply_wake_key(hypr, cfg.dock.wake_key)
        except CompositorError:
            log.exception("could not bind the dock key in Hyprland; tapping Super will not open the dock")
        self.prompt = prompt.Prompt()
        network, bluetooth = _network(self.desktop), _bluetooth(self.desktop)
        self.connectivity = Connectivity(network, bluetooth, self.prompt, self.desktop.changed, self._login_pages)
        self.bars = self._bars(cfg.bar, network, bluetooth, xdg.home)
        sound = sound_page.SoundPage(snd.Sound(xdg.config_home), Interface(Gio.Settings.new(sound_page.SOUND_SCHEMA)))
        self.sound_watch = snd.Watch(self.desktop.changed)
        idle = idl.Idle(xdg.config_home)
        wallpaper = wallpaper_page.Wallpaper(self.desktop)
        apply_theme = appearance.apply_in_background(self.desktop)
        self.settings = Settings(
            [
                appearance.Appearance(self.desktop, Interface(), hypr, self.stylesheet.use, apply_theme).spec(),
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
                    Backlight("leds", Path("/sys/class/leds"), "kbd_backlight"),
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

    @staticmethod
    def _bars(
        settings: config.BarConfig, network: net.Network | None, bluetooth: bt.Bluetooth | None, home: Path
    ) -> bar_surfaces.Bars | None:
        """NeoDesk's bar on every monitor, when ``[bar] enabled`` (it takes Waybar's place; off until then)."""
        if not settings.enabled:
            return None
        display = Gdk.Display.get_default()
        if display is None:
            return None
        folder = bar_sources.hyprland_dir()
        feeds = bar_surfaces.Feeds(
            hyprland=bar_sources.Hyprland(folder) if folder is not None and folder.is_dir() else None,
            bluetooth=bluetooth,
            network=network.client if network is not None else None,
            system_bus=bluetooth.bus if bluetooth is not None else None,
            session_bus=Gio.bus_get_sync(Gio.BusType.SESSION),
        )
        bars = bar_surfaces.Bars(settings, display, feeds, home)
        bars.show()
        return bars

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

    def _open_all_apps(self) -> None:
        self.all_apps.open()

    def _prepare_all_apps(self) -> bool:
        self.all_apps.prepare()
        return False

    def _pins_changed(self, pinned: tuple[str, ...]) -> None:
        settings = config.with_value(config.load(self.desktop.dirs.config_file), "dock", "pinned", pinned).dock
        self.dock.set_pins(resolve_pins(settings, desktop_entries.installed()))

    def _config_changed(self, changed: config.Config) -> None:
        self.dock.apply_settings(changed.dock, desktop_entries.installed())
        self.launcher.env.settings = changed.search
        self.wallpaper.update(changed.wallpaper)

    def restyle(self, args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: switch NeoDesk's own colours to the named theme."""
        key = args.get("theme")
        if not isinstance(key, str):
            msg = "theme: expected a theme name"
            raise ValueError(msg)  # noqa: TRY004 - a bad request argument; ipc.dispatch reports ValueErrors
        try:
            self.stylesheet.use(model.builtin(key))
        except model.ThemeError as err:
            raise ValueError(str(err)) from err
        self.dock.orb.set_theme(self.stylesheet.theme)
        return {"theme": key}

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
        return {
            "theme": self.restyle,
            "launcher": lambda args: {"open": self.launcher.toggle(_text(args, "query"))},
            "dock": self.dock_request,
            "all-apps": lambda _args: {"open": self.all_apps.toggle()},
            "settings": lambda args: {"open": self.settings.toggle(_text(args, "page") or None)},
        }
