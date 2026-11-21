"""Drives the launcher surface inside a real compositor and prints one result per line."""

import os
import sys
from collections.abc import Sequence

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config, launching, paths  # noqa: E402
from neodesk.indexer import store, walker  # noqa: E402
from neodesk.launcher import ranking, sources_web, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui import scratch_home  # noqa: E402

SETTLE_MS = 500
POLL_MS = 50
SUGGEST_WAIT_MS = 3000  # suggestions arrive from a thread after the typing pause
NONE = Gdk.ModifierType(0)


def check_default_opener(dirs: paths.XdgDirs) -> None:
    calls: list[tuple[str, str]] = []

    def launch_app(desktop_file: str, run: object = None, *, files: Sequence[str] = ()) -> None:  # noqa: ARG001
        calls.append(("launch", desktop_file))

    launching.launch_app = launch_app
    launching.open_target = lambda target, run=None: calls.append(("open", target))  # noqa: ARG005
    launching.copy_text = lambda text: calls.append(("copy", text))
    launching.reveal = lambda path, run=None: calls.append(("reveal", path))  # noqa: ARG005
    plain = window.Launcher(window.Environment(dirs, config.SearchConfig(browser_history=False), None))
    rows = {
        "app": ranking.Result("app", "A", "", "", "app:a", "/a.desktop"),
        "file": ranking.Result("file", "f", "", "", "file:/f", "/f"),
        "site": ranking.Result("site", "s", "", "", "site:u", "https://u"),
        "search": ranking.Result("search", "q", "", "", "search:q", "https://g/?q"),
        "calc": ranking.Result("calc", "4", "", "", "calc", "4"),
    }
    for result in rows.values():
        plain._open_result(result, False)
    plain._open_result(rows["file"], True)
    plain._open_result(rows["site"], True)
    expected = [
        ("launch", "/a.desktop"),
        ("open", "/f"),
        ("open", "https://u"),
        ("open", "https://g/?q"),
        ("copy", "4"),
        ("reveal", "/f"),
        ("copy", "https://u"),
    ]
    print(f"default opener uses the desktop: {calls == expected}", flush=True)
    counts = ranking.Usage(dirs.state_dir / ranking.USAGE_FILE).counts
    print(f"usage recorded except searches and copies: {counts == {'app:a': 1, 'file:/f': 2, 'site:u': 1}}", flush=True)


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    dirs = scratch_home.test_dirs()
    db = store.Store(dirs.cache_dir / store.DB_NAME)
    db.replace_all([walker.Entry(str(dirs.home / "browser-notes.txt"), "browser-notes.txt", False, 0, 0)])
    db.set_state(store.IndexState.READY)
    db.close()
    asked: list[str] = []

    def fake_suggestions(query: str, *, enabled: bool, fetch: object = None) -> list[str]:  # noqa: ARG001
        asked.append(query)
        return [f"{query} download"] if enabled else []

    sources_web.suggestions = fake_suggestions
    opened: list[tuple[str, bool]] = []
    launcher = window.Launcher(
        window.Environment(dirs, config.SearchConfig(browser_history=False), None),
        opener=lambda r, reveal: opened.append((r.title, reveal)),
    )
    loop = GLib.MainLoop()
    keys = Gtk.EventControllerKey()

    def press(keyval: int, state: Gdk.ModifierType = NONE) -> None:
        launcher._key_pressed(keys, keyval, 0, state)

    def step_typed() -> bool:
        print(f"open: {launcher.is_open}", flush=True)
        for text in ("b", "br", "bro", "brow"):
            launcher.entry.set_text(text)  # typing quickly: only the last pause asks for suggestions
        waited = [0]

        def until_suggested() -> bool:
            waited[0] += 1
            arrived = any(r.title == "brow download" for _, r in launcher.rows)
            if arrived or waited[0] * POLL_MS >= SUGGEST_WAIT_MS:
                step_suggested()
                return False
            return True

        GLib.timeout_add(POLL_MS, until_suggested)
        return False

    def step_suggested() -> None:
        print(f"suggestions asked once for the last text: {asked == ['brow']}", flush=True)
        titles = [r.title for _, r in launcher.rows]
        print(f"top hit is the app: {titles[0] == 'Test Browser'}", flush=True)
        print(f"suggestion shown: {'brow download' in titles}", flush=True)
        press(Gdk.KEY_Down)
        print(f"down selects the second row: {launcher.selected == 1}", flush=True)
        press(Gdk.KEY_Return)
        print(f"enter opens the selection: {opened == [(titles[1], False)]} closed: {not launcher.is_open}", flush=True)
        launcher.toggle("browser-notes")
        press(Gdk.KEY_Return, Gdk.ModifierType.CONTROL_MASK)
        print(f"ctrl+enter reveals: {opened[-1] == ('browser-notes.txt', True)}", flush=True)
        launcher.toggle("calc")
        press(Gdk.KEY_Escape)
        print(f"esc clears first: {launcher.entry.get_text() == '' and launcher.is_open}", flush=True)
        press(Gdk.KEY_Escape)
        print(f"esc again closes: {not launcher.is_open}", flush=True)
        print(f"toggle twice closes: {launcher.toggle('x') and not launcher.toggle()}", flush=True)
        check_default_opener(dirs)
        loop.quit()

    launcher.toggle("")
    GLib.timeout_add(SETTLE_MS, step_typed)
    loop.run()
    return 0


if __name__ == "__main__":
    os.environ.setdefault("NEODESK_TEST", "1")
    sys.exit(main())
