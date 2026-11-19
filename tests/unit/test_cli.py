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
