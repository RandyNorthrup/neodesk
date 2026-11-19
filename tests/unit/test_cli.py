"""The neodesk command: exit statuses and output for config and ping."""

import pytest

from neodesk import cli, config, paths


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

    monkeypatch.setattr(apply, "run_command", lambda _argv: apply.Result(0, ""))
    xdg_env.config_file.parent.mkdir(parents=True)
    config.write(config.with_value(config.DEFAULT, "appearance", "themed_surfaces", ("mako",)), xdg_env.config_file)
    assert cli.main(["theme", "apply", "sand"]) == cli.EXIT_OK
    assert config.load(xdg_env.config_file).appearance.theme == "sand"
    assert "border-color=#cdab7e" in (xdg_env.config_home / "mako/config").read_text()
    assert "apply: 1 done, 0 failed" in capsys.readouterr().out
    assert cli.main(["theme", "restore"]) == cli.EXIT_OK
    assert not (xdg_env.config_home / "mako/config").exists()


def test_theme_apply_reports_failures_and_unknown_themes(
    xdg_env: paths.XdgDirs, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    from neodesk.theme import apply  # noqa: PLC0415

    monkeypatch.setattr(apply, "run_command", lambda _argv: apply.Result(0, ""))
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
