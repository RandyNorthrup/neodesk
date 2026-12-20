# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer shows no Files branding (the branding rule, AC-FILES-6-5's scan): tests/explorer_branding.py.

The rule is checked on phrases written here, the Rust string reader on Rust written here (comments, doc comments,
attributes, char literals and raw strings), and then the tree as it is: it must have no violation, and a copy of
it with an "About Files" label added must be caught.
"""

import shutil
from pathlib import Path

import pytest

from tests import explorer_branding as branding


@pytest.mark.parametrize(
    "text",
    [
        "About Files",
        "Files",
        "Thanks for using Files!",
        "Files Community",
        "files community",
        "Visit files.community",
        "https://github.com/files-community/Files",
        "Join us on https://discord.gg/files",
        "Help translate on https://crowdin.com/project/files",
        "Rate us on https://apps.microsoft.com/detail/9nghp3dx8hdx",
    ],
)
def test_branding_is_refused(text: str) -> None:
    assert branding.branding_violations(text)


@pytest.mark.parametrize(
    "text",
    [
        "File Explorer",
        "Files & folders",
        "Files and folders",
        "All Files (*.*)",
        "Show hidden files",
        "3 files selected",
        "Copying 12 files to Documents",
        "Recently opened files",
        "Profiles",  # a word containing the letters, not the word
        "FilesystemError",
    ],
)
def test_ordinary_words_are_allowed(text: str) -> None:
    assert branding.branding_violations(text) == []


def test_an_allowed_phrase_does_not_excuse_another_mention() -> None:
    assert len(branding.branding_violations("Files & folders in Files")) == 1


RUST = r"""// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Translated from files-community/Files 802ee68: src/Files.App/Views/MainPage.xaml (MIT)

//! A module about Files' main page.
/* a block /* nested */ comment naming Files */
#[allow(clippy::too_many_lines, reason = "as Files does it")]
fn label<'a>(name: &'a str) -> String {
    let quote = '"';
    let escaped = '\'';
    let unicode = '\u{1F600}';
    let raw = r#"Raw "quoted" text"#;
    let bytes = br"bytes";
    format!("{name}: {}", "File Explorer")
}
"""


def test_only_string_literals_are_read_from_rust() -> None:
    assert list(branding.rust_strings(RUST)) == ['Raw "quoted" text', "bytes", "{name}: {}", "File Explorer"]


def test_the_tree_shows_no_branding() -> None:
    assert branding.violations() == []


def test_a_label_naming_files_is_caught(tmp_path: Path) -> None:
    copy = tmp_path / "tree"
    shutil.copytree(branding.RUST_SOURCES, copy / branding.RUST_SOURCES.relative_to(branding.ROOT))
    lib = copy / branding.RUST_SOURCES.relative_to(branding.ROOT) / "lib.rs"
    lib.write_text(lib.read_text(encoding="utf-8") + '\npub const ABOUT: &str = "About Files";\n', encoding="utf-8")
    found = branding.violations(copy)
    assert len(found) == 1
    assert found[0].startswith("crates/neodesk-explorer/src/lib.rs: names the product Files")
