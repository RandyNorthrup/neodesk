"""Fonts as fcft, fuzzel's font library (3.3), finds, measures and rasterises them.

A font is fontconfig's sorted list for a name: the first entry is the primary face, the rest are fallbacks for code
points it lacks. Each face is opened at fontconfig's pixel size with ``FT_Set_Char_Size`` at 72 dpi (so fractional
pixel sizes stay fractional), and glyphs are loaded with the load flags fontconfig's hinting, hint style, antialias,
autohint and embedded-bitmap settings select, then rendered in grey (fuzzel's colours are translucent, so it never
asks for subpixel rendering). Metrics are FreeType's size metrics rounded up; the underline (the text cursor's width)
comes from the face's underline thickness.

Two ways to place text, as fuzzel uses them: single characters with FreeType's hinted advances and kern-table
kerning (the typed text), and shaped runs from HarfBuzz's FreeType font (the prompt and the entries), whose advances
and offsets are truncated to whole pixels as fcft stores them in ints.

Not recreated: colour (emoji) fonts. fcft scales their bitmaps and prefers them for emoji; here they are never used as
fallbacks, so an emoji typed into the menu's search is drawn from the next text font that has it, or not at all.
"""

import ctypes
import math
from dataclasses import dataclass

from neodesk.power_menu import native

SIZE_DECIMALS = 2  # fuzzel formats the scaled point size with "%.2f"
F26DOT6 = 64.0
FIXED_16_16 = 65536.0
MATRIX_ONE = 0x10000


class FontError(RuntimeError):
    """No usable font, or FreeType could not load one of its glyphs."""


@dataclass(frozen=True)
class Glyph:
    """A rasterised glyph: its alpha mask, where it sits against the pen position, and how far it moves the pen."""

    mask: native.Image | None  # None for a glyph with no pixels (a space)
    x: int  # left edge relative to the pen
    y: int  # top edge above the baseline
    width: int
    height: int
    advance: int
    cluster: int = 0  # index of the character it came from (shaped runs)


@dataclass(frozen=True)
class Metrics:
    """A font's whole-pixel metrics, as fcft rounds them."""

    height: int
    ascent: int
    descent: int
    max_advance: int
    underline_position: int
    underline_thickness: int


def _c_round(value: float) -> int:
    """C's ``round``: halves away from zero."""
    return int(math.copysign(math.floor(abs(value) + 0.5), value))


def _load_flags(pattern: native.Pattern) -> tuple[int, int, bool]:
    """Fcft's FreeType load flags and grey render mode for ``pattern``, and whether it antialiases."""
    antialias = pattern.boolean("antialias") is not False
    hinting = pattern.boolean("hinting") is not False
    hintstyle = pattern.integer("hintstyle")
    hintstyle = native.FC_HINT_SLIGHT if hintstyle is None else hintstyle
    flags, target = native.FT_LOAD_DEFAULT, native.ft_load_target(native.FT_RENDER_MODE_NORMAL)
    if not antialias:
        if not hinting or hintstyle == native.FC_HINT_NONE:
            flags |= native.FT_LOAD_NO_HINTING
        else:
            target = native.ft_load_target(native.FT_RENDER_MODE_MONO)
        flags |= native.FT_LOAD_MONOCHROME
    elif not hinting or hintstyle == native.FC_HINT_NONE:
        flags |= native.FT_LOAD_NO_HINTING
    elif hintstyle == native.FC_HINT_SLIGHT:
        target = native.ft_load_target(native.FT_RENDER_MODE_LIGHT)
    elif hintstyle != native.FC_HINT_MEDIUM:  # full hinting targets the subpixel layout fontconfig names
        rgba = pattern.integer("rgba")
        if rgba in {native.FC_RGBA_RGB, native.FC_RGBA_BGR}:
            target = native.ft_load_target(native.FT_RENDER_MODE_LCD)
        elif rgba in {native.FC_RGBA_VRGB, native.FC_RGBA_VBGR}:
            target = native.ft_load_target(native.FT_RENDER_MODE_LCD_V)
    outline = pattern.boolean("outline") is not False
    if pattern.boolean("embeddedbitmap") is False and outline:
        flags |= native.FT_LOAD_NO_BITMAP
    if pattern.boolean("autohint") is True:
        flags |= native.FT_LOAD_FORCE_AUTOHINT
    render = native.FT_RENDER_MODE_NORMAL if antialias else native.FT_RENDER_MODE_MONO
    return target | flags | native.FT_LOAD_COLOR, render, antialias


class Face:
    """One FreeType face of a font, opened as fcft's ``instantiate_pattern`` opens it."""

    def __init__(self, pattern: native.Pattern) -> None:
        """Open the face ``pattern`` (a render-prepared fontconfig match) names."""
        path, pixel_size = pattern.string("file"), pattern.double("pixelsize")
        if path is None or pixel_size is None:
            msg = "fontconfig's match has no file or pixel size"
            raise FontError(msg)
        self.pattern = pattern
        try:
            self.face = native.ft_new_face(path, pattern.integer("index") or 0)
            native.ft_check(
                native.FT_Set_Char_Size(self.face, int(pixel_size * F26DOT6), 0, native.TT_DPI, native.TT_DPI),
                f"size {path}",
            )
        except native.NativeError as err:
            raise FontError(str(err)) from err
        self.load_flags, self.render_mode, _antialias = _load_flags(pattern)
        self.embolden = pattern.boolean("embolden") is True
        matrix = pattern.matrix("matrix")
        if matrix is not None:
            xx, xy, yx, yy = (int(v * MATRIX_ONE) for v in matrix)
            native.FT_Set_Transform(self.face, ctypes.byref(native.FtMatrix(xx, xy, yx, yy)), None)
        self.features = pattern.strings("fontfeatures")
        self._glyphs: dict[int, Glyph] = {}
        self.hb_font = int(native.hb_ft_font_create_referenced(self.face) or 0)
        self.hb_buffer = int(native.hb_buffer_create() or 0)
        if not self.hb_font or not self.hb_buffer:
            msg = f"HarfBuzz could not open {path}"
            raise FontError(msg)

    def metrics(self) -> Metrics:
        """Fcft's metrics for this face."""
        face = self.face.contents
        size = face.size.contents.metrics
        y_scale = size.y_scale / FIXED_16_16
        descent = size.descender / F26DOT6
        position = face.underline_position * y_scale / F26DOT6
        thickness = face.underline_thickness * y_scale / F26DOT6
        if position == 0.0:  # no underline in the font: fcft's estimate
            thickness = abs(descent / 5.0)
            position = -2 * thickness
        return Metrics(
            height=math.ceil(size.height / F26DOT6),
            ascent=math.ceil(size.ascender / F26DOT6),
            descent=math.ceil(-descent),
            max_advance=math.ceil(size.max_advance / F26DOT6),
            underline_position=math.trunc(position + thickness / 2.0),
            underline_thickness=_c_round(max(1.0, thickness)),
        )

    def char_index(self, codepoint: int) -> int:
        """FreeType's glyph index for ``codepoint`` (0: none), through HarfBuzz when the font has features."""
        if self.features:
            text = native.utf32(chr(codepoint))
            shaped = native.hb_shape_run(self.hb_font, self.hb_buffer, text, (0, 1), self.features)
            if len(shaped) == 1:
                return shaped[0].index
        return int(native.FT_Get_Char_Index(self.face, codepoint))

    def glyph(self, index: int) -> Glyph:
        """Load and render glyph ``index`` as fcft's ``glyph_for_index`` does (once; fcft caches them too)."""
        if index not in self._glyphs:
            self._glyphs[index] = self._render(index)
        return self._glyphs[index]

    def _render(self, index: int) -> Glyph:
        try:
            native.ft_check(native.FT_Load_Glyph(self.face, index, self.load_flags), f"load glyph {index}")
            slot = self.face.contents.glyph
            if self.embolden:
                native.FT_GlyphSlot_Embolden(slot)
            if slot.contents.format != native.FT_GLYPH_FORMAT_BITMAP:
                native.ft_check(native.FT_Render_Glyph(slot, self.render_mode), f"render glyph {index}")
        except native.NativeError as err:
            raise FontError(str(err)) from err
        found = slot.contents
        bitmap = found.bitmap
        width, rows = int(bitmap.width), int(bitmap.rows)
        mask = _mask(bitmap) if width and rows else None
        return Glyph(mask, int(found.bitmap_left), int(found.bitmap_top), width, rows, int(found.advance.x / F26DOT6))


def _mask(bitmap: native.FtBitmap) -> native.Image:
    """The glyph's coverage as a pixman A8 image (a 1-bit bitmap becomes 0 or 255, which pixman treats alike)."""
    width, rows, pitch = int(bitmap.width), int(bitmap.rows), int(bitmap.pitch)
    stride = (width + 3) & ~3
    source = ctypes.string_at(bitmap.buffer, abs(pitch) * rows)
    data = (ctypes.c_ubyte * (stride * rows))()
    for row in range(rows):
        line = source[row * abs(pitch) : (row + 1) * abs(pitch)]
        if bitmap.pixel_mode == native.FT_PIXEL_MODE_GRAY:
            data[row * stride : row * stride + width] = list(line[:width])
        elif bitmap.pixel_mode == native.FT_PIXEL_MODE_MONO:
            for column in range(width):
                data[row * stride + column] = 0xFF if line[column // 8] & (0x80 >> (column % 8)) else 0
        else:
            msg = f"unexpected glyph bitmap mode {bitmap.pixel_mode}"
            raise FontError(msg)
    return native.Image(native.PIXMAN_A8, width, rows, data, stride)


class Font:
    """A font by fontconfig name and point size, with its fallbacks, as fcft's ``fcft_from_name2`` builds it."""

    def __init__(self, family: str, points: float, dpi: float) -> None:
        """Find ``family`` at ``points`` for ``dpi`` (fuzzel passes the size already scaled, as "%.2f")."""
        doubles = {"size": float(f"{points:.{SIZE_DECIMALS}f}"), "dpi": float(f"{dpi:.{SIZE_DECIMALS}f}")}
        try:
            base, candidates = native.sorted_fonts(family, doubles)
        except native.NativeError as err:
            raise FontError(str(err)) from err
        base.close()  # each candidate is already prepared against it
        usable = [candidates[0], *(p for p in candidates[1:] if p.boolean("color") is not True)] if candidates else []
        if not usable:
            msg = f"no font for {family!r}"
            raise FontError(msg)
        self._patterns = usable
        self._faces: dict[int, Face] = {0: Face(usable[0])}
        self.metrics = self._faces[0].metrics()
        self._chars: dict[int, Glyph | None] = {}

    @property
    def primary(self) -> Face:
        """The first face (kerning and the fallback of last resort)."""
        return self._faces[0]

    def _face(self, position: int) -> Face:
        if position not in self._faces:
            self._faces[position] = Face(self._patterns[position])
        return self._faces[position]

    def face_for(self, codepoint: int) -> Face:
        """The first face whose charset has ``codepoint``; the primary face when none has it."""
        for position, pattern in enumerate(self._patterns):
            if pattern.has_char("charset", codepoint):
                return self._face(position)
        return self.primary

    def char(self, codepoint: int) -> Glyph | None:
        """fcft_rasterize_char_utf32: the glyph for one code point (None when FreeType cannot load it)."""
        if codepoint not in self._chars:
            face = self.face_for(codepoint)
            try:
                self._chars[codepoint] = face.glyph(face.char_index(codepoint))
            except FontError:
                self._chars[codepoint] = None
        return self._chars[codepoint]

    def kerning(self, left: int, right: int) -> int:
        """fcft_kerning: the primary face's kern-table adjustment between two code points, in whole pixels."""
        face = self.primary.face
        if not face.contents.face_flags & native.FT_FACE_FLAG_KERNING:
            return 0
        left_index = int(native.FT_Get_Char_Index(face, left))
        right_index = int(native.FT_Get_Char_Index(face, right))
        if not left_index or not right_index:
            return 0
        vector = native.FtVector()
        if native.FT_Get_Kerning(face, left_index, right_index, native.FT_KERNING_DEFAULT, ctypes.byref(vector)):
            return 0
        return int(vector.x / F26DOT6)

    def run(self, text: str) -> list[Glyph]:
        """fcft_rasterize_text_run_utf32: ``text`` shaped by HarfBuzz, one run per script and face.

        fcft splits text into graphemes with utf8proc; the strings shaped here are NeoDesk's own (the prompt and the
        entries), where every character is its own grapheme.
        """
        native_text = native.utf32(text)
        runs: list[tuple[int, int, Face, int]] = []  # start, length, face, script
        for start, char in enumerate(text):
            face = self.face_for(ord(char))
            script = native.hb_script(face.hb_buffer, native_text, start, 1)
            if runs and runs[-1][2] is face and runs[-1][3] == script:
                first, length, _, _ = runs[-1]
                runs[-1] = (first, length + 1, face, script)
            else:
                runs.append((start, 1, face, script))
        glyphs: list[Glyph] = []
        for start, length, face, _script in runs:
            for shaped in native.hb_shape_run(
                face.hb_font, face.hb_buffer, native_text, (start, length), face.features
            ):
                try:
                    glyph = face.glyph(shaped.index)
                except FontError:
                    continue
                glyphs.append(
                    Glyph(
                        glyph.mask,
                        int(glyph.x + shaped.x_offset / F26DOT6),
                        int(glyph.y + shaped.y_offset / F26DOT6),
                        glyph.width,
                        glyph.height,
                        int(shaped.x_advance / F26DOT6),
                        shaped.cluster,
                    )
                )
        return glyphs
