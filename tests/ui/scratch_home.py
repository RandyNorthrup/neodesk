# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The UI test scripts write configuration (hyprland.lua, NeoDesk's config, app state) under HOME.

Run by pytest, HOME is a temporary folder. Run any other way it can be the user's own, and on 2026-11-19 a
script run by hand replaced the user's hyprland.lua with the keyboard test's sample. So they refuse.
"""

import os
import pwd

from tests.neodesk import paths


def test_dirs() -> paths.XdgDirs:
    """The XDG folders, after checking they are not the user's real home."""
    dirs = paths.resolve()
    real_home = pwd.getpwuid(os.getuid()).pw_dir
    if os.path.realpath(dirs.home) == os.path.realpath(real_home):
        msg = f"refusing to run a UI test script against the real home {real_home}: run it through pytest"
        raise SystemExit(msg)
    return dirs
