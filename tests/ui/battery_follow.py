"""AC-BAR-6: the open power flyout follows the battery, the power mode and keep awake, and lets go when it closes."""

import os
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import keep_awake  # noqa: E402
from neodesk.bar import power  # noqa: E402
from neodesk.bar.flyouts import battery, frame  # noqa: E402

SHOWN_MS = 500


def active(menu: frame.Menu, title: str) -> list[str]:
    section = next(s for s in menu.current if s.title == title)
    return [str(item.cells.get("name", "")) for item in section.items if item.active]


def main() -> int:
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    scratch = Path(os.environ["NEODESK_TEST_SCRATCH"])
    source = power.Power(None)
    source.profile, source.on_battery = "balanced", True
    source.battery = {"Percentage": 80.0, "State": 2, "TimeToEmpty": 3600}
    awake = keep_awake.KeepAwake(None, scratch / "state.json", scratch / "lid")
    flyout = battery.BatteryFlyout(source, awake, frame.Anchor(monitor, 900, 30, 1280))
    flyout.open()
    loop = GLib.MainLoop()

    def change() -> bool:
        before = dict(flyout.menu.spec.info or [])
        source.profile, source.battery = "performance", {"Percentage": 42.0, "State": 2, "TimeToEmpty": 1800}
        for listener in list(source.listeners):
            listener()
        after = dict(flyout.menu.spec.info or [])
        print(f"the power mode follows while open: {active(flyout.menu, 'POWER MODE') == ['Performance']}", flush=True)
        print(f"and so does the battery: {before != after and '42%' in ' '.join(after.values())}", flush=True)
        awake.state = keep_awake.Awake(None, lid=False, choice=None)
        for listener in list(awake.listeners):
            listener()
        print(f"and keep awake: {active(flyout.menu, 'KEEP AWAKE') == ['Until I turn it off']}", flush=True)
        flyout.menu.close()
        let_go = flyout._changed not in source.listeners and flyout._changed not in awake.listeners
        print(f"closed, it no longer listens: {let_go}", flush=True)
        loop.quit()
        return False

    GLib.timeout_add(SHOWN_MS, change)
    loop.run()
    return 0


sys.exit(main())
