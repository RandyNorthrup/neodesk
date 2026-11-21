"""Write the theme conformance cases from the Python implementation (the reference while both exist).

Every renderer's output for every built-in theme (and NeoDesk's own CSS across glass settings), the user-file
adoption of every theme fixture with every theme, edge cases of the colour-literal patterns and placeholders, the
folder-icon recolouring, theme-file validation, the colour maths (mix, luminance, contrast) with the float
formatting the renderers use, and whole apply/restore scenarios in a temporary home (every file left behind, every
command run, the state file and the report). The native core must give the same for every case
(crates/neodesk-core/tests/theme_conformance.rs).
Run: .venv/bin/python tests/conformance/make_theme_cases.py
"""

import json
import random
import sys
import tempfile
from importlib import resources
from pathlib import Path
from typing import TYPE_CHECKING

from neodesk import config, paths
from neodesk.helper import client
from neodesk.theme import apply, literals, model

if TYPE_CHECKING:
    from collections.abc import Sequence
from neodesk.theme.render import icons, kitty, neodesk_css

OUT = Path(__file__).with_name("theme_cases.json")
FIXTURES = Path(__file__).parents[1] / "fixtures" / "theme"
TEMPLATES = ("gtk3.css", "gtk3-glass.css", "mako.conf", "hyprlock.conf", "hyprtoolkit.conf", "waybar.css")
GLASS = [(0.88, 22, 24), (0.9, 0, 6), (0.925, 48, 36), (0.95, 10, 24), (0.97, 22, 24), (1.0, 22, 24), (0.5, 22, 24)]
MIX_AMOUNTS = (0.0, 0.22, 0.5, 0.63, 1.0)
RANDOM_MIXES = 400
SEED = 20261121
FLOATS = [
    0.32,
    0.85,
    0.6,
    0.45,
    0.06,
    0.28,
    0.08,
    0.14,
    0.16,
    0.97,
    0.88,
    0.86,
    0.9,
    0.925,
    0.93,
    1.0,
    0.0,
    0.5,
    0.0625,
    0.1875,
    0.00001,
    0.0001,
    0.000123456,
    123456.0,
    1234567.0,
    0.123456789,
    2.5,
    1e100,
    0.8812345,
    0.1 + 0.2,
    0.88 + 0.05,
    0.86 + 0.045,
    1.0005,
    0.9995,
    0.0005,
    0.0015,
    0.0025,
]
LITERAL_SNIPPETS = [
    "border-color=#b76e79",
    "outer = rgba(b76e79ff)",
    'c: "#73b76e79"',
    "x ##e0bfb8aa",
    "rgba(183, 110, 121, 0.4)",
    "rgba(183,110,121,0.4)",
    "rgba( 183 , 110 , 121 )",
    "rgb(183, 110, 121)",
    "#b76e791",
    "#123456 rgba(1, 2, 3, 1)",
    "#B76E79 #E0BFB8 #e07a95",
    "x#b76e79 #b76e79x _#b76e79",
    "érgba(183, 110, 121) xrgba(b76e79ff) _rgb(b76e79) 9rgba(183, 110, 121, 1)",
    "1183, 110, 121 and 183, 110, 1210 and 183, 110, 121.5 and .183, 110, 121",
    "183,\u3000110,\u00a0121 and 183,\x1c110,\x1f121 and 183,\u200b110, 121",
    "\u0661\u0668\u0663, \u0661\u0661\u0660, \u0661\u0662\u0661",
    "rgba(\u0661\u0668\u0663, 110, 121)",
    '"rgba(b76e79cc)" "rgb(B76E79)" "rgba(595959aa)" "rgba(e0bfb8)"',
    "#f20d0809 #0d0809f2 ##0d0809",
    "#2b1a1e #2B1A1E rgba(43, 26, 30, 0.5) rgba(43, 26, 30)",
    "rgba(256, 110, 121) rgba(183, 110, 121, .5) rgba(183, 110, 121, 0.5.5)",
    "",
]
PLACEHOLDER_TEMPLATES = [
    "{{nope}}",
    "{{nope~bg:0.5}}",
    "{{bg~nope:0.5}}",
    "{{bg~hi:1.5}}",
    "{{bg~hi:0.5.5}}",
    "{{bg~hi:.}}",
    "{{bg~white:0.5}}",
    "{{bg~black:1.}}",
    "{{bg~black:.5}}",
    "{{base~bg:0.44_rgb}}",
    "{{accent_rgb}} {{orb2}} {{orb4_rgb}}",
    "{{ accent }} {{Accent}} {{accent} {accent}}",
    "{{accent~bg:0.5_rgb_rgb}}",
    "{{black}}",
    "{{white~black:0.5}}",
    "{{accent_text~hi:0.63}} {{glass~black:0.65}} {{accent~accent_text:0.37}}",
    "{{{{accent}}}}",
    "",
]
ICON_SVGS = [
    ('<svg><path fill="#5294E2"/><path fill="#4877b1"/><path fill="#1d344f"/><path fill="#ffffff"/></svg>', "64x64"),
    ('<svg><path fill="#5294e2"/><path fill="#4877B1"/></svg>', "48x48"),
    ('<svg><path fill="#e4e4e4"/></svg>', "48x48"),
    ("<svg/>", "16x16"),
    ("<style>.ColorScheme-Text { color:#dfdfdf; }\n.ColorScheme-Highlight { color:#4285f4; }</style>", "16x16"),
    ("<style>.ColorScheme-Text{color:#DFDFDF}</style>", "18x18@2x"),
    ("<style>.ColorScheme-Text { color:#dfdfdf; }</style>", "22x22"),
    ('<svg><path fill="#5294e2"/></svg>', "16x16"),
]
VARIANT_STEMS = ["folder-red-documents", "folder-blue", "folder-documents", "folder", "user-home", "folder-yaru-x"]
VALID = (resources.files("neodesk.theme.builtin") / "rose-gold.toml").read_text(encoding="utf-8")
THEME_FILES = [
    VALID,
    VALID.replace('accent = "#b76e79"', 'accent = "#B76E79"'),
    VALID.replace('accent = "#b76e79"       # borders, highlights, active controls\n', ""),
    VALID + 'extra = "#000000"\nzzz = "#000000"\n',
    VALID.replace('"#e0bfb8"', '"pink"'),
    VALID.replace('"#e0bfb8"', "5"),
    VALID.replace('"#e0bfb8"', "[1]"),
    VALID.replace('"#e0bfb8"', "1979-05-27"),
    VALID.replace(', "#f2b49a"]', "]"),
    VALID.replace('orb = ["#e07a95", "#b76e79", "#9b7ce0", "#f2b49a"]', 'orb = "#e07a95"'),
    VALID.replace('orb = ["#e07a95", "#b76e79", "#9b7ce0", "#f2b49a"]', 'orb = ["#e07a95", 1, "#9b7ce0", "x"]'),
    'name = "x"\n',
    "name = 3\n[colors]\n",
    "name = ",
]


def _theme_outcome(text: str) -> dict[str, object]:
    try:
        theme = model.parse("t", text)
    except model.ThemeError as err:
        message = str(err)
        if "not valid TOML" in message:  # the parsers' own wording differs; the prefix is the contract
            message = message.split("not valid TOML", 1)[0] + "not valid TOML"
        return {"error": message}
    return {"name": theme.name, "tokens": [[name, colour.hex] for name, colour in theme.tokens().items()]}


def _render(template: str, theme: model.Theme) -> dict[str, str]:
    try:
        return {"output": literals.render_template(template, theme)}
    except model.ThemeError as err:
        return {"error": str(err)}


def _colours(theme: model.Theme) -> list[model.Rgb]:
    return [*theme.tokens().values(), model.BLACK, model.WHITE]


def maths() -> dict[str, object]:
    """Mix, luminance and contrast over every theme's colours, and seeded random mixes for the rounding.

    Each case is one line of space-separated fields: colours, then the amount and result as Python printed them.
    """
    mixes = []
    for theme in model.all_builtin():
        colours = _colours(theme)
        mixes += [
            f"{a.hex} {b.hex} {amount!r} {a.mix(b, amount).hex}"
            for a in colours
            for b in colours
            for amount in MIX_AMOUNTS
        ]
    rng = random.Random(SEED)  # noqa: S311 - reproducible cases, not secrets
    for _ in range(RANDOM_MIXES):
        a = model.Rgb(rng.randrange(256), rng.randrange(256), rng.randrange(256))
        b = model.Rgb(rng.randrange(256), rng.randrange(256), rng.randrange(256))
        amount = rng.choice((rng.random(), round(rng.random(), 2), rng.randrange(1, 8) / 8))
        mixes.append(f"{a.hex} {b.hex} {amount!r} {a.mix(b, amount).hex}")
    every = {c.hex: c for theme in model.all_builtin() for c in _colours(theme)}
    luminance = [f"{hex_} {colour.luminance!r}" for hex_, colour in every.items()]
    contrast = [
        f"{a.hex} {b.hex} {model.contrast(a, b)!r}"
        for theme in model.all_builtin()
        for a in _colours(theme)
        for b in _colours(theme)
    ]
    floats = [[repr(value), format(value, "g"), repr(round(value, 3))] for value in FLOATS]
    return {"mix": mixes, "luminance": luminance, "contrast": contrast, "floats": floats}


def renders() -> list[dict[str, object]]:
    """Every renderer's output for every theme."""
    texts = {name: resources.files("neodesk.theme.templates").joinpath(name).read_text("utf-8") for name in TEMPLATES}
    cases: list[dict[str, object]] = []
    for theme in model.all_builtin():
        outputs = {
            "neodesk.css": neodesk_css.render(theme),
            "kitty-theme.conf": kitty.render(theme),
            "waybar-colors.css": literals.css_definitions(theme),
            "hyprland-colors.lua": literals.lua_table(theme),
        } | {name: literals.render_template(text, theme) for name, text in texts.items()}
        cases += [{"theme": theme.key, "renderer": name, "output": output} for name, output in outputs.items()]
        cases += [
            {
                "theme": theme.key,
                "renderer": "neodesk.css",
                "glass": [opacity, blur, radius],
                "output": neodesk_css.render(theme, opacity, blur, radius),
            }
            for opacity, blur, radius in GLASS
        ]
    return cases


def sources() -> dict[str, str]:
    """The texts adopted: every theme fixture (a user's files) and the pattern edge cases."""
    found = {path.name: path.read_text(encoding="utf-8") for path in sorted(FIXTURES.iterdir())}
    return found | {f"snippet-{i}": text for i, text in enumerate(LITERAL_SNIPPETS)}


def adoptions() -> list[dict[str, object]]:
    """Every source adopted with every theme in all three reference styles, and the template rendered back."""
    cases: list[dict[str, object]] = []
    themes = model.all_builtin()
    for name, text in sources().items():
        for theme in themes:
            template = literals.adopt_template(text, theme)
            cases.append(
                {
                    "source": name,
                    "theme": theme.key,
                    "template": template,
                    "css": literals.adopt_css(text, theme),
                    "lua": literals.adopt_lua(text, theme),
                    "rendered": {other.key: _render(template, other) for other in themes},
                }
            )
    return cases


def placeholder_cases() -> list[dict[str, object]]:
    """Placeholders rendered (or rejected) with every theme, and the names a template uses."""
    return [
        {
            "template": template,
            "placeholders": sorted(literals.placeholders(template)),
            "rendered": {theme.key: _render(template, theme) for theme in model.all_builtin()},
        }
        for template in PLACEHOLDER_TEMPLATES
    ]


def icon_cases() -> dict[str, object]:
    """Folder icons recoloured (or left alone) for every theme; which names are colour variants."""
    recoloured = [
        {"svg": svg, "size": size, "theme": theme.key, "output": icons.recolour(svg, size, theme)}
        for svg, size in ICON_SVGS
        for theme in model.all_builtin()
    ]
    return {"recolour": recoloured, "variants": [[stem, icons.is_colour_variant(stem)] for stem in VARIANT_STEMS]}


FOLDER_SVG = '<svg><path fill="#5294e2"/><path fill="#4877b1"/></svg>'
USER_FILES = {
    ".config/waybar/style.css": "waybar-style.css",
    ".config/mako/config": "mako.conf",
    ".config/hypr/hyprland.lua": "hyprland.lua",
    ".config/hypr/hyprlock.conf": "hyprlock.conf",
    ".config/hypr/hyprtoolkit.conf": "hyprtoolkit.conf",
    ".config/kitty/kitty.conf": "kitty.conf",
}
PAPIRUS_FILES = {
    "Papirus-Dark/48x48/places/folder.svg": FOLDER_SVG,
    "Papirus-Dark/48x48/places/folder-red.svg": FOLDER_SVG,
    "Papirus-Dark/48x48/places/folder-home.svg": FOLDER_SVG,
    "Papirus-Dark/48x48/places/folder-documents.svg": FOLDER_SVG.upper().replace("<SVG>", "<svg>"),
    "Papirus-Dark/48x48/places/network.svg": '<svg><path fill="#e4e4e4"/></svg>',
    "Papirus-Dark/48x48/places/notes.txt": FOLDER_SVG,
    "Papirus-Dark/16x16/places/folder.svg": "<style>.ColorScheme-Text { color:#dfdfdf; }</style>",
    "Papirus-Dark/22x22@2x/places/folder.svg": FOLDER_SVG,
    "Papirus-Dark/index.theme": "[Icon Theme]\nName=Papirus-Dark\n",
}
PAPIRUS_LINKS = {
    "Papirus-Dark/48x48/places/user-home.svg": "folder-home.svg",
    "Papirus-Dark/48x48/places/folder-blue.svg": "folder.svg",
    "Papirus-Dark/48x48/places/missing.svg": "nothing.svg",
    "Papirus-Dark/48x48/places/elsewhere.svg": "../../16x16/places/folder.svg",
}
ALL = list(config.THEMED_SURFACES)


def _desktop() -> dict[str, object]:
    files = {rel: (FIXTURES / name).read_text(encoding="utf-8") for rel, name in USER_FILES.items()}
    return {"files": {f"home/{rel}": text for rel, text in files.items()} | PAPIRUS_FILES, "links": PAPIRUS_LINKS}


SCENARIOS: dict[str, dict[str, object]] = {
    "every-surface": {
        "setup": _desktop(),
        "steps": [
            {"apply": "slate", "adopt_with": "rose-gold", "surfaces": ALL},
            {"apply": "sand", "adopt_with": "slate", "surfaces": ALL},
            {"restore": True},
        ],
    },
    "missing-files": {
        "setup": {"files": {}, "links": {}},
        "steps": [
            {"apply": "sand", "adopt_with": "rose-gold", "surfaces": ["mako", "waybar", "kitty", "hyprlock"]},
            {"restore": True},
        ],
    },
    "failures": {
        "setup": _desktop(),
        "steps": [
            {"apply": "slate", "adopt_with": "rose-gold", "surfaces": ALL, "sddm_exit": 126, "icons": "absent"},
            {"write": "home/.config/neodesk/templates/mako", "text": "border-color=#{{acent}}\n"},
            {"write": "home/.config/neodesk/templates/hyprlock", "text": "c = {{bg~hi:0.5.5}}\n"},
            {"write_bytes": "home/.config/kitty/kitty.conf", "hex": "ff00"},
            {"apply": "forest-green", "adopt_with": "slate", "surfaces": ALL, "sddm_exit": 1},
            {"restore": True, "sddm_exit": 1},
        ],
    },
    "not-utf8-and-no-hyprland": {
        "setup": {"files": {"home/.config/hypr/hyprlock.conf": "background = rgba(0d0809ff)\n"}, "links": {}},
        "steps": [
            {"write_bytes": "home/.config/mako/config", "hex": "6261636b67726f756e643dff0a"},
            {"apply": "powder-blue", "adopt_with": "rose-gold", "surfaces": ["mako", "hyprland", "hyprlock", "gtk"]},
            {"apply": "powder-blue", "adopt_with": "rose-gold", "surfaces": ["mako", "hyprland", "hyprlock", "gtk"]},
            {"write": "home/.config/mako/config", "text": "background-color=#0d0809\\n"},
            {"apply": "sand", "adopt_with": "rose-gold", "surfaces": ["mako", "hyprland", "hyprlock", "gtk"]},
            {"restore": True},
        ],
    },
}


class FakeRunner:
    """Records commands; gsettings remembers values like the real one; pkexec exits as told."""

    def __init__(self) -> None:
        self.calls: list[list[str]] = []
        self.settings = {"gtk-theme": "RoseGold", "icon-theme": "RoseGold"}
        self.sddm_exit = 0

    def __call__(self, argv: Sequence[str]) -> apply.Result:
        self.calls.append(list(argv))
        if argv[:2] == ["gsettings", "get"]:
            return apply.Result(0, f"'{self.settings[argv[3]]}'")
        if argv[:2] == ["gsettings", "set"]:
            self.settings[argv[3]] = argv[4]
        if argv[0] == client.PKEXEC:
            return apply.Result(self.sddm_exit, "" if self.sddm_exit == 0 else "dismissed")
        return apply.Result(0, "")


def _tree(root: Path) -> dict[str, str]:
    """Every file (its text, or its bytes in hex when not UTF-8), symlink and empty folder under ``root``."""
    found: dict[str, str] = {}
    for path in sorted(root.rglob("*")):
        rel = str(path.relative_to(root))
        if path.is_symlink():
            found[rel] = f"-> {path.readlink()}"
        elif path.is_file():
            data = path.read_bytes()
            try:
                found[rel] = data.decode("utf-8").replace(str(root), "$ROOT")
            except UnicodeDecodeError:
                found[rel] = "hex:" + data.hex()
        elif not any(path.iterdir()):
            found[rel + "/"] = ""
    return found


def _run_scenario(scenario: dict[str, object]) -> list[dict[str, object]]:
    with tempfile.TemporaryDirectory(prefix="neodesk-theme-") as tmp:
        root = Path(tmp)
        setup = scenario["setup"]
        assert isinstance(setup, dict)
        for rel, text in setup["files"].items():
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text(text, encoding="utf-8")
        for rel, target in setup["links"].items():
            (root / rel).symlink_to(target)
        (root / "home").mkdir(exist_ok=True)
        dirs = paths.resolve({"HOME": str(root / "home"), "XDG_RUNTIME_DIR": str(root / "run")})
        runner = FakeRunner()
        results: list[dict[str, object]] = []
        steps = scenario["steps"]
        assert isinstance(steps, list)
        for step in steps:
            runner.calls = []
            runner.sddm_exit = step.get("sddm_exit", 0)
            result: dict[str, object] = {}
            if "write" in step or "write_bytes" in step:
                target = root / step.get("write", step.get("write_bytes", ""))
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(step["text"].encode() if "write" in step else bytes.fromhex(step["hex"]))
            else:
                icons_from = root / ("Papirus-Dark" if step.get("icons") != "absent" else "absent")
                ctx = apply.Context(dirs, runner=runner, icon_source=icons_from, state=apply.load_state(dirs))
                if "restore" in step:
                    report = apply.restore(ctx)
                else:
                    theme, adopt_with = model.builtin(step["apply"]), model.builtin(step["adopt_with"])
                    report = apply.apply_theme(theme, step["surfaces"], ctx, adopt_with)
                result = {
                    "done": report.done,
                    "failed": [[name, why.replace(str(root), "$ROOT")] for name, why in report.failed.items()],
                    "calls": runner.calls,
                    "settings": dict(runner.settings),
                    "tree": _tree(root),
                }
            results.append(result)
        return results


def apply_scenarios() -> dict[str, object]:
    """Whole apply/restore runs in a temporary home, step by step."""
    return {name: scenario | {"results": _run_scenario(scenario)} for name, scenario in SCENARIOS.items()}


def _builtin_text(key: str) -> str:
    return (resources.files("neodesk.theme.builtin") / f"{key}.toml").read_text(encoding="utf-8")


def _unknown_theme() -> str:
    try:
        model.builtin("pink")
    except model.ThemeError as err:
        return str(err)
    return ""


def main() -> int:
    """Write the cases."""
    cases = {
        "themes": [{"key": key, **_theme_outcome(_builtin_text(key))} for key in config.THEME_NAMES],
        "unknown_theme": _unknown_theme(),
        "theme_files": [{"text": text, **_theme_outcome(text)} for text in THEME_FILES],
        "maths": maths(),
        "renders": renders(),
        "sources": sources(),
        "adoptions": adoptions(),
        "placeholders": placeholder_cases(),
        "icons": icon_cases(),
        "apply": apply_scenarios(),
    }
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
