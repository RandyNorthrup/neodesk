"""Theme token files: validation and the colour arithmetic renderers rely on."""

import pytest

from neodesk import config
from neodesk.theme import model

VALID = """name = "Test"
[colors]
accent = "#b76e79"
accent_text = "#e2b2b7"
light = "#e0bfb8"
hi = "#f6e4e0"
deep = "#2b1a1e"
base = "#1a1013"
bg = "#0d0809"
glass = "#4a2c33"
orb = ["#e07a95", "#b76e79", "#9b7ce0", "#f2b49a"]
"""


def test_every_configurable_theme_is_built_in_and_valid() -> None:
    themes = model.all_builtin()
    assert [t.key for t in themes] == list(config.THEME_NAMES)
    assert [t.name for t in themes] == ["Rose Gold", "Slate", "Powder Blue", "Forest Green", "Sand"]
    assert model.builtin("slate").accent == model.Rgb(0x8A, 0x9D, 0xB6)


def test_brief_tokens_are_unchanged() -> None:
    """The six colours approved in PROJECT_BRIEF.md (accent, text, highlight, deep, base, background)."""
    expected = {
        "rose-gold": "#b76e79 #e0bfb8 #f6e4e0 #2b1a1e #1a1013 #0d0809",
        "slate": "#8a9db6 #c9d3df #eef2f7 #1f2630 #161b22 #0b0e12",
        "powder-blue": "#92bfe3 #cfe4f6 #eef6fd #172636 #111c28 #091019",
        "forest-green": "#6fab83 #bcdac5 #e9f5ec #172a1f #101d16 #08100c",
        "sand": "#cdab7e #ecdcc3 #f8f1e6 #2c2419 #1e1912 #110e0a",
    }
    for key, colours in expected.items():
        t = model.builtin(key)
        assert " ".join(c.hex for c in (t.accent, t.light, t.hi, t.deep, t.base, t.bg)) == colours


def test_unknown_theme_is_rejected() -> None:
    with pytest.raises(model.ThemeError, match="unknown theme 'pink'"):
        model.builtin("pink")


def test_parse_accepts_a_complete_file() -> None:
    theme = model.parse("t", VALID)
    assert theme.name == "Test"
    assert theme.orb[2].hex == "#9b7ce0"
    assert theme.tokens()["orb3"] == theme.orb[2]


@pytest.mark.parametrize(
    ("text", "error"),
    [
        (VALID.replace('accent = "#b76e79"\n', ""), r"missing colours \['accent'\]"),
        (VALID + 'extra = "#000000"\n', r"unknown colours \['extra'\]"),
        (VALID.replace('"#e0bfb8"', '"pink"'), "expected a colour like"),
        (VALID.replace(', "#f2b49a"]', "]"), "exactly 4"),
        ('name = "x"\n', "needs a name and a \\[colors\\] table"),
        ("name = ", "not valid TOML"),
    ],
)
def test_parse_rejects_invalid_files(text: str, error: str) -> None:
    with pytest.raises(model.ThemeError, match=error):
        model.parse("t", text)


def test_colour_arithmetic_matches_known_values() -> None:
    assert model.contrast(model.BLACK, model.WHITE) == pytest.approx(21.0)
    assert model.contrast(model.WHITE, model.WHITE) == pytest.approx(1.0)
    assert model.Rgb(0x77, 0x77, 0x77).luminance == pytest.approx(0.1844, abs=1e-4)  # WCAG reference grey
    assert model.BLACK.mix(model.WHITE, 0.5) == model.Rgb(128, 128, 128)
    assert model.WHITE.over(model.BLACK, 0.25) == model.Rgb(64, 64, 64)
    assert model.Rgb.parse("#B76E79").bare == "b76e79"
    assert model.Rgb(1, 2, 3).triplet == "1, 2, 3"
