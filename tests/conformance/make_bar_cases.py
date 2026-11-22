"""Write the bar's conformance cases from the Python implementation (the reference while both exist).

What every bar item says (Waybar's formats, its battery arithmetic over sysfs readings, the tooltips' texts), where a
tooltip goes (GTK 3's placement), and the flyouts' pure helpers: the power flyout's battery rows and durations, the
clock flyout's zones, calendar, face and errors, the network flyout's bands and the sound item's percent. The native
bar must give the same for every case (crates/neodesk-bar/tests/bar_conformance.rs).
Run: .venv/bin/python tests/conformance/make_bar_cases.py
"""

import datetime as dt
import json
import random
from pathlib import Path

import gi

gi.require_version("Graphene", "1.0")
from gi.repository import Graphene  # noqa: E402

from neodesk.bar import audio, sources, text, tooltip  # noqa: E402
from neodesk.bar.flyouts import battery, clock, network  # noqa: E402

type Case = dict[str, object]

OUT = Path(__file__).with_name("bar_cases.json")
SEED = 20261122
RANDOM_CELLS = 400
RANDOM_PLACEMENTS = 300
STATUSES = ["Discharging", "Charging", "Full", "Not charging", "Unknown", "", "Plugged"]
CELL_FIELDS = (
    "current_now",
    "time_to_empty_now",
    "time_to_full_now",
    "voltage_now",
    "charge_full",
    "charge_full_design",
    "charge_now",
    "power_now",
    "energy_now",
    "energy_full",
    "energy_full_design",
    "capacity",
)
MAGNITUDES = {  # what the kernel reports, in its units (µA, µV, µAh, µW, µWh, s, %)
    "current_now": (0, 6_000_000),
    "time_to_empty_now": (0, 40_000),
    "time_to_full_now": (0, 40_000),
    "voltage_now": (0, 13_000_000),
    "charge_full": (0, 9_000_000),
    "charge_full_design": (0, 9_000_000),
    "charge_now": (0, 9_000_000),
    "power_now": (0, 60_000_000),
    "energy_now": (0, 100_000_000),
    "energy_full": (0, 100_000_000),
    "energy_full_design": (0, 100_000_000),
    "capacity": (0, 120),
}
ZONES = [
    "America/Los_Angeles",
    "America/New_York",
    "America/St_Johns",
    "Asia/Kolkata",
    "Asia/Kathmandu",
    "Australia/Lord_Howe",
    "Europe/Paris",
    "Europe/London",
    "Pacific/Chatham",
    "America/Sao_Paulo",
    "Africa/Casablanca",
    "UTC",
    "Etc/GMT+5",
    "Not/A_Zone",
]
INSTANTS = [0, 1_700_000_000, 1_710_054_000, 1_730_613_600, 1_782_000_000, 1_795_000_000]
TIMEDATECTL = [
    "Failed to set time zone: Invalid time zone",
    "Failed to set time: Automatic time synchronization is enabled",
    "  failed to set ntp: access denied  ",
    "",
    "   ",
    "Access denied",
    "Failed to ",
    "élan: Échec",
]


def battery_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    for _ in range(RANDOM_CELLS):
        cells = []
        for _ in range(rng.choice([1, 1, 1, 2, 3])):
            values: dict[str, object] = {"status": rng.choice(STATUSES)}
            for name in CELL_FIELDS:
                low, high = MAGNITUDES[name]
                values[name] = rng.choice([None, 0, rng.randint(low, high), rng.randint(low, high)])
            cells.append(values)
        adapter = rng.choice([None, {"online": True, "status": ""}, {"online": False, "status": ""}])
        if adapter is not None:
            adapter["status"] = rng.choice(["", "Discharging", "Charging", "Not charging"])
        state = sources.battery_state(
            [sources.Cell(**cell) for cell in cells],  # type: ignore[arg-type]
            sources.Adapter(**adapter) if adapter is not None else None,  # type: ignore[arg-type]
        )
        shown = (
            None if state is None else {"capacity": state.capacity, "power": state.power.value, "hours": state.hours}
        )
        cases.append({"cells": cells, "adapter": adapter, "state": shown})
    return cases


def text_cases(rng: random.Random) -> dict[str, list[Case]]:
    moments = [dt.datetime(2026, 11, 20, 9, 14), dt.datetime(2026, 1, 1, 0, 0), dt.datetime(2026, 7, 4, 12, 30)]  # noqa: DTZ001
    moments += [dt.datetime(2026, 1, 1) + dt.timedelta(minutes=rng.randint(0, 525_600)) for _ in range(40)]  # noqa: DTZ001
    devices = ["", "Randy's Headphones", "K380", "Ünïcödé 🎧"]
    bluetooth: list[Case] = [{"state": None, "text": text.bluetooth(None)}]
    for powered in (True, False):
        for device in devices:
            for level in (None, 0, 7, 100):
                adapter = text.BluetoothState(powered, device, level)
                bluetooth.append({"state": [powered, device, level], "text": text.bluetooth(adapter)})
    networks: list[Case] = []
    for link in text.Link:
        for essid in ("", "HomeNet", "Café ☕"):
            online = text.NetworkState(link, essid)
            networks.append(
                {
                    "link": link.value,
                    "essid": essid,
                    "text": text.network(online),
                    "tooltip": text.network_tooltip(online),
                }
            )
    volumes: list[Case] = [{"state": None, "text": text.volume(None)}]
    volumes += [
        {"state": [p, m], "text": text.volume(text.VolumeState(p, m))}
        for p in (0, 1, 55, 100, 153)
        for m in (True, False)
    ]
    outputs = [
        "",
        "Built-in Audio Analog Stereo",
        "a\nb\rc",
        "x" * 120,
        "line" + chr(0x2028) + "sep" + chr(0x2029) + "para\x85next\x0bv\x0cf",
    ]
    hours = [0.0, 0.5, 1.0, 1.999, -1.25, 2.75, 10.0, -0.01, 0.0166, 100.5, 3.3333333]
    hours += [round(rng.uniform(-12, 12), rng.randint(0, 6)) for _ in range(60)]
    batteries: list[Case] = [{"state": None, "text": text.battery(None), "tooltip": text.battery_tooltip(None)}]
    for power in text.Power:
        for capacity in (0, 7, 100):
            for remaining in (0.0, 1.5, -2.25):
                charge = text.BatteryState(capacity, power, remaining)
                batteries.append(
                    {
                        "state": [capacity, power.value, remaining],
                        "text": text.battery(charge),
                        "tooltip": text.battery_tooltip(charge),
                    }
                )
    return {
        "clock": [{"moment": m.isoformat(), "text": text.clock(m)} for m in moments],
        "bluetooth": bluetooth,
        "network": networks,
        "volume": volumes,
        "volume_tooltip": [{"output": o, "tooltip": text.volume_tooltip(o)} for o in outputs],
        "time_remaining": [{"hours": h, "text": text.time_remaining(h)} for h in hours],
        "battery": batteries,
    }


def placement_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    for _ in range(RANDOM_PLACEMENTS):
        widget = [rng.uniform(0, 1300), rng.choice([0.0, 0.5, 2.0]), rng.uniform(8, 200), rng.choice([30.0, 29.5])]
        pointer = widget[0] + rng.uniform(-20, widget[2] + 20)
        size = (rng.randint(20, 700), rng.randint(20, 300))
        bar = (rng.choice([1280, 1440, 2560, 800]), 30)
        padding = rng.choice([0, 4, 6])
        rect = Graphene.Rect().init(*widget)
        where = tooltip.placement(rect, pointer, size, bar, padding)
        cases.append(
            {
                "widget": widget,
                "pointer": pointer,
                "size": size,
                "bar": bar,
                "padding": padding,
                "at": [where.left, where.top],
            }
        )
    return cases


def typed(value: object) -> list[object]:
    """A UPower property as its D-Bus type and value."""
    if isinstance(value, bool):
        return ["b", value]
    if isinstance(value, int):
        return ["i", value]
    if isinstance(value, float):
        return ["d", value]
    return ["s", value]


def battery_info_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    for _ in range(200):
        props: dict[str, object] = {}
        for key, choices in (
            ("Percentage", [None, 0.0, 91.6, 100.0, 42.0, rng.uniform(0, 100), 55, True]),
            ("State", [None, 0, 1, 2, 4, 5, rng.randint(0, 6)]),
            ("OnBattery", [None, True, False]),
            ("TimeToFull", [None, 0, 1800, 7300, rng.randint(0, 40_000)]),
            ("TimeToEmpty", [None, 0, 59, 3600, rng.randint(0, 40_000)]),
            ("EnergyRate", [None, 0.0, 0.05, 0.1, 7.25, rng.uniform(0, 40)]),
            ("Capacity", [None, 0.0, 99.5, 100.4, 87.5, 120.0, rng.uniform(50, 110)]),
            ("ChargeCycles", [None, -1, 0, 2, 731]),
        ):
            value = rng.choice(choices)
            if value is not None:
                props[key] = value
        cases.append({"props": {k: typed(v) for k, v in props.items()}, "rows": battery.battery_info(props)})
    return cases


def clock_cases() -> dict[str, list[Case]]:
    zones: list[Case] = []
    for zone in ZONES:
        for instant in INSTANTS:
            moment = dt.datetime.fromtimestamp(instant, dt.UTC)
            zones.append({"zone": zone, "instant": instant, "offset": clock.zone_offset(zone, moment)})
    months: list[Case] = []
    for year, month in [(2026, m) for m in range(1, 13)] + [(2024, 2), (2000, 2), (1900, 2), (2027, 8)]:
        weeks = clock.month_weeks(year, month)
        months.append({"year": year, "month": month, "weeks": [[d.isoformat() for d in week] for week in weeks]})
    times = ((0, 0, 0), (9, 5, 7), (12, 0, 59), (13, 42, 7), (23, 59, 59))
    moments = [dt.datetime(2026, 11, 20, h, m, s) for h, m, s in times]  # noqa: DTZ001 - naive, as the flyout's
    days = [dt.date(2026, 11, 20), dt.date(2000, 2, 29), dt.date(1999, 12, 31), dt.date(2026, 1, 1)]
    hours = [" 1", " 9", "10", "12", "1", "11"]
    glyphs: list[Case] = []
    for hour in hours:
        layout, width = clock.glyph_layout(hour)
        glyphs.append({"hour": hour, "glyphs": [[kind, str(char), x] for kind, char, x in layout], "width": width})
    return {
        "zone_offset": zones,
        "zone_city": [{"zone": z, "city": clock.zone_city(z)} for z in ZONES],
        "month_weeks": months,
        "weekday_names": [{"names": clock.weekday_names()}],
        "clock_text": [{"moment": m.isoformat(), "text": list(clock.clock_text(m))} for m in moments],
        "long_date": [{"day": d.isoformat(), "text": clock.long_date(d)} for d in days],
        "timedatectl_error": [{"message": m, "text": clock.timedatectl_error(m)} for m in TIMEDATECTL],
        "glyph_layout": glyphs,
        "display_size": [{"size": list(clock.display_size())}],
    }


def main() -> None:
    rng = random.Random(SEED)  # noqa: S311 - reproducible cases, not secrets
    durations = [0, 59, 60, 61, 3599, 3600, 3660, 7325.9, 86_400, 123_456.7] + [
        rng.uniform(0, 200_000) for _ in range(40)
    ]
    volumes = [0.0, 0.005, 0.015, 0.4, 0.405, 0.995, 1.0, 1.5] + [rng.uniform(0, 1.5) for _ in range(80)]
    cases = {
        "battery_state": battery_cases(rng),
        "text": text_cases(rng),
        "placement": placement_cases(rng),
        "duration": [{"seconds": s, "text": battery.duration(s)} for s in durations],
        "battery_info": battery_info_cases(rng),
        "clock": clock_cases(),
        "band": [{"freq": f, "band": network.band(f)} for f in (0, 2412, 2484, 2499, 2500, 5180, 5925, 5955, 7115)],
        "percent_of": [{"volume": v, "percent": audio.percent_of(v)} for v in volumes],
    }
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
