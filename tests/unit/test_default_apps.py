# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Which app opens a file as NeoDesk comes: one of its own for every type that they declare.

GIO takes any app that declares a type when no default is named for it, and the entry of an app installed later comes
first: Markdown files opened in MacDown and Opus files in VLC, although nobody had chosen that (#227).
"""

import configparser
import re
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).parents[2]
APPLICATIONS = ROOT / "data" / "applications"
DEFAULTS = APPLICATIONS / "neodesk-mimeapps.list"
NEW_USER = ROOT / "data" / "os" / "skel" / ".config" / "mimeapps.list"
MIME = ROOT / "data" / "mime"
PKGBUILD = (ROOT / "packaging" / "arch" / "PKGBUILD").read_text(encoding="utf-8")
MEDIA = (ROOT / "crates" / "neodesk-core" / "src" / "media.rs").read_text(encoding="utf-8")
NAMESPACE = "{http://www.freedesktop.org/standards/shared-mime-info}"

# One type of the shared MIME database for each ending of a sound or a video that NeoDesk knows (`media.rs`).
TYPES = {
    "video/mp4": "mp4 m4v f4v",
    "video/quicktime": "mov qt",
    "video/vnd.avi": "avi divx",
    "video/x-matroska": "mkv",
    "video/matroska-3d": "mk3d",
    "video/webm": "webm",
    "video/mpeg": "mpg mpeg mpe vob",
    "video/mp2t": "mts m2ts m2t ts",
    "video/x-ms-wmv": "wmv",
    "application/vnd.ms-asf": "asf",
    "video/x-flv": "flv",
    "video/ogg": "ogv",
    "video/x-ogm+ogg": "ogm",
    "video/3gpp": "3gp",
    "video/3gpp2": "3g2",
    "application/vnd.rn-realmedia": "rm rmvb",
    "video/dv": "dv",
    "application/mxf": "mxf",
    "audio/mpeg": "mp3",
    "audio/flac": "flac",
    "audio/ogg": "ogg oga opus",
    "audio/x-speex+ogg": "spx",
    "audio/wav": "wav",
    "audio/mp4": "m4a",
    "audio/x-m4b": "m4b",
    "audio/x-m4r": "m4r",
    "audio/aac": "aac",
    "audio/ac3": "ac3",
    "audio/vnd.dts": "dts",
    "audio/x-aiff": "aif aiff",
    "audio/x-aifc": "aifc",
    "audio/basic": "au",
    "audio/mp2": "mp2",
    "audio/x-ms-wma": "wma",
    "audio/x-matroska": "mka",
    "audio/AMR": "amr",
    "audio/x-tta": "tta",
    "audio/x-wavpack": "wv",
}


def read(path: Path) -> configparser.ConfigParser:
    """A desktop entry or a list of defaults: strict, so that no type is named twice."""
    parsed = configparser.ConfigParser(interpolation=None, strict=True, delimiters=("=",))
    parsed.optionxform = str  # type: ignore[assignment,method-assign]  # both are case-sensitive
    parsed.read(path, encoding="utf-8")
    return parsed


def declared(entry: Path) -> list[str]:
    return [t for t in read(entry)["Desktop Entry"].get("MimeType", "").split(";") if t]


def defaults() -> dict[str, str]:
    return dict(read(DEFAULTS)["Default Applications"])


def test_every_type_of_the_built_in_apps_has_a_default() -> None:
    chosen = defaults()
    for entry in sorted(APPLICATIONS.glob("*.desktop")):
        types = declared(entry)
        assert len(types) == len(set(types)), f"{entry.name} declares a type twice"
        missing = [t for t in types if t not in chosen]
        assert not missing, f"{entry.name} declares {missing}, and {DEFAULTS.name} names no app for them"


def test_the_defaults_are_apps_that_are_installed_and_declare_the_type() -> None:
    for content_type, app in defaults().items():
        entry = APPLICATIONS / app
        assert entry.is_file(), f"{content_type}: there is no {app}"
        assert f"/usr/share/applications/{app}" in PKGBUILD, f"{app} is not installed"
        if content_type not in {"text/x-powershell", "application/x-powershell"}:  # they are kinds of plain text
            assert content_type in declared(entry), f"{app} does not declare {content_type}"


def test_a_new_users_choices_are_the_same_apps() -> None:
    chosen = defaults()
    for content_type, app in read(NEW_USER)["Default Applications"].items():
        assert chosen.get(content_type, app) == app, content_type


def test_media_player_opens_every_video_and_sound_that_neodesk_knows() -> None:
    lists = {
        name: re.search(rf"pub const {name}: &\[&str\] = &\[(.*?)\];", MEDIA, re.DOTALL) for name in ("VIDEOS", "AUDIO")
    }
    known = {ending for found in lists.values() if found for ending in re.findall(r'"(\w+)"', found[1])}
    assert known == {ending for endings in TYPES.values() for ending in endings.split()}
    assert set(TYPES) <= set(declared(APPLICATIONS / "org.neodesk.MediaPlayer.desktop"))


def test_every_mime_definition_is_installed() -> None:
    for definition in MIME.glob("*.xml"):
        assert f"/usr/share/mime/packages/{definition.name}" in PKGBUILD, definition.name


def test_typescript_ranks_before_qt_translations() -> None:
    """The shared MIME database gives `.ts` weight 50 for translations and videos, and 40 for TypeScript (#228)."""
    found = ET.parse(MIME / "neodesk-typescript.xml").getroot().find(f"{NAMESPACE}mime-type")  # noqa: S314 - ours
    assert found is not None
    assert found.get("type") == "application/typescript"
    weights = {glob.get("pattern"): int(glob.get("weight", "50")) for glob in found.iter(f"{NAMESPACE}glob")}
    assert weights["*.ts"] > 50
    assert weights["*.tsx"] > 50
