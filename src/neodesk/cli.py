"""The ``neodesk`` command."""

import argparse
import sys
from typing import TYPE_CHECKING

from neodesk import __version__, config, ipc, paths

if TYPE_CHECKING:
    from collections.abc import Callable, Sequence

EXIT_OK = 0
EXIT_FAILED = 1
EXIT_NOT_RUNNING = 3


def _config_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    path = dirs.config_file
    if args.action == "path":
        print(path)
        return EXIT_OK
    try:
        loaded = config.load(path)
    except config.ConfigError as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    if args.action == "show":
        for section, key, value in config.entries(loaded):
            print(f"{section}.{key} = {value!r}")
    return EXIT_OK


def _ping_command(dirs: paths.XdgDirs) -> int:
    from neodesk import warm  # noqa: PLC0415 - socket name only; avoids importing GTK for other commands

    try:
        result = ipc.call(dirs.socket(warm.SOCKET_NAME), ipc.Request("ping"))
    except OSError:
        print("neodesk: the warm host is not running", file=sys.stderr)
        return EXIT_NOT_RUNNING
    print(result)
    return EXIT_OK


def _warm_command(dirs: paths.XdgDirs) -> int:
    from neodesk import warm  # noqa: PLC0415 - imports GTK; only this command needs it

    return warm.serve(dirs)


def build_parser() -> argparse.ArgumentParser:
    """The argument parser for every ``neodesk`` subcommand."""
    parser = argparse.ArgumentParser(prog="neodesk", description=__doc__)
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    sub = parser.add_subparsers(dest="command", required=True)
    cfg = sub.add_parser("config", help="create, check or show the config file")
    cfg.add_argument("action", choices=("check", "show", "path"))
    sub.add_parser("warm", help="run the resident host (started by neodesk-warm.service)")
    sub.add_parser("ping", help="check that the warm host answers")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point; returns the process exit status."""
    args = build_parser().parse_args(argv)
    dirs = paths.resolve()
    commands: dict[str, Callable[[], int]] = {
        "config": lambda: _config_command(args, dirs),
        "ping": lambda: _ping_command(dirs),
        "warm": lambda: _warm_command(dirs),
    }
    return commands[args.command]()


if __name__ == "__main__":
    sys.exit(main())
