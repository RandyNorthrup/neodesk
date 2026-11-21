"""What a UI scenario sees on the test compositor's screen."""

import os
import subprocess

from neodesk.bar import thumbnails

GRIM = "/usr/bin/grim"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
BLUE_FLOOR, BLUE_MARGIN = 60, 30


def blue_pixels() -> int:
    """Pixels on screen where blue clearly dominates: GTK's default accent (the rose gold theme has none)."""
    plain = {k: v for k, v in os.environ.items() if k != "LD_PRELOAD"}  # scenarios preload gtk4-layer-shell
    shot = subprocess.run([GRIM, "-t", "ppm", "-"], check=True, capture_output=True, env=plain)  # noqa: S603
    image = thumbnails.decode_ppm(shot.stdout)
    assert image is not None
    pixels, stride = image.get_pixels(), image.get_rowstride()
    return sum(
        1
        for y in range(image.get_height())
        for x in range(0, image.get_width() * 3, 3)
        if pixels[y * stride + x + 2] > max(pixels[y * stride + x], BLUE_FLOOR) + BLUE_MARGIN
    )
