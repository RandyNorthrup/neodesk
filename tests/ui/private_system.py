"""The machine's files a program under test reads, replaced by the scenario's own: what it sees is the same everywhere.

A program reads some of what it shows from fixed places of the machine: its batteries and backlights in sysfs, logind's
and UPower's settings in /etc. A scenario that pictures or checks what it shows gives it those files itself, rather
than depend on the machine running the test (the owner's MacBook, or a CI runner with no battery and other settings).

``seeing`` runs a command in a mount namespace of its own where each of the scenario's files or folders is bound over
the machine's: nothing of the machine changes, and the binds go with the process.
"""

import sys
from collections.abc import Mapping, Sequence
from pathlib import Path

UNSHARE = "/usr/bin/unshare"
MS_BIND = 4096  # <sys/mount.h>
PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL = 47, 4  # <linux/prctl.h>
# Run in the new namespaces: argv[1] pairs of (the scenario's, the machine's) bound, then the command itself (exec: the
# same process, so its pid is the one the test started). The user keeps its own uid there (mapped to root, its D-Bus
# sign-in would not match its uid on the buses), so it keeps the namespace's capabilities only through exec as ambient
# ones (unshare --keep-caps): enough for mount(2) (util-linux's mount refuses --bind to a user that is not root, even
# in a namespace of its own), and dropped before the command starts.
BIND = f"""
import ctypes, os, sys
libc = ctypes.CDLL(None, use_errno=True)
count = int(sys.argv[1])
pairs = sys.argv[2 : 2 + 2 * count]
for source, target in zip(pairs[::2], pairs[1::2], strict=True):
    if libc.mount(source.encode(), target.encode(), None, {MS_BIND}, None):
        raise OSError(ctypes.get_errno(), f"binding {{source}} over {{target}}")
if libc.prctl({PR_CAP_AMBIENT}, {PR_CAP_AMBIENT_CLEAR_ALL}, 0, 0, 0):
    raise OSError(ctypes.get_errno(), "dropping the capabilities")
command = sys.argv[2 + 2 * count :]
os.execv(command[0], command)
"""


def seeing(binds: Mapping[str, Path], command: Sequence[str]) -> list[str]:
    """``command`` (absolute) run where each machine path of ``binds`` shows the scenario's file or folder instead.

    A machine path that is not there cannot be covered: that is said at once (install what provides it).
    """
    missing = sorted(target for target in binds if not Path(target).exists())
    if missing:
        msg = f"the machine has no {', '.join(missing)} for the scenario's files to cover: install what provides it"
        raise FileNotFoundError(msg)
    pairs = [part for target, source in binds.items() for part in (str(source), target)]
    bind = [sys.executable, "-c", BIND, str(len(binds)), *pairs]
    return [UNSHARE, "--user", "--map-current-user", "--keep-caps", "--mount", "--", *bind, *command]
