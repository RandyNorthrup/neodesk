"""Literal adoption: the user's colours become token references and render back faithfully."""

from pathlib import Path

import pytest

from neodesk.theme import literals, model

FIXTURES = Path(__file__).parents[1] / "fixtures" / "theme"
ROSE = model.builtin("rose-gold")
SLATE = model.builtin("slate")


def fixture(name: str) -> str:
    return (FIXTURES / name).read_text(encoding="utf-8")


@pytest.mark.parametrize("name", ["mako.conf", "hyprlock.conf", "hyprtoolkit.conf", "Main.qml", "waybar-style.css"])
def test_template_round_trip_reproduces_the_original(name: str) -> None:
    original = fixture(name)
    template = literals.adopt_template(original, ROSE)
    assert template != original, "the fixture must contain theme colours"
    assert literals.render_template(template, ROSE) == original


def test_template_forms_for_each_syntax() -> None:
    assert literals.adopt_template("border-color=#b76e79", ROSE) == "border-color=#{{accent}}"
    assert literals.adopt_template("outer = rgba(b76e79ff)", ROSE) == "outer = rgba({{accent}}ff)"
    assert literals.adopt_template('c: "#73b76e79"', ROSE) == 'c: "#73{{accent}}"'  # QML ARGB
    assert literals.adopt_template("x ##e0bfb8aa", ROSE) == "x ##{{light}}aa"  # hyprlang escaped hash, RGBA
    assert literals.adopt_template("rgba(183, 110, 121, 0.4)", ROSE) == "rgba({{accent_rgb}}, 0.4)"
    assert literals.adopt_template("#b76e791", ROSE) == "#b76e791", "longer hex runs are not colours"
    assert literals.adopt_template("#123456 rgba(1, 2, 3, 1)", ROSE) == "#123456 rgba(1, 2, 3, 1)"
    arabic = "\u0661\u0668\u0663, \u0661\u0661\u0660, \u0661\u0662\u0661"  # 183, 110, 121 in Arabic-Indic digits
    assert literals.adopt_template(arabic, ROSE) == arabic, "only ASCII digits are colour channels"
    assert literals.adopt_css(f"rgba({arabic}, 0.4)", ROSE) == f"rgba({arabic}, 0.4)"


def test_template_renders_another_theme() -> None:
    template = literals.adopt_template(fixture("mako.conf"), ROSE)
    slate = literals.render_template(template, SLATE)
    assert "border-color=#8a9db6" in slate
    assert "background-color=#0b0e12" in slate
    assert "#b76e79" not in slate


def test_shared_values_prefer_the_named_token() -> None:
    assert ROSE.accent == ROSE.orb[1]
    assert literals.adopt_template("#b76e79", ROSE) == "#{{accent}}"


def test_derived_placeholders_mix_tokens() -> None:
    assert literals.render_template("{{bg~white:0.5}}", ROSE) == ROSE.bg.mix(model.WHITE, 0.5).bare
    assert literals.render_template("{{base~bg:0.44_rgb}}", ROSE) == ROSE.base.mix(ROSE.bg, 0.44).triplet


@pytest.mark.parametrize(
    ("template", "error"),
    [
        ("{{nope}}", "unknown placeholder"),
        ("{{nope~bg:0.5}}", "unknown colour 'nope'"),
        ("{{bg~hi:1.5}}", "0-1"),
        ("{{bg~hi:0.5.5}}", "0-1"),  # the pattern lets it through; it is no number
        ("{{bg~hi:.}}", "0-1"),
    ],
)
def test_bad_placeholders_are_errors(template: str, error: str) -> None:
    with pytest.raises(model.ThemeError, match=error):
        literals.render_template(template, ROSE)


def test_css_adoption_uses_named_colours() -> None:
    adopted = literals.adopt_css(fixture("waybar-style.css"), ROSE)
    assert "linear-gradient(90deg, @neodesk_accent, @neodesk_light, @neodesk_accent)" in adopted
    assert "background: alpha(@neodesk_deep, 0.35)" in adopted
    assert "color: #5c3a40" in adopted, "colours outside the theme stay literal"
    defs = literals.css_definitions(SLATE)
    assert "@define-color neodesk_accent #8a9db6;" in defs
    assert defs.count("@define-color") == len(SLATE.tokens())


def test_lua_adoption_builds_expressions() -> None:
    adopted = literals.adopt_lua(fixture("hyprland.lua"), ROSE)
    assert '("rgba(" .. NEODESK.accent .. "ff)"), ("rgba(" .. NEODESK.light .. "ff)")' in adopted
    assert 'color = ("rgba(" .. NEODESK.accent .. "cc)")' in adopted
    assert '"rgba(595959aa)"' in adopted
    assert 'accent = "8a9db6",' in literals.lua_table(SLATE)


def test_placeholders_lists_names() -> None:
    assert literals.placeholders("#{{accent}} {{bg_rgb}}") == {"accent", "bg_rgb"}


def test_rgb_of_validates() -> None:
    assert literals.rgb_of(ROSE, "hi") == ROSE.hi
    with pytest.raises(model.ThemeError):
        literals.rgb_of(ROSE, "nope")
