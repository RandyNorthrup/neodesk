"""AC-THEME-1: every surface's output for every built-in theme matches a reviewed golden file.

Regenerate after an intended change with NEODESK_UPDATE_GOLDEN=1 and review the diff before committing.
"""

import os
from importlib import resources
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk.theme import literals, model
from neodesk.theme.render import kitty, neodesk_css

if TYPE_CHECKING:
    from collections.abc import Callable

GOLDEN = Path(__file__).parents[1] / "golden" / "theme"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"


def _template(name: str) -> Callable[[model.Theme], str]:
    text = resources.files("neodesk.theme.templates").joinpath(name).read_text(encoding="utf-8")
    return lambda theme: literals.render_template(text, theme)


RENDERERS: dict[str, Callable[[model.Theme], str]] = {
    "neodesk.css": neodesk_css.render,
    "kitty-theme.conf": kitty.render,
    "waybar-colors.css": literals.css_definitions,
    "hyprland-colors.lua": literals.lua_table,
    "gtk3.css": _template("gtk3.css"),
    "gtk3-glass.css": _template("gtk3-glass.css"),
    "mako.conf": _template("mako.conf"),
    "hyprlock.conf": _template("hyprlock.conf"),
    "hyprtoolkit.conf": _template("hyprtoolkit.conf"),
    "waybar.css": _template("waybar.css"),
}
CASES = [(theme.key, name) for theme in model.all_builtin() for name in RENDERERS]


@pytest.mark.parametrize(("key", "name"), CASES)
def test_output_matches_golden(key: str, name: str) -> None:
    theme = model.builtin(key)
    output = RENDERERS[name](theme)
    golden = GOLDEN / key / name
    if UPDATE:
        golden.parent.mkdir(parents=True, exist_ok=True)
        golden.write_text(output, encoding="utf-8")
    assert output == golden.read_text(encoding="utf-8")


@pytest.mark.parametrize("key", [theme.key for theme in model.all_builtin()])
def test_outputs_carry_the_theme_and_no_other(key: str) -> None:
    theme = model.builtin(key)
    others = [t for t in model.all_builtin() if t.key != key]
    for name, render in RENDERERS.items():
        output = render(theme).lower()
        uses = theme.accent.bare in output or theme.light.triplet in output or theme.light.bare in output
        assert uses or name == "waybar.css", f"{name} carries no colour of {key}"
        for other in others:
            assert other.accent.bare not in output or other.accent == theme.accent, f"{name} leaks {other.key}"


def test_templates_use_only_known_placeholders() -> None:
    for name in ("gtk3.css", "gtk3-glass.css", "mako.conf", "hyprlock.conf", "hyprtoolkit.conf"):
        text = resources.files("neodesk.theme.templates").joinpath(name).read_text(encoding="utf-8")
        assert literals.placeholders(text), f"{name} has no placeholders"
        literals.render_template(text, model.builtin("sand"))  # raises on an unknown placeholder
