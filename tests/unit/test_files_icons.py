# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's icons are Files' ThemedIcon drawings as GTK symbolic SVGs (make_files_icons.py), on small inputs.

The path reader is checked against SVG's path grammar written out here (relative and absolute commands, implicit
repeats, arc flags without separators); the converter on a ThemedIcon style written as Files writes them.
"""

import xml.etree.ElementTree as ET
from pathlib import Path

import pytest

from tests.conformance import make_files_icons as icons

STYLE = """<ResourceDictionary
    xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" xmlns:local="using:Files.App.Controls">
  <Style x:Key="App.ThemedIcons.Sample.Thing" BasedOn="{StaticResource DefaultThemedIconStyle}"
      TargetType="local:ThemedIcon">
    <Setter Property="IconSize" Value="12" />
    <Setter Property="OutlineIconData" Value="M1 1H11V11H1Z" />
    <Setter Property="FilledIconData" Value="F1 M0 0H12V12H0Z" />
    <Setter Property="Layers"><Setter.Value><local:ThemedIconLayers>
      <local:ThemedIconLayer LayerSize="12" LayerType="Alt" Opacity="0.3" PathData="M0 0h12v12h-12z" />
      <local:ThemedIconLayer LayerSize="12" PathData="M2 2h8v8h-8z" />
      <local:ThemedIconLayer LayerSize="12" LayerType="Accent" PathData="M3 3h2v2h-2z" />
      <local:ThemedIconLayer LayerSize="12" LayerType="AccentContrast" PathData="M4 4h1v1h-1z" />
    </local:ThemedIconLayers></Setter.Value></Setter>
  </Style>
  <Style x:Key="App.ThemedIcons.Empty" BasedOn="{StaticResource DefaultThemedIconStyle}" TargetType="local:ThemedIcon">
    <Setter Property="OutlineIconData" Value="" />
  </Style>
  <Style x:Key="SomethingElse" TargetType="local:ThemedIcon" />
</ResourceDictionary>
"""
DEFAULT = """<ResourceDictionary xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" xmlns:local="using:Files.App.Controls">
  <Style x:Key="DefaultThemedIconStyle" TargetType="local:ThemedIcon">
    <Setter Property="IconSize" Value="16" />
  </Style>
</ResourceDictionary>
"""


def test_absolute_and_relative_commands_reach_the_same_points() -> None:
    assert icons.path_points("M1 1H11V11H1Z") == [(1, 1), (11, 1), (11, 11), (1, 11)]
    assert icons.path_points("m1,1h10v10h-10z") == [(1, 1), (11, 1), (11, 11), (1, 11)]


def test_numbers_after_a_move_are_lines_and_a_close_returns_to_the_start() -> None:
    assert icons.path_points("m1 1 2 0 0 2zl1 1") == [(1, 1), (3, 1), (3, 3), (2, 2)]


def test_numbers_may_run_together_as_xaml_writes_them() -> None:
    assert icons.path_points("m.5.5c-.2.19-.52.17-.71-.03") == [
        (0.5, 0.5),
        pytest.approx((0.3, 0.69)),
        pytest.approx((-0.02, 0.67)),
        pytest.approx((-0.21, 0.47)),
    ]


def test_arc_flags_may_be_written_without_separators() -> None:
    assert icons.path_points("M0 0a1 1 0 011 1") == [(0, 0), (1, 1)]
    assert icons.path_points("M0 0a.5.5 0 0 1 .5.5") == [(0, 0), (0.5, 0.5)]


@pytest.mark.parametrize("bad", ["L1 1", "M1", "M1 1 L2", "M1 1 Q1 2 3", "M1 1 X2 2", "1 1", "M1 1 Z 3"])
def test_data_that_is_not_path_syntax_is_refused(bad: str) -> None:
    with pytest.raises(icons.IconError):
        icons.path_points(bad)


def test_the_fill_rule_is_even_odd_unless_the_data_says_f1() -> None:
    assert 'fill-rule="evenodd"' in icons.path_element("M0 0H1V1Z", None)
    assert 'fill-rule="nonzero"' in icons.path_element("F1 M0 0H1V1Z", None)
    assert 'd="M0 0H1V1Z"' in icons.path_element("F1 M0 0H1V1Z", None)
    assert 'fill-rule="nonzero"' in icons.path_element("M0 0H1V1Z", None, xaml=False)


@pytest.fixture
def files(tmp_path: Path) -> Path:
    styles = tmp_path / icons.STYLES
    styles.mkdir(parents=True)
    (styles / "Icons.Sample.xaml").write_text(STYLE, encoding="utf-8")
    (styles / "Icons.Git.xaml").write_text(STYLE.replace("Sample.Thing", "Git.Thing"), encoding="utf-8")
    (tmp_path / icons.THEMED_ICON).write_text(DEFAULT, encoding="utf-8")
    return tmp_path


def test_each_themed_icon_style_becomes_its_drawings(files: Path) -> None:
    found = icons.themed_icons(files)
    assert [i.key for i in found] == ["App.ThemedIcons.Sample.Thing", "App.ThemedIcons.Empty"]  # Git's skipped
    sample, empty = found
    assert sample.name == "sample-thing"
    assert sample.size == "12"
    assert empty.size == "16"  # DefaultThemedIconStyle's
    assert empty.drawings == {}
    assert [layer.kind for layer in sample.layers] == ["Alt", "Base", "Accent", "AccentContrast"]


def test_the_svgs_carry_the_notice_the_size_and_the_layer_classes(files: Path) -> None:
    made = icons.themed_icon_files(icons.themed_icons(files)[0])
    assert sorted(made) == [
        "explorer-sample-thing-filled-symbolic.svg",
        "explorer-sample-thing-layered-symbolic.svg",
        "explorer-sample-thing-symbolic.svg",
    ]
    layered = made["explorer-sample-thing-layered-symbolic.svg"][0]
    assert icons.FILES_NOTICE in layered
    root = ET.fromstring(layered)  # noqa: S314 - this converter's own output
    assert root.get("viewBox") == "0 0 12 12"
    paths = root.findall(f"{{{icons.SVG}}}path")
    assert [p.get("class") for p in paths] == ["warning", None, "success", "error"]
    assert [p.get("opacity") for p in paths] == ["0.3", None, None, None]
    filled = ET.fromstring(made["explorer-sample-thing-filled-symbolic.svg"][0])  # noqa: S314 - as above
    assert filled.find(f"{{{icons.SVG}}}path").get("class") == "success"  # type: ignore[union-attr]
    outline = ET.fromstring(made["explorer-sample-thing-symbolic.svg"][0])  # noqa: S314 - as above
    assert outline.find(f"{{{icons.SVG}}}path").get("class") is None  # type: ignore[union-attr]


def test_an_unknown_layer_type_is_refused(files: Path) -> None:
    (files / icons.STYLES / "Icons.Sample.xaml").write_text(
        STYLE.replace('LayerType="Alt"', 'LayerType="Glow"'), encoding="utf-8"
    )
    with pytest.raises(icons.IconError, match="unknown layer type"):
        icons.themed_icon_files(icons.themed_icons(files)[0])


def test_xaml_with_a_dtd_is_refused(files: Path) -> None:
    (files / icons.STYLES / "Icons.Sample.xaml").write_text('<!DOCTYPE x [<!ENTITY a "b">]>' + STYLE, encoding="utf-8")
    with pytest.raises(icons.IconError, match="DTD"):
        icons.themed_icons(files)


THEME_RESOURCES = """<ResourceDictionary xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">
  <ResourceDictionary.ThemeDictionaries>
    <ResourceDictionary x:Key="Default"><Color x:Key="ThemedIconAltColor">#66161616</Color></ResourceDictionary>
    <ResourceDictionary x:Key="Light"><Color x:Key="ThemedIconAltColor">#66F0F0F0</Color></ResourceDictionary>
    <ResourceDictionary x:Key="HighContrast"><Color x:Key="ThemedIconAltColor">#00000000</Color></ResourceDictionary>
  </ResourceDictionary.ThemeDictionaries>
</ResourceDictionary>
"""


def test_the_alt_layer_colour_comes_from_themed_icon_s_dictionaries(files: Path) -> None:
    (files / icons.THEME_RESOURCES).write_text(THEME_RESOURCES, encoding="utf-8")
    palette = icons.alt_palette(files)
    assert ".fluent-dark {\n  --ThemedIconAltBrush: rgba(22, 22, 22, 0.4);\n}" in palette
    assert ".fluent-light {\n  --ThemedIconAltBrush: rgba(240, 240, 240, 0.4);\n}" in palette
    assert "rgba(0, 0, 0, 0)" not in palette  # high contrast is not one of File Explorer's palettes


def test_a_missing_alt_colour_is_refused(files: Path) -> None:
    (files / icons.THEME_RESOURCES).write_text(THEME_RESOURCES.replace('x:Key="Light"', 'x:Key="Other"'), "utf-8")
    with pytest.raises(icons.IconError, match="fluent-light"):
        icons.alt_palette(files)
