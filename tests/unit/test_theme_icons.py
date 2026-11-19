"""Folder icons follow the accent; colour variants and other icons are untouched."""

from neodesk.theme import model
from neodesk.theme.render import icons

ROSE = model.builtin("rose-gold")
FOLDER = '<svg><path fill="#5294E2"/><path fill="#4877b1"/><path fill="#1d344f"/><path fill="#ffffff"/></svg>'
SMALL = "<style>.ColorScheme-Text { color:#dfdfdf; }\n.ColorScheme-Highlight { color:#4285f4; }</style>"


def test_large_folder_blues_become_accent_shades() -> None:
    out = icons.recolour(FOLDER, "64x64", ROSE)
    assert out is not None
    assert f'fill="{ROSE.accent.hex}"' in out
    assert f'fill="{ROSE.accent.mix(model.BLACK, 0.22).hex}"' in out
    assert f'fill="{ROSE.accent.mix(model.BLACK, 0.68).hex}"' in out
    assert 'fill="#ffffff"' in out
    assert "5294" not in out.lower()


def test_small_icons_recolour_their_classes() -> None:
    out = icons.recolour(SMALL, "16x16", ROSE)
    assert out == SMALL.replace("#dfdfdf", ROSE.light.hex).replace("#4285f4", ROSE.accent.hex)


def test_icons_without_papirus_blue_are_skipped() -> None:
    assert icons.recolour('<svg><path fill="#e4e4e4"/></svg>', "48x48", ROSE) is None
    assert icons.recolour("<svg/>", "16x16", ROSE) is None


def test_colour_variants_are_recognised() -> None:
    assert icons.is_colour_variant("folder-red-documents")
    assert icons.is_colour_variant("folder-blue")
    assert not icons.is_colour_variant("folder-documents")
    assert not icons.is_colour_variant("folder")
