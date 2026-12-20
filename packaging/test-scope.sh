#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Run a test command (pytest, cargo test, mutmut, the red drills) in one private test session (tests/sandbox.py) and
# in a PID namespace of its own. When the command ends, however it ends (a timeout, Ctrl-C, SIGKILL, a mutation
# worker's CPU limit), the kernel kills every process it started: nothing a test started can outlive the run, and
# the session checks that nothing tried to.
#
# In a container (CI) the container is that scope already, and its /proc cannot be mounted again; the session's own
# checks still run.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
session=("python3" "$root/tests/sandbox.py")
if [[ -e /run/.containerenv || -e /.dockerenv ]]; then
	exec "${session[@]}" "$@"
fi
exec unshare --user --map-current-user --pid --fork --kill-child --mount-proc -- "${session[@]}" "$@"
