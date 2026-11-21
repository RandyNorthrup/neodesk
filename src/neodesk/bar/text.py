"""What each bar item says: Waybar's formats from the owner's config, as pure functions.

``~/.config/waybar/config.jsonc`` had::

    clock       "{:%a %b %d  %I:%M %p}"
    bluetooth   "BT On" / "BT Off" (off or disabled) / "BT {device_alias}" / "BT {device_alias} {battery}%"
    network     "Wi-Fi {essid}" / "Ethernet" / "Offline"
    pulseaudio  "Vol {volume}%" / "Muted"
    battery     "On battery {capacity}%" / "Charging {capacity}%" / "Plugged in {capacity}%" (full, plugged,
                not charging)

Tooltips: the clock had ``"tooltip": false``; the other items had no ``tooltip-format``, so they showed Waybar
0.16.0's defaults (src/modules/*.cpp at tag 0.16.0, checked against Waybar itself in a headless Sway):

    bluetooth   none: its default tooltip format is empty (bluetooth.cpp, ``tooltip_format`` stays "")
    network     the item's own text (network.cpp: ``setTooltipMarkup(text)``)
    pulseaudio  the output's description, on one line (pulseaudio.cpp: ``setTooltipMarkup(sink_desc)``)
    battery     "Empty in <H> h <M> min" / "Full in <H> h <M> min", or the state when there is no estimate
                (battery.cpp: ``{timeTo}``)
"""

import datetime as dt
import struct
from dataclasses import dataclass
from enum import StrEnum

CLOCK_FORMAT = "%a %b %d  %I:%M %p"
LINE_BREAKS = str.maketrans(dict.fromkeys("\n\r\u2028\u2029", " "))  # what Pango breaks lines at (toSingleLine)
MINUTES_PER_HOUR = 60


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


def network_tooltip(state: NetworkState) -> str:
    """The network item's tooltip: without a ``tooltip-format`` Waybar shows the item's own text."""
    return network(state)


def volume_tooltip(output: str) -> str:
    """The volume item's tooltip: the default output's description on one line ("" without an output: none)."""
    return output.translate(LINE_BREAKS)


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
    """The battery's state as Waybar names it: the kernel's (``/sys/class/power_supply/BAT*/status``), or Plugged."""

    DISCHARGING = "Discharging"
    CHARGING = "Charging"
    FULL = "Full"
    NOT_CHARGING = "Not charging"
    PLUGGED = "Plugged"  # Waybar's own: on the charger while the battery says discharging or not charging
    UNKNOWN = "Unknown"


@dataclass(frozen=True)
class BatteryState:
    """Charge, state and Waybar's estimate.

    ``hours`` is Waybar's ``time_remaining``, a C float: hours until empty when positive, until full when negative,
    0 when there is no estimate.
    """

    capacity: int
    power: Power
    hours: float = 0.0


def battery(state: BatteryState | None) -> str:
    """The battery item: On battery <n>%, Charging <n>% or Plugged in <n>% ("" when there is no battery).

    Full is labelled as plugged in: it is reported while on the charger. Unknown counts as on battery, Waybar's
    default format.
    """
    if state is None:
        return ""
    if state.power is Power.CHARGING:
        return f"Charging {state.capacity}%"
    if state.power in {Power.FULL, Power.NOT_CHARGING, Power.PLUGGED}:
        return f"Plugged in {state.capacity}%"
    return f"On battery {state.capacity}%"


def f32(value: float) -> float:
    """``value`` rounded to a C float, as Waybar's battery arithmetic keeps it."""
    rounded: float = struct.unpack("f", struct.pack("f", value))[0]
    return rounded


def time_remaining(hours: float) -> str:
    """Waybar's ``formatTimeRemaining``: "<H> h <M> min", truncated, in float arithmetic; "" under a minute."""
    hours = abs(hours)
    whole = int(hours)
    minutes = int(f32(MINUTES_PER_HOUR * f32(hours - whole)))
    if whole == 0 and minutes == 0:
        return ""
    return f"{whole} h {minutes} min"


def battery_tooltip(state: BatteryState | None) -> str:
    """The battery item's tooltip: "Empty in ..." / "Full in ..." with an estimate, else the state ("": none).

    Under a minute the estimate is empty and the tooltip is "Empty in " with its space, as Waybar showed it.
    """
    if state is None:
        return ""
    if state.hours > 0:
        return f"Empty in {time_remaining(state.hours)}"
    if state.hours < 0:
        return f"Full in {time_remaining(state.hours)}"
    return state.power.value
