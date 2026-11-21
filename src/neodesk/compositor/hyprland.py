"""The Hyprland backend: queries through ``hyprctl -j``, changes through ``hyprctl eval`` (Lua config)."""

import json
import os
import re
import subprocess
from collections.abc import Callable, Sequence
from typing import override

from neodesk.compositor.base import Backend, CompositorError, Mode, Monitor, Window
from neodesk.compositor.hyprland_settings import LuaValue

HYPRCTL = "hyprctl"
INSTANCE_VARIABLE = "HYPRLAND_INSTANCE_SIGNATURE"
TIMEOUT_S = 3
EXIT_DISPATCHER = "hl.dsp.exit()"  # Hyprland's Lua dispatcher for quitting (what ~/.local/bin/power-menu ran)
UNMANAGED_WORKSPACE = -1  # a window Hyprland has not put on a workspace (yet)
UNKNOWN_FOCUS_HISTORY = 99  # a window without focusHistoryID goes after every focused one
_ADDRESS = re.compile(r"0x[0-9a-fA-F]+")  # Hyprland's window handles; anything else never reaches hyprctl

type Hyprctl = Callable[[Sequence[str]], str]


def run_hyprctl(args: Sequence[str]) -> str:
    """Run ``hyprctl args`` and return its output; CompositorError when Hyprland does not answer.

    Outside a Hyprland session (no HYPRLAND_INSTANCE_SIGNATURE) it fails at once instead of waiting for a timeout.
    """
    if not os.environ.get(INSTANCE_VARIABLE):
        msg = f"not running under Hyprland ({INSTANCE_VARIABLE} is not set)"
        raise CompositorError(msg)
    try:
        proc = subprocess.run(  # noqa: S603 - fixed program, arguments built by this module
            [HYPRCTL, *args], capture_output=True, text=True, timeout=TIMEOUT_S, check=False
        )
    except (FileNotFoundError, subprocess.TimeoutExpired) as err:
        msg = f"hyprctl failed: {err}"
        raise CompositorError(msg) from err
    if proc.returncode != 0:
        msg = f"hyprctl {' '.join(args)} failed: {proc.stderr.strip() or proc.stdout.strip()}"
        raise CompositorError(msg)
    return proc.stdout


def parse_mode(text: str) -> Mode:
    """``"2560x1600@60.00Hz"`` → Mode."""
    try:
        size, rate = text.removesuffix("Hz").split("@")
        width, height = size.split("x")
        return Mode(int(width), int(height), float(rate))
    except ValueError as err:
        msg = f"unexpected mode {text!r}"
        raise CompositorError(msg) from err


def parse_monitors(text: str) -> list[Monitor]:
    """Monitors from ``hyprctl -j monitors all`` output."""
    try:
        raw = json.loads(text)
        result = []
        for item in raw:
            mirror = item.get("mirrorOf", "none")
            result.append(
                Monitor(
                    name=str(item["name"]),
                    description=str(item.get("description", "")),
                    mode=Mode(int(item["width"]), int(item["height"]), round(float(item["refreshRate"]), 3)),
                    available_modes=tuple(parse_mode(m) for m in item.get("availableModes", [])),
                    x=int(item["x"]),
                    y=int(item["y"]),
                    scale=float(item["scale"]),
                    transform=int(item["transform"]),
                    focused=bool(item["focused"]),
                    enabled=not bool(item.get("disabled", False)),
                    vrr=bool(item.get("vrr", False)),
                    mirror_of=None if mirror in {"none", ""} else str(mirror),
                )
            )
    except (json.JSONDecodeError, KeyError, TypeError, ValueError, AttributeError) as err:
        msg = f"unexpected monitor data from Hyprland: {err}"
        raise CompositorError(msg) from err
    return result


def parse_windows(text: str) -> list[Window]:
    """Mapped windows on a workspace from ``hyprctl -j clients`` output, most recently focused first."""
    try:
        raw = json.loads(text)
        listed = []
        for item in raw:
            workspace = item.get("workspace") or {}
            if not item.get("mapped") or workspace.get("id", 0) == UNMANAGED_WORKSPACE:
                continue
            window = Window(
                address=str(item["address"]),
                stable_id=str(item.get("stableId") or ""),
                wm_class=str(item.get("class") or ""),
                initial_class=str(item.get("initialClass") or ""),
                title=str(item.get("title") or ""),
                workspace=str(workspace.get("name", "")),
            )
            listed.append((int(item.get("focusHistoryID", UNKNOWN_FOCUS_HISTORY)), window))
    except (json.JSONDecodeError, KeyError, TypeError, ValueError, AttributeError) as err:
        msg = f"unexpected window data from Hyprland: {err}"
        raise CompositorError(msg) from err
    return [window for _history, window in sorted(listed, key=lambda pair: pair[0])]


class Hyprland(Backend):
    """Talks to the running Hyprland through hyprctl."""

    def __init__(self, hyprctl: Hyprctl = run_hyprctl) -> None:
        """Use ``hyprctl`` to reach Hyprland (tests pass a fake)."""
        self.hyprctl = hyprctl

    @override
    def monitors(self) -> list[Monitor]:
        return parse_monitors(self.hyprctl(["-j", "monitors", "all"]))

    @override
    def exit_session(self) -> None:
        out = self.hyprctl(["dispatch", EXIT_DISPATCHER]).strip()
        if out and out.lower() != "ok":
            msg = f"Hyprland did not exit: {out}"
            raise CompositorError(msg)

    @override
    def windows(self) -> list[Window]:
        return parse_windows(self.hyprctl(["-j", "clients"]))

    @override
    def focus_window(self, window: Window) -> None:
        if not _ADDRESS.fullmatch(window.address):
            msg = f"not a Hyprland window address: {window.address!r}"
            raise CompositorError(msg)
        out = self.hyprctl(["dispatch", f'hl.dsp.focus({{ window = "address:{window.address}" }})']).strip()
        if out and out.lower() != "ok":
            msg = f"Hyprland did not focus the window: {out}"
            raise CompositorError(msg)

    def eval_lua(self, code: str) -> None:
        """Run Lua in Hyprland's config environment (applies a setting now, without a reload)."""
        out = self.hyprctl(["eval", code]).strip()
        if out and out.lower() != "ok":
            msg = f"Hyprland rejected the change: {out}"
            raise CompositorError(msg)

    def reload(self) -> None:
        """Re-read Hyprland's configuration (key bindings and gestures take effect)."""
        out = self.hyprctl(["reload"]).strip()
        if out and out.lower() != "ok":
            msg = f"Hyprland did not reload: {out}"
            raise CompositorError(msg)

    def option(self, name: str) -> LuaValue | None:
        """A configuration value as the running Hyprland has it (``input:kb_layout``); None when unknown."""
        try:
            answer = json.loads(self.hyprctl(["-j", "getoption", name]))
        except CompositorError, ValueError:
            return None
        if not isinstance(answer, dict):
            return None
        for key in ("str", "int", "float", "bool"):
            if key in answer:
                value = answer[key]
                return value.strip('"') if isinstance(value, str) else value
        return None
