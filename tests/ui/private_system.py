# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The machine's files a program under test reads, replaced by the scenario's own: what it sees is the same everywhere.

A program reads some of what it shows from fixed places of the machine: its batteries and backlights in sysfs, logind's
and UPower's settings in /etc. A scenario that pictures or checks what it shows gives it those files itself, rather
than depend on the machine running the test (the owner's MacBook, or a CI runner with no battery and other settings).

``seeing`` runs a command in a mount namespace of its own (via ``bwrap``) where each of the scenario's files or folders
is bound over the machine's: nothing of the machine changes, and the binds go with the process.
"""

from collections.abc import Mapping, Sequence
from pathlib import Path

BWRAP = "/usr/bin/bwrap"


def seeing(binds: Mapping[str, Path], command: Sequence[str]) -> list[str]:
    """``command`` (absolute) run where each machine path of ``binds`` shows the scenario's file or folder instead.

    A machine path that is not there cannot be covered: that is said at once (install what provides it).
    """
    missing = sorted(target for target in binds if not Path(target).exists())
    if missing:
        msg = f"the machine has no {', '.join(missing)} for the scenario's files to cover: install what provides it"
        raise FileNotFoundError(msg)
    args = [BWRAP, "--dev-bind", "/", "/"]
    for target, source in binds.items():
        args.extend(["--bind", str(source), str(Path(target).resolve())])
    return [*args, "--", *command]
