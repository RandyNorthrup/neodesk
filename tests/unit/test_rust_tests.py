# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Rust tests read files of the tree they run in, also when red drills run a copy of it that shares target/ (#354)."""

from pathlib import Path

ROOT = Path(__file__).parents[2]
BUILT_IN = 'env!("CARGO_MANIFEST_DIR")'
# File Explorer finds its icons this way when it runs from a debug build, where Cargo sets no variable.
ALLOWED = {"crates/neodesk-explorer/src/icons.rs"}


def test_no_test_has_the_path_of_its_tree_built_in() -> None:
    """Cargo uses a compiled test for both trees: `std::env::var("CARGO_MANIFEST_DIR")` is right in each."""
    sources = {path.relative_to(ROOT).as_posix(): path for path in (ROOT / "crates").rglob("*.rs")}
    found = {name for name, path in sources.items() if BUILT_IN in path.read_text(encoding="utf-8")}
    assert found == ALLOWED
