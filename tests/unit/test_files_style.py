# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's Fluent tokens convert the look spec's XAML values to CSS exactly (make_files_style.py).

The conversions are checked on values written here from XAML's and CSS's own definitions (Thickness is
left,top,right,bottom; CSS boxes are top right bottom left), then on the committed stylesheet: every token GTK 4 reads
as the property it is for, and the tokens the plan quotes have the values the plan quotes.
"""

import json
import re
from pathlib import Path

import pytest

from tests.conformance import make_files_style as style

ROOT = Path(__file__).parents[2]
CSS = ROOT / "crates" / "neodesk-explorer" / "src" / "style" / "fluent.css"
INDEX = ROOT / "crates" / "neodesk-explorer" / "src" / "style" / "fluent_tokens.json"
ACCENT_STAND_IN = "#0078D4"  # any colour: the accent is NeoDesk's, set at run time
DECLARATION = re.compile(r"^  --([A-Za-z0-9_-]+): (.*);$")


@pytest.mark.parametrize(
    ("xaml", "css"),
    [
        ("4", "4px 4px 4px 4px"),
        ("4,0", "0 4px 0 4px"),  # horizontal 4, vertical 0
        ("1,2,3,4", "2px 3px 4px 1px"),  # left 1, top 2, right 3, bottom 4
        ("-8,0,-8,0", "0 -8px 0 -8px"),
        ("12 8 12 0", "8px 12px 0 12px"),
        ("0.5", "0.5px 0.5px 0.5px 0.5px"),
    ],
)
def test_a_thickness_is_turned_from_xaml_order_to_css_order(xaml: str, css: str) -> None:
    assert style.thickness(xaml) == css


@pytest.mark.parametrize("bad", ["", "1,2,3", "1,2,3,4,5", "a,b"])
def test_a_malformed_thickness_is_refused(bad: str) -> None:
    with pytest.raises(style.NotCssError):
        style.thickness(bad)


def test_a_corner_radius_keeps_its_order_which_is_css_order() -> None:
    assert style.corner_radius("8") == "8px 8px 8px 8px"
    assert style.corner_radius("1,2,3,4") == "1px 2px 3px 4px"  # top-left, top-right, bottom-right, bottom-left
    with pytest.raises(style.NotCssError):
        style.corner_radius("1,2")


@pytest.mark.parametrize(
    ("xaml", "factor", "css"),
    [
        ("#FF202020", 1.0, "#202020"),
        ("#80FFFFFF", 1.0, "rgba(255, 255, 255, 0.502)"),
        ("#00FFFFFF", 1.0, "rgba(255, 255, 255, 0)"),
        ("#FF000000", 0.36, "rgba(0, 0, 0, 0.36)"),
        ("#80000000", 0.5, "rgba(0, 0, 0, 0.251)"),
        ("Transparent", 1.0, "rgba(255, 255, 255, 0)"),
        ("#F00", 1.0, "#FF0000"),
    ],
)
def test_a_colour_with_alpha_becomes_rgba(xaml: str, factor: float, css: str) -> None:
    assert style.colour(xaml, factor) == css


def test_a_word_is_not_a_colour() -> None:
    with pytest.raises(style.NotCssError):
        style.colour("Accent")


@pytest.mark.parametrize(
    ("xaml", "css"), [("Normal", "400"), ("SemiBold", "600"), ("Bold", "700"), ("Light", "300"), ("350", "350")]
)
def test_font_weights_are_css_numbers(xaml: str, css: str) -> None:
    assert style.font_weight(xaml) == css


def test_an_unknown_font_weight_is_refused() -> None:
    with pytest.raises(style.NotCssError):
        style.font_weight("Heavyish")


def test_winui_s_automatic_font_is_selawik_first() -> None:
    assert style.font_family("XamlAutoFontFamily") == '"Selawik", "Segoe UI Variable Text", "Segoe UI", sans-serif'
    assert style.font_family("Segoe Fluent Icons,Segoe MDL2 Assets") == (
        '"Segoe Fluent Icons", "Segoe MDL2 Assets", sans-serif'
    )


def test_lengths_and_numbers() -> None:
    assert style.px("0") == "0"
    assert style.px("16") == "16px"
    assert style.px("0.5") == "0.5px"
    assert style.px("-1") == "-1px"
    assert style.number(".5") == "0.5"
    assert style.number("0.85") == "0.85"
    with pytest.raises(style.NotCssError):
        style.px("Auto")


def test_a_literal_is_converted_by_what_its_property_is() -> None:
    assert style.literal("Height", "48") == "48px"
    assert style.literal("TabContainer.Padding", "4,0") == "0 4px 0 4px"
    assert style.literal("Opacity", "0.6") == "0.6"
    assert style.literal("Background", "Transparent") == "rgba(255, 255, 255, 0)"
    assert style.literal("ContentPresenter.FontWeight", "SemiBold") == "600"
    with pytest.raises(style.NotCssError):
        style.literal("Visibility", "Collapsed")


def test_where_a_resource_comes_from_is_short() -> None:
    assert style.qualifier("files:src/Files.App/App.xaml/merged[6]/theme[Dark]::X") == "files-App"
    assert style.qualifier("winui:themeresources/theme[Default]::X") == "winui-themeresources"
    assert style.qualifier("files:src/Files.App/UserControls/StatusBar.xaml#/UserControl[1]/Grid[1]::X") == (
        "files-StatusBar"
    )
    assert style.token_name("App.Theme.BackgroundBrush") == "App-Theme-BackgroundBrush"


def _declarations() -> dict[str, dict[str, str]]:
    found: dict[str, dict[str, str]] = {}
    theme = ""
    for line in CSS.read_text(encoding="utf-8").splitlines():
        if line.startswith("."):
            theme = line.split()[0][1:]
        elif match := DECLARATION.match(line):
            found.setdefault(theme, {})[match[1]] = match[2]
    return found


def _resolved(value: str, tokens: dict[str, str]) -> str:
    """``value`` with every var() replaced by what it stands for (the accent by a stand-in)."""
    for _ in range(len(tokens)):
        if "var(--" not in value:
            break
        value = re.sub(
            r"var\(--([A-Za-z0-9_-]+)\)",
            lambda m: ACCENT_STAND_IN if m[1].startswith(style.ACCENT) else tokens[m[1]],
            value,
        )
    return value


def _property_for(value: str) -> str:
    """The CSS property a token's value is checked as (what the value is)."""
    if value.startswith("linear-gradient("):
        return "background-image"
    if value.startswith(("#", "rgba(", "alpha(")):
        return "color"
    if '"' in value or value.endswith("sans-serif"):
        return "font-family"
    if value.endswith("px") or value == "0" or " " in value:
        return "margin"  # margin takes one to four lengths, negative ones too
    return "opacity"


def test_both_palettes_define_the_same_tokens() -> None:
    declared = _declarations()
    assert set(declared) == {"fluent-dark", "fluent-light"}
    assert set(declared["fluent-dark"]) == set(declared["fluent-light"])
    assert len(declared["fluent-dark"]) > len(style.ELEMENTS)


def test_gtk_reads_every_token_as_the_property_it_is_for() -> None:
    gi = pytest.importorskip("gi")
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk  # noqa: PLC0415 - only this test needs GTK

    errors: list[str] = []
    rules: list[str] = []
    for theme, tokens in _declarations().items():
        for name, value in sorted(tokens.items()):
            css = _resolved(value, tokens)
            prop = _property_for(css)
            rules.append(f".{theme}-{name} {{ {prop}: {css}; }}")
    provider = Gtk.CssProvider()
    provider.connect("parsing-error", lambda _p, section, err: errors.append(f"{section.to_string()}: {err.message}"))
    provider.load_from_string("\n".join(rules))
    lines = "\n".join(rules).splitlines()
    assert not errors, [(e, lines[int(e.split(":")[1]) - 1]) for e in errors[:5]]
    provider.connect("parsing-error", lambda *_: None)
    provider.load_from_string(CSS.read_text(encoding="utf-8"))


def test_the_plan_s_values_are_the_tokens_values() -> None:
    dark = _declarations()["fluent-dark"]
    assert dark["ControlCornerRadius"] == "4px 4px 4px 4px"
    assert dark["OverlayCornerRadius"] == "8px 8px 8px 8px"
    assert [dark[f"{n}TextBlockFontSize"] for n in ("Caption", "Body", "Subtitle", "Title")] == [
        "12px",
        "14px",
        "20px",
        "28px",
    ]
    assert dark["sidebar-max-width"] == "480px"  # SidebarView.xaml's MaxWidth (Phase 0)


def test_every_element_token_names_where_it_came_from() -> None:
    index = json.loads(INDEX.read_text(encoding="utf-8"))
    tokens = index["tokens"]
    for name in style.ELEMENTS:
        about = tokens[name]
        assert about["kind"] == "element"
        assert about["selector"] == style.ELEMENTS[name].where
        assert "resource" in about or "literal" in about or "runtime" in about
        if "resource" in about:
            assert about["resource"] in tokens, name
    for name, about in tokens.items():
        if about["kind"] == "resource":
            assert about["sources"], name


def test_the_accent_is_left_to_run_time() -> None:
    index = json.loads(INDEX.read_text(encoding="utf-8"))
    names = index["about"]["runtime"]["names"]
    assert "SystemAccentColorLight2" in names
    assert not any(n.startswith(style.ACCENT) for n in index["tokens"])
    assert index["tokens"]["AccentFillColorDefaultBrush"]["dark"] == "var(--SystemAccentColorLight2)"
    assert index["tokens"]["AccentFillColorDefaultBrush"]["light"] == "var(--SystemAccentColorDark1)"


def test_a_selector_must_find_exactly_one_value() -> None:
    generator = style.Generator(json.loads(style.SPEC.read_bytes()))
    with pytest.raises(style.StyleError, match="matches 0 elements"):
        generator.element_token("x", style.Pick("name:NoSuchElement", "Width", "TabBar"))
    with pytest.raises(style.StyleError, match="sets no"):
        generator.element_token("x", style.Pick("name:TabBarAddNewTabButton", "Opacity", "TabBar"))
    with pytest.raises(style.StyleError, match="matches"):
        generator.element_token("x", style.Pick("style:DefaultButtonStyle", "Padding"))


# A11Y-03: WinUI's TextFormatting::GetScaledFontSize, s + max(18 - e ln s, 0) (f - 1), worked out by hand for these
# sizes (ln 14 = 2.639057, ln 12 = 2.484907, ln 28 = 3.332205, ln 20 = 2.995732).
@pytest.mark.parametrize(
    ("size", "factor", "scaled"),
    [
        (14, 1.0, 14.0),  # Windows' 100 %: unchanged
        (14, 2.0, 24.8263),
        (12, 1.5, 17.6227),
        (28, 2.0, 36.9421),  # larger text grows less
        (20, 1.5, 24.9284),
        (0.5, 2.0, 19.0),  # taken as 1 (the formula runs to infinity near 0): 1 + 18
        (800, 2.25, 800.0),  # from e^(18/e) = 751.3 on, text does not grow
    ],
)
def test_text_grows_as_winuis_scaled_font_size(size: float, factor: float, scaled: float) -> None:
    assert style.scaled_font_size(size, factor) == pytest.approx(scaled, abs=1e-4)


def _calc_at(css: str, factor: float) -> float:
    """A scaled size's ``calc(Apx + Bpx * var(--TextScaleFactor) - Bpx)`` (or plain ``Apx``) at ``factor``."""
    if match := re.fullmatch(r"calc\(([\d.]+)px \+ ([\d.]+)px \* var\(--TextScaleFactor\) - \2px\)", css):
        return float(match[1]) + float(match[2]) * factor - float(match[2])
    assert css.endswith("px"), css
    return float(css.removesuffix("px"))


def test_every_font_size_has_its_scaled_companion() -> None:
    declared = _declarations()["fluent-dark"]
    index = json.loads(INDEX.read_text(encoding="utf-8"))["tokens"]
    font_sizes = [
        name
        for name, about in index.items()
        if about.get("property") == "FontSize" or str(about.get("key", "")).endswith("FontSize")
    ]
    assert {"BodyTextBlockFontSize", "CaptionTextBlockFontSize", "details-name-font-size"} <= set(font_sizes)
    assert declared["TextScaleFactor"] == "1", "unscaled until File Explorer sets GTK's text scale"
    for name in font_sizes:
        companion = declared[f"{name}-scaled"]
        sized = re.fullmatch(r"var\(--(font-size-[\d-]+-scaled)\)", companion)
        assert sized, (name, companion)
        written = float(_resolved(f"var(--{name})", declared).removesuffix("px"))
        # at Windows' 200 %, the size GetScaledFontSize gives (checked by hand above)
        assert _calc_at(declared[sized[1]], 2.0) == pytest.approx(style.scaled_font_size(written, 2.0), abs=1e-3)
    body = declared[declared["BodyTextBlockFontSize-scaled"].removeprefix("var(--").removesuffix(")")]
    assert _calc_at(body, 2.0) == pytest.approx(24.8263, abs=1e-4)
    caption = declared[declared["CaptionTextBlockFontSize-scaled"].removeprefix("var(--").removesuffix(")")]
    assert _calc_at(caption, 1.5) == pytest.approx(17.6227, abs=1e-4)
