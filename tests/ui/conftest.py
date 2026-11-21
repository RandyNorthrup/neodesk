"""The native binaries the UI scenarios drive are built from the working tree before any of them runs."""

import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800


@pytest.fixture(scope="session")
def native_built() -> None:
    """``cargo build`` of the native desktop process, the command and the test input (up to date: seconds)."""
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "neodesk", "-p", "neodesk-shell", "--bins", "--example", "test_input"],  # noqa: S607
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )
