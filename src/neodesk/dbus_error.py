"""The message of a failed D-Bus call as the service wrote it, for showing to the user.

GDBus prefixes a remote error's message with ``GDBus.Error:<name>: ``. ``Gio.dbus_error_strip_remote_error``
removes it in C, but PyGObject hands Python a copy of the error, so the message Python reads keeps the prefix.
"""

from gi.repository import Gio, GLib  # Gio and GLib have one version: nothing to require

REMOTE_PREFIX = "GDBus.Error:"


def plain(error: GLib.Error) -> str:
    """``error``'s message without GDBus's ``GDBus.Error:<name>: `` prefix (other errors unchanged)."""
    name = Gio.DBusError.get_remote_error(error)
    return error.message.removeprefix(f"{REMOTE_PREFIX}{name}: ") if name else error.message
