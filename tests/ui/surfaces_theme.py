"""The warm host's surfaces, built as the host builds them, follow the theme.

A theme chosen in Settings, and one written into the config file by hand, reach the stylesheet, the orb and the
recreated surfaces' CSS.
"""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config, paths  # noqa: E402
from neodesk.bar import theming  # noqa: E402
from neodesk.settings import controls  # noqa: E402
from neodesk.surfaces import Surfaces  # noqa: E402
from tests.ui import scratch_home  # noqa: E402
from tests.ui.waiting import when  # noqa: E402


def themes(surfaces: Surfaces) -> tuple[str, str, str]:
    return surfaces.stylesheet.theme.key, surfaces.dock.orb.theme.key, theming.current().key


def main() -> int:
    Gtk.init()
    dirs = scratch_home.test_dirs()
    # Nothing outside NeoDesk is themed (SDDM would ask for the administrator password).
    config.write(config.with_value(config.DEFAULT, "appearance", "themed_surfaces", ()), dirs.config_file)
    surfaces = Surfaces(paths.resolve())
    page = next(spec for spec in surfaces.settings.specs if spec.id == "appearance")
    choice = next(
        control
        for section in page.basic()
        for control in section.controls
        if isinstance(control, controls.Choice) and control.label == "Theme"
    )
    loop = GLib.MainLoop()
    animations = next(
        control
        for spec in (page.basic, page.advanced)
        for section in spec()
        for control in section.controls
        if isinstance(control, controls.Choice) and control.label == "Animations"
    )
    animations.set("off")
    off = surfaces.dock.reduced_motion and surfaces.dock.orb.reduced_motion
    animations.set("full")
    print(f"the Animations setting reaches the running dock: {off and not surfaces.dock.reduced_motion}", flush=True)
    choice.set("slate")
    print(f"a theme chosen in Settings reaches every surface: {themes(surfaces) == ('slate',) * 3}", flush=True)
    text = dirs.config_file.read_text(encoding="utf-8")
    dirs.config_file.write_text(text.replace('theme = "slate"', 'theme = "sand"'), encoding="utf-8")

    def edited() -> None:
        print(f"and so does one written into the file: {themes(surfaces) == ('sand',) * 3}", flush=True)
        loop.quit()

    when(lambda: themes(surfaces) == ("sand",) * 3, edited)
    loop.run()
    return 0


sys.exit(main())
