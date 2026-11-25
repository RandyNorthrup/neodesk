"""AC-POWER-1, AC-LOCK-1, AC-NOTIFY-1/2 (backends): hypridle and mako configuration NeoDesk owns."""

import json
from collections.abc import Sequence
from pathlib import Path

import pytest

from neodesk import config
from neodesk.settings import controls as c
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import notifications as nt


class Commands:
    def __init__(self, answers: dict[str, str] | None = None, failing: frozenset[str] = frozenset()) -> None:
        self.calls: list[list[str]] = []
        self.answers, self.failing = answers or {}, failing

    def __call__(self, args: Sequence[str]) -> str:
        self.calls.append(list(args))
        key = " ".join(args)
        if key in self.failing:
            msg = f"{args[0]} failed"
            raise c.SettingError(msg)
        return self.answers.get(key, "")


def test_idle_renders_listeners_for_each_step() -> None:
    text = idl.render(idl.IdleSettings(lock_minutes=5, screen_off_minutes=10, sleep_minutes=30, lock_on_suspend=True))
    assert "before_sleep_cmd = loginctl lock-session" in text
    assert "inhibit_sleep = 3" in text
    assert "timeout = 300\n    on-timeout = loginctl lock-session" in text
    off, on = (f"hyprctl dispatch 'hl.dsp.dpms({{ action = \"{a}\" }})'" for a in ("disable", "enable"))
    assert f"timeout = 600\n    on-timeout = {off}\n    on-resume = {on}\n" in text
    assert f"    after_sleep_cmd = {on}\n" in text
    assert "timeout = 1800\n    on-timeout = systemctl suspend" in text
    never = idl.render(idl.IdleSettings(lock_minutes=0, screen_off_minutes=0, sleep_minutes=0, lock_on_suspend=False))
    assert "listener" not in never
    assert "before_sleep_cmd" not in never


def test_idle_write_backs_up_restarts_and_reads_back(tmp_path: Path) -> None:
    conf = tmp_path / "hypr" / "hypridle.conf"
    conf.parent.mkdir()
    conf.write_text("general {\n    lock_cmd = mine\n}\n", encoding="utf-8")
    commands = Commands(failing=frozenset({"pkill -x hypridle"}))
    idle = idl.Idle(tmp_path, commands)
    assert idle.read() == idl.IdleSettings(0, 0, 0, lock_on_suspend=False)  # the user's file has no timers
    wanted = idl.IdleSettings(lock_minutes=3, screen_off_minutes=4, sleep_minutes=0, lock_on_suspend=False)
    idle.write(wanted)
    idle.write(wanted)  # the backup keeps the user's original, not NeoDesk's first version
    assert idle.read() == wanted
    assert (tmp_path / "hypr" / "hypridle.conf.before-neodesk").read_text(encoding="utf-8").endswith("mine\n}\n")
    assert commands.calls == [["pkill", "-x", "hypridle"], ["hyprctl", "dispatch", 'hl.dsp.exec_cmd("hypridle")']] * 2
    with pytest.raises(c.SettingError, match="0 \\(never\\) to 720"):
        idle.write(idl.IdleSettings(lock_minutes=721))
    conf.write_text(f"{idl.MARKER}{{broken\n", encoding="utf-8")
    assert idle.read() == idl.IdleSettings(0, 0, 0, lock_on_suspend=False)
    assert idl.Idle(tmp_path / "none", commands).read() == idl.IdleSettings(0, 0, 0, lock_on_suspend=False)


def test_an_existing_hypridle_configuration_is_read_as_it_is() -> None:
    text = (
        "general {\n    before_sleep_cmd = loginctl lock-session\n}\n"
        "listener {\n    timeout = 150\n    on-timeout = brightnessctl -s set 10\n}\n"  # dimming: not one of ours
        "listener {\n    timeout = 300\n    on-timeout = loginctl lock-session\n}\n"
        "listener {\n    timeout = 330\n    on-timeout = hyprctl dispatch dpms off\n}\n"
        "listener {\n    timeout = 1800\n    on-timeout = systemctl suspend\n}\n"
    )
    assert idl.parse(text) == idl.IdleSettings(5, 6, 30, lock_on_suspend=True)


MAKO = "font=Inter 11\nanchor=bottom-left\ndefault-timeout=6000\n\n[urgency=critical]\ndefault-timeout=0\n"


def test_mako_blocks_go_before_the_first_section_and_at_the_end() -> None:
    settings = config.NotificationsConfig(position="top-center", timeout_seconds=10, history=20, muted=("Spotify",))
    text = nt.with_blocks(MAKO, settings)
    assert text.index(nt.TOP_START) < text.index("[urgency=critical]") < text.index(nt.END_START)
    assert nt.effective(text, "anchor") == "top-center"  # NeoDesk's globals come after the user's, so they win
    assert nt.effective(text, "default-timeout") == "10000"
    assert '[app-name="Spotify"]\ninvisible=1' in text
    assert "[mode=do-not-disturb]\ninvisible=1" in text
    again = nt.with_blocks(text, config.NotificationsConfig())
    assert again.count(nt.TOP_START) == again.count(nt.END_START) == 1  # replaced, not added twice
    assert nt.effective(again, "anchor") == "bottom-left"  # unmanaged again: the user's own value shows
    assert "Spotify" not in again
    assert nt.with_blocks("", config.NotificationsConfig()).startswith(nt.TOP_START)


def test_mako_settings_reload_or_rerender(tmp_path: Path) -> None:
    conf, template = tmp_path / "mako" / "config", tmp_path / "templates" / "mako"
    conf.parent.mkdir()
    conf.write_text(MAKO, encoding="utf-8")
    commands, rerendered = Commands(), []
    mako = nt.Notifications(conf, template, lambda: rerendered.append(1), commands)
    assert (mako.position(), mako.timeout_seconds(), mako.history_size()) == ("bottom-left", 6, 5)
    mako.apply(config.NotificationsConfig(history=50))
    assert mako.history_size() == 50
    assert commands.calls == [["makoctl", "reload"]]
    template.parent.mkdir()
    template.write_text("anchor={{position}}\n", encoding="utf-8")
    mako.apply(config.NotificationsConfig(position="top-left"))
    assert nt.effective(template.read_text(encoding="utf-8"), "anchor") == "top-left"
    assert rerendered == [1]
    with pytest.raises(c.SettingError, match="app name mako can match"):
        mako.apply(config.NotificationsConfig(muted=('evil"]\ninvisible=0',)))


def test_dnd_history_and_restore(tmp_path: Path) -> None:
    history = json.dumps([{"app_name": "kitty", "summary": "Done"}, {"app_name": None, "summary": None}, "junk"])
    commands = Commands({"makoctl mode": "default\ndo-not-disturb\n", "makoctl history -j": history})
    mako = nt.Notifications(tmp_path / "config", tmp_path / "template", lambda: None, commands)
    assert mako.dnd()
    mako.set_dnd(False)
    assert mako.history() == [nt.Note("kitty", "Done"), nt.Note("Unknown app", "")]
    assert mako.restore() == "Shown again"
    assert commands.calls[1:] == [
        ["makoctl", "mode", "-r", "do-not-disturb"],
        ["makoctl", "history", "-j"],
        ["makoctl", "restore"],
    ]
    broken = nt.Notifications(
        tmp_path / "config",
        tmp_path / "template",
        lambda: None,
        Commands(failing=frozenset({"makoctl mode", "makoctl history -j"})),
    )
    assert (broken.dnd(), broken.history(), broken.text()) == (False, [], "")


@pytest.mark.parametrize(
    "marker",
    [
        '{"lock_minutes": "5"}',  # text, not minutes
        '{"lock_minutes": 5.5}',
        '{"sleep_minutes": true}',
        '{"screen_off_minutes": 721}',
        '{"lock_on_suspend": 1}',
        '{"colour": "red"}',
        "[5]",
    ],
)
def test_a_marker_neodesk_cannot_have_written_is_read_as_a_plain_configuration(tmp_path: Path, marker: str) -> None:
    """Defect fixed: a hand-edited marker reached the page as text or fractions and failed when it was written."""
    conf = tmp_path / "hypr" / "hypridle.conf"
    conf.parent.mkdir()
    listener = "listener {\n    timeout = 120\n    on-timeout = loginctl lock-session\n}\n"
    conf.write_text(f"{idl.MARKER}{marker}\n{listener}", encoding="utf-8")
    assert idl.Idle(tmp_path, Commands()).read() == idl.IdleSettings(2, 0, 0, lock_on_suspend=False)
    conf.write_text(f'{idl.MARKER}{{"lock_minutes": 0}}\n{listener}', encoding="utf-8")
    assert idl.Idle(tmp_path, Commands()).read() == idl.IdleSettings(lock_minutes=0), "a valid marker still wins"


@pytest.mark.parametrize("output", ["5", "null", "true", '"text"', '{"app_name": "x"}'])
def test_mako_history_that_is_not_a_list_is_empty(tmp_path: Path, output: str) -> None:
    """Defect fixed: a number or null from makoctl failed the page instead of showing no history."""
    mako = nt.Notifications(tmp_path / "c", tmp_path / "t", lambda: None, Commands({"makoctl history -j": output}))
    assert mako.history() == []
