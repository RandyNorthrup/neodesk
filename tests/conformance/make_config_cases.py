"""Write the config conformance cases from the Python implementation (the reference while both exist).

Each case is a config file's text and what the reference made of it, as the desktop reads it (a value below a
raised minimum read as the minimum, with its warning) and strictly (``neodesk config check``): the file rendered
back, or the error message word for word. The native core must give the same for every case
(crates/neodesk-core/tests/conformance.rs).
Run: .venv/bin/python tests/conformance/make_config_cases.py
"""

import json
import sys
from pathlib import Path

from neodesk import config

OUT = Path(__file__).with_name("config_cases.json")
PATH = Path("/home/u/.config/neodesk/config.toml")

TEXTS = [
    "",
    '[appearance]\ntheme = "slate"\n',
    '[appearance]\ntheme = "pink"\n',
    "[appearance]\nglass_opacity = 0.5\n",
    "[appearance]\nglass_opacity = 1\n",
    "[appearance]\nglass_blur = 2.5\n",
    "[appearance]\nglass_blur = true\n",
    "[appearance]\nanimations = 3\n",
    '[appearance]\nthemed_surfaces = ["gtk", "gtk"]\n',
    '[appearance]\nthemed_surfaces = ["gtk", "nope", "also"]\n',
    '[appearance]\nthemed_surfaces = "gtk"\n',
    '[appearance]\nthemed_surfaces = ["gtk", 1]\n',
    '[appearance]\ncolour = "x"\n',
    "[nonsense]\nx = 1\n[zzz]\n",
    "appearance = 3\n",
    '[dock]\nmagnification = 2.5\npinned = ["a.desktop", "it\'s"]\n',
    '[dock]\nwake_on_approach = "yes"\n',
    "[dock]\norb_size = 1e3\n",
    '[dock]\nmonitor = "eDP-1"\nmagnify = false\nmagnification = 1.2\narc_spacing = 1\n',
    '[search]\nindexed_folders = ["~", "/data"]\nexcluded_folders = ["~/tmp"]\nweb_suggestions = false\n',
    '[wallpaper]\nmode = "image"\nimage = "~/Pictures/a \\"b\\".png"\nslideshow_minutes = 0\n',
    "[notifications]\ntimeout_seconds = -1\nhistory = 501\n",
    '[bar]\nenabled = true\nclock_click = "kitty -e cal"\npreview_width = 79\n',
    "[bar]\npreview_background = \"#000000ff\"\nnetwork_right_click = 'kitty -e nmtui'\n",
    "[appearance\ntheme = 1\n",
    "  [ dock ]  \n  wake_distance = 39  \n",
    '[dock]\nwake_key = "\\u0001"\n',
    "[network]\nopen_login_pages = false\n",
    '[screenshots]\nsound = "both"\n',
    '[screenshots]\nsound = "loud"\n',
    "[screenshots]\nsound = 1\n",
    '[screenshots]\nvolume = "none"\n',
    '[explorer]\ntheme = "light"\nshow_hidden_items = true\nshow_dot_files = true\n',
    '[explorer]\ntheme = "blue"\n',
    '[explorer]\nshow_hidden_items = "yes"\n',
    '[explorer]\ntheme = "default"\nbackdrop = "acrylic"\ndate_format = "universal"\nsize_format = "decimal"\n',
    '[explorer]\nstartup = "pages"\nstartup_pages = ["Home", "/home/u/Documents"]\n',
    '[explorer]\nbackdrop = "glass"\n',
    '[explorer]\nstartup_pages = "Home"\n',
    '[explorer]\ndelete_confirmation = "permanent-only"\nopen_files_with_single_click = "always"\n',
    '[explorer]\ngrid_view_size = "nine"\ndetails_view_size = "extra-large"\nsync_folder_preferences = true\n',
    "[explorer]\ngrid_view_size = 9\n",
    "[explorer]\ndrives_widget_expanded = false\n",
    '[explorer]\ndetails_view_size = "extra_large"\n',
    # glass_blur's raised minimum: below it the glass was clear (owner, 2026-11-23: "minimum blur, not 0")
    "[appearance]\nglass_blur = 0\n",
    f"[appearance]\nglass_blur = {config.GLASS_BLUR_MIN - 1}\n",
    f"[appearance]\nglass_blur = {config.GLASS_BLUR_MIN}\n",
    "[appearance]\nglass_blur = -4\n",
    "[appearance]\nglass_blur = 49\n",
    "[appearance]\nglass_blur = 0.0\n",
    "[appearance]\nglass_blur = false\n",
    "[dock]\norb_size = 20\n[appearance]\nglass_blur = 3\n",
    "[appearance]\nglass_blur = 0\ncorner_radius = 5\n",
    # the dock tiles' size (owner, 2026-11-30): its range, a float and a string refused
    "[dock]\ntile_size = 40\n",
    "[dock]\ntile_size = 72\n",
    "[dock]\ntile_size = 39\n",
    "[dock]\ntile_size = 73\n",
    "[dock]\ntile_size = 64.0\n",
    '[dock]\ntile_size = "big"\n',
]


def outcome(text: str, *, strict: bool) -> dict[str, object]:
    try:
        parsed = config.read(text, PATH, strict=strict)
    except config.ConfigError as err:
        message = str(err)
        if "not valid TOML" in message:  # the parsers' own wording differs; the prefix is the contract
            message = message.split("not valid TOML", 1)[0] + "not valid TOML"
        return {"error": message}
    return {"render": config.render(parsed.config), "warnings": list(parsed.warnings)}


def main() -> int:
    cases = [{"text": text, **outcome(text, strict=False), "strict": outcome(text, strict=True)} for text in TEXTS]
    edits: list[tuple[str, str, config.Value | list[str]]] = [
        ("dock", "magnification", 1.8),
        ("dock", "tile_size", 64),
        ("dock", "pinned", ["x.desktop"]),
        ("appearance", "theme", "pink"),
        ("nope", "x", 1),
        ("dock", "nope", 1),
        ("bar", "enabled", True),
        ("wallpaper", "slideshow_minutes", 0),
        ("screenshots", "sound", "microphone"),
        ("screenshots", "sound", "quiet"),
        ("explorer", "theme", "light"),
        ("explorer", "show_hidden_items", True),
        ("explorer", "theme", "default"),
        ("explorer", "default_sort", "size"),
        ("explorer", "default_layout", "adaptive"),
        ("explorer", "startup_pages", ["Home"]),
        ("explorer", "details_view_size", "large"),
    ]
    edited = []
    for section, key, value in edits:
        try:
            changed = config.with_value(
                config.DEFAULT, section, key, tuple(value) if isinstance(value, list) else value
            )
            edited.append({"section": section, "key": key, "value": value, "render": config.render(changed)})
        except config.ConfigError as err:
            edited.append({"section": section, "key": key, "value": value, "error": str(err)})
    OUT.write_text(json.dumps({"path": str(PATH), "cases": cases, "edits": edited}, indent=1) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
