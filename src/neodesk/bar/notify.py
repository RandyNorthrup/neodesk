"""Notifications from the bar's flyouts, sent straight to the notification service (what ``notify-send`` does).

The flyouts' originals ran ``notify-send``; a program per notification is not needed when the bar already holds the
session bus. Each sender keeps the app name and urgency its original used, so the notifications look the same.
"""

import logging
from collections.abc import Callable
from enum import IntEnum

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

log = logging.getLogger(__name__)

NOTIFICATIONS, NOTIFICATIONS_PATH = "org.freedesktop.Notifications", "/org/freedesktop/Notifications"
CALL_TIMEOUT_MS = 3000
DEFAULT_TIMEOUT = -1  # the notification service decides


class Urgency(IntEnum):
    """notify-send's -u (the levels the flyouts use)."""

    LOW = 0
    CRITICAL = 2


type Notify = Callable[[str, str, "Urgency | None", int], None]  # summary, body, urgency, timeout (a Notifier)


class Notifier:
    """Sends notifications as one app (its name and icon)."""

    def __init__(self, session: Gio.DBusConnection | None, app: str, icon: str = "") -> None:
        """Notifications from ``app`` over the ``session`` bus (None: they go nowhere)."""
        self.session, self.app, self.icon = session, app, icon

    def __call__(
        self, summary: str, body: str = "", urgency: Urgency | None = None, timeout_ms: int = DEFAULT_TIMEOUT
    ) -> None:
        """Show ``summary`` (and ``body``); ``urgency`` None sends no urgency hint, as notify-send without -u."""
        if self.session is None:
            return
        hints = {"urgency": GLib.Variant("y", int(urgency))} if urgency is not None else {}
        params = GLib.Variant("(susssasa{sv}i)", (self.app, 0, self.icon, summary, body, [], hints, timeout_ms))

        def sent(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                conn.call_finish(result)
            except GLib.Error as error:
                log.debug("notification %r not shown: %s", summary, error.message)

        self.session.call(
            NOTIFICATIONS,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "Notify",
            params,
            GLib.VariantType("(u)"),
            Gio.DBusCallFlags.NONE,
            CALL_TIMEOUT_MS,
            None,
            callback=sent,
        )
