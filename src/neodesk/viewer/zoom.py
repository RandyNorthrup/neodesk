"""The viewer's zoom and scroll arithmetic, kept apart from GTK so it can be checked on its own.

A picture is either fitted (zoom ``None``: GTK's CONTAIN, as large as the window allows) or drawn at a fixed zoom.
Zoom steps are 1.25 times, between 5 % and 3200 %, and zooming keeps the point under the pointer (or the centre of
the window) where it was.

As in the prototype, a fitted picture smaller than the window is drawn enlarged to fill it while the header reports
it at 100 % (the scale zooming starts from): the fitted scale is reported capped at actual size.
"""

import math
from dataclasses import dataclass

ZOOM_STEP = 1.25
ZOOM_MIN, ZOOM_MAX = 0.05, 32.0
ACTUAL_SIZE = 1.0
NEARLY_ACTUAL = 0.999  # a fitted picture this close to 100 % already shows its actual size
TOUCHPAD_STEP_PX = 120.0  # touchpad scroll travel per image (or per zoom step with Ctrl)
TINY_ZOOM = 1e-6  # guards the division when the previous zoom was (almost) zero
PERCENT = 100


def clamped(zoom: float) -> float:
    """``zoom`` held between ZOOM_MIN and ZOOM_MAX."""
    return max(ZOOM_MIN, min(ZOOM_MAX, zoom))


def fitted(space: tuple[int, int], image: tuple[int, int]) -> float:
    """The scale reported for a fitted ``image`` (width, height) in ``space``: what fits, at most 100 %.

    Before the picture has been given its space (or for an image without size) it counts as 100 %.
    """
    width, height = space
    image_width, image_height = image
    if not (width and height and image_width and image_height):
        return ACTUAL_SIZE
    return min(width / image_width, height / image_height, ACTUAL_SIZE)


def measured(size: int, zoom: float | None) -> tuple[int, int]:
    """The (minimum, natural) length a picture side of ``size`` pixels asks for at ``zoom``.

    Fitted, it may shrink to nothing and wants no more than its actual size; zoomed, it is exactly that long.
    """
    if zoom is None:
        return 0, size
    length = max(1, round(size * zoom))
    return length, length


def anchored_offset(offset: float, anchor: float, old: float, new: float) -> float:
    """The scroll offset that keeps the picture point at ``anchor`` (in the view) in place when zooming."""
    return (offset + anchor) / max(old, TINY_ZOOM) * new - anchor


def label(zoom: float) -> str:
    """The zoom as the header shows it: "125%"."""
    return f"{round(zoom * PERCENT)}%"


def toggles_to_actual(zoom: float | None, current: float) -> bool:
    """Whether F (fit / actual size) goes to 100 % now: only from a fitted picture shown smaller than that."""
    return zoom is None and current < NEARLY_ACTUAL


def scroll_factor(dy: float, *, wheel: bool) -> float:
    """The zoom factor for Ctrl+scroll: a wheel click is one step; a touchpad one step per TOUCHPAD_STEP_PX."""
    return math.pow(ZOOM_STEP, -dy if wheel else -dy / TOUCHPAD_STEP_PX)


@dataclass
class Travel:
    """Touchpad scrolling through a fitted folder: one image per TOUCHPAD_STEP_PX of travel."""

    travelled: float = 0.0

    def scrolled(self, dy: float) -> int:
        """Add ``dy``; the images to move (-1, 0 or 1)."""
        self.travelled += dy
        if abs(self.travelled) < TOUCHPAD_STEP_PX:
            return 0
        step = 1 if self.travelled > 0 else -1
        self.travelled = 0.0
        return step

    def reset(self) -> None:
        """The gesture ended: the next one starts from nothing."""
        self.travelled = 0.0


def wheel_step(dy: float) -> int:
    """The images one wheel click moves: down is the next one, up the previous."""
    return 1 if dy > 0 else -1
