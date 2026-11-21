"""Default apps (backend and page) and app overrides with GIO in an isolated XDG environment set by the test.

Prints one result per line for tests/integration/test_apps.py. GIO caches app information per process, which is
why this runs on its own.
"""

import os
import subprocess
from pathlib import Path

from gi.repository import Gio

from neodesk import app_overrides, paths
from neodesk.settings import controls as c
from neodesk.settings.backends import default_apps as da
from neodesk.settings.pages import default_apps as default_apps_page
from tests.integration.nm_mock import report
from tests.settings_fakes import controls


def gio_default(content_type: str) -> str:
    """What `gio mime` (the reference implementation) says opens ``content_type``."""
    out = subprocess.run(  # noqa: S603 - gio with fixed arguments
        ["/usr/bin/gio", "mime", content_type], capture_output=True, text=True, check=False
    ).stdout
    first = out.splitlines()[0] if out else ""
    return first.rsplit(": ", 1)[-1].strip() if "Default application" in first else ""


def refused(action: object, expected: str) -> bool:
    try:
        action()  # type: ignore[operator]
    except (c.SettingError, app_overrides.OverrideError) as err:
        return expected in str(err)
    return False


def defaults(config_home: Path) -> None:
    backend = da.DefaultApps(config_home)
    report("the system default is read", backend.default("image/png") == "viewer-one.desktop")
    report("gio mime agrees", gio_default("image/png") == "viewer-one.desktop")
    report(
        "capable apps listed",
        [i for i, _ in backend.capable("image/png")] == ["viewer-one.desktop", "viewer-two.desktop"],
    )
    backend.set_default("image/png", "viewer-two.desktop")
    report("the user's choice is saved where every app reads it", gio_default("image/png") == "viewer-two.desktop")
    report(
        "written to mimeapps.list",
        "image/png=viewer-two.desktop" in (config_home / "mimeapps.list").read_text(encoding="utf-8"),
    )
    report(
        "an app that cannot open the type is refused",
        refused(lambda: backend.set_default("application/pdf", "viewer-two.desktop"), "cannot open"),
    )
    backend.reset("image/png")
    report("reset goes back to the system default", gio_default("image/png") == "viewer-one.desktop")
    images = next(r for r in da.ROLES if r.key == "images")
    backend.set_role(images, "viewer-two.desktop")
    report(
        "a role sets every type the app can open",
        backend.default("image/png") == "viewer-two.desktop" and backend.default("image/jpeg") != "viewer-two.desktop",
    )
    backend.reset_role(images)
    report("a role resets", backend.default("image/png") == "viewer-one.desktop")
    report(
        "terminals are listed", [i for i, _ in backend.role_apps(da.TERMINAL)] == ["term-a.desktop", "term-b.desktop"]
    )
    backend.set_terminal("term-b.desktop")
    backend.set_terminal("term-a.desktop")
    report(
        "the terminal goes first in xdg-terminals.list",
        (config_home / "xdg-terminals.list").read_text(encoding="utf-8") == "term-a.desktop\nterm-b.desktop\n",
    )
    report("a non-terminal is refused", refused(lambda: backend.set_terminal("viewer-one.desktop"), "not a terminal"))
    report("reset all", backend.reset_all(["image/png"]) == 1 and backend.terminal() == "")
    report("file types are searchable", "application/pdf" in backend.file_types("pdf", 50))


# A user's own mimeapps.list: a comment, defaults for types no role covers, both association groups.
USERS_MIMEAPPS = """# Written by hand: keep these notes
[Default Applications]
x-scheme-handler/steam=steam.desktop
image/png = viewer-one.desktop
application/x-foo=foo.desktop;

[Added Associations]
image/png=viewer-two.desktop;viewer-one.desktop;
application/pdf=viewer-one.desktop;

[Removed Associations]
image/jpeg=viewer-two.desktop;
"""
PNG_LINE = "image/png = viewer-one.desktop\n"


def preserved(config_home: Path) -> None:
    """AC-DEF-2 through the page: only the targeted [Default Applications] lines change, everything else is kept."""
    mimeapps = config_home / "mimeapps.list"
    mimeapps.write_text(USERS_MIMEAPPS, encoding="utf-8")
    page = default_apps_page.DefaultAppsPage(da.DefaultApps(config_home))
    found = controls([*page.basic(), *page.advanced()])

    def text() -> str:
        return mimeapps.read_text(encoding="utf-8")

    found["Images"].set("viewer-two.desktop")
    report(
        "a role changes only its own line",
        text() == USERS_MIMEAPPS.replace(PNG_LINE, "image/png=viewer-two.desktop\n"),
    )
    report("GIO reads the new default", gio_default("image/png") == "viewer-two.desktop")
    report("the page shows it", found["Images"].get() == "viewer-two.desktop")
    found["Search file types"].set("image/png")
    png = next(control for control in found["Matching file types"].controls() if control.label == "image/png")
    png.set("")
    report("a file type's reset removes only its default line", text() == USERS_MIMEAPPS.replace(PNG_LINE, ""))
    report(
        "the system default is back and the page shows it",
        gio_default("image/png") == "viewer-one.desktop" and png.get() == "viewer-one.desktop",
    )
    found["PDF"].set("viewer-one.desktop")
    report(
        "a new default is added at the end of [Default Applications]",
        text()
        == USERS_MIMEAPPS.replace(PNG_LINE, "").replace(
            "foo.desktop;\n", "foo.desktop;\napplication/pdf=viewer-one.desktop\n"
        ),
    )
    reset = next(row for row in found["Back to the system default"].rows() if row.title == "PDF")
    reset.actions[0].run("")
    report("a role's reset removes only its lines", text() == USERS_MIMEAPPS.replace(PNG_LINE, ""))
    found["Images"].set("viewer-two.desktop")
    found["Reset all"].run()
    report(
        "Reset all keeps other types' defaults, both association groups and the comment",
        text() == USERS_MIMEAPPS.replace(PNG_LINE, ""),
    )


def overrides(dirs: paths.XdgDirs, system: Path) -> None:
    store = app_overrides.Overrides(dirs, [system])
    original = system / "applications" / "viewer-one.desktop"
    before = original.read_text(encoding="utf-8")
    props = store.read("viewer-one.desktop")
    report(
        "properties read",
        (props.name, props.command, props.keywords) == ("Viewer One", "true %f", ("photo", "picture")),
    )
    store.write(
        "viewer-one.desktop",
        app_overrides.with_value(app_overrides.with_value(props, "name", "Photos"), "environment", ("GDK_SCALE=2",)),
    )
    try:  # PyGObject raises when GIO cannot load the file (no override written)
        info = Gio.DesktopAppInfo.new_from_filename(str(store.override_path("viewer-one.desktop")))
    except TypeError:
        info = None
    report(
        "menus see the new name in every language",
        info is not None
        and info.get_display_name() == "Photos"
        and "Name[de]" not in store.override_path("viewer-one.desktop").read_text(encoding="utf-8"),
    )
    report(
        "the environment is part of the command",
        info is not None and info.get_commandline() == "env GDK_SCALE=2 true %f",
    )
    report("reading shows the command without it", store.read("viewer-one.desktop").command == "true %f")
    report("the original is untouched", original.read_text(encoding="utf-8") == before)
    store.write("viewer-one.desktop", app_overrides.with_value(store.read("viewer-one.desktop"), "autostart", True))
    report("launch at login adds an autostart entry", (dirs.config_home / "autostart" / "viewer-one.desktop").is_file())
    store.reset("viewer-one.desktop")
    report(
        "reset removes the override and the autostart entry",
        not store.modified("viewer-one.desktop")
        and not (dirs.config_home / "autostart" / "viewer-one.desktop").exists(),
    )
    report("the original shows again", store.read("viewer-one.desktop").name == "Viewer One")
    mine = store.override_path("viewer-two.desktop")
    mine.write_text("[Desktop Entry]\nType=Application\nName=My own\nExec=x\n", encoding="utf-8")
    store.reset("viewer-two.desktop")
    report("a hand-made override is never removed", mine.exists())
    report("a missing app is reported", refused(lambda: store.read("nothing.desktop"), "not installed"))
    for bad, why in (
        (("name", ""), "needs a name"),
        (("command", 'x "unclosed'), "unbalanced"),
        (("environment", ("not-valid",)), "NAME=value"),
        (("working_folder", "/nope"), "not a folder"),
        (("categories", ("a;b",)), "cannot contain"),
    ):
        report(
            f"{bad[0]} is checked",
            refused(lambda b=bad: store.write("viewer-one.desktop", app_overrides.with_value(props, *b)), why),
        )
    report(
        "unknown properties are refused",
        refused(lambda: app_overrides.with_value(props, "colour", "red"), "cannot be set"),
    )


def main() -> int:
    dirs = paths.resolve()
    defaults(dirs.config_home)
    preserved(dirs.config_home)
    overrides(dirs, Path(os.environ["XDG_DATA_DIRS"]))
    return 0


raise SystemExit(main())
