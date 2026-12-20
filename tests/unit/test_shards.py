# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""CI's parallel test jobs (``tests/shards.py``): together they run every test file once, in similar times."""

from pathlib import Path

import pytest

from tests import shards

SECONDS = {"a.py": 50.0, "b.py": 40.0, "c.py": 30.0, "d.py": 20.0, "e.py": 10.0}


def test_every_file_is_in_exactly_one_shard() -> None:
    files = [*SECONDS, "new.py"]
    found = shards.assign(files, 3, SECONDS)
    assert sorted(name for shard in found for name in shard) == sorted(files)


def test_the_shards_are_balanced_by_measured_time() -> None:
    # longest first, each to the lightest so far: a (50) | b (40) + e (10) | c (30) + d (20)
    assert shards.assign(SECONDS, 3, SECONDS) == [{"a.py"}, {"b.py", "e.py"}, {"c.py", "d.py"}]


def test_a_file_not_measured_counts_as_the_longest() -> None:
    # new.py weighs 50 like a.py: a | new, then b → 90 | c → 80, d → 100 | e → 100
    found = shards.assign([*SECONDS, "new.py"], 2, SECONDS)
    assert found == [{"a.py", "b.py", "e.py"}, {"new.py", "c.py", "d.py"}]


def test_an_unmeasured_weight_can_be_given() -> None:
    # new.py weighs 5, so it comes last: a 50 | b 40, c → 70 | d → 70 | e → 80 (a tie: the first) | new → 75
    found = shards.assign([*SECONDS, "new.py"], 2, SECONDS, unmeasured=5.0)
    assert found == [{"a.py", "d.py", "e.py"}, {"b.py", "c.py", "new.py"}]


def test_more_shards_than_files_leaves_the_rest_empty() -> None:
    assert shards.assign(["a.py"], 3, SECONDS) == [{"a.py"}, set(), set()]


def test_the_split_is_the_same_whatever_the_collection_order() -> None:
    assert shards.assign(reversed(list(SECONDS)), 2, SECONDS) == shards.assign(SECONDS, 2, SECONDS)


@pytest.mark.parametrize(("text", "expected"), [("1/1", (1, 1)), ("3/4", (3, 4)), ("12/12", (12, 12))])
def test_a_shard_is_k_of_n(text: str, expected: tuple[int, int]) -> None:
    assert shards.parse(text) == expected


@pytest.mark.parametrize("text", ["0/2", "3/2", "1/0", "1", "a/b", "1/2/3", " 1/2", "-1/2", "01/2"])
def test_anything_else_is_refused(text: str) -> None:
    with pytest.raises(ValueError, match="K/N"):
        shards.parse(text)


def test_the_measured_seconds_name_existing_test_files() -> None:
    measured = shards.measured()
    root = shards.SECONDS.parents[1]
    assert measured, "nothing measured"
    missing = [name for name in measured if not (root / name).is_file()]
    assert not missing, f"measured files that are not there (remeasure: tests/shards.py): {missing}"
    assert all(seconds >= 0 for seconds in measured.values()), "a time is never negative"


def test_a_junit_report_gives_each_files_seconds(tmp_path: Path) -> None:
    report = tmp_path / "junit.xml"
    report.write_text(
        '<testsuites><testsuite name="pytest">'
        '<testcase classname="tests.unit.test_shards" name="a" time="1.25"/>'
        '<testcase classname="tests.unit.test_shards" name="b" time="2.5"/>'
        '<testcase classname="tests.unit.test_shards.TestGrouped" name="c" time="0.25"/>'
        '<testcase classname="tests.ui.test_shell_dock" name="d" time="7"/>'
        "</testsuite></testsuites>",
        encoding="utf-8",
    )
    assert shards.from_junit([report]) == {"tests/ui/test_shell_dock.py": 7.0, "tests/unit/test_shards.py": 4.0}


def test_a_junit_name_with_no_file_is_refused() -> None:
    with pytest.raises(ValueError, match="no test file"):
        shards.file_of("tests.unit.test_not_there")
