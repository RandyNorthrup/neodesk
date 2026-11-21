"""Write the compositor conformance cases from the Python implementation (the reference while both exist).

Hyprland's JSON as the backend reads it (monitors, modes, windows, options), what each request sends to hyprctl and
makes of the answer, the Lua literals and settings file NeoDesk generates, and whole Settings-store runs in a
temporary home (the state file, the generated Lua, hyprland.lua and its backup, what was applied live). The native
core must give the same for every case (crates/neodesk-core/tests/compositor_conformance.rs).
Run: .venv/bin/python tests/conformance/make_compositor_cases.py
"""

import json
import sys
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

from neodesk import paths
from neodesk.compositor import base, hyprland
from neodesk.compositor import hyprland_settings as hs

if TYPE_CHECKING:
    from collections.abc import Sequence

OUT = Path(__file__).with_name("compositor_cases.json")
LAPTOP = (Path(__file__).parents[1] / "fixtures" / "hyprland" / "monitors-laptop.json").read_text(encoding="utf-8")
TWO = json.dumps(
    [
        json.loads(LAPTOP)[0],
        {
            "name": "DP-2",
            "description": "Dell U2720Q",
            "width": "3840",
            "height": 2160.7,
            "refreshRate": "59.99700",
            "x": 1280,
            "y": -1,
            "scale": 1.5,
            "transform": 3,
            "focused": 0,
            "disabled": [],
            "vrr": "yes",
            "mirrorOf": "eDP-1",
            "availableModes": ["3840x2160@59.997Hz", " 1920x1080@60Hz"],
        },
        {
            "name": 7,
            "width": True,
            "height": 1,
            "refreshRate": 1e3,
            "x": 0,
            "y": 0,
            "scale": 1,
            "transform": 1,
            "focused": True,
            "mirrorOf": "",
            "disabled": True,
        },
    ]
)
MONITORS = [
    LAPTOP,
    LAPTOP.replace('"transform": 0', '"transform": 1'),
    LAPTOP.replace('"disabled": false', '"disabled": true'),
    LAPTOP.replace('"focused": true', '"focused": false'),
    TWO,
    "[]",
    '""',
    "{}",
    "not json",
    "[{}]",
    '[{"name": "x", "width": "wide"}]',
    "[1]",
    "[[]]",
    "null",
    "3",
    '"abc"',
    '{"a": 1}',
    LAPTOP.replace('"refreshRate": 60.00100', '"refreshRate": null'),
    LAPTOP.replace('"availableModes": ["2560x1600@60.00Hz"]', '"availableModes": ["2560x1600"]'),
    LAPTOP.replace('"availableModes": ["2560x1600@60.00Hz"]', '"availableModes": [5]'),
    LAPTOP.replace('"availableModes": ["2560x1600@60.00Hz"]', '"availableModes": "x"'),
    LAPTOP.replace('"availableModes": ["2560x1600@60.00Hz"]', '"availableModes": 3'),
    LAPTOP.replace('"mirrorOf": "none"', '"mirrorOf": ["x"]'),
    LAPTOP.replace('"mirrorOf": "none"', '"mirrorOf": null'),
    LAPTOP.replace('"scale": 2', '"scale": "1.25"'),
    LAPTOP.replace('"scale": 2', '"scale": 3'),
    LAPTOP.replace('"width": 2560', '"width": "1_920"'),
    LAPTOP.replace('"x": 0', '"x": " -12 "'),
]
MODES = [
    "2560x1600@60.00Hz",
    "1920x1080@144.00Hz",
    "1920x1080",
    "1920x1080@60@1Hz",
    "axb@60Hz",
    "1920x1080@fast",
    "1920x1080@60",
    " 800x600@ 75.5 Hz",
    "1920x1080@inf",
]
CLIENTS = """[
 {"address": "0x55a1", "mapped": true, "workspace": {"id": 2, "name": "2"}, "class": "kitty",
  "initialClass": "kitty", "title": "shell", "focusHistoryID": 1, "stableId": "1a2b"},
 {"address": "0x55a2", "mapped": true, "workspace": {"name": "special:gba"}, "class": "",
  "initialClass": "mgba", "title": "Game", "focusHistoryID": 2, "stableId": "3c4d"},
 {"address": "0x55a3", "mapped": false, "workspace": {"id": 1, "name": "1"}, "class": "hidden",
  "title": "unmapped", "focusHistoryID": 3},
 {"address": "0x55a4", "mapped": true, "workspace": {"id": -1, "name": ""}, "class": "popup",
  "title": "unmanaged", "focusHistoryID": 4},
 {"address": "0x55a5", "mapped": true, "workspace": {"id": 1, "name": "1"}, "class": "firefox",
  "initialClass": "firefox", "title": "Web", "focusHistoryID": 0, "stableId": "5e6f"},
 {"address": "0x55a6", "mapped": true, "workspace": {"id": 3, "name": "3"}, "class": "new", "title": "No history"}
]"""
WINDOWS = [
    CLIENTS,
    "[]",
    "not json",
    '[{"mapped": true}]',
    '[{"address": "0x1", "mapped": true, "workspace": 3}]',
    '[{"address": "0x1", "mapped": false, "workspace": 3}]',
    '[{"address": 1, "mapped": 1, "workspace": {"id": -1.0}}, {"address": 2, "mapped": 1, "workspace": {"id": true}}]',
    '[{"address": "0x1", "mapped": true, "workspace": null, "title": 5, "class": null, "focusHistoryID": "2"}]',
    (
        '[{"address": "0x1", "mapped": true, "workspace": [], "focusHistoryID": 2.9},'
        ' {"address": "0x2", "mapped": "yes", "workspace": {"name": 4}, "focusHistoryID": -3}]'
    ),
    '[{"address": "0x1", "mapped": true, "focusHistoryID": null}]',
    '[{"address": "0x1", "mapped": 1, "focusHistoryID": 1}, {"address": "0x2", "mapped": 1, "focusHistoryID": 1}]',
    "[3]",
    '"ab"',
]
ANSWERS = ["", "ok", "OK\n", "  ok  ", "syntax error near x", "warning: hl.focus: window not found"]
ADDRESSES = ["0x55a1", "0xABCdef", "", "55a1", '0x1" }) hl.dsp.exec_cmd("x', "0xzz", "0x"]
OPTIONS = [
    '{"option": "input:kb_layout", "str": "\\"us,de\\"", "set": true}',
    '{"option": "input:repeat_delay", "int": 600}',
    '{"option": "x", "float": 1.5, "int": 2}',
    '{"option": "x", "bool": false}',
    '{"option": "x", "custom": "1 2"}',
    "[1]",
    "no such option",
    '{"str": ["a"]}',
]
LUA_VALUES = [
    True,
    False,
    0,
    -3,
    1.5,
    1.0,
    1e16,
    1e-05,
    "plain",
    'a "quoted" \\ path',
    "tab\tnew\nline é 😀 \x7f",
    [],
    ["a", 2, [True]],
    {},
    {"input": {"touchpad": {"natural_scroll": False}}, "general": {"gaps_in": 5, "layout": "dwindle"}},
    {"bad key": 1},
    {"_ok": {"9no": 1}},
    {"list": [{"a": 1}, {}]},
    None,
    [None],
]


class Fake:
    """hyprctl answering one recorded text; the calls are kept."""

    def __init__(self, out: str) -> None:
        self.out = out
        self.calls: list[list[str]] = []

    def __call__(self, args: Sequence[str]) -> str:
        self.calls.append(list(args))
        return self.out


def _mode(mode: base.Mode) -> list[object]:
    return [mode.width, mode.height, repr(mode.refresh_hz)]


def _monitor(m: base.Monitor) -> dict[str, object]:
    return {
        "name": m.name,
        "description": m.description,
        "mode": _mode(m.mode),
        "available_modes": [_mode(mode) for mode in m.available_modes],
        "x": m.x,
        "y": m.y,
        "scale": repr(m.scale),
        "transform": m.transform,
        "focused": m.focused,
        "enabled": m.enabled,
        "vrr": m.vrr,
        "mirror_of": m.mirror_of,
        "logical_size": list(m.logical_size),
    }


def _error(err: base.CompositorError) -> dict[str, object]:
    """The message; when it wraps the JSON decoder's own wording, only the part before it (the decoders differ)."""
    if isinstance(err.__cause__, json.JSONDecodeError):
        return {"error_prefix": str(err).removesuffix(str(err.__cause__))}
    return {"error": str(err)}


def monitors() -> list[dict[str, object]]:
    """Monitors from hyprctl output, and the focused one."""
    cases: list[dict[str, object]] = []
    for text in MONITORS:
        try:
            parsed: dict[str, object] = {"monitors": [_monitor(m) for m in hyprland.parse_monitors(text)]}
        except base.CompositorError as err:
            parsed = _error(err)
        try:
            focused: dict[str, object] = {"name": hyprland.Hyprland(Fake(text)).focused_monitor().name}
        except base.CompositorError as err:
            focused = _error(err)
        cases.append({"text": text, **parsed, "focused": focused})
    return cases


def modes() -> list[dict[str, object]]:
    """Mode strings."""
    cases: list[dict[str, object]] = []
    for text in MODES:
        try:
            cases.append({"text": text, "mode": _mode(hyprland.parse_mode(text))})
        except base.CompositorError as err:
            cases.append({"text": text, "error": str(err)})
    return cases


def windows() -> list[dict[str, object]]:
    """Windows from hyprctl clients output."""
    cases: list[dict[str, object]] = []
    for text in WINDOWS:
        try:
            found = [list(vars(w).values()) for w in hyprland.Hyprland(Fake(text)).windows()]
            cases.append({"text": text, "windows": found})
        except base.CompositorError as err:
            cases.append({"text": text, **_error(err)})
    return cases


def _request(call: str, arg: str, answer: str) -> dict[str, object]:
    fake = Fake(answer)
    backend = hyprland.Hyprland(fake)
    try:
        if call == "focus":
            backend.focus_window(base.Window(arg, "", "", "", "", ""))
        elif call == "eval":
            backend.eval_lua(arg)
        elif call == "reload":
            backend.reload()
        else:
            backend.exit_session()
        outcome: dict[str, object] = {"ok": True}
    except base.CompositorError as err:
        outcome = {"error": str(err)}
    return {"call": call, "arg": arg, "answer": answer, "calls": fake.calls, **outcome}


def requests() -> list[dict[str, object]]:
    """What each request sends and makes of each answer."""
    cases = [_request("focus", address, answer) for address in ADDRESSES for answer in ANSWERS[:2]]
    for answer in ANSWERS:
        cases += [_request("focus", "0x55a1", answer), _request("eval", "x = 1", answer)]
        cases += [_request("reload", "", answer), _request("exit", "", answer)]
    return cases


def options() -> list[dict[str, object]]:
    """Options as the running Hyprland reports them."""
    cases: list[dict[str, object]] = []
    for text in OPTIONS:
        fake = Fake(text)
        cases.append({"text": text, "value": hyprland.Hyprland(fake).option("input:kb_layout"), "calls": fake.calls})
    return cases


def lua_cases() -> list[dict[str, object]]:
    """Lua literals at two depths."""
    cases: list[dict[str, object]] = []
    for value in LUA_VALUES:
        try:
            cases.append({"value": value, "lua": hs.lua(value), "lua1": hs.lua(value, 1)})  # type: ignore[arg-type]
        except (ValueError, TypeError) as err:
            cases.append({"value": value, "error": str(err)})
    return cases


def renders() -> list[dict[str, object]]:
    """Whole generated files."""
    wake = hs.Bind("SUPER + SUPER_L", "neodesk dock toggle", release=True)
    settings = [
        hs.HyprSettings(),
        hs.HyprSettings(
            config={"input": {"kb_layout": "us,de", "touchpad": {"natural_scroll": True}}, "general": {"gaps_in": 4}},
            monitors={
                "eDP-1": {"scale": 1.5, "mode": "2560x1600@60"},
                "DP-2": {"output": "renamed", "position": "0x0"},
            },
            env={"XCURSOR_SIZE": "32", "A": 'q"uote'},
            binds=[wake],
            unbinds=["SUPER + Q", "SUPER + Q"],
            shortcuts=[hs.Bind("SUPER + T", "kitty"), hs.Bind("SUPER + É", "ünïcode")],
            gestures=[hs.Gesture(3, "horizontal", "workspace"), hs.Gesture(4, "up", 'dispatcher, "x"')],
        ),
    ]
    return [{"settings": _settings_json(s), "lua": s.render()} for s in settings]


def _settings_json(settings: hs.HyprSettings) -> dict[str, object]:
    """A copy (the store keeps changing its own) of the settings as JSON values."""
    copied: dict[str, object] = json.loads(json.dumps(_settings_view(settings)))
    return copied


def _settings_view(settings: hs.HyprSettings) -> dict[str, object]:
    return {
        "config": settings.config,
        "monitors": settings.monitors,
        "env": settings.env,
        "binds": [[b.keys, b.command, b.release] for b in settings.binds],
        "unbinds": settings.unbinds,
        "shortcuts": [[b.keys, b.command, b.release] for b in settings.shortcuts],
        "gestures": [[g.fingers, g.direction, g.action] for g in settings.gestures],
    }


GOOD_STATE = (
    '{"config": {"input": {"repeat_rate": 40}}, "monitors": {"eDP-1": {"scale": 2}}, "env": {"A": "1"},'
    ' "binds": [{"keys": "SUPER", "command": "x"}], "unbinds": ["SUPER + Q", 3],'
    ' "shortcuts": [{"keys": "SUPER + T", "command": "kitty", "release": true}],'
    ' "gestures": [{"fingers": 3, "direction": "horizontal", "action": "workspace"}], "extra": 1}'
)
STORE_SCENARIOS: dict[str, dict[str, object]] = {
    "changes": {
        "hyprland_lua": 'hl.config({ input = { kb_layout = "us" } })',
        "ops": [
            {"op": "set_option", "path": ["input", "touchpad", "natural_scroll"], "value": False},
            {"op": "set_option", "path": ["input", "repeat_rate"], "value": 40},
            {"op": "set_option", "path": ["input", "touchpad"], "value": 1.5},
            {"op": "set_option", "path": ["input", "touchpad", "x"], "value": "y"},
            {"op": "set_option", "path": ["bad key"], "value": 1},
            {"op": "set_monitor", "name": "eDP-1", "fields": {"mode": "2560x1600@60", "scale": 2}},
            {"op": "set_monitor", "name": "eDP-1", "fields": {"output": "x"}},
            {"op": "set_env", "name": "XCURSOR_SIZE", "value": "24"},
            {"op": "set_binds", "binds": [["SUPER + SPACE", "neodesk launcher", False]]},
            {"op": "set_shortcuts", "binds": [["SUPER + T", "kitty", True]], "unbinds": ["A", "B", "A"]},
            {"op": "set_gestures", "gestures": [[3, "horizontal", "workspace"]]},
            {"op": "refuse"},
            {"op": "set_option", "path": ["input", "nonsense"], "value": 1},
            {"op": "set_binds", "binds": []},
            {"op": "reopen"},
        ],
    },
    "no-config": {
        "hyprland_lua": None,
        "ops": [{"op": "set_env", "name": "XCURSOR_SIZE", "value": "24"}, {"op": "reopen"}],
    },
    "included-already": {
        "hyprland_lua": "x = 1\n-- NeoDesk Settings (keep this line last)\n",
        "ops": [{"op": "set_env", "name": "A", "value": "b"}],
    },
}
STATES = [GOOD_STATE, "{broken", "[]", '{"config": []}', '{"env": {"A": 1}}', '{"gestures": [{"fingers": 3}]}', ""]


def _bind(item: list[object]) -> hs.Bind:
    keys, command, release = item
    return hs.Bind(str(keys), str(command), release=bool(release))


def _tree(root: Path) -> dict[str, str]:
    return {
        str(p.relative_to(root)): p.read_text(encoding="utf-8").replace(str(root), "$ROOT")
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def _store_run(scenario: dict[str, object]) -> list[dict[str, object]]:
    with tempfile.TemporaryDirectory(prefix="neodesk-hypr-") as tmp:
        root = Path(tmp)
        dirs = paths.resolve({"HOME": str(root / "home"), "XDG_RUNTIME_DIR": str(root / "run")})
        if isinstance(scenario.get("hyprland_lua"), str):
            (dirs.config_home / "hypr").mkdir(parents=True)
            (dirs.config_home / "hypr" / "hyprland.lua").write_text(str(scenario["hyprland_lua"]), encoding="utf-8")
        applied: list[str] = []
        reloads: list[int] = []
        store = hs.Store(dirs, applied.append, lambda: reloads.append(1))
        results: list[dict[str, object]] = []
        ops = scenario["ops"]
        assert isinstance(ops, list)
        for op in ops:
            applied.clear()
            reloads.clear()
            outcome: dict[str, object] = {}
            try:
                _store_op(store, op, dirs, applied, reloads)
            except (base.CompositorError, ValueError, TypeError) as err:
                outcome = {"error": str(err).replace(str(root), "$ROOT")}
            if op["op"] == "reopen":
                store = hs.Store(dirs, applied.append, lambda: reloads.append(1))
            results.append(
                {
                    **outcome,
                    "applied": list(applied),
                    "reloads": len(reloads),
                    "settings": _settings_json(store.settings),
                    "files": _tree(root),
                }
            )
        return results


def _refuse(code: str) -> None:
    msg = f"Hyprland rejected the change: {code}"
    raise base.CompositorError(msg)


def _store_op(store: hs.Store, op: dict[str, object], *_: object) -> None:
    match op["op"]:
        case "set_option":
            store.set_option(tuple(op["path"]), op["value"])  # type: ignore[arg-type]
        case "set_monitor":
            store.set_monitor(str(op["name"]), op["fields"])  # type: ignore[arg-type]
        case "set_env":
            store.set_env(str(op["name"]), str(op["value"]))
        case "set_binds":
            store.set_binds([_bind(b) for b in op["binds"]])  # type: ignore[attr-defined]
        case "set_shortcuts":
            store.set_shortcuts([_bind(b) for b in op["binds"]], op["unbinds"])  # type: ignore[attr-defined,arg-type]
        case "set_gestures":
            store.set_gestures([hs.Gesture(*g) for g in op["gestures"]])  # type: ignore[attr-defined]
        case "refuse":
            store.apply_now = _refuse
        case _:
            pass


def states() -> list[dict[str, object]]:
    """State files as the store reads them back (a wrong shape starts empty)."""
    cases: list[dict[str, object]] = []
    for text in STATES:
        with tempfile.TemporaryDirectory(prefix="neodesk-hypr-") as tmp:
            dirs = paths.resolve({"HOME": tmp, "XDG_RUNTIME_DIR": tmp})
            dirs.state_dir.mkdir(parents=True)
            (dirs.state_dir / hs.STATE_FILE).write_text(text, encoding="utf-8")
            cases.append({"text": text, "settings": _settings_json(hs.Store(dirs, lambda _code: None).settings)})
    return cases


def main() -> int:
    """Write the cases."""
    cases = {
        "monitors": monitors(),
        "modes": modes(),
        "windows": windows(),
        "requests": requests(),
        "options": options(),
        "lua": lua_cases(),
        "renders": renders(),
        "states": states(),
        "store": {name: s | {"results": _store_run(s)} for name, s in STORE_SCENARIOS.items()},
    }
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
