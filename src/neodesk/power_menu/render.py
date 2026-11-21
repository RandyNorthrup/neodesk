"""The power menu's pixels, drawn as fuzzel 1.15 draws its dmenu window (render.c), pixman call for pixman call.

The owner's menu is ``fuzzel --dmenu --prompt "Power  " --lines 6 --width 18 --font sans:size=13 --no-icons`` with
the rose gold colours below, a 2 px border with 14 px corners and 8 px selection corners, and fuzzel's defaults for
the rest (40 px side padding, 8 px top and bottom padding, rows as tall as the font). Every length is in buffer pixels
(logical pixels times the output scale), as fuzzel computes them.

The window: a rounded rectangle drawn at twice the size and sampled down bilinearly (fuzzel's antialiasing), the
border colour first and the background inset by the border width. Then the prompt row (the prompt in the prompt
colour, the typed text in the input colour, a bar cursor as wide as the font's underline and as tall as the font),
then one row per entry on the current page: the selected row gets a rounded selection behind it, the characters the
search matched take the match colour, and a title too long for the row ends in an ellipsis.
"""

import math
import struct
from dataclasses import dataclass

from neodesk.bar import theming
from neodesk.power_menu import native
from neodesk.power_menu.font import Font, Glyph
from neodesk.power_menu.model import LINES, Menu
from neodesk.theme import model

FONT_FAMILY = "sans"
FONT_POINTS = 13.0
CHARS = 18
WIDTH_CHAR = "o"  # fuzzel measures --width in advances of this character
ELLIPSIS = "…"
PAD_X, PAD_Y, PAD_INNER = 40, 8, 0
BORDER_WIDTH, BORDER_RADIUS, SELECTION_RADIUS = 2, 14, 8
MSAA = 2  # fuzzel draws rounded rectangles at twice the size
SEL_MARGIN_DIVISOR = 3  # the selection reaches a third of the side padding beyond the text
BASE_DPI = 96.0
MM_PER_INCH = 25.4
CHANNEL_MAX = 255
COLOR_MAX = 0xFFFF


@dataclass(frozen=True)
class Rgba:
    """A colour as fuzzel parses ``rrggbbaa``."""

    hex: int

    def pixman(self) -> native.PixmanColor:
        """Fuzzel's ``rgba2pixman`` (no gamma-correct blending): 16-bit channels, premultiplied by integer math."""
        channels = [((self.hex >> shift) & CHANNEL_MAX) / CHANNEL_MAX for shift in (24, 16, 8, 0)]
        red, green, blue, alpha = (int(c * COLOR_MAX + 0.5) for c in channels)
        return native.PixmanColor(
            red * alpha // COLOR_MAX, green * alpha // COLOR_MAX, blue * alpha // COLOR_MAX, alpha
        )


@dataclass(frozen=True)
class Colors:
    """The colours ~/.local/bin/power-menu passed to fuzzel."""

    background: Rgba = Rgba(0x0D0809F2)
    text: Rgba = Rgba(0xE0BFB8FF)
    prompt: Rgba = Rgba(0xB76E79FF)
    input: Rgba = Rgba(0xE0BFB8FF)
    match: Rgba = Rgba(0xB76E79FF)
    selection: Rgba = Rgba(0x2B1A1EFF)
    selection_text: Rgba = Rgba(0xFFFFFFFF)
    selection_match: Rgba = Rgba(0xB76E79FF)
    border: Rgba = Rgba(0xB76E79FF)


def themed(theme: model.Theme) -> Colors:
    """The script's colours in ``theme`` (Rose Gold: exactly the script's); alpha is kept."""

    def moved(rgba: Rgba) -> Rgba:
        r, g, b = theming.colour(((rgba.hex >> 24) & 0xFF, (rgba.hex >> 16) & 0xFF, (rgba.hex >> 8) & 0xFF), theme)
        return Rgba((r << 24) | (g << 16) | (b << 8) | (rgba.hex & 0xFF))

    base = Colors()
    return Colors(**{name: moved(getattr(base, name)) for name in base.__dataclass_fields__})


def f32(value: float) -> float:
    """``value`` rounded to single precision (fuzzel's scale is a float)."""
    result: float = struct.unpack("f", struct.pack("f", value))[0]
    return result


def roundf(value: float) -> int:
    """C ``roundf``: halves away from zero."""
    rounded = int(abs(value) + 0.5)
    return rounded if value >= 0 else -rounded


@dataclass(frozen=True)
class Output:
    """What fuzzel reads from an output to size its font: the integer scale and the physical size."""

    scale: int
    width_px: int
    height_px: int
    width_mm: int
    height_mm: int

    def dpi(self) -> float | None:
        """The output's physical DPI (fuzzel's ``mon->dpi``), None when it reports no physical size."""
        if not self.width_mm or not self.height_mm:
            return None
        inches = math.hypot(self.width_mm, self.height_mm) / MM_PER_INCH
        return math.hypot(self.width_px, self.height_px) / inches


def font_size(outputs: list[Output], scale: float) -> tuple[float, float]:
    """The point size and DPI fuzzel asks fcft for (``dpi-aware=auto``).

    With any output scaled above 1 the font is sized by the scale at 96 dpi; with none it is sized by the first
    output's physical DPI (96 when it reports no size). A surface scaled above 1 is on such an output, whatever the
    output list says at that moment.
    """
    if scale > 1 or any(o.scale > 1 for o in outputs) or not outputs:
        return FONT_POINTS * scale, BASE_DPI
    dpi = outputs[0].dpi()
    return FONT_POINTS, dpi if dpi is not None else BASE_DPI


def rounded_rectangle_region(x: int, y: int, width: int, height: int, radius: int) -> list[tuple[int, int, int, int]]:
    """Fuzzel's ``rounded_rectangle_region``: one box per corner row plus the middle, as (x1, y1, x2, y2)."""
    boxes = [(0, 0, 0, 0)] * (2 * radius + 1)
    for i in range(radius + 1):
        curve = int((radius * radius - (radius - i) ** 2) ** 0.5)
        boxes[i] = (x + radius - curve, y + i, x + width - radius + curve, y + i + 1)
        boxes[radius + i] = (x + radius - curve, y + height - i, x + width - radius + curve, y + height - i + 1)
    boxes[2 * radius] = (x, y + radius, x + width, y + height + 1 - radius)
    return boxes


def rounded_rectangle(
    dest: native.Image, colors: tuple[Rgba, Rgba], radius: int, border: int, box: tuple[int, int, int, int]
) -> None:
    """Fuzzel's ``render_rounded_rectangle`` (radius above 0): ``colors`` are (background, border)."""
    x, y, width, height = box
    border_scaled, radius_scaled = border * MSAA, radius * MSAA
    inner_radius = int(radius_scaled * (1.0 - f32(f32(border_scaled) / f32(radius_scaled))))
    big = native.Image(native.PIXMAN_A8R8G8B8, width * MSAA, height * MSAA)
    try:
        native.fill_boxes(
            native.PIXMAN_OP_SRC,
            big,
            colors[1].pixman(),
            rounded_rectangle_region(0, 0, width * MSAA, height * MSAA, radius_scaled),
        )
        native.fill_boxes(
            native.PIXMAN_OP_SRC,
            big,
            colors[0].pixman(),
            rounded_rectangle_region(
                border_scaled,
                border_scaled,
                width * MSAA - 2 * border_scaled,
                height * MSAA - 2 * border_scaled,
                inner_radius,
            ),
        )
        big.scale_down(MSAA)
        native.composite(native.PIXMAN_OP_SRC, big, None, dest, (x, y, width, height))
    finally:
        big.close()


class Renderer:
    """Draws a Menu at one output scale; keeps fuzzel's per-window state (the input's scroll offset)."""

    def __init__(self, scale: float, font: tuple[float, float], colors: Colors | None = None) -> None:
        """Load the font (points, dpi; see ``font_size``) and work out the window's size at ``scale``."""
        self.scale, self.colors = scale, colors or Colors()
        self.font = Font(FONT_FAMILY, *font)
        metrics = self.font.metrics
        scale32 = f32(scale)
        self.x_margin, self.y_margin = int(f32(PAD_X * scale32)), int(f32(PAD_Y * scale32))
        self.inner_pad = int(f32(PAD_INNER * scale32))
        self.border = int(f32(BORDER_WIDTH * scale32))
        self.border_radius = int(f32(BORDER_RADIUS * scale32))
        self.selection_radius = int(f32(SELECTION_RADIUS * scale32))
        self.row_height = max(metrics.height, metrics.ascent + metrics.descent)
        o = self.font.char(ord(WIDTH_CHAR))
        advance = o.advance if o is not None else metrics.max_advance
        height = 2 * (self.border + self.y_margin) + self.row_height + self.inner_pad + LINES * self.row_height
        width = 2 * (self.border + self.x_margin) + max(advance, 0) * CHARS
        self.width = roundf(f32(roundf(f32(width / scale32)) * scale32))
        self.height = roundf(f32(roundf(f32(height / scale32)) * scale32))
        self.input_offset = 0
        self._selection: native.Image | None = None

    @property
    def logical_size(self) -> tuple[int, int]:
        """The layer surface's size in logical pixels."""
        return roundf(f32(self.width / f32(self.scale))), roundf(f32(self.height / f32(self.scale)))

    @property
    def baseline(self) -> int:
        """The baseline's distance from a row's top."""
        return self.row_height - self.font.metrics.descent

    @property
    def row_x(self) -> int:
        """Where a row's background starts: a third of the side padding left of the text."""
        return self.border + self.x_margin - self.x_margin // SEL_MARGIN_DIVISOR

    @property
    def first_row_y(self) -> int:
        """The top of the first entry row."""
        return self.border + self.y_margin + self.row_height + self.inner_pad

    def row_at(self, x: int, y: int, count: int) -> int | None:
        """Fuzzel's ``render_get_row_num``: the entry row under buffer pixel (x, y), None outside the rows."""
        last = self.first_row_y + count * self.row_height
        if self.first_row_y <= y < last and self.row_x <= x < self.width - self.row_x:
            return (y - self.first_row_y) // self.row_height
        return None

    def render(self, menu: Menu) -> native.Image:
        """The window for ``menu`` as fuzzel draws one frame (background, prompt, entries)."""
        image = native.Image(native.PIXMAN_A8R8G8B8, self.width, self.height)
        radius = min(self.border_radius, max(self.x_margin, self.y_margin))
        rounded_rectangle(
            image, (self.colors.background, self.colors.border), radius, self.border, (0, 0, self.width, self.height)
        )
        self._prompt(image, menu)
        self._entries(image, menu)
        return image

    def _glyph(self, image: native.Image, glyph: Glyph, at: tuple[int, int], color: Rgba) -> None:
        if glyph.mask is None:
            return
        solid = native.Image.solid(color.pixman())
        try:
            box = (at[0] + glyph.x, at[1] - glyph.y, glyph.width, glyph.height)
            native.composite(native.PIXMAN_OP_OVER, solid, glyph.mask, image, box)
        finally:
            solid.close()

    def _cursor(self, image: native.Image, x: int, baseline: int) -> None:
        metrics = self.font.metrics
        height = min(metrics.ascent + metrics.descent, self.row_height)
        rect = (x, baseline + metrics.descent - height, metrics.underline_thickness, height)
        native.fill_rectangle(native.PIXMAN_OP_SRC, image, self.colors.input.pixman(), rect)

    def _prompt(self, image: native.Image, menu: Menu) -> None:
        text = [ord(c) for c in menu.text]
        glyphs = [self.font.char(c) for c in text]
        kerning = [0 if i == 0 else self.font.kerning(text[i - 1], text[i]) for i in range(len(text))]
        top = self.border + self.y_margin
        x, y = self.border + self.x_margin, top + self.baseline
        native.fill_rectangle(
            native.PIXMAN_OP_SRC,
            image,
            self.colors.background.pixman(),
            (self.row_x, top, self.width - 2 * self.row_x, self.row_height),
        )
        max_x = self.width - self.border - self.x_margin
        for shaped in self.font.run(menu.prompt):
            if x + max(shaped.x + shaped.width, shaped.advance) > max_x:
                return
            self._glyph(image, shaped, (x, y), self.colors.prompt)
            x += shaped.advance
        self._scroll_input(menu.cursor, (text, glyphs, kerning), (x, max_x))
        if menu.cursor == self.input_offset:
            self._cursor(image, x, y)
        previous = 0
        for i in range(self.input_offset, len(glyphs)):
            glyph = glyphs[i]
            if glyph is None:
                previous = 0
                continue
            x += self.font.kerning(previous, text[i]) if previous else 0
            if x + max(glyph.x + glyph.width, glyph.advance) > max_x:
                return
            self._glyph(image, glyph, (x, y), self.colors.input)
            x += glyph.advance
            if menu.cursor > 0 and menu.cursor - 1 == i:
                self._cursor(image, x, y)
            previous = text[i]

    def _scroll_input(
        self, cursor: int, typed: tuple[list[int], list[Glyph | None], list[int]], span: tuple[int, int]
    ) -> None:
        """Fuzzel's ``adjust_input_glyph_offset``: keep the cursor's part of a long search visible."""
        text, glyphs, kerning = typed
        start_x, max_x = span
        count = len(glyphs)
        if cursor == 0:
            self.input_offset = 0
        if count:
            self.input_offset = min(self.input_offset, count - 1)
        if cursor - 1 in range(self.input_offset):
            self.input_offset = cursor
        position = start_x
        for i in range(self.input_offset, count):
            glyph = glyphs[i]
            if glyph is None:
                continue
            needed_px = max(glyph.x + glyph.width, glyph.advance)
            if cursor == i + 1 and position + kerning[i] + needed_px > max_x:
                needed = position + kerning[i] + needed_px - max_x
                while needed > 0 and self.input_offset + 1 < count:
                    first = glyphs[self.input_offset]
                    if first is None:
                        break
                    pair = text[self.input_offset], text[self.input_offset + 1]
                    gained = self.font.kerning(*pair) + first.advance
                    needed -= gained
                    position -= gained
                    self.input_offset += 1
            position += kerning[i] + glyph.advance
        self._pull_in(glyphs, kerning, (start_x, max_x), position)

    def _pull_in(self, glyphs: list[Glyph | None], kerning: list[int], span: tuple[int, int], position: int) -> None:
        start_x, max_x = span
        count = len(glyphs)
        while self.input_offset > 0 and max_x > position:
            total = start_x
            for i in range(self.input_offset, count):
                glyph = glyphs[i]
                if glyph is None:
                    continue
                width = max(glyph.width, glyph.advance)
                if total + kerning[i] + width > max_x:
                    break
                total += kerning[i] + (width if i + 1 == count else glyph.advance)
            before = glyphs[self.input_offset - 1]
            if before is None:
                return
            kern = kerning[self.input_offset]
            if kern + max(before.x + before.width, before.advance) > max_x - total:
                return
            self.input_offset -= 1
            position += kern + before.advance

    def _entries(self, image: native.Image, menu: Menu) -> None:
        page, selected = menu.page(LINES)
        background = self.colors.background.pixman()
        width = self.width - 2 * self.row_x
        empty_rows = LINES - len(page)
        native.fill_rectangle(
            native.PIXMAN_OP_SRC,
            image,
            background,
            (self.row_x, self.first_row_y + len(page) * self.row_height, width, empty_rows * self.row_height),
        )
        ellipsis = self.font.char(ord(ELLIPSIS))
        max_x = self.width - self.border - self.x_margin - (ellipsis.width if ellipsis is not None else 0)
        for row, match in enumerate(page):
            top = self.first_row_y + row * self.row_height
            native.fill_rectangle(native.PIXMAN_OP_SRC, image, background, (self.row_x, top, width, self.row_height))
            chosen = row == selected
            if chosen:
                native.composite(
                    native.PIXMAN_OP_OVER,
                    self._selection_image(),
                    None,
                    image,
                    (self.row_x, top, width, self.row_height),
                )
            text, highlight = (
                (self.colors.selection_text, self.colors.selection_match)
                if chosen
                else (self.colors.text, self.colors.match)
            )
            x, y = self.border + self.x_margin, top + self.baseline
            for glyph in self.font.run(match.entry.title):
                if x + glyph.advance > max_x:
                    if ellipsis is not None:
                        self._glyph(image, ellipsis, (x, y), text)
                    break
                matched = any(start <= glyph.cluster < start + length for start, length in match.spans)
                self._glyph(image, glyph, (x, y), highlight if matched else text)
                x += glyph.advance

    def _selection_image(self) -> native.Image:
        if self._selection is None:
            width, height = self.width - 2 * self.row_x, self.row_height
            radius = min(self.selection_radius, height // 2, self.x_margin)
            self._selection = native.Image(native.PIXMAN_A8R8G8B8, width, height)
            selection = self.colors.selection
            rounded_rectangle(self._selection, (selection, selection), radius, 0, (0, 0, width, height))
        return self._selection
