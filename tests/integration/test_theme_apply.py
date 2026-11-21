"""AC-THEME-1/2/3: apply themes every surface and reloads it quickly; restore brings back exact originals."""

import shutil
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import config, paths
from neodesk.helper import client
from neodesk.theme import apply, model

if TYPE_CHECKING:
    from collections.abc import Sequence

pytestmark = pytest.mark.integration

FIXTURES = Path(__file__).parents[1] / "fixtures" / "theme"
THEME_SWITCH_BUDGET_S = 3.0
FOLDER_SVG = '<svg><path fill="#5294e2"/><path fill="#4877b1"/></svg>'
USER_FILES = {
    "waybar/style.css": "waybar-style.css",
    "mako/config": "mako.conf",
    "hypr/hyprland.lua": "hyprland.lua",
    "hypr/hyprlock.conf": "hyprlock.conf",
    "hypr/hyprtoolkit.conf": "hyprtoolkit.conf",
    "kitty/kitty.conf": "kitty.conf",
}


class FakeRunner:
    """Records commands; gsettings remembers values like the real one."""

    def __init__(self, sddm_exit: int = 0) -> None:
        self.calls: list[list[str]] = []
        self.settings = {"gtk-theme": "RoseGold", "icon-theme": "RoseGold"}
        self.sddm_exit = sddm_exit

    def __call__(self, argv: Sequence[str]) -> apply.Result:
        self.calls.append(list(argv))
        if argv[:2] == ["gsettings", "get"]:
            return apply.Result(0, f"'{self.settings[argv[3]]}'")
        if argv[:2] == ["gsettings", "set"]:
            self.settings[argv[3]] = argv[4]
        if argv[0] == client.PKEXEC:
            return apply.Result(self.sddm_exit, "" if self.sddm_exit == 0 else "dismissed")
        return apply.Result(0, "")


@pytest.fixture
def desktop(xdg_env: paths.XdgDirs, tmp_path: Path) -> tuple[paths.XdgDirs, Path]:
    for rel, fixture in USER_FILES.items():
        target = xdg_env.config_home / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(FIXTURES / fixture, target)
    icons = tmp_path / "Papirus-Dark"
    for size in ("48x48", "16x16"):
        (icons / size / "places").mkdir(parents=True)
    (icons / "48x48" / "places" / "folder.svg").write_text(FOLDER_SVG)
    (icons / "48x48" / "places" / "folder-red.svg").write_text(FOLDER_SVG)
    (icons / "48x48" / "places" / "folder-home.svg").write_text(FOLDER_SVG)
    (icons / "48x48" / "places" / "user-home.svg").symlink_to("folder-home.svg")
    (icons / "16x16" / "places" / "folder.svg").write_text("<style>.ColorScheme-Text { color:#dfdfdf; }</style>")
    return xdg_env, icons


def _snapshot(root: Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in root.rglob("*") if p.is_file() and not p.is_symlink()}


def test_apply_themes_every_surface_and_reloads(desktop: tuple[paths.XdgDirs, Path]) -> None:
    dirs, icons = desktop
    runner = FakeRunner()
    ctx = apply.Context(dirs, runner=runner, icon_source=icons, state=apply.load_state(dirs))
    rose, slate = model.builtin("rose-gold"), model.builtin("slate")
    report = apply.apply_theme(slate, config.THEMED_SURFACES, ctx, rose)
    assert report.failed == {}
    assert sorted(report.done) == sorted(config.THEMED_SURFACES)
    assert report.seconds < THEME_SWITCH_BUDGET_S

    cfg = dirs.config_home
    assert (cfg / "waybar/style.css").read_text().startswith('@import url("file://')
    assert "@define-color neodesk_accent #8a9db6;" in (cfg / "neodesk/generated/waybar-colors.css").read_text()
    assert "border-color=#8a9db6" in (cfg / "mako/config").read_text()
    assert "outer_color = rgba(8a9db6ff)" in (cfg / "hypr/hyprlock.conf").read_text()
    assert "accent = rgba(8a9db6ff)" in (cfg / "hypr/hyprtoolkit.conf").read_text()
    assert (cfg / "hypr/hyprland.lua").read_text().startswith("local NEODESK = dofile(")
    assert 'accent = "8a9db6",' in (cfg / "neodesk/generated/hyprland-colors.lua").read_text()
    assert (cfg / "kitty/kitty.conf").read_text().endswith("include neodesk-theme.conf\n")
    assert "background #0b0e12" in (cfg / "kitty/neodesk-theme.conf").read_text()
    gtk = (dirs.data_home / "themes/NeoDesk/gtk-3.0/gtk.css").read_text()
    assert "#8a9db6" in gtk
    assert "{{" not in gtk
    folder = (dirs.data_home / "icons/NeoDesk/48x48/places/folder.svg").read_text()
    assert slate.accent.hex in folder
    assert not (dirs.data_home / "icons/NeoDesk/48x48/places/folder-red.svg").exists()
    assert (dirs.data_home / "icons/NeoDesk/48x48/places/user-home.svg").is_symlink()
    assert "Directories=16x16/places,48x48/places" in (dirs.data_home / "icons/NeoDesk/index.theme").read_text()

    for expected in (
        ["pkill", "-USR2", "-x", "waybar"],
        ["hyprctl", "reload"],
        ["makoctl", "reload"],
        ["pkill", "-USR1", "-x", "kitty"],
        [client.PKEXEC, str(client.HELPER), "sddm-theme", "rose-gold", "slate"],
    ):
        assert expected in runner.calls
    assert runner.settings == {"gtk-theme": "NeoDesk", "icon-theme": "NeoDesk"}


def test_second_apply_only_rewrites_colours(desktop: tuple[paths.XdgDirs, Path]) -> None:
    dirs, icons = desktop
    ctx = apply.Context(dirs, runner=FakeRunner(), icon_source=icons)
    rose = model.builtin("rose-gold")
    apply.apply_theme(model.builtin("slate"), config.THEMED_SURFACES, ctx, rose)
    style_after_adoption = (dirs.config_home / "waybar/style.css").read_text()
    runner = FakeRunner()
    runner.settings = {"gtk-theme": "NeoDesk", "icon-theme": "NeoDesk"}  # as the first apply left them
    ctx2 = apply.Context(dirs, runner=runner, icon_source=icons, state=apply.load_state(dirs))
    apply.apply_theme(model.builtin("sand"), config.THEMED_SURFACES, ctx2, model.builtin("slate"))
    assert (dirs.config_home / "waybar/style.css").read_text() == style_after_adoption
    assert "#cdab7e" in (dirs.config_home / "neodesk/generated/waybar-colors.css").read_text()
    assert [client.PKEXEC, str(client.HELPER), "sddm-theme", "rose-gold", "sand"] in runner.calls
    assert ["gsettings", "set", apply.GSETTINGS_SCHEMA, "gtk-theme", "Adwaita"] in runner.calls, "forced GTK reload"


def test_restore_returns_byte_identical_originals(desktop: tuple[paths.XdgDirs, Path]) -> None:
    dirs, icons = desktop
    before = _snapshot(dirs.config_home)
    runner = FakeRunner()
    ctx = apply.Context(dirs, runner=runner, icon_source=icons)
    apply.apply_theme(model.builtin("forest-green"), config.THEMED_SURFACES, ctx, model.builtin("rose-gold"))
    assert _snapshot(dirs.config_home) != before
    report = apply.restore(apply.Context(dirs, runner=runner, icon_source=icons, state=apply.load_state(dirs)))
    assert report.failed == {}
    assert _snapshot(dirs.config_home) == before
    assert not (dirs.data_home / "themes/NeoDesk").exists()
    assert not (dirs.data_home / "icons/NeoDesk").exists()
    assert runner.settings == {"gtk-theme": "RoseGold", "icon-theme": "RoseGold"}
    assert [client.PKEXEC, str(client.HELPER), "sddm-restore"] in runner.calls
    assert apply.load_state(dirs) == {}


def test_missing_files_get_packaged_defaults_and_are_removed_on_restore(xdg_env: paths.XdgDirs) -> None:
    ctx = apply.Context(xdg_env, runner=FakeRunner())
    report = apply.apply_theme(model.builtin("sand"), ["mako", "waybar", "kitty"], ctx, model.builtin("rose-gold"))
    assert report.failed == {}
    assert "border-color=#cdab7e" in (xdg_env.config_home / "mako/config").read_text()
    apply.restore(apply.Context(xdg_env, runner=FakeRunner(), state=apply.load_state(xdg_env)))
    assert not (xdg_env.config_home / "mako/config").exists()
    assert not (xdg_env.config_home / "waybar/style.css").exists()
    assert not (xdg_env.config_home / "kitty/kitty.conf").exists()


def test_an_invalid_edited_template_fails_only_its_surface(desktop: tuple[paths.XdgDirs, Path]) -> None:
    dirs, icons = desktop
    ctx = apply.Context(dirs, runner=FakeRunner(), icon_source=icons)
    rose, slate = model.builtin("rose-gold"), model.builtin("slate")
    apply.apply_theme(slate, ["mako", "kitty"], ctx, rose)
    (dirs.config_home / "neodesk/templates/mako").write_text("border-color=#{{acent}}\n")  # a typo by the user
    report = apply.apply_theme(rose, ["mako", "kitty"], ctx, slate)
    assert "unknown placeholder {{acent}}" in report.failed["mako"]
    assert report.done == ["kitty"]
    assert "background #0d0809" in (dirs.config_home / "kitty/neodesk-theme.conf").read_text()


def test_a_file_that_is_not_utf8_fails_only_its_surface(desktop: tuple[paths.XdgDirs, Path]) -> None:
    dirs, icons = desktop
    (dirs.config_home / "mako/config").write_bytes(b"background-color=#b76e79\xff\n")
    ctx = apply.Context(dirs, runner=FakeRunner(), icon_source=icons)
    report = apply.apply_theme(model.builtin("slate"), ["mako", "kitty"], ctx, model.builtin("rose-gold"))
    assert report.failed == {"mako": f"{dirs.config_home / 'mako/config'} is not UTF-8 text"}
    assert report.done == ["kitty"]
    assert "mako" not in apply.load_state(dirs), "the failed adoption is undone"
    assert not (dirs.config_home / "mako/config.before-neodesk").exists()
    (dirs.config_home / "mako/config").write_text("background-color=#b76e79\n")  # the user fixes the file
    ctx = apply.Context(dirs, runner=FakeRunner(), icon_source=icons, state=apply.load_state(dirs))
    report = apply.apply_theme(model.builtin("slate"), ["mako"], ctx, model.builtin("rose-gold"))
    assert report.done == ["mako"], "the next apply adopts the file afresh"
    assert (dirs.config_home / "mako/config").read_text() == "background-color=#8a9db6\n"


@pytest.mark.parametrize("text", ["{broken", "[]", '{"mako": 1}'])
def test_a_corrupt_state_file_is_reported(xdg_env: paths.XdgDirs, text: str) -> None:
    xdg_env.state_dir.mkdir(parents=True)
    (xdg_env.state_dir / apply.STATE_FILE).write_text(text)
    with pytest.raises(apply.SurfaceError, match="is corrupt"):
        apply.load_state(xdg_env)


def test_a_command_without_an_answer_is_reported_not_raised(tmp_path: Path) -> None:
    slow = tmp_path / "slow"
    slow.write_text("#!/bin/sh\nsleep 5\n")
    slow.chmod(0o755)
    assert apply.run_command([str(slow)], 1) == apply.Result(apply.TIMED_OUT, "no answer within 1 s")
    assert apply.run_command([str(tmp_path / "absent")]) == apply.Result(127, "")


def test_the_login_screen_waits_for_the_password_prompt(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch
) -> None:
    timeouts: list[int] = []

    def run(_argv: Sequence[str], timeout_s: int = apply.COMMAND_TIMEOUT_S) -> apply.Result:
        timeouts.append(timeout_s)
        return apply.Result(0, "")

    monkeypatch.setattr(apply, "run_command", run)
    ctx = apply.Context(xdg_env)
    report = apply.apply_theme(model.builtin("slate"), ["sddm"], ctx, model.builtin("rose-gold"))
    assert report.done == ["sddm"]
    apply.restore(ctx)
    assert timeouts == [client.TIMEOUT_S, client.TIMEOUT_S], "pkexec waits for the administrator password"


def test_one_failing_surface_does_not_stop_the_others(desktop: tuple[paths.XdgDirs, Path], tmp_path: Path) -> None:
    dirs, _icons = desktop
    ctx = apply.Context(dirs, runner=FakeRunner(sddm_exit=126), icon_source=tmp_path / "absent")
    report = apply.apply_theme(model.builtin("slate"), config.THEMED_SURFACES, ctx, model.builtin("rose-gold"))
    assert set(report.failed) == {"icons", "sddm"}
    assert "papirus-icon-theme" in report.failed["icons"]
    assert "authorisation refused" in report.failed["sddm"] or "dismissed" in report.failed["sddm"]
    assert "border-color=#8a9db6" in (dirs.config_home / "mako/config").read_text()
    assert "icons" not in apply.load_state(dirs)
