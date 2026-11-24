"""The power flyout of the battery item, recreated from desktop-menus' battery-menu.

  BATTERY      charge, charging state and time left, power draw, health and cycle count (read-only)
  POWER MODE   Power saver / Balanced / Performance (power-profiles-daemon); choose one to switch
  KEEP AWAKE   stop the laptop going to sleep for 1 hour, 2 hours or until turned off, optionally with the
               lid closed too

Everything comes from the bar's own sources (``power.Power``, ``keep_awake.KeepAwake``), followed by signal: the flyout
opens with what is current, nothing is started to open it, and it changes while open (the charge, the time left).
"""

import time
from collections.abc import Callable
from pathlib import Path

from neodesk import keep_awake
from neodesk.bar import power
from neodesk.bar.flyouts.frame import Action, Anchor, Column, Item, Menu, MenuSpec, Section

NAME = "battery-menu"
TITLE = "Power"
SUPPLIES = Path("/sys/class/power_supply")
BATTERY = SUPPLIES / "BAT0"
PROFILES = [
    ("power-saver", "Power saver", "Longer battery life, slower"),
    ("balanced", "Balanced", "Everyday use"),
    ("performance", "Performance", "Fastest, uses more power"),
]
DURATIONS: list[tuple[int | None, str]] = [(3600, "For 1 hour"), (7200, "For 2 hours"), (None, "Until I turn it off")]
COLUMNS = [Column("name", name=True), Column("detail", dim=True), Column("status", dim=True)]
UPOWER_CHARGING, UPOWER_DISCHARGING, UPOWER_FULL = 1, 2, 4
MIN_DRAW_W = 0.05
FULL_PERCENT = 100
SECONDS_PER_MINUTE, MINUTES_PER_HOUR = 60, 60
MICRO = 1e12  # µV x µA in W


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def _int(path: Path) -> int | None:
    value = _read(path)
    return int(value) if value.lstrip("-").isdigit() else None


def _number(value: object) -> float:
    return float(value) if isinstance(value, int | float) and not isinstance(value, bool) else 0.0


def duration(seconds: float) -> str:
    """``seconds`` as "2 h 5 min" or "45 min"."""
    minutes = int(seconds // SECONDS_PER_MINUTE)
    if minutes >= MINUTES_PER_HOUR:
        return f"{minutes // MINUTES_PER_HOUR} h {minutes % MINUTES_PER_HOUR} min"
    return f"{minutes} min"


def sysfs_props(battery: Path = BATTERY, supplies: Path = SUPPLIES) -> dict[str, object]:
    """The same keys as UPower, from sysfs (used only when UPower is not available)."""
    plugged = supplies.is_dir() and any(
        _read(supply / "online") == "1" for supply in supplies.iterdir() if _read(supply / "type") == "Mains"
    )
    status = _read(battery / "status")
    state = {"Charging": UPOWER_CHARGING, "Discharging": UPOWER_DISCHARGING, "Full": UPOWER_FULL}.get(status, 0)
    props: dict[str, object] = {"Percentage": _int(battery / "capacity"), "State": state, "OnBattery": not plugged}
    volts, amps = _int(battery / "voltage_now"), _int(battery / "current_now")
    props["EnergyRate"] = volts * abs(amps) / MICRO if volts and amps else 0
    full = _int(battery / "charge_full") or _int(battery / "energy_full")
    design = _int(battery / "charge_full_design") or _int(battery / "energy_full_design")
    if full and design:
        props["Capacity"] = FULL_PERCENT * full / design
    cycles = _int(battery / "cycle_count")
    if cycles is not None:
        props["ChargeCycles"] = cycles
    return props


def battery_info(props: dict[str, object]) -> list[tuple[str, str]]:
    """(label, value) rows describing the battery, from UPower's properties (or ``sysfs_props``)."""
    capacity, state = props.get("Percentage"), props.get("State")
    if state == UPOWER_CHARGING:
        left = _number(props.get("TimeToFull"))
        status = "Charging" + (f", full in {duration(left)}" if left > 0 else "")
    elif state == UPOWER_DISCHARGING or props.get("OnBattery"):
        left = _number(props.get("TimeToEmpty"))
        status = "On battery" + (f", {duration(left)} left" if left > 0 else "")
    elif state == UPOWER_FULL:
        status = "Plugged in, fully charged"
    else:
        status = "Plugged in, not charging"
    # Whole percent rounded down, like the kernel's capacity file that Waybar shows (91.6 → 91, not 92).
    charge = f"{int(_number(capacity))}%" if isinstance(capacity, int | float) else "unknown"
    rows = [("Charge", charge), ("Status", status)]
    rate = _number(props.get("EnergyRate"))
    if rate > MIN_DRAW_W:
        rows.append(("Power draw", f"{rate:.1f} W"))
    health, cycles = _number(props.get("Capacity")), props.get("ChargeCycles")
    if health:
        cycles_text = f", {cycles} cycles" if isinstance(cycles, int) and cycles >= 0 else ""
        rows.append(("Health", f"{min(FULL_PERCENT, round(health))}% of original capacity{cycles_text}"))
    return rows


def _clock(epoch: float) -> str:
    return time.strftime("%-I:%M %p", time.localtime(epoch))


def build(source: power.Power, awake: keep_awake.KeepAwake) -> list[Section]:
    """The power modes and keep-awake options as they are now."""
    modes = Section("POWER MODE")
    if source.profile is None:
        modes.items.append(Item({"label": "Power modes unavailable (power-profiles-daemon is not running)"}))
    else:
        for key, label, detail in PROFILES:
            modes.items.append(
                Item(
                    {"name": label, "detail": detail, "status": ""},
                    _profile(source, key),
                    key == source.profile,
                    key=f"profile-{key}",
                )
            )
    state = awake.state
    keep = Section("KEEP AWAKE")
    keep.items.append(
        Item({"name": "Off", "detail": "Sleeps as usual", "status": ""}, awake.stop, state is None, key="awake-off")
    )
    for seconds, label in DURATIONS:
        active = state is not None and state.choice == seconds
        status = ""
        if active and state is not None and state.until:
            status = f"until {_clock(state.until)}"
        elif active:
            status = "on"
        keep.items.append(
            Item(
                {"name": label, "detail": "No sleep or idle lock", "status": status},
                _awake(awake, seconds),
                active,
                key=f"awake-{seconds}",
            )
        )
    lid = state.lid if state is not None else awake.lid_preference
    keep.items.append(
        Item(
            {"name": "Also with the lid closed", "detail": "Runs warm: not in a bag", "status": "on" if lid else "off"},
            awake.toggle_lid,
            lid,
            key="lid",
        )
    )
    return [modes, keep]


def _profile(source: power.Power, key: str) -> Action:
    return lambda: source.set_profile(key)


def _awake(awake: keep_awake.KeepAwake, seconds: int | None) -> Action:
    return lambda: awake.start(
        None if seconds is None else time.time() + seconds, lid=awake.lid_preference, choice=seconds
    )


def info_of(source: power.Power, sysfs: Callable[[], dict[str, object]] = sysfs_props) -> list[tuple[str, str]]:
    """The battery rows: from UPower, with its on-battery state, else from sysfs."""
    props = dict(source.battery)
    if props.get("Percentage") is None:
        props = sysfs()
    elif source.on_battery is not None:
        props["OnBattery"] = source.on_battery
    return battery_info(props)


class BatteryFlyout:
    """The power flyout, following the battery and keep awake while it is open."""

    def __init__(self, source: power.Power, awake: keep_awake.KeepAwake, anchor: Anchor | None) -> None:
        """The flyout for ``source`` and ``awake``, hanging from ``anchor``."""
        self.source, self.awake = source, awake
        spec = MenuSpec(
            TITLE, "", COLUMNS, build(source, awake), info=info_of(source), info_title="BATTERY", searchable=False
        )
        self.menu = Menu(NAME, anchor, spec)
        self.menu.flyout.on_close = self._closed

    def open(self) -> None:
        """Show it, and follow the battery and keep awake until it closes."""
        self.source.listeners.append(self._changed)
        self.awake.listeners.append(self._changed)
        self.menu.open()

    def _changed(self) -> None:
        self.menu.update(build(self.source, self.awake), info=info_of(self.source))

    def _closed(self, action: Action | None) -> None:
        for listeners in (self.source.listeners, self.awake.listeners):
            if self._changed in listeners:
                listeners.remove(self._changed)
        if action is not None:
            action()
