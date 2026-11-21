"""The power menu's text as fcft draws it, for the font settings fontconfig can hand it (not only this machine's).

fuzzel asks fontconfig for "sans"; what comes back (and how it is to be rendered) depends on the fonts installed and
the user's fontconfig rules. These use the fonts the package's dependencies install (ttf-dejavu, adwaita-fonts), with
the settings written into the font name the way a fontconfig rule would set them.
"""

from dataclasses import dataclass, field

import pytest

from neodesk.power_menu import font, native

SIZE, DPI = 12.0, 96.0
SCRIPT_A = 0x1D49C  # MATHEMATICAL SCRIPT CAPITAL A: in DejaVu Math TeX Gyre, not in DejaVu Sans
PRIVATE_USE = 0x10FFFD  # in no font


def mask_values(glyph: font.Glyph) -> set[int]:
    assert glyph.mask is not None
    return set(glyph.mask.pixels())


def test_a_monochrome_font_draws_only_full_or_empty_pixels() -> None:
    mono = font.Font("DejaVu Sans:antialias=false", SIZE, DPI)
    assert mono.primary.render_mode == native.FT_RENDER_MODE_MONO
    glyph = mono.char(ord("A"))
    assert glyph is not None
    assert mask_values(glyph) <= {0, 0xFF}
    grey = font.Font("DejaVu Sans", SIZE, DPI).char(ord("A"))
    assert grey is not None
    assert len(mask_values(grey) - {0, 0xFF}) > 0, "antialiased: shades of grey"


def test_a_character_the_font_lacks_comes_from_the_first_fallback_that_has_it() -> None:
    sans = font.Font("DejaVu Sans", SIZE, DPI)
    face = sans.face_for(SCRIPT_A)
    assert face is not sans.primary
    assert face.pattern.string("family") == "DejaVu Math TeX Gyre"
    assert sans.char(SCRIPT_A) is not None
    assert sans.face_for(PRIVATE_USE) is sans.primary, "no font has it: the primary face's missing-glyph box"
    assert sans.face_for(ord("L")) is sans.primary


def test_kerning_comes_from_the_primary_face() -> None:
    sans = font.Font("DejaVu Sans", 2 * SIZE, DPI)
    assert sans.kerning(ord("A"), ord("V")) < 0
    assert sans.kerning(ord("A"), PRIVATE_USE) == 0


def test_font_features_shape_single_characters_through_harfbuzz() -> None:
    small_caps = font.Font("DejaVu Sans:fontfeatures=smcp", SIZE, DPI)
    assert small_caps.primary.features == ["smcp"]
    plain = font.Font("DejaVu Sans", SIZE, DPI)
    assert small_caps.primary.char_index(ord("a")) == plain.primary.char_index(ord("a")), "DejaVu has no smcp"


def test_embolden_and_a_slant_matrix_change_the_drawing() -> None:
    plain = font.Font("DejaVu Sans", SIZE, DPI).char(ord("l"))
    bold = font.Font("DejaVu Sans:embolden=true:matrix=1 0.3 0 1", SIZE, DPI).char(ord("l"))
    assert plain is not None
    assert bold is not None
    assert bold.width > plain.width


@dataclass
class Settings:
    """A fontconfig match's rendering settings (what the font name or the user's rules set)."""

    booleans: dict[str, bool] = field(default_factory=dict)
    integers: dict[str, int] = field(default_factory=dict)

    def boolean(self, key: str) -> bool | None:
        return self.booleans.get(key)

    def integer(self, key: str) -> int | None:
        return self.integers.get(key)


TARGET = native.ft_load_target


@pytest.mark.parametrize(
    ("settings", "flags", "render"),
    [
        (Settings(), TARGET(native.FT_RENDER_MODE_LIGHT), native.FT_RENDER_MODE_NORMAL),  # fcft's default: slight
        (Settings(integers={"hintstyle": native.FC_HINT_MEDIUM}), TARGET(native.FT_RENDER_MODE_NORMAL), 0),
        (Settings(integers={"hintstyle": 3, "rgba": native.FC_RGBA_RGB}), TARGET(native.FT_RENDER_MODE_LCD), 0),
        (Settings(integers={"hintstyle": 3, "rgba": native.FC_RGBA_VBGR}), TARGET(native.FT_RENDER_MODE_LCD_V), 0),
        (Settings(integers={"hintstyle": 3}), TARGET(native.FT_RENDER_MODE_NORMAL), 0),
        (Settings({"hinting": False}), native.FT_LOAD_NO_HINTING, 0),
        (
            Settings({"antialias": False}),
            TARGET(native.FT_RENDER_MODE_MONO) | native.FT_LOAD_MONOCHROME,
            native.FT_RENDER_MODE_MONO,
        ),
        (
            Settings({"antialias": False, "hinting": False}),
            native.FT_LOAD_NO_HINTING | native.FT_LOAD_MONOCHROME,
            native.FT_RENDER_MODE_MONO,
        ),
        (
            Settings({"embeddedbitmap": False, "autohint": True}),
            TARGET(native.FT_RENDER_MODE_LIGHT) | native.FT_LOAD_NO_BITMAP | native.FT_LOAD_FORCE_AUTOHINT,
            0,
        ),
    ],
)
def test_load_flags_follow_fcft_for_every_rendering_setting(settings: Settings, flags: int, render: int) -> None:
    load, mode, _antialias = font._load_flags(settings)  # type: ignore[arg-type]  # a Pattern's reading methods
    assert load == flags | native.FT_LOAD_COLOR
    assert mode == render
