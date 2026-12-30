#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Run small Windows programs with Wine and compare what they print with Windows 11.

Usage: windows-answers.py [WINE]            on Linux: builds the programs and runs them with Wine
       windows-answers.py --windows FOLDER  on Windows: runs the programs that were built before
       windows-answers.py --build FOLDER    on Linux: only builds them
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
    "new-fonts": ["-lgdi32", "-ladvapi32"],
    "font-versions": ["-lgdi32"],
    "font-names": ["-lgdi32", "-ldwrite"],
    "font-weights": ["-lgdi32"],
    "standard-handles": [],
    "letters": ["-lgdi32"],
    "text-threads": ["-lgdi32", "-lusp10"],
    "links": ["-lshell32"],
    "device-names": [],
    "letter-case": [],
    "mixed-text": ["-lgdi32", "-lusp10"],
    "text-drawing": ["-lgdi32", "-lusp10"],
    "scaled-text": ["-lgdi32"],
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
    "new-fonts": """this program looks: 0, here 0, new program 0
this program adds: 1, here 1, new program 1
another program adds: 1, here 1, new program 1
this program removes: 1, here 1, new program 1
another program removes: 1, here 0, new program 0
this program removes: 0, here 0, new program 0
another program adds: 1, here 1, new program 1
this program removes: 1, here 0, new program 0
this program adds for itself: 1, here 1, new program 0
this program removes: 0, here 1, new program 0
another program removes for itself: 0, here 1, new program 0
this program adds: 1, here 1, new program 1
this program removes for itself: 1, here 1, new program 1
another program removes: 1, here 0, new program 0
another program adds for itself: 1, here 0, new program 0
""",
    "font-versions": """ +1 for all: 1 +2 for all: 1 -2: 1 +2 for all: 1 -1: 2 +1 for all: 2 -2: 1 -1: 0
 +2 for all: 2 +1 for all: 2 -1: 2 +1 for all: 2 -2: 1 +2 for all: 1 -1: 2 -2: 0
 +1 for all: 1 +2 own: 2 -2: 1 +2 own: 2 -1: 2 +1 for all: 2 -2: 1 -1: 0
 +2 for all: 2 +1 own: 1 -1: 2 +1 own: 1 -2: 1 +2 for all: 1 -1: 2 -2: 0
 +1 for all: 1 +2 memory: 2 -2: 1 +2 memory: 2 -1: 2 +1 for all: 2 -2: 1 -1: 0
 +2 for all: 2 +1 memory: 1 -1: 2 +1 memory: 1 -2: 1 +2 for all: 1 -1: 2 -2: 0
 +1 own: 1 +2 own: 1 -2: 1 +2 own: 1 -1: 2 +1 own: 2 -2: 1 -1: 0
 +2 own: 2 +1 own: 2 -1: 2 +1 own: 2 -2: 1 +2 own: 1 -1: 2 -2: 0
 +1 own: 1 +2 memory: 1 -2: 1 +2 memory: 1 -1: 2 +1 own: 2 -2: 1 -1: 0
 +2 own: 2 +1 memory: 2 -1: 2 +1 memory: 2 -2: 1 +2 own: 1 -1: 2 -2: 0
 +1 memory: 1 +2 memory: 1 -2: 1 +2 memory: 1 -1: 2 +1 memory: 2 -2: 1 -1: 0
 +2 memory: 2 +1 memory: 2 -1: 2 +1 memory: 2 -2: 1 +2 memory: 1 -1: 2 -2: 0
 +3 for all: 3 +1 for all: 3 +2 memory: 2 -3: 2 -2: 1 -1: 0
 +1 for all: 1 +2 for all: 1 1 renewed: 2 2 renewed: 1 1 renewed: 2 -2: 3 -1: 0
""",
    "font-weights": """300
  upright 1:300/300 451:300/700
  italic  1:300/300i 451:300/700i
  unusual 0:300/300 -2147483648:300/700
600
  upright 1:600/600 751:600/700
  italic  1:600/600i 751:600/700i
  unusual 0:600/600 -2147483648:600/700
900b
  upright 1:900b/900
  italic  1:900b/700i
  unusual 0:900b/900
400 700b
  upright 1:400/400 551:400/700 612:700b/700
  italic  1:400/400i 551:400/700i 612:700b/700i
  unusual 0:400/400 -2147483648:700b/700
700b 400
  upright 1:400/400 550:700b/700 551:400/700 609:700b/700
  italic  1:400/400i 550:700b/700i 551:400/700i 609:700b/700i
  unusual 0:400/400 -2147483648:700b/700
300 400
  upright 1:300/300 351:400/400 451:300/700 551:400/700
  italic  1:300/300i 351:400/400i 451:300/700i 551:400/700i
  unusual 0:400/400 -1:300/300 -2147483648:400/700
400 600
  upright 1:400/400 502:600/600 551:400/700 562:600/600 751:600/700
  italic  1:400/400i 502:600/600i 551:400/700i 562:600/600i 751:600/700i
  unusual 0:400/400 -2147483648:600/700
400 900b
  upright 1:400/400 551:400/700 711:900b/900
  italic  1:400/400i 551:400/700i 711:900b/700i
  unusual 0:400/400 -2147483648:900b/900
400 700b 400i
  upright 1:400/400 551:400/700 612:700b/700
  italic  1:400i/400i 551:400i/700i 612:700b/700i
  unusual 0:400/400 -2147483648:700b/700
400 700b 400i 700bi
  upright 1:400/400 551:400/700 612:700b/700
  italic  1:400i/400i 551:400i/700i 612:700bi/700i
  unusual 0:400/400 -2147483648:700b/700
""",
    "font-names": """four styles
  Zz
    Regular 400/5/0
    Italic 400/5/2
    Bold 700/5/0
    Bold Italic 700/5/2
    Oblique 400/5/1 made 2
    Bold Oblique 700/5/1 made 2
one style
  Zz
    Regular 400/5/0
    Oblique 400/5/1 made 2
    Bold 700/5/0 made 1
    Bold Oblique 700/5/1 made 3
weight in the family
  Zz
    Light 300/5/0
    Regular 400/5/0
    Black 900/5/0
    Light Oblique 300/5/1 made 2
    Oblique 400/5/1 made 2
    Black Oblique 900/5/1 made 2
typographic names
  Zz
    Regular 400/5/0
    Semibold 600/5/0
    Oblique 400/5/1 made 2
    Semibold Oblique 600/5/1 made 2
  Zz Semilight
    Italic 350/5/2
    Italic Bold 700/5/2 made 1
narrow
  Zz
    Regular 400/5/0
    Narrow 400/3/0
    Narrow Bold 700/3/0
    Oblique 400/5/1 made 2
    Narrow Oblique 400/3/1 made 2
    Bold 700/5/0 made 1
    Bold Oblique 700/5/1 made 3
    Narrow Bold Oblique 700/3/1 made 2
other words
  Zz Rounded MT
    Bold 700/5/0
    Bold Oblique 700/5/1 made 2
  Zz Book
    Regular 400/5/0
    Oblique 400/5/1 made 2
    Bold 700/5/0 made 1
    Bold Oblique 700/5/1 made 3
italic in the family
  Zz Old
    Italic 400/5/2
    Italic Bold 700/5/2 made 1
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
}
# Windows 11 itself empties the folder that a link leads to here. NeoDesk keeps the files.
EMPTIED_BY_WINDOWS = re.compile("^(script|DelNode):$", re.MULTILINE)
PREFIX_SOURCE = PROBES.parents[2] / "crates/neodesk-compat-core/src/prefix.rs"
ARCHITECTURES = ("x86_64", "i686")
SECONDS = 20


def build(folder: Path) -> None:
    """Build every program into this folder, for 64-bit and 32-bit Windows."""
    for architecture in ARCHITECTURES:
        compiler = shutil.which(f"{architecture}-w64-mingw32-gcc")
        if compiler is None:
            sys.exit(f"windows-answers.py needs {architecture}-w64-mingw32-gcc")
        for name, libraries in LIBRARIES.items():
            source = PROBES / f"{name}.c"
            program = folder / f"{name}-{architecture}.exe"
            command = [compiler, "-Wall", "-Wextra", "-Werror", str(source), *libraries, "-o", str(program)]
            subprocess.run(command, check=True)  # noqa: S603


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
    for program in sorted(folder.glob("*.exe")):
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
    fonts = re.findall(r'"([^"]+)"', found[1])
    # NeoDesk puts the Chinese, Japanese and Korean fonts in second place, in the order of the user's language.
    fonts.insert(1, "NotoSansCJK-Regular.ttc,Noto Sans CJK JP")
    return fonts


# Windows reads the list of installed fonts only when it starts, so new-fonts.c looks at that part only with Wine.
INSTALLED_FONTS = """installed: new program 1, next program 1
not installed any more: new program 0
"""


def with_wine(wine: str, folder: Path) -> dict[str, str]:
    """Run the programs with Wine in a new prefix, with the settings of NeoDesk for crashes and fonts."""
    EXPECTED["new-fonts"] += INSTALLED_FONTS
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
        subprocess.run([Path(wine).with_name("wineserver"), "-k"], check=False)  # noqa: S603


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
    with tempfile.TemporaryDirectory(dir=cache, prefix="windows-answers.") as name:
        return int(compare(with_wine(sys.argv[1] if len(sys.argv) > 1 else "/usr/bin/wine", Path(name))) > 0)


if __name__ == "__main__":
    sys.exit(main())
