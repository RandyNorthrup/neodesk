"""The tray speaks StatusNotifierItem and DBusMenu as Waybar's tray module did, on a private test bus."""

import shutil
import subprocess
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field

import gi
import pytest

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.bar import tray  # noqa: E402
from tests.unit.test_bar_sources import spin  # noqa: E402

ITEM_XML = """
<node>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <signal name="NewTitle"/>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
    <method name="GetLayout">
      <arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/>
      <arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/>
      <arg type="u" direction="in"/>
    </method>
  </interface>
</node>
"""
DBUS_DAEMON = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"
PIXELS = bytes([255, 255, 0, 0]) * 4  # 2x2 opaque red, ARGB


@dataclass
class FakeApp:
    """An app with a tray item (and its menu) on its own bus connection."""

    bus: Gio.DBusConnection
    title: str = "chatmon"
    calls: list[str] = field(default_factory=list)
    menu: str = "/MenuBar"

    def export(self) -> None:
        node = Gio.DBusNodeInfo.new_for_xml(ITEM_XML)
        self.bus.register_object(tray.DEFAULT_ITEM_PATH, node.interfaces[0], self._call, self._property, None)
        if self.menu not in tray.NO_MENU:
            self.bus.register_object(self.menu, node.interfaces[1], self._call, None, None)

    def _call(self, *args: object) -> None:
        method, params, invocation = args[4], args[5], args[6]
        assert isinstance(method, str)
        assert isinstance(params, GLib.Variant)
        assert isinstance(invocation, Gio.DBusMethodInvocation)
        self.calls.append(f"{method}{params.unpack()}")
        if method == "GetLayout":
            invocation.return_value(GLib.Variant("(u(ia{sv}av))", (1, LAYOUT)))
        elif method == "AboutToShow":
            invocation.return_value(GLib.Variant("(b)", (False,)))
        else:
            invocation.return_value(None)

    def _property(self, *args: object) -> GLib.Variant:
        values = {
            "Id": GLib.Variant("s", "chatmon"),
            "Title": GLib.Variant("s", self.title),
            "Status": GLib.Variant("s", "Active"),
            "IconName": GLib.Variant("s", ""),
            "IconPixmap": GLib.Variant("a(iiay)", [(2, 2, PIXELS)]),
            "Menu": GLib.Variant("o", self.menu),
            "ItemIsMenu": GLib.Variant("b", value=False),
            "ToolTip": GLib.Variant("(sa(iiay)ss)", ("", [], "Chat", "2 unread")),
        }
        return values[str(args[4])]

    def register(self, service: str = tray.DEFAULT_ITEM_PATH) -> None:
        """Register with the watcher without blocking (it may live in this very process)."""
        target = (tray.WATCHER, tray.WATCHER_PATH, tray.WATCHER, "RegisterStatusNotifierItem")
        tray.call(self.bus, target, GLib.Variant("(s)", (service,)))


LAYOUT: tuple[int, dict[str, GLib.Variant], list[GLib.Variant]] = (
    0,
    {},
    [
        GLib.Variant("(ia{sv}av)", (1, {"label": GLib.Variant("s", "Open")}, [])),
        GLib.Variant("(ia{sv}av)", (2, {"type": GLib.Variant("s", "separator")}, [])),
        GLib.Variant(
            "(ia{sv}av)", (3, {"label": GLib.Variant("s", "Quit"), "enabled": GLib.Variant("b", value=False)}, [])
        ),
        GLib.Variant(
            "(ia{sv}av)", (4, {"label": GLib.Variant("s", "Hidden"), "visible": GLib.Variant("b", value=False)}, [])
        ),
        GLib.Variant(
            "(ia{sv}av)",
            (
                5,
                {"label": GLib.Variant("s", "More"), "children-display": GLib.Variant("s", "submenu")},
                [GLib.Variant("(ia{sv}av)", (6, {"label": GLib.Variant("s", "Settings")}, []))],
            ),
        ),
    ],
)


type Connect = Callable[[], Gio.DBusConnection]


@pytest.fixture
def connect() -> Iterator[Connect]:
    """Connections to a private bus daemon (the real session bus, with the owner's tray items, is never used).

    A daemon of its own rather than Gio.TestDBus: that one also swaps the process's session bus, and waits 30 s
    on shutdown for the connection GTK opened to the real bus when it was imported.
    """
    daemon = subprocess.Popen(  # noqa: S603 - the system's dbus-daemon, a fixed command
        [DBUS_DAEMON, "--session", "--nofork", "--print-address"], stdout=subprocess.PIPE, text=True
    )
    assert daemon.stdout is not None
    address = daemon.stdout.readline().strip()
    opened: list[Gio.DBusConnection] = []

    def new() -> Gio.DBusConnection:
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        conn = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
        opened.append(conn)
        return conn

    yield new
    for conn in opened:
        if not conn.is_closed():
            conn.close_sync(None)
    daemon.terminate()
    daemon.wait(timeout=5)
    daemon.stdout.close()


def test_items_register_with_neodesk_as_the_watcher(connect: Connect) -> None:
    host = tray.Tray(connect())
    assert host.watcher is not None  # nothing else was the watcher
    app = FakeApp(connect())
    app.export()
    app.register()  # the short form: a path, owned by the caller
    assert spin(lambda: host.items)
    (item,) = host.items.values()
    assert item.title == "chatmon"
    assert item.tooltip == "Chat\n2 unread"
    assert item.pixmaps == ((2, 2, PIXELS),)
    assert item.menu == "/MenuBar"
    assert item.shown


def test_an_item_goes_when_its_app_quits(connect: Connect) -> None:
    host = tray.Tray(connect())
    app = FakeApp(connect())
    app.export()
    app.register()
    assert spin(lambda: host.items)
    app.bus.close_sync(None)
    assert spin(lambda: not host.items)


def test_a_title_change_is_read_again(connect: Connect) -> None:
    host = tray.Tray(connect())
    app = FakeApp(connect())
    app.export()
    app.register()
    assert spin(lambda: host.items)
    app.title = "chatmon (3)"
    app.bus.emit_signal(None, tray.DEFAULT_ITEM_PATH, tray.ITEM, "NewTitle", None)
    assert spin(lambda: next(iter(host.items.values())).title == "chatmon (3)")


def test_an_existing_watcher_is_used(connect: Connect) -> None:
    other = connect()
    changes: list[int] = []
    existing = tray.Watcher(other, lambda: changes.append(1))
    assert spin(lambda: existing.owner)
    spin(lambda: False, 0.1)  # the name is owned
    app = FakeApp(connect())
    app.export()
    app.register(f"{app.bus.get_unique_name()}{tray.DEFAULT_ITEM_PATH}")  # the long form
    assert spin(lambda: changes)
    host = tray.Tray(connect())
    assert host.watcher is None
    assert spin(lambda: host.items)
    assert existing.hosts  # the host registered itself


def watcher_of(host: tray.Tray) -> tray.Watcher | None:
    return host.watcher  # read afresh: the tray changes it from a D-Bus signal


def test_neodesk_takes_over_when_the_watcher_quits(connect: Connect) -> None:
    waybar = connect()
    existing = tray.Watcher(waybar, lambda: None)
    spin(lambda: False, 0.1)  # the name is owned
    app = FakeApp(connect())
    app.export()
    app.register()
    host = tray.Tray(connect())
    assert watcher_of(host) is None
    assert spin(lambda: host.items)
    assert existing.items
    waybar.close_sync(None)  # Waybar quits
    assert spin(lambda: watcher_of(host) is not None)
    taken_over = watcher_of(host)
    assert taken_over is not None
    assert list(taken_over.items) == list(host.items)  # the icon stays without the app registering again
    assert spin(lambda: host.items)
    later = FakeApp(connect(), title="later")
    later.export()
    later.register()  # and new apps register with NeoDesk
    assert spin(lambda: len(host.items) == 2)


def test_clicks_call_the_item(connect: Connect) -> None:
    host = tray.Tray(connect())
    app = FakeApp(connect(), menu="/NO_DBUSMENU")
    app.export()
    app.register()
    assert spin(lambda: host.items)
    (item,) = host.items.values()
    host._clicked(item, None, tray.LEFT, 3.4, 5.6)  # type: ignore[arg-type]  # no widget is needed for these
    host._clicked(item, None, tray.MIDDLE, 1, 1)  # type: ignore[arg-type]
    host._clicked(item, None, tray.RIGHT, 1, 1)  # type: ignore[arg-type]  # no menu: the app shows its own
    assert spin(lambda: len(app.calls) == 3)
    assert app.calls == ["Activate(3, 6)", "SecondaryActivate(1, 1)", "ContextMenu(1, 1)"]


def label(menu: Gio.MenuModel, index: int) -> str:
    value = menu.get_item_attribute_value(index, "label")
    assert value is not None
    return str(value.unpack())


def test_the_menu_model_follows_dbusmenu(connect: Connect) -> None:
    app = FakeApp(connect())
    app.export()
    menu = tray.DBusMenu(connect(), app.bus.get_unique_name() or "", "/MenuBar")
    model = menu.model((0, {}, [child.unpack() for child in LAYOUT[2]]))
    assert model.get_n_items() == 2  # the separator starts a second section
    first, second = (model.get_item_link(i, "section") for i in range(2))
    assert first is not None
    assert second is not None
    assert label(first, 0) == "Open"
    labels = [label(second, i) for i in range(second.get_n_items())]
    assert labels == ["Quit", "More"]  # "Hidden" is not shown
    assert second.get_item_link(1, "submenu") is not None
    action = menu.actions.lookup_action("item3")
    assert action is not None
    assert not action.get_enabled()
    menu.actions.activate_action("item1", None)
    assert spin(lambda: any(call.startswith("Event") for call in app.calls))
    assert app.calls[-1].startswith("Event(1, 'clicked'")


@pytest.mark.parametrize(
    ("key", "sender", "where"),
    [
        ("/StatusNotifierItem", ":1.5", (":1.5", "/StatusNotifierItem")),
        (":1.7/org/ayatana/NotificationItem/x", "", (":1.7", "/org/ayatana/NotificationItem/x")),
        ("org.kde.StatusNotifierItem-12-1", "", ("org.kde.StatusNotifierItem-12-1", "/StatusNotifierItem")),
    ],
)
def test_split_key(key: str, sender: str, where: tuple[str, str]) -> None:
    assert tray.split_key(key, sender) == where


def test_best_pixmap_is_the_smallest_big_enough() -> None:
    def make(size: int) -> tuple[int, int, bytes]:
        return (size, size, bytes(size * size * 4))

    pixmaps = (make(16), make(64), make(32), (8, 8, b"short"))
    assert tray.best_pixmap(pixmaps, 32) == make(32)
    assert tray.best_pixmap(pixmaps, 128) == make(64)
    assert tray.best_pixmap(((8, 8, b"short"),), 16) is None


def test_passive_items_are_hidden() -> None:
    item = tray.item_from("k", ":1.1", "/p", {"Status": "Passive", "Title": "x"})
    assert not item.shown
    assert item.tooltip == "x"
