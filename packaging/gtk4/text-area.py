#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""GTK redraws the area that a text node says it has. Fails when drawing a text touches pixels outside of it.

Needs no display. The build runs it against the library it just made (`PKGBUILD`, `check`).
"""

import math
import sys

import cairo
import gi

for name, version in (("Gdk", "4.0"), ("Gsk", "4.0"), ("Graphene", "1.0"), ("Pango", "1.0"), ("PangoCairo", "1.0")):
    gi.require_version(name, version)
from gi.repository import Gdk, Graphene, Gsk, Pango, PangoCairo  # noqa: E402

FAMILIES = ("Adwaita Sans", "Adwaita Mono")
TEXTS = ("Off", "Wgdkl", "ÅÉjpq", "Tfb7", "|@()Q")
POINTS = [quarter / 4 for quarter in range(28, 81)]
PLACES = ((0, 0), (0.3, 0.5), (0.45, 0.2), (0.1, 0.8))
HINTING = (cairo.HINT_STYLE_NONE, cairo.HINT_STYLE_SLIGHT, cairo.HINT_STYLE_FULL)
SIDE, ROOM = 400, 40


def drawn(node: Gsk.TextNode) -> tuple[int, int, int, int] | None:
    """The pixels that the node draws (left, top, right, bottom)."""
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, SIDE, SIDE)
    context = cairo.Context(surface)
    context.translate(ROOM, ROOM)
    node.draw(context)
    surface.flush()
    data, stride = bytes(surface.get_data()), surface.get_stride()
    rows = [y for y in range(SIDE) if any(data[y * stride : (y + 1) * stride])]
    if not rows:
        return None
    columns = [x for x in range(SIDE) if any(any(data[y * stride + x * 4 : y * stride + x * 4 + 4]) for y in rows)]
    return columns[0] - ROOM, rows[0] - ROOM, columns[-1] + 1 - ROOM, rows[-1] + 1 - ROOM


def outside_area(run: Pango.GlyphItem, at: Graphene.Point) -> tuple[bool, str]:
    """Whether the text draws anything at all, and what it draws outside of its area."""
    node = Gsk.TextNode.new(run.item.analysis.font, run.glyphs, Gdk.RGBA(1, 1, 1, 1), at)
    box = drawn(node) if node else None
    if not node or not box:
        return False, ""
    area = node.get_bounds()
    left, top = math.floor(area.origin.x), math.floor(area.origin.y)
    right, bottom = math.ceil(area.origin.x + area.size.width), math.ceil(area.origin.y + area.size.height)
    inside = box[0] >= left and box[1] >= top and box[2] <= right and box[3] <= bottom
    return True, "" if inside else f"drew {box}, area {(left, top, right, bottom)}"


def main() -> int:
    """Look at every combination; 1 when one draws outside its area."""
    looked, outside = 0, []
    for hinting in HINTING:
        options = cairo.FontOptions()
        options.set_hint_style(hinting)
        options.set_hint_metrics(cairo.HINT_METRICS_ON)
        options.set_antialias(cairo.ANTIALIAS_GRAY)
        context = PangoCairo.FontMap.get_default().create_context()
        PangoCairo.context_set_font_options(context, options)
        for family in FAMILIES:
            for points in POINTS:
                layout = Pango.Layout.new(context)
                layout.set_font_description(Pango.FontDescription.from_string(f"{family} {points}"))
                for text in TEXTS:
                    layout.set_text(text, -1)
                    line = layout.get_line_readonly(0)
                    if not line:
                        continue
                    for x, y in PLACES:
                        at = Graphene.Point().init(x, layout.get_baseline() / Pango.SCALE + y)
                        draws, problem = outside_area(line.runs[0], at)
                        looked += draws
                        if problem:
                            outside.append(f"{family} {points} {text!r} {hinting}: {problem}")
    summary = f"{len(outside)} of {looked} texts draw outside their area"
    sys.stdout.write("\n".join([summary, *outside[:10]]) + "\n")
    return 1 if outside or not looked else 0


if __name__ == "__main__":
    sys.exit(main())
