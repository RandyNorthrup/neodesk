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
    "new-fonts": ["-lgdi32", "-ladvapi32"],
    "fonts-at-once": ["-lgdi32"],
    "font-versions": ["-lgdi32"],
    "font-names": ["-lgdi32", "-ldwrite"],
    "font-choice": ["-lgdi32"],
    "font-weights": ["-lgdi32"],
    "font-sizes": ["-lgdi32"],
    "letter-boxes": ["-lgdi32"],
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
    "start-minimized": ["-lgdi32"],
    "window-metrics": ["-Wl,--major-subsystem-version=6,--minor-subsystem-version=0"],
    "window-metrics-old": ["-Wl,--major-subsystem-version=5,--minor-subsystem-version=2"],
    "message-box": ["-lgdi32"],
    "end-dialog": [],
    "two-sizes": ["-lgdi32"],
    "link-control": ["-lgdi32"],
    "free-library": [],
    "caption-buttons": ["-lgdi32"],
}
# Programs that bring libraries of their own: the name of each one, and the one that it is linked to.
# They come from the same source as the program.
OWN_LIBRARIES: dict[str, dict[str, str | None]] = {
    "free-library": {"used": None, "user": "used", "keeper": "used"},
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
SAME_SOURCE = {"window-metrics-old": "window-metrics"}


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
    "fonts-at-once": """the other program added and removed all fonts: yes
this one went on with its own font: yes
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
    "font-sizes": """font 0: flags 80, slope 1000 0, angle 0, smallest 5, capitals 1024, small 512
  other line 1700 -300 97, small letters 1301 1202 at 31 153 and -41 754
  0:16+3/16,11,8 1:2+0/2,1,1 2:2+0/2,1,1 3:3+1/3,2,1 5:4+1/4,3,2
  8:7+1/7,4,3 9:7+2/7,5,4 10:8+2/8,6,4 11:9+2/9,6,5 12:10+2/10,7,5
  13:11+2/11,7,6 14:12+2/12,8,6 15:12+3/12,8,7 16:13+3/13,9,7 17:14+3/14,10,7
  18:15+3/15,10,8 19:16+3/16,11,8 20:17+3/17,11,9 21:17+4/17,12,9 22:18+4/18,12,10
  23:19+4/19,13,10 24:20+4/20,13,10 25:21+4/21,14,11 26:22+4/22,15,11 27:22+5/22,15,12
  28:23+5/23,16,12 29:24+5/24,16,13 30:25+5/25,17,13 31:26+5/26,17,14 32:27+5/27,18,14
  35:29+6/29,20,15 36:30+6/30,20,16 37:31+6/31,21,16 38:31+6/31,21,17 44:36+8/36,25,19
  57:47+10/47,32,25 58:48+10/48,33,25 75:62+13/62,42,33 76:63+13/63,43,33 77:64+13/64,43,34
  80:66+14/66,45,35 99:82+17/82,55,43 100:83+17/83,56,44 130:108+22/108,73,57 254:211+43/210,142,111
  255:211+44/211,143,111 256:212+44/212,143,112 300:249+51/249,168,131 -1:2+0/2,1,1 -2:2+0/2,1,1
  -8:8+2/8,5,4 -12:12+2/12,8,6 -31:31+6/31,21,16 -254:254+52/254,172,134
font 1: flags 40, slope 1000 100, angle -57, smallest 6, capitals 1024, small 512
  other line 1701 -301 97, small letters 1301 1202 at 31 153 and -41 754
  0:15+5/16 1:2+1/2 2:1+1/1 3:2+1/2 5:4+1/4
  8:6+2/6 9:7+2/7 10:7+3/8 11:7+3/8 12:9+3/9
  13:9+3/10 14:10+4/11 15:10+4/11 16:12+4/12 17:12+4/13
  18:13+5/14 19:13+5/14 20:15+5/15 21:15+5/16 22:16+6/17
  23:16+6/17 24:18+6/18 25:18+6/19 26:19+7/20 27:20+7/21
  28:20+8/22 29:21+8/23 30:21+8/23 31:23+8/24 32:23+9/25
  35:26+9/27 36:26+10/28 37:27+10/29 38:27+10/29 44:32+12/34
  57:41+15/44 58:43+15/45 75:55+20/59 76:55+20/59 77:55+20/59
  80:58+21/62 99:71+26/77 100:73+27/78 130:95+35/102 254:186+68/200
  255:186+69/201 256:187+69/202 300:219+81/236 -1:2+1/2 -2:2+1/2
  -8:7+3/8 -12:12+4/12 -31:29+11/31 -254:236+87/254
font 2: flags 80, slope 1000 200, angle -125, smallest 7, capitals 1024, small 512
  other line 1702 -302 97, small letters 1301 1202 at 31 153 and -41 754
  0:15+5/16 1:2+1/2 2:1+1/1 3:2+1/2 5:4+1/4
  8:6+2/5 9:7+2/6 10:7+3/8 11:7+3/8 12:9+3/9
  13:10+4/10 14:10+4/11 15:10+4/11 16:12+4/12 17:12+4/13
  18:13+5/14 19:14+5/15 20:15+5/16 21:15+5/16 22:16+6/17
  23:16+6/17 24:18+6/18 25:18+7/20 26:19+7/20 27:20+7/21
  28:20+8/22 29:21+8/23 30:21+8/23 31:23+8/24 32:23+9/25
  35:26+9/27 36:26+10/28 37:27+10/29 38:28+10/30 44:32+12/34
  57:42+15/45 58:42+16/45 75:55+20/59 76:56+20/60 77:56+21/61
  80:58+22/63 99:72+27/78 100:73+27/79 130:95+35/102 254:186+68/200
  255:186+69/201 256:187+69/202 300:219+81/236 -1:2+1/2 -2:2+1/2
  -8:7+3/8 -12:12+4/12 -31:29+11/31 -254:236+87/254
font 3: flags 40, slope 1000 300, angle -167, smallest 8, capitals 1024, small 512
  other line 1703 -303 97, small letters 1301 1202 at 31 153 and -41 754
  0:18+4/16 1:2+0/2 2:2+0/2 3:2+1/2 5:4+1/4
  8:7+1/6 9:7+2/6 10:8+2/7 11:9+2/8 12:10+2/9
  13:11+2/9 14:12+3/10 15:12+3/11 16:13+3/12 17:14+3/12
  18:15+3/13 19:16+3/14 20:16+4/14 21:17+4/15 22:18+4/16
  23:19+4/17 24:20+4/17 25:21+4/18 26:21+5/19 27:22+5/20
  28:23+5/20 29:24+5/21 30:25+5/22 31:25+6/23 32:26+6/23
  35:29+6/25 36:30+6/26 37:30+7/27 38:31+7/28 44:36+8/32
  57:47+10/42 58:48+10/42 75:62+13/55 76:62+14/55 77:63+14/56
  80:66+14/58 99:81+18/72 100:82+18/73 130:107+23/95 254:209+45/186
  255:209+46/186 256:210+46/187 300:246+54/219 -1:2+0/2 -2:2+0/2
  -8:9+2/8 -12:13+3/12 -31:35+8/31 -254:285+62/254
font 4: flags 80, slope 1000 400, angle -218, smallest 9, capitals 1024, small 512
  other line 1704 -304 97, small letters 1301 1202 at 31 153 and -41 754
  0:12+3/16 1:1+0/2 2:2+0/2 3:2+1/3 5:4+1/5
  8:6+2/9 9:7+2/10 10:8+2/11 11:9+2/12 12:9+3/13
  13:10+3/14 14:11+3/15 15:12+3/16 16:13+3/17 17:13+4/18
  18:14+4/19 19:15+4/20,14,11 20:16+4/22,15,11 21:17+4/23,15,12 22:17+5/24,16,12
  23:18+5/25,17,13 24:19+5/26,17,14 25:20+5/27,18,14 26:21+5/28,19,15 27:21+6/29,20,15
  28:22+6/30,20,16 29:23+6/31,33,33 30:24+6/32,22,17 31:24+7/33,23,18 32:25+7/35,23,18
  35:28+7/38,26,20 36:28+8/39,26,20 37:29+8/40,27,21 38:30+8/41,28,22 44:35+9/47,32,25
  57:45+12/61,42,32 58:46+12/63,42,33 75:59+16/81,55,43 76:60+16/82,55,43 77:61+16/83,56,44
  80:63+17/86,58,45 99:78+21/107,72,56 100:79+21/108,73,57 130:103+27/140,95,74 254:201+53/274,185,144
  255:201+54/275,186,145 256:202+54/276,187,145 300:237+63/323,219,170 -1:1+0/2 -2:1+0/2
  -8:6+2/8 -12:9+2/12 -31:23+6/31,33,33 -254:186+50/254,172,134
font 5: flags 40, slope 1000 500, angle -266, smallest 10, capitals 1024, small 512
  other line 1705 -305 97, small letters 1301 1202 at 31 153 and -41 754
  0:14+0/16,11,8 1:2+0/2,1,1 2:2+0/2,1,1 3:3+0/3,2,2 5:5+0/6,4,3
  8:7+0/8,5,4 9:9+0/9,6,5 10:10+0/11,7,6 11:11+0/13,9,7 12:12+0/12,8,6
  13:12+0/14,9,7 14:14+0/15,10,8 15:15+0/17,11,9 16:15+0/17,11,9 17:17+0/18,12,9
  18:18+0/20,14,11 19:19+0/21,14,11 20:20+0/23,16,12 21:20+0/23,16,12 22:22+0/24,16,13
  23:23+0/26,18,14 24:23+0/26,18,14 25:25+0/27,18,14 26:25+0/29,20,15 27:27+0/30,20,16
  28:28+0/32,22,17 29:28+0/32,22,17 30:30+0/33,22,17 31:31+0/35,24,18 32:31+0/35,24,18
  35:35+0/39,26,21 36:36+0/41,28,22 37:36+0/41,28,22 38:38+0/42,28,22 44:44+0/50,34,26
  57:57+0/65,44,34 58:57+0/65,44,34 75:75+0/84,57,44 76:76+0/86,58,45 77:77+0/87,59,46
  80:80+0/90,61,47 99:99+0/111,75,58 100:99+0/113,76,60 130:130+0/147,99,77 254:254+0/289,195,152
  255:255+0/290,196,153 256:256+0/291,197,153 300:300+0/341,231,180 -1:2+0/2,1,1 -2:2+0/2,1,1
  -8:7+0/8,5,4 -12:12+0/12,8,6 -31:27+0/31,21,16 -254:223+0/254,172,134
""",
    "letter-boxes": """A:
    7:0+4+1 0,5 4x5  9:1+4+1 1,6 4x6  13:1+7+1 1,9 7x9
    20:1+11+2 1,14 11x14  33:2+18+2 2,24 18x24  50:3+27+4 3,36 27x36
    51:3+28+3 3,37 28x37  77:5+42+5 5,55 42x55  100:6+55+7 6,72 55x72
    101:6+55+7 6,72 55x72  151:10+81+11 10,108 81x108  230:15+124+17 15,165 124x165
A bold:
    7:0+5+1 0,5 5x5  9:1+5+1 1,6 5x6  13:1+8+1 1,9 8x9
    20:1+12+2 1,14 12x14  33:2+19+2 2,24 19x24  50:3+28+4 3,36 28x36
    51:3+29+3 3,37 29x37  77:5+43+5 5,55 43x55  100:6+56+7 6,72 56x72
    101:6+57+6 6,73 57x73  151:9+85+9 9,109 85x109  230:14+128+15 14,166 128x166
A slanted:
    7:0+6+-1 0,5 6x5  9:1+7+-2 1,6 7x6  13:1+10+-2 1,9 10x9
    20:1+16+-3 1,14 16x14  33:2+26+-6 2,24 26x24  50:3+39+-8 3,36 39x36
    51:3+40+-9 3,37 40x37  77:5+60+-13 5,55 60x55  100:6+79+-17 6,72 79x72
    101:6+80+-18 6,72 80x72  151:10+118+-26 10,108 118x108  230:15+180+-39 15,165 180x165
A bold slanted:
    7:0+7+-1 0,5 7x5  9:1+8+-2 1,6 8x6  13:1+11+-2 1,9 11x9
    20:1+17+-3 1,14 17x14  33:2+27+-6 2,24 27x24  50:3+40+-8 3,36 40x36
    51:3+42+-10 3,37 42x37  77:5+62+-14 5,55 62x55  100:6+80+-17 6,72 80x72
    101:6+81+-18 6,73 81x73  151:9+121+-27 9,109 121x109  230:14+183+-40 14,166 183x166
B:
    7:1+1+0 1,5 1x5  9:1+1+1 1,7 1x7  13:1+1+2 1,9 1x9
    20:2+1+3 2,14 1x14  33:4+1+4 4,24 1x24  50:6+2+6 6,36 2x36
    51:6+2+6 6,37 2x37  77:9+4+9 9,56 4x56  100:12+4+12 12,72 4x71
    101:12+4+13 12,73 4x72  151:17+8+18 17,109 8x108  230:27+10+28 27,166 10x165
B bold:
    7:1+2+0 1,5 2x5  9:1+2+1 1,7 2x7  13:1+2+2 1,9 2x9
    20:2+2+3 2,14 2x14  33:4+2+4 4,24 2x24  50:6+3+6 6,36 3x36
    51:6+4+5 6,37 4x37  77:9+5+9 9,56 5x56  100:11+7+11 11,73 7x72
    101:11+8+11 11,74 8x73  151:17+11+16 17,110 11x109  230:26+16+24 26,167 16x166
B slanted:
    7:1+2+-1 1,5 2x5  9:1+3+-1 1,7 3x7  13:2+3+-1 2,9 3x9
    20:2+6+-2 2,14 6x14  33:4+9+-4 4,24 9x24  50:6+14+-6 6,36 14x36
    51:6+15+-7 6,37 15x37  77:9+22+-9 9,56 22x56  100:12+29+-13 12,72 29x71
    101:12+29+-12 12,73 29x72  151:18+44+-19 18,109 44x108  230:27+67+-29 27,166 67x165
B bold slanted:
    7:1+3+-1 1,5 3x5  9:1+4+-1 1,7 4x7  13:2+4+-1 2,9 4x9
    20:2+7+-2 2,14 7x14  33:4+10+-4 4,24 10x24  50:6+15+-6 6,36 15x36
    51:6+17+-8 6,37 17x37  77:9+24+-10 9,56 24x56  100:12+31+-14 12,73 31x72
    101:12+32+-14 12,74 32x73  151:17+47+-20 17,110 47x109  230:27+70+-31 27,167 70x166
C:
    7:0+5+0 0,5 5x5  9:0+6+0 0,6 6x6  13:0+9+0 0,9 9x9
    20:0+14+0 0,14 14x14  33:0+23+0 0,23 23x23  50:1+33+1 1,35 33x35
    51:1+34+1 1,36 34x36  77:1+52+1 1,55 52x55  100:1+67+2 1,71 67x71
    101:1+68+2 1,72 68x72  151:2+101+3 2,107 101x106  230:3+154+4 3,163 154x162
C bold:
    7:0+6+0 0,5 6x5  9:0+7+0 0,6 7x6  13:0+10+0 0,9 10x9
    20:0+15+0 0,14 15x14  33:0+24+0 0,23 24x23  50:1+34+1 1,35 34x35
    51:1+35+1 1,36 35x36  77:1+53+1 1,55 53x55  100:1+69+1 1,71 69x71
    101:1+70+1 1,72 70x72  151:2+103+2 2,108 103x108  230:3+156+3 3,164 156x163
C slanted:
    7:2+4+-1 2,5 4x5  9:2+6+-2 2,6 6x6  13:3+9+-3 3,9 9x9
    20:5+13+-4 5,14 13x14  33:8+22+-7 8,23 22x23  50:13+33+-11 13,35 33x35
    51:13+34+-11 13,36 34x36  77:19+52+-17 19,55 52x55  100:25+67+-22 25,71 67x71
    101:25+68+-22 25,72 68x72  151:38+102+-34 38,107 102x106  230:58+154+-51 58,163 154x162
C bold slanted:
    7:2+5+-1 2,5 5x5  9:2+7+-2 2,6 7x6  13:3+10+-3 3,9 10x9
    20:5+14+-4 5,14 14x14  33:8+23+-7 8,23 23x23  50:13+34+-11 13,35 34x35
    51:13+35+-11 13,36 35x36  77:19+53+-17 19,55 53x55  100:25+69+-23 25,71 69x71
    101:25+70+-23 25,72 70x72  151:37+104+-34 37,108 104x108  230:57+157+-52 57,164 157x163
D:
    7:0+3+1 0,6 3x8  9:0+4+1 0,8 4x10  13:1+5+1 1,12 5x15
    20:1+9+1 1,19 9x23  33:2+14+1 2,31 14x38  50:2+22+2 2,46 22x57
    51:2+22+3 2,47 22x58  77:4+33+4 4,71 33x88  100:5+43+5 5,93 43x115
    101:5+43+5 5,94 43x116  151:7+65+8 7,140 65x173  230:11+99+11 11,213 99x264
D bold:
    7:0+4+1 0,6 4x8  9:0+5+1 0,8 5x10  13:1+6+1 1,12 6x15
    20:1+10+1 1,19 10x23  33:2+15+1 2,31 15x38  50:2+23+2 2,46 23x57
    51:2+24+2 2,47 24x58  77:4+34+4 4,71 34x88  100:5+45+4 5,93 45x115
    101:5+46+3 5,94 46x116  151:7+68+6 7,140 68x173  230:11+102+9 11,213 102x264
D slanted:
    7:-1+7+-2 -1,6 7x8  9:-1+9+-3 -1,8 9x10  13:-1+12+-4 -1,12 12x15
    20:-1+19+-7 -1,19 19x23  33:-2+31+-12 -2,31 31x38  50:-4+48+-18 -4,46 48x57
    51:-4+49+-18 -4,47 49x58  77:-6+74+-27 -6,71 74x88  100:-7+95+-35 -7,93 95x115
    101:-7+96+-36 -7,94 96x116  151:-11+144+-53 -11,140 144x173  230:-17+220+-82 -17,213 220x264
D bold slanted:
    7:-1+8+-2 -1,6 8x8  9:-1+10+-3 -1,8 10x10  13:-1+13+-4 -1,12 13x15
    20:-1+20+-7 -1,19 20x23  33:-2+32+-12 -2,31 32x38  50:-4+49+-18 -4,46 49x57
    51:-4+50+-18 -4,47 50x58  77:-6+75+-27 -6,71 75x88  100:-7+97+-36 -7,93 97x115
    101:-8+99+-37 -8,94 99x116  151:-11+145+-53 -11,140 145x173  230:-17+222+-83 -17,213 222x264
C turned 90:
    33:-23,23 23x23  50:-35,34 35x33  51:-36,35 36x34
    77:-55,53 55x52  100:-71,68 71x67  101:-72,69 72x68
    151:-107,103 106x101  230:-163,157 162x154
C bold slanted turned 90:
    33:-23,31 23x23  50:-35,47 35x34  51:-36,48 36x35
    77:-55,72 55x53  100:-71,94 71x69  101:-72,95 72x70
    151:-108,141 108x104  230:-164,214 163x157
C bold turned 180:
    33:-24,0 24x23  50:-35,0 34x35  51:-36,0 35x36
    77:-54,0 53x55  100:-70,0 69x71  101:-71,0 70x72
    151:-105,0 103x108  230:-159,-1 156x163
C bold turned 270:
    33:0,0 23x24  50:0,-1 35x34  51:0,-1 36x35
    77:0,-1 55x53  100:0,-1 71x69  101:0,-1 72x70
    151:0,-2 108x103  230:1,-3 163x156
108 of 108 bold letters are thin ones drawn again
widths exact, normal and bold:
    7:5/6,2/3,5/6  9:6/7,3/4,6/7  13:9/10,4/5,9/10  20:14/15,6/7,14/15
    33:22/23,9/10,23/24  50:34/35,14/15,35/36  51:34/35,14/15,36/37  77:52/53,22/23,54/55
    100:68/69,28/29,70/71  101:68/69,29/30,71/72  151:102/103,43/44,106/107  230:156/157,65/66,161/162
widths of whole letter sizes, normal and bold:
    7:5/6,2/3,5/6  9:6/7,3/4,6/7  13:9/10,4/5,9/10  20:14/15,6/7,14/15
    33:22/23,9/10,23/24  50:34/35,14/15,35/36  51:34/35,14/15,36/36  77:52/52,22/22,54/54
    100:68/68,28/29,70/70  101:68/68,29/29,71/70  151:102/101,43/43,106/104  230:156/154,65/65,161/159
widths partly scaled, normal and bold:
    7:5/6,2/3,5/6  9:6/7,3/4,6/7  13:9/10,4/5,9/10  20:14/15,6/7,14/15
    33:22/23,9/10,23/24  50:34/35,14/15,35/36  51:34/35,14/15,36/36  77:52/53,22/22,54/54
    100:68/69,28/29,70/70  101:68/69,29/30,71/70  151:102/103,43/44,106/104  230:156/157,65/66,161/159
widths partly in a table, normal and bold:
    7:5/6,2/3,5/6  9:6/7,3/4,6/7  13:9/10,4/5,9/10  20:14/15,6/7,14/15
    33:22/23,9/10,23/24  50:34/35,14/15,35/36  51:34/35,14/15,36/36  77:57/58,27/28,59/60
    100:73/74,33/34,75/76  101:68/68,29/29,71/70  151:102/101,43/43,106/104  230:156/154,65/65,161/159
a mark without a width and a very narrow letter, bold: 0,0 0,2 0,0 0,2 0,0 0,2 0,0 6,0
the font with bold widths of its own: yes
""",
    "font-choice": """Zz Western
  0: Zz Western, Zz Western, Zz Western, Zz Western
  1: Zz Western (0), Zz Western (0), Zz Western (0), Zz Western (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Arial, Times New Roman, Courier New, Consolas
Zz Japanese
  0: Zz Japanese, Zz Japanese, Zz Japanese, Zz Japanese
  1: Zz Japanese (0), Zz Japanese (0), Zz Japanese (0), Zz Japanese (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: Zz Japanese, Zz Japanese, Zz Japanese
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Arial, Times New Roman, Courier New, Consolas
Zz Dos
  0: Zz Dos, Zz Dos, Zz Dos, Zz Dos
  1: Zz Dos (0), Zz Dos (0), Zz Dos (0), Zz Dos (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Arial, Times New Roman, Courier New, Consolas
Zz Dos Page
  0: Zz Dos Page, Zz Dos Page, Zz Dos Page, Zz Dos Page
  1: Zz Dos Page (0), Zz Dos Page (0), Zz Dos Page (0), Zz Dos Page (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Zz Dos Page, Zz Dos Page, Zz Dos Page, Zz Dos Page
Zz Other Page
  0: Zz Other Page, Zz Other Page, Zz Other Page, Zz Other Page
  1: Zz Other Page (0), Zz Other Page (0), Zz Other Page (0), Zz Other Page (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Arial, Times New Roman, Courier New, Consolas
Zz Sign
  0: Arial, Times New Roman, Courier New, Courier New
  1: Zz Sign (2), Zz Sign (2), Zz Sign (2), Zz Sign (2)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Zz Sign, Zz Sign, Zz Sign, Zz Sign
  255: Arial, Times New Roman, Courier New, Consolas
No Such Font
  0: Arial, Times New Roman, Courier New, Courier New
  1: Arial (0), Times New Roman (0), Courier New (0), Courier New (0)
  204: Arial, Times New Roman, Courier New, Consolas
  177: Arial, Times New Roman, Courier New, Courier New
  222: Leelawadee UI
  128: MS PGothic, MS Gothic, MS Gothic
  134: SimSun, NSimSun, NSimSun
  2: Wingdings, Symbol, Wingdings, Symbol
  255: Arial, Times New Roman, Courier New, Consolas
@No Such Font
  128: @MS PGothic, @MS Gothic, @MS Gothic
  134: @SimSun, @NSimSun, @NSimSun
byte C9: letter letter corner corner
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
names that find a font
  Zz: GDI "Zz" 400, LOGFONT "Zz" 400, family yes
  zz: GDI "Zz" 400, LOGFONT "Zz" 400, family yes
  Haus: GDI "Zz" 400, LOGFONT "Zz" 400, family yes
  Ie: GDI none, LOGFONT "Zz" 400, family yes
  Zz Bold: GDI "Zz Bold" 700, LOGFONT "Zz" 700, family no
  ZZ BOLD: GDI "ZZ BOLD" 700, LOGFONT "Zz" 700, family no
  Haus Fett: GDI none, LOGFONT "Zz" 700, family no
  Ie Futoi: GDI none, LOGFONT "Zz" 700, family no
  Zz Post: GDI "Zz Post" 400, LOGFONT "Zz Post" 400, family yes
  ZzPost-Regular: GDI "ZzPost-Regular" 400, LOGFONT "Zz Post" 400, family no
  Zz Zoo: GDI "Zz Zoo" 400, LOGFONT "Zz Zoo" 400, family yes
  Another Name: GDI "Another Name" 400, LOGFONT "Zz Zoo" 400, family no
  Zz Light: GDI "Zz Light" 400, LOGFONT "Zz Typographic" 300, family no
  Zz Typographic: GDI none, LOGFONT none, family yes
  Zz Regular: GDI none, LOGFONT none, family no
  Zz Short With A Very Long Full: GDI none, LOGFONT none, family no
  Zz Short With A Very Long Full Name: GDI "Zz Short With A Very Long Full " 400, LOGFONT none, family no
  Tahoma of the system: LOGFONT "Tahoma" 400
  Tahoma Bold of the system: LOGFONT "Tahoma" 700
  Tahoma Light of the system: LOGFONT none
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
    "start-minimized": """shown minimized: minimized=1
restored: minimized=0
minimized: minimized=1
restored: minimized=0
""",
    "window-metrics": """first call: border 1, padded border 4, fonts have names: 1
without the padded border: border 1, padded border not touched, fonts have names: 1
a wrong size: refused
for 96 DPI: border 1, padded border 4, fonts have names: 1
for 192 DPI: border 2, padded border 8, fonts have names: 1
for 96 DPI without the padded border: refused
frame 4, padded border 4
for 192 DPI: frame 5, padded border 8
""",
    "window-metrics-old": """first call: border 5, padded border 0, fonts have names: 1
without the padded border: border 5, padded border not touched, fonts have names: 1
a wrong size: refused
for 96 DPI: border 1, padded border 4, fonts have names: 1
for 192 DPI: border 2, padded border 8, fonts have names: 1
for 96 DPI without the padded border: refused
frame 8, padded border 0
for 192 DPI: frame 5, padded border 8
""",
    "message-box": """OK (memory in order): line/title/line/The file cannot be opened./line/OK   /line/
Yes, No, Cancel (memory in order): line/title/line/The file cannot be opened./line/Yes   No   Cancel   /line/
Abort, Retry, Ignore (memory in order): line/title/line/The file cannot be opened./line/Abort   Retry   Ignore   /line/
Help (memory in order): line/title/line/The file cannot be opened./line/Cancel   Try Again   Continue   Help   /line/
OK: 2=1 3=1 4=1 5=1 6=1 7=1 10=1 11=1, the close button: 1
OK, Cancel: 1=1 2=2 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: 2
Abort, Retry, Ignore: 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: nothing
Yes, No, Cancel: 2=2 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: 2
Yes, No: 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: nothing
Retry, Cancel: 2=2 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: 2
Cancel, Try Again, Continue: 2=2 3=3 4=4 5=5 6=6 7=7 10=10 11=11, the close button: 2
OK, 100 ms: gives 1
Yes, No, 100 ms: gives 32000
Yes, No, 0 ms: stays open
Help tells the owner: size right, type 1, control 9, item the box, context 55
Help calls the program: size right, type 1, control 9, item the box, context 55
Help calls the program: size right, type 1, control 9, item the box, context 55
one line: right
one line with an icon: right
three lines: right
three lines with an icon: right
1000 letters: right
1000 letters with an icon: right
6000 letters: right
""",
    "end-dialog": """no owner: 100 of 100 answers
an owner: 100 of 100 answers, the owner is enabled before the dialog goes: yes
""",
    "two-sizes": """round 1
round 2
round 3
round 4
round 5
""",
    "link-control": "".join(
        f"""{text}{size}
  half as wide: more lines
  width 0: no limit
  width -1: 0x0, answer -1
  height at 0: all lines
  height at -1: -1
  height at 1000: all lines
  height at half: as the size
"""
        for text in ("a link", "a link in a text", "two lines")
        for size in ("", ", 100 wide")
    )
    + """no text: 0x0, answer -1
an empty text: 0x0, answer -1
color of a link: hot-tracked
color of a visited link: hot-tracked
color of a link that is pointed at: selected
color of a link like the text: text
color of a visited link that is pointed at: selected
color of a link like the text that is pointed at: text
""",
    "free-library": """only another library uses it
  load user: 1, loaded: used user
  free used: 1, loaded: used user
  free used: 1, loaded: used user
  free used: 1, loaded: used user
  free user: 1, loaded:
the program uses it too
  load user: 1, loaded: used user
  load used: 1, loaded: used user
  free used: 1, loaded: used user
  free used: 1, loaded: used user
  free used: 1, loaded: used user
  free user: 1, loaded:
the program goes on using it
  load used: 1, loaded: used
  load user: 1, loaded: used user
  free user: 1, loaded: used
  free used: 1, loaded:
freed too often, then loaded
  load user: 1, loaded: used user
  free used: 1, loaded: used user
  free used: 1, loaded: used user
  load used: 1, loaded: used user
  free user: 1, loaded: used
  free used: 1, loaded:
two libraries use it
  load user: 1, loaded: used user
  load keeper: 1, loaded: used user keeper
  free used: 1, loaded: used user keeper
  free used: 1, loaded: used user keeper
  free used: 1, loaded: used user keeper
  free used: 1, loaded: used user keeper
  free user: 1, loaded: used keeper
  free keeper: 1, loaded:
a library frees it when it goes
  load keeper: 1, loaded: used keeper
  free keeper: 1, loaded:
""",
    "caption-buttons": """a main window
  active: 1
    minimize: the bar's color, a sign
    maximize: the bar's color, a sign
    close: the bar's color, a sign
  inactive: 1
    minimize: the bar's color, a sign
    maximize: the bar's color, a sign
    close: the bar's color, a sign
a dialog
  active: 1
    minimize: none
    maximize: none
    close: the bar's color, a sign
  inactive: 1
    minimize: none
    maximize: none
    close: the bar's color, a sign
""",
}
# Windows 11 itself empties the folder that a link leads to here. NeoDesk keeps the files.
EMPTIED_BY_WINDOWS = re.compile("^(script|DelNode):$", re.MULTILINE)
PREFIX_SOURCE = PROBES.parents[2] / "crates/neodesk-compat-core/src/prefix.rs"
ARCHITECTURES = ("x86_64", "i686")
SECONDS = 60


def build_own_libraries(compile_with: list[str], source: Path, libraries: dict[str, Path]) -> list[str]:
    """Build the libraries that a program brings, and return the options that tell the program their names."""
    names = [f'-D{name.upper()}="{library.name}"' for name, library in libraries.items()]
    for name, linked_to in OWN_LIBRARIES[source.stem].items():
        command = [*compile_with, f"-DLIBRARY_{name}", *names, "-shared", str(source)]
        if linked_to is not None:
            command.append(str(libraries[linked_to]))
        subprocess.run([*command, "-o", str(libraries[name])], check=True)  # noqa: S603
    return names


def build_programs(folder: Path, programs: dict[str, list[str]]) -> None:
    """Build the named programs into this folder, for 64-bit and 32-bit Windows."""
    for architecture in ARCHITECTURES:
        compiler = shutil.which(f"{architecture}-w64-mingw32-gcc")
        if compiler is None:
            sys.exit(f"windows-answers.py needs {architecture}-w64-mingw32-gcc")
        for name, libraries in programs.items():
            source = PROBES / f"{SAME_SOURCE.get(name, name)}.c"
            program = folder / f"{name}-{architecture}.exe"
            compile_with = [compiler, "-Wall", "-Wextra", "-Werror"]
            if name in OWN_LIBRARIES:
                own = {library: folder / f"{library}-{architecture}.dll" for library in OWN_LIBRARIES[name]}
                compile_with += build_own_libraries(compile_with, source, own)
            command = [*compile_with, str(source), *libraries, "-o", str(program)]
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
        for file in (*folder.glob("*.exe"), *folder.glob("*.dll")):
            shutil.copy(file, drive)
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
