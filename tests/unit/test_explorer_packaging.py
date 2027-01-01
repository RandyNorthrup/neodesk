# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's packaging: its program, resident unit and desktop entry, and no claim on FileManager1.

The system-wide `org.freedesktop.FileManager1` activation file stays Thunar's until Thunar is removed (two files for one
name in /usr/share/dbus-1/services leave the bus to pick one); `neodesk migrate --explorer` writes a per-user one.
"""

import configparser
import re
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).parents[2]
PKGBUILD = ROOT / "packaging" / "arch" / "PKGBUILD"
ENTRY = ROOT / "data" / "applications" / "org.neodesk.FileExplorer.desktop"
VALIDATE_TIMEOUT_S = 30


def entry() -> configparser.SectionProxy:
    parsed = configparser.ConfigParser(interpolation=None, strict=True)
    parsed.optionxform = str  # type: ignore[assignment,method-assign]  # desktop entry keys are case-sensitive
    parsed.read(ENTRY, encoding="utf-8")
    return parsed["Desktop Entry"]


def test_the_entry_is_file_explorer_and_opens_folders() -> None:
    found = entry()
    assert found["Name"] == "File Explorer"
    assert found["Exec"] == "neodesk explorer %U"
    mimes = [m for m in found["MimeType"].split(";") if m]
    assert "inode/directory" in mimes
    assert "application/x-cd-image" in mimes
    assert "FileManager" in found["Categories"].split(";")
    assert found["StartupWMClass"] == "org.neodesk.FileExplorer"


def test_the_entry_carries_no_files_branding() -> None:
    text = ENTRY.read_text(encoding="utf-8")
    assert not re.search(r"\bFiles\b|files\.community|files-community", text), text


def test_desktop_file_validate_accepts_the_entry() -> None:
    validate = shutil.which("desktop-file-validate")
    if validate is None:
        pytest.skip("desktop-file-validate is not installed")
    checked = subprocess.run(  # noqa: S603 - the freedesktop checker on our own file
        [validate, str(ENTRY)], capture_output=True, text=True, timeout=VALIDATE_TIMEOUT_S, check=False
    )
    assert checked.returncode == 0, checked.stdout + checked.stderr
    assert checked.stdout == "", checked.stdout  # not even a hint


def test_the_package_installs_the_program_unit_and_entry() -> None:
    text = PKGBUILD.read_text(encoding="utf-8")
    assert 'install -Dm755 target/release/neodesk-explorer "$pkgdir/usr/bin/neodesk-explorer"' in text
    assert '"$pkgdir/usr/lib/systemd/user/neodesk-explorer.service"' in text
    assert '"$pkgdir/usr/share/applications/org.neodesk.FileExplorer.desktop"' in text
    assert 'install -Dm644 -t "$pkgdir/usr/share/icons/hicolor/scalable/apps"' in text
    assert "data/icons/hicolor/scalable/apps/org.neodesk.*.svg" in text
    assert (ROOT / "data" / "icons" / "hicolor" / "scalable" / "apps" / "org.neodesk.FileExplorer.svg").is_file()
    assert (ROOT / "data" / "icons" / "hicolor" / "scalable" / "apps" / "org.neodesk.FileExplorer.svg").is_file()
    # the icons go where the program looks for them: ../share/neodesk/explorer/icons from /usr/bin
    icons = (ROOT / "crates" / "neodesk-explorer" / "src" / "icons.rs").read_text(encoding="utf-8")
    assert 'const INSTALLED: &str = "../share/neodesk/explorer/icons";' in icons
    assert '"$pkgdir/usr/share/neodesk/explorer/icons/hicolor/scalable/actions"' in text
    assert "find hicolor -name '*.png'" in text, "the sections' pictures, at their sizes"
    # the text face, where the program looks for it, with its licence beside it
    fonts = (ROOT / "crates" / "neodesk-explorer" / "src" / "fonts.rs").read_text(encoding="utf-8")
    assert 'pub const INSTALLED: &str = "../share/neodesk/explorer/fonts";' in fonts
    shipped = [line for line in fonts.splitlines() if line.startswith("pub const FACES:")]
    assert shipped, "fonts.rs names its faces"
    for face in re.findall(r'"([^"]+\.ttf)"', shipped[0]):
        assert (ROOT / "crates" / "neodesk-explorer" / "fonts" / face).is_file(), f"{face} is not in the crate"
    assert '-t "$pkgdir/usr/share/neodesk/explorer/fonts" crates/neodesk-explorer/fonts/*.ttf' in text
    assert "crates/neodesk-explorer/fonts/OFL.txt" in text, "the faces' licence goes with them"


def test_the_package_claims_no_file_manager_service() -> None:
    installs = [line for line in PKGBUILD.read_text(encoding="utf-8").splitlines() if "install " in line]
    assert not [line for line in installs if "FileManager1" in line]


def test_the_package_installs_the_file_chooser_portal_backend() -> None:
    text = PKGBUILD.read_text(encoding="utf-8")
    assert '"$pkgdir/usr/share/xdg-desktop-portal/portals/neodesk.portal"' in text
    assert '"$pkgdir/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.neodesk.service"' in text
    portal = (ROOT / "data" / "portals" / "neodesk.portal").read_text(encoding="utf-8")
    assert "DBusName=org.freedesktop.impl.portal.desktop.neodesk" in portal
    assert "org.freedesktop.impl.portal.FileChooser;" in portal
    service = (ROOT / "data" / "dbus" / "org.freedesktop.impl.portal.desktop.neodesk.service").read_text(
        encoding="utf-8"
    )
    assert "Name=org.freedesktop.impl.portal.desktop.neodesk" in service
    assert "Exec=/usr/bin/neodesk-explorer" in service


def test_apps_get_dark_mode_and_accent_color_from_neodesk() -> None:
    """NeoDesk's Settings portal comes first (#412), and File Explorer, which answers, never waits for itself."""
    data = ROOT / "data" / "portals"
    routes = (data / "neodesk-portals.conf").read_text(encoding="utf-8").splitlines()
    assert "org.freedesktop.impl.portal.Settings=neodesk;gtk" in routes
    assert "org.freedesktop.impl.portal.Settings;" in (data / "neodesk.portal").read_text(encoding="utf-8")
    main = (ROOT / "crates" / "neodesk-explorer" / "src" / "main.rs").read_text(encoding="utf-8")
    assert main.index("gtk::disable_portals();") < main.index("gtk::init().is_err()")


def test_the_package_is_pure_native_rust_with_no_python_dependencies() -> None:
    """Phase 6B: shipped Arch package installs only compiled Rust binaries with zero Python runtime deps."""
    text = PKGBUILD.read_text(encoding="utf-8")
    for forbidden in ("'python'", "'python-gobject'", "'python-cairo'", "'python-tomli-w'", "python -m build"):
        assert forbidden not in text, f"Python runtime/build dependency still present in PKGBUILD: {forbidden}"
    assert "makedepends=('rust')" in text
    assert "'cairo'" in text


def test_the_package_installs_the_viewer_desktop_entry() -> None:
    """The Arch package installs NeoDesk Image Viewer's desktop entry."""
    text = PKGBUILD.read_text(encoding="utf-8")
    assert '"$pkgdir/usr/share/applications/org.neodesk.ImageViewer.desktop"' in text
