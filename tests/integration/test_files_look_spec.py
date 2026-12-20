# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's look spec is what Files' XAML and WinUI's resources say, made the same way every time.

AC-FILES-0-1: the extractor (tests/conformance/make_files_look_spec.py) run at the pinned commits writes exactly the
committed ``files_look_spec.json``, a second run is byte-identical, and the Core surfaces are all there with their
colours in the light and the dark theme. The sources are fetched into the test cache when missing
(tests/reference.py), so the first run needs the network.
"""

import json
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
SPEC = ROOT / "tests" / "conformance" / "files_look_spec.json"
MAKER = "tests.conformance.make_files_look_spec"
TIMEOUT_S = 900  # the first run fetches about 190 WinUI files and Files' tarball
SURFACES = (
    "MainPage",
    "TabBar",
    "NavigationToolbar",
    "Toolbar",
    "Sidebar",
    "StatusBar",
    "DetailsLayoutPage",
    "GridLayoutPage",
    "HomePage",
    "StatusCenter",
    "Properties",
    "Dialogs",
)
COLOUR_PROPERTIES = ("Background", "Foreground", "BorderBrush", "Fill", "Stroke")
THEMES = ("light", "dark")


def run_maker() -> bytes:
    subprocess.run(  # noqa: S603 - this interpreter running the repository's own maker
        [sys.executable, "-m", MAKER], cwd=ROOT, check=True, capture_output=True, timeout=TIMEOUT_S
    )
    return SPEC.read_bytes()


@pytest.fixture(scope="module")
def runs() -> tuple[bytes, bytes, bytes]:
    """The committed spec, then two fresh runs; the committed file is put back afterwards."""
    committed = SPEC.read_bytes()
    try:
        first = run_maker()
        second = run_maker()
    finally:
        SPEC.write_bytes(committed)
    return committed, first, second


def test_the_committed_spec_is_what_the_sources_say(runs: tuple[bytes, bytes, bytes]) -> None:
    committed, first, _ = runs
    assert first == committed, f"run python -m {MAKER} and commit"


def test_a_second_run_is_byte_identical(runs: tuple[bytes, bytes, bytes]) -> None:
    _, first, second = runs
    assert second == first


def final_colour(spec: dict[str, object], value: dict[str, object], theme: str) -> str | None:
    resources = spec["resources"]
    assert isinstance(resources, dict)
    ident = value.get(theme)
    entry = resources.get(ident, {}).get(theme, {}) if isinstance(ident, str) else {}
    colour = entry.get("final_color")
    return colour if isinstance(colour, str) else None


@pytest.mark.parametrize("surface", SURFACES)
def test_every_surface_has_its_elements_with_light_and_dark_colours(surface: str) -> None:
    spec = json.loads(SPEC.read_text(encoding="utf-8"))
    elements = spec["surfaces"][surface]["elements"]
    assert elements, f"{surface} has no elements"
    themed: list[str] = []
    for element in elements:
        for prop, look in element.get("looks", {}).items():
            value = look["value"]
            if prop in COLOUR_PROPERTIES and "ref" in value:
                colours = [final_colour(spec, value, theme) for theme in THEMES]
                themed += [colour for colour in colours if colour is not None] if None not in colours else []
    assert themed, f"{surface}: no element has a colour resolved in both themes"
    assert all(colour.startswith("#") and len(colour) == len("#AARRGGBB") for colour in themed)


def test_every_unresolved_key_says_why() -> None:
    spec = json.loads(SPEC.read_text(encoding="utf-8"))
    assert spec["summary"]["unresolved_keys"] == len(spec["unresolved"])
    for key, entry in spec["unresolved"].items():
        assert entry["asked_by"], key
        assert entry["why"], key


def test_the_plans_quoted_values_are_the_sources_values() -> None:
    spec = json.loads(SPEC.read_text(encoding="utf-8"))
    checks = spec["plan_checks"]
    expected = {
        "ControlCornerRadius": "4,4,4,4",
        "OverlayCornerRadius": "8,8,8,8",
        "CaptionTextBlockFontSize": "12",
        "BodyTextBlockFontSize": "14",
        "SubtitleTextBlockFontSize": "20",
        "TitleTextBlockFontSize": "28",
    }
    for key, value in expected.items():
        reference = checks["resources"][key]
        for theme in THEMES:
            assert spec["resources"][reference[theme]][theme]["value"] == value, (key, theme)
    constants = checks["constants"]["values"]
    assert constants == {
        "MinimumSidebarWidth": "180",
        "MaximumSidebarWidth": "500",
        "MultiplePaneWidthThreshold": "750",
    }
