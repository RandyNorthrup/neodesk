"""The bar follows its config file: [bar] changes apply at once, a broken file is ignored, off ends the bar."""

import dataclasses
import time
from collections.abc import Callable
from pathlib import Path

import pytest
from gi.repository import GLib

from neodesk import config
from neodesk.bar import main

SETTLE_S = 3.0


def spin(until: Callable[[], object], wait_s: float = SETTLE_S) -> bool:
    deadline = time.monotonic() + wait_s
    context = GLib.MainContext.default()
    while time.monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        if until():
            return True
        time.sleep(0.02)
    return False


def save(path: Path, settings: config.Config) -> None:
    config.write(settings, path)  # the way Settings writes it: a finished copy renamed over the file


@dataclasses.dataclass
class Watched:
    path: Path
    reload: main.Reload
    applied: list[config.BarConfig] = dataclasses.field(default_factory=list)
    stopped: list[bool] = dataclasses.field(default_factory=list)


@pytest.fixture
def watched(tmp_path: Path) -> Watched:
    path = tmp_path / "config.toml"
    save(path, dataclasses.replace(config.Config(), bar=config.BarConfig(enabled=True)))
    applied: list[config.BarConfig] = []
    stopped: list[bool] = []
    reload = main.Reload(path, applied.append, lambda: stopped.append(True))
    return Watched(path, reload, applied, stopped)


def test_a_changed_click_command_applies_at_once(watched: Watched) -> None:
    path, applied, stopped = watched.path, watched.applied, watched.stopped
    bar = config.BarConfig(enabled=True, volume_click="pavucontrol")
    save(path, dataclasses.replace(config.Config(), bar=bar))
    assert spin(lambda: applied)
    assert applied[-1] == bar
    assert not stopped


def test_a_broken_file_leaves_the_bar_as_it_is(watched: Watched, caplog: pytest.LogCaptureFixture) -> None:
    path, applied, stopped = watched.path, watched.applied, watched.stopped
    path.write_text("[bar]\nenabled = maybe\n", encoding="utf-8")
    assert spin(lambda: "keeps its settings" in caplog.text)
    assert not applied
    assert not stopped


def test_turning_the_bar_off_ends_it(watched: Watched) -> None:
    path, applied, stopped = watched.path, watched.applied, watched.stopped
    save(path, dataclasses.replace(config.Config(), bar=config.BarConfig(enabled=False)))
    assert spin(lambda: stopped)
    assert not applied
