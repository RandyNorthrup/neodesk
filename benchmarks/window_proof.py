# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Decide whether the windows on the screen prove that a program runs (issue #183).

A window alone proves nothing. It can belong to Wine itself (the tray window of ``explorer.exe``), it can be a
message that something is missing, or it can be the first page of an installer.
"""

from __future__ import annotations

import os
import re
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any

MIN_WIDTH = 60
MIN_HEIGHT = 40
CALM_SECS = 3.0
MAX_WAIT_SECS = 15.0
#: Wine writes down every message box with its text, and every task dialog.
WINE_LOG = "-all,+msgbox,+taskdialog"

_ERROR_TITLE = re.compile(
    r"\berror\b|\bexception\b|\bcrash(?:ed)?\b|\bfail(?:ed|ure)\b|\bnot found\b|\bmissing\b|entry point|"
    r"wine debugger|visual c\+\+ runtime",
    re.IGNORECASE,
)
_SETUP_TITLE = re.compile(r"\bsetup\b|\binstall(?:er|ation|shield)?\b|\buninstall\b", re.IGNORECASE)
#: A message about a missing part has the name of the program file as its title, as in ".NET Desktop Runtime".
_FILE_TITLE = re.compile(r"\S+\.(?:exe|ahk)|no \w+ found", re.IGNORECASE)
_MESSAGE_BOX = re.compile(r'trace:msgbox:\w+ L"(?P<text>(?:[^"\\]|\\.)*)"')
_TASK_DIALOG = re.compile(r"trace:taskdialog:TaskDialog(?:Indirect)?\b")


def programs_of_wine(prefix: Path) -> set[str]:
    """Return the names of the programs that Wine brings along, such as ``explorer.exe``."""
    return {path.name.lower() for path in (prefix / "drive_c" / "windows").rglob("*.exe")}


def messages(wine_log: str) -> list[str]:
    """Return the texts of the message boxes that Wine has written down, and one entry for each task dialog."""
    texts = [match["text"].replace("\\n", " ").replace("\\r", "") for match in _MESSAGE_BOX.finditer(wine_log)]
    return texts + ["(task dialog)"] * len(_TASK_DIALOG.findall(wine_log))


def without_names(title: str) -> str:
    """Remove the names of the user and the computer from a window title."""
    for name in (os.environ.get("USER", ""), os.uname().nodename):
        if name:
            title = re.sub(rf"\b{re.escape(name)}\b", "<name>", title)
    return title


def problem_with_title(title: str) -> str:
    """Return why a window with this title does not show the program, or an empty text."""
    if _ERROR_TITLE.search(title):
        return "error_message"
    if _SETUP_TITLE.search(title):
        return "installer_only"
    return "message_only" if _FILE_TITLE.fullmatch(title.strip()) else ""


def judge(windows: list[dict[str, Any]], foreign: set[str], shown: list[str]) -> tuple[dict[str, Any] | None, str]:
    """Return the window that proves the program, or ``None`` and the reason why none of them does.

    ``foreign`` are the names of Wine's own programs, ``shown`` the messages from Wine's log.
    """
    own = [
        window
        for window in windows
        if str(window.get("wm_class", "")).lower() not in foreign
        and int(window.get("width", 0)) >= MIN_WIDTH
        and int(window.get("height", 0)) >= MIN_HEIGHT
    ]
    if not own:
        return None, "no_window_of_its_own"
    problems = {problem_with_title(str(window.get("title", ""))) for window in own}
    for reason in ("error_message", "installer_only"):
        if reason in problems:
            return None, reason
    if problems == {"message_only"} or len(own) <= len(shown):
        return None, "message_only"
    return max(own, key=lambda window: int(window["width"]) * int(window["height"])), "pass"


def settled(windows: Callable[[], list[dict[str, Any]]]) -> list[dict[str, Any]]:
    """Wait until the windows stay the same for a while, and return them.

    The first window is often only a start picture, and an error can follow it.
    """

    def state() -> list[tuple[Any, ...]]:
        return [tuple(window.get(key) for key in ("address", "title", "width", "height")) for window in current]

    end = time.monotonic() + MAX_WAIT_SECS
    current = windows()
    before, since = state(), time.monotonic()
    while time.monotonic() < end and time.monotonic() - since < CALM_SECS:
        time.sleep(0.25)
        current = windows()
        if state() != before:
            before, since = state(), time.monotonic()
    return current
