"""Write the Settings system pages' conformance cases from the Python implementation (the reference while both exist).

The Display, Power, Lock & login, Notifications, Keyboard & touchpad and Date & time pages' logic: mode strings and
monitor fields (in the order the generated Lua writes them), the checks a monitor change goes through, night light
and hypridle files and the commands that apply them, systemd-style configuration reading, battery texts, faillock
and SDDM reading, mako's configuration blocks, keyboard layouts and the shortcut editor (with the Hyprland settings
Lua after each change), the manual time's instant in several time zones, and finger names. The native pages must
give the same for every case (crates/neodesk-shell/tests/settings_system_conformance.rs).

Run: PYTHONPATH=src:. .venv/bin/python tests/conformance/make_settings_system_cases.py
"""

import json
import os
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import asdict, replace
from datetime import datetime
from functools import partial
from pathlib import Path
from typing import Any

from neodesk import config, paths
from neodesk.compositor.base import Mode, Monitor
from neodesk.compositor.hyprland_settings import Store
from neodesk.settings import controls as c
from neodesk.settings.backends import datetime_backend as dtb
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import fingerprint as fp
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends import notifications as nt
from neodesk.settings.backends import power as pwr
from neodesk.settings.pages import datetime_page, lock, power
from neodesk.settings.pages import display as display_page
from neodesk.settings.pages import keyboard as keyboard_page

OUT = Path(__file__).with_name("settings_system_cases.json")
type Case = dict[str, Any]
type Pairs = list[list[Any]]

LST = (
    "! model\n  pc105  Generic\n\n! layout\n  us   English (US)\n  de   German\n  fr   French\n  gb\n"
    "  us   English (again)\n\n! variant\n  dvorak us: Dvorak\n\n! layout\n  it Italian\n"
)
USER_LUA = """hl.monitor({ output = "" })
hl.bind("SUPER + Return", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + R", hl.dsp.exec_cmd("papers"))  -- Reader
hl.bind("SUPER + left", hl.dsp.focus({ direction = "l" }))
hl.bind("SUPER + G", gba_overlay_toggle)
hl.bind("SUPER + E", hl.dsp.exec_cmd("notify-send \\"hi there\\""))
  hl.bind( "super+shift+q" , hl.dsp.exec_cmd( "a\\tb" ) )
hl.bind("ALT + x", hl.dsp.exec_cmd("it\\'s"))
-- hl.bind("SUPER + Z", hl.dsp.exec_cmd("commented"))
"""


def pairs(fields: dict[str, Any]) -> Pairs:
    return [[key, value] for key, value in fields.items()]


# Display -----------------------------------------------------------------------------------------------------------


def monitor_json(m: Monitor) -> Case:
    return {
        "name": m.name,
        "description": m.description,
        "mode": [m.mode.width, m.mode.height, m.mode.refresh_hz],
        "modes": [[x.width, x.height, x.refresh_hz] for x in m.available_modes],
        "x": m.x,
        "y": m.y,
        "scale": m.scale,
        "transform": m.transform,
        "focused": m.focused,
        "enabled": m.enabled,
        "vrr": m.vrr,
        "mirror": m.mirror_of,
    }


FAST, SLOW, SMALL = Mode(2560, 1600, 120.0), Mode(2560, 1600, 59.951), Mode(1280, 800, 60.0)
WIDE = Mode(3440, 1440, 143.856)


def screen(name: str, x: int = 0, **changes: Any) -> Monitor:  # noqa: ANN401 - Monitor's fields
    base = Monitor(
        name, f"{name} panel", SLOW, (FAST, SLOW, SMALL, Mode(1280, 800, 59.9)), x, 0, 2.0, 0, False, True, False, None
    )
    return replace(base, **changes)


MONITORS = [
    screen("eDP-1"),
    screen("HDMI-A-1", 1280, description="", mode=WIDE, available_modes=(WIDE, Mode(1920, 1080, 60.0)), vrr=True),
    screen("DP-2", -1920, enabled=False),
    screen("DP-3", 0, y=800, mirror_of="eDP-1", transform=1, scale=1.25),
    screen("DP-4", mirror_of="", available_modes=()),
    screen("DP-5", mode=Mode(1920, 1080, 60.0), available_modes=(Mode(1920, 1080, 60.0), Mode(1080, 1920, 30.0))),
]


def mode_texts() -> list[Case]:
    values = [(2560, 1600, 60.0), (1920, 1080, 59.94), (3440, 1440, 143.856), (800, 600, 0.125), (800, 600, 0.135)]
    values += [(1, 1, 2.675), (1, 1, 59.995), (1, 1, 59.9949999), (1, 1, 0.0), (7680, 4320, 239.76)]
    return [{"width": w, "height": h, "hz": hz, "text": dsp.mode_text(w, h, hz)} for w, h, hz in values]


def xdg_in(root: Path) -> paths.XdgDirs:
    home = root / "home"
    home.mkdir(parents=True, exist_ok=True)
    return paths.resolve({"HOME": str(home), "XDG_RUNTIME_DIR": str(root / "run")})


def hypr_store(root: Path, applied: list[str], reloads: list[int] | None = None) -> Store:
    xdg = xdg_in(root)
    (xdg.config_home / "hypr").mkdir(parents=True, exist_ok=True)
    (xdg.config_home / "hypr" / "hyprland.lua").write_text(USER_LUA, encoding="utf-8")
    return Store(xdg, applied.append, (lambda: reloads.append(1)) if reloads is not None else (lambda: None))


def change_cases() -> list[Case]:
    two = [screen("eDP-1"), screen("HDMI-A-1", 1280, mirror_of="eDP-1")]
    lone = [screen("eDP-1"), screen("HDMI-A-1", 1280, enabled=False)]
    rotated = [screen("eDP-1", transform=3, vrr=True), screen("DP-1", 2560)]
    scenarios: list[tuple[list[Monitor], str, dict[str, Any]]] = [
        (two, "eDP-1", {"mode": "2560x1600@120.00"}),
        (two, "eDP-1", {"mode": "800x600@60.00"}),
        (two, "eDP-1", {"mode": 5}),
        (two, "eDP-1", {"scale": 1.1}),
        (two, "eDP-1", {"scale": 1.5}),
        (two, "eDP-1", {"scale": 2}),
        (two, "eDP-1", {"scale": True}),
        (two, "eDP-1", {"scale": "2"}),
        (two, "eDP-1", {"transform": 4}),
        (two, "eDP-1", {"transform": 2}),
        (two, "eDP-1", {"transform": 1.0}),
        (two, "eDP-1", {"transform": "1"}),
        (two, "eDP-1", {"mirror": "eDP-1"}),
        (two, "eDP-1", {"mirror": "HDMI-A-1"}),
        (two, "eDP-1", {"mirror": "DP-9"}),
        (two, "HDMI-A-1", {"mirror": ""}),
        (two, "HDMI-A-1", {"position": "-1280x0"}),
        (two, "DP-9", {"scale": 1.0}),
        (two, "eDP-1", {"disabled": True}),
        (two, "eDP-1", {"vrr": 1}),
        (two, "eDP-1", {"position": "0x0", "mode": "1280x800@60.00", "zz": 1}),
        (lone, "eDP-1", {"disabled": True}),
        (lone, "HDMI-A-1", {"scale": 1.0}),
        (lone, "HDMI-A-1", {}),
        (lone, "HDMI-A-1", {"position": "2560x0"}),
        (rotated, "eDP-1", {"vrr": 0}),
        (rotated, "DP-1", {"disabled": True}),
        (rotated, "eDP-1", {"scale": 1.25, "mirror": "DP-1"}),
    ]
    cases = []
    for monitors, name, changes in scenarios:
        with tempfile.TemporaryDirectory() as scratch:
            applied: list[str] = []
            store = hypr_store(Path(scratch), applied)
            calls: list[tuple[str, dict[str, Any]]] = []

            def apply(output: str, fields: Any, store: Store = store, calls: list[Any] = calls) -> None:  # noqa: ANN401
                calls.append((output, dict(fields)))
                store.set_monitor(output, fields)

            display = dsp.Display(partial(list, monitors), apply)
            case: Case = {"monitors": [monitor_json(m) for m in monitors], "name": name, "changes": pairs(changes)}
            try:
                change = display.change(name, **changes)
            except c.SettingError as err:
                case |= {"error": str(err), "applied": None, "previous": None, "lua": None}
            else:
                case |= {
                    "error": None,
                    "applied": [calls[-1][0], pairs(calls[-1][1])],
                    "previous": pairs(change.previous),
                    "eval": applied[-1],
                    "lua": store.lua_path.read_text(encoding="utf-8"),
                }
                display.revert(change)
                case["reverted"] = [calls[-1][0], pairs(calls[-1][1])]
                case["reverted_lua"] = store.lua_path.read_text(encoding="utf-8")
            cases.append(case)
    return cases


def night(light: dsp.NightLight) -> Case:
    return asdict(light)


SUNSET_TEXTS = [
    "",
    "# mine\n",
    "profile {\n    time = 22:00\n}\n",
    (
        "# neodesk: on\nprofile {\n    time = 06:45\n    identity = true\n}\nprofile {\n    time = 21:30\n"
        "    temperature = 3500\n}\n"
    ),
    "time=05:00\ntime = 23:59 extra\ntime = third\ntemperature = 0042\n",
    "temperature = warm\n# neodesk: off\n",
    "time =\n  07:15\n",
]


def sunset_cases() -> Case:
    read_cases = []
    for text in SUNSET_TEXTS:
        with tempfile.TemporaryDirectory() as scratch:
            sunset = dsp.Sunset(Path(scratch), lambda _a: "")
            sunset.path.parent.mkdir()
            sunset.path.write_text(text, encoding="utf-8")
            read_cases.append({"text": text, "light": night(sunset.read())})
    lights = [
        dsp.NightLight(True, 3500, "21:30", "06:45"),
        dsp.NightLight(False, 1500, "0:00", "23:59"),
        dsp.NightLight(True, 6500, "9:05", "19:59"),
        dsp.NightLight(True, 1499, "21:00", "07:00"),
        dsp.NightLight(True, 6501, "21:00", "07:00"),
        dsp.NightLight(True, 4000, "24:00", "07:00"),
        dsp.NightLight(True, 4000, "21:00", "7:60"),
        dsp.NightLight(True, 4000, "21:00", "07:00 "),
        dsp.NightLight(True, 4000, "", "07:00"),
        dsp.NightLight(True, 4000, "2:3", "07:00"),
    ]
    write_cases = []
    for existing in (None, "# mine\n", "# Written by NeoDesk long ago\n"):
        with tempfile.TemporaryDirectory() as scratch:
            commands: list[list[str]] = []

            def run(args: Sequence[str], commands: list[list[str]] = commands) -> str:
                commands.append(list(args))
                return ""

            sunset = dsp.Sunset(Path(scratch), run)
            if existing is not None:
                sunset.path.parent.mkdir()
                sunset.path.write_text(existing, encoding="utf-8")
            backup = sunset.path.with_name(sunset.path.name + dsp.SUNSET_BACKUP)
            steps = []
            for light in lights:
                commands.clear()
                try:
                    sunset.write(light)
                    error = None
                except c.SettingError as err:
                    error = str(err)
                steps.append(
                    {
                        "light": night(light),
                        "error": error,
                        "file": sunset.path.read_text(encoding="utf-8") if sunset.path.exists() else None,
                        "backup": backup.read_text(encoding="utf-8") if backup.exists() else None,
                        "commands": list(commands),
                    }
                )
            write_cases.append({"existing": existing, "steps": steps})
    return {"read": read_cases, "write": write_cases}


def choice_cases() -> list[Case]:
    return [
        {
            "monitor": monitor_json(m),
            "fields": pairs(dsp.fields_of(m)),
            "resolutions": [list(o) for o in display_page.resolutions(m)],
            "resolution": display_page.resolution(m),
            "rates": [list(o) for o in display_page.rates(m)],
        }
        for m in MONITORS
    ]


# Idle --------------------------------------------------------------------------------------------------------------

IDLE_SETTINGS = [
    idl.IdleSettings(),
    idl.IdleSettings(5, 10, 30, lock_on_suspend=True),
    idl.IdleSettings(0, 0, 0, lock_on_suspend=False),
    idl.IdleSettings(720, 1, 0, lock_on_suspend=False),
    idl.IdleSettings(0, 0, 120, lock_on_suspend=True),
]
IDLE_TEXTS = [
    "",
    "general {\n    lock_cmd = mine\n}\n",
    (
        "general {\n    before_sleep_cmd = loginctl lock-session\n}\n"
        "listener {\n    timeout = 150\n    on-timeout = brightnessctl -s set 10\n}\n"
        "listener {\n    timeout = 300\n    on-timeout = loginctl lock-session\n}\n"
        "listener {\n    timeout = 330\n    on-timeout = hyprctl dispatch dpms off\n}\n"
        "listener {\n    timeout = 1800\n    on-timeout = systemctl suspend\n}\n"
    ),
    "listener{timeout=29\non-timeout=lock}\nlistener {\n timeout = 30\n on-timeout = lock again\n}\n",
    "listener {\n    timeout = 90\n    on-timeout = dpms\n}\nlistener {\n    timeout = 150\n    on-timeout = dpms\n}\n",
    "listener {\n    on-timeout = systemctl suspend\n    timeout = 45\n}\n",
    "listener {\n    timeout = 600\n}\nlistener {\n    on-timeout = suspend\n}\n",
    "listener {\n    on-timeout = 120\n    timeout = x\n}\nlock-session\n",
    "before_sleep_cmd = x\n",
    "listener {\n    timeout = 0\n    on-timeout = loginctl lock-session\n}\n",
    f"{idl.MARKER}{{}}\n",
    f'{idl.MARKER}{{"lock_minutes": 3, "sleep_minutes": 60}}\n',
    f'{idl.MARKER}{{"lock_minutes": 3, "lock_minutes": 4}}\n',
    (
        f'{idl.MARKER}{{"lock_minutes": "5"}}\n'
        "listener {\n    timeout = 120\n    on-timeout = loginctl lock-session\n}\n"
    ),
    f'{idl.MARKER}{{"lock_minutes": 5.0}}\n',
    f'{idl.MARKER}{{"screen_off_minutes": -1}}\n',
    f'{idl.MARKER}{{"lock_on_suspend": null}}\n',
    f'{idl.MARKER}{{"other": 1}}\n',
    f"{idl.MARKER}[1]\n",
    f"{idl.MARKER}{{broken\n",
    f"  {idl.MARKER}{{}}\n",
    f'# first\n{idl.MARKER}{{"lock_minutes": 720}}\n{idl.MARKER}{{}}\n',
]


def idle_json(settings: idl.IdleSettings) -> Case:
    return asdict(settings)


def idle_cases() -> Case:
    reads = []
    for text in [None, *IDLE_TEXTS]:
        with tempfile.TemporaryDirectory() as scratch:
            idle = idl.Idle(Path(scratch), lambda _a: "")
            if text is not None:
                idle.path.parent.mkdir()
                idle.path.write_text(text, encoding="utf-8")
            reads.append({"file": text, "settings": idle_json(idle.read())})
    writes = []
    for existing in (None, "general {\n    lock_cmd = mine\n}\n", idl.render(idl.IdleSettings())):
        for pkill_fails in (False, True):
            with tempfile.TemporaryDirectory() as scratch:
                commands: list[list[str]] = []

                def run(args: Sequence[str], commands: list[list[str]] = commands, *, fail: bool = pkill_fails) -> str:
                    commands.append(list(args))
                    if fail and args[0] == "pkill":
                        msg = "pkill failed"
                        raise c.SettingError(msg)
                    return ""

                idle = idl.Idle(Path(scratch), run)
                if existing is not None:
                    idle.path.parent.mkdir()
                    idle.path.write_text(existing, encoding="utf-8")
                backup = idle.path.with_name(idle.path.name + idl.BACKUP_SUFFIX)
                steps = []
                for settings in [
                    *IDLE_SETTINGS,
                    idl.IdleSettings(lock_minutes=721),
                    idl.IdleSettings(sleep_minutes=-1),
                ]:
                    commands.clear()
                    try:
                        idle.write(settings)
                        error = None
                    except c.SettingError as err:
                        error = str(err)
                    steps.append(
                        {
                            "settings": idle_json(settings),
                            "error": error,
                            "file": idle.path.read_text(encoding="utf-8") if idle.path.exists() else None,
                            "backup": backup.read_text(encoding="utf-8") if backup.exists() else None,
                            "commands": list(commands),
                            "read": idle_json(idle.read()),
                        }
                    )
                writes.append({"existing": existing, "pkill_fails": pkill_fails, "steps": steps})
    return {
        "render": [{"settings": idle_json(s), "text": idl.render(s)} for s in IDLE_SETTINGS],
        "parse": [{"text": t, "settings": idle_json(idl.parse(t))} for t in IDLE_TEXTS],
        "read": reads,
        "write": writes,
    }


# Power -------------------------------------------------------------------------------------------------------------

EFFECTIVE_TREES: list[tuple[list[Case], list[str]]] = [
    (
        [
            {"path": "lib.d", "dir": {"10-vendor.conf": "[Login]\nHandleLidSwitch=ignore\nHandlePowerKey=reboot\n"}},
            {"path": "logind.conf", "text": "[Login]\nHandleLidSwitch=lock\n#HandlePowerKey=reboot\n"},
            {
                "path": "conf.d",
                "dir": {
                    "50-a.conf": "[Login]\nHandleLidSwitch=hibernate\n",
                    "90-b.conf": "[Login]\n  ; HandleLidSwitch=poweroff\nHandlePowerKey = ignore \n",
                    ".hidden.conf": "HandleLidSwitch=hidden\n",
                    "notes.txt": "HandleLidSwitch=txt\n",
                    "60-broken.conf": None,
                    "70-empty.conf": "HandleSuspendKey=\n",
                },
            },
        ],
        ["HandleLidSwitch", "HandlePowerKey", "HandleSuspendKey", "HandleLidSwitchExternalPower", "Login"],
    ),
    (
        [
            {"path": "missing.conf"},
            {"path": "timesyncd.conf", "text": "[Time]\n#NTP=\nNTP=a.example b.example\nNTP==x\n NTP = c\n"},
        ],
        ["NTP", "FallbackNTP", " NTP"],
    ),
    (
        [{"path": "UPower.conf", "text": "CriticalPowerAction=PowerOff\r\nCriticalPowerAction = Hibernate\x0bX=1\n"}],
        ["CriticalPowerAction", "X"],
    ),
]


def build_tree(root: Path, entries: list[Case]) -> list[Path]:
    files = []
    for entry in entries:
        path = root / entry["path"]
        if "dir" in entry:
            path.mkdir()
            for name, text in entry["dir"].items():
                if text is None:
                    (path / name).write_bytes(b"HandleLidSwitch=\xff\n")
                else:
                    (path / name).write_text(text, encoding="utf-8")
        elif "text" in entry:
            path.write_text(entry["text"], encoding="utf-8")
        files.append(path)
    return files


def effective_cases() -> list[Case]:
    cases = []
    for entries, keys in EFFECTIVE_TREES:
        with tempfile.TemporaryDirectory() as scratch:
            files = build_tree(Path(scratch), entries)
            cases.append({"entries": entries, "values": [[key, pwr.effective(files, key)] for key in keys]})
    return cases


class Battery:
    def __init__(self, battery: pwr.Battery | None) -> None:
        self.found = battery

    def battery(self) -> pwr.Battery | None:
        return self.found


def battery_cases() -> list[Case]:
    batteries = [
        None,
        pwr.Battery(64.0, "On battery", 135, 91.0),
        pwr.Battery(100.0, "Fully charged", None, None),
        pwr.Battery(5.0, "Charging", 59, 100.0),
        pwr.Battery(0.0, "Unknown", 0, 1234567.0),
        pwr.Battery(42.0, "Empty", 60, 0.5),
        pwr.Battery(3.0, "Not charging", 1501, 87.0),
    ]
    cases = []
    for battery in batteries:
        page = power.PowerPage(Battery(battery), None)  # type: ignore[arg-type]
        cases.append(
            {
                "battery": asdict(battery) if battery else None,
                "text": page.battery_text(),
                "health": page.health_text(),
            }
        )
    return cases


def labels_cases() -> Case:
    currents = ["suspend", "", "custom-thing", "Suspend", "HybridSleep", "Auto"]
    return {
        "minute_options": [list(o) for o in power.minute_options()],
        "with_current": [
            {"labels": name, "current": current, "options": [list(o) for o in power.with_current(labels, current)]}
            for name, labels in (("action", power.ACTION_LABELS), ("critical", power.CRITICAL_LABELS))
            for current in currents
        ],
    }


# Lock & login ------------------------------------------------------------------------------------------------------

FAILLOCK_TEXTS = [
    None,
    "",
    "deny = 5\n# unlock_time = 1\nunlock_time = 300\n",
    "deny=007\nunlock_time=0\n",
    "  # deny = 1\ndeny = x\nunlock_time = -5\ndeny =\n",
    "deny = 4 # four\nsilent\nunlock_time = 60\nunlock_time = 120\n",
    "even_deny_root\n deny = 9 \n",
]


def lock_cases() -> Case:
    faillock = []
    for text in FAILLOCK_TEXTS:
        with tempfile.TemporaryDirectory() as scratch:
            conf = Path(scratch) / "faillock.conf"
            if text is not None:
                conf.write_text(text, encoding="utf-8")
            deny, unlock = lock.faillock_values(conf)
            faillock.append({"text": text, "values": [str(deny), str(unlock)]})
    return {
        "faillock": faillock,
        "lockout_label": [
            {"seconds": s, "label": lock.lockout_label(s)} for s in (0, 1, 59, 60, 61, 119, 120, 300, 1800, 7200)
        ],
        "attempts_label": [{"count": n, "label": lock.attempts_label(n)} for n in (0, 1, 3, 10)],
        "finger_name": [
            {"finger": f, "name": fp.finger_name(f)}
            for f in [*fp.FINGERS, "", "x", "ǆemo-finger", "ßharp-x", "RIGHT-THUMB", "ﬁnger", "1-a"]
        ],
    }


# Notifications -----------------------------------------------------------------------------------------------------

MAKO = "font=Inter 11\nanchor=bottom-left\ndefault-timeout=6000\n\n[urgency=critical]\ndefault-timeout=0\n"
MAKO_TEXTS = [
    "",
    MAKO,
    "anchor=top-left",
    "  [mode=x]\nanchor=never\n",
    "max-history = 0010 \ndefault-timeout=999\nanchor =\n",
    "default-timeout=12345678901234567890123\nmax-history=-1\n",
    "a\r\nanchor=crlf\r\n[x]\r\n",
    nt.with_blocks(MAKO, config.NotificationsConfig("top-center", 10, 20, ("Spotify", "Firefox"))),
    "# >>> NeoDesk notifications (global)\nanchor=x\n# <<< NeoDesk notifications (apps)\nrest\n",
    "x\n# >>> NeoDesk notifications (apps)\n[mode=do-not-disturb]\n# <<< NeoDesk notifications (apps)",
]
NOTIFICATION_SETTINGS = [
    config.NotificationsConfig(),
    config.NotificationsConfig("top-center", 10, 20, ("Spotify",)),
    config.NotificationsConfig("bottom-left", 0, 0, ("a", "b c")),
    config.NotificationsConfig("", -1, 500, ()),
]
APP_NAMES = ["Spotify", "", "x" * 100, "x" * 101, 'evil"]\ninvisible=0', "a]b", 'a"b', "a\nb", "é ünï", "a\tb"]


def notifications_json(settings: config.NotificationsConfig) -> Case:
    return {**asdict(settings), "muted": list(settings.muted)}


def notification_cases() -> Case:
    apply = []
    for app in APP_NAMES:
        with tempfile.TemporaryDirectory() as scratch:
            mako = nt.Notifications(Path(scratch) / "config", Path(scratch) / "template", lambda: None, lambda _a: "")
            try:
                mako.apply(config.NotificationsConfig(muted=(app,)))
                error = None
            except c.SettingError as err:
                error = str(err)
            apply.append({"app": app, "error": error})
    outputs = [
        "",
        "[]",
        json.dumps([{"app_name": "kitty", "summary": "Done"}, {"app_name": None, "summary": None}, "junk"]),
        json.dumps([{"app_name": 5, "summary": True}, {"app_name": "", "summary": ["a"]}, {}]),
        json.dumps([{"app_name": {"a": 1}, "summary": 0.5}]),
        "5",
        "null",
        '{"app_name": "x"}',
        "not json",
    ]
    notes = []
    for output in outputs:

        def answer(_args: Sequence[str], printed: str = output) -> str:
            return printed

        mako = nt.Notifications(Path("/nonexistent"), Path("/nonexistent"), lambda: None, answer)
        notes.append({"output": output, "notes": [asdict(n) for n in mako.history()]})
    readings = []
    for text in MAKO_TEXTS:
        with tempfile.TemporaryDirectory() as scratch:
            conf = Path(scratch) / "config"
            conf.write_text(text, encoding="utf-8")
            mako = nt.Notifications(conf, Path(scratch) / "template", lambda: None, lambda _a: "")
            readings.append(
                {
                    "text": text,
                    "position": mako.position(),
                    "timeout": str(mako.timeout_seconds()),
                    "history": str(mako.history_size()),
                    "effective": [[k, nt.effective(text, k)] for k in ("anchor", "default-timeout", "font", "x")],
                }
            )
    return {
        "render_blocks": [
            {"settings": notifications_json(s), "blocks": list(nt.render_blocks(s))} for s in NOTIFICATION_SETTINGS
        ],
        "with_blocks": [
            {"text": t, "settings": notifications_json(s), "result": nt.with_blocks(t, s)}
            for t in MAKO_TEXTS
            for s in NOTIFICATION_SETTINGS[:3]
        ],
        "readings": readings,
        "apply": apply,
        "notes": notes,
    }


# Keyboard ----------------------------------------------------------------------------------------------------------

KEYS = [
    "SUPER + T",
    "super+shift+t",
    " SUPER + Return ",
    "SUPER +",
    "SUPER + T; rm",
    "CTRL + ALT + Delete",
    "MOD4 + ß",
    "mod6 + x",
    "control+a",
    "a",
    "x" * 24,
    "x" * 25,
    "SUPER+SHIFT",
    "",
    "SUPER + + T",
    "Super  +  \u017f",  # the long s, which Python's case-blind match takes as s
    "SUPER\t+\tK",
    "SUPER + é",
]


def shortcut_json(s: kb.Shortcut) -> Case:
    return asdict(s)


class Steps:
    """Runs keyboard operations on a real store and records what each one did."""

    def __init__(self, root: Path, running: dict[str, Any]) -> None:
        self.applied: list[str] = []
        self.reloads: list[int] = []
        self.store = hypr_store(root, self.applied, self.reloads)
        (root / "evdev.lst").write_text(LST, encoding="utf-8")
        self.keyboard = kb.Keyboard(self.store, running.get, self.store.hyprland_lua, root / "evdev.lst")
        self.page = keyboard_page.KeyboardPage(self.keyboard, None)  # type: ignore[arg-type]
        self.steps: list[Case] = []

    def run(self, op: str, args: list[Any], action: Callable[..., object], *call: Any, **named: Any) -> None:  # noqa: ANN401 - each step's own arguments
        before = len(self.applied)
        try:
            result = action(*call, **named)
            error = None
        except c.SettingError as err:
            result, error = None, str(err)
        lua = self.store.lua_path.read_text(encoding="utf-8") if self.store.lua_path.exists() else None
        self.steps.append(
            {
                "op": op,
                "args": args,
                "result": result if isinstance(result, str) else None,
                "error": error,
                "applied": self.applied[before:],
                "reloads": len(self.reloads),
                "lua": lua,
                "layouts": self.keyboard.current_layouts(),
                "options": self.keyboard.xkb_options(),
                "swipe": self.keyboard.workspace_swipe(),
                "shortcuts": [shortcut_json(s) for s in self.keyboard.shortcuts()],
                "changed": self.keyboard.changed(),
            }
        )


def shortcut_steps(steps: Steps) -> None:
    k = steps.keyboard
    for keys, command, replacing in [
        ("super + r", "evince", "SUPER + R"),
        ("super+shift+b", " firefox ", None),
        ("SUPER + L", "papers", "SUPER + R"),
        ("SUPER + +", "x", None),
        ("SUPER + T", "  ", None),
        ("SUPER + T", "a\nb", None),
        ("SUPER + T", "x", "bad keys;"),
        ("SUPER + Return", "foot", ""),
        ("SUPER + E", "notify-send \"bye\" 'x'", "SUPER + E"),
    ]:
        steps.run("set_shortcut", [keys, command, replacing], k.set_shortcut, keys, command, replacing)
    for keys in ("SUPER + G", "SUPER + SHIFT + B", "NOTHING"):
        steps.run("remove_shortcut", [keys], k.remove_shortcut, keys)
    for keys in ("SUPER + R", "SUPER + G", "NOTHING"):
        steps.run("reset_shortcut", [keys], k.reset_shortcut, keys)
    for text in ("SUPER + B = firefox", "SUPER + B firefox", "bad;keys = x", "SUPER + K =", "= x"):
        steps.run("add_shortcut", [text], steps.page.add_shortcut, text)


NUMBER_STEPS: list[tuple[tuple[str, str], float]] = [
    (("input", "repeat_delay"), 300),
    (("input", "repeat_delay"), 99),
    (("input", "repeat_delay"), 1000),
    (("input", "repeat_delay"), 1001),
    (("input", "repeat_rate"), 5),
    (("input", "repeat_rate"), 45),
    (("input", "sensitivity"), -1.0),
    (("input", "sensitivity"), 0.3),
    (("input", "sensitivity"), 1.5),
    (("input", "sensitivity"), -0.0),
]
GROUP_STEPS = [
    ("caps", "caps:escape"),
    ("compose", "compose:ralt"),
    ("caps", "ctrl:nocaps"),
    ("compose", ""),
    ("caps", "compose:ralt"),
    ("switch", "grp:bogus"),
    ("switch", "grp:alt_shift_toggle"),
    ("switch", "grp:win_space_toggle"),
]


def option_steps(steps: Steps) -> None:
    k, p = steps.keyboard, steps.page
    for path, value in NUMBER_STEPS:
        steps.run("set_number", [list(path), value], k.set_number, *path, value=value)
    for codes in (["de", "us"], [], ["xx"], ["us", "de", "fr", "it", "gb"], ["xx", "yy", "us"], ["gb"], ["us"]):
        steps.run("set_layouts", [codes], k.set_layouts, codes)
    for code in ("fr", "fr", ""):
        steps.run("add_layout", [code], p.add_layout, code)
    steps.run("set_first_layout", ["de"], p.set_first_layout, "de")
    for name, option in GROUP_STEPS:
        steps.run("set_group", [name, option], k.set_group, name, option)
    for on in (True, True, False):
        steps.run("set_workspace_swipe", [on], k.set_workspace_swipe, on)
    for profile in ("flat", "custom", ""):
        steps.run("set_accel_profile", [profile], k.set_accel_profile, profile)
    for switch, on in (("natural_scroll", True), ("tap_to_click", False)):
        steps.run("set", [["input", "touchpad", switch], on], k.set, "input", "touchpad", switch, value=on)


def keyboard_cases() -> Case:
    checks = []
    for keys in KEYS:
        try:
            checks.append({"keys": keys, "result": kb.check_keys(keys), "error": None})
        except c.SettingError as err:
            checks.append({"keys": keys, "result": None, "error": str(err)})
    lst_cases = []
    for text in (None, LST, "", "! layout\nus\n  \n  xx  Name  with  spaces  \n! layoutx\n  no no\n"):
        with tempfile.TemporaryDirectory() as scratch:
            lst = Path(scratch) / "evdev.lst"
            if text is not None:
                lst.write_text(text, encoding="utf-8")
            lst_cases.append({"lst": text, "layouts": [list(x) for x in kb.layouts(lst)]})
    scenarios = []
    for running in (
        {"input:kb_layout": "us", "input:repeat_delay": 600, "input:kb_options": "ctrl:swapcaps"},
        {"input:kb_layout": "", "input:kb_options": 5, "input:accel_profile": "flat"},
        {"input:kb_layout": ",", "input:kb_options": ",,caps:escape,,"},
    ):
        with tempfile.TemporaryDirectory() as scratch:
            steps = Steps(Path(scratch), running)
            initial = {
                "layouts": steps.keyboard.current_layouts(),
                "options": steps.keyboard.xkb_options(),
                "groups": [steps.keyboard.group(n) for n in ("caps", "compose", "switch")],
                "layout_options": [list(o) for o in steps.page.layout_options()],
                "numbers": [
                    steps.page.number("input", "repeat_delay", default=600),
                    steps.page.number("input", "sensitivity", default=0),
                ],
            }
            shortcut_steps(steps)
            option_steps(steps)
            scenarios.append({"running": running, "initial": initial, "steps": steps.steps})
    parse_new = []
    for text in ("SUPER + B = firefox", "SUPER + B firefox", " a = b = c ", "=", "keys=\n"):
        try:
            parse_new.append({"text": text, "result": list(keyboard_page.parse_new(text)), "error": None})
        except c.SettingError as err:
            parse_new.append({"text": text, "result": None, "error": str(err)})
    return {
        "lst": LST,
        "user_lua": USER_LUA,
        "check_keys": checks,
        "layouts": lst_cases,
        "user_shortcuts": {"text": USER_LUA, "shortcuts": [shortcut_json(s) for s in kb.user_shortcuts(USER_LUA)]},
        "scenarios": scenarios,
        "parse_new": parse_new,
    }


# Date & time -------------------------------------------------------------------------------------------------------

ZONES = [
    "UTC",
    "America/New_York",
    "Asia/Kolkata",
    "Australia/Lord_Howe",
    "Europe/Dublin",
    "Pacific/Apia",
    "Antarctica/Troll",
    "America/Sao_Paulo",
    "Africa/Casablanca",
    "EST5EDT,M3.2.0,M11.1.0",
    "<+0530>-5:30",
]
MANUAL_TEXTS = [
    "2026-12-31 21:30",
    " 2026-12-31 21:30 ",
    "2026-1-5 9:3",
    "2026-1- 5 9:30",
    "2026-12-31  21:30",
    "2026-12-31\t21:30",
    "2026-12-31 21:300",
    "2026-02-29 10:00",
    "2028-02-29 10:00",
    "2026-02-30 10:00",
    "2026-13-01 10:00",
    "0000-01-01 00:00",
    "0001-01-01 00:00",
    "0001-01-02 00:00",
    "9999-12-30 23:59",
    "9999-12-31 23:59",
    "1900-01-01 00:00",
    "1970-01-01 00:00",
    "2026-03-08 02:30",
    "2026-11-01 01:30",
    "2026-03-29 01:30",
    "2026-10-25 01:30",
    "2026-04-05 01:45",
    "2026-10-04 02:15",
    "2011-12-30 12:00",
    "2050-06-15 12:00",
    "2088-03-21 03:30",
    "3000-07-01 12:00",
    "1847-06-01 12:00",
    "2026-12-31 24:00",
    "tomorrow",
    "",
    "2026-12-31",
    "2026-12-31 21:30:00",
]


class FakeClock:
    def __init__(self) -> None:
        self.set_at: list[datetime] = []

    def set_time(self, when: datetime) -> None:
        self.set_at.append(when)


def manual_cases() -> list[Case]:
    cases = []
    saved = os.environ.get("TZ")
    try:
        for zone in ZONES:
            os.environ["TZ"] = zone
            time.tzset()
            for text in MANUAL_TEXTS:
                clock = FakeClock()
                page = datetime_page.DateTimePage(clock)  # type: ignore[arg-type]
                try:
                    page.set_manual(text)
                    usec, error = round(clock.set_at[0].timestamp() * dtb.US_PER_S), None
                except c.SettingError as err:
                    usec, error = None, str(err)
                cases.append({"zone": zone, "text": text, "usec": usec, "error": error})
    finally:
        if saved is None:
            os.environ.pop("TZ", None)
        else:
            os.environ["TZ"] = saved
        time.tzset()
    return cases


LOCALE_OUTPUTS = [
    ('d_fmt="%m/%d/%Y"\nfirst_weekday=1\n', "", 0),
    ('d_fmt="%d.%m.%Y"\nfirst_weekday=2\n', "", 0),
    ('d_fmt="%Y年%m月%d日"\n', "", 0),
    ('d_fmt="%-d/%-m/%y"\nfirst_weekday=7\n', "", 0),
    ('d_fmt="%e %b %Y"\nfirst_weekday=0\n', "", 0),
    ('d_fmt="%Y-%m-%d %%"\nfirst_weekday=9\n', "", 0),
    ('d_fmt="%d/%m/%Y%z%Z%f"\n', "", 0),
    ('d_fmt="%a %A %B %j %C"\nfirst_weekday=-1\n', "", 0),
    ('d_fmt="%d.%m.%Y"\n', "locale: Cannot set LC_ALL to default locale", 0),
    ('d_fmt="%d.%m.%Y"\n', "", 1),
    ("first_weekday=2\n", "", 0),
    ('d_fmt=%d-%m\nd_fmt="%y"\nx=y=z\n', "", 0),
]


def locale_cases() -> list[Case]:
    cases = []
    real_run = subprocess.run
    try:
        for stdout, stderr, code in LOCALE_OUTPUTS:

            def fake(*_a: object, out: str = stdout, err: str = stderr, rc: int = code, **_k: object) -> Any:  # noqa: ANN401
                return subprocess.CompletedProcess([], rc, out, err)

            subprocess.run = fake
            facts = dtb.locale_facts("xx_XX.UTF-8")
            cases.append({"stdout": stdout, "stderr": stderr, "code": code, "facts": list(facts) if facts else None})
    finally:
        subprocess.run = real_run
    return cases


class Env:
    def __init__(self) -> None:
        from neodesk.compositor.hyprland_settings import HyprSettings  # noqa: PLC0415 - local to this fake

        self.settings = HyprSettings()

    def set_env(self, name: str, value: str) -> None:
        self.settings.env[name] = value


def datetime_cases() -> Case:
    installed = {"C.UTF-8", "de_DE.UTF-8"}
    real_facts = dtb.locale_facts
    dtb.locale_facts = lambda name: ("31.12.26", "Monday") if name in installed else None
    try:
        locales = []
        for name in ("de_DE.UTF-8", "xx_YY.UTF-8", "", "C.UTF-8"):
            env = Env()
            backend = dtb.DateTime(None, env)  # type: ignore[arg-type]
            try:
                backend.set_time_locale(name)
                error = None
            except c.SettingError as err:
                error = str(err)
            locales.append({"name": name, "error": error, "env": dict(env.settings.env)})
    finally:
        dtb.locale_facts = real_facts
    clocks = []
    for value in ("12h", "24h", "13h", "", "12H"):

        class Gtk:
            def set(self, _key: str, _value: str) -> None:
                return None

        try:
            dtb.DateTime(Gtk(), Env()).set_clock_format(value)  # type: ignore[arg-type]
            clocks.append({"value": value, "error": None})
        except c.SettingError as err:
            clocks.append({"value": value, "error": str(err)})
    servers = []
    for text in ("  0.pool.ntp.org   1.pool.ntp.org ", "", "a\tb\nc", "one"):
        asked: list[list[str]] = []

        def helper(argv: Sequence[str], asked: list[list[str]] = asked) -> tuple[int, str]:
            asked.append(list(argv)[2:])
            return 0, ""

        dtb.DateTime(None, Env(), helper=helper).set_time_servers(text)  # type: ignore[arg-type]
        servers.append({"servers": text, "argv": asked[0]})
    return {
        "manual": manual_cases(),
        "locale_facts": locale_cases(),
        "time_locale": locales,
        "clock": clocks,
        "servers": servers,
    }


def make() -> Case:
    return {
        "mode_text": mode_texts(),
        "choices": choice_cases(),
        "change": change_cases(),
        "sunset": sunset_cases(),
        "idle": idle_cases(),
        "effective": effective_cases(),
        "battery": battery_cases(),
        "labels": labels_cases(),
        "lock": lock_cases(),
        "notifications": notification_cases(),
        "keyboard": keyboard_cases(),
        "datetime": datetime_cases(),
    }


def main() -> int:
    OUT.write_text(json.dumps(make(), indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
