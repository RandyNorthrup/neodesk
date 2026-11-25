"""Write File Explorer's icons as GTK symbolic SVGs: Files' ThemedIcons and Windows 11's caption glyphs (THEME-05/06).

**ThemedIcons.** Files draws its own icons with ``ThemedIcon`` (``src/Files.App.Controls/ThemedIcon/``, MIT): each
``App.ThemedIcons.*`` style in ``Styles/Icons.*.xaml`` gives an ``IconSize`` and up to three drawings of the same
icon, all in XAML's path mini-language (SVG's path syntax; even-odd fill unless the data starts with ``F1``):

- ``OutlineIconData``, drawn in ``ThemedIconBaseBrush`` (the normal state) → ``explorer-<key>-symbolic.svg``;
- ``FilledIconData``, drawn in ``ThemedIconAccentBrush`` (a toggled or selected state) →
  ``explorer-<key>-filled-symbolic.svg``;
- ``Layers``: ``ThemedIconLayer`` paths stacked in order, each in its layer type's brush, with its opacity →
  ``explorer-<key>-layered-symbolic.svg``.

``<key>`` is the style's key without ``App.ThemedIcons.``, dots as dashes, lower case (``App.ThemedIcons.NavBack``
→ ``explorer-navback-symbolic.svg``). GTK recolours a symbolic SVG by class: an unclassed shape takes the
foreground colour and ``success``, ``warning`` and ``error`` shapes the colours ``-gtk-icon-palette`` names. The
four layer types map onto them as :data:`LAYER_CLASSES` says: ``Base`` → the foreground (ThemedIconBaseBrush),
``Accent`` → ``success`` (ThemedIconAccentBrush: the accent), ``Alt`` → ``warning`` (ThemedIconAltBrush, the
darker under-shape), ``AccentContrast`` → ``error`` (ThemedIconAccentContrastBrush, the mark drawn on the accent);
the filled drawing is ``success`` (the accent) as ThemedIcon fills it. File Explorer sets
``-gtk-icon-palette: success var(--ThemedIconAccentBrush), warning var(--ThemedIconAltBrush),
error var(--ThemedIconAccentContrastBrush)``: the accent and contrast brushes are ``fluent.css`` tokens, and the
Alt brush, which the look spec does not reach (only the layer template names it), is written here to
``icons/palette.css`` from ThemedIcon's own dictionaries. Git's icons are not converted: git is dropped
(owner, 2026-11-23).

**Caption buttons.** Windows 11 draws minimise, maximise, restore and close with Segoe Fluent Icons, which only
Windows may use; Fluent UI System Icons (MIT, the same family, decision Q5) has the same glyphs:
``explorer-caption-{minimise,maximise,restore,close}-symbolic.svg``; and the two Segoe glyphs Files' breadcrumb bar
draws, ``explorer-glyph-{chevron,more}-symbolic.svg``.

**Colour pictures.** Files draws the sidebar's sections and Home with pictures of its own
(``Assets/FluentIcons/SidebarSections/*.png``), which no file or notice of Files gives a licence for. Home's is Fluent
UI System Icons' ``home_32_color`` drawn at each size (its 64 px picture differs by 0.4 of 255 on average), and is
taken from there (MIT); Pinned's is ``pin_32_color`` with a grey shaft, and Fluent's own is used instead.
``star_32_color`` is for Favorites, a section Files does not have. The others (a drive, and recoloured shapes) are not
Fluent's and are not used. Copied as they are: ``explorer-section-{home,pinned,favorites}.svg``, full colour, not
symbolic.

Each SVG carries its licence notice and source in a comment. ``icons/index.json`` lists every icon with its source.
The output is deterministic; ``tests/integration/test_files_icons.py`` regenerates it and requires the committed
files to be identical.
Run: .venv/bin/python -m tests.conformance.make_files_icons
"""

import json
import re
import shutil
import xml.etree.ElementTree as ET
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from tests import reference
from tests.conformance import make_files_style

ROOT = Path(__file__).resolve().parents[2]
ICONS = ROOT / "crates" / "neodesk-explorer" / "icons"
ACTIONS = ICONS / "hicolor" / "scalable" / "actions"
INDEX = ICONS / "index.json"
PALETTE = ICONS / "palette.css"
MADE_BY = "tests/conformance/make_files_icons.py"
THEME_RESOURCES = "src/Files.App.Controls/ThemedIcon/ThemedIcon.ThemeResources.xaml"
THEME_CLASSES = {"Default": "fluent-dark", "Light": "fluent-light"}  # WinUI's dark theme is its Default dictionary
ALT_COLOUR = "ThemedIconAltColor"
ALT_BRUSH = "ThemedIconAltBrush"
STYLES = "src/Files.App.Controls/ThemedIcon/Styles"
THEMED_ICON = "src/Files.App.Controls/ThemedIcon/ThemedIcon.xaml"
SKIPPED_FILES = {"Icons.Git.xaml": "git is dropped (owner, 2026-11-23)"}
PREFIX = "App.ThemedIcons."
DEFAULT_STYLE = "DefaultThemedIconStyle"
PRESENTATION = "{http://schemas.microsoft.com/winfx/2006/xaml/presentation}"
XAML = "{http://schemas.microsoft.com/winfx/2006/xaml}"
CONTROLS = "{using:Files.App.Controls}"
NAME = "explorer-{key}{variant}-symbolic.svg"
VARIANTS = {"OutlineIconData": "", "FilledIconData": "-filled"}
VARIANT_CLASS = {"OutlineIconData": None, "FilledIconData": "success"}  # ThemedIcon: base brush, accent brush
LAYER_CLASSES = {"Base": None, "Accent": "success", "Alt": "warning", "AccentContrast": "error"}
DEFAULT_LAYER = "Base"  # ThemedIconLayer.LayerType's default
FULL_OPACITY = "1.0"
FILES_NOTICE = "Copyright (c) Files Community. Licensed under the MIT License."
FLUENT_NOTICE = "Copyright (c) 2020 Microsoft Corporation. Licensed under the MIT License."
CAPTIONS = {
    "minimise": "assets/Subtract/SVG/ic_fluent_subtract_16_regular.svg",
    "maximise": "assets/Square/SVG/ic_fluent_square_16_regular.svg",
    "restore": "assets/Square Multiple/SVG/ic_fluent_square_multiple_16_regular.svg",
    "close": "assets/Dismiss/SVG/ic_fluent_dismiss_16_regular.svg",
}
# Segoe glyphs Files' controls draw beside the caption buttons: the breadcrumb chevron (E76C) and ellipsis (E712), the
# chevrons of a section, a column and a choice (E70D, E70E), and
# the menu commands' that have no ThemedIcon: Refresh (E72C), Folder (E8B7), File (E7C3), Open file location (E8DA),
# Open in Terminal (E756) and Layout (E8A9).
GLYPHS = {
    "chevron": "assets/Chevron Right/SVG/ic_fluent_chevron_right_12_regular.svg",
    "chevrondown": "assets/Chevron Down/SVG/ic_fluent_chevron_down_12_regular.svg",
    "chevronup": "assets/Chevron Up/SVG/ic_fluent_chevron_up_12_regular.svg",
    "more": "assets/More Horizontal/SVG/ic_fluent_more_horizontal_16_regular.svg",
    "refresh": "assets/Arrow Clockwise/SVG/ic_fluent_arrow_clockwise_16_regular.svg",
    "folder": "assets/Folder/SVG/ic_fluent_folder_16_regular.svg",
    "file": "assets/Document/SVG/ic_fluent_document_16_regular.svg",
    "openlocation": "assets/Folder Open/SVG/ic_fluent_folder_open_16_regular.svg",
    "terminal": "assets/Window Console/SVG/ic_fluent_window_console_20_regular.svg",
    "viewall": "assets/Grid/SVG/ic_fluent_grid_16_regular.svg",
}
# The colour pictures of the sidebar's sections.
SECTIONS = {
    "home": "assets/Home/SVG/ic_fluent_home_32_color.svg",
    "pinned": "assets/Pin/SVG/ic_fluent_pin_32_color.svg",
    "favorites": "assets/Star/SVG/ic_fluent_star_32_color.svg",
}
SECTION_NAME = "explorer-section-{role}.svg"
SVG = "http://www.w3.org/2000/svg"
DECLARATIONS = re.compile(rb"<!(DOCTYPE|ENTITY)", re.IGNORECASE)
NONZERO_PREFIX = re.compile(r"^\s*F1\s*")
EVENODD_PREFIX = re.compile(r"^\s*F0\s*")
# SVG path syntax: a command letter, or a number (sign, digits, fraction, exponent); arc flags are single digits
TOKEN = re.compile(r"[MmLlHhVvCcSsQqTtAaZz]|[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
ARGUMENTS = {"M": 2, "L": 2, "H": 1, "V": 1, "C": 6, "S": 4, "Q": 4, "T": 2, "A": 7, "Z": 0}
ARC_FLAGS = (3, 4)  # an arc's large-arc and sweep flags: 0 or 1, possibly written without separators
X_ARGUMENTS = {"M": (0,), "L": (0,), "H": (0,), "C": (0, 2, 4), "S": (0, 2), "Q": (0, 2), "T": (0,), "A": (5,)}
Y_ARGUMENTS = {"M": (1,), "L": (1,), "V": (0,), "C": (1, 3, 5), "S": (1, 3), "Q": (1, 3), "T": (1,), "A": (6,)}


class IconError(ValueError):
    """Files' icon data is not what this converter reads (it stops)."""


# ── SVG path data ───────────────────────────────────────────────────────────────────────────────────────────────────


def _tokens(data: str) -> Iterator[str]:
    at = 0
    for match in TOKEN.finditer(data):
        gap = data[at : match.start()]
        if gap.strip(" ,\t\r\n"):
            msg = f"unexpected {gap.strip()!r} in path data at {at}"
            raise IconError(msg)
        yield match.group(0)
        at = match.end()
    if data[at:].strip(" ,\t\r\n"):
        msg = f"unexpected {data[at:].strip()!r} at the end of path data"
        raise IconError(msg)


def _split_flags(tokens: list[str]) -> list[str]:
    """Arc flags written together with what follows (``a.5.5 0 01.5.5``: flags 0 and 1, then .5) split apart."""
    out: list[str] = []
    command = ""
    count = 0
    pending = list(reversed(tokens))
    while pending:
        token = pending.pop()
        if token.isalpha():
            command, count = token.upper(), 0
            out.append(token)
            continue
        if command == "A" and count % ARGUMENTS["A"] in ARC_FLAGS and len(token) > 1 and token[0] in "01":
            pending.append(token[1:])
            token = token[0]
        out.append(token)
        count += 1
    return out


class _Tracer:
    """Follows a path's current point through its commands, collecting every point they name."""

    def __init__(self) -> None:
        self.points: list[tuple[float, float]] = []
        self.x = self.y = self.start_x = self.start_y = 0.0

    def run(self, command: str, numbers: list[float]) -> None:
        """Apply one command letter and the numbers written after it (repeats included)."""
        name = command.upper()
        size = ARGUMENTS[name]
        if size == 0:
            if numbers:
                msg = f"{command} takes no arguments"
                raise IconError(msg)
            self.x, self.y = self.start_x, self.start_y
            return
        if not numbers or len(numbers) % size:
            msg = f"{command} needs a multiple of {size} numbers, not {len(numbers)}"
            raise IconError(msg)
        relative = command.islower()
        for first in range(0, len(numbers), size):
            moved = name == "M" and first == 0
            self._one(name if moved or name != "M" else "L", numbers[first : first + size], relative=relative)
            if moved:
                self.start_x, self.start_y = self.x, self.y

    def _one(self, name: str, group: list[float], *, relative: bool) -> None:
        base_x, base_y = (self.x, self.y) if relative else (0.0, 0.0)
        xs = [group[i] + base_x for i in X_ARGUMENTS.get(name, ())] or [self.x]  # V keeps x
        ys = [group[i] + base_y for i in Y_ARGUMENTS.get(name, ())] or [self.y]  # H keeps y
        self.points.extend(zip(xs, ys, strict=True))
        self.x, self.y = xs[-1], ys[-1]


def path_points(data: str) -> list[tuple[float, float]]:
    """Every point a path's commands reach (end points and control points), in absolute coordinates.

    Raises IconError when the data is not valid SVG path syntax: an unknown character, a command with the wrong
    number of arguments, or numbers before the first move.
    """
    tokens = _split_flags(list(_tokens(NONZERO_PREFIX.sub("", EVENODD_PREFIX.sub("", data)))))
    if tokens and tokens[0].upper() != "M":
        msg = "path data must start with a move"
        raise IconError(msg)
    tracer = _Tracer()
    command = ""
    numbers: list[float] = []
    for token in tokens:
        if token.isalpha():
            if command:
                tracer.run(command, numbers)
            command, numbers = token, []
        else:
            numbers.append(float(token))
    if command:
        tracer.run(command, numbers)
    return tracer.points


# ── Files' XAML ─────────────────────────────────────────────────────────────────────────────────────────────────────


def _parse(data: bytes) -> ET.Element:
    if DECLARATIONS.search(data):
        msg = "XAML with a DTD or entity declaration is refused"
        raise IconError(msg)
    return ET.fromstring(data)  # noqa: S314 - pinned upstream data, declarations refused above


def _setters(style: ET.Element) -> dict[str, ET.Element]:
    return {s.get("Property", ""): s for s in style.findall(f"{PRESENTATION}Setter")}


@dataclass(frozen=True)
class Layer:
    """One ThemedIconLayer."""

    kind: str
    data: str
    opacity: str


@dataclass(frozen=True)
class ThemedIcon:
    """One App.ThemedIcons style."""

    key: str
    source: str
    size: str
    drawings: dict[str, str]  # OutlineIconData / FilledIconData → path data (empty ones left out)
    layers: tuple[Layer, ...]

    @property
    def name(self) -> str:
        """The key as icon file names use it."""
        return self.key.removeprefix(PREFIX).replace(".", "-").lower()


def default_size(files: Path) -> str:
    """DefaultThemedIconStyle's IconSize (ThemedIcon.xaml), which every icon style is based on."""
    root = _parse((files / THEMED_ICON).read_bytes())
    for style in root.iter(f"{PRESENTATION}Style"):
        if style.get(f"{XAML}Key") == DEFAULT_STYLE:
            size = _setters(style).get("IconSize")
            if size is not None and size.get("Value"):
                return str(size.get("Value"))
    msg = f"{THEMED_ICON} has no {DEFAULT_STYLE} IconSize"
    raise IconError(msg)


def themed_icons(files: Path) -> list[ThemedIcon]:
    """Every App.ThemedIcons style of Files' icon dictionaries (Git's left out), in file and document order."""
    size_default = default_size(files)
    found: list[ThemedIcon] = []
    for path in sorted((files / STYLES).glob("Icons.*.xaml")):
        if path.name in SKIPPED_FILES:
            continue
        source = f"{STYLES}/{path.name}"
        for style in _parse(path.read_bytes()).iter(f"{PRESENTATION}Style"):
            key = style.get(f"{XAML}Key", "")
            if not key.startswith(PREFIX):
                continue
            setters = _setters(style)
            size_setter = setters.get("IconSize")
            size = size_setter.get("Value", size_default) if size_setter is not None else size_default
            drawings = {p: setters[p].get("Value", "") for p in VARIANTS if p in setters}
            layers = tuple(
                Layer(
                    layer.get("LayerType", DEFAULT_LAYER),
                    layer.get("PathData", ""),
                    layer.get("Opacity", FULL_OPACITY),
                )
                for layer in style.iter(f"{CONTROLS}ThemedIconLayer")
                if layer.get("PathData")
            )
            found.append(ThemedIcon(key, source, size, {p: d for p, d in drawings.items() if d.strip()}, layers))
    return found


# ── SVG output ──────────────────────────────────────────────────────────────────────────────────────────────────────


def _fill_rule(data: str) -> str:
    return "nonzero" if NONZERO_PREFIX.match(data) else "evenodd"  # XAML's mini-language: even-odd unless F1


def _clean(data: str) -> str:
    return " ".join(NONZERO_PREFIX.sub("", EVENODD_PREFIX.sub("", data)).split())


def _attribute(text: str) -> str:
    return text.replace("&", "&amp;").replace('"', "&quot;").replace("<", "&lt;")


def _comment(text: str) -> str:
    return text.replace("--", "- -")


def path_element(data: str, css_class: str | None, opacity: str = FULL_OPACITY, *, xaml: bool = True) -> str:
    """One filled path of the icon, with its class and opacity (``xaml``: XAML's fill rule, else SVG's nonzero)."""
    path_points(data)  # refuses data that is not path syntax
    rule = _fill_rule(data) if xaml else "nonzero"
    attributes = [f'd="{_attribute(_clean(data))}"', f'fill-rule="{rule}"']
    if css_class is not None:
        attributes.append(f'class="{css_class}"')
    if float(opacity) != 1.0:
        attributes.append(f'opacity="{opacity}"')
    return f"  <path {' '.join(attributes)}/>"


def svg(size: str, notice: str, origin: str, paths: list[str]) -> str:
    """A symbolic SVG of ``size`` by ``size`` with its notice and origin."""
    return "\n".join(
        [
            '<?xml version="1.0" encoding="UTF-8"?>',
            f"<!-- {_comment(notice)} -->",
            f"<!-- {_comment(origin)} -->",
            f'<svg xmlns="{SVG}" width="{size}" height="{size}" viewBox="0 0 {size} {size}">',
            *paths,
            "</svg>",
            "",
        ]
    )


def themed_icon_files(icon: ThemedIcon) -> dict[str, tuple[str, dict[str, str]]]:
    """The SVG files for one ThemedIcon: file name → (text, index entry)."""
    files: dict[str, tuple[str, dict[str, str]]] = {}
    origin = f"Converted by {MADE_BY} from files-community/Files {reference.FILES.short}: {icon.source}, {icon.key}"
    for prop, data in sorted(icon.drawings.items(), key=lambda item: VARIANTS[item[0]]):
        name = NAME.format(key=icon.name, variant=VARIANTS[prop])
        text = svg(icon.size, FILES_NOTICE, f"{origin} ({prop})", [path_element(data, VARIANT_CLASS[prop])])
        files[name] = (text, {"key": icon.key, "source": icon.source, "drawing": prop, "size": icon.size})
    if icon.layers:
        name = NAME.format(key=icon.name, variant="-layered")
        if any(layer.kind not in LAYER_CLASSES for layer in icon.layers):
            msg = f"{icon.key}: unknown layer type in {[layer.kind for layer in icon.layers]}"
            raise IconError(msg)
        paths = [path_element(layer.data, LAYER_CLASSES[layer.kind], layer.opacity) for layer in icon.layers]
        text = svg(icon.size, FILES_NOTICE, f"{origin} (Layers)", paths)
        files[name] = (text, {"key": icon.key, "source": icon.source, "drawing": "Layers", "size": icon.size})
    return files


def caption_files(fluent: Path) -> dict[str, tuple[str, dict[str, str]]]:
    """Windows 11's caption glyphs from Fluent UI System Icons, as symbolic SVGs."""
    files: dict[str, tuple[str, dict[str, str]]] = {}
    roles = [("caption", role, source) for role, source in CAPTIONS.items()]
    roles += [("glyph", role, source) for role, source in GLYPHS.items()]
    for kind, role, source in roles:
        root = _parse((fluent / source).read_bytes())
        size = root.get("width", "")
        if not size or root.get("height") != size or root.get("viewBox") != f"0 0 {size} {size}":
            msg = f"{source}: not a square icon"
            raise IconError(msg)
        paths = [path_element(p.get("d", ""), None, xaml=False) for p in root.iter(f"{{{SVG}}}path")]
        origin = f"Converted by {MADE_BY} from microsoft/fluentui-system-icons {reference.FLUENT_ICONS.short}: {source}"
        name = NAME.format(key=f"{kind}-{role}", variant="")
        files[name] = (svg(size, FLUENT_NOTICE, origin, paths), {"source": source, "role": role, "size": size})
    return files


def section_files(fluent: Path) -> dict[str, tuple[str, dict[str, str]]]:
    """The sidebar sections' colour pictures from Fluent UI System Icons, as they are, with their notice."""
    files: dict[str, tuple[str, dict[str, str]]] = {}
    for role, source in SECTIONS.items():
        data = (fluent / source).read_bytes()
        size = _parse(data).get("width", "")
        origin = f"Copied by {MADE_BY} from microsoft/fluentui-system-icons {reference.FLUENT_ICONS.short}: {source}"
        notices = f"<!-- {_comment(FLUENT_NOTICE)} -->\n<!-- {_comment(origin)} -->\n"
        text = '<?xml version="1.0" encoding="UTF-8"?>\n' + notices + data.decode("utf-8").strip() + "\n"
        files[SECTION_NAME.format(role=role)] = (text, {"source": source, "role": role, "size": size})
    return files


def build(files: Path, fluent: Path) -> dict[str, tuple[str, dict[str, str]]]:
    """Every icon file: name → (SVG text, index entry); refuses two icons with one name."""
    made: dict[str, tuple[str, dict[str, str]]] = {}
    drawn = (themed_icon_files(icon) for icon in themed_icons(files))
    for produced in (*drawn, caption_files(fluent), section_files(fluent)):
        for name, entry in produced.items():
            if name in made:
                msg = f"two icons are named {name}"
                raise IconError(msg)
            made[name] = entry
    return made


def render_index(made: dict[str, tuple[str, dict[str, str]]]) -> str:
    """The icon index: each file's source, and the class mapping."""
    index = {
        "about": {
            "made_by": MADE_BY,
            "folder": "hicolor/scalable/actions",
            "layer_classes": {k: v or "foreground" for k, v in LAYER_CLASSES.items()},
            "drawing_classes": {k: v or "foreground" for k, v in VARIANT_CLASS.items()},
            "skipped": SKIPPED_FILES,
            "upstreams": {
                reference.FILES.repository: reference.FILES.revision,
                reference.FLUENT_ICONS.repository: reference.FLUENT_ICONS.revision,
            },
        },
        "icons": {name: entry for name, (_, entry) in sorted(made.items())},
    }
    return json.dumps(index, indent=1, sort_keys=True) + "\n"


def alt_palette(files: Path) -> str:
    """The Alt layers' colour per theme, from ThemedIcon's own dictionaries, as ``--ThemedIconAltBrush``.

    The look spec has the other layer brushes (``fluent.css``), but not this one: no surface's XAML names it, only
    the layer template. Its value is copied from ``ThemedIcon.ThemeResources.xaml`` (Default: dark, Light: light).
    """
    root = _parse((files / THEME_RESOURCES).read_bytes())
    colours: dict[str, str] = {}
    for dictionary in root.iter(f"{PRESENTATION}ResourceDictionary"):
        theme = THEME_CLASSES.get(dictionary.get(f"{XAML}Key", ""))
        for colour in dictionary.findall(f"{PRESENTATION}Color"):
            if theme is not None and colour.get(f"{XAML}Key") == ALT_COLOUR and colour.text:
                colours[theme] = make_files_style.colour(colour.text.strip())
    if sorted(colours) != sorted(THEME_CLASSES.values()):
        msg = f"{THEME_RESOURCES} has no {ALT_COLOUR} for {sorted(set(THEME_CLASSES.values()) - set(colours))}"
        raise IconError(msg)
    lines = [f"/* generated by {MADE_BY} from Files' {THEME_RESOURCES} ({ALT_COLOUR}); do not edit */"]
    lines += [f".{theme} {{\n  --{ALT_BRUSH}: {colours[theme]};\n}}" for theme in sorted(colours)]
    return "\n".join(lines) + "\n"


def write(made: dict[str, tuple[str, dict[str, str]]], palette: str) -> None:
    """Replace the icon folder's contents with ``made``, its index and the Alt layers' palette."""
    shutil.rmtree(ACTIONS, ignore_errors=True)
    ACTIONS.mkdir(parents=True)
    for name, (text, _) in sorted(made.items()):
        (ACTIONS / name).write_text(text, encoding="utf-8")
    INDEX.write_text(render_index(made), encoding="utf-8")
    PALETTE.write_text(palette, encoding="utf-8")


def main() -> None:
    """Fetch the pinned sources if needed and write the icons."""
    files = reference.ensure(reference.FILES)
    write(build(files, reference.ensure(reference.FLUENT_ICONS)), alt_palette(files))


if __name__ == "__main__":
    main()
