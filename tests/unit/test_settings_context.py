"""What every Settings page shares: a change that cannot be saved is explained on the page like any other refusal."""

from collections.abc import Iterator

import pytest

from neodesk import paths
from neodesk.settings import controls as c
from neodesk.settings.context import Desktop


@pytest.fixture
def locked(xdg_env: paths.XdgDirs) -> Iterator[Desktop]:
    """A desktop whose config folder cannot be written (its file was read first)."""
    desktop = Desktop(xdg_env)
    desktop.load()  # writes the documented defaults
    folder = xdg_env.config_file.parent
    folder.chmod(0o500)
    try:
        yield desktop
    finally:
        folder.chmod(0o700)


def test_a_config_that_cannot_be_written_is_a_setting_error(locked: Desktop) -> None:
    before = locked.dirs.config_file.read_text(encoding="utf-8")
    with pytest.raises(c.SettingError, match=r"config\.toml: cannot write config: Permission denied$"):
        locked.set_config("dock", "magnify", value=False)
    assert locked.dirs.config_file.read_text(encoding="utf-8") == before, "nothing changed"


def test_nothing_is_told_of_a_change_that_was_not_saved(locked: Desktop) -> None:
    told: list[object] = []
    locked.on_config_changed.append(told.append)
    with pytest.raises(c.SettingError):
        locked.set_config("dock", "magnify", value=False)
    assert told == []
