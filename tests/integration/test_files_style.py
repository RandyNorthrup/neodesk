# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's Fluent stylesheet is what the look spec says, made the same way every time (THEME-01).

tests/conformance/make_files_style.py run on the committed ``files_look_spec.json`` writes exactly the committed
``fluent.css`` and ``fluent_tokens.json``, and a second run is byte-identical; the token index names the spec it was
made from, so a spec changed without regenerating the stylesheet is caught too.
"""

import hashlib
import json
import subprocess
import sys
from pathlib import Path

import pytest

from tests.conformance import make_files_style as style

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
MAKER = "tests.conformance.make_files_style"
TIMEOUT_S = 120


def run_maker() -> tuple[bytes, bytes]:
    subprocess.run(  # noqa: S603 - this interpreter running the repository's own maker
        [sys.executable, "-m", MAKER], cwd=ROOT, check=True, capture_output=True, timeout=TIMEOUT_S
    )
    return style.CSS_OUT.read_bytes(), style.TOKENS_OUT.read_bytes()


@pytest.fixture(scope="module")
def runs() -> tuple[tuple[bytes, bytes], tuple[bytes, bytes], tuple[bytes, bytes]]:
    """The committed files, then two fresh runs; the committed files are put back afterwards."""
    committed = (style.CSS_OUT.read_bytes(), style.TOKENS_OUT.read_bytes())
    try:
        first = run_maker()
        second = run_maker()
    finally:
        style.CSS_OUT.write_bytes(committed[0])
        style.TOKENS_OUT.write_bytes(committed[1])
    return committed, first, second


def test_the_committed_stylesheet_is_what_the_spec_says(
    runs: tuple[tuple[bytes, bytes], tuple[bytes, bytes], tuple[bytes, bytes]],
) -> None:
    committed, first, _ = runs
    assert first[0] == committed[0], f"run python -m {MAKER} and commit fluent.css"
    assert first[1] == committed[1], f"run python -m {MAKER} and commit fluent_tokens.json"


def test_a_second_run_is_byte_identical(
    runs: tuple[tuple[bytes, bytes], tuple[bytes, bytes], tuple[bytes, bytes]],
) -> None:
    _, first, second = runs
    assert second == first


def test_the_index_names_the_spec_it_was_made_from() -> None:
    index = json.loads(style.TOKENS_OUT.read_text(encoding="utf-8"))
    assert index["about"]["spec_sha256"] == hashlib.sha256(style.SPEC.read_bytes()).hexdigest()
