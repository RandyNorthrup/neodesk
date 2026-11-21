"""The bar and its flyouts follow the theme: Rose Gold unchanged, other themes moved token by token."""

import pytest
from gi.repository import Gtk

from neodesk.bar import theming, thumbnails, tooltip, traymenu, window
from neodesk.bar.flyouts import clock, frame
from neodesk.osd.card import window as osd_window
from neodesk.power_menu import render as power_render
from neodesk.power_menu import window as power_window
from neodesk.switcher import window as switcher_window
from neodesk.theme import model
from neodesk.viewer import window as viewer_window

BAR_CSS = {
    "bar": window.CSS,
    "flyouts": frame.CSS,
    "clock": clock.CSS,
    "tray menu": traymenu.CSS,
    "thumbnails": thumbnails.CSS,
    "tooltip": tooltip.CSS,
    "key OSD": osd_window.CSS,
    "switcher": frame.css_scoped(switcher_window.SCOPE) + switcher_window.CSS,
    "power menu": power_window.CSS,
    "viewer": viewer_window.CSS,
}
SLATE = model.builtin("slate")


@pytest.mark.parametrize("name", BAR_CSS)
def test_rose_gold_is_left_exactly_as_it_was(name: str) -> None:
    assert theming.recolour(BAR_CSS[name], model.builtin("rose-gold")) == BAR_CSS[name]


def test_token_colours_become_the_themes_tokens() -> None:
    css = "a { color: #b76e79; background: rgba(224, 191, 184, 0.18); border-color: #2B1A1E; }"
    slate = {name: colour.channels for name, colour in SLATE.tokens().items()}
    accent, light, deep = slate["accent"], slate["light"], slate["deep"]
    assert theming.recolour(css, SLATE) == (
        f"a {{ color: #{accent[0]:02x}{accent[1]:02x}{accent[2]:02x}; "
        f"background: rgba({light[0]}, {light[1]}, {light[2]}, 0.18); "
        f"border-color: #{deep[0]:02x}{deep[1]:02x}{deep[2]:02x}; }}"
    )


def test_white_black_and_the_warning_red_stay() -> None:
    css = "a { color: #ffffff; background: rgba(0, 0, 0, 0.18); outline-color: #e8737c; }"
    assert theming.recolour(css, SLATE) == css


def test_a_shade_keeps_its_offset_from_its_token() -> None:
    # #f0d4cf is nearest Rose Gold's hi (#f6e4e0), darker by (6, 16, 17)
    hi = SLATE.tokens()["hi"].channels
    expected = tuple(max(0, c - d) for c, d in zip(hi, (6, 16, 17), strict=True))
    assert theming.recolour("#f0d4cf", SLATE) == "#{:02x}{:02x}{:02x}".format(*expected)


@pytest.mark.parametrize("theme", [t.key for t in model.all_builtin()])
@pytest.mark.parametrize("name", BAR_CSS)
def test_every_part_of_the_bar_parses_in_every_theme(theme: str, name: str) -> None:
    errors: list[str] = []
    provider = Gtk.CssProvider()
    provider.connect("parsing-error", lambda _p, _section, error: errors.append(error.message))
    provider.load_from_string(theming.recolour(BAR_CSS[name], model.builtin(theme)))
    assert errors == []


def test_the_power_menus_own_pixels_follow_the_theme() -> None:
    assert power_render.themed(model.builtin("rose-gold")) == power_render.Colors(), "Rose Gold: the script's colours"
    slate, rose = power_render.themed(SLATE), power_render.Colors()
    accent = SLATE.tokens()["accent"].channels
    assert slate.border.hex >> 8 == (accent[0] << 16) | (accent[1] << 8) | accent[2]
    assert slate.background.hex & 0xFF == rose.background.hex & 0xFF, "the translucency is kept"
    assert slate.selection_text == rose.selection_text, "white stays white"
