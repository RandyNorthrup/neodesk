# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Write File Explorer's look spec from Files' XAML and WinUI 3's theme resources (AC-FILES-0-1).

``files_look_spec.json`` lists every element of File Explorer's Core surfaces (:data:`SURFACES`: the window's parts, its
layouts, Home, the status center, Properties and the dialogs) with its sizes, spacing, grid definitions,
radii, fonts and colours, and the styles and control templates they use with each visual state's setters, every
resource followed to its concrete value in the light and the dark theme (``tests/conformance/files_look.py`` says
how). Values are copied from the sources, never retyped: the GTK stylesheet is generated from this file. Sources:
files-community/Files and microsoft/microsoft-ui-xaml at their pinned commits (``tests/reference.py``), read as data.

The output is deterministic (sorted keys, ids from file paths and XAML positions, no timestamps); the integration
test ``tests/integration/test_files_look_spec.py`` regenerates it and requires the committed file to be identical.
Run: .venv/bin/python -m tests.conformance.make_files_look_spec
"""

import hashlib
import json
import re
import xml.etree.ElementTree as ET
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

from tests import reference, sandbox
from tests.conformance import files_look as look

OUT = Path(__file__).with_name("files_look_spec.json")
APP = "src/Files.App/App.xaml"
CONTROLS_GENERIC = "src/Files.App.Controls/Themes/Generic.xaml"
FRAMEWORK_GENERIC = "src/dxaml/xcp/dxaml/themes/generic.xaml"
PROJECT_IMPORTS = "src/controls/ProjectImports.targets"
CONSTANTS = "src/Files.App/Constants.cs"
SURFACES = {
    "MainPage": ("src/Files.App/Views/MainPage.xaml",),
    "TabBar": ("src/Files.App/UserControls/TabBar/TabBar.xaml",),
    "NavigationToolbar": ("src/Files.App/UserControls/NavigationToolbar.xaml",),
    "Toolbar": ("src/Files.App/UserControls/Toolbar.xaml", "src/Files.App.Controls/Toolbar/"),
    "Sidebar": ("src/Files.App.Controls/Sidebar/SidebarView.xaml", "src/Files.App.Controls/Sidebar/SidebarStyles.xaml"),
    "StatusBar": ("src/Files.App/UserControls/StatusBar.xaml",),
    "DetailsLayoutPage": ("src/Files.App/Views/Layouts/DetailsLayoutPage.xaml",),
    "GridLayoutPage": ("src/Files.App/Views/Layouts/GridLayoutPage.xaml",),
    "HomePage": (
        "src/Files.App/Views/HomePage.xaml",
        "src/Files.App/UserControls/Widgets/DrivesWidget.xaml",
        "src/Files.App/UserControls/Widgets/QuickAccessWidget.xaml",
    ),
    "StatusCenter": (
        "src/Files.App/UserControls/StatusCenter/StatusCenter.xaml",
        "src/Files.App/Styles/StatusCenterStyles.xaml",
    ),
    "Properties": (
        "src/Files.App/Views/Properties/MainPropertiesPage.xaml",
        "src/Files.App/Views/Properties/GeneralPage.xaml",
        "src/Files.App/Styles/PropertiesStyles.xaml",
    ),
    "Dialogs": ("src/Files.App/Dialogs/FilesystemOperationDialog.xaml", "src/Files.App/Dialogs/DynamicDialog.xaml"),
}
MSBUILD = "{http://schemas.microsoft.com/developer/msbuild/2003}"
THEME_PAGES, STYLE_PAGES = "ThemeResources", "DefaultStyle"
PRIORITIES = ("1", "2", "3", "4", "5", "6", "7", "8", None)  # CategorizeSharedPages: 1..8, then undefined
LATEST_STYLE = (None, "Latest")  # UseVisualStyle: themeresources.xaml is the latest visual style
FINAL_RELEASE = "$(MUXFinalRelease) == 'true'"  # a release build (the WindowsAppSDK package Files uses)
# Release builds take three pages from BuildOutput, made by src/controls/tools/UpdateThemeResources.ps1: the dev
# page without the lines naming APIs not in the release.
RELEASE_PAGES = {
    "$(MUXProjectRoot)BuildOutput/Temp/ThemeResources/AutoSuggestBox_themeresources.xaml": (
        "src/controls/dev/AutoSuggestBox/AutoSuggestBox_themeresources.xaml",
        "InputValidation|ErrorTemplate|ValidationContext",
    ),
    "$(MUXProjectRoot)BuildOutput/Temp/ThemeResources/ComboBox_themeresources.xaml": (
        "src/controls/dev/ComboBox/ComboBox_themeresources.xaml",
        "ErrorTemplate",
    ),
    "$(MUXProjectRoot)BuildOutput/Temp/ThemeResources/TextBox_themeresources.xaml": (
        "src/controls/dev/CommonStyles/TextBox_themeresources.xaml",
        "ErrorTemplate",
    ),
}
APP_PREFIX = "ms-appx:///"
CONTROLS_PREFIX = "Files.App.Controls/"
# The plan's quoted values (docs/native/files-port.md, "Look and verification"), checked against the sources.
PLAN_RESOURCES = (
    "ControlCornerRadius",
    "OverlayCornerRadius",
    "CaptionTextBlockFontSize",
    "BodyTextBlockFontSize",
    "SubtitleTextBlockFontSize",
    "TitleTextBlockFontSize",
)
PLAN_CONSTANTS = ("MinimumSidebarWidth", "MaximumSidebarWidth", "MultiplePaneWidthThreshold")
SYSTEM_ACCENT = "SystemAccentColor"  # SystemAccentColor, ...Light1-3, ...Dark1-3: Windows sets them
TOOLKIT_KEYS = ("PivotSegmentedStyle",)
LICENCE_MPL = "SPDX-License-Identifier: MPL-2.0"
LICENCE_MIT = "Licensed under the MIT License"
HEADER_BYTES = 400


@dataclass
class Sources:
    """The pinned trees, and every file read from them (with its hash and licence) for the spec's record."""

    files_root: Path
    winui_root: Path
    read: dict[str, dict[str, dict[str, str]]] = field(default_factory=dict)
    by_lower: dict[str, str] = field(default_factory=dict)

    def files(self, path: str) -> bytes:
        """A Files file (Files was built on Windows: its ms-appx paths ignore case)."""
        if not self.by_lower:
            for found in self.files_root.rglob("*"):
                relative = found.relative_to(self.files_root).as_posix()
                self.by_lower[relative.lower()] = relative
        real = self.by_lower.get(path.lower())
        if real is None:
            raise FileNotFoundError(path)
        data = (self.files_root / real).read_bytes()
        self._record(reference.FILES.repository, real, data, _files_licence(data))
        return data

    def winui(self, path: str) -> bytes:
        """A WinUI file (the whole repository is MIT)."""
        data = (self.winui_root / path).read_bytes()
        self._record(reference.WINUI.repository, path, data, "MIT")
        return data

    def _record(self, repository: str, path: str, data: bytes, licence: str) -> None:
        self.read.setdefault(repository, {})[path] = {"sha256": hashlib.sha256(data).hexdigest(), "licence": licence}


def _files_licence(data: bytes) -> str:
    head = data[:HEADER_BYTES].decode("utf-8", errors="replace")
    if LICENCE_MPL in head:
        return "MPL-2.0"
    return "MIT" if LICENCE_MIT in head else "MIT (no header)"


@dataclass
class Pages:
    """WinUI's controls' pages in the build's merge order."""

    theme: list[str] = field(default_factory=list)
    styles: list[str] = field(default_factory=list)
    filters: dict[str, str] = field(default_factory=dict)  # page -> the lines a release build drops


def winui_pages(sources: Sources) -> Pages:
    """Every page the release build merges into themeresources.xaml and generic.xaml, in its order."""
    imports = ET.fromstring(sources.winui(PROJECT_IMPORTS))  # noqa: S314 - pinned upstream data, parsed as data
    lower = {path.lower(): path for path in reference.WINUI_PATHS}
    found: list[tuple[str, str, str | None]] = []
    filters: dict[str, str] = {}
    for item in imports.iter(f"{MSBUILD}Import"):
        project = lower[_msbuild_path(item.get("Project", ""), "src/controls/").lower()]
        base = project.rsplit("/", 1)[0] + "/"
        for page in ET.fromstring(sources.winui(project)).iter(f"{MSBUILD}Page"):  # noqa: S314 - as above
            condition = page.get("Condition")
            kind, visual = page.findtext(f"{MSBUILD}Type"), page.findtext(f"{MSBUILD}UseVisualStyle")
            if (condition is not None and condition != FINAL_RELEASE) or visual not in LATEST_STYLE:
                continue
            if kind not in (THEME_PAGES, STYLE_PAGES):
                continue
            include = _msbuild_path(page.get("Include", ""), base)
            if include in RELEASE_PAGES:
                include, dropped = RELEASE_PAGES[include]
                filters[include] = dropped
            found.append((lower[include.lower()], kind, page.findtext(f"{MSBUILD}Priority")))
    ordered = [entry for priority in PRIORITIES for entry in found if entry[2] == priority]
    theme = [path for path, kind, _ in ordered if kind == THEME_PAGES]
    styles = [path for path, kind, _ in ordered if kind == STYLE_PAGES]
    return Pages(theme, styles, filters)


def _msbuild_path(text: str, base: str) -> str:
    return text.replace("$(MSBuildThisFileDirectory)", base).replace("\\", "/")


def _winui_node(sources: Sources, pages: Pages, path: str) -> look.Node:
    data = sources.winui(path)
    if path in pages.filters:
        dropped = re.compile(pages.filters[path])
        data = b"".join(line for line in data.splitlines(keepends=True) if not dropped.search(line.decode()))
    return look.parse(data)


@dataclass
class Model:
    """The dictionaries every lookup goes through."""

    controls: look.Dictionary  # XamlControlsResources: WinUI's controls' merged theme resources
    winui_styles: look.Dictionary  # WinUI's controls' default styles (generic.xaml pages)
    framework: look.Dictionary  # the framework's generic.xaml: core controls' styles and system resources
    app: look.Dictionary
    files_generic: look.Dictionary  # Files.App.Controls' default styles
    loaded: dict[str, look.Dictionary | None] = field(default_factory=dict)

    @property
    def defaults(self) -> list[look.Dictionary]:
        """Where a control's default style comes from."""
        return [self.files_generic, self.winui_styles, self.framework]


def build_model(sources: Sources) -> Model:
    """Load WinUI's dictionaries, then Files' App.xaml with everything it merges."""
    pages = winui_pages(sources)
    controls = look.merge_pages("winui:themeresources", [_winui_node(sources, pages, p) for p in pages.theme])
    winui_styles = look.merge_pages("winui:generic", [_winui_node(sources, pages, p) for p in pages.styles])
    framework_root = look.parse(sources.winui(FRAMEWORK_GENERIC))
    framework = look.dictionary_of(framework_root, "winui:framework", lambda _s, _n: None, None)
    model = Model(controls, winui_styles, framework, look.Dictionary("pending"), look.Dictionary("pending"))
    model.app = _file_dictionary(model, sources, APP) or look.Dictionary(f"files:{APP}")
    model.files_generic = _file_dictionary(model, sources, CONTROLS_GENERIC) or look.Dictionary(CONTROLS_GENERIC)
    return model


def _file_dictionary(model: Model, sources: Sources, path: str) -> look.Dictionary | None:
    """The resources a Files XAML file declares: a ResourceDictionary file, or a page's ``X.Resources``."""
    if path in model.loaded:
        return model.loaded[path]
    model.loaded[path] = None  # against cycles
    try:
        root = look.parse(sources.files(path))
    except FileNotFoundError:
        return None

    def load(source: str, asked_by: str) -> look.Dictionary | None:
        del asked_by
        target = _appx_path(source)
        return None if target is None else _file_dictionary(model, sources, target)

    name = f"files:{path}"
    if root.type == "ResourceDictionary":
        found = look.dictionary_of(root, name, load, model.controls)
    else:
        resources = [p for p in root.children if p.is_property_element and p.local.endswith(".Resources")]
        found = look.dictionary_of(resources[0], name, load, model.controls) if resources else look.Dictionary(name)
    model.loaded[path] = found
    return found


def _appx_path(source: str) -> str | None:
    """The Files source behind an ``ms-appx:///`` URI (None for a third-party package's resources)."""
    if not source.startswith(APP_PREFIX):
        return None
    rest = source.removeprefix(APP_PREFIX)
    if rest.startswith(CONTROLS_PREFIX):
        return f"src/{rest}"
    first = rest.split("/", 1)[0]
    if "." in first and first.endswith(("Controls", "Segmented", "Primitives")):
        return None  # e.g. CommunityToolkit.WinUI.Controls.Segmented: a NuGet package, not part of Files
    return f"src/Files.App/{rest}"


@dataclass
class Surfaces:
    """Walks each surface's XAML, giving every element its scope, style and look."""

    model: Model
    sources: Sources
    resolver: look.Resolver = field(default_factory=look.Resolver)
    app_tree: set[int] = field(default_factory=set)

    def file(self, path: str) -> list[dict[str, object]]:
        """Every element of one XAML file."""
        root = look.parse(self.sources.files(path))
        own = _file_dictionary(self.model, self.sources, path)
        base = [d for d in (own, self.model.app, self.model.framework) if d is not None]
        if own is self.model.app:
            base = [self.model.app, self.model.framework]
        return list(self._walk(root, f"/{root.tag}[1]", path, base))

    def _walk(
        self, node: look.Node, xpath: str, path: str, scope: list[look.Dictionary]
    ) -> Iterator[dict[str, object]]:
        """``node`` and every element below it.

        An element's own resources are searched first below it (the file's root resources are the file's
        dictionary, already in ``scope``).
        """
        inner = scope
        resources = [p for p in node.children if p.is_property_element and p.local.endswith(".Resources")]
        if resources and xpath.count("/") > 1:
            inner = [look.dictionary_of(resources[0], f"files:{path}#{xpath}", self._load, self.model.controls), *scope]
        if not node.is_property_element:
            yield self.element(node, f"{path}#{xpath}", inner)
        counts: dict[str, int] = {}
        for child in node.children:
            counts[child.tag] = counts.get(child.tag, 0) + 1
            yield from self._walk(child, f"{xpath}/{child.tag}[{counts[child.tag]}]", path, inner)

    def _load(self, source: str, asked_by: str) -> look.Dictionary | None:
        del asked_by
        target = _appx_path(source)
        return None if target is None else _file_dictionary(self.model, self.sources, target)

    def element(self, node: look.Node, ident: str, scope: list[look.Dictionary]) -> dict[str, object]:
        """One element: type, name, its own looks, its styles, grid definitions and the merged (effective) look."""
        entry: dict[str, object] = {"id": ident, "type": node.type}
        if "x:Name" in node.attributes:
            entry["name"] = node.attributes["x:Name"]
        if "x:Key" in node.attributes:
            entry["key"] = node.attributes["x:Key"]
            if node.text:
                entry["text"] = node.text  # a keyed value: <x:Double x:Key="...">32</x:Double>, <Color>, <Thickness>
        own = self.resolver.looks(node, scope, ident)
        styles = self._styles(node, scope, ident)
        if styles:
            entry["styles"] = styles
        grid = self._grid(node, scope, ident)
        if grid:
            entry["grid"] = grid
        if node.type in ("Setter", "VisualState", "AdaptiveTrigger"):
            entry["state"] = self._state_entry(node, scope, ident)
        effective = self._effective(styles, own)
        if effective:
            entry["looks"] = effective
        return entry

    def _styles(self, node: look.Node, scope: list[look.Dictionary], ident: str) -> dict[str, object]:
        """The element's explicit style (else the implicit one for its type) and its control's default style."""
        styles: dict[str, object] = {}
        explicit = node.attributes.get("Style")
        if explicit is not None:
            styles["explicit"] = self._style_ref(explicit, scope, ident)
        elif (implicit := self._find_style(look.implicit_key(node.type), scope)) is not None:
            styles["implicit"] = implicit
        default = self._find_default_style(node.type, scope)
        if default is not None and default not in styles.values():
            styles["default"] = default
        return styles

    def _state_entry(self, node: look.Node, scope: list[look.Dictionary], ident: str) -> dict[str, object]:
        if node.type == "Setter":
            target = node.attributes.get("Target") or node.attributes.get("Property", "")
            return {"target": target, "value": self.resolver.setter_value(node, scope, ident)}
        return {name: value for name, value in sorted(node.attributes.items()) if not name.startswith("{")}

    def _style_ref(self, text: str, scope: list[look.Dictionary], ident: str) -> object:
        extension, key = look.markup_extension(text)
        if extension not in look.RESOURCE_EXTENSIONS:
            return {"binding" if extension in look.BINDING_EXTENSIONS else "literal": text}
        found = self._find_style(key, scope)
        if found is None:
            self.resolver.unresolved.setdefault(key, set()).add(f"{ident}@Style")
            return {"unresolved": key}
        return found

    def _find_style(self, key: str, scope: list[look.Dictionary]) -> str | None:
        for dictionary in scope:
            found = dictionary.find(key, look.THEMES[1])
            if found is not None and found[0].type == "Style":
                return self._style(found[0], found[1], scope)
        return None

    def _find_default_style(self, kind: str, scope: list[look.Dictionary]) -> str | None:
        """A control's default style (unless the implicit style found where the element is is that same style)."""
        key = look.implicit_key(kind)
        in_scope = {id(found[0]) for d in scope if (found := d.find(key, look.THEMES[1])) is not None}
        for dictionary in self.model.defaults:
            found = dictionary.find(key, look.THEMES[1])
            if found is not None and id(found[0]) in in_scope:
                return None  # e.g. WinUI's implicit Button style, in XamlControlsResources in App.xaml
            if found is not None and found[0].type == "Style":
                return self._style(found[0], found[1], scope)
        return None

    def _style(self, node: look.Node, holder: look.Dictionary, scope: list[look.Dictionary]) -> str:
        """A style resolved where it is used.

        The element's own (page and element) resources first, then the application's (an app overrides WinUI's
        brushes by key), the style's own dictionary, the framework's and the default styles' dictionaries; styles
        used under the same own resources are one entry.
        """
        own = [d for d in scope if d is not self.model.app and d is not self.model.framework and not self._in_app(d)]
        tail = [self.model.app, holder, self.model.framework, *self.model.defaults]
        canonical = [*own, *(d for i, d in enumerate(tail) if d not in own and d not in tail[:i])]
        return self.resolver.style(node, canonical, holder, own[0].name if own else None)

    def _in_app(self, dictionary: look.Dictionary) -> bool:
        """Whether ``dictionary`` is merged into the application's resources (so it is not a page's own)."""
        if not self.app_tree:
            pending = [self.model.app]
            while pending:
                current = pending.pop()
                self.app_tree.add(id(current))
                pending += [*current.merged, *current.themes.values()]
        return id(dictionary) in self.app_tree

    def _grid(self, node: look.Node, scope: list[look.Dictionary], ident: str) -> dict[str, object]:
        grid: dict[str, object] = {}
        for prop, kind in (("RowDefinitions", "rows"), ("ColumnDefinitions", "columns")):
            definitions = node.property_elements(prop)
            if definitions:
                grid[kind] = [
                    {
                        name: self.resolver.value(text, scope, f"{ident}/{kind}[{index}]@{name}")
                        for name, text in sorted(d.attributes.items())
                        if name in look.DEFINITION_PROPERTIES
                    }
                    | ({"name": d.attributes["x:Name"]} if "x:Name" in d.attributes else {})
                    for index, d in enumerate(definitions)
                ]
        return grid

    def _effective(self, styles: dict[str, object], own: dict[str, object]) -> dict[str, object]:
        merged: dict[str, object] = {}
        for origin in ("default", "implicit", "explicit"):
            style = styles.get(origin)
            if isinstance(style, str):
                for prop, value in self._setters(style).items():
                    if prop in look.LOOK_PROPERTIES:
                        merged[prop] = {"from": f"style:{origin}", "value": value}
        for prop, value in own.items():
            merged[prop] = {"from": "local", "value": value}
        return dict(sorted(merged.items()))

    def _setters(self, style: str) -> dict[str, object]:
        """A style's setters with its BasedOn chain's beneath them."""
        chain = []
        current: object = style
        while isinstance(current, str) and current not in chain:
            chain.append(current)
            current = self.resolver.styles[current].get("based_on")
        setters: dict[str, object] = {}
        for ident in reversed(chain):
            found = self.resolver.styles[ident].get("setters", {})
            if isinstance(found, dict):
                setters |= found
        return setters


def plan_checks(surfaces: Surfaces, sources: Sources) -> dict[str, object]:
    """The values the plan quotes, as the sources give them."""
    scope = [surfaces.model.app, surfaces.model.framework]
    resources = {key: surfaces.resolver.value(f"{{StaticResource {key}}}", scope, "plan") for key in PLAN_RESOURCES}
    text = sources.files(CONSTANTS).decode("utf-8")
    constants = {}
    for name in PLAN_CONSTANTS:
        match = re.search(rf"public const double {name} = (?P<value>[0-9.]+);", text)
        constants[name] = match["value"] if match else None
    return {"resources": resources, "constants": {"file": CONSTANTS, "values": constants}}


def build() -> dict[str, object]:
    """The whole spec."""
    sources = Sources(reference.ensure(reference.FILES), reference.ensure(reference.WINUI))
    model = build_model(sources)
    surfaces = Surfaces(model, sources)
    found: dict[str, object] = {}
    counts: dict[str, int] = {}
    for name, entries in SURFACES.items():
        files = _surface_files(sources, entries)
        elements = [element for path in files for element in surfaces.file(path)]
        found[name] = {"files": files, "elements": elements}
        counts[name] = len(elements)
    checks = plan_checks(surfaces, sources)
    resolver = surfaces.resolver
    resolver.finish()
    unresolved = {
        key: {"asked_by": sorted(asked), "why": _why_unresolved(key)}
        for key, asked in sorted(resolver.unresolved.items())
    }
    missing = sorted({source for d in model.loaded.values() if d is not None for source in _missing(d)})
    return {
        "about": {
            "made_by": "tests/conformance/make_files_look_spec.py",
            "model": "tests/conformance/files_look.py",
            "themes": [theme.lower() for theme in look.THEMES],
            "dark_falls_back_to": "Default",
        },
        "sources": {
            repository: {"revision": revision, "files": dict(sorted(sources.read.get(repository, {}).items()))}
            for repository, revision in (
                (reference.FILES.repository, reference.FILES.revision),
                (reference.WINUI.repository, reference.WINUI.revision),
            )
        },
        "surfaces": found,
        "styles": dict(sorted(resolver.styles.items())),
        "resources": dict(sorted(resolver.resources.items())),
        "unresolved": unresolved,
        "unloaded_dictionaries": missing,
        "plan_checks": checks,
        "summary": {
            "elements": counts,
            "styles": len(resolver.styles),
            "resources_resolved": len(resolver.resources),
            "unresolved_keys": len(unresolved),
            "unresolved_references": sum(len(resolver.unresolved[key]) for key in unresolved),
        },
    }


def _why_unresolved(key: str) -> str:
    """What the sources say about a key no dictionary defines."""
    if key.startswith(SYSTEM_ACCENT):
        return "set by Windows at run time from the user's accent colour; File Explorer uses the NeoDesk accent (Q3)"
    if key in TOOLKIT_KEYS:
        return "defined in CommunityToolkit.WinUI.Controls.Segmented, a package Files uses, not in Files' sources"
    return "not defined in the pinned sources"


def _missing(dictionary: look.Dictionary) -> list[str]:
    found = list(dictionary.missing)
    for child in [*dictionary.merged, *dictionary.themes.values()]:
        found += _missing(child)
    return found


def _surface_files(sources: Sources, entries: tuple[str, ...]) -> list[str]:
    files = []
    for entry in entries:
        if entry.endswith("/"):
            files += sorted(
                path.relative_to(sources.files_root).as_posix() for path in (sources.files_root / entry).rglob("*.xaml")
            )
        else:
            files.append(entry)
    return files


def render(spec: dict[str, object]) -> str:
    """The spec as written to disk (sorted keys, one value per line, a final newline)."""
    return json.dumps(spec, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def main() -> None:
    """Write the spec."""
    sandbox.enter()
    OUT.write_text(render(build()), encoding="utf-8")


if __name__ == "__main__":
    main()
