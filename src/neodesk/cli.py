"""The ``neodesk`` command."""

import argparse
import contextlib
import shutil
import subprocess
import sys
from typing import TYPE_CHECKING

from neodesk import __version__, config, ipc, paths
from neodesk.osd import keys

if TYPE_CHECKING:
    from collections.abc import Callable, Sequence

    from neodesk.theme import apply

EXIT_OK = 0
DESCRIPTION = (
    "NeoDesk desktop components for Hyprland: launcher, window switcher, dock, power menu, key OSD, All applications,"
    " Settings and the image viewer."
)
EXIT_FAILED = 1
SYSTEMCTL = "/usr/bin/systemctl"
SYSTEMCTL_TIMEOUT_S = 30
EXIT_NOT_RUNNING = 3
UI_REQUEST_TIMEOUT_S = 10.0  # opening a surface may read app lists and browser history first
# The screenshot keys' actions (docs/native/screenshots.md): the whole screen, a selection, the toolbar, the focused
# window, and stopping a recording.
SCREENSHOT_ACTIONS = ("screen", "selection", "toolbar", "window", "stop")


def _config_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    path = dirs.config_file
    if args.action == "path":
        print(path)
        return EXIT_OK
    try:
        loaded = config.load(path, strict=args.action == "check")  # check: every value as the schema has it
    except config.ConfigError as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    if args.action == "show":
        for section, key, value in config.entries(loaded):
            print(f"{section}.{key} = {value!r}")
    return EXIT_OK


def _theme_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    from neodesk.theme import apply, model  # noqa: PLC0415 - keeps `neodesk config` light

    try:
        cfg = config.load(dirs.config_file)
    except config.ConfigError as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    if args.action == "list":
        for theme in model.all_builtin():
            marker = "*" if theme.key == cfg.appearance.theme else " "
            print(f"{marker} {theme.key:14} {theme.name}")
        return EXIT_OK
    ctx = apply.Context(dirs, state=apply.load_state(dirs))
    if args.action == "status":
        for name in config.THEMED_SURFACES:
            enabled = "on " if name in cfg.appearance.themed_surfaces else "off"
            print(f"{name:12} {enabled} {'adopted' if name in ctx.state else 'not adopted'}")
        return EXIT_OK
    return _theme_change(args, dirs, cfg, ctx)


def _theme_change(args: argparse.Namespace, dirs: paths.XdgDirs, cfg: config.Config, ctx: apply.Context) -> int:
    from neodesk.theme import apply, model  # noqa: PLC0415 - keeps `neodesk config` light

    if args.action == "restore":
        report = apply.restore(ctx)
    else:
        key = args.name or cfg.appearance.theme
        try:
            theme = model.builtin(key)
        except model.ThemeError as err:
            print(f"neodesk: {err}", file=sys.stderr)
            return EXIT_FAILED
        report = apply.apply_theme(theme, cfg.appearance.themed_surfaces, ctx, model.builtin(cfg.appearance.theme))
        if key != cfg.appearance.theme:
            config.write(config.with_value(cfg, "appearance", "theme", key), dirs.config_file)
        # Restyle NeoDesk's own surfaces if they are running; if not, they read the configured theme at start.
        with contextlib.suppress(OSError):
            ipc.call(dirs.socket(ipc.WARM_SOCKET), ipc.Request("theme", {"theme": key}))
    for name in report.done:
        print(f"{name:12} ok")
    for name, error in report.failed.items():
        print(f"{name:12} FAILED: {error}", file=sys.stderr)
    print(f"{args.action}: {len(report.done)} done, {len(report.failed)} failed in {report.seconds:.2f} s")
    return EXIT_FAILED if report.failed else EXIT_OK


def _indexer_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    from neodesk.indexer import store  # noqa: PLC0415 - only this command needs the index

    if args.action == "serve":
        from neodesk.indexer import service  # noqa: PLC0415 - imports GLib

        return service.serve(dirs)
    if args.action == "search":
        try:
            hits = store.search(dirs.cache_dir / store.DB_NAME, " ".join(args.words))
        except store.IndexUnavailableError as err:
            print(f"neodesk: {err}", file=sys.stderr)
            return EXIT_NOT_RUNNING
        for hit in hits:
            print(f"{hit.score:6.1f}  {'dir ' if hit.is_dir else 'file'}  {hit.path}")
        return EXIT_OK
    try:
        result = ipc.call(dirs.socket("indexer"), ipc.Request(args.action))
    except OSError:
        print("neodesk: the indexer is not running (systemctl --user start neodesk-indexer)", file=sys.stderr)
        return EXIT_NOT_RUNNING
    except (ipc.RemoteError, ipc.ProtocolError) as err:  # it refused (an invalid config) or broke off its answer
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    print(result)
    return EXIT_OK


def _systemctl(args: Sequence[str]) -> int:
    proc = subprocess.run(  # noqa: S603 - systemctl --user with fixed unit names
        [SYSTEMCTL, "--user", *args], capture_output=True, text=True, timeout=SYSTEMCTL_TIMEOUT_S, check=False
    )
    return proc.returncode


def _waybar(action: str) -> int:
    """pgrep/pkill on the running Waybar (by its exact process name)."""
    tool = shutil.which(action) or action
    return subprocess.run([tool, "-x", "waybar"], capture_output=True, check=False).returncode  # noqa: S603


def _stop_waybar() -> None:
    _waybar("pkill")  # nothing to stop is fine: Waybar may have ended on its own


def _installed(app_id: str) -> bool:
    from gi.repository import Gio  # noqa: PLC0415 - only the desktop switch asks

    try:
        return Gio.DesktopAppInfo.new(app_id) is not None
    except TypeError:  # PyGObject raises for a constructor that returns NULL: no such entry, or its Exec not on PATH
        return False


def _migrate_command(dirs: paths.XdgDirs, *, rollback: bool, bar: bool, desktop: bool, explorer: bool) -> int:
    from neodesk import launching, migrate  # noqa: PLC0415 - keeps other commands light

    work: migrate.Migration | migrate.BarSwitch | migrate.DesktopSwitch | migrate.ExplorerSwitch
    if explorer:
        work = migrate.ExplorerSwitch(migrate.ExplorerLayout.of(dirs), _systemctl, _installed)
        finished = (
            "Thunar opens folders again (it was never removed)."
            if rollback
            else "File Explorer opens folders now (Super+E, Super+F, the folder default, show in folder)."
        )
    elif desktop:
        work = migrate.DesktopSwitch(migrate.DesktopLayout.of(dirs), _systemctl, _installed)
        finished = (
            "The prototypes are back." if rollback else "NeoDesk's power menu, switcher, key OSD and viewer are in use."
        )
    elif bar:
        work = migrate.BarSwitch(
            migrate.BarLayout(dirs.config_home, dirs.state_dir),
            _systemctl,
            waybar_running=lambda: _waybar("pgrep") == 0,
            stop_waybar=_stop_waybar,
            start_waybar=lambda: launching.spawn(["waybar"]),
        )
        finished = "Waybar is back." if rollback else "NeoDesk's bar is on (and starts with the session)."
    else:
        work = migrate.Migration(migrate.Layout.of(dirs), _systemctl)
        finished = "Rolled back." if rollback else "Migrated. Log out and in once so Hyprland reloads everything."
    try:
        steps = work.rollback() if rollback else work.run()
    except migrate.MigrationError as err:
        print(f"neodesk migrate: {err}", file=sys.stderr)
        return EXIT_FAILED
    for step in steps:
        print(step)
    print(finished)
    return EXIT_OK


def _ping_command(dirs: paths.XdgDirs) -> int:
    try:
        result = ipc.call(dirs.socket(ipc.WARM_SOCKET), ipc.Request("ping"))
    except OSError:
        print("neodesk: the warm host is not running", file=sys.stderr)
        return EXIT_NOT_RUNNING
    print(result)
    return EXIT_OK


def _stats_command(dirs: paths.XdgDirs) -> int:
    """The warm host's measurements: key-to-screen latency per surface since it started."""
    try:
        result = ipc.call(dirs.socket(ipc.WARM_SOCKET), ipc.Request("stats"))
    except OSError:
        print("neodesk: the warm host is not running", file=sys.stderr)
        return EXIT_NOT_RUNNING
    latency = result.get("latency", {}) if isinstance(result, dict) else {}
    if not latency:
        print("no key-to-screen measurements yet (they are taken when a key opens a surface)")
    for kind, values in sorted(latency.items()) if isinstance(latency, dict) else []:
        figures = values if isinstance(values, dict) else {}
        print(
            f"{kind:12s} {figures.get('count', 0):>4} opened  median {figures.get('median_ms')} ms"
            f"  p95 {figures.get('p95_ms')} ms  worst {figures.get('worst_ms')} ms"
        )
    return EXIT_OK


def _warm_command(dirs: paths.XdgDirs) -> int:
    from neodesk.ui import layer_shell  # noqa: PLC0415 - imports GTK; only this command needs it

    layer_shell.ensure_preloaded()
    from neodesk import warm  # noqa: PLC0415

    return warm.serve(dirs)


def _bar_command(dirs: paths.XdgDirs) -> int:
    try:
        settings = config.load(dirs.config_file)
    except config.ConfigError as err:  # said as every other command says it, not a traceback
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    if not settings.bar.enabled:  # Waybar is still the bar: never show a second one
        print("neodesk: the bar is off ([bar] enabled = false in the config)")
        return EXIT_OK
    from neodesk.ui import layer_shell  # noqa: PLC0415 - imports GTK; only this command needs it

    layer_shell.ensure_preloaded()
    from neodesk.bar import main as bar_main  # noqa: PLC0415

    return bar_main.serve(dirs, settings)


def _print_results(query: str, dirs: paths.XdgDirs) -> int:
    from neodesk import desktop_entries  # noqa: PLC0415 - Gio only, no display needed
    from neodesk.indexer import store  # noqa: PLC0415
    from neodesk.launcher import ranking, sources_web  # noqa: PLC0415

    cfg = config.load(dirs.config_file)
    websites = (
        sources_web.Websites(sources_web.profiles(dirs.config_home, cfg.search.browsers))
        if cfg.search.browser_history
        else None
    )
    sources = ranking.Sources(
        desktop_entries.installed(),
        dirs.cache_dir / store.DB_NAME,
        dirs.home,
        websites,
        ranking.Usage(dirs.state_dir / ranking.USAGE_FILE),
    )
    suggested = sources_web.suggestions(query, enabled=cfg.search.web_suggestions)
    for title, items in ranking.results(query, sources, suggested):
        print(title)
        for row in items:
            print(f"   {row.title:<40.40} {row.kind_label:<20.20} {row.detail}")
    return EXIT_OK


def _with_start(request: ipc.Request) -> ipc.Request:
    """``request`` with this process's start (the key press): the host measures how long its surface took to show."""
    started = ipc.process_started()
    return ipc.Request(request.cmd, {**request.args, "started": started}) if started is not None else request


def _warm_request(dirs: paths.XdgDirs, request: ipc.Request) -> int:
    try:
        ipc.call(dirs.socket(ipc.WARM_SOCKET), _with_start(request), timeout=UI_REQUEST_TIMEOUT_S)
    except TimeoutError:
        print("neodesk: the warm host did not answer in time", file=sys.stderr)
        return EXIT_FAILED
    except OSError:
        print("neodesk: the warm host is not running (systemctl --user start neodesk-warm)", file=sys.stderr)
        return EXIT_NOT_RUNNING
    except ipc.RemoteError as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    return EXIT_OK


def _osd_command(dirs: paths.XdgDirs, action: str) -> int:
    """Hand a key to the warm host (it makes the change and shows the card), or make the change here without one."""
    try:
        ipc.call(dirs.socket(ipc.WARM_SOCKET), _with_start(ipc.Request("osd", {"action": action})))
    except FileNotFoundError, ConnectionRefusedError:
        return _osd_without_host(action)
    except TimeoutError:  # the host has the request and may have made the change: making it again would be twice
        print("neodesk: the warm host did not answer in time", file=sys.stderr)
        return EXIT_FAILED
    except (OSError, ipc.RemoteError) as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    return EXIT_OK


def _osd_without_host(action: str) -> int:
    from neodesk.osd import actions  # noqa: PLC0415 - WirePlumber and D-Bus only when the host is not running

    try:
        actions.without_host(action)
    except (ValueError, LookupError, OSError) as err:
        print(f"neodesk: osd {action}: {err}", file=sys.stderr)
        return EXIT_FAILED
    return EXIT_OK


def _launcher_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    query = " ".join(args.query)
    if args.print:
        return _print_results(query, dirs)
    return _warm_request(dirs, ipc.Request("launcher", {"query": query}))


def _view_command(files: Sequence[str]) -> int:
    from neodesk.viewer import app  # noqa: PLC0415 - imports GTK; only this command needs it

    return app.run(files)


def _print_windows() -> int:
    from neodesk import desktop_entries  # noqa: PLC0415 - Gio only, no display needed
    from neodesk.compositor.base import CompositorError  # noqa: PLC0415
    from neodesk.compositor.hyprland import Hyprland  # noqa: PLC0415
    from neodesk.switcher import model  # noqa: PLC0415

    try:
        windows = Hyprland().windows()
    except CompositorError as err:
        print(f"neodesk: {err}", file=sys.stderr)
        return EXIT_FAILED
    for line in model.print_lines(windows, desktop_entries.by_window_class()):
        print(line)
    return EXIT_OK


def _switcher_command(args: argparse.Namespace, dirs: paths.XdgDirs) -> int:
    if args.print:
        return _print_windows()
    request: dict[str, ipc.JsonValue] = {"view": args.view or ""}
    if args.preview is not None:
        request["preview"] = args.preview
    return _warm_request(dirs, ipc.Request("switcher", request))


def _seconds(text: str) -> float:
    try:
        value = float(text)
    except ValueError as err:
        msg = f"not a number of seconds: {text!r}"
        raise argparse.ArgumentTypeError(msg) from err
    if not value > 0:
        msg = f"must be above 0: {text!r}"
        raise argparse.ArgumentTypeError(msg)
    return value


def build_parser() -> argparse.ArgumentParser:
    """The argument parser for every ``neodesk`` subcommand."""
    parser = argparse.ArgumentParser(prog="neodesk", description=DESCRIPTION)
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    sub = parser.add_subparsers(dest="command", required=True)
    cfg = sub.add_parser("config", help="create, check or show the config file")
    cfg.add_argument("action", choices=("check", "show", "path"))
    theme = sub.add_parser("theme", help="list, apply or restore desktop themes")
    theme.add_argument("action", choices=("list", "apply", "restore", "status"))
    theme.add_argument("name", nargs="?", help="theme to apply (default: the configured one)")
    indexer = sub.add_parser("indexer", help="run, query or rebuild the file index")
    indexer.add_argument("action", choices=("serve", "status", "rebuild", "search"))
    indexer.add_argument("words", nargs="*", help="words to search for (search)")
    launcher = sub.add_parser("launcher", help="open or close the launcher (the same key closes it)")
    launcher.add_argument("--print", action="store_true", help="print the results for QUERY instead of showing them")
    launcher.add_argument("query", nargs="*", help="text to search for")
    switcher = sub.add_parser("switcher", help="show every open window to switch to (the same key closes it)")
    switcher.add_argument("--print", action="store_true", help="list the windows as text instead of showing them")
    switcher.add_argument(
        "--preview", type=_seconds, metavar="SECONDS", help="show it for SECONDS without taking the keyboard"
    )
    switcher.add_argument("--view", choices=("grid", "list", "gallery"), help="open in this view (default: the last)")
    dock = sub.add_parser("dock", help="wake the orb (bind to a tap of Super) or open/close the dock")
    dock.add_argument("action", choices=("wake", "toggle"))
    sub.add_parser("power-menu", help="open or close the power menu (bind to the power key; it closes it again)")
    sub.add_parser("apps", help="open or close All applications")
    settings = sub.add_parser("settings", help="open or close Settings (optionally on a page)")
    settings.add_argument(
        "page", nargs="?", default="", help="a page: network, bluetooth, sound, display, power, keyboard, …"
    )
    osd = sub.add_parser("osd", help="a top-row key: make its change and show the card (bind the keys to it)")
    osd.add_argument("action", choices=keys.ACTIONS, metavar="action", help=", ".join(keys.ACTIONS))
    screenshot = sub.add_parser("screenshot", help="take a screenshot or a screen recording (bind the keys to it)")
    screenshot.add_argument("action", choices=SCREENSHOT_ACTIONS, metavar="action", help=", ".join(SCREENSHOT_ACTIONS))
    view = sub.add_parser("view", help="show pictures, each file in its own window (the image viewer)")
    view.add_argument("files", nargs="*", metavar="FILE", help="images to open")
    sub.add_parser("warm", help="run the resident host (started by neodesk-warm.service)")
    sub.add_parser("bar", help="run the bar, in place of Waybar (started by neodesk-bar.service)")
    sub.add_parser("ping", help="check that the warm host answers")
    sub.add_parser("stats", help="the warm host's measurements (key-to-screen latency per surface)")
    migrate = sub.add_parser("migrate", help="replace the desktop-menus prototypes with NeoDesk (or undo it)")
    migrate.add_argument("--rollback", action="store_true", help="put everything back as it was before")
    which = migrate.add_mutually_exclusive_group()
    which.add_argument("--bar", action="store_true", help="NeoDesk's bar in place of Waybar (with --rollback: back)")
    which.add_argument(
        "--desktop",
        action="store_true",
        help="NeoDesk's power menu, switcher, key OSD and viewer in place of the prototypes (after --bar)",
    )
    which.add_argument(
        "--explorer",
        action="store_true",
        help="File Explorer in place of Thunar: folders, show in folder, Super+E and Super+F (Thunar stays installed)",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point; returns the process exit status."""
    args = build_parser().parse_args(argv)
    dirs = paths.resolve()
    commands: dict[str, Callable[[], int]] = {
        "config": lambda: _config_command(args, dirs),
        "ping": lambda: _ping_command(dirs),
        "stats": lambda: _stats_command(dirs),
        "launcher": lambda: _launcher_command(args, dirs),
        "switcher": lambda: _switcher_command(args, dirs),
        "dock": lambda: _warm_request(dirs, ipc.Request("dock", {"action": args.action})),
        "power-menu": lambda: _warm_request(dirs, ipc.Request("power-menu")),
        "apps": lambda: _warm_request(dirs, ipc.Request("all-apps")),
        "settings": lambda: _warm_request(dirs, ipc.Request("settings", {"page": args.page})),
        "osd": lambda: _osd_command(dirs, args.action),
        "screenshot": lambda: _warm_request(dirs, ipc.Request("screenshot", {"action": args.action})),
        "indexer": lambda: _indexer_command(args, dirs),
        "theme": lambda: _theme_command(args, dirs),
        "view": lambda: _view_command(args.files),
        "warm": lambda: _warm_command(dirs),
        "bar": lambda: _bar_command(dirs),
        "migrate": lambda: _migrate_command(
            dirs, rollback=args.rollback, bar=args.bar, desktop=args.desktop, explorer=args.explorer
        ),
    }
    return commands[args.command]()


if __name__ == "__main__":
    sys.exit(main())
