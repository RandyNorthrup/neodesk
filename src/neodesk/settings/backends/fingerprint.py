"""Fingerprints through fprintd: list, remove and enrol (enrolment reports progress as the user touches the sensor).

fprintd asks polkit; enrolling and deleting one's own fingerprints is allowed for the user at the seat.
"""

import getpass
from collections.abc import Callable

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

FPRINT = "net.reactivated.Fprint"
MANAGER_PATH = "/net/reactivated/Fprint/Manager"
DEVICE_IFACE = "net.reactivated.Fprint.Device"
CALL_TIMEOUT_MS = 10_000
FINGERS = (
    "right-index-finger",
    "left-index-finger",
    "right-thumb",
    "left-thumb",
    "right-middle-finger",
    "left-middle-finger",
    "right-ring-finger",
    "left-ring-finger",
    "right-little-finger",
    "left-little-finger",
)
DONE_OK = "enroll-completed"
RETRY = {
    "enroll-retry-scan": "Touch the sensor again",
    "enroll-swipe-too-short": "Swipe a little more slowly",
    "enroll-finger-not-centered": "Centre your finger on the sensor",
    "enroll-remove-and-retry": "Lift your finger and touch again",
}


def finger_name(finger: str) -> str:
    """``right-index-finger`` → ``Right index finger``."""
    return finger.replace("-", " ").capitalize()


class Fingerprints:
    """The user's fingerprints on the default reader."""

    def __init__(self, bus: Gio.DBusConnection | None = None, user: str | None = None) -> None:
        """Defaults: the system bus and the current user."""
        self._bus = bus
        self.user = user or getpass.getuser()
        self._subscription: int | None = None

    @property
    def bus(self) -> Gio.DBusConnection:
        """The system bus, connected on first use (Settings still opens without one)."""
        if self._bus is None:
            try:
                self._bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
            except GLib.Error as err:
                msg = f"the system bus is not available: {err.message}"
                raise SettingError(msg) from err
        return self._bus

    def _call(self, path: str, iface: str, method: str, args: GLib.Variant | None = None) -> GLib.Variant:
        try:
            return self.bus.call_sync(
                FPRINT, path, iface, method, args, None, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None
            )
        except GLib.Error as err:
            remote = Gio.dbus_error_get_remote_error(err) or ""
            if remote.endswith("NoSuchDevice"):
                msg = "there is no fingerprint reader"
                raise SettingError(msg) from err
            Gio.dbus_error_strip_remote_error(err)
            msg = f"the fingerprint reader refused: {err.message}"
            raise SettingError(msg) from err

    def device(self) -> str | None:
        """The default reader's object path (None: no reader or fprintd missing)."""
        try:
            return str(self._call(MANAGER_PATH, "net.reactivated.Fprint.Manager", "GetDefaultDevice").unpack()[0])
        except SettingError:
            return None

    def _require(self) -> str:
        path = self.device()
        if path is None:
            msg = "there is no fingerprint reader"
            raise SettingError(msg)
        return path

    def enrolled(self) -> list[str]:
        """Fingers saved on the reader."""
        path = self.device()
        if path is None:
            return []
        try:
            return list(
                self._call(path, DEVICE_IFACE, "ListEnrolledFingers", GLib.Variant("(s)", (self.user,))).unpack()[0]
            )
        except SettingError:
            return []  # fprintd reports "no enrolled prints" as an error

    def remove(self, finger: str) -> str:
        """Delete one saved finger."""
        path = self._require()
        self._call(path, DEVICE_IFACE, "Claim", GLib.Variant("(s)", (self.user,)))
        try:
            self._call(path, DEVICE_IFACE, "DeleteEnrolledFinger", GLib.Variant("(s)", (finger,)))
        finally:
            self._call(path, DEVICE_IFACE, "Release")
        return f"{finger_name(finger)} removed"

    def next_finger(self) -> str:
        """The first finger not yet saved."""
        taken = set(self.enrolled())
        free = next((f for f in FINGERS if f not in taken), None)
        if free is None:
            msg = "every finger is already saved"
            raise SettingError(msg)
        return free

    def enroll(self, finger: str, progress: Callable[[str], None], done: Callable[[bool, str], None]) -> None:
        """Start saving ``finger``; ``progress`` gets instructions, ``done`` the outcome (the reader is then freed)."""
        path = self._require()
        self._call(path, DEVICE_IFACE, "Claim", GLib.Variant("(s)", (self.user,)))

        def status(*args: object) -> None:
            result, finished = args[5].unpack()  # type: ignore[attr-defined]  # (s result, b done)
            if not finished:
                progress(RETRY.get(result, "Touch the sensor again"))
                return
            self.cancel_enroll(path)
            done(result == DONE_OK, "Fingerprint saved" if result == DONE_OK else f"Not saved ({result})")

        self._subscription = self.bus.signal_subscribe(
            FPRINT, DEVICE_IFACE, "EnrollStatus", path, None, Gio.DBusSignalFlags.NONE, status
        )
        try:
            self._call(path, DEVICE_IFACE, "EnrollStart", GLib.Variant("(s)", (finger,)))
        except SettingError:
            self.cancel_enroll(path)
            raise
        progress(f"Touch the sensor with your {finger_name(finger).lower()}")

    def cancel_enroll(self, path: str | None = None) -> None:
        """Stop enrolling and free the reader."""
        if self._subscription is not None:
            self.bus.signal_unsubscribe(self._subscription)
            self._subscription = None
        device = path or self.device()
        if device is None:
            return
        for method in ("EnrollStop", "Release"):
            try:
                self._call(device, DEVICE_IFACE, method)
            except SettingError:
                continue  # not enrolling / not claimed any more
