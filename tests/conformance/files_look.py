# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Read Files' XAML and WinUI 3's theme resources as WinUI would, and say what each element looks like.

A small, static model of WinUI's resource system, enough to turn XAML into concrete looks without running it:

* XAML is parsed as data (``xml.etree``, never executed); each node keeps the namespace prefixes in scope, so
  ``TargetType="local:SidebarItem"`` names the same type as ``<local:SidebarItem>``.
* A resource dictionary is looked up as WinUI's ``ResourceDictionary`` does: its own entries, then its theme
  dictionary for the theme asked (``Light``; ``Dark``, which falls back to ``Default``), then its merged
  dictionaries from the last to the first. An element looks in its ancestors' resources (innermost first), its
  file's, the application's (whose merged dictionaries hold ``XamlControlsResources``, WinUI's controls' theme
  resources), and last the framework's own ``generic.xaml``.
* WinUI's controls' theme resources are the pages the WinUI build merges (``BatchMergeXaml``/``MergedDictionary``
  in microsoft-ui-xaml): in priority order, a later entry replacing an earlier one with the same key, ``Dark``
  theme dictionaries renamed ``Default``, a key in a theme dictionary removing the same key at the top.
* ``{ThemeResource K}`` and ``{StaticResource K}`` are followed to concrete values (colours, sizes, fonts) for each
  theme, a nested reference resolved from the dictionary that held its entry; bindings (``{x:Bind}``, ``{Binding}``,
  ``{TemplateBinding}``) are run-time values and recorded as such; a key found nowhere is recorded as unresolved
  with the key and where it was asked for, never dropped.
* An element's look is its local values over its style's setters (explicit ``Style``, else the implicit style for
  its type found in scope, each with its ``BasedOn`` chain) over its control's default style; a style's template
  gives its parts and the setters of each visual state.

The maker (``make_files_look_spec.py``) feeds it the pinned sources and writes ``files_look_spec.json``.
"""

import re
import xml.etree.ElementTree as ET
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field

PRESENTATION = "http://schemas.microsoft.com/winfx/2006/xaml/presentation"
XAML = "http://schemas.microsoft.com/winfx/2006/xaml"
# Namespaces whose types are WinUI's own: written without a namespace in the spec (Button, Grid, TabView).
WINUI_NAMESPACES = (
    PRESENTATION,
    "using:Microsoft.UI.Xaml",
    "using:Microsoft.UI.Xaml.Controls",
    "using:Microsoft.UI.Xaml.Controls.Primitives",
    "using:Microsoft.UI.Xaml.Media",
    "using:Microsoft.UI.Xaml.Shapes",
)
THEMES = ("Light", "Dark")
THEME_KEYS = {"Light": ("Light", "Default"), "Dark": ("Dark", "Default")}  # a missing theme falls back to Default
SKIPPED_THEMES = ("HighContrast",)
# The properties that make a look: sizes, spacing, radii, borders, fonts, colours, opacity, layout breakpoints.
LOOK_PROPERTIES = frozenset(
    {
        "Width",
        "Height",
        "MinWidth",
        "MinHeight",
        "MaxWidth",
        "MaxHeight",
        "Margin",
        "Padding",
        "Spacing",
        "RowSpacing",
        "ColumnSpacing",
        "CornerRadius",
        "BorderThickness",
        "FontFamily",
        "FontSize",
        "FontWeight",
        "FontStyle",
        "LineHeight",
        "CharacterSpacing",
        "Background",
        "Color",
        "Foreground",
        "BorderBrush",
        "Fill",
        "Stroke",
        "StrokeThickness",
        "Opacity",
        "HorizontalAlignment",
        "VerticalAlignment",
        "HorizontalContentAlignment",
        "VerticalContentAlignment",
        "OpenPaneLength",
        "CompactPaneLength",
        "MinWindowWidth",
        "MinWindowHeight",
        "Grid.Row",
        "Grid.Column",
        "Grid.RowSpan",
        "Grid.ColumnSpan",
        "Orientation",
        "TextWrapping",
        "TextTrimming",
        # MainPage.xaml's SidebarView: the pane's background (SidebarView.xaml binds PaneColumnGrid.Background to it)
        "PaneBackgroundBrush",
        # StatusCenterStyles.xaml's StatusCenterStateToBrushConverter: a status center card's state colours
        *(
            f"{state}{part}Brush"
            for state in ("InProgress", "Successful", "Error", "Canceled")
            for part in ("Background", "Foreground")
        ),
    }
)
DEFINITION_PROPERTIES = ("Height", "MinHeight", "MaxHeight", "Width", "MinWidth", "MaxWidth")
RESOURCE_EXTENSIONS = ("ThemeResource", "StaticResource", "CustomResource")
BINDING_EXTENSIONS = ("x:Bind", "Binding", "TemplateBinding", "RelativeSource")
NULL_EXTENSION = "x:Null"
MAX_DEPTH = 32
DECLARATIONS = re.compile(rb"<!(DOCTYPE|ENTITY)", re.IGNORECASE)
HEX_COLOUR = re.compile(r"#(?P<digits>[0-9A-Fa-f]{3,8})")
# XAML's named colours that appear in the sources (Colors class values); others stay named.
NAMED_COLOURS = {
    "Transparent": "#00FFFFFF",
    "White": "#FFFFFFFF",
    "Black": "#FF000000",
    "Red": "#FFFF0000",
    "Gray": "#FF808080",
    "Green": "#FF008000",
    "Blue": "#FF0000FF",
}
SHORT_RGB, SHORT_ARGB, RGB, ARGB = 3, 4, 6, 8


@dataclass
class Node:
    """One XAML element: its tag as written, its type, attributes, children and the prefixes in scope."""

    namespace: str
    local: str
    attributes: dict[str, str]
    prefixes: dict[str, str]
    children: list[Node] = field(default_factory=list)
    text: str = ""

    @property
    def is_property_element(self) -> bool:
        """``<Grid.RowDefinitions>``: a property of its parent, not an object."""
        return "." in self.local

    @property
    def tag(self) -> str:
        """The tag with its prefix (the default namespace has none)."""
        if self.prefixes.get("", "") == self.namespace:
            return self.local
        prefix = next((p for p, uri in sorted(self.prefixes.items()) if uri == self.namespace and p), "")
        return f"{prefix}:{self.local}" if prefix else self.local

    @property
    def type(self) -> str:
        """The element's type, written as the spec writes types (see :func:`canonical_type`)."""
        return canonical_type(self.namespace, self.local)

    @property
    def key(self) -> str | None:
        """Its key in a resource dictionary: x:Key, else x:Name, else a style's target type."""
        found = self.attributes.get("x:Key") or self.attributes.get("x:Name")
        if found is None and self.type == "Style" and "TargetType" in self.attributes:
            return implicit_key(self.type_named(self.attributes["TargetType"]))
        return found

    def type_named(self, written: str) -> str:
        """The type a ``prefix:Name`` attribute value names, in this node's namespace scope."""
        prefix, _, name = written.strip().rpartition(":")
        return canonical_type(self.prefixes.get(prefix, prefix and f"unknown-prefix:{prefix}"), name)

    def property_elements(self, name: str) -> list[Node]:
        """The children of ``<Owner.name>`` property elements."""
        return [c for p in self.children if p.is_property_element and p.local.endswith("." + name) for c in p.children]

    def objects(self) -> list[Node]:
        """Object children (not property elements)."""
        return [child for child in self.children if not child.is_property_element]


def canonical_type(namespace: str, local: str) -> str:
    """WinUI's types plain (``Button``), XAML's as ``x:Double``, ``using:NS`` types as ``NS.Name``."""
    base = namespace.partition("?")[0]  # a conditional namespace names the same types
    if base in WINUI_NAMESPACES or base == "":
        return local
    if base == XAML:
        return f"x:{local}"
    if base.startswith("using:"):
        return f"{base.removeprefix('using:')}.{local}"
    return f"{{{base}}}{local}"


def implicit_key(type_name: str) -> str:
    """The key an implicit (keyless) style for ``type_name`` is stored under."""
    return f"type:{type_name}"


def parse(data: bytes) -> Node:
    """A XAML document as nodes (data only: nothing in it is run).

    XAML has no document type; one that declares a DOCTYPE or entities (the way XML entity-expansion attacks
    work) is refused before it is parsed.
    """
    if DECLARATIONS.search(data):
        msg = "XAML with a DOCTYPE or entity declaration is refused"
        raise ValueError(msg)
    stack: list[Node] = []
    pending: dict[str, str] = {}
    root: Node | None = None
    events = ET.iterparse(_Source(data), events=("start-ns", "start", "end"))  # noqa: S314 - declarations refused
    for event, item in events:
        if event == "start-ns":
            prefix, uri = item
            pending[prefix] = uri
        elif event == "start":
            element: ET.Element = item
            scope = dict(stack[-1].prefixes) if stack else {}
            scope |= pending
            pending = {}
            namespace, local = _split(element.tag)
            node = Node(namespace, local, _attributes(element, scope), scope)
            if stack:
                stack[-1].children.append(node)
            else:
                root = node
            stack.append(node)
        else:
            done = stack.pop()
            done.text = (item.text or "").strip()
            item.clear()
    if root is None:
        msg = "empty XAML document"
        raise ValueError(msg)
    return root


class _Source:
    """``iterparse`` reads from a file object; this one serves bytes."""

    def __init__(self, data: bytes) -> None:
        self.data, self.at = data, 0

    def read(self, size: int = -1) -> bytes:
        end = len(self.data) if size < 0 else self.at + size
        chunk, self.at = self.data[self.at : end], min(end, len(self.data))
        return chunk


def _split(tag: str) -> tuple[str, str]:
    if tag.startswith("{"):
        namespace, _, local = tag[1:].partition("}")
        return namespace, local
    return "", tag


def _attributes(element: ET.Element, scope: dict[str, str]) -> dict[str, str]:
    found = {}
    for name, value in element.attrib.items():
        namespace, local = _split(name)
        if namespace == XAML:
            found[f"x:{local}"] = value
        elif namespace and namespace.partition("?")[0] in WINUI_NAMESPACES:
            found[local] = value  # a conditional-namespace attribute (contract7Present:CornerRadius)
        elif namespace:
            prefix = next((p for p, uri in sorted(scope.items()) if uri == namespace), namespace)
            found[f"{prefix}:{local}"] = value
        else:
            found[local] = value
    return found


@dataclass
class Dictionary:
    """A resource dictionary: its entries, theme dictionaries and merged dictionaries (in XAML order)."""

    name: str
    entries: dict[str, Node] = field(default_factory=dict)
    themes: dict[str, Dictionary] = field(default_factory=dict)
    merged: list[Dictionary] = field(default_factory=list)
    missing: list[str] = field(default_factory=list)  # merged sources that could not be loaded

    def find(self, key: str, theme: str) -> tuple[Node, Dictionary] | None:
        """``key`` as WinUI finds it here: own entries, the theme's dictionary, merged ones last to first."""
        if key in self.entries:
            return self.entries[key], self
        for theme_key in THEME_KEYS[theme]:
            if theme_key in self.themes and (found := self.themes[theme_key].find(key, theme)) is not None:
                return found
        for merged in reversed(self.merged):
            if (found := merged.find(key, theme)) is not None:
                return found
        return None


Loader = Callable[[str, str], "Dictionary | None"]  # (Source URI, the file asking) -> the dictionary, if known


def dictionary_of(container: Node, name: str, load: Loader, controls: Dictionary | None) -> Dictionary:
    """The dictionary a ``<ResourceDictionary>`` (or an ``X.Resources`` property element's content) declares."""
    holder = _holder(container)
    found = Dictionary(name)
    source = holder.attributes.get("Source")
    if source is not None and holder is not container:
        loaded = load(source, name)
        if loaded is None:
            found.missing.append(source)
        else:
            found.merged.append(loaded)
    for child in holder.children:
        if child.is_property_element and child.local.endswith(".MergedDictionaries"):
            for index, merged in enumerate(child.objects()):
                _merge(found, merged, f"{name}/merged[{index}]", load, controls)
        elif child.is_property_element and child.local.endswith(".ThemeDictionaries"):
            for theme in child.objects():
                theme_key = theme.attributes.get("x:Key", "")
                if theme_key not in SKIPPED_THEMES:
                    found.themes[theme_key] = dictionary_of(theme, f"{name}/theme[{theme_key}]", load, controls)
        elif not child.is_property_element and (key := child.key) is not None:
            found.entries[key] = child
    return found


def _holder(container: Node) -> Node:
    """The node whose children are the entries: the container, or the one ResourceDictionary inside it."""
    nodes = container.objects()
    if container.type != "ResourceDictionary" and len(nodes) == 1 and nodes[0].type == "ResourceDictionary":
        return nodes[0]
    return container


def _merge(into: Dictionary, merged: Node, name: str, load: Loader, controls: Dictionary | None) -> None:
    if merged.type == "XamlControlsResources":
        if controls is not None:
            into.merged.append(controls)
        return
    source = merged.attributes.get("Source")
    if source is None:
        into.merged.append(dictionary_of(merged, name, load, controls))
        return
    loaded = load(source, name)
    if loaded is None:
        into.missing.append(source)
    else:
        into.merged.append(loaded)


def merge_pages(name: str, pages: list[Node]) -> Dictionary:
    """WinUI's build merge of its controls' pages into one dictionary (``MergedDictionary.AddNode``)."""
    found = Dictionary(name)
    for page in pages:
        for child in page.children:
            if child.is_property_element and child.local.endswith(".ThemeDictionaries"):
                for theme in child.objects():
                    theme_key = theme.attributes.get("x:Key", "")
                    theme_key = "Default" if theme_key == "Dark" else theme_key
                    if theme_key in SKIPPED_THEMES:
                        continue
                    target = found.themes.setdefault(theme_key, Dictionary(f"{name}/theme[{theme_key}]"))
                    for entry in theme.objects():
                        if (key := entry.key) is not None:
                            target.entries[key] = entry
                            found.entries.pop(key, None)  # RemoveAncestorNodesWithKey
            elif not child.is_property_element and (key := child.key) is not None:
                found.entries[key] = child
    return found


@dataclass
class Resolver:
    """Resolves values to concrete looks per theme; records every resource it used and every key it could not."""

    resources: dict[str, dict[str, dict[str, object]]] = field(default_factory=dict)
    unresolved: dict[str, set[str]] = field(default_factory=dict)
    styles: dict[str, dict[str, object]] = field(default_factory=dict)

    def value(self, text: str, scope: list[Dictionary], asked_by: str, depth: int = 0) -> dict[str, object]:
        """One attribute or setter value: a literal, a binding, null, or a resource per theme."""
        extension, argument = markup_extension(text)
        if extension is None:
            return {"literal": text}
        if extension in RESOURCE_EXTENSIONS:
            return {"ref": argument, "kind": extension} | {
                theme.lower(): self.resource(argument, scope, theme, asked_by, depth) for theme in THEMES
            }
        if extension == NULL_EXTENSION:
            return {"null": True}
        if extension in BINDING_EXTENSIONS:
            return {"binding": text}
        return {"extension": text}

    def resource(self, key: str, scope: list[Dictionary], theme: str, asked_by: str, depth: int) -> str | None:
        """The id of ``key``'s resolved value for ``theme`` (in :attr:`resources`), or None (recorded) if missing."""
        if depth > MAX_DEPTH:
            self.unresolved.setdefault(key, set()).add(f"{asked_by} (reference cycle)")
            return None
        for index, dictionary in enumerate(scope):
            found = dictionary.find(key, theme)
            if found is None:
                continue
            node, holder = found
            ident = f"{holder.name}::{key}"
            if ident not in self.resources:
                self.resources[ident] = {}
            if theme.lower() not in self.resources[ident]:
                self.resources[ident][theme.lower()] = {}  # placeholder against cycles
                inner = [holder, *scope[index:]]
                self.resources[ident][theme.lower()] = self.concrete(node, inner, theme, ident, depth + 1)
            return ident
        self.unresolved.setdefault(key, set()).add(asked_by)
        return None

    def concrete(self, node: Node, scope: list[Dictionary], theme: str, ident: str, depth: int) -> dict[str, object]:
        """What a resource node is, for one theme."""
        kind = node.type
        if kind == "StaticResource" and "ResourceKey" in node.attributes:
            return {"alias": self.resource(node.attributes["ResourceKey"], scope, theme, ident, depth)}
        if kind == "Color":
            return {"color": colour(node.text)}
        if kind == "Style":
            return {"style": self.style(node, scope, scope[0])}
        if kind.startswith("x:") or kind in ("Thickness", "CornerRadius", "FontFamily", "FontWeight", "GridLength"):
            return {"type": kind, "value": node.text}
        return self._object(node, scope, theme, ident, depth)

    def _object(self, node: Node, scope: list[Dictionary], theme: str, ident: str, depth: int) -> dict[str, object]:
        """Any other resource object (a brush, a transform): its type, attributes and child objects resolved."""
        found: dict[str, object] = {"type": node.type}
        for name, text in sorted(node.attributes.items()):
            if not name.startswith(("x:", "{")) and ":" not in name:
                found[name] = self._theme_value(text, scope, theme, ident, depth)
        for child in node.children:
            if child.is_property_element and child.objects():
                prop = child.local.rpartition(".")[2]
                found[prop] = [self.concrete(o, scope, theme, ident, depth + 1) for o in child.objects()]
        stops = [c for c in node.objects() if c.type == "GradientStop"]
        if stops:
            found["stops"] = [self.concrete(stop, scope, theme, ident, depth + 1) for stop in stops]
        if node.text:
            found["value"] = node.text
        return found

    def finish(self) -> None:
        """Give every resolved brush (and alias of one) its final colour, the chain followed to its end."""
        for themes in self.resources.values():
            for theme, value in themes.items():
                end = self._terminal(value, theme, set())
                final = self._colour_of(end, theme, set()) if end is not None else None
                if final is not None:
                    value["final_color"] = final
                if end is not None and isinstance(end.get("Opacity"), str):
                    value["final_opacity"] = end["Opacity"]

    def _terminal(self, value: dict[str, object], theme: str, seen: set[str]) -> dict[str, object] | None:
        alias = value.get("alias")
        if not isinstance(alias, str):
            return value if "alias" not in value else None
        if alias in seen:
            return None
        found = self.resources.get(alias, {}).get(theme)
        return None if not isinstance(found, dict) else self._terminal(found, theme, seen | {alias})

    def _colour_of(self, value: dict[str, object], theme: str, seen: set[str]) -> str | None:
        if isinstance(value.get("color"), str):
            return str(value["color"])
        source = value.get("Color")
        if value.get("type") != "SolidColorBrush" or source is None:
            return None
        if isinstance(source, str):
            return source
        if isinstance(source, dict) and isinstance(source.get("id"), str) and source["id"] not in seen:
            found = self.resources.get(source["id"], {}).get(theme)
            end = self._terminal(found, theme, set()) if isinstance(found, dict) else None
            return None if end is None else self._colour_of(end, theme, seen | {source["id"]})
        return None

    def _theme_value(self, text: str, scope: list[Dictionary], theme: str, ident: str, depth: int) -> object:
        extension, argument = markup_extension(text)
        if extension in RESOURCE_EXTENSIONS:
            return {"ref": argument, "id": self.resource(argument, scope, theme, ident, depth)}
        if extension is not None:
            return {"binding" if extension in BINDING_EXTENSIONS else "extension": text}
        return colour(text) if HEX_COLOUR.fullmatch(text.strip()) or text in NAMED_COLOURS else text

    def style(self, node: Node, scope: list[Dictionary], holder: Dictionary, context: str | None = None) -> str:
        """The id of a style held by ``holder`` and resolved in ``scope`` (recorded in :attr:`styles` once).

        A style's theme resources are looked up where it is used, so a style used under a page's or an element's
        own resources (which may override a brush its template uses) is its own entry, named after that ``context``
        (the innermost of those resources, which fixes the rest); it is resolved once per context.
        """
        ident = f"{holder.name}::{node.key or node.attributes.get('TargetType', '?')}"
        if context is not None:
            ident = f"{ident} @ {context}"
        if ident in self.styles:
            return ident
        entry: dict[str, object] = {"target_type": node.type_named(node.attributes.get("TargetType", ""))}
        self.styles[ident] = entry
        based_on = node.attributes.get("BasedOn")
        if based_on is not None:
            entry["based_on"] = self._based_on(based_on, scope, ident, context)
        setters: dict[str, object] = {}
        for setter in node.property_elements("Setters") + [c for c in node.objects() if c.type == "Setter"]:
            prop = setter.attributes.get("Property") or setter.attributes.get("Target")
            if prop is None:
                continue
            if prop == "Template":
                templates = [o for o in setter.property_elements("Value") if o.type == "ControlTemplate"]
                if templates:
                    entry["template"] = self.template(templates[0], scope, ident)
                continue
            setters[prop] = self.setter_value(setter, scope, ident)
        entry["setters"] = dict(sorted(setters.items()))
        return ident

    def _based_on(self, text: str, scope: list[Dictionary], ident: str, context: str | None) -> object:
        extension, argument = markup_extension(text)
        if extension not in RESOURCE_EXTENSIONS:
            return {"literal": text}
        for dictionary in scope:
            found = dictionary.find(argument, THEMES[1])
            if found is not None and found[0].type == "Style":
                return self.style(found[0], scope, found[1], context)
        self.unresolved.setdefault(argument, set()).add(ident)
        return {"unresolved": argument}

    def setter_value(self, setter: Node, scope: list[Dictionary], asked_by: str) -> dict[str, object]:
        """A setter's value, written inline or as ``<Setter.Value>``."""
        if "Value" in setter.attributes:
            return self.value(setter.attributes["Value"], scope, asked_by)
        objects = setter.property_elements("Value")
        if objects:
            return {"object": {t.lower(): self.concrete(objects[0], scope, t, asked_by, 0) for t in THEMES}}
        return {"literal": ""}

    def template(self, template: Node, scope: list[Dictionary], asked_by: str) -> dict[str, object]:
        """A control template: its parts' looks and each visual state's setters."""
        parts = []
        states: dict[str, dict[str, list[dict[str, object]]]] = {}
        for path, node in walk(template, "ControlTemplate"):
            if node.type in ("VisualStateGroup", "VisualState") or node.type.endswith("Animation"):
                continue
            if node.type == "Setter" or node.type.endswith("KeyFrame") or node.type == "Storyboard":
                continue
            looks = self.looks(node, _part_scope(node, scope, f"{asked_by}{path}"), f"{asked_by}{path}")
            if looks or "x:Name" in node.attributes:
                parts.append({"path": path, "type": node.type, "name": node.attributes.get("x:Name"), "looks": looks})
        for group in _all(template, "VisualStateGroup"):
            group_name = group.attributes.get("x:Name", "")
            for state in [s for s in group.objects() if s.type == "VisualState"] + group.property_elements("States"):
                changes = self._state_changes(state, scope, f"{asked_by}/{group_name}/{state.attributes.get('x:Name')}")
                states.setdefault(group_name, {})[state.attributes.get("x:Name", "")] = changes
        return {"target_type": template.type_named(template.attributes.get("TargetType", "")), "parts": parts} | (
            {"states": states} if states else {}
        )

    def _state_changes(self, state: Node, scope: list[Dictionary], asked_by: str) -> list[dict[str, object]]:
        changes: list[dict[str, object]] = []
        for setter in state.property_elements("Setters") + [c for c in state.objects() if c.type == "Setter"]:
            target = setter.attributes.get("Target") or setter.attributes.get("Property", "")
            changes.append({"target": target, "value": self.setter_value(setter, scope, asked_by)})
        for storyboard in state.property_elements("Storyboard") + [
            c for c in state.objects() if c.type == "Storyboard"
        ]:
            for animation in storyboard.objects():
                target = (
                    f"{animation.attributes.get('Storyboard.TargetName', '')}."
                    f"{animation.attributes.get('Storyboard.TargetProperty', '')}"
                )
                frames = [f for f in animation.objects() if f.type.endswith("KeyFrame")]
                changes.extend(
                    {"target": target, "animation": animation.type, "key_time": frame.attributes.get("KeyTime")}
                    | {"value": self.value(frame.attributes["Value"], scope, asked_by)}
                    for frame in frames
                    if "Value" in frame.attributes
                )
                if not frames and "To" in animation.attributes:
                    changes.append(
                        {"target": target, "animation": animation.type}
                        | {"value": self.value(animation.attributes["To"], scope, asked_by)}
                    )
        return changes

    def looks(self, node: Node, scope: list[Dictionary], asked_by: str) -> dict[str, object]:
        """A node's own look properties (attributes and property elements), resolved."""
        found: dict[str, object] = {}
        for name, text in node.attributes.items():
            if name in LOOK_PROPERTIES:
                found[name] = self.value(text, scope, f"{asked_by}@{name}")
        for child in node.children:
            prop = child.local.rpartition(".")[2]
            if child.is_property_element and prop in LOOK_PROPERTIES and child.objects():
                found[prop] = {
                    "object": {t.lower(): self.concrete(child.objects()[0], scope, t, asked_by, 0) for t in THEMES}
                }
        return dict(sorted(found.items()))


def _part_scope(node: Node, scope: list[Dictionary], name: str) -> list[Dictionary]:
    """Template parts rarely declare resources; when one does, they are searched first."""
    resources = [child for child in node.children if child.is_property_element and child.local.endswith(".Resources")]
    if not resources:
        return scope
    return [dictionary_of(resources[0], name, lambda _s, _n: None, None), *scope]


def markup_extension(text: str) -> tuple[str | None, str]:
    """``{ThemeResource Key}`` -> ("ThemeResource", "Key"); a literal -> (None, text); ``{}`` escapes a literal."""
    stripped = text.strip()
    if not stripped.startswith("{") or stripped.startswith("{}") or not stripped.endswith("}"):
        return None, text
    body = stripped[1:-1].strip()
    name, _, rest = body.partition(" ")
    rest = rest.strip()
    if "=" in rest and rest.split("=", 1)[0].strip() == "ResourceKey":
        rest = rest.split("=", 1)[1].strip()
    return name, rest


def colour(text: str) -> str:
    """A XAML colour as ``#AARRGGBB`` (named colours by their value; unknown names kept as written)."""
    text = text.strip()
    if text in NAMED_COLOURS:
        return NAMED_COLOURS[text]
    match = HEX_COLOUR.fullmatch(text)
    if match is None:
        return text
    digits = match["digits"].upper()
    if len(digits) == SHORT_RGB:
        digits = "F" + digits
    if len(digits) == SHORT_ARGB:
        digits = "".join(d * 2 for d in digits)
    if len(digits) == RGB:
        digits = "FF" + digits
    return "#" + digits if len(digits) == ARGB else text


def walk(node: Node, path: str = "") -> Iterator[tuple[str, Node]]:
    """Every object node below ``node`` with a stable path: tags with their position among same-tag siblings."""
    counts: dict[str, int] = {}
    for child in node.children:
        counts[child.tag] = counts.get(child.tag, 0) + 1
        child_path = f"{path}/{child.tag}[{counts[child.tag]}]"
        if not child.is_property_element:
            yield child_path, child
        yield from walk(child, child_path)


def _all(node: Node, kind: str) -> Iterator[Node]:
    for _, child in walk(node):
        if child.type == kind:
            yield child
