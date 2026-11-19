"""Every resident NeoDesk surface, created once in the warm host, and the requests that drive them."""

from gi.repository import Gio, GLib

from neodesk import config, desktop_entries, ipc, launching, paths
from neodesk.all_apps.window import AllApps
from neodesk.compositor.hyprland import Hyprland
from neodesk.compositor.hyprland_settings import Store as HyprStore
from neodesk.connectivity import Connectivity
from neodesk.dock.window import Dock, resolve_pins
from neodesk.launcher.window import Environment, Launcher
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import network as net
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.interface import Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about, appearance, dock_page, privacy, wallpaper_page
from neodesk.settings.pages import bluetooth as bluetooth_page
from neodesk.settings.pages import display as display_page
from neodesk.settings.pages import network as network_page
from neodesk.settings.pages import sound as sound_page
from neodesk.settings.window import Settings
from neodesk.theme import model
from neodesk.ui import prompt
from neodesk.ui.style import Stylesheet
from neodesk.wallpaper.surface import Wallpaper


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
        self.dock.set_pins(resolve_pins(cfg.dock, desktop_entries.installed()))
        self.dock.show()
        self.desktop = Desktop(xdg)
        self.desktop.on_config_changed.append(self._config_changed)
        hypr = HyprStore(xdg, self.compositor.eval_lua)
        self.prompt = prompt.Prompt()
        network, bluetooth = _network(self.desktop), _bluetooth(self.desktop)
        self.connectivity = Connectivity(network, bluetooth, self.prompt, self.desktop.changed, self._login_pages)
        sound = sound_page.SoundPage(snd.Sound(xdg.config_home), Interface(Gio.Settings.new(sound_page.SOUND_SCHEMA)))
        self.sound_watch = snd.Watch(self.desktop.changed)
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
                wallpaper_page.Wallpaper(self.desktop).spec(),
                privacy.Privacy(self.desktop).spec(),
                about.About(self.desktop).spec(),
            ]
        )
        self.desktop.on_message.append(self.settings.show_message)
        self.desktop.on_state_changed.append(self.settings.refresh_current)

    def _login_pages(self) -> bool:
        return self.desktop.load().network.open_login_pages

    def _open_all_apps(self) -> None:
        self.all_apps.open()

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
