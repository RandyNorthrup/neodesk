# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AGENTS.md: every suppression names its rule and is listed, with the reason for the rule, in PLAN.md.

The list between the markers in PLAN.md is generated from the source; regenerate it with NEODESK_UPDATE_GOLDEN=1
after adding or removing suppressions, and give a new rule its reason in REASONS.
"""

import os
import re
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).parents[2]
PLAN = ROOT / "PLAN.md"
START, END = "<!-- suppressions:start -->", "<!-- suppressions:end -->"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
PATTERN = re.compile(
    r"# (?:noqa: ([A-Z]+[0-9]+(?:, *[A-Z]+[0-9]+)*)|nosec ([A-Z][0-9]+(?:, *[A-Z][0-9]+)*)|type: ignore\[([a-z, -]+)\])"
)
REASONS = {
    "E402": "imports after gi.require_version(), which must run first",
    "FBT001": "a boolean parameter that is an on/off value (a switch's state), not a mode flag",
    "FBT003": "a boolean passed positionally to a GTK/GIO API that only takes it that way",
    "S603": "subprocess with a fixed program and separate arguments, never a shell",
    "S606": "os.execv of NeoDesk's own interpreter (no shell)",
    "S608": "SQL built from '?' placeholders only",
    "S310": "urlopen of the single allowed suggestion endpoint, checked first",
    "B310": "bandit's twin of S310",
    "B606": "bandit's twin of S606",
    "B608": "bandit's twin of S608",
    "B105": "an on-screen label containing the word 'password', not a secret",
    "B107": "an empty default meaning 'no password given'",
    "PLC0415": "a deliberately late import that keeps a command or module light (GTK not loaded for CLI use)",
    "PLR2004": "a literal whose meaning is stated on the line (stereo = 2 channels, two letters to search)",
    "PLR0911": "one return per control kind or action",
    "PLR0913": "a signature fixed by libnm or GIO",
    "PLR0917": "a signature fixed by libnm or GIO",
    "C901": "one branch per control kind",
    "RUF001": "a typographic character shown to people (a multiplication sign, a degree sign)",
    "TRY003": "an error message built at the raise",
    "TRY004": "a ValueError for an out-of-range value, matching the module's other errors",
    "TRY301": "raising inside try to reuse the handler's cleanup",
    "EM102": "an error message built at the raise",
    "N818": "an exception named for its outcome (Refused)",
    "T201": "a command-line program's output",
    "DTZ001": "a fixed sample date that is only formatted",
    "arg-type": "mypy cannot see that a fake or a GI value has the needed type",
    "attr-defined": "an attribute PyGObject adds at run time",
    "misc": "subclassing an untyped GI class",
    "no-any-unimported": "subclassing an untyped GI class",
    "call-overload": "a GI value whose type stubs are too narrow",
    "union-attr": "a GI value known not to be None at that point",
    "assignment": "a GI value whose stubs are too narrow",
}


def inventory() -> dict[str, list[str]]:
    found: dict[str, list[str]] = defaultdict(list)
    for path in sorted((ROOT / "src").rglob("*.py")):
        for match in PATTERN.finditer(path.read_text(encoding="utf-8")):
            rules = next(g for g in match.groups() if g)
            for rule in (r.strip() for r in rules.split(",")):
                found[rule].append(str(path.relative_to(ROOT / "src" / "neodesk")))
    return found


def render(found: dict[str, list[str]]) -> str:
    lines = ["| Rule | Count | Why it is allowed | Where |", "|---|---|---|---|"]
    for rule in sorted(found, key=lambda r: (-len(found[r]), r)):
        files = sorted(set(found[rule]))
        where = ", ".join(f"`{f}`" for f in files[:4]) + (f" and {len(files) - 4} more" if len(files) > 4 else "")
        lines.append(f"| `{rule}` | {len(found[rule])} | {REASONS.get(rule, '**no reason recorded**')} | {where} |")
    return "\n".join(lines)


def test_every_suppressed_rule_has_a_reason() -> None:
    assert sorted(set(inventory()) - set(REASONS)) == []


def test_plan_lists_every_suppression() -> None:
    table = render(inventory())
    text = PLAN.read_text(encoding="utf-8")
    if UPDATE:
        before, _, rest = text.partition(START)
        _, _, after = rest.partition(END)
        PLAN.write_text(f"{before}{START}\n{table}\n{END}{after}", encoding="utf-8")
        text = PLAN.read_text(encoding="utf-8")
    assert f"{START}\n{table}\n{END}" in text
