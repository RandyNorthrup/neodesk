# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The suite split into CI's parallel test jobs: whole test files, balanced by how long each one takes.

CI runs the suite as ``count`` jobs (``pytest --shard K/N``), each on a runner of its own, and checks the coverage of
all of them together in a last job (``.github/workflows/ci.yml``): one job running everything took longer than GitHub
allows a job. A file is never split (its module fixtures and builds run once), and every collected file is in exactly
one shard, so the shards together run the whole suite. Files go, longest first, to the shard with the least work so
far, by the seconds measured in CI's container (``shard_seconds.json``); a file not measured yet counts as the longest
measured one, so a new file can make a shard slower but is never left out.

Measure again after test files come, go or change much: run the suite in CI's container with ``--junitxml``, then::

    python -m tests.shards JUNIT.xml... > tests/shard_seconds.json
"""

import json
import re
import sys
from collections import defaultdict
from collections.abc import Iterable, Mapping
from pathlib import Path
from xml.etree import ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
SECONDS = Path(__file__).with_name("shard_seconds.json")
SHARD = re.compile(r"([1-9][0-9]*)/([1-9][0-9]*)")
UNMEASURED_S = 1.0  # a file's weight when nothing at all is measured


def parse(text: str) -> tuple[int, int]:
    """``K/N`` → (K, N), with 1 ≤ K ≤ N; anything else is refused with ValueError."""
    match = SHARD.fullmatch(text)
    if match is None or int(match[1]) > int(match[2]):
        msg = f"--shard takes K/N with 1 <= K <= N, not {text!r}"
        raise ValueError(msg)
    return int(match[1]), int(match[2])


def assign(
    files: Iterable[str], count: int, seconds: Mapping[str, float], unmeasured: float | None = None
) -> list[set[str]]:
    """The files (or other items) of each of ``count`` shards: each in exactly one, their measured times balanced.

    An item not measured weighs ``unmeasured`` (by default as much as the longest measured one).
    """
    if unmeasured is None:
        unmeasured = max(seconds.values(), default=UNMEASURED_S)
    shards: list[set[str]] = [set() for _ in range(count)]
    loads = [0.0] * count
    for name in sorted(set(files), key=lambda f: (-seconds.get(f, unmeasured), f)):
        lightest = min(range(count), key=lambda i: (loads[i], i))
        shards[lightest].add(name)
        loads[lightest] += seconds.get(name, unmeasured)
    return shards


def measured() -> dict[str, float]:
    """Each test file's seconds in CI's container (path relative to the repository → seconds)."""
    found = json.loads(SECONDS.read_text(encoding="utf-8"))
    if not isinstance(found, dict) or not all(
        isinstance(k, str) and isinstance(v, int | float) for k, v in found.items()
    ):
        msg = f"{SECONDS} is not a mapping of test files to seconds"
        raise TypeError(msg)
    return {str(k): float(v) for k, v in found.items()}


def file_of(classname: str) -> str:
    """The test file of a JUnit ``classname`` (``tests.ui.test_x`` or ``tests.ui.test_x.TestClass``)."""
    parts = classname.split(".")
    for end in range(len(parts), 0, -1):
        candidate = Path(*parts[:end]).with_suffix(".py")
        if (ROOT / candidate).is_file():
            return candidate.as_posix()
    msg = f"no test file for {classname!r}"
    raise ValueError(msg)


def from_junit(reports: Iterable[Path]) -> dict[str, float]:
    """Each test file's seconds (setup, call and teardown of all its tests) in pytest's JUnit reports."""
    seconds: defaultdict[str, float] = defaultdict(float)
    for report in reports:
        for case in ET.parse(report).iter("testcase"):  # noqa: S314 - pytest's own report, written by this run
            seconds[file_of(case.attrib["classname"])] += float(case.attrib["time"])
    return {name: round(value, 1) for name, value in sorted(seconds.items())}


if __name__ == "__main__":
    sys.stdout.write(json.dumps(from_junit(Path(arg) for arg in sys.argv[1:]), indent=1) + "\n")
