# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's branding rule: no text it can show names Files, Files Community or their sites (AC-FILES-6-5).

The owner, 2026-11-23: "make sure all of the files links and branding and about stuff goes away we will call it
file explorer in OS" (docs/native/files-port.md, "The branding rule"). :func:`branding_violations` is the rule, used
on every string File Explorer can show: the string literals of its Rust sources (comments, doc comments, attributes
and the licence headers are not shown and are not read), the generated stylesheet, its icons' titles and its
desktop entry and units. The UI tests use the same function on every rendered surface's accessible names.

What is refused:

- "Files Community" and "files.community", in any case;
- links to Files' places: github.com/files-community, the Discord, Crowdin and the Microsoft Store listing;
- the product name: the word "Files" with a capital F standing alone (a whole word), unless it is part of one of
  :data:`ALLOWED_PHRASES`, ordinary English or Windows wording where "Files" is the common noun at the start of a
  label. The allowlist is explicit: a new phrase is added here with its reason, never matched loosely.

``python -m tests.explorer_branding`` prints every violation in the tree and exits non-zero when there is one.
"""

import re
import sys
from collections.abc import Iterator
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUST_SOURCES = ROOT / "crates" / "neodesk-explorer" / "src"
STYLESHEET = RUST_SOURCES / "style" / "fluent.css"
ICONS = ROOT / "crates" / "neodesk-explorer" / "icons"
SHIPPED_FOLDERS = (ROOT / "data", ROOT / "packaging")
SHIPPED_NAME = re.compile(r"explorer", re.IGNORECASE)  # File Explorer's desktop entry, units and service files
COMMUNITY = re.compile(r"files\s*community|files\.community|files-community", re.IGNORECASE)
LINKS = re.compile(
    r"github\.com/files-community|discord\.(gg|com)/|crowdin\.com|apps\.microsoft\.com|microsoft\.com/store",
    re.IGNORECASE,
)
PRODUCT = re.compile(r"\bFiles\b")
# Phrases where a capitalised "Files" is the common noun, not the product (each as Windows or Files words it):
ALLOWED_PHRASES = (
    "Files & folders",  # Settings > Files & folders, the page's name in Files and in Explorer's Folder Options
    "Files and folders",  # the same page as Explorer's dialog words it
    "All Files",  # a file filter's name ("All Files (*.*)")
    "Files to delete",  # Windows' Disk Cleanup's list heading (OPS-39)
    "Delete Files",  # Windows' Disk Cleanup's confirming button (OPS-39)
)
SVG_TITLE = re.compile(r"<title>(.*?)</title>", re.DOTALL)
CSS_COMMENT = re.compile(r"/\*.*?\*/", re.DOTALL)
RAW_STRING = re.compile(r'r(#*)"')
CHAR_LITERAL = re.compile(r"'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'")


def branding_violations(text: str) -> list[str]:
    """What in ``text`` breaks the branding rule (empty when nothing does)."""
    found = [f"names Files Community: {m.group(0)!r}" for m in COMMUNITY.finditer(text)]
    found += [f"links to Files' places: {m.group(0)!r}" for m in LINKS.finditer(text)]
    allowed = [(m.start(), m.end()) for phrase in ALLOWED_PHRASES for m in re.finditer(re.escape(phrase), text)]
    for match in PRODUCT.finditer(text):
        if not any(start <= match.start() < end for start, end in allowed):
            found.append(f"names the product Files: {text[max(0, match.start() - 20) : match.end() + 20]!r}")
    return found


def _skip_comment(source: str, at: int) -> int:
    """The end of the comment starting at ``at`` (``//`` to the line's end, ``/* */`` nested as Rust nests them)."""
    if source.startswith("//", at):
        end = source.find("\n", at)
        return len(source) if end < 0 else end
    depth, at = 1, at + 2
    while at < len(source) and depth:
        if source.startswith("/*", at):
            depth, at = depth + 1, at + 2
        elif source.startswith("*/", at):
            depth, at = depth - 1, at + 2
        else:
            at += 1
    return at


def _string_end(source: str, at: int) -> int:
    """The index just after the closing quote of the ordinary string starting at ``at`` (escapes honoured)."""
    at += 1
    while at < len(source):
        if source[at] == "\\":
            at += 2
            continue
        if source[at] == '"':
            return at + 1
        at += 1
    return at


def _attribute_end(source: str, at: int) -> int:
    """The end of the attribute ``#[…]`` or ``#![…]`` starting at ``at`` (brackets and strings inside honoured)."""
    at = source.index("[", at) + 1
    depth = 1
    while at < len(source) and depth:
        char = source[at]
        if char == '"':
            at = _string_end(source, at)
            continue
        depth += {"[": 1, "]": -1}.get(char, 0)
        at += 1
    return at


def _char_literal_end(source: str, at: int) -> int | None:
    """The end of the char literal opened by the ``'`` at ``at`` (a quote, an escape), None for a lifetime."""
    match = CHAR_LITERAL.match(source, at)
    return match.end() if match else None


def _starts_token(source: str, at: int) -> bool:
    """Whether ``at`` starts a token (a raw string's ``r``, or ``br``'s), not the end of an identifier."""
    before = source[at - 1] if at else " "
    if before == "b":
        before = source[at - 2] if at > 1 else " "
    return not (before.isalnum() or before == "_")


def rust_strings(source: str) -> Iterator[str]:
    """The string literals of Rust ``source`` (ordinary and raw), outside comments and attributes."""
    at = 0
    while at < len(source):
        if source.startswith(("//", "/*"), at):
            at = _skip_comment(source, at)
        elif source.startswith(("#[", "#!["), at):
            at = _attribute_end(source, at)
        elif source[at] == "'" and (end := _char_literal_end(source, at)) is not None:
            at = end
        elif (raw := RAW_STRING.match(source, at)) and _starts_token(source, at):
            close = '"' + raw.group(1)
            end = source.find(close, raw.end())
            end = len(source) if end < 0 else end
            yield source[raw.end() : end]
            at = end + len(close)
        elif source[at] == '"':
            end = _string_end(source, at)
            yield source[at + 1 : end - 1]
            at = end
        else:
            at += 1


def shown_texts(root: Path = ROOT) -> Iterator[tuple[str, str]]:
    """Every text File Explorer can show, with where it is: (place, text)."""
    sources = root / RUST_SOURCES.relative_to(ROOT)
    for path in sorted(sources.rglob("*.rs")):
        for text in rust_strings(path.read_text(encoding="utf-8")):
            yield str(path.relative_to(root)), text
    stylesheet = root / STYLESHEET.relative_to(ROOT)
    if stylesheet.is_file():
        yield str(stylesheet.relative_to(root)), CSS_COMMENT.sub("", stylesheet.read_text(encoding="utf-8"))
    for path in sorted((root / ICONS.relative_to(ROOT)).rglob("*.svg")):
        for title in SVG_TITLE.findall(path.read_text(encoding="utf-8")):
            yield str(path.relative_to(root)), title
    for folder in SHIPPED_FOLDERS:
        for path in sorted((root / folder.relative_to(ROOT)).rglob("*")):
            if path.is_file() and SHIPPED_NAME.search(path.name):
                yield str(path.relative_to(root)), path.read_text(encoding="utf-8")


def violations(root: Path = ROOT) -> list[str]:
    """Every branding violation in the tree at ``root``, with where it is."""
    return [f"{place}: {problem}" for place, text in shown_texts(root) for problem in branding_violations(text)]


def main() -> int:
    """Print the tree's violations; non-zero when there is one."""
    found = violations()
    for line in found:
        print(line)  # noqa: T201 - the command's output
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
