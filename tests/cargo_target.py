# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Where cargo puts the native builds, as cargo itself says (its configuration may move them out of the checkout).

The agent worktrees on the owner's machine share one build folder (`.claude/worktrees/.cargo/config.toml`); a path
written as ``target/`` under the checkout pointed at nothing there.
"""

import functools
import json
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CARGO = shutil.which("cargo") or "cargo"


@functools.cache
def target_dir() -> Path:
    """Cargo's build folder for this checkout (``cargo metadata``'s ``target_directory``)."""
    proc = subprocess.run(  # noqa: S603 - cargo, with fixed arguments
        [CARGO, "metadata", "--format-version", "1", "--no-deps", "--offline"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return Path(json.loads(proc.stdout)["target_directory"])


def debug() -> Path:
    """The debug builds."""
    return target_dir() / "debug"


def release() -> Path:
    """The release builds."""
    return target_dir() / "release"
