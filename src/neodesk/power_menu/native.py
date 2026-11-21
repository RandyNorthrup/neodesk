"""Typed access to the C libraries fuzzel draws with: fontconfig, FreeType, HarfBuzz and pixman.

fuzzel renders its window in software: fcft (fontconfig to find the font, FreeType to rasterise glyphs, HarfBuzz to
shape text) and pixman to fill and composite. Drawing the same pixels means making the same calls, so this module is
the typed boundary around those libraries. They are not new dependencies: GTK, Pango and cairo already load all four
into the process. Only what the power menu uses is bound; every error code is checked here.
"""

import ctypes
import ctypes.util
from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, ClassVar

if TYPE_CHECKING:
    from _ctypes import _CDataType

type Fields = Sequence[tuple[str, type[_CDataType]] | tuple[str, type[_CDataType], int]]

# --- Library loading -------------------------------------------------------------------------------------------------

LIBRARIES = {
    "fontconfig": "fontconfig",
    "freetype": "freetype",
    "harfbuzz": "harfbuzz",
    "pixman": "pixman-1",
}


class NativeError(RuntimeError):
    """A C library is missing or reported a failure."""


def _load(name: str) -> ctypes.CDLL:
    found = ctypes.util.find_library(LIBRARIES[name])
    if found is None:
        msg = f"the {name} library is not installed"
        raise NativeError(msg)
    return ctypes.CDLL(found)


_fc = _load("fontconfig")
_ft = _load("freetype")
_hb = _load("harfbuzz")
_px = _load("pixman")

c_void_p, c_int, c_uint, c_long, c_double = ctypes.c_void_p, ctypes.c_int, ctypes.c_uint, ctypes.c_long, ctypes.c_double
c_char_p, c_uint32, c_int32, c_ubyte = ctypes.c_char_p, ctypes.c_uint32, ctypes.c_int32, ctypes.c_ubyte

# --- fontconfig ------------------------------------------------------------------------------------------------------

FC_RESULT_MATCH = 0
FC_MATCH_PATTERN = 0
FC_HINT_NONE, FC_HINT_SLIGHT, FC_HINT_MEDIUM = 0, 1, 2
FC_RGBA_RGB, FC_RGBA_BGR, FC_RGBA_VRGB, FC_RGBA_VBGR = 1, 2, 3, 4


class FcFontSet(ctypes.Structure):
    """``FcFontSet``: the fonts FcFontSort found, best first."""

    _fields_: ClassVar[Fields] = (("nfont", c_int), ("sfont", c_int), ("fonts", ctypes.POINTER(c_void_p)))


class FcMatrix(ctypes.Structure):
    """``FcMatrix``: a 2x2 transform (synthetic oblique)."""

    _fields_: ClassVar[Fields] = (("xx", c_double), ("xy", c_double), ("yx", c_double), ("yy", c_double))


def _proto(
    lib: ctypes.CDLL, name: str, restype: type[_CDataType] | None, *argtypes: type[_CDataType]
) -> ctypes._NamedFuncPointer:
    function = lib[name]
    function.restype = restype
    function.argtypes = argtypes
    return function


FcNameParse = _proto(_fc, "FcNameParse", c_void_p, c_char_p)
FcPatternAddDouble = _proto(_fc, "FcPatternAddDouble", c_int, c_void_p, c_char_p, c_double)
FcConfigSubstitute = _proto(_fc, "FcConfigSubstitute", c_int, c_void_p, c_void_p, c_int)
FcDefaultSubstitute = _proto(_fc, "FcDefaultSubstitute", None, c_void_p)
FcFontSort = _proto(
    _fc, "FcFontSort", ctypes.POINTER(FcFontSet), c_void_p, c_void_p, c_int, c_void_p, ctypes.POINTER(c_int)
)
FcFontRenderPrepare = _proto(_fc, "FcFontRenderPrepare", c_void_p, c_void_p, c_void_p, c_void_p)
FcFontSetDestroy = _proto(_fc, "FcFontSetDestroy", None, ctypes.POINTER(FcFontSet))
FcPatternDestroy = _proto(_fc, "FcPatternDestroy", None, c_void_p)
FcPatternGetString = _proto(_fc, "FcPatternGetString", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(c_char_p))
FcPatternGetDouble = _proto(_fc, "FcPatternGetDouble", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(c_double))
FcPatternGetInteger = _proto(_fc, "FcPatternGetInteger", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(c_int))
FcPatternGetBool = _proto(_fc, "FcPatternGetBool", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(c_int))
FcPatternGetMatrix = _proto(
    _fc, "FcPatternGetMatrix", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(ctypes.POINTER(FcMatrix))
)
FcPatternGetCharSet = _proto(_fc, "FcPatternGetCharSet", c_int, c_void_p, c_char_p, c_int, ctypes.POINTER(c_void_p))
FcCharSetHasChar = _proto(_fc, "FcCharSetHasChar", c_int, c_void_p, c_uint32)


@dataclass
class Pattern:
    """A fontconfig pattern this process owns (destroyed with ``close``)."""

    handle: int

    def string(self, key: str) -> str | None:
        """A string property, or None when the pattern has none."""
        value = c_char_p()
        if FcPatternGetString(self.handle, key.encode(), 0, ctypes.byref(value)) != FC_RESULT_MATCH:
            return None
        return value.value.decode() if value.value is not None else None

    def strings(self, key: str) -> list[str]:
        """Every value of a string property (fontfeatures has one per feature)."""
        found: list[str] = []
        value = c_char_p()
        while FcPatternGetString(self.handle, key.encode(), len(found), ctypes.byref(value)) == FC_RESULT_MATCH:
            found.append(value.value.decode() if value.value is not None else "")
        return found

    def double(self, key: str) -> float | None:
        """A double property, or None."""
        value = c_double()
        if FcPatternGetDouble(self.handle, key.encode(), 0, ctypes.byref(value)) != FC_RESULT_MATCH:
            return None
        return float(value.value)

    def integer(self, key: str) -> int | None:
        """An integer property, or None."""
        value = c_int()
        if FcPatternGetInteger(self.handle, key.encode(), 0, ctypes.byref(value)) != FC_RESULT_MATCH:
            return None
        return int(value.value)

    def boolean(self, key: str) -> bool | None:
        """A boolean property, or None."""
        value = c_int()
        if FcPatternGetBool(self.handle, key.encode(), 0, ctypes.byref(value)) != FC_RESULT_MATCH:
            return None
        return bool(value.value)

    def matrix(self, key: str) -> tuple[float, float, float, float] | None:
        """A matrix property (xx, xy, yx, yy), or None."""
        value = ctypes.POINTER(FcMatrix)()
        if FcPatternGetMatrix(self.handle, key.encode(), 0, ctypes.byref(value)) != FC_RESULT_MATCH:
            return None
        found = value.contents
        return (float(found.xx), float(found.xy), float(found.yx), float(found.yy))

    def has_char(self, key: str, codepoint: int) -> bool:
        """Whether the charset property ``key`` holds ``codepoint`` (False when there is no charset)."""
        charset = c_void_p()
        if FcPatternGetCharSet(self.handle, key.encode(), 0, ctypes.byref(charset)) != FC_RESULT_MATCH:
            return False
        return bool(FcCharSetHasChar(charset, codepoint))

    def close(self) -> None:
        """Free the pattern."""
        FcPatternDestroy(self.handle)


def sorted_fonts(family: str, doubles: dict[str, float]) -> tuple[Pattern, list[Pattern]]:
    """Find fonts as fcft does: parse ``family``, add ``doubles``, substitute, sort; the base pattern and candidates.

    Each candidate is already render-prepared against the base pattern (``FcFontRenderPrepare``), as fcft does.
    """
    base = FcNameParse(family.encode())
    if not base:
        msg = f"fontconfig cannot parse the font name {family!r}"
        raise NativeError(msg)
    for key, value in doubles.items():
        FcPatternAddDouble(base, key.encode(), value)
    if not FcConfigSubstitute(None, base, FC_MATCH_PATTERN):
        FcPatternDestroy(base)
        msg = f"fontconfig could not substitute {family!r}"
        raise NativeError(msg)
    FcDefaultSubstitute(base)
    result = c_int()
    found = FcFontSort(None, base, 1, None, ctypes.byref(result))
    if result.value != FC_RESULT_MATCH or not found:
        FcPatternDestroy(base)
        msg = f"no font matches {family!r}"
        raise NativeError(msg)
    fonts = found.contents
    prepared = [Pattern(FcFontRenderPrepare(None, base, fonts.fonts[i])) for i in range(fonts.nfont)]
    FcFontSetDestroy(found)
    return Pattern(base), [p for p in prepared if p.handle]


# --- FreeType --------------------------------------------------------------------------------------------------------

FT_LOAD_DEFAULT = 0
FT_LOAD_NO_HINTING = 1 << 1
FT_LOAD_NO_BITMAP = 1 << 3
FT_LOAD_FORCE_AUTOHINT = 1 << 5
FT_LOAD_MONOCHROME = 1 << 12
FT_LOAD_COLOR = 1 << 20
FT_RENDER_MODE_NORMAL, FT_RENDER_MODE_LIGHT, FT_RENDER_MODE_MONO, FT_RENDER_MODE_LCD, FT_RENDER_MODE_LCD_V = (
    0,
    1,
    2,
    3,
    4,
)
FT_FACE_FLAG_KERNING = 1 << 6
FT_KERNING_DEFAULT = 0
FT_PIXEL_MODE_MONO, FT_PIXEL_MODE_GRAY = 1, 2
FT_GLYPH_FORMAT_BITMAP = int.from_bytes(b"bits")
TT_DPI = 72  # fcft sets char sizes in pixels by giving FreeType 72 dpi, so a point is a pixel


def ft_load_target(mode: int) -> int:
    """``FT_LOAD_TARGET_(mode)``."""
    return (mode & 15) << 16


class FtGeneric(ctypes.Structure):
    """``FT_Generic``."""

    _fields_: ClassVar[Fields] = (("data", c_void_p), ("finalizer", c_void_p))


class FtVector(ctypes.Structure):
    """``FT_Vector`` (26.6 or 16.16 fixed point)."""

    _fields_: ClassVar[Fields] = (("x", c_long), ("y", c_long))


class FtBBox(ctypes.Structure):
    """``FT_BBox``."""

    _fields_: ClassVar[Fields] = (("xMin", c_long), ("yMin", c_long), ("xMax", c_long), ("yMax", c_long))


class FtMatrix(ctypes.Structure):
    """``FT_Matrix`` (16.16)."""

    _fields_: ClassVar[Fields] = (("xx", c_long), ("xy", c_long), ("yx", c_long), ("yy", c_long))


class FtBitmap(ctypes.Structure):
    """``FT_Bitmap``."""

    _fields_: ClassVar[Fields] = (
        ("rows", c_uint),
        ("width", c_uint),
        ("pitch", c_int),
        ("buffer", ctypes.POINTER(c_ubyte)),
        ("num_grays", ctypes.c_ushort),
        ("pixel_mode", c_ubyte),
        ("palette_mode", c_ubyte),
        ("palette", c_void_p),
    )


class FtGlyphMetrics(ctypes.Structure):
    """``FT_Glyph_Metrics``."""

    _fields_: ClassVar[Fields] = tuple(
        (name, c_long)
        for name in (
            "width",
            "height",
            "horiBearingX",
            "horiBearingY",
            "horiAdvance",
            "vertBearingX",
            "vertBearingY",
            "vertAdvance",
        )
    )


class FtGlyphSlot(ctypes.Structure):
    """The public head of ``FT_GlyphSlotRec`` (read only)."""

    _fields_: ClassVar[Fields] = (
        ("library", c_void_p),
        ("face", c_void_p),
        ("next", c_void_p),
        ("glyph_index", c_uint),
        ("generic", FtGeneric),
        ("metrics", FtGlyphMetrics),
        ("linearHoriAdvance", c_long),
        ("linearVertAdvance", c_long),
        ("advance", FtVector),
        ("format", c_int),
        ("bitmap", FtBitmap),
        ("bitmap_left", c_int),
        ("bitmap_top", c_int),
    )


class FtSizeMetrics(ctypes.Structure):
    """``FT_Size_Metrics``."""

    _fields_: ClassVar[Fields] = (
        ("x_ppem", ctypes.c_ushort),
        ("y_ppem", ctypes.c_ushort),
        ("x_scale", c_long),
        ("y_scale", c_long),
        ("ascender", c_long),
        ("descender", c_long),
        ("height", c_long),
        ("max_advance", c_long),
    )


class FtSize(ctypes.Structure):
    """The public head of ``FT_SizeRec``."""

    _fields_: ClassVar[Fields] = (("face", c_void_p), ("generic", FtGeneric), ("metrics", FtSizeMetrics))


class FtFace(ctypes.Structure):
    """The public head of ``FT_FaceRec`` (read only)."""

    _fields_: ClassVar[Fields] = (
        ("num_faces", c_long),
        ("face_index", c_long),
        ("face_flags", c_long),
        ("style_flags", c_long),
        ("num_glyphs", c_long),
        ("family_name", c_char_p),
        ("style_name", c_char_p),
        ("num_fixed_sizes", c_int),
        ("available_sizes", c_void_p),
        ("num_charmaps", c_int),
        ("charmaps", c_void_p),
        ("generic", FtGeneric),
        ("bbox", FtBBox),
        ("units_per_EM", ctypes.c_ushort),
        ("ascender", ctypes.c_short),
        ("descender", ctypes.c_short),
        ("height", ctypes.c_short),
        ("max_advance_width", ctypes.c_short),
        ("max_advance_height", ctypes.c_short),
        ("underline_position", ctypes.c_short),
        ("underline_thickness", ctypes.c_short),
        ("glyph", ctypes.POINTER(FtGlyphSlot)),
        ("size", ctypes.POINTER(FtSize)),
    )


FacePointer = ctypes.POINTER(FtFace)

FT_Init_FreeType = _proto(_ft, "FT_Init_FreeType", c_int, ctypes.POINTER(c_void_p))
FT_New_Face = _proto(_ft, "FT_New_Face", c_int, c_void_p, c_char_p, c_long, ctypes.POINTER(FacePointer))
FT_Set_Char_Size = _proto(_ft, "FT_Set_Char_Size", c_int, FacePointer, c_long, c_long, c_uint, c_uint)
FT_Set_Transform = _proto(_ft, "FT_Set_Transform", None, FacePointer, ctypes.POINTER(FtMatrix), c_void_p)
FT_Load_Glyph = _proto(_ft, "FT_Load_Glyph", c_int, FacePointer, c_uint, c_int32)
FT_Render_Glyph = _proto(_ft, "FT_Render_Glyph", c_int, ctypes.POINTER(FtGlyphSlot), c_int)
FT_GlyphSlot_Embolden = _proto(_ft, "FT_GlyphSlot_Embolden", None, ctypes.POINTER(FtGlyphSlot))
FT_Get_Char_Index = _proto(_ft, "FT_Get_Char_Index", c_uint, FacePointer, ctypes.c_ulong)
FT_Get_Kerning = _proto(_ft, "FT_Get_Kerning", c_int, FacePointer, c_uint, c_uint, c_uint, ctypes.POINTER(FtVector))

_ft_library = c_void_p()


def ft_check(error: int, what: str) -> None:
    """Raise NativeError when a FreeType call returned an error code."""
    if error != 0:
        msg = f"FreeType could not {what} (error {error})"
        raise NativeError(msg)


def ft_new_face(path: str, index: int) -> ctypes._Pointer[FtFace]:
    """Open face ``index`` of the font file at ``path`` (FreeType is initialised on first use)."""
    if not _ft_library.value:
        ft_check(FT_Init_FreeType(ctypes.byref(_ft_library)), "start")
    face = FacePointer()
    ft_check(FT_New_Face(_ft_library, path.encode(), index, ctypes.byref(face)), f"open {path}")
    return face


# --- HarfBuzz --------------------------------------------------------------------------------------------------------


class HbGlyphInfo(ctypes.Structure):
    """``hb_glyph_info_t``."""

    _fields_: ClassVar[Fields] = (
        ("codepoint", c_uint32),
        ("mask", c_uint32),
        ("cluster", c_uint32),
        ("var1", c_uint32),
        ("var2", c_uint32),
    )


class HbGlyphPosition(ctypes.Structure):
    """``hb_glyph_position_t``."""

    _fields_: ClassVar[Fields] = (
        ("x_advance", c_int32),
        ("y_advance", c_int32),
        ("x_offset", c_int32),
        ("y_offset", c_int32),
        ("var", c_uint32),
    )


class HbFeature(ctypes.Structure):
    """``hb_feature_t``."""

    _fields_: ClassVar[Fields] = (("tag", c_uint32), ("value", c_uint32), ("start", c_uint), ("end", c_uint))


hb_ft_font_create_referenced = _proto(_hb, "hb_ft_font_create_referenced", c_void_p, FacePointer)
hb_buffer_create = _proto(_hb, "hb_buffer_create", c_void_p)
hb_buffer_add_utf32 = _proto(_hb, "hb_buffer_add_utf32", None, c_void_p, ctypes.POINTER(c_uint32), c_int, c_uint, c_int)
hb_buffer_guess_segment_properties = _proto(_hb, "hb_buffer_guess_segment_properties", None, c_void_p)
hb_buffer_get_script = _proto(_hb, "hb_buffer_get_script", c_uint32, c_void_p)
hb_buffer_clear_contents = _proto(_hb, "hb_buffer_clear_contents", None, c_void_p)
hb_buffer_get_length = _proto(_hb, "hb_buffer_get_length", c_uint, c_void_p)
hb_buffer_get_glyph_infos = _proto(_hb, "hb_buffer_get_glyph_infos", ctypes.POINTER(HbGlyphInfo), c_void_p, c_void_p)
hb_buffer_get_glyph_positions = _proto(
    _hb, "hb_buffer_get_glyph_positions", ctypes.POINTER(HbGlyphPosition), c_void_p, c_void_p
)
hb_shape = _proto(_hb, "hb_shape", None, c_void_p, c_void_p, ctypes.POINTER(HbFeature), c_uint)
hb_feature_from_string = _proto(_hb, "hb_feature_from_string", c_int, c_char_p, c_int, ctypes.POINTER(HbFeature))


@dataclass(frozen=True)
class Shaped:
    """One glyph HarfBuzz placed: its glyph index, the text index it came from, and its 26.6 position."""

    index: int
    cluster: int
    x_advance: int
    y_advance: int
    x_offset: int
    y_offset: int


def utf32(text: str) -> ctypes.Array[ctypes.c_uint32]:
    """``text`` as a UTF-32 array."""
    return (c_uint32 * len(text))(*(ord(c) for c in text))


def hb_script(buffer: int, text: ctypes.Array[ctypes.c_uint32], start: int, length: int) -> int:
    """HarfBuzz's guess of the script of ``text[start:start + length]`` (fcft merges graphemes by it)."""
    hb_buffer_add_utf32(buffer, text, len(text), start, length)
    hb_buffer_guess_segment_properties(buffer)
    script = int(hb_buffer_get_script(buffer))
    hb_buffer_clear_contents(buffer)
    return script


def hb_shape_run(
    font: int, buffer: int, text: ctypes.Array[ctypes.c_uint32], run: tuple[int, int], features: list[str]
) -> list[Shaped]:
    """Shape ``text[start:start + length]`` (``run``) in its context with ``font``, as fcft shapes a partial run."""
    start, length = run
    hb_buffer_add_utf32(buffer, text, len(text), start, length)
    hb_buffer_guess_segment_properties(buffer)
    parsed = (HbFeature * max(1, len(features)))()
    count = 0
    for feature in features:
        if hb_feature_from_string(feature.encode(), -1, ctypes.byref(parsed[count])):
            count += 1
    hb_shape(font, buffer, parsed, count)
    total = int(hb_buffer_get_length(buffer))
    infos = hb_buffer_get_glyph_infos(buffer, None)
    positions = hb_buffer_get_glyph_positions(buffer, None)
    shaped = [
        Shaped(
            int(infos[i].codepoint),
            int(infos[i].cluster),
            int(positions[i].x_advance),
            int(positions[i].y_advance),
            int(positions[i].x_offset),
            int(positions[i].y_offset),
        )
        for i in range(total)
    ]
    hb_buffer_clear_contents(buffer)
    return shaped


# --- pixman ----------------------------------------------------------------------------------------------------------

PIXMAN_A8R8G8B8 = 0x20028888
PIXMAN_A8 = 0x08018000
PIXMAN_OP_SRC, PIXMAN_OP_OVER = 1, 3
PIXMAN_FILTER_BILINEAR = 4


class PixmanColor(ctypes.Structure):
    """``pixman_color_t``: 16-bit premultiplied channels."""

    _fields_: ClassVar[Fields] = (
        ("red", ctypes.c_uint16),
        ("green", ctypes.c_uint16),
        ("blue", ctypes.c_uint16),
        ("alpha", ctypes.c_uint16),
    )


class PixmanBox32(ctypes.Structure):
    """``pixman_box32_t``."""

    _fields_: ClassVar[Fields] = (("x1", c_int32), ("y1", c_int32), ("x2", c_int32), ("y2", c_int32))


class PixmanRectangle16(ctypes.Structure):
    """``pixman_rectangle16_t``."""

    _fields_: ClassVar[Fields] = (
        ("x", ctypes.c_int16),
        ("y", ctypes.c_int16),
        ("width", ctypes.c_uint16),
        ("height", ctypes.c_uint16),
    )


class PixmanRegion32(ctypes.Structure):
    """``pixman_region32_t``."""

    _fields_: ClassVar[Fields] = (("extents", PixmanBox32), ("data", c_void_p))


class PixmanTransform(ctypes.Structure):
    """``pixman_transform_t`` (16.16)."""

    _fields_: ClassVar[Fields] = (("matrix", (c_int32 * 3) * 3),)


class PixmanFTransform(ctypes.Structure):
    """``pixman_f_transform_t``."""

    _fields_: ClassVar[Fields] = (("m", (c_double * 3) * 3),)


pixman_image_create_bits = _proto(_px, "pixman_image_create_bits", c_void_p, c_uint32, c_int, c_int, c_void_p, c_int)
pixman_image_create_solid_fill = _proto(_px, "pixman_image_create_solid_fill", c_void_p, ctypes.POINTER(PixmanColor))
pixman_image_unref = _proto(_px, "pixman_image_unref", c_int, c_void_p)
pixman_image_get_data = _proto(_px, "pixman_image_get_data", c_void_p, c_void_p)
pixman_image_get_stride = _proto(_px, "pixman_image_get_stride", c_int, c_void_p)
pixman_image_fill_boxes = _proto(
    _px,
    "pixman_image_fill_boxes",
    c_int,
    c_int,
    c_void_p,
    ctypes.POINTER(PixmanColor),
    c_int,
    ctypes.POINTER(PixmanBox32),
)
pixman_image_fill_rectangles = _proto(
    _px,
    "pixman_image_fill_rectangles",
    c_int,
    c_int,
    c_void_p,
    ctypes.POINTER(PixmanColor),
    c_int,
    ctypes.POINTER(PixmanRectangle16),
)
pixman_image_composite32 = _proto(
    _px, "pixman_image_composite32", None, c_int, c_void_p, c_void_p, c_void_p, *([c_int32] * 8)
)
pixman_image_set_transform = _proto(_px, "pixman_image_set_transform", c_int, c_void_p, ctypes.POINTER(PixmanTransform))
pixman_image_set_filter = _proto(_px, "pixman_image_set_filter", c_int, c_void_p, c_int, c_void_p, c_int)
pixman_f_transform_init_scale = _proto(
    _px, "pixman_f_transform_init_scale", None, ctypes.POINTER(PixmanFTransform), c_double, c_double
)
pixman_transform_from_pixman_f_transform = _proto(
    _px,
    "pixman_transform_from_pixman_f_transform",
    c_int,
    ctypes.POINTER(PixmanTransform),
    ctypes.POINTER(PixmanFTransform),
)
pixman_region32_init_rects = _proto(
    _px, "pixman_region32_init_rects", c_int, ctypes.POINTER(PixmanRegion32), ctypes.POINTER(PixmanBox32), c_int
)
pixman_region32_rectangles = _proto(
    _px,
    "pixman_region32_rectangles",
    ctypes.POINTER(PixmanBox32),
    ctypes.POINTER(PixmanRegion32),
    ctypes.POINTER(c_int),
)
pixman_region32_fini = _proto(_px, "pixman_region32_fini", None, ctypes.POINTER(PixmanRegion32))


class Image:
    """A pixman image this process owns; its pixels live in ``memory`` (or in pixman's own zeroed buffer)."""

    def __init__(
        self,
        pixman_format: int,
        width: int,
        height: int,
        memory: ctypes.Array[ctypes.c_ubyte] | None = None,
        stride: int = 0,
    ) -> None:
        """A ``width`` x ``height`` image; without ``memory`` pixman allocates it cleared, as fuzzel's images are."""
        self.width, self.height, self.memory = width, height, memory
        self.handle = int(pixman_image_create_bits(pixman_format, width, height, memory, stride) or 0)
        if not self.handle:
            msg = f"pixman could not create a {width}x{height} image"
            raise NativeError(msg)

    @classmethod
    def solid(cls, color: PixmanColor) -> Image:
        """A solid-fill source image."""
        image = cls.__new__(cls)
        image.width = image.height = 0
        image.memory = None
        image.handle = int(pixman_image_create_solid_fill(ctypes.byref(color)) or 0)
        if not image.handle:
            msg = "pixman could not create a solid fill"
            raise NativeError(msg)
        return image

    def pixels(self) -> bytes:
        """The image's rows, ``stride`` bytes each."""
        stride = int(pixman_image_get_stride(self.handle))
        return ctypes.string_at(pixman_image_get_data(self.handle), stride * self.height)

    @property
    def stride(self) -> int:
        """Bytes per row."""
        return int(pixman_image_get_stride(self.handle))

    def scale_down(self, factor: int) -> None:
        """Sample this image ``factor`` times smaller, bilinearly (fuzzel's 2x supersampled rounded corners)."""
        f_transform, transform = PixmanFTransform(), PixmanTransform()
        pixman_f_transform_init_scale(ctypes.byref(f_transform), factor, factor)
        pixman_transform_from_pixman_f_transform(ctypes.byref(transform), ctypes.byref(f_transform))
        pixman_image_set_transform(self.handle, ctypes.byref(transform))
        pixman_image_set_filter(self.handle, PIXMAN_FILTER_BILINEAR, None, 0)

    def close(self) -> None:
        """Drop pixman's reference."""
        if self.handle:
            pixman_image_unref(self.handle)
            self.handle = 0


def fill_boxes(op: int, dest: Image, color: PixmanColor, boxes: list[tuple[int, int, int, int]]) -> None:
    """``fill_region32``: fill the union of ``boxes`` (x1, y1, x2, y2), through a pixman region as fuzzel does."""
    native = (PixmanBox32 * len(boxes))(*(PixmanBox32(*box) for box in boxes))
    region = PixmanRegion32()
    pixman_region32_init_rects(ctypes.byref(region), native, len(boxes))
    count = c_int()
    rects = pixman_region32_rectangles(ctypes.byref(region), ctypes.byref(count))
    pixman_image_fill_boxes(op, dest.handle, ctypes.byref(color), count.value, rects)
    pixman_region32_fini(ctypes.byref(region))


def fill_rectangle(op: int, dest: Image, color: PixmanColor, rect: tuple[int, int, int, int]) -> None:
    """``pixman_image_fill_rectangles`` with one (x, y, width, height) rectangle (16-bit, as fuzzel passes it)."""
    native = PixmanRectangle16(*rect)
    pixman_image_fill_rectangles(op, dest.handle, ctypes.byref(color), 1, ctypes.byref(native))


def composite(op: int, source: Image, mask: Image | None, dest: Image, box: tuple[int, int, int, int]) -> None:
    """``pixman_image_composite32`` from the sources' origin into ``box`` (x, y, width, height) of ``dest``."""
    x, y, width, height = box
    pixman_image_composite32(
        op, source.handle, mask.handle if mask is not None else None, dest.handle, 0, 0, 0, 0, x, y, width, height
    )
