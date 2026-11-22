"""The Python helper of the native desktop process (neodesk-shell).

neodesk-shell serves the warm socket itself and hands the requests for the surfaces that are not native yet
(Settings, the key OSD, the power menu and the window switcher) to this process. It creates the helper's socket
and passes it in, listening, as standard input, so the socket is never raced for: a request handed over while this
process starts waits in the socket's queue. This process ends with the native one.
"""

import socket
import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from neodesk import paths, warm  # noqa: E402 - after the preload re-exec

HANDED_IN_FD = 0  # the listening socket neodesk-shell created


def install_rest(host: warm.WarmHost, xdg: paths.XdgDirs) -> None:
    """Create the surfaces not native yet and route their requests (needs a display)."""
    from neodesk.surfaces import Handover  # noqa: PLC0415 - surfaces load only inside the session

    host.handlers.update(Handover(xdg).handlers())


def main() -> int:
    """Serve the handed-in socket until neodesk-shell stops this process."""
    server = socket.socket(fileno=HANDED_IN_FD)
    return warm.run(server, paths.resolve(), install_rest)


if __name__ == "__main__":
    sys.exit(main())
