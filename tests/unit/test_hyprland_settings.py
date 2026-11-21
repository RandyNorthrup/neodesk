"""NeoDesk's Hyprland settings: Lua rendering, live apply, persistence and the one-time include."""

from pathlib import Path

import pytest

from neodesk import paths
from neodesk.compositor import hyprland_settings as hs
from neodesk.compositor.base import CompositorError


def test_lua_literals_escape_and_nest() -> None:
    assert hs.lua(True) == "true"
    assert hs.lua(1.5) == "1.5"
    assert hs.lua('a "quoted" \\ path') == '"a \\"quoted\\" \\\\ path"'
    assert hs.lua(["a", 2]) == '{ "a", 2 }'
    assert hs.lua({"input": {"touchpad": {"natural_scroll": False}}}) == (
        "{\n    input = {\n        touchpad = {\n            natural_scroll = false,\n        },\n    },\n}"
    )
    with pytest.raises(ValueError, match="not a Lua identifier"):
        hs.lua({"bad key": 1})


def test_render_lists_every_kind_of_setting() -> None:
    wake = hs.Bind("SUPER + SUPER_L", "neodesk dock toggle", release=True)
    settings = hs.HyprSettings(
        config={"input": {"kb_layout": "us,de"}},
        monitors={"eDP-1": {"scale": 1.5}},
        env={"XCURSOR_SIZE": "32"},
        binds=[wake],
    )
    text = settings.render()
    assert 'hl.env("XCURSOR_SIZE", "32")' in text
    assert 'hl.monitor({\n    output = "eDP-1",\n    scale = 1.5,\n})' in text
    assert 'kb_layout = "us,de"' in text
    assert 'hl.bind("SUPER + SUPER_L", hl.dsp.exec_cmd("neodesk dock toggle"), { release = true })' in text


@pytest.fixture
def store(xdg_env: paths.XdgDirs) -> tuple[hs.Store, list[str]]:
    hypr = xdg_env.config_home / "hypr" / "hyprland.lua"
    hypr.parent.mkdir(parents=True)
    hypr.write_text('hl.config({ input = { kb_layout = "us" } })')
    applied: list[str] = []
    return hs.Store(xdg_env, applied.append), applied


def test_changes_apply_now_persist_and_include_once(store: tuple[hs.Store, list[str]], xdg_env: paths.XdgDirs) -> None:
    s, applied = store
    s.set_option(("input", "touchpad", "natural_scroll"), False)
    s.set_option(("input", "repeat_rate"), 40)
    s.set_monitor("eDP-1", {"mode": "2560x1600@60", "scale": 2})
    assert applied[0] == "hl.config(" + hs.lua({"input": {"touchpad": {"natural_scroll": False}}}) + ")"
    hypr = (xdg_env.config_home / "hypr" / "hyprland.lua").read_text()
    assert hypr.startswith('hl.config({ input = { kb_layout = "us" } })\n'), "the user's config is kept, first"
    assert hypr.count(hs.INCLUDE_MARKER) == 1
    assert hypr.rstrip().endswith(hs.INCLUDE_MARKER), "the include is last so NeoDesk's values win"
    backup = xdg_env.config_home / "hypr" / ("hyprland.lua" + hs.BACKUP_SUFFIX)
    assert backup.read_text() == 'hl.config({ input = { kb_layout = "us" } })'
    again = hs.Store(xdg_env, applied.append)
    assert again.option(("input", "repeat_rate")) == 40
    assert again.option(("input", "touchpad", "natural_scroll")) is False
    assert again.option(("input", "missing")) is None
    assert "repeat_rate = 40" in s.lua_path.read_text()


def test_a_rejected_change_is_not_saved(store: tuple[hs.Store, list[str]]) -> None:
    s, _ = store

    def refuse(code: str) -> None:
        msg = f"Hyprland rejected the change: {code}"
        raise CompositorError(msg)

    s.apply_now = refuse
    with pytest.raises(CompositorError):
        s.set_option(("input", "nonsense"), 1)
    assert s.option(("input", "nonsense")) is None
    assert not s.lua_path.exists()


def test_no_hyprland_config_is_an_error(xdg_env: paths.XdgDirs) -> None:
    s = hs.Store(xdg_env, lambda _code: None)
    with pytest.raises(CompositorError, match="does not exist"):
        s.set_env("XCURSOR_SIZE", "24")


def test_corrupt_state_starts_empty(xdg_env: paths.XdgDirs) -> None:
    xdg_env.state_dir.mkdir(parents=True)
    (xdg_env.state_dir / hs.STATE_FILE).write_text("{broken")
    assert hs.Store(xdg_env, lambda _c: None).settings == hs.HyprSettings()


@pytest.mark.parametrize(
    "text",
    [
        "[]",
        '{"config": []}',
        '{"config": {"input": {"kb_layout": null}}}',
        '{"monitors": {"eDP-1": 2}}',
        '{"env": {"XCURSOR_SIZE": 24}}',
        '{"binds": [{"keys": "SUPER"}]}',
        '{"binds": [{"keys": "SUPER", "command": "x", "repeat": true}]}',
        '{"shortcuts": {"keys": "SUPER"}}',
        '{"gestures": [{"fingers": true, "direction": "horizontal", "action": "workspace"}]}',
    ],
)
def test_state_of_the_wrong_shape_starts_empty(xdg_env: paths.XdgDirs, text: str) -> None:
    xdg_env.state_dir.mkdir(parents=True)
    (xdg_env.state_dir / hs.STATE_FILE).write_text(text)
    assert hs.Store(xdg_env, lambda _c: None).settings == hs.HyprSettings()


def test_state_written_by_neodesk_reads_back(store: tuple[hs.Store, list[str]], xdg_env: paths.XdgDirs) -> None:
    s, _ = store
    s.set_option(("input", "repeat_rate"), 40)
    s.set_env("XCURSOR_SIZE", "24")
    s.set_shortcuts([hs.Bind("SUPER + T", "kitty", release=True)], ["SUPER + Q"])
    s.set_gestures([hs.Gesture(3, "horizontal", "workspace")])
    assert hs.Store(xdg_env, lambda _c: None).settings == s.settings


def test_bind_list_replaces(store: tuple[hs.Store, list[str]]) -> None:
    s, _ = store
    s.set_binds([hs.Bind("SUPER + SPACE", "neodesk launcher")])
    s.set_binds([])
    assert "hl.bind" not in s.lua_path.read_text()
    assert Path(s.state_path).exists()
