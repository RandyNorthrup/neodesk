# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native bar (crates/neodesk-bar) in the UI tests: built once, run in the same headless Sway as the Python bar.

``build`` compiles the bar and its look fixture (``examples/look.rs``, never installed); ``run`` starts a native
program inside a fresh headless Sway, as ``tests.ui.test_dock.run`` starts a Python script, and returns its output.
"""

import functools
import os
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui.harness import Session, headless_sway

ROOT = Path(__file__).parents[2]
CARGO = shutil.which("cargo")
BUILD_ENV = dict(os.environ)  # read at import, before tests point HOME at a temporary folder (rustup reads it)
BUILD_TIMEOUT_S = 900
RUN_TIMEOUT_S = 180
TARGET = cargo_target.debug()


@functools.cache
def build() -> Path:
    """The folder holding the freshly built native bar (``neodesk-bar``) and its look fixture (``examples/look``)."""
    if CARGO is None:
        pytest.skip("the Rust toolchain builds the native bar")
    subprocess.run(  # noqa: S603 - cargo building this repository
        [CARGO, "build", "--quiet", "-p", "neodesk-bar", "--bins", "--examples"],
        cwd=ROOT,
        env=BUILD_ENV,
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return TARGET


def program() -> Path:
    """The native bar's program."""
    return build() / "neodesk-bar"


def look() -> Path:
    """The native bar's look fixture."""
    return build() / "examples" / "look"


def example(name: str) -> Path:
    """One of the native bar's test-only programs (``crates/neodesk-bar/examples``)."""
    return build() / "examples" / name


def run(
    argv: list[str],
    tmp_path: Path,
    extra: dict[str, str],
    before: Callable[[Session], None] | None = None,
) -> list[str]:
    """Run ``argv`` in a fresh headless Sway (``before`` prepares the session first); its output lines."""
    with headless_sway(tmp_path) as session:
        if before is not None:
            before(session)
        proc = subprocess.run(  # noqa: S603 - the native bar built from this repository
            argv, env=session.env | extra, capture_output=True, text=True, timeout=RUN_TIMEOUT_S, check=False
        )
    assert proc.returncode == 0, proc.stderr[-3000:]
    return proc.stdout.splitlines()


def scale_2x(session: Session) -> None:
    """The session's output at 2x (the owner's scale), as the Python look scripts set it."""
    socket = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    subprocess.run(  # noqa: S603 - the test's own Sway
        ["/usr/bin/swaymsg", "-s", str(socket), "output * scale 2 resolution 2560x1600"],
        env=session.env,
        check=True,
        capture_output=True,
    )
