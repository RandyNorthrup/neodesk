"""AC-THEME-4: text on NeoDesk glass meets WCAG 2.2 AA (4.5:1) over bright and dark wallpapers."""

import pytest

from neodesk.theme import model
from neodesk.theme.render import neodesk_css

AA_TEXT = 4.5
BACKDROPS = {"white": model.WHITE, "black": model.BLACK, "mid-grey": model.Rgb(128, 128, 128)}


@pytest.mark.parametrize("key", [theme.key for theme in model.all_builtin()])
@pytest.mark.parametrize("text_token", ["light", "accent_text", "hi"])
def test_text_meets_aa_on_every_glass_stop(key: str, text_token: str) -> None:
    theme = model.builtin(key)
    tokens = theme.tokens()
    text = tokens[text_token]
    ratios = {
        (stop, backdrop): model.contrast(text, tokens[stop].over(colour, alpha))
        for stop, alpha in neodesk_css.GLASS_STOPS
        for backdrop, colour in BACKDROPS.items()
    }
    assert len(ratios) == len(neodesk_css.GLASS_STOPS) * len(BACKDROPS)
    failing = {where: round(ratio, 2) for where, ratio in ratios.items() if ratio < AA_TEXT}
    assert failing == {}


def test_check_would_catch_a_too_transparent_panel() -> None:
    theme = model.builtin("rose-gold")
    assert model.contrast(theme.light, theme.glass.over(model.WHITE, 0.70)) < AA_TEXT


@pytest.mark.parametrize("opacity", [0.88, 0.93, 1.0])
def test_raising_glass_opacity_keeps_aa(opacity: float) -> None:
    stops = neodesk_css.stops_for(opacity)
    assert stops[0][1] == pytest.approx(opacity)
    assert all(a >= b for (_, a), (_, b) in zip(stops, neodesk_css.GLASS_STOPS, strict=True))
    assert all(alpha <= 1.0 for _, alpha in stops)
    for theme in model.all_builtin():
        tokens = theme.tokens()
        worst = min(model.contrast(theme.light, tokens[n].over(model.WHITE, a)) for n, a in stops)
        assert worst >= AA_TEXT
