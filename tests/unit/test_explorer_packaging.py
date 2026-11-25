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
    assert found["MimeType"] == "inode/directory;"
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
    # the icons go where the program looks for them: ../share/neodesk/explorer/icons from /usr/bin
    icons = (ROOT / "crates" / "neodesk-explorer" / "src" / "icons.rs").read_text(encoding="utf-8")
    assert 'const INSTALLED: &str = "../share/neodesk/explorer/icons";' in icons
    assert '"$pkgdir/usr/share/neodesk/explorer/icons/hicolor/scalable/actions"' in text
    assert "find hicolor -name '*.png'" in text, "the sections' pictures, at their sizes"


def test_the_package_claims_no_file_manager_service() -> None:
    installs = [line for line in PKGBUILD.read_text(encoding="utf-8").splitlines() if "install " in line]
    assert not [line for line in installs if "dbus-1" in line or "FileManager1" in line]
