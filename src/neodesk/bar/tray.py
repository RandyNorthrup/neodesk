"""The system tray: StatusNotifierItem (what Waybar's tray module spoke), with its watcher, its host and DBusMenu.

Apps register their tray items with the watcher (``org.kde.StatusNotifierWatcher``). NeoDesk is that watcher when
nothing else is, and takes the role over when the program holding it (Waybar) quits. Each item gives an icon (a
theme name or ARGB pixels), a title, a tooltip and a status; Waybar's behaviour is kept: 16 px icons 8 px apart,
passive items hidden, the attention icon while an item needs attention. A left click activates the item, a middle
click is its secondary action, and a right click opens its menu (``com.canonical.dbusmenu``) or asks it for its own.
The menu opens at the pointer and looks and behaves as Waybar's GTK 3 menu did (traymenu.py).

Cost: an item's properties are read from the D-Bus message as it is (icon pixels stay one block of bytes, handed
to the GPU texture without being copied or converted), bursts of change signals are read once, and only the icon
that changed is updated.
"""

import logging
import os
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.bar import traymenu  # noqa: E402

log = logging.getLogger(__name__)

WATCHER = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
DEFAULT_ITEM_PATH = "/StatusNotifierItem"
NO_MENU = ("", "/", "/NO_DBUSMENU")  # what items without a DBusMenu put in their Menu property
MENU = "com.canonical.dbusmenu"
PROPERTIES = "org.freedesktop.DBus.Properties"
DBUS = "org.freedesktop.DBus"
DBUS_PATH = "/org/freedesktop/DBus"
ICON_PX = 16  # Waybar's default tray icon size
SPACING_PX = 8  # "tray": {"spacing": 8}
LEFT, MIDDLE, RIGHT = 1, 2, 3
ITEM_SIGNALS = ("NewIcon", "NewAttentionIcon", "NewToolTip", "NewTitle", "NewStatus", "NewOverlayIcon", "NewMenu")
MENU_SIGNALS = ("LayoutUpdated", "ItemsPropertiesUpdated")
NEEDS_ATTENTION, PASSIVE = "NeedsAttention", "Passive"
BYTES_PER_PIXEL = 4
TOOLTIP_TITLE, TOOLTIP_TEXT = 2, 3  # ToolTip is (icon name, icon pixmaps, title, text)
CALL_TIMEOUT_MS = 2000
TOGGLED, MIXED = 1, -1  # DBusMenu toggle-state: 1 on, 0 off, -1 indeterminate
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


def signal_params(args: tuple[object, ...]) -> GLib.Variant | None:
    """The parameters of a D-Bus signal callback ``(connection, sender, path, interface, signal, parameters)``."""
    params = args[5] if len(args) > 5 else None  # noqa: PLR2004 - the sixth callback argument
    return params if isinstance(params, GLib.Variant) else None


# Reading items ------------------------------------------------------------------------------------------------


@dataclass(frozen=True, eq=False)
class Pixmap:
    """One size of an icon: ARGB32 pixels in network byte order, as StatusNotifierItem sends them.

    Equal when the pictures are equal (each read brings new byte blocks), so an unchanged icon is never redrawn.
    """

    width: int
    height: int
    data: GLib.Bytes

    @property
    def usable(self) -> bool:
        """Whether the pixels fill the stated size."""
        return self.width > 0 and self.height > 0 and self.data.get_size() >= self.width * self.height * BYTES_PER_PIXEL

    @override
    def __eq__(self, other: object) -> bool:
        """The same size and the same pixels."""
        if not isinstance(other, Pixmap):
            return NotImplemented
        return (self.width, self.height) == (other.width, other.height) and self.data.equal(other.data)

    @override
    def __hash__(self) -> int:
        """Consistent with equality."""
        return hash((self.width, self.height, self.data.get_size()))


@dataclass(frozen=True)
class Item:
    """One tray item as last read: where it lives and what it shows."""

    key: str  # "bus-name/object/path", as the watcher lists it
    bus_name: str
    path: str
    title: str = ""
    tooltip: str = ""
    status: str = "Active"
    icon_name: str = ""
    icon_theme_path: str = ""
    pixmaps: tuple[Pixmap, ...] = ()
    attention_icon_name: str = ""
    attention_pixmaps: tuple[Pixmap, ...] = ()
    menu: str = ""  # DBusMenu object path, "" when the item has none
    item_is_menu: bool = False

    @property
    def shown(self) -> bool:
        """Waybar hides passive items."""
        return self.status != PASSIVE

    @property
    def icon(self) -> tuple[str, tuple[Pixmap, ...]]:
        """The icon to draw now: the attention icon while the item needs attention and has one."""
        if self.status == NEEDS_ATTENTION and (self.attention_icon_name or self.attention_pixmaps):
            return self.attention_icon_name, self.attention_pixmaps
        return self.icon_name, self.pixmaps


def split_key(key: str, sender: str = "") -> tuple[str, str]:
    """(bus name, object path) of an item registered as ``key`` (a bus name, a path, or "name/path")."""
    if key.startswith("/"):
        return sender, key
    name, _slash, path = key.partition("/")
    return name, f"/{path}" if path else DEFAULT_ITEM_PATH


def best_pixmap(pixmaps: tuple[Pixmap, ...], size: int) -> Pixmap | None:
    """The pixmap closest to ``size`` (the smallest one at least that big, else the biggest)."""
    usable = [p for p in pixmaps if p.usable]
    if not usable:
        return None
    big_enough = [p for p in usable if min(p.width, p.height) >= size]
    if big_enough:
        return min(big_enough, key=lambda p: p.width * p.height)
    return max(usable, key=lambda p: p.width * p.height)


def properties(variant: GLib.Variant) -> dict[str, GLib.Variant]:
    """An ``a{sv}`` as name → value, without unpacking the values (pixel arrays stay as they are)."""
    found = {}
    for index in range(variant.n_children()):
        entry = variant.get_child_value(index)
        found[entry.get_child_value(0).get_string()] = entry.get_child_value(1).get_variant()
    return found


def pixmaps_of(variant: GLib.Variant | None) -> tuple[Pixmap, ...]:
    """An ``a(iiay)`` icon as pixmaps; the pixel bytes are shared with the message, never copied or converted."""
    if variant is None or variant.get_type_string() != "a(iiay)":
        return ()
    return tuple(
        Pixmap(
            entry.get_child_value(0).get_int32(),
            entry.get_child_value(1).get_int32(),
            entry.get_child_value(2).get_data_as_bytes(),
        )
        for entry in (variant.get_child_value(i) for i in range(variant.n_children()))
    )


def _string(variant: GLib.Variant | None) -> str:
    return variant.get_string() if variant is not None and variant.get_type_string() in {"s", "o"} else ""


def _tooltip(variant: GLib.Variant | None) -> str:
    if variant is None or variant.get_type_string() != "(sa(iiay)ss)":
        return ""
    parts = (variant.get_child_value(TOOLTIP_TITLE).get_string(), variant.get_child_value(TOOLTIP_TEXT).get_string())
    return "\n".join(part for part in parts if part)


def item_from(key: str, bus_name: str, path: str, props: dict[str, GLib.Variant]) -> Item:
    """An Item from the item's properties (``GetAll``, read with ``properties``)."""
    title = _string(props.get("Title")) or _string(props.get("Id"))
    menu = _string(props.get("Menu"))
    is_menu = props.get("ItemIsMenu")
    return Item(
        key=key,
        bus_name=bus_name,
        path=path,
        title=title,
        tooltip=_tooltip(props.get("ToolTip")) or title,
        status=_string(props.get("Status")) or "Active",
        icon_name=_string(props.get("IconName")),
        icon_theme_path=_string(props.get("IconThemePath")),
        pixmaps=pixmaps_of(props.get("IconPixmap")),
        attention_icon_name=_string(props.get("AttentionIconName")),
        attention_pixmaps=pixmaps_of(props.get("AttentionIconPixmap")),
        menu="" if menu in NO_MENU else menu,
        item_is_menu=is_menu is not None and is_menu.get_type_string() == "b" and is_menu.get_boolean(),
    )


def name_has_owner(bus: Gio.DBusConnection, name: str) -> bool:
    """Whether some program owns ``name`` on ``bus`` (asked once, at start)."""
    reply = bus.call_sync(
        DBUS,
        DBUS_PATH,
        DBUS,
        "NameHasOwner",
        GLib.Variant("(s)", (name,)),
        GLib.VariantType("(b)"),
        Gio.DBusCallFlags.NONE,
        CALL_TIMEOUT_MS,
        None,
    )
    return bool(reply.get_child_value(0).get_boolean())


# The watcher --------------------------------------------------------------------------------------------------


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
            DBUS, DBUS, "NameOwnerChanged", DBUS_PATH, None, Gio.DBusSignalFlags.NONE, self._owner_changed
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
        service = params.get_child_value(0).get_string()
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
        params = signal_params(args)
        if params is None or params.get_child_value(2).get_string():
            return  # a name was taken, not released
        name = params.get_child_value(0).get_string()
        gone = [key for key, owner in self.items.items() if owner == name]
        for key in gone:
            del self.items[key]
            self.bus.emit_signal(
                None, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", GLib.Variant("(s)", (key,))
            )
        if gone:
            self.changed()


# The host -----------------------------------------------------------------------------------------------------

type Changed = Callable[[str], None]  # called with the key of the item that came, changed or went


@dataclass
class _Followed:
    """What the tray holds for one item besides its properties: its signal subscriptions and a pending read."""

    subscriptions: list[int] = field(default_factory=list)
    reading: bool = False
    stale: bool = False  # a change came in while a read was on its way: read again


class Tray:
    """The items, kept current; ``widgets`` keeps a bar's icons in step with them."""

    def __init__(self, bus: Gio.DBusConnection | None) -> None:
        """Find or become the watcher on the session ``bus`` (None: no tray)."""
        self.bus = bus
        self.items: dict[str, Item] = {}
        self.listeners: list[Changed] = []
        self.watcher: Watcher | None = None
        self._followed: dict[str, _Followed] = {}
        if bus is None:
            return
        host = f"org.kde.StatusNotifierHost-{os.getpid()}"
        Gio.bus_own_name_on_connection(bus, host, Gio.BusNameOwnerFlags.NONE, None, None)
        if not name_has_owner(bus, WATCHER):
            self.watcher = Watcher(bus, self.reload)
        else:  # Waybar, while it runs; when it quits, NeoDesk takes over (with the items it already knows)
            bus.signal_subscribe(
                DBUS, DBUS, "NameOwnerChanged", DBUS_PATH, WATCHER, Gio.DBusSignalFlags.NONE, self._watcher_owner
            )
        for member in ("StatusNotifierItemRegistered", "StatusNotifierItemUnregistered"):
            bus.signal_subscribe(
                None, WATCHER, member, WATCHER_PATH, None, Gio.DBusSignalFlags.NONE, lambda *_: self.reload()
            )
        call(bus, (WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost"), GLib.Variant("(s)", (host,)))
        self.reload()

    def _watcher_owner(self, *args: object) -> None:
        params = signal_params(args)
        if params is None or self.bus is None or self.watcher is not None or params.get_child_value(2).get_string():
            return
        self.watcher = Watcher(self.bus, self.reload)
        for key, item in self.items.items():  # apps registered with the old watcher keep their icons
            self.watcher.items[key] = item.bus_name
        self.reload()

    def reload(self) -> None:
        """Re-read the list of items from the watcher; new items are read, gone ones dropped."""
        bus = self.bus
        if bus is None:
            return
        if self.watcher is not None:
            self._listed(bus, list(self.watcher.items))
            return

        def got(reply: GLib.Variant | None) -> None:
            listed = reply.get_child_value(0).get_variant().unpack() if reply is not None else []
            self._listed(bus, [str(key) for key in listed])

        params = GLib.Variant("(ss)", (WATCHER, "RegisteredStatusNotifierItems"))
        call(bus, (WATCHER, WATCHER_PATH, PROPERTIES, "Get"), params, "(v)", got)

    def _listed(self, bus: Gio.DBusConnection, keys: list[str]) -> None:
        for key in [k for k in self._followed if k not in keys]:
            self._forget(bus, key)
        for key in keys:
            if key not in self._followed:
                self._follow(bus, key)

    def _follow(self, bus: Gio.DBusConnection, key: str) -> None:
        name, path = split_key(key)
        followed = self._followed[key] = _Followed()
        for member in ITEM_SIGNALS:
            followed.subscriptions.append(
                bus.signal_subscribe(
                    name, ITEM, member, path, None, Gio.DBusSignalFlags.NONE, lambda *_: self._read(bus, key)
                )
            )
        self._read(bus, key)

    def _forget(self, bus: Gio.DBusConnection, key: str) -> None:
        for subscription in self._followed.pop(key).subscriptions:
            bus.signal_unsubscribe(subscription)
        if self.items.pop(key, None) is not None:
            self._notify(key)

    def _read(self, bus: Gio.DBusConnection, key: str) -> None:
        """Read the item's properties; signals that come while a read is on its way cost one more read, not one each."""
        followed = self._followed.get(key)
        if followed is None:
            return
        if followed.reading:
            followed.stale = True
            return
        followed.reading, followed.stale = True, False
        name, path = split_key(key)

        def got(reply: GLib.Variant | None) -> None:
            followed.reading = False
            if key not in self._followed:
                return  # forgotten meanwhile
            if reply is not None:
                item = item_from(key, name, path, properties(reply.get_child_value(0)))
                if item != self.items.get(key):
                    self.items[key] = item
                    self._notify(key)
            if followed.stale:
                self._read(bus, key)

        call(bus, (name, path, PROPERTIES, "GetAll"), GLib.Variant("(s)", (ITEM,)), "(a{sv})", got)

    def _notify(self, key: str) -> None:
        for listener in self.listeners:
            listener(key)

    def widgets(self, box: Gtk.Box) -> None:
        """Keep ``box`` showing an icon per shown item, in the order the items came (one call per bar)."""
        TrayView(self, box)

    def clicked(self, item: Item, widget: Gtk.Widget, button: int, x: float, y: float) -> None:
        """React to a click on ``item``'s icon as Waybar did."""
        if self.bus is None:
            return
        at = GLib.Variant("(ii)", (round(x), round(y)))
        if button == MIDDLE:
            call(self.bus, (item.bus_name, item.path, ITEM, "SecondaryActivate"), at)
        elif button == RIGHT or (button == LEFT and item.item_is_menu):
            if item.menu:
                DBusMenu(self.bus, item.bus_name, item.menu).popup(widget, x, y)
            else:
                call(self.bus, (item.bus_name, item.path, ITEM, "ContextMenu"), at)
        elif button == LEFT:
            call(self.bus, (item.bus_name, item.path, ITEM, "Activate"), at)


class TrayIcon(Gtk.Image):
    """One item's icon; ``show_item`` changes only what changed (the picture, the tooltip)."""

    __gtype_name__ = "NeodeskTrayIcon"

    def __init__(self, tray: Tray, item: Item) -> None:
        """The icon of ``item``."""
        super().__init__(pixel_size=ICON_PX)
        self.tray = tray
        self.item = item
        self._drawn: tuple[str, Pixmap | None] | None = None
        click = Gtk.GestureClick(button=0)
        click.connect("pressed", self._pressed)
        self.add_controller(click)
        self.connect("notify::scale-factor", lambda *_: self.show_item(self.item))  # sharp on a 2x screen
        self.show_item(item)

    def _pressed(self, gesture: Gtk.GestureClick, _presses: int, x: float, y: float) -> None:
        self.tray.clicked(self.item, self, gesture.get_current_button(), x, y)

    def show_item(self, item: Item) -> None:
        """Show ``item`` as it is now."""
        self.item = item
        name, pixmaps = item.icon
        pixmap = None if name else best_pixmap(pixmaps, ICON_PX * self.get_scale_factor())
        drawn = self._drawn
        if drawn is None or drawn != (name, pixmap):
            self._drawn = (name, pixmap)
            if name:
                if item.icon_theme_path:
                    _add_search_path(self.get_display(), item.icon_theme_path)
                self.set_from_icon_name(name)
            elif pixmap is not None:
                self.set_from_paintable(
                    Gdk.MemoryTexture.new(
                        pixmap.width,
                        pixmap.height,
                        Gdk.MemoryFormat.A8R8G8B8,
                        pixmap.data,
                        pixmap.width * BYTES_PER_PIXEL,
                    )
                )
            else:
                self.clear()
        if self.get_tooltip_text() != (item.tooltip or None):
            self.set_tooltip_text(item.tooltip or None)


def _add_search_path(display: Gdk.Display, folder: str) -> None:
    theme = Gtk.IconTheme.get_for_display(display)
    if folder not in theme.get_search_path():  # adding it again makes GTK rescan every icon folder
        theme.add_search_path(folder)


class TrayView:
    """A bar's row of tray icons, following the tray item by item."""

    def __init__(self, tray: Tray, box: Gtk.Box) -> None:
        """Fill ``box`` and keep it current."""
        self.tray, self.box = tray, box
        self.icons: dict[str, TrayIcon] = {}
        tray.listeners.append(self.changed)
        for key in tray.items:
            self.changed(key)
        self._fit()

    def changed(self, key: str) -> None:
        """The item ``key`` came, changed or went."""
        item = self.tray.items.get(key)
        icon = self.icons.get(key)
        if item is None or not item.shown:
            if icon is not None:
                self.box.remove(self.icons.pop(key))
        elif icon is not None:
            icon.show_item(item)
        else:
            self.icons[key] = TrayIcon(self.tray, item)
            self._place(key)
        self._fit()

    def _place(self, key: str) -> None:
        """Keep the icons in the tray's order (the order the items registered), as Waybar did."""
        previous = None
        for other in self.tray.items:
            if other == key:
                break
            previous = self.icons.get(other, previous)
        self.box.insert_child_after(self.icons[key], previous)

    def _fit(self) -> None:
        self.box.set_visible(bool(self.icons))


# Menus --------------------------------------------------------------------------------------------------------


class DBusMenu:
    """An item's menu (``com.canonical.dbusmenu``), shown where it was asked for and kept current while open."""

    def __init__(self, bus: Gio.DBusConnection, bus_name: str, path: str) -> None:
        """The menu at ``path`` of ``bus_name``."""
        self.bus, self.bus_name, self.path = bus, bus_name, path
        self.popover: traymenu.TrayMenu | None = None
        self._subscriptions: list[int] = []

    def popup(self, under: Gtk.Widget, x: float, y: float) -> None:
        """Let the app prepare the menu (some fill it only now), read it, and show it at (x, y) in ``under``."""

        def shown(lines: tuple[traymenu.Entry, ...]) -> None:
            hooks = traymenu.Hooks(chosen=self.clicked, opened=self._submenu_opened, closed=self._submenu_closed)
            popover = traymenu.TrayMenu(lines, hooks)
            popover.set_parent(under)
            popover.connect("closed", self._closed)
            self.popover = popover
            for member in MENU_SIGNALS:
                self._subscriptions.append(
                    self.bus.signal_subscribe(
                        self.bus_name,
                        MENU,
                        member,
                        self.path,
                        None,
                        Gio.DBusSignalFlags.NONE,
                        lambda *_: self._read(self._replace),
                    )
                )
            self._event(0, "opened")
            popover.popup_at(x, y)

        self._about_to_show(0, lambda: self._read(shown))  # whatever the answer, read the layout after it

    def _about_to_show(self, item_id: int, then: Callable[[], None] | None = None) -> None:
        call(
            self.bus,
            (self.bus_name, self.path, MENU, "AboutToShow"),
            GLib.Variant("(i)", (item_id,)),
            "(b)",
            None if then is None else lambda _reply: then(),
        )

    def _read(self, then: Callable[[tuple[traymenu.Entry, ...]], None]) -> None:
        def got(reply: GLib.Variant | None) -> None:
            if reply is None:
                log.warning("the tray item's menu could not be read")
                return
            then(entries(reply.get_child_value(1)))

        params = GLib.Variant("(iias)", (0, -1, []))
        call(self.bus, (self.bus_name, self.path, MENU, "GetLayout"), params, "(u(ia{sv}av))", got)

    def _replace(self, shown: tuple[traymenu.Entry, ...]) -> None:
        if self.popover is not None:
            self.popover.show_entries(shown)

    def _closed(self, popover: traymenu.TrayMenu) -> None:
        for subscription in self._subscriptions:
            self.bus.signal_unsubscribe(subscription)
        self._subscriptions.clear()
        self._event(0, "closed")
        self.popover = None
        GLib.idle_add(_unparent, popover)  # after GTK has finished closing it

    def _submenu_opened(self, item_id: int) -> None:
        """A submenu opens: the app is told, as libdbusmenu-gtk told it (some fill submenus only now)."""
        self._about_to_show(item_id)
        self._event(item_id, "opened")

    def _submenu_closed(self, item_id: int) -> None:
        self._event(item_id, "closed")

    def clicked(self, item_id: int) -> None:
        """Tell the app its menu item was chosen."""
        self._event(item_id, "clicked")

    def _event(self, item_id: int, kind: str) -> None:
        event = GLib.Variant("(isvu)", (item_id, kind, GLib.Variant("i", 0), 0))
        call(self.bus, (self.bus_name, self.path, MENU, "Event"), event)


def entries(layout: GLib.Variant) -> tuple[traymenu.Entry, ...]:
    """The visible entries of a DBusMenu layout ``(ia{sv}av)``, separators included where the app put them."""
    found = []
    children = layout.get_child_value(2)
    for index in range(children.n_children()):
        child = children.get_child_value(index).get_variant()
        child_id = child.get_child_value(0).get_int32()
        props = properties(child.get_child_value(1))
        if not _bool(props.get("visible"), default=True):
            continue
        if _string(props.get("type")) == "separator":
            found.append(traymenu.Entry(child_id, separator=True))
            continue
        submenu = _string(props.get("children-display")) == "submenu" or child.get_child_value(2).n_children() > 0
        state = props.get("toggle-state")
        value = state.get_int32() if state is not None and state.get_type_string() == "i" else 0
        found.append(
            traymenu.Entry(
                child_id,
                label=plain_label(_string(props.get("label"))),
                enabled=_bool(props.get("enabled"), default=True),
                toggle=TOGGLES.get(_string(props.get("toggle-type")), traymenu.Toggle.NONE),
                mark=MARKS.get(value, traymenu.Mark.OFF),
                icon=_icon(props),
                accelerator=shortcut_label(props.get("shortcut")),
                children=entries(child) if submenu else None,
            )
        )
    return tuple(found)


TOGGLES = {"checkmark": traymenu.Toggle.CHECK, "radio": traymenu.Toggle.RADIO}
MARKS = {TOGGLED: traymenu.Mark.ON, MIXED: traymenu.Mark.MIXED}
MODIFIERS = {"Control": "<Control>", "Alt": "<Alt>", "Shift": "<Shift>", "Super": "<Super>"}  # as libdbusmenu reads


def plain_label(label: str) -> str:
    """A label without its mnemonic underscores ("_Open" shows "Open", "__" shows "_"), as GTK 3 drew it."""
    shown, escaped = [], False
    for char in label:
        if char == "_" and not escaped:
            escaped = True
            continue
        shown.append(char)
        escaped = False
    return "".join(shown)


def shortcut_label(variant: GLib.Variant | None) -> str:
    """A DBusMenu ``shortcut`` (``aas``, e.g. [["Control", "q"]]) as GTK labels it ("Ctrl+Q"); the first one only."""
    if variant is None or variant.get_type_string() != "aas" or not variant.n_children():
        return ""
    keys = [str(key) for key in variant.get_child_value(0).unpack()]
    if not keys or any(key not in MODIFIERS for key in keys[:-1]):
        return ""
    ok, keyval, mods = Gtk.accelerator_parse("".join(MODIFIERS[key] for key in keys[:-1]) + keys[-1])
    return Gtk.accelerator_get_label(keyval, mods) if ok and keyval else ""


def _icon(props: dict[str, GLib.Variant]) -> Gio.Icon | None:
    icon_name = _string(props.get("icon-name"))
    icon_data = props.get("icon-data")
    if icon_name:
        return Gio.ThemedIcon.new(icon_name)
    if icon_data is not None and icon_data.get_type_string() == "ay" and icon_data.get_size():
        return Gio.BytesIcon.new(icon_data.get_data_as_bytes())
    return None


def _unparent(widget: Gtk.Widget) -> bool:
    if widget.get_parent() is not None:
        widget.unparent()
    return False


def _bool(variant: GLib.Variant | None, *, default: bool) -> bool:
    return variant.get_boolean() if variant is not None and variant.get_type_string() == "b" else default
