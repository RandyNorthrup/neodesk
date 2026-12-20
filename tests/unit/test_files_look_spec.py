# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The look-spec resolver reads XAML resources as WinUI does (tests/conformance/files_look.py), on small XAML."""

import pytest

from tests.conformance import files_look as look

HEAD = (
    '<ResourceDictionary xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"'
    ' xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" xmlns:local="using:Files.App.Controls">'
)
CONTROLS = (
    HEAD + "<ResourceDictionary.ThemeDictionaries>"
    '<ResourceDictionary x:Key="Default"><Color x:Key="TextColor">#FFFFFF</Color>'
    '<SolidColorBrush x:Key="TextBrush" Color="{StaticResource TextColor}" />'
    '<SolidColorBrush x:Key="PaneBrush" Color="#20FFFFFF" /></ResourceDictionary>'
    '<ResourceDictionary x:Key="Light"><Color x:Key="TextColor">#E4000000</Color>'
    '<SolidColorBrush x:Key="TextBrush" Color="{StaticResource TextColor}" />'
    '<SolidColorBrush x:Key="PaneBrush" Color="#80F6F6F6" /></ResourceDictionary>'
    "</ResourceDictionary.ThemeDictionaries>"
    '<x:Double x:Key="BodyFontSize">14</x:Double>'
    '<StaticResource x:Key="AliasBrush" ResourceKey="TextBrush" />'
    "</ResourceDictionary>"
)
APP = (
    HEAD + "<ResourceDictionary.MergedDictionaries><XamlControlsResources />"
    '<ResourceDictionary><x:Double x:Key="BodyFontSize">15</x:Double></ResourceDictionary>'
    "</ResourceDictionary.MergedDictionaries>"
    '<SolidColorBrush x:Key="PaneBrush" Color="Transparent" />'
    '<Style TargetType="local:SidebarItem"><Setter Property="Height" Value="32" /></Style>'
    "</ResourceDictionary>"
)


def no_sources(_source: str, _asked_by: str) -> look.Dictionary | None:
    return None


def app_scope() -> list[look.Dictionary]:
    controls = look.dictionary_of(look.parse(CONTROLS.encode()), "controls", no_sources, None)
    return [look.dictionary_of(look.parse(APP.encode()), "app", no_sources, controls)]


def resolved(resolver: look.Resolver, reference: dict[str, object], theme: str) -> dict[str, object]:
    ident = reference[theme]
    assert isinstance(ident, str), f"{reference} has no {theme} value"
    return resolver.resources[ident][theme]


def test_a_brush_follows_its_colour_through_the_theme_dictionary_of_each_theme() -> None:
    resolver = look.Resolver()
    brush = resolver.value("{ThemeResource TextBrush}", app_scope(), "Text.Foreground")
    resolver.finish()
    assert brush["ref"] == "TextBrush"
    assert resolved(resolver, brush, "light")["final_color"] == "#E4000000"
    assert resolved(resolver, brush, "dark")["final_color"] == "#FFFFFFFF"  # Dark falls back to Default
    assert str(brush["dark"]).endswith("theme[Default]::TextBrush")


def test_an_alias_resolves_to_what_it_names() -> None:
    resolver = look.Resolver()
    alias = resolver.value("{StaticResource AliasBrush}", app_scope(), "x")
    resolver.finish()
    assert resolved(resolver, alias, "light")["final_color"] == "#E4000000"
    assert resolved(resolver, alias, "dark")["final_color"] == "#FFFFFFFF"


def test_the_application_overrides_winui_and_a_later_merged_dictionary_an_earlier_one() -> None:
    resolver = look.Resolver()
    pane = resolver.value("{ThemeResource PaneBrush}", app_scope(), "Pane.Background")
    size = resolver.value("{StaticResource BodyFontSize}", app_scope(), "Text.FontSize")
    resolver.finish()
    assert resolved(resolver, pane, "light")["final_color"] == "#00FFFFFF"  # App.xaml's Transparent, not WinUI's
    assert resolved(resolver, pane, "dark")["final_color"] == "#00FFFFFF"
    assert resolved(resolver, size, "light")["value"] == "15"  # the app's merged dictionary, after the controls


def test_a_key_found_nowhere_is_recorded_with_who_asked() -> None:
    resolver = look.Resolver()
    missing = resolver.value("{ThemeResource SystemAccentColor}", app_scope(), "Button.Background")
    assert missing["light"] is None
    assert missing["dark"] is None
    assert resolver.unresolved == {"SystemAccentColor": {"Button.Background"}}


def test_bindings_and_literals_are_not_resources() -> None:
    resolver = look.Resolver()
    assert resolver.value("{x:Bind ViewModel.Width}", app_scope(), "x") == {"binding": "{x:Bind ViewModel.Width}"}
    assert resolver.value("{TemplateBinding Padding}", app_scope(), "x") == {"binding": "{TemplateBinding Padding}"}
    assert resolver.value("{x:Null}", app_scope(), "x") == {"null": True}
    assert resolver.value("12,0,12,0", app_scope(), "x") == {"literal": "12,0,12,0"}
    assert resolver.unresolved == {}


def test_an_implicit_style_is_found_by_its_target_type_in_the_prefix_scope_it_was_written_in() -> None:
    scope = app_scope()
    found = scope[0].find(look.implicit_key("Files.App.Controls.SidebarItem"), "Dark")
    assert found is not None
    resolver = look.Resolver()
    ident = resolver.style(found[0], scope, found[1])
    assert resolver.styles[ident]["setters"] == {"Height": {"literal": "32"}}


def test_the_build_merge_replaces_earlier_keys_and_names_dark_default() -> None:
    first = look.parse(
        (HEAD + '<x:Double x:Key="Size">1</x:Double><x:Double x:Key="Gap">4</x:Double></ResourceDictionary>').encode()
    )
    second = look.parse(
        (
            HEAD + '<x:Double x:Key="Size">2</x:Double><ResourceDictionary.ThemeDictionaries>'
            '<ResourceDictionary x:Key="Dark"><x:Double x:Key="Gap">8</x:Double></ResourceDictionary>'
            "</ResourceDictionary.ThemeDictionaries></ResourceDictionary>"
        ).encode()
    )
    merged = look.merge_pages("winui", [first, second])
    assert merged.entries["Size"].text == "2"  # the later page wins
    assert "Gap" not in merged.entries  # a theme entry removes the top-level one
    assert merged.themes["Default"].entries["Gap"].text == "8"
    found = merged.find("Gap", "Light")
    assert found is not None
    assert found[0].text == "8"  # Light falls back to Default


def test_document_type_declarations_are_refused() -> None:
    with pytest.raises(ValueError, match="DOCTYPE"):
        look.parse(b'<!DOCTYPE x [<!ENTITY a "aaaa">]><ResourceDictionary>&a;</ResourceDictionary>')


@pytest.mark.parametrize(
    ("written", "expected"),
    [
        ("#FFF", "#FFFFFFFF"),
        ("#8FFF", "#88FFFFFF"),
        ("#0078D4", "#FF0078D4"),
        ("#12ffffff", "#12FFFFFF"),
        ("Transparent", "#00FFFFFF"),
        ("Chartreuse", "Chartreuse"),
    ],
)
def test_colours_are_written_as_argb(written: str, expected: str) -> None:
    assert look.colour(written) == expected


def test_markup_extensions_are_parsed() -> None:
    assert look.markup_extension("{ThemeResource ButtonBackground}") == ("ThemeResource", "ButtonBackground")
    assert look.markup_extension("{StaticResource ResourceKey=BodyFontSize}") == ("StaticResource", "BodyFontSize")
    assert look.markup_extension("{}{not an extension}") == (None, "{}{not an extension}")
    assert look.markup_extension("Auto") == (None, "Auto")
