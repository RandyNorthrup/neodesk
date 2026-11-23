"""Facts about this computer for the About page (from /proc, /sys, os-release and systemd-hostnamed)."""

import os
import platform
import shutil
from collections.abc import Callable
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk import __version__, dbus_error  # noqa: E402
from neodesk.settings.controls import SettingError  # noqa: E402

HOSTNAMED = ("org.freedesktop.hostname1", "/org/freedesktop/hostname1", "org.freedesktop.hostname1")
DBUS_TIMEOUT_MS = 60_000  # setting the name may wait for the administrator password
KIB = 1024
GIB = 1024**3
INTERACTIVE = Gio.DBusCallFlags.ALLOW_INTERACTIVE_AUTHORIZATION
MAX_NAME = 64  # hostnamed's limit for the static name
OS_RELEASE = (Path("/etc/os-release"), Path("/usr/lib/os-release"))


def _first_line_with(path: Path, prefix: str) -> str | None:
    try:
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith(prefix):
                return line
    except OSError:
        return None
    return None


def os_name(files: tuple[Path, ...] = OS_RELEASE) -> str:
    """PRETTY_NAME from os-release."""
    for path in files:
        line = _first_line_with(path, "PRETTY_NAME=")
        if line:
            return line.split("=", 1)[1].strip().strip('"')
    return platform.system()


def cpu(cpuinfo: Path = Path("/proc/cpuinfo")) -> str:
    """Processor model and logical core count."""
    line = _first_line_with(cpuinfo, "model name")
    model = line.split(":", 1)[1].strip() if line else platform.processor() or "Unknown processor"
    return f"{model} × {os.cpu_count() or 1}"  # noqa: RUF001 - a multiplication sign, as typeset


def memory(meminfo: Path = Path("/proc/meminfo")) -> str:
    """Installed memory."""
    line = _first_line_with(meminfo, "MemTotal:")
    if line is None:
        return "Unknown"
    return f"{int(line.split()[1]) * KIB / GIB:.1f} GiB"


def model_name(dmi: Path = Path("/sys/class/dmi/id")) -> str:
    """Vendor and product from DMI."""
    parts = []
    for name in ("sys_vendor", "product_name"):
        try:
            value = (dmi / name).read_text(encoding="utf-8").strip()
        except OSError:
            continue
        if value and value not in parts:
            parts.append(value)
    return " ".join(parts) or "Unknown"


def storage(path: Path) -> str:
    """Used and total space of the filesystem holding ``path``."""
    usage = shutil.disk_usage(path)
    return f"{usage.used / GIB:.0f} GiB used of {usage.total / GIB:.0f} GiB"


def kernel() -> str:
    """Kernel release."""
    return platform.release()


def version() -> str:
    """NeoDesk's version."""
    return __version__


def static_name(name: str) -> str:
    """The static hostname a pretty ``name`` gives (letters and digits kept, the rest dashes)."""
    return "".join(ch if ch.isalnum() else "-" for ch in name.strip().lower()).strip("-") or "localhost"


class Hostname:
    """The device name through systemd-hostnamed (changing it asks polkit)."""

    def __init__(
        self, bus: Callable[[], Gio.DBusConnection] = lambda: Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    ) -> None:
        """Use the system bus (tests pass a private one)."""
        self.bus = bus

    def _proxy(self) -> Gio.DBusProxy:
        return Gio.DBusProxy.new_sync(self.bus(), Gio.DBusProxyFlags.NONE, None, *HOSTNAMED, None)

    def get(self) -> str:
        """The pretty name if set, else the hostname."""
        try:
            proxy = self._proxy()
        except GLib.Error:
            return platform.node()
        for prop in ("PrettyHostname", "Hostname"):
            value = proxy.get_cached_property(prop)
            if value is not None and value.unpack():
                return str(value.unpack())
        return platform.node()

    def set(self, name: str) -> None:
        """Set the pretty name (and a matching static hostname)."""
        name = name.strip()
        if not name or len(name) > MAX_NAME:
            msg = "the device name must be 1 to 64 characters"
            raise SettingError(msg)
        static = static_name(name)
        try:
            proxy = self._proxy()
            for method, value in (("SetPrettyHostname", name), ("SetStaticHostname", static)):
                proxy.call_sync(method, GLib.Variant("(sb)", (value, True)), INTERACTIVE, DBUS_TIMEOUT_MS, None)
        except GLib.Error as err:
            msg = f"the device name was not changed: {dbus_error.plain(err)}"
            raise SettingError(msg) from err
