"""Write the desktop-entry conformance cases from the Python implementation (the reference while both exist).

For each environment (which application folders, in which order, which desktop, which language) a fresh process
lists the installed apps and the window-class keys exactly as the Python code reads them through GIO, from the
fixture folders in tests/fixtures/desktop-entries. The native core, run in a fresh process with the same
environment, must list the same (crates/neodesk-core/tests/desktop_entries_conformance.rs).
Run: .venv/bin/python tests/conformance/make_desktop_entries_cases.py
"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).with_name("desktop_entries_cases.json")
FIXTURES = ROOT / "tests" / "fixtures" / "desktop-entries"
TIMEOUT_S = 60
# $FIXTURES and $TMP are replaced by the fixture folder and a fresh empty folder in both implementations.
BASE = {
    "HOME": "$TMP/home",
    "PATH": "/usr/bin:/bin",
    "XDG_DATA_HOME": "$FIXTURES/data-home",
    "XDG_DATA_DIRS": "$FIXTURES/sys1:$FIXTURES/sys2",
    "XDG_CONFIG_HOME": "$TMP/config",
    "XDG_CONFIG_DIRS": "$TMP/etc",
    "XDG_CURRENT_DESKTOP": "Hyprland",
    "LANG": "C.UTF-8",
}
ENVIRONMENTS = {
    "hyprland": BASE,
    "german": BASE | {"LANGUAGE": "de_DE:de", "LANG": "de_DE.UTF-8"},
    "german-region-only": BASE | {"LANG": "de_DE.UTF-8"},
    "kde": BASE | {"XDG_CURRENT_DESKTOP": "KDE"},
    "no-desktop": {k: v for k, v in BASE.items() if k != "XDG_CURRENT_DESKTOP"},
    "system-order-swapped": BASE | {"XDG_DATA_DIRS": "$FIXTURES/sys2:$FIXTURES/sys1"},
    "no-user-folder": BASE | {"XDG_DATA_HOME": "$TMP/nothing"},
    "no-tryexec-path": BASE | {"PATH": "$TMP/empty-bin"},
}
CHILD = """
import json
from neodesk import desktop_entries as d

def icon(i):
    return None if i is None else i.to_string()

apps = [
    {
        "id": a.id, "name": a.name, "generic": a.generic, "description": a.description, "keywords": list(a.keywords),
        "executable": a.executable, "categories": list(a.categories), "filename": a.filename, "icon": icon(a.icon),
        "group": a.group, "match_fields": [[text, repr(weight)] for text, weight in a.match_fields],
    }
    for a in d.installed()
]
classes = {key: {"name": app.name, "icon": icon(app.icon)} for key, app in d.by_window_class().items()}
print(json.dumps({"installed": apps, "by_window_class": classes}))
"""


def listed(env: dict[str, str]) -> dict[str, object]:
    """What a fresh Python process lists in ``env``."""
    with tempfile.TemporaryDirectory(prefix="neodesk-apps-") as tmp:
        real = {k: v.replace("$FIXTURES", str(FIXTURES)).replace("$TMP", tmp) for k, v in env.items()}
        real["PYTHONPATH"] = f"{ROOT / 'src'}"
        proc = subprocess.run(  # noqa: S603 - this interpreter with fixed code
            [sys.executable, "-c", CHILD], env=real, capture_output=True, text=True, check=True, timeout=TIMEOUT_S
        )
        text = proc.stdout.replace(str(FIXTURES), "$FIXTURES").replace(tmp, "$TMP")
    result: dict[str, object] = json.loads(text)
    return result


def main() -> int:
    """Write the cases."""
    cases = [{"name": name, "env": env, **listed(env)} for name, env in ENVIRONMENTS.items()]
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
