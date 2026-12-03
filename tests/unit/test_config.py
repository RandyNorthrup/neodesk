"""AC-CONFIG-1 and AC-CONFIG-2: documented defaults; invalid config rejected with file, line and key."""

from typing import TYPE_CHECKING

import pytest

from neodesk import config, paths

if TYPE_CHECKING:
    from pathlib import Path


def test_missing_file_is_created_with_defaults_that_parse_back(xdg_env: paths.XdgDirs) -> None:
    path = xdg_env.config_file
    assert not path.exists()
    loaded = config.load(path)
    assert loaded == config.DEFAULT
    assert path.exists()
    assert config.parse(path.read_text(encoding="utf-8"), path) == config.DEFAULT


def test_default_file_documents_every_key_and_its_values() -> None:
    text = config.render(config.DEFAULT)
    assert "[appearance]" in text
    assert "# Desktop theme (rose-gold | slate | powder-blue | forest-green | sand)" in text
    assert 'theme = "rose-gold"' in text
    for _section, key, _value in config.entries():
        assert f"\n{key} = " in text


def test_values_round_trip_through_the_file(tmp_path: Path) -> None:
    changed = config.with_value(config.DEFAULT, "appearance", "theme", "sand")
    path = tmp_path / "config.toml"
    config.write(changed, path)
    assert config.load(path).appearance.theme == "sand"


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ('[appearance]\ncolour = "red"\n', r":2: appearance\.colour: unknown key"),
        ('[appearance]\n\ntheme = "pink"\n', r":3: appearance\.theme: expected one of 'rose-gold'.*got 'pink'"),
        ("[appearance]\ntheme = 7\n", r":2: appearance\.theme: expected a string, got 7"),
        ("[games]\n", r":1: \[games\]: unknown section"),
        ("[appearance\n", r"not valid TOML"),
    ],
)
def test_invalid_config_names_file_line_and_key(tmp_path: Path, text: str, expected: str) -> None:
    path = tmp_path / "config.toml"
    path.write_text(text, encoding="utf-8")
    with pytest.raises(config.ConfigError, match=expected) as caught:
        config.load(path)
    assert str(path) in str(caught.value)


def test_with_value_validates_like_the_file() -> None:
    with pytest.raises(config.ConfigError, match="expected one of"):
        config.with_value(config.DEFAULT, "appearance", "animations", "sometimes")
    with pytest.raises(config.ConfigError, match="unknown key"):
        config.with_value(config.DEFAULT, "appearance", "nope", "x")
    with pytest.raises(config.ConfigError, match="unknown section"):
        config.with_value(config.DEFAULT, "nope", "theme", "x")
    assert config.with_value(config.DEFAULT, "appearance", "animations", "off").appearance.animations == "off"


def test_unreadable_file_is_a_config_error(tmp_path: Path) -> None:
    directory = tmp_path / "config.toml"
    directory.mkdir()
    with pytest.raises(config.ConfigError, match="cannot read config"):
        config.load(directory)


@pytest.mark.parametrize(
    ("value", "expected", "meta", "result"),
    [
        (True, bool, {}, True),
        (3, int, {config.MIN: 1, config.MAX: 5}, 3),
        (2, float, {}, 2.0),
        (["a", "b"], tuple[str, ...], {}, ("a", "b")),
    ],
)
def test_checker_accepts_valid_values(value: object, expected: object, meta: dict[str, object], result: object) -> None:
    assert config._check(value, expected, meta) == result


@pytest.mark.parametrize(
    ("value", "expected", "meta", "error"),
    [
        ("yes", bool, {}, "expected true or false"),
        (True, int, {}, "expected an integer"),
        (1.5, int, {}, "expected an integer"),
        ("1", float, {}, "expected a number"),
        (0, int, {config.MIN: 1, config.MAX: 5}, "from 1 to 5"),
        (6.0, float, {config.MIN: 1, config.MAX: 5}, "from 1 to 5"),
        (["a", 1], tuple[str, ...], {}, "list of strings"),
    ],
)
def test_checker_rejects_invalid_values(value: object, expected: object, meta: dict[str, object], error: str) -> None:
    with pytest.raises(config.ConfigError, match=error):
        config._check(value, expected, meta)


def test_unsupported_field_type_is_a_programming_error() -> None:
    with pytest.raises(TypeError, match="unsupported config type"):
        config._check(b"x", bytes, {})


def test_list_values_are_checked_against_their_choices() -> None:
    meta = {config.CHOICES: ("a", "b")}
    assert config._check(["b", "a"], tuple[str, ...], meta) == ("b", "a")
    with pytest.raises(config.ConfigError, match=r"unknown values \['c'\]"):
        config._check(["a", "c"], tuple[str, ...], meta)
    with pytest.raises(config.ConfigError, match="duplicate values"):
        config._check(["a", "a"], tuple[str, ...], meta)


def test_themed_surfaces_default_to_all_and_render_as_a_list() -> None:
    assert config.DEFAULT.appearance.themed_surfaces == config.THEMED_SURFACES
    assert 'themed_surfaces = [\n    "waybar",' in config.render(config.DEFAULT)


def test_a_recordings_sound_defaults_to_none_and_takes_only_the_four_choices(tmp_path: Path) -> None:
    """AC-ENV-SCREENSHOT: the toolbar's sound choice is remembered in ``[screenshots] sound``, none by default."""
    assert config.DEFAULT.screenshots.sound == "none"
    assert '# Sound a screen recording takes (none | system | microphone | both)\nsound = "none"' in config.render(
        config.DEFAULT
    )
    for sound in ("none", "system", "microphone", "both"):
        chosen = config.with_value(config.DEFAULT, "screenshots", "sound", sound)
        path = tmp_path / f"{sound}.toml"
        path.write_text(config.render(chosen), encoding="utf-8")
        assert config.load(path).screenshots.sound == sound
    with pytest.raises(config.ConfigError, match=r"screenshots\.sound: expected one of 'none'.*got 'loud'"):
        config.parse('[screenshots]\nsound = "loud"\n', tmp_path / "loud.toml")
    with pytest.raises(config.ConfigError, match=r"expected a string, got True"):
        config.parse("[screenshots]\nsound = true\n", tmp_path / "bool.toml")


def test_file_explorers_choices_are_remembered(tmp_path: Path) -> None:
    """File Explorer keeps its palette and the hidden items it shows in ``[explorer]``: dark and none by default."""
    assert config.DEFAULT.explorer == config.ExplorerConfig(theme="dark")
    path = tmp_path / "config.toml"
    chosen = config.with_value(config.DEFAULT, "explorer", "theme", "light")
    chosen = config.with_value(chosen, "explorer", "show_hidden_items", True)
    config.write(config.with_value(chosen, "explorer", "show_dot_files", True), path)
    kept = config.load(path).explorer
    assert (kept.theme, kept.show_hidden_items, kept.show_dot_files) == ("light", True, True)


def test_default_wifi_interface_is_remembered(tmp_path: Path) -> None:
    """Preferred Wi-Fi adapter is remembered in ``[network] default_wifi_interface``, empty by default."""
    assert config.DEFAULT.network.default_wifi_interface == ""
    path = tmp_path / "config.toml"
    chosen = config.with_value(config.DEFAULT, "network", "default_wifi_interface", "wlan1")
    config.write(chosen, path)
    assert config.load(path).network.default_wifi_interface == "wlan1"
