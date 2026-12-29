# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A window on the screen is not yet a working program (issue #183). Every case was seen in a real test run."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from benchmarks import window_proof

WINE = {"explorer.exe", "winedbg.exe"}
TRAY = {"address": "0x1", "title": "", "wm_class": "explorer.exe", "width": 166, "height": 52}


def _window(title: str, program: str, width: int, height: int) -> dict[str, Any]:
    return {"address": title + program, "title": title, "wm_class": program, "width": width, "height": height}


def test_the_programs_own_window_is_found_next_to_the_tray_window_of_wine() -> None:
    own = _window("tester - BeeBEEP", "beebeep.exe", 1268, 788)
    assert window_proof.judge([own, TRAY], WINE, []) == (own, "pass")


@pytest.mark.parametrize(
    ("windows", "shown", "reason"),
    [
        ([TRAY], [], "no_window_of_its_own"),
        ([_window("", "syncbackfree.exe", 1, 1)], [], "no_window_of_its_own"),
        ([_window("Error", "yakc.exe", 360, 193)], ["(task dialog)"], "error_message"),
        (
            [
                _window("Error", "wifiman-desktop.exe", 360, 193),
                _window("WiFiman Desktop", "wifiman-desktop.exe", 1268, 788),
            ],
            ["(task dialog)"],
            "error_message",
        ),
        ([_window("Error \u2013 WinSCP", "winscp.exe", 361, 142)], [], "error_message"),
        ([_window("PDXC 2.3.0 Setup", "pdxc_v2.3.0_setup.exe", 503, 393)], [], "installer_only"),
        ([_window("Select Setup Install Mode", "ra-2.0.3.1.tmp", 360, 242)], [], "installer_only"),
        (
            [_window("mpvnet.exe", "mpvnet.exe", 310, 212)],
            ["You must install .NET Desktop Runtime to run this application."],
            "message_only",
        ),
    ],
)
def test_other_windows_do_not_prove_a_program(windows: list[dict[str, Any]], shown: list[str], reason: str) -> None:
    assert window_proof.judge(windows, WINE, shown) == (None, reason)


def test_a_message_next_to_the_main_window_is_allowed() -> None:
    main = _window("Sublime Text", "sublime_text.exe", 950, 515)
    tip = _window("Tip", "sublime_text.exe", 300, 120)
    assert window_proof.judge([tip, main], WINE, ["Did you know?"]) == (main, "pass")


def test_the_texts_of_message_boxes_are_read_from_wines_log() -> None:
    log = (
        "MESA-EGL: warning: DRI3 error: Could not get DRI3 device\n"
        '00f0:trace:msgbox:MSGBOX_OnInit L"Hello \\"you\\"\\nfrom a message box"\n'
        "0124:trace:taskdialog:TaskDialogIndirect 000000000011F0A0, 000000000011F06C, 0000000000000000, 0\n"
        "0124:trace:taskdialog:taskdialog_proc hwnd 0001005A, msg 0x0030, wparam 0, lparam 1\n"
    )
    assert window_proof.messages(log) == ['Hello \\"you\\" from a message box', "(task dialog)"]


def test_wines_own_programs_are_read_from_the_prefix(tmp_path: Path) -> None:
    for name in ("windows/explorer.exe", "windows/system32/WineDbg.exe", "Program Files/App/app.exe"):
        path = tmp_path / "drive_c" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    assert window_proof.programs_of_wine(tmp_path) == WINE


def test_an_error_that_follows_the_start_picture_is_seen(monkeypatch: pytest.MonkeyPatch) -> None:
    clock = [0.0]
    monkeypatch.setattr(window_proof.time, "monotonic", lambda: clock[0])
    monkeypatch.setattr(window_proof.time, "sleep", lambda seconds: clock.__setitem__(0, clock[0] + seconds))
    splash, error = _window("Loading", "app.exe", 500, 155), _window("Error", "app.exe", 360, 193)
    assert window_proof.settled(lambda: [splash] if clock[0] < 2 else [error]) == [error]


def test_names_are_removed_from_titles(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("USER", "tester")
    assert window_proof.without_names("tester - BeeBEEP") == "<name> - BeeBEEP"


@pytest.mark.parametrize(
    ("title", "reason"),
    [
        ("HandBrake.exe", "message_only"),
        ("No ROMs found", "message_only"),
        ("Error \u2013 WinSCP", "error_message"),
        ("Setup - Paint", "installer_only"),
        ("WinSCP", ""),
        ("new 1 - Notepad++", ""),
        ("C:\\tools\\app.exe - Dependencies", ""),
    ],
)
def test_the_title_of_a_message_is_not_the_program(title: str, reason: str) -> None:
    assert window_proof.problem_with_title(title) == reason
