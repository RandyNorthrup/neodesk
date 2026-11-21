"""What the power menu's choices do, through the system's own interfaces instead of the script's commands.

``loginctl lock-session``, ``systemctl suspend``, ``systemctl reboot`` and ``systemctl poweroff`` are front ends for
logind's D-Bus methods, and ``hyprctl dispatch 'hl.dsp.exit()'`` asks Hyprland to quit. NeoDesk calls logind
directly (interactive, so polkit may ask for a password exactly as the commands did) and asks the compositor
backend to end the session. A failure is logged with logind's or Hyprland's message; the script's commands printed
theirs to a terminal nobody saw.

The warm host runs as a user service, outside the graphical session's scope, so "the current session" is logind's
``auto`` session: the caller's own, or else its user's display session (``loginctl lock-session`` from a terminal of
the session resolves to the same one).
"""

import logging
from collections.abc import Callable

from gi.repository import Gio, GLib

from neodesk.compositor.base import Backend, CompositorError
from neodesk.power_menu.model import Action

log = logging.getLogger(__name__)

LOGIND = "org.freedesktop.login1"
MANAGER_PATH = "/org/freedesktop/login1"
MANAGER = "org.freedesktop.login1.Manager"
CURRENT_SESSION = "auto"
CALL_TIMEOUT_MS = -1  # D-Bus's default: an interactive call may wait for a polkit password
INTERACTIVE = True

LOGIND_CALLS: dict[Action, tuple[str, GLib.Variant]] = {
    Action.LOCK: ("LockSession", GLib.Variant("(s)", (CURRENT_SESSION,))),
    Action.SLEEP: ("Suspend", GLib.Variant("(b)", (INTERACTIVE,))),
    Action.RESTART: ("Reboot", GLib.Variant("(b)", (INTERACTIVE,))),
    Action.SHUT_DOWN: ("PowerOff", GLib.Variant("(b)", (INTERACTIVE,))),
}


class Session:
    """Runs power menu actions against logind (system bus) and the compositor."""

    def __init__(self, compositor: Backend, bus: Callable[[], Gio.DBusConnection] | None = None) -> None:
        """``bus`` gives the system bus (connected when first needed; tests pass a private one)."""
        self.compositor = compositor
        self._bus = bus or (lambda: Gio.bus_get_sync(Gio.BusType.SYSTEM, None))

    def run(self, action: Action) -> None:
        """Start ``action``; logind's answer arrives later and only a failure is reported (in the log)."""
        if action is Action.LOG_OUT:
            try:
                self.compositor.exit_session()
            except CompositorError:
                log.exception("the power menu could not end the session")
            return
        method, parameters = LOGIND_CALLS[action]
        try:
            bus = self._bus()
        except GLib.Error as err:
            log.exception("the power menu could not reach logind for %s: %s", method, err.message)
            return

        def finished(connection: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                connection.call_finish(result)
            except GLib.Error as err:
                log.exception("logind refused %s: %s", method, err.message)

        bus.call(
            LOGIND,
            MANAGER_PATH,
            MANAGER,
            method,
            parameters,
            None,
            Gio.DBusCallFlags.ALLOW_INTERACTIVE_AUTHORIZATION,
            CALL_TIMEOUT_MS,
            None,
            finished,
        )
