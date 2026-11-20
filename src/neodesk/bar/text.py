"""What each bar item says: Waybar's formats from the owner's config, as pure functions.

``~/.config/waybar/config.jsonc`` had::

    clock       "{:%a %b %d  %I:%M %p}"
    bluetooth   "BT On" / "BT Off" (off or disabled) / "BT {device_alias}" / "BT {device_alias} {battery}%"
    network     "Wi-Fi {essid}" / "Ethernet" / "Offline"
    pulseaudio  "Vol {volume}%" / "Muted"
    battery     "On battery {capacity}%" / "Charging {capacity}%" / "Plugged in {capacity}%" (full, plugged,
                not charging)
"""

import datetime as dt
from dataclasses import dataclass
from enum import StrEnum

CLOCK_FORMAT = "%a %b %d  %I:%M %p"


def clock(now: dt.datetime) -> str:
    """The clock: "Fri Nov 20  09:14 AM" (two spaces before the time, as in the Waybar format)."""
    return now.strftime(CLOCK_FORMAT)


@dataclass(frozen=True)
class BluetoothState:
    """The adapter and the device Waybar would name (the first connected one)."""

    powered: bool
    device: str = ""  # alias of the first connected device, "" when none
    battery: int | None = None  # that device's battery, when it reports one


def bluetooth(state: BluetoothState | None) -> str:
    """The Bluetooth item: BT On, BT Off, BT <device> or BT <device> <battery>% (None: no adapter, off)."""
    if state is None or not state.powered:
        return "BT Off"
    if not state.device:
        return "BT On"
    if state.battery is None:
        return f"BT {state.device}"
    return f"BT {state.device} {state.battery}%"


class Link(StrEnum):
    """How the computer is online."""

    WIFI = "wifi"
    ETHERNET = "ethernet"
    OFFLINE = "offline"


@dataclass(frozen=True)
class NetworkState:
    """The primary connection."""

    link: Link
    essid: str = ""


def network(state: NetworkState) -> str:
    """The network item: Wi-Fi <name>, Ethernet or Offline."""
    if state.link is Link.WIFI:
        return f"Wi-Fi {state.essid}"
    if state.link is Link.ETHERNET:
        return "Ethernet"
    return "Offline"


@dataclass(frozen=True)
class VolumeState:
    """The default output."""

    percent: int
    muted: bool


def volume(state: VolumeState | None) -> str:
    """The volume item: Vol <n>% or Muted (None: no output device, shown muted)."""
    if state is None or state.muted:
        return "Muted"
    return f"Vol {state.percent}%"


class Power(StrEnum):
    """The battery's state as the kernel reports it (``/sys/class/power_supply/BAT*/status``)."""

    DISCHARGING = "Discharging"
    CHARGING = "Charging"
    FULL = "Full"
    NOT_CHARGING = "Not charging"
    UNKNOWN = "Unknown"


@dataclass(frozen=True)
class BatteryState:
    """Charge and state."""

    capacity: int
    power: Power


def battery(state: BatteryState | None) -> str:
    """The battery item: On battery <n>%, Charging <n>% or Plugged in <n>% ("" when there is no battery).

    Full is labelled as plugged in: it is reported while on the charger. Unknown counts as on battery, Waybar's
    default format.
    """
    if state is None:
        return ""
    if state.power is Power.CHARGING:
        return f"Charging {state.capacity}%"
    if state.power in {Power.FULL, Power.NOT_CHARGING}:
        return f"Plugged in {state.capacity}%"
    return f"On battery {state.capacity}%"
