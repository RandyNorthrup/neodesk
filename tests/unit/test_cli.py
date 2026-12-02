"""The neodesk command: exit statuses and output for config and ping."""

import argparse
import os
from collections.abc import Mapping, Sequence
from pathlib import Path

import pytest

from neodesk import cli, config, ipc, paths


def test_config_path_prints_the_xdg_location(xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]) -> None:
    assert cli.main(["config", "path"]) == cli.EXIT_OK
    assert capsys.readouterr().out.strip() == str(xdg_env.config_file)


def test_config_check_creates_defaults_and_show_lists_them(
    xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]
) -> None:
    assert cli.main(["config", "check"]) == cli.EXIT_OK
    assert xdg_env.config_file.exists()
    assert cli.main(["config", "show"]) == cli.EXIT_OK
    out = capsys.readouterr().out
    assert "appearance.theme = 'rose-gold'" in out
    assert out.count("\n") == len(config.entries())


def test_invalid_config_fails_with_its_message(xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]) -> None:
    xdg_env.config_file.parent.mkdir(parents=True)
    xdg_env.config_file.write_text('[appearance]\ntheme = "pink"\n', encoding="utf-8")
    assert cli.main(["config", "check"]) == cli.EXIT_FAILED
    assert "appearance.theme: expected one of" in capsys.readouterr().err


def test_ping_reports_a_missing_host(xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]) -> None:
    assert not xdg_env.socket("warm").exists()
    assert cli.main(["ping"]) == cli.EXIT_NOT_RUNNING
    assert "not running" in capsys.readouterr().err


def test_a_command_is_required() -> None:
    with pytest.raises(SystemExit) as caught:
        cli.main([])
    assert caught.value.code == 2


@pytest.mark.usefixtures("xdg_env")
def test_theme_list_marks_the_configured_theme(capsys: pytest.CaptureFixture[str]) -> None:
    assert cli.main(["theme", "list"]) == cli.EXIT_OK
    lines = capsys.readouterr().out.splitlines()
    assert lines[0] == "* rose-gold      Rose Gold"
    assert lines[1] == "  slate          Slate"
    assert len(lines) == len(config.THEME_NAMES)


@pytest.mark.usefixtures("xdg_env")
def test_theme_status_lists_every_surface(capsys: pytest.CaptureFixture[str]) -> None:
    assert cli.main(["theme", "status"]) == cli.EXIT_OK
    out = capsys.readouterr().out.splitlines()
    assert out[0].split() == ["waybar", "on", "not", "adopted"]
    assert len(out) == len(config.THEMED_SURFACES)


def test_theme_apply_updates_config_and_reports(
    xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    from neodesk.theme import apply  # noqa: PLC0415

    ran: list[list[str]] = []

    def fake(argv: Sequence[str], _timeout_s: int = apply.COMMAND_TIMEOUT_S) -> apply.Result:
        ran.append(list(argv))
        return apply.Result(0, "")

    monkeypatch.setattr(apply, "run_command", fake)
    xdg_env.config_file.parent.mkdir(parents=True)
    config.write(config.with_value(config.DEFAULT, "appearance", "themed_surfaces", ("mako",)), xdg_env.config_file)
    assert cli.main(["theme", "apply", "sand"]) == cli.EXIT_OK
    assert ran == [["makoctl", "reload"]]  # the fake ran, not the real tool against this desktop
    assert config.load(xdg_env.config_file).appearance.theme == "sand"
    assert "border-color=#cdab7e" in (xdg_env.config_home / "mako/config").read_text()
    assert "apply: 1 done, 0 failed" in capsys.readouterr().out
    assert cli.main(["theme", "restore"]) == cli.EXIT_OK
    assert not (xdg_env.config_home / "mako/config").exists()


def test_theme_apply_reports_failures_and_unknown_themes(
    xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    from neodesk.theme import apply  # noqa: PLC0415

    monkeypatch.setattr(apply, "run_command", lambda _argv, _timeout_s=0: apply.Result(0, ""))
    assert cli.main(["theme", "apply", "pink"]) == cli.EXIT_FAILED
    assert "unknown theme 'pink'" in capsys.readouterr().err
    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    config.write(config.with_value(config.DEFAULT, "appearance", "themed_surfaces", ("hyprland",)), xdg_env.config_file)
    assert cli.main(["theme", "apply"]) == cli.EXIT_FAILED
    assert "hyprland     FAILED:" in capsys.readouterr().err


def test_theme_commands_refuse_an_invalid_config(xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]) -> None:
    xdg_env.config_file.parent.mkdir(parents=True)
    xdg_env.config_file.write_text("[appearance]\nanimations = 3\n", encoding="utf-8")
    assert cli.main(["theme", "list"]) == cli.EXIT_FAILED
    assert "appearance.animations" in capsys.readouterr().err


def test_migrate_command_runs_and_rolls_back(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    hypr = xdg_env.config_home / "hypr"
    hypr.mkdir(parents=True)
    (hypr / "hyprland.lua").write_text(
        'hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("/x/.local/bin/launcher"))\n', encoding="utf-8"
    )
    monkeypatch.setattr(cli, "SYSTEMCTL", "/usr/bin/true")  # every unit "exists", nothing is changed
    assert cli.main(["migrate"]) == cli.EXIT_OK
    assert "Migrated." in capsys.readouterr().out
    assert 'exec_cmd("neodesk launcher")' in (hypr / "hyprland.lua").read_text(encoding="utf-8")
    assert cli.main(["migrate"]) == cli.EXIT_FAILED
    assert "already migrated" in capsys.readouterr().err
    assert cli.main(["migrate", "--rollback"]) == cli.EXIT_OK
    assert "Rolled back." in capsys.readouterr().out
    assert "/x/.local/bin/launcher" in (hypr / "hyprland.lua").read_text(encoding="utf-8")


def test_migrate_bar_switches_and_gives_waybar_back(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    hypr = xdg_env.config_home / "hypr"
    hypr.mkdir(parents=True)
    (hypr / "hyprland.lua").write_text('hl.exec_cmd("waybar")\nhl.exec_cmd("mako")\n', encoding="utf-8")
    monkeypatch.setattr(cli, "SYSTEMCTL", "/usr/bin/true")  # the bar's unit "exists", nothing is changed
    asked: list[str] = []

    def waybar(action: str) -> int:  # never the real Waybar
        asked.append(action)
        return 0

    started: list[list[str]] = []

    def spawn(argv: Sequence[str], _env: Mapping[str, str] | None = None) -> None:
        started.append(list(argv))

    monkeypatch.setattr(cli, "_waybar", waybar)
    monkeypatch.setattr("neodesk.launching.spawn", spawn)
    assert cli.main(["migrate", "--bar"]) == cli.EXIT_OK
    assert "NeoDesk's bar is on" in capsys.readouterr().out
    assert asked == ["pgrep", "pkill"]
    assert config.load(xdg_env.config_file).bar.enabled
    assert cli.main(["migrate", "--bar", "--rollback"]) == cli.EXIT_OK
    assert "Waybar is back." in capsys.readouterr().out
    assert started == [["waybar"]]
    assert 'hl.exec_cmd("waybar")' in (hypr / "hyprland.lua").read_text(encoding="utf-8")
    assert cli.main(["migrate", "--bar", "--rollback"]) == cli.EXIT_FAILED
    assert "nothing to roll back" in capsys.readouterr().err


def test_migrate_desktop_retires_the_prototypes_and_brings_them_back(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    hypr = xdg_env.config_home / "hypr"
    hypr.mkdir(parents=True)
    (hypr / "hyprland.lua").write_text('hl.bind("XF86PowerOff", hl.dsp.exec_cmd("~/.local/bin/power-menu"))\n')
    (xdg_env.state_dir).mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(cli, "SYSTEMCTL", "/usr/bin/true")  # the warm host's unit "exists", nothing is changed
    monkeypatch.setattr(cli, "_installed", lambda app_id: app_id == "org.neodesk.ImageViewer.desktop")
    assert cli.main(["migrate", "--desktop"]) == cli.EXIT_FAILED
    assert "switch the bar first" in capsys.readouterr().err
    (xdg_env.state_dir / "bar-migration.json").write_text("{}", encoding="utf-8")
    assert cli.main(["migrate", "--desktop"]) == cli.EXIT_OK
    assert "power menu, switcher, key OSD and viewer are in use" in capsys.readouterr().out
    assert 'exec_cmd("neodesk power-menu")' in (hypr / "hyprland.lua").read_text(encoding="utf-8")
    assert cli.main(["migrate", "--desktop", "--rollback"]) == cli.EXIT_OK
    assert "The prototypes are back." in capsys.readouterr().out
    assert "~/.local/bin/power-menu" in (hypr / "hyprland.lua").read_text(encoding="utf-8")
    with pytest.raises(SystemExit):
        cli.main(["migrate", "--bar", "--desktop"])  # one switch at a time


def test_migrate_explorer_takes_folders_from_thunar_and_gives_them_back(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    mimeapps = xdg_env.config_home / "mimeapps.list"
    mimeapps.parent.mkdir(parents=True)
    mimeapps.write_text("[Default Applications]\ninode/directory=thunar.desktop\n", encoding="utf-8")
    monkeypatch.setattr(cli, "SYSTEMCTL", "/usr/bin/false")  # File Explorer's unit is not installed
    monkeypatch.setattr(cli, "_installed", lambda app_id: app_id == "org.neodesk.FileExplorer.desktop")
    assert cli.main(["migrate", "--explorer"]) == cli.EXIT_FAILED
    assert "File Explorer is not installed" in capsys.readouterr().err
    monkeypatch.setattr(cli, "SYSTEMCTL", "/usr/bin/true")  # now it is (and nothing is changed by systemctl)
    assert cli.main(["migrate", "--explorer"]) == cli.EXIT_OK
    assert "File Explorer opens folders now" in capsys.readouterr().out
    assert mimeapps.read_text(encoding="utf-8").endswith("inode/directory=org.neodesk.FileExplorer.desktop\n")
    assert cli.main(["migrate", "--explorer", "--rollback"]) == cli.EXIT_OK
    assert "Thunar opens folders again" in capsys.readouterr().out
    assert mimeapps.read_text(encoding="utf-8") == "[Default Applications]\ninode/directory=thunar.desktop\n"
    with pytest.raises(SystemExit):
        cli.main(["migrate", "--desktop", "--explorer"])  # one switch at a time


HELP = Path(__file__).parents[1] / "golden" / "cli" / "help.txt"


def test_help_text_matches_golden(monkeypatch: pytest.MonkeyPatch) -> None:
    """Every command's help is part of the documented interface (regenerate with NEODESK_UPDATE_GOLDEN=1)."""
    monkeypatch.setenv("COLUMNS", "100")  # argparse wraps to the terminal
    parser = cli.build_parser()
    pages = [parser.format_help()]
    sub = next(a for a in parser._actions if isinstance(a, argparse._SubParsersAction))
    pages += [f"== {name}\n{command.format_help()}" for name, command in sub.choices.items()]
    text = "\n".join(pages).replace("usage: pytest", "usage: neodesk").replace("usage: __main__.py", "usage: neodesk")
    if os.environ.get("NEODESK_UPDATE_GOLDEN") == "1":
        HELP.write_text(text, encoding="utf-8")
    assert HELP.read_text(encoding="utf-8") == text


@pytest.mark.parametrize(
    ("argv", "request_name", "args"),
    [
        (["dock", "wake"], "dock", {"action": "wake"}),
        (["dock", "toggle"], "dock", {"action": "toggle"}),
        (["apps"], "all-apps", {}),
        (["power-menu"], "power-menu", {}),
        (["settings"], "settings", {"page": ""}),
        (["settings", "sound"], "settings", {"page": "sound"}),
        (["switcher"], "switcher", {"view": ""}),
        (["switcher", "--view", "gallery"], "switcher", {"view": "gallery"}),
        (["switcher", "--preview", "2.5", "--view", "list"], "switcher", {"view": "list", "preview": 2.5}),
        (["screenshot", "screen"], "screenshot", {"action": "screen"}),
        (["screenshot", "selection"], "screenshot", {"action": "selection"}),
        (["screenshot", "toolbar"], "screenshot", {"action": "toolbar"}),
        (["screenshot", "window"], "screenshot", {"action": "window"}),
        (["screenshot", "stop"], "screenshot", {"action": "stop"}),
    ],
)
def test_overlay_commands_send_their_request(
    argv: list[str], request_name: str, args: Mapping[str, ipc.JsonValue], monkeypatch: pytest.MonkeyPatch
) -> None:
    sent: list[object] = []

    def send(_dirs: paths.XdgDirs, request: ipc.Request) -> int:
        sent.append(request)
        return cli.EXIT_OK

    monkeypatch.setattr(cli, "_warm_request", send)
    assert cli.main(argv) == cli.EXIT_OK
    assert sent == [ipc.Request(request_name, dict(args))]


def test_the_bar_does_nothing_while_waybar_is_the_bar(
    xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str]
) -> None:
    assert not config.load(xdg_env.config_file).bar.enabled
    assert cli.main(["bar"]) == cli.EXIT_OK  # returns before touching the display or re-executing
    assert "the bar is off" in capsys.readouterr().out


@pytest.mark.parametrize(
    "argv", [["switcher", "--preview", "0"], ["switcher", "--preview", "soon"], ["switcher", "--view", "wall"]]
)
def test_switcher_options_are_checked_before_anything_is_sent(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(cli, "_warm_request", lambda *_args: pytest.fail("nothing may be sent"))
    with pytest.raises(SystemExit) as stopped:
        cli.main(argv)
    assert stopped.value.code == 2


def test_switcher_print_lists_the_windows_without_a_display(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from neodesk import desktop_entries  # noqa: PLC0415
    from neodesk.compositor import base, hyprland  # noqa: PLC0415

    windows = [
        base.Window("0x1", "a", "editor", "editor", "notes.txt", "1"),
        base.Window("0x2", "b", "mgba", "mgba", "Game", "special:gba"),
    ]
    monkeypatch.setattr(hyprland.Hyprland, "windows", lambda _self: windows)
    monkeypatch.setattr(
        desktop_entries, "by_window_class", lambda: {"editor": desktop_entries.WindowApp("Editor", None)}
    )
    monkeypatch.setattr(cli, "_warm_request", lambda *_args: pytest.fail("--print needs no warm host"))
    assert cli.main(["switcher", "--print"]) == cli.EXIT_OK
    # the Super+G overlay is shown as open nowhere (owner, 2026-11-29)
    assert capsys.readouterr().out.splitlines() == ["   1  Editor  ·  notes.txt"]


def test_switcher_print_outside_hyprland_says_why(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from neodesk.compositor import hyprland  # noqa: PLC0415

    monkeypatch.delenv(hyprland.INSTANCE_VARIABLE, raising=False)
    assert cli.main(["switcher", "--print"]) == cli.EXIT_FAILED
    out = capsys.readouterr()
    assert (out.out, "not running under Hyprland" in out.err) == ("", True)


def test_a_desktop_entry_that_is_not_there_is_not_installed() -> None:
    # PyGObject raises for a constructor that returns NULL (no such entry, or its program is not on PATH)
    assert cli._installed("org.neodesk.NoSuchEntry.desktop") is False
