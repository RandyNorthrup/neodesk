#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Run small Windows programs with Wine and compare what they print with Windows 11.

Usage: windows-answers.py [WINE]                on Linux: builds the programs and runs them with Wine
       windows-answers.py --two-outputs [WINE]  on Linux: only runs the two-output mixed-scale check
       windows-answers.py --windows FOLDER      on Windows: runs the programs that were built before
       windows-answers.py --build FOLDER        on Linux: only builds them
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

LIBRARIES = {
    "drop-target": ["-lole32", "-luuid"],
    "access-lists": ["-ladvapi32"],
    "crash": [],
    "text": ["-lgdi32", "-lusp10"],
    "added-fonts": ["-lgdi32"],
    "standard-handles": [],
    "letters": ["-lgdi32"],
    "text-threads": ["-lgdi32", "-lusp10"],
    "links": ["-lshell32"],
    "device-names": [],
    "letter-case": [],
    "mixed-text": ["-lgdi32", "-lusp10"],
    "text-drawing": ["-lgdi32", "-lusp10"],
    "scaled-text": ["-lgdi32"],
    "attributes": ["-lntdll"],
}
TWO_OUTPUT_LIBRARIES: dict[str, list[str]] = {
    "mixed-scale-monitors": [],
}
# Two outputs: 1600x900 at 0,0 (primary) and 1920x1080 at 1600,0 (second) in real pixels.
# Measured on Windows 11 across five scale pairs (issue #401).
TWO_OUTPUT_EXPECTED: dict[tuple[str, str], str] = {
    ("1", "1"): """first: 0,0 1600x900
second: 1600,0 1920x1080
virtual screen: 0,0 3520x1080
window at 1700,50: 1700,50 300x240, monitor 2, corner 2
window at 2300,350: 2300,350 300x240, monitor 2, corner 2
other process: 1700,50 300x240, origin 1700,50, monitor 2
straddle at 1500,50: 1500,50 600x240, origin 1500,50, monitor 2
other process straddle: 1500,50 600x240, origin 1500,50, monitor 2
made on second: 1640,30 200x100, per monitor 1640,30 200x100
""",
    ("1", "1.5"): """first: 0,0 1600x900
second: 1600,0 1280x720
virtual screen: 0,0 2880x900
window at 1700,50: 1667,33 200x160, monitor 2, corner 2
window at 2300,350: 2067,233 200x160, monitor 2, corner 2
other process: 1667,33 200x160, origin 1667,33, monitor 2
straddle at 1500,50: 1533,33 400x160, origin 1533,33, monitor 2
other process straddle: 1533,33 400x160, origin 1533,33, monitor 2
made on second: 1640,30 200x100, per monitor 1660,45 300x150
""",
    ("1.5", "1"): """first: 0,0 1067x600
second: 1600,0 1920x1080
virtual screen: 0,0 3520x1080
window at 1700,50: 1700,50 300x240, monitor 2, corner 2
window at 2300,350: 2300,350 300x240, monitor 2, corner 2
other process: 1700,50 300x240, origin 1700,50, monitor 2
straddle at 1500,50: 1500,50 600x240, origin 1500,50, monitor 2
other process straddle: 1500,50 600x240, origin 1500,50, monitor 2
made on second: 1640,30 200x100, per monitor 1640,30 200x100
""",
    ("1.5", "1.5"): """first: 0,0 1067x600
second: 1067,0 1280x720
virtual screen: 0,0 2347x720
window at 1700,50: 1134,33 200x160, monitor 2, corner 2
window at 2300,350: 1534,233 200x160, monitor 2, corner 2
other process: 1134,33 200x160, origin 1134,33, monitor 2
straddle at 1500,50: 1000,33 400x160, origin 1000,33, monitor 2
other process straddle: 1000,33 400x160, origin 1000,33, monitor 2
made on second: 1107,30 200x100, per monitor 1660,45 300x150
""",
    ("1.25", "1.5"): """first: 0,0 1280x720
second: 1280,0 1280x720
virtual screen: 0,0 2560x720
window at 1700,50: 1347,33 200x160, monitor 2, corner 2
window at 2300,350: 1747,233 200x160, monitor 2, corner 2
other process: 1347,33 200x160, origin 1347,33, monitor 2
straddle at 1500,50: 1213,33 400x160, origin 1213,33, monitor 2
other process straddle: 1213,33 400x160, origin 1213,33, monitor 2
made on second: 1320,30 200x100, per monitor 1660,45 300x150
""",
}
LINK_CASES = 23  # in links.c
PROBES = Path(__file__).parent


def names_in(program: str) -> list[str]:
    """Return the names of the texts that a program goes through."""
    return re.findall(r'^    \{"([^"]+)", L"', (PROBES / program).read_text(encoding="utf-8"), re.MULTILINE)


# Read from Windows 11 with this script.
EXPECTED = {
    "drop-target": """owner registers: 00000000
other process revokes: 8001010e
other process revokes: 80040100
other process registers: 00000000
other process revokes: 00000000
other process registers: 00000000
owner registers: 80040101
owner revokes: 8001010e
owner registers: 00000000
other thread revokes: 8001010e
other thread revokes: 80040100
other thread registers: 00000000
other thread revokes: 00000000
other thread registers: 00000000
owner revokes: 8001010e
""",
    "access-lists": """file
  a list: protected=0 from the folder=1
  protected: protected=1 from the folder=0
  a list after that: protected=1 from the folder=0
  unprotected: protected=0 from the folder=1
  both: protected=1 from the folder=0
  unprotected after that: protected=0 from the folder=1
  no list: protected=1 from the folder=0
registry key
  a list: protected=0
  protected: protected=1
  a list after that: protected=1
  unprotected: protected=0
  both: protected=1
  unprotected after that: protected=0
  no list: protected=1
event
  a list: protected=0
  protected: protected=1
  a list after that: protected=0
  unprotected: protected=0
  both: protected=1
  unprotected after that: protected=0
  no list: protected=1
""",
    "crash": "before the crash, desktop window: 1\n",
    "text": "".join(f"{name}, label: 0 missing, text field: 0 missing\n" for name in names_in("text.c"))
    + "texts in a metafile: 1\nevery character alone: done\n",
    "added-fonts": """before: 0
added from memory 1: 1
removed 1: 0
removed again: 0
added from a file 1: 1
removed 1: 0
""",
    "standard-handles": """program: standard handles were given: 1, they are the same: 1
child without own handles: standard handles were given: 0, they are the same: 1
""",
    "letters": """Latin, accents: same
Cyrillic, accents: same
Arabic, joined: different
Arabic, lam alef: different
Persian, joined: different
Urdu, joined: different
Syriac, joined: different
N'Ko, joined: different
Mongolian, joined: different
Hindi, joined: different
Hindi, reph: different
Hindi, nukta: same
Bengali, joined: different
Bengali, vowel: same
Bengali, vowel2: same
Punjabi, joined: different
Gujarati, joined: different
Odia, joined: different
Odia, vowel: same
Tamil, joined: different
Tamil, vowel: same
Tamil, vowel2: same
Telugu, joined: different
Telugu, vowel: same
Kannada, joined: different
Kannada, vowel: same
Malayalam, joined: different
Malayalam, vowel: same
Sinhala, joined: different
Thai, sara am: same
Lao, sara am: same
Khmer, subscript: different
Burmese, stacked: different
Tibetan, stacked: different
Tibetan, vowel: same
Hebrew, dots: same
Javanese, stacked: different
Balinese, stacked: different
Korean, syllable: different
Vietnamese, marks: same
Vietnamese, marks2: same
Greek, marks: same
Arabic, cursor: 2 4 6 8 9, after Backspace: 8 of 9
Hebrew, cursor: 3 4 6 7, after Backspace: 6 of 7
Hindi, cursor: 2 6 7 11, after Backspace: 10 of 11
Bengali, cursor: 6 7 9, after Backspace: 8 of 9
Punjabi, cursor: 4 5 7, after Backspace: 6 of 7
Gujarati, cursor: 4 5 7, after Backspace: 6 of 7
Odia, cursor: 4 5 6, after Backspace: 5 of 6
Tamil, cursor: 1 3 5 7, after Backspace: 6 of 7
Telugu, cursor: 6 7 8, after Backspace: 7 of 8
Kannada, cursor: 6 7 8, after Backspace: 7 of 8
Malayalam, cursor: 6 7 8, after Backspace: 7 of 8
Sinhala, cursor: 5 6 7, after Backspace: 6 of 7
Thai, cursor: 3 6 8, after Backspace: 7 of 8
Lao, cursor: 3 5, after Backspace: 4 of 5
Khmer, cursor: 5 7 8, after Backspace: 7 of 8
Burmese, cursor: 2 4 6 8, after Backspace: 7 of 8
Tibetan, cursor: 4 5 7, after Backspace: 6 of 7
Javanese, cursor: 4 5, after Backspace: 4 of 5
Vietnamese, cursor: 1 2, after Backspace: 1 of 2
Japanese, cursor: 2 3, after Backspace: 2 of 3
Chinese, cursor: 3 4, after Backspace: 3 of 4
Emoji, cursor: 1 3 4 6, after Backspace: 5 of 6
Adlam, cursor: 2 6 8, after Backspace: 6 of 8
""",
    "text-threads": "".join(f"thread {number}: 3000 of 3000 texts\n" for number in range(4)),
    "links": r"""rmdir /s:
del /s: app: empty@ full@ sub\ sub\full@;
shell deletes:
shell deletes link: app: empty@ file.txt own.txt sub\ sub\file.txt sub\full@;
script:
DelNode:
RemoveDirectory: app: empty@ file.txt own.txt sub\ sub\file.txt sub\full@;
DeleteFile: app: empty@ full@ own.txt sub\ sub\file.txt sub\full@;
closing deletes folder link: app: empty@ file.txt own.txt sub\ sub\file.txt sub\full@;
closing deletes file link: app: empty@ full@ own.txt sub\ sub\file.txt sub\full@;
look: 410, link a000000c, entries: . .., leads there: 1; app: empty@ file.txt full@ own.txt sub\ sub\file.txt sub\full@;
shell moves: new: empty@ file.txt full@ own.txt sub\ sub\file.txt sub\full@;
shell moves link: app: empty@ file.txt own.txt sub\ sub\file.txt sub\full@; new: a link;
move folder link: app: empty@ file.txt new@ own.txt sub\ sub\file.txt sub\full@;
move file link: app: empty@ full@ new.txt own.txt sub\ sub\file.txt sub\full@;
move over file: app: empty@ file.txt own.txt@ sub\ sub\file.txt sub\full@;
move over link to the same: app: empty@ file.txt full@ own.txt sub\ sub\full@;
file over link: lost file.txt; app: empty@ file.txt full@ own.txt sub\ sub\full@;
new file: size of the real file: 4; app: empty@ file.txt full@ own.txt sub\ sub\file.txt sub\full@;
case of file: app: empty@ file.txt full@ OWN.txt sub\ sub\file.txt sub\full@;
case of folder: app: empty@ file.txt full@ own.txt Sub\ Sub\file.txt Sub\full@;
case of link: app: empty@ file.txt FULL@ own.txt sub\ sub\file.txt sub\full@;
case of replaced file: app: empty@ file.txt full@ Old.txt sub\ sub\file.txt sub\full@;
""",
    "device-names": """by device name: 0
with a similar device: 0
parts of the name: answered
""",
    "letter-case": """ASCII letters: 15 of 15 found, 15 changed
other letters: 15 of 15 found, 15 changed
a short name: 15 of 15 found, 15 changed
""",
    "mixed-text": "Arabic after Chinese: same\n"
    + "".join(f"{name}: label same, field same\n" for name in names_in("mixed-text.c"))
    + "".join(
        f"{name}: underline one line one line, strikeout one line one line\n" for name in names_in("mixed-text.c")
    ),
    "text-drawing": "".join(
        f"{name}: letters right, selection right, metafile right, mirrored right right right right, "
        "with lines right right right right, box right, cut off right, drawing modes right right, "
        "turned right right right right right right\n"
        for name in names_in("text-drawing.c")
    )
    + """order: 0 1 2 6 5 4 3 7 8 9
cut off without a box: 80070057
syllables that begin with a vowel: right right right right right right right
""",
    "scaled-text": "".join(
        f"{name}: letters right underline right strikeout right background right distances right\n"
        for name in (
            "scale 2",
            "scale 3/2",
            "scale 1/4",
            "scale 4",
            "Y axis upward",
            "Y axis upward, scale 1/10",
            "scale 1/2 turned by 30",
            "scale 2 turned by 200",
            "scale 2 x 1 turned by 30",
            "scale 2 x 1 turned by 90",
            "scale 1/2 x 2 turned by 200",
        )
    )
    + "".join(
        f"world turned by {angle}: letters right underline right strikeout right background right distances right "
        "box right cut off right everything right\n"
        for angle in (0, 30, 90, 200)
    )
    + "".join(
        f"extent in scale {scale} turned by {angle}: right\n"
        for angle in (0, 30, 90, 200)
        for scale in ("2 x 1", "1 x 2")
    ),
    "attributes": """create: 0 1 2 3 4 5 6 7
change 0: 0 1 2 3 4 5 6 7
change 1: 0 1 2 3 4 5 6 7
change 2: 0 1 2 3 4 5 6 7
change 3: 0 1 2 3 4 5 6 7
change 4: 0 1 2 3 4 5 6 7
change 5: 0 1 2 3 4 5 6 7
change 6: 0 1 2 3 4 5 6 7
change 7: 0 1 2 3 4 5 6 7
change the time: 0 1 2 3 4 5 6 7
copy: 0 1 2 3 4 5 6 7
copy over a file: 0 1 2 3 4 5 6 7
overwrite: 0 1 2 3 4 5 6 7
replace a read-only file: 0 1 2 3 4 5 6 7
""",
}
# Windows 11 itself empties the folder that a link leads to here. NeoDesk keeps the files.
EMPTIED_BY_WINDOWS = re.compile("^(script|DelNode):$", re.MULTILINE)
PREFIX_SOURCE = PROBES.parents[2] / "crates/neodesk-compat-core/src/prefix.rs"
ARCHITECTURES = ("x86_64", "i686")
SECONDS = 20


def build_programs(folder: Path, programs: dict[str, list[str]]) -> None:
    """Build the named programs into this folder, for 64-bit and 32-bit Windows."""
    for architecture in ARCHITECTURES:
        compiler = shutil.which(f"{architecture}-w64-mingw32-gcc")
        if compiler is None:
            sys.exit(f"windows-answers.py needs {architecture}-w64-mingw32-gcc")
        for name, libraries in programs.items():
            source = PROBES / f"{name}.c"
            program = folder / f"{name}-{architecture}.exe"
            command = [compiler, "-Wall", "-Wextra", "-Werror", str(source), *libraries, "-o", str(program)]
            subprocess.run(command, check=True)  # noqa: S603


def build(folder: Path) -> None:
    """Build every program into this folder, for 64-bit and 32-bit Windows."""
    build_programs(folder, {**LIBRARIES, **TWO_OUTPUT_LIBRARIES})


def wineserver_for(wine: str) -> Path:
    """Return the wineserver matching this wine binary (installed or build tree)."""
    sibling = Path(wine).with_name("wineserver")
    if sibling.exists():
        return sibling
    build_server = Path(wine).with_name("server") / "wineserver"
    return build_server if build_server.exists() else sibling


def lay_out_links(folder: Path) -> None:
    """Make real files and links to them, once for every case of links.c."""
    for program in folder.glob("links-*.exe"):
        for number in range(LINK_CASES):
            case = program.with_suffix("") / str(number)
            shutil.rmtree(case, ignore_errors=True)  # from the last time in this folder
            home, app = case / "home", case / "app"
            for path in (home / "full" / "deep", home / "empty", app / "sub"):
                path.mkdir(parents=True)
            for path in (
                home / "file.txt",
                home / "full" / "in.txt",
                home / "full" / "deep" / "d.txt",
                app / "own.txt",
            ):
                path.write_text("text", encoding="utf-8")
            for place in (app, app / "sub"):
                (place / "file.txt").symlink_to(home / "file.txt")
                (place / "full").symlink_to(home / "full", target_is_directory=True)
            (app / "empty").symlink_to(home / "empty", target_is_directory=True)


def answers(before: list[str], folder: Path) -> dict[str, str]:
    """Run every program in this folder at the same time and return what each one printed."""
    lay_out_links(folder)
    running = {}
    for name in sorted(LIBRARIES):
        for architecture in ARCHITECTURES:
            program = folder / f"{name}-{architecture}.exe"
            if not program.exists():
                continue
            # A file, because a pipe stays open as long as a program that the ended one has started.
            with program.with_suffix(".txt").open("wb") as output:
                running[program] = subprocess.Popen(  # noqa: S603
                    [*before, str(program)],
                    cwd=folder,
                    stdin=subprocess.DEVNULL,
                    stdout=output,
                    stderr=subprocess.DEVNULL,
                )
    end = time.monotonic() + SECONDS
    printed = {}
    for program, run in running.items():
        note = ""
        try:
            run.wait(timeout=max(end - time.monotonic(), 0))
        except subprocess.TimeoutExpired:
            run.kill()
            run.wait()
            note = f"still running after {SECONDS} seconds\n"
        printed[program.stem] = program.with_suffix(".txt").read_text(encoding="utf-8") + note
    return printed


def linked_fonts() -> list[str]:
    """Return the fonts that NeoDesk gives to Windows apps for characters that the font of a text does not have."""
    source = PREFIX_SOURCE.read_text(encoding="utf-8")
    found = re.search(r"const LINKED_FONTS: \[&str; \d+\] = \[(.*?)\];", source, re.DOTALL)
    if found is None:
        sys.exit(f"no LINKED_FONTS in {PREFIX_SOURCE}")
    return re.findall(r'"([^"]+)"', found[1])


def with_wine(wine: str, folder: Path) -> dict[str, str]:
    """Run the programs with Wine in a new prefix, with the settings of NeoDesk for crashes and fonts."""
    build(folder)
    os.environ |= {"WINEPREFIX": str(folder / "prefix"), "WINEDEBUG": "-all"}
    commands = [["wineboot", "--init"]]
    for software in ("Software", r"Software\Wow6432Node"):
        key = rf"HKLM\{software}\Microsoft\Windows NT\CurrentVersion\AeDebug"
        commands += [
            ["reg", "add", key, "/v", value, "/d", data, "/f"] for value, data in (("Auto", "0"), ("Debugger", ""))
        ]
    key = r"HKLM\Software\Microsoft\Windows NT\CurrentVersion\FontLink\SystemLink"
    commands.append(["reg", "add", key, "/v", "Tahoma", "/t", "REG_MULTI_SZ", "/d", r"\0".join(linked_fonts()), "/f"])
    try:
        for command in commands:
            subprocess.run(  # noqa: S603
                [wine, *command], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True
            )
        # A drive of Windows, because a Linux folder has no access list that a file could inherit.
        drive = folder / "prefix" / "drive_c" / "answers"
        drive.mkdir()
        for program in folder.glob("*.exe"):
            shutil.copy(program, drive)
        return answers([wine], drive)
    finally:
        subprocess.run([wineserver_for(wine), "-k"], check=False)  # noqa: S603


def start_headless_sway(sway_bin: str, folder: Path, env: dict[str, str]) -> subprocess.Popen[bytes]:
    """Start headless sway with two outputs and populate WAYLAND_DISPLAY in env."""
    runtime = folder / "sway-runtime"
    runtime.mkdir(mode=0o700)
    sway_config = folder / "sway.cfg"
    sway_config.write_text("xwayland disable\n", encoding="utf-8")
    env.update(
        {
            "XDG_RUNTIME_DIR": str(runtime),
            "WLR_BACKENDS": "headless",
            "WLR_LIBINPUT_NO_DEVICES": "1",
            "WLR_HEADLESS_OUTPUTS": "2",
            "SWAYSOCK": str(runtime / "sway.sock"),
        }
    )
    sway = subprocess.Popen(  # noqa: S603
        [sway_bin, "-c", str(sway_config)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline:
        if (runtime / "sway.sock").exists():
            displays = [p.name for p in runtime.glob("wayland-*") if p.suffix != ".lock"]
            if displays:
                env["WAYLAND_DISPLAY"] = displays[0]
                return sway
        time.sleep(0.1)
    sway.terminate()
    sway.wait(timeout=5)
    sys.exit("headless sway did not expose a Wayland display")


def run_two_output_pair(
    wine: str,
    swaymsg_bin: str,
    folder: Path,
    env: dict[str, str],
    scales: tuple[str, str],
) -> dict[str, str]:
    """Configure the two headless outputs to scales and run the probe for both architectures."""
    scale1, scale2 = scales
    server = wineserver_for(wine)
    second_x = str(round(1600 / float(scale1)))
    for args in (
        ["output", "HEADLESS-1", "resolution", "1600x900", "position", "0", "0", "scale", scale1],
        ["output", "HEADLESS-2", "resolution", "1920x1080", "position", second_x, "0", "scale", scale2],
    ):
        subprocess.run(  # noqa: S603
            [swaymsg_bin, "-s", env["SWAYSOCK"], *args],
            env=env,
            stdout=subprocess.DEVNULL,
            check=True,
        )
    time.sleep(0.2)

    printed: dict[str, str] = {}
    for architecture in ARCHITECTURES:
        program = folder / f"mixed-scale-monitors-{architecture}.exe"
        key = f"mixed-scale-monitors ({scale1}/{scale2})-{architecture}"
        try:
            run = subprocess.run(  # noqa: S603
                [wine, str(program)],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=SECONDS,
                check=False,
            )
            printed[key] = run.stdout
        except subprocess.TimeoutExpired:
            printed[key] = f"still running after {SECONDS} seconds\n"
        finally:
            subprocess.run([server, "-k"], env=env, check=False)  # noqa: S603
    return printed


def with_wine_two_outputs(wine: str, folder: Path) -> dict[str, str]:
    """Run mixed-scale-monitors across all five scale pairs on a headless two-output Wayland compositor."""
    sway_bin = shutil.which("sway")
    swaymsg_bin = shutil.which("swaymsg")
    if sway_bin is None or swaymsg_bin is None:
        sys.exit("windows-answers.py needs sway and swaymsg for two-output checks")

    build_programs(folder, TWO_OUTPUT_LIBRARIES)
    env = os.environ.copy()
    env.update({"WINEPREFIX": str(folder / "prefix-two-outputs"), "WINEDEBUG": "-all", "DISPLAY": ""})
    sway = start_headless_sway(sway_bin, folder, env)
    server = wineserver_for(wine)
    printed: dict[str, str] = {}
    try:
        for command in (
            ["wineboot", "--init"],
            ["reg", "add", r"HKCU\Software\Wine\Drivers", "/v", "Graphics", "/d", "wayland", "/f"],
        ):
            subprocess.run(  # noqa: S603
                [wine, *command], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True
            )
        subprocess.run([server, "-k"], env=env, check=False)  # noqa: S603
        for scales in TWO_OUTPUT_EXPECTED:
            printed.update(run_two_output_pair(wine, swaymsg_bin, folder, env, scales))
        return printed
    finally:
        subprocess.run([server, "-k"], env=env, check=False)  # noqa: S603
        sway.terminate()
        try:
            sway.wait(timeout=5)
        except subprocess.TimeoutExpired:
            sway.kill()
            sway.wait()


def compare_two_outputs(printed: dict[str, str]) -> int:
    """Print every mixed-scale pair with its result, and return how many differ from Windows."""
    wrong = 0
    for (scale1, scale2), expected in TWO_OUTPUT_EXPECTED.items():
        label = f"mixed-scale-monitors ({scale1}/{scale2})"
        for architecture in ARCHITECTURES:
            here = printed.get(f"{label}-{architecture}", "no such program\n")
            wrong += here != expected
            sys.stdout.write(f"{'ok   ' if here == expected else 'WRONG'} {label} {architecture}\n")
            if here != expected:
                sys.stdout.write(f"--- Windows 11\n{expected}--- here\n{here}\n")
    return wrong


def compare(printed: dict[str, str]) -> int:
    """Print every program with its result, and return how many differ from Windows."""
    wrong = 0
    for name, expected in EXPECTED.items():
        for architecture in ARCHITECTURES:
            here = printed.get(f"{name}-{architecture}", "no such program\n")
            wrong += here != expected
            sys.stdout.write(f"{'ok   ' if here == expected else 'WRONG'} {name} {architecture}\n")
            if here != expected:
                sys.stdout.write(f"--- Windows 11\n{expected}--- here\n{here}\n")
    return wrong


def main() -> int:
    """Return 1 when a program prints something else than on Windows."""
    if sys.argv[1:2] == ["--build"]:
        build(Path(sys.argv[2]))
        return 0
    if sys.argv[1:2] == ["--windows"]:
        EXPECTED["links"] = EMPTIED_BY_WINDOWS.sub(
            r"\1: lost full\\in.txt; lost full\\deep; lost full\\deep\\d.txt;", EXPECTED["links"]
        )
        return int(compare(answers([], Path(sys.argv[2]))) > 0)
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    cache.mkdir(parents=True, exist_ok=True)
    if sys.argv[1:2] == ["--two-outputs"]:
        wine = (sys.argv[2:3] or ["/usr/bin/wine"])[0]
        with tempfile.TemporaryDirectory(dir=cache, prefix="windows-answers.") as name:
            return int(compare_two_outputs(with_wine_two_outputs(wine, Path(name))) > 0)
    wine = (sys.argv[1:2] or ["/usr/bin/wine"])[0]
    with tempfile.TemporaryDirectory(dir=cache, prefix="windows-answers.") as name:
        folder = Path(name)
        wrong = compare(with_wine(wine, folder))
        wrong += compare_two_outputs(with_wine_two_outputs(wine, folder))
        return int(wrong > 0)


if __name__ == "__main__":
    sys.exit(main())
