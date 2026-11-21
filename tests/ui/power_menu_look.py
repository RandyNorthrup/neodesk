"""Shows the power menu in states fuzzel was photographed in and saves a screenshot of each to $NEODESK_TEST_SHOTS.

The states (``power_menu_states``) are the ones ``fuzzel_reference.py`` photographed fuzzel in. Keys are fed to the
menu's key handler with GDK key values, as the launcher scenario does.
"""

import os
import subprocess
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk.power_menu import window  # noqa: E402
from tests.ui.power_menu_states import STATES  # noqa: E402

SETTLE_MS = 700
SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
GRIM = "/usr/bin/grim"


def main() -> int:
    socket = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock"))
    shots = Path(os.environ["NEODESK_TEST_SHOTS"])
    Gtk.init()
    menu = window.PowerMenu(lambda action: print(f"unexpected action {action}", flush=True))
    loop = GLib.MainLoop()
    pending = list(STATES)

    def press(name: str) -> None:
        keyval = Gdk.keyval_from_name(name) if len(name) > 1 else Gdk.unicode_to_keyval(ord(name))
        menu.press(keyval, Gdk.ModifierType(0), Gdk.ModifierType(0))

    def next_state() -> bool:
        if menu.is_open:
            menu.toggle()
        if not pending:
            loop.quit()
            return False
        name, scale, typed, keys = pending[0]
        subprocess.run(  # noqa: S603 - the test's own Sway
            [SWAYMSG, "-s", str(socket), f"output * scale {scale}"], check=True, capture_output=True
        )
        GLib.timeout_add(SETTLE_MS, lambda: open_state(name, typed, keys))
        return False

    def open_state(name: str, typed: str, keys: tuple[str, ...]) -> bool:
        menu.toggle()

        def act() -> bool:
            for char in typed:
                press(char)
            for key in keys:
                press(key)
            GLib.timeout_add(SETTLE_MS, lambda: shoot(name))
            return False

        GLib.timeout_add(SETTLE_MS, act)
        return False

    def shoot(name: str) -> bool:
        subprocess.run([GRIM, str(shots / f"{name}.png")], check=True)  # noqa: S603
        pending.pop(0)
        next_state()
        return False

    next_state()
    loop.run()
    return 0


if __name__ == "__main__":
    os.environ.setdefault("NEODESK_TEST", "1")
    sys.exit(main())
