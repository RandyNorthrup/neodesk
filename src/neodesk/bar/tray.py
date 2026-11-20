"""The system tray: StatusNotifierItem (what Waybar's tray module spoke), with its watcher, its host and DBusMenu.

Apps register their tray items with the watcher (``org.kde.StatusNotifierWatcher``); NeoDesk is that watcher
when nothing else is (once it replaces Waybar), and otherwise listens to the one that runs. Each item gives an
icon (a theme name or ARGB pixels), a title and tooltip, and a status; Waybar's defaults are kept: 16 px icons,
8 px apart, passive items hidden. A left click activates the item, a middle click is its secondary action, and
a right click opens its menu (``com.canonical.dbusmenu``) or asks it for its own.
"""

import logging
import os
from collections.abc import Callable
from dataclasses import dataclass

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402 - must follow gi.require_version

log = logging.getLogger(__name__)

WATCHER = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
DEFAULT_ITEM_PATH = "/StatusNotifierItem"
NO_MENU = ("", "/", "/NO_DBUSMENU")  # what items without a DBusMenu put in their Menu property
MENU = "com.canonical.dbusmenu"
PROPERTIES = "org.freedesktop.DBus.Properties"
DBUS = "org.freedesktop.DBus"
ICON_PX = 16  # Waybar's default tray icon size
SPACING_PX = 8  # "tray": {"spacing": 8}
LEFT, MIDDLE, RIGHT = 1, 2, 3
ITEM_SIGNALS = ("NewIcon", "NewStatus", "NewToolTip", "NewTitle", "NewAttentionIcon", "NewOverlayIcon")
BYTES_PER_PIXEL = 4
TOOLTIP_FIELDS = ("icon name", "icon pixmaps", "title", "text")
CALL_TIMEOUT_MS = 2000
WATCHER_XML = """
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg name="service" type="s" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
  </interface>
</node>
"""


type Then = Callable[[GLib.Variant | None], None]
type Layout = tuple[int, dict[str, object], list[Layout]]  # a DBusMenu item: id, properties, children


def call(
    bus: Gio.DBusConnection,
    target: tuple[str, str, str, str],
    params: GLib.Variant | None = None,
    reply: str | None = None,
    then: Then | None = None,
) -> None:
    """Call ``(bus name, path, interface, method)`` without waiting; ``then`` gets the reply (None on error)."""
    name, path, interface, method = target

    def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
        try:
            value: GLib.Variant | None = conn.call_finish(result)
        except GLib.Error as error:
            log.debug("tray: %s.%s on %s failed: %s", interface, method, name, error.message)
            value = None
        if then is not None:
            then(value)

    reply_type = GLib.VariantType(reply) if reply else None
    bus.call(
        name, path, interface, method, params, reply_type, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None, callback=done
    )


@dataclass(frozen=True)
class Item:
    """One tray item as last read: where it lives and what it shows."""

    key: str  # "bus-name/object/path", as the watcher lists it
    bus_name: str
    path: str
    title: str
    tooltip: str
    status: str
    icon_name: str
    icon_theme_path: str
    pixmaps: tuple[tuple[int, int, bytes], ...]  # (width, height, ARGB32 big-endian pixels)
    menu: str  # DBusMenu object path, "" when the item has none
    item_is_menu: bool

    @property
    def shown(self) -> bool:
        """Waybar hides passive items."""
        return self.status != "Passive"


def split_key(key: str, sender: str = "") -> tuple[str, str]:
    """(bus name, object path) of an item registered as ``key`` (a bus name, a path, or "name/path")."""
    if key.startswith("/"):
        return sender, key
    name, _slash, path = key.partition("/")
    return name, f"/{path}" if path else DEFAULT_ITEM_PATH


def best_pixmap(pixmaps: tuple[tuple[int, int, bytes], ...], size: int) -> tuple[int, int, bytes] | None:
    """The pixmap closest to ``size`` (the smallest one at least that big, else the biggest)."""
    usable = [p for p in pixmaps if p[0] > 0 and p[1] > 0 and len(p[2]) >= p[0] * p[1] * BYTES_PER_PIXEL]
    if not usable:
        return None
    big_enough = [p for p in usable if min(p[0], p[1]) >= size]
    return min(big_enough, key=lambda p: p[0] * p[1]) if big_enough else max(usable, key=lambda p: p[0] * p[1])


def _text(variant: GLib.Variant | None) -> str:
    return str(variant.unpack()) if variant is not None else ""


def item_from(key: str, bus_name: str, path: str, props: dict[str, object]) -> Item:
    """An Item from the item's properties (``GetAll`` unpacked)."""
    tooltip = props.get("ToolTip")
    tip = ""
    if isinstance(tooltip, tuple) and len(tooltip) == len(TOOLTIP_FIELDS):
        tip = "\n".join(str(t) for t in tooltip[2:4] if t)
    raw = props.get("IconPixmap") or []
    pixmaps = tuple((int(w), int(h), bytes(data)) for w, h, data in raw) if isinstance(raw, list) else ()
    return Item(
        key=key,
        bus_name=bus_name,
        path=path,
        title=str(props.get("Title") or props.get("Id") or ""),
        tooltip=tip or str(props.get("Title") or ""),
        status=str(props.get("Status") or "Active"),
        icon_name=str(props.get("IconName") or ""),
        icon_theme_path=str(props.get("IconThemePath") or ""),
        pixmaps=pixmaps,
        menu="" if str(props.get("Menu") or "") in NO_MENU else str(props.get("Menu")),
        item_is_menu=bool(props.get("ItemIsMenu")),
    )


def name_has_owner(bus: Gio.DBusConnection, name: str) -> bool:
    """Whether some program owns ``name`` on ``bus`` (asked once, at start)."""
    reply = bus.call_sync(
        DBUS,
        "/org/freedesktop/DBus",
        DBUS,
        "NameHasOwner",
        GLib.Variant("(s)", (name,)),
        GLib.VariantType("(b)"),
        Gio.DBusCallFlags.NONE,
        CALL_TIMEOUT_MS,
        None,
    )
    return bool(reply.unpack()[0])


class Watcher:
    """``org.kde.StatusNotifierWatcher``, served by NeoDesk when no one else serves it."""

    def __init__(self, bus: Gio.DBusConnection, changed: Callable[[], None]) -> None:
        """Serve the watcher on ``bus``; ``changed`` runs whenever an item comes or goes."""
        self.bus, self.changed = bus, changed
        self.items: dict[str, str] = {}  # key -> owning bus name (to drop the item when its app goes)
        self.hosts: set[str] = set()
        info = Gio.DBusNodeInfo.new_for_xml(WATCHER_XML).interfaces[0]
        bus.register_object(WATCHER_PATH, info, self._call, self._property, None)  # lives as long as the bus
        self.owner = Gio.bus_own_name_on_connection(bus, WATCHER, Gio.BusNameOwnerFlags.NONE, None, None)
        bus.signal_subscribe(
            DBUS, DBUS, "NameOwnerChanged", "/org/freedesktop/DBus", None, Gio.DBusSignalFlags.NONE, self._owner_changed
        )

    def _call(
        self,
        _bus: Gio.DBusConnection,
        sender: str,
        _path: str,
        _iface: str,
        method: str,
        params: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        (service,) = params.unpack()
        if method == "RegisterStatusNotifierItem":
            name, path = split_key(service, sender)
            key = f"{name}{path}"
            self.items[key] = name or sender
            self.bus.emit_signal(
                None, WATCHER_PATH, WATCHER, "StatusNotifierItemRegistered", GLib.Variant("(s)", (key,))
            )
            self.changed()
        elif method == "RegisterStatusNotifierHost":
            self.hosts.add(service)
            self.bus.emit_signal(None, WATCHER_PATH, WATCHER, "StatusNotifierHostRegistered", None)
        invocation.return_value(None)

    def _property(self, _bus: Gio.DBusConnection, _sender: str, _path: str, _iface: str, name: str) -> GLib.Variant:
        if name == "RegisteredStatusNotifierItems":
            return GLib.Variant("as", list(self.items))
        if name == "IsStatusNotifierHostRegistered":
            return GLib.Variant("b", value=True)
        return GLib.Variant("i", 0)

    def _owner_changed(self, *args: object) -> None:
        params = args[5]
        if not isinstance(params, GLib.Variant):
            return
        name, _old, new = params.unpack()
        if new:
            return
        gone = [key for key, owner in self.items.items() if owner == name]
        for key in gone:
            del self.items[key]
            self.bus.emit_signal(
                None, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", GLib.Variant("(s)", (key,))
            )
        if gone:
            self.changed()


class Tray:
    """The items, kept current; ``widgets`` hands each bar its own row of icons."""

    def __init__(self, bus: Gio.DBusConnection | None) -> None:
        """Find or become the watcher on the session ``bus`` (None: no tray)."""
        self.bus = bus
        self.items: dict[str, Item] = {}
        self.listeners: list[Callable[[], None]] = []
        self.watcher: Watcher | None = None
        if bus is None:
            return
        host = f"org.kde.StatusNotifierHost-{os.getpid()}"
        Gio.bus_own_name_on_connection(bus, host, Gio.BusNameOwnerFlags.NONE, None, None)
        if not name_has_owner(bus, WATCHER):
            self.watcher = Watcher(bus, self._watcher_changed)
        else:  # Waybar, while it runs; when it quits, NeoDesk takes over (with the items it already knows)
            bus.signal_subscribe(
                DBUS,
                DBUS,
                "NameOwnerChanged",
                "/org/freedesktop/DBus",
                WATCHER,
                Gio.DBusSignalFlags.NONE,
                self._watcher_owner_changed,
            )
        for member in ("StatusNotifierItemRegistered", "StatusNotifierItemUnregistered"):
            bus.signal_subscribe(
                None, WATCHER, member, WATCHER_PATH, None, Gio.DBusSignalFlags.NONE, lambda *_: self.reload()
            )
        call(bus, (WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost"), GLib.Variant("(s)", (host,)))
        self.reload()

    def _watcher_owner_changed(self, *args: object) -> None:
        params = args[5]
        if not isinstance(params, GLib.Variant) or self.bus is None or self.watcher is not None:
            return
        _name, _old, new = params.unpack()
        if new:
            return
        self.watcher = Watcher(self.bus, self._watcher_changed)
        for key, item in self.items.items():  # apps registered with the old watcher keep their icons
            self.watcher.items[key] = item.bus_name
        self.reload()

    def _watcher_changed(self) -> None:
        self.reload()

    def reload(self) -> None:
        """Re-read the list of items from the watcher, then each item's properties."""
        bus = self.bus
        if bus is None:
            return
        if self.watcher is not None:
            self._listed(bus, list(self.watcher.items))
            return

        def got(reply: GLib.Variant | None) -> None:
            listed = reply.unpack()[0] if reply is not None else []
            self._listed(bus, [str(k) for k in listed])

        params = GLib.Variant("(ss)", (WATCHER, "RegisteredStatusNotifierItems"))
        call(bus, (WATCHER, WATCHER_PATH, PROPERTIES, "Get"), params, "(v)", got)

    def _listed(self, bus: Gio.DBusConnection, keys: list[str]) -> None:
        for key in set(self.items) - set(keys):
            del self.items[key]
        for key in keys:
            self._read(bus, key)
        self._notify()

    def _read(self, bus: Gio.DBusConnection, key: str) -> None:
        name, path = split_key(key)

        def got(reply: GLib.Variant | None) -> None:
            if reply is None:
                return  # the app went away meanwhile
            (props,) = reply.unpack()
            first = key not in self.items
            self.items[key] = item_from(key, name, path, props)
            if first:
                for member in ITEM_SIGNALS:
                    bus.signal_subscribe(
                        name, ITEM, member, path, None, Gio.DBusSignalFlags.NONE, lambda *_: self._read(bus, key)
                    )
            self._notify()

        call(bus, (name, path, PROPERTIES, "GetAll"), GLib.Variant("(s)", (ITEM,)), "(a{sv})", got)

    def _notify(self) -> None:
        for listener in self.listeners:
            listener()

    def widgets(self, box: Gtk.Box) -> None:
        """Keep ``box`` filled with an icon per shown item (one call per bar)."""

        def rebuild() -> None:
            while (child := box.get_first_child()) is not None:
                box.remove(child)
            shown = [item for item in self.items.values() if item.shown]
            for item in shown:
                box.append(self._icon(item))
            box.set_visible(bool(shown))

        self.listeners.append(rebuild)
        rebuild()

    def _icon(self, item: Item) -> Gtk.Widget:
        image = Gtk.Image(pixel_size=ICON_PX)
        if item.icon_name:
            if item.icon_theme_path:
                Gtk.IconTheme.get_for_display(image.get_display()).add_search_path(item.icon_theme_path)
            image.set_from_icon_name(item.icon_name)
        else:
            pixmap = best_pixmap(item.pixmaps, ICON_PX * 2)
            if pixmap is not None:
                width, height, data = pixmap
                texture = Gdk.MemoryTexture.new(
                    width, height, Gdk.MemoryFormat.A8R8G8B8, GLib.Bytes.new(data), width * BYTES_PER_PIXEL
                )
                image.set_from_paintable(texture)
        image.set_tooltip_text(item.tooltip or None)
        click = Gtk.GestureClick(button=0)
        click.connect(
            "pressed", lambda gesture, _n, x, y: self._clicked(item, image, gesture.get_current_button(), x, y)
        )
        image.add_controller(click)
        return image

    def _clicked(self, item: Item, widget: Gtk.Widget, button: int, x: float, y: float) -> None:
        if self.bus is None:
            return
        at = GLib.Variant("(ii)", (round(x), round(y)))
        if button == MIDDLE:
            call(self.bus, (item.bus_name, item.path, ITEM, "SecondaryActivate"), at)
        elif button == RIGHT or (button == LEFT and item.item_is_menu):
            if item.menu:
                DBusMenu(self.bus, item.bus_name, item.menu).popup(widget)
            else:
                call(self.bus, (item.bus_name, item.path, ITEM, "ContextMenu"), at)
        elif button == LEFT:
            call(self.bus, (item.bus_name, item.path, ITEM, "Activate"), at)


class DBusMenu:
    """An item's menu (``com.canonical.dbusmenu``) shown as a GTK popover under its icon."""

    def __init__(self, bus: Gio.DBusConnection, bus_name: str, path: str) -> None:
        """The menu at ``path`` of ``bus_name``."""
        self.bus, self.bus_name, self.path = bus, bus_name, path
        self.actions = Gio.SimpleActionGroup()

    def popup(self, under: Gtk.Widget) -> None:
        """Ask the app to prepare the menu, read it, and show it under ``under``."""
        call(self.bus, (self.bus_name, self.path, MENU, "AboutToShow"), GLib.Variant("(i)", (0,)))

        def got(reply: GLib.Variant | None) -> None:
            if reply is None:
                log.warning("the tray item's menu could not be read")
                return
            _revision, layout = reply.unpack()
            popover = Gtk.PopoverMenu.new_from_model(self.model(layout))
            popover.set_has_arrow(False)
            under.insert_action_group("dbusmenu", self.actions)
            popover.set_parent(under)
            popover.connect("closed", lambda p: GLib.idle_add(lambda: p.unparent() or False))
            popover.popup()

        params = GLib.Variant("(iias)", (0, -1, []))
        call(self.bus, (self.bus_name, self.path, MENU, "GetLayout"), params, "(u(ia{sv}av))", got)

    def model(self, layout: Layout) -> Gio.Menu:
        """A GTK menu model of a DBusMenu layout (separators start new sections, as GTK draws them)."""
        menu, section = Gio.Menu(), Gio.Menu()
        _id, _props, children = layout
        for child in children:
            child_id, props, grandchildren = child
            if not props.get("visible", True):
                continue
            if props.get("type") == "separator":
                if section.get_n_items():
                    menu.append_section(None, section)
                section = Gio.Menu()
                continue
            label = str(props.get("label", ""))
            if props.get("children-display") == "submenu" or grandchildren:
                section.append_submenu(label, self.model((child_id, props, grandchildren)))
                continue
            action = Gio.SimpleAction(name=f"item{child_id}")
            action.set_enabled(bool(props.get("enabled", True)))
            action.connect("activate", lambda *_a, item_id=child_id: self.clicked(item_id))
            self.actions.add_action(action)
            section.append(label, f"dbusmenu.item{child_id}")
        if section.get_n_items():
            menu.append_section(None, section)
        return menu

    def clicked(self, item_id: int) -> None:
        """Tell the app its menu item was chosen."""
        event = GLib.Variant("(isvu)", (item_id, "clicked", GLib.Variant("i", 0), 0))
        call(self.bus, (self.bus_name, self.path, MENU, "Event"), event)
