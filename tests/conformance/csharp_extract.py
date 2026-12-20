# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Cut members and statement blocks out of C# source, verbatim, so Files' own code runs in the conformance harness.

Files' platform-neutral helpers often sit in files that also hold Windows-only code (a ``FilesystemHelpers`` method
next to COM calls), so a whole file cannot be compiled on Linux. ``tests/conformance/make_files_cases.py`` takes the
neutral members out of such a file with :func:`member` and a statement run out of a method body with :func:`block`,
unchanged except for declared substitutions (:func:`substitute`), each of which must match exactly once.

The scanner knows C#'s lexical structure only as far as finding where a member ends needs: comments, character
literals and the string forms Files uses (regular, verbatim ``@"..."``, interpolated ``$"..."`` with nested
expressions and strings, and their combinations).
"""

from dataclasses import dataclass
from typing import NoReturn


class ExtractError(ValueError):
    """The source does not hold what the extraction expects (an anchor missing or not unique, unbalanced text)."""


OPEN = {"(": ")", "[": "]", "{": "}"}
CLOSE = {v: k for k, v in OPEN.items()}


@dataclass
class _Scanner:
    text: str
    at: int = 0

    def peek(self, offset: int = 0) -> str:
        index = self.at + offset
        return self.text[index] if index < len(self.text) else ""

    def fail(self, why: str) -> NoReturn:
        line = self.text.count("\n", 0, self.at) + 1
        msg = f"{why} at line {line}"
        raise ExtractError(msg)

    def skip_comment(self) -> bool:
        """Skip a comment starting here; False when there is none."""
        if self.peek() == "/" and self.peek(1) == "/":
            end = self.text.find("\n", self.at)
            self.at = len(self.text) if end < 0 else end
            return True
        if self.peek() == "/" and self.peek(1) == "*":
            end = self.text.find("*/", self.at + 2)
            if end < 0:
                self.fail("unterminated comment")
            self.at = end + 2
            return True
        return False

    def skip_char(self) -> None:
        """Skip a character literal starting at the quote."""
        self.at += 1
        while self.peek() != "'":
            if not self.peek():
                self.fail("unterminated character literal")
            self.at += 2 if self.peek() == "\\" else 1
        self.at += 1

    def skip_string(self) -> bool:
        """Skip a string literal starting here (any prefix); False when there is none."""
        prefix = 0
        while self.peek(prefix) in {"$", "@"} and prefix < 2:
            prefix += 1
        if self.peek(prefix) != '"':
            return False
        marks = self.text[self.at : self.at + prefix]
        self.at += prefix + 1
        self._string_body(verbatim="@" in marks, interpolated="$" in marks)
        return True

    def _string_body(self, *, verbatim: bool, interpolated: bool) -> None:
        while True:
            char = self.peek()
            if not char or (char == "\n" and not verbatim):
                self.fail("unterminated string")
            if verbatim and char == '"' and self.peek(1) == '"':
                self.at += 2
            elif char == '"':
                self.at += 1
                return
            elif (char == "\\" and not verbatim) or (interpolated and char in "{}" and self.peek(1) == char):
                self.at += 2
            elif interpolated and char == "{":
                self.at += 1
                self.skip_balanced("{")
            else:
                self.at += 1

    def skip_balanced(self, opener: str) -> None:
        """Skip up to and including the bracket closing ``opener`` (just passed)."""
        stack = [OPEN[opener]]
        while stack:
            char = self.peek()
            if not char:
                self.fail(f"unbalanced {opener}")
            if self.skip_comment() or self.skip_string():
                continue
            if char == "'":
                self.skip_char()
                continue
            if char in OPEN:
                stack.append(OPEN[char])
            elif char in CLOSE:
                if char != stack[-1]:
                    self.fail(f"{char} closes {stack[-1]}")
                stack.pop()
            self.at += 1

    def to_terminator(self) -> None:
        """Skip a declaration's rest: a block, or text up to a ``;`` outside brackets (both included)."""
        while True:
            char = self.peek()
            if not char:
                self.fail("declaration without an end")
            if self.skip_comment() or self.skip_string():
                continue
            if char == "'":
                self.skip_char()
            elif char == ";":
                self.at += 1
                return
            elif char == "{" and self._starts_body():
                self.at += 1
                self.skip_balanced("{")
                return
            elif char in OPEN:
                self.at += 1
                self.skip_balanced(char)
            else:
                self.at += 1

    def _starts_body(self) -> bool:
        """Whether the ``{`` here opens a body (a method's or property's), not an initializer after ``=``/``=>``."""
        before = self.text[: self.at].rstrip()
        return not before.endswith(("=", "=>", "new()", "new"))


def _unique(text: str, anchor: str, what: str) -> int:
    count = text.count(anchor)
    if count != 1:
        msg = f"{what} {anchor!r} found {count} times, expected once"
        raise ExtractError(msg)
    return text.index(anchor)


def _line_start(text: str, at: int) -> int:
    return text.rfind("\n", 0, at) + 1


def member(text: str, signature: str) -> str:
    """The whole declaration starting with ``signature`` (its line, attributes excluded), up to its end."""
    start = _unique(text, signature, "member")
    scanner = _Scanner(text, start + len(signature))
    scanner.to_terminator()
    return text[_line_start(text, start) : scanner.at]


def block(text: str, first: str, last: str) -> str:
    """The text from the line holding ``first`` to the end of ``last``, both unique, ``last`` after ``first``."""
    start = _unique(text, first, "block start")
    end = _unique(text, last, "block end")
    if end < start:
        msg = f"block end {last!r} comes before its start {first!r}"
        raise ExtractError(msg)
    return text[_line_start(text, start) : end + len(last)]


def substitute(text: str, replacements: dict[str, str]) -> str:
    """``text`` with each key replaced by its value; every key must occur exactly once."""
    for old, new in replacements.items():
        _unique(text, old, "substitution")
        text = text.replace(old, new)
    return text


def usings(text: str) -> list[str]:
    """The ``using`` directives at the top of a file, in order."""
    return [line.strip() for line in text.splitlines() if line.startswith("using ") and line.rstrip().endswith(";")]


def namespace(text: str) -> str:
    """The file's namespace (block or file-scoped)."""
    for line in text.splitlines():
        if line.startswith("namespace "):
            return line.removeprefix("namespace ").strip().rstrip(";").strip()
    msg = "no namespace declaration"
    raise ExtractError(msg)
