# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Photograph the owner's fuzzel power menu in headless Sway, for tests/golden/power_menu (run by hand).

Runs fuzzel with exactly the flags and lines of ~/.local/bin/power-menu (not the script: nothing is ever executed;
fuzzel only prints the chosen line, which is thrown away), types each state's text and keys with wtype and grabs
the whole output with grim. ``--no-exit-on-keyboard-focus-loss`` is the one added flag: wtype's virtual keyboard
takes the focus for a moment, which would close fuzzel; it changes nothing that is drawn.

Usage: python tests/ui/fuzzel_reference.py [output folder]   (default: tests/golden/power_menu)
"""

import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from tests.ui.harness import headless_sway
from tests.ui.power_menu_states import GOLDEN, STATES

LINES = "".join(f"{line}\n" for line in ("  Lock", "  Sleep", "  Restart", "  Shut down", "  Log out", "  Cancel"))
FLAGS = (
    "--dmenu",
    "--prompt",
    "Power  ",
    "--lines",
    "6",
    "--width",
    "18",
    "--font",
    "sans:size=13",
    "--no-icons",
    "--background-color",
    "0d0809f2",
    "--text-color",
    "e0bfb8ff",
    "--prompt-color",
    "b76e79ff",
    "--input-color",
    "e0bfb8ff",
    "--match-color",
    "b76e79ff",
    "--selection-color",
    "2b1a1eff",
    "--selection-text-color",
    "ffffffff",
    "--selection-match-color",
    "b76e79ff",
    "--selection-radius",
    "8",
    "--border-color",
    "b76e79ff",
    "--border-width",
    "2",
    "--border-radius",
    "14",
    "--no-exit-on-keyboard-focus-loss",
)
SHOW_S, KEY_DELAY_MS, AFTER_KEYS_S = 1.5, "150", 0.6


def tool(name: str) -> str:
    found = shutil.which(name)
    if found is None:
        msg = f"{name} is needed to photograph fuzzel"
        raise SystemExit(msg)
    return found


def photograph(out: Path, name: str, scale: int, typed: str, keys: tuple[str, ...]) -> None:
    with tempfile.TemporaryDirectory(prefix="fuzzel-ref-") as work, headless_sway(Path(work)) as session:
        env = session.env | {
            "SWAYSOCK": str(next(session.runtime_dir.glob("sway-ipc.*.sock"))),
            "XDG_CONFIG_HOME": str(Path(work) / "config"),  # fuzzel's defaults, as on the owner's machine
            "XDG_CACHE_HOME": str(Path(work) / "cache"),
        }
        subprocess.run([tool("swaymsg"), f"output * scale {scale}"], env=env, check=True, capture_output=True)  # noqa: S603
        fuzzel = subprocess.Popen(  # noqa: S603 - fuzzel with the script's fixed flags
            [tool("fuzzel"), *FLAGS], env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL
        )
        assert fuzzel.stdin is not None
        fuzzel.stdin.write(LINES.encode())
        fuzzel.stdin.close()
        time.sleep(SHOW_S)
        if typed or keys:
            # One wtype for the whole sequence; its new virtual keyboard can lose the first event, so that is a Shift.
            command = [tool("wtype"), "-s", KEY_DELAY_MS, "-k", "Shift_L", *([typed] if typed else [])]
            for key in keys:
                command += ["-k", key]
            subprocess.run(command, env=env, check=True)  # noqa: S603
            time.sleep(AFTER_KEYS_S)
        if fuzzel.poll() is not None:
            msg = f"fuzzel closed before {name} was photographed"
            raise SystemExit(msg)
        subprocess.run([tool("grim"), str(out / f"{name}.png")], env=env, check=True)  # noqa: S603
        fuzzel.terminate()
        fuzzel.wait()


def main() -> int:
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else GOLDEN
    out.mkdir(parents=True, exist_ok=True)
    for name, scale, typed, keys in STATES:
        photograph(out, name, scale, typed, keys)
        print(f"{name}: {out / (name + '.png')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
