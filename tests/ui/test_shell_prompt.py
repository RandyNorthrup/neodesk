# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native agent prompt (prompt_behaviour, prompt_show and test_prompt re-expressed outside-in).

AC-NETWORK-1 (the password prompt): it asks one thing at a time, answers once, is fully named, and looks as the
Python prompt does. A test program (crates/neodesk-shell/examples/prompt_demo.rs) asks it the scenario's questions;
the tests answer with real keys and clicks and read its answers from what it prints.
"""

import json
from pathlib import Path

import pytest

from tests.ui.shell_driver import Shell, running, wait_for
from tests.ui.shell_goldens import PROMPT, PROMPT_DEMO, capture_prompt, compare, load, save

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

DEMO = str(PROMPT_DEMO)
TOLERANCE = 2


def answers(shell: Shell) -> list[object]:
    """Every answer the prompt has given so far."""
    return [json.loads(line[len("answer ") :]) for line in shell.output().splitlines() if line.startswith("answer ")]


def focused(shell: Shell) -> list[tuple[str, str]]:
    """The focused elements' names and roles."""
    return [(str(n["name"]), str(n["role"])) for n in shell.tree() if n["focused"] and n["showing"]]


def test_the_prompt_asks_one_thing_at_a_time_and_answers_once(tmp_path: Path) -> None:
    with running(tmp_path, command=[DEMO, "behaviour"], ready_line="ready") as shell:
        assert wait_for(lambda: bool(shell.showing("Password", "password text"))), "the prompt is shown"
        assert focused(shell) == [("Password", "password text")], "the secret field has the keyboard"
        assert shell.showing("Wi-Fi: enter the password")
        assert not shell.showing("Enter the PIN"), "later requests wait their turn"
        shell.type("correct horse")
        shell.key("Return")
        saved = {"values": {"psk": "correct horse"}, "remember": True}
        assert wait_for(lambda: answers(shell) == [saved]), "Enter answers with the text and the switch"
        assert wait_for(lambda: bool(shell.showing("Enter the PIN"))), "the next request follows"
        pin = shell.showing("PIN", "text")
        assert [n["text"] for n in pin] == ["0000"], "a plain field shows its suggested value"
        assert not shell.showing("Save password"), "no switch when nothing can be saved"
        assert shell.act("Pair", "button")
        assert wait_for(lambda: answers(shell)[1:] == [{"values": {"pin": "0000"}, "remember": False}]), (
            "the button answers too"
        )
        assert wait_for(lambda: focused(shell) == [("Pair", "button")]), "a question without fields focuses its button"
        shell.type("a")
        assert not wait_for(lambda: len(answers(shell)) > 2, timeout=0.5), "other keys are left alone"
        shell.key("Escape")
        assert wait_for(lambda: answers(shell)[2:] == [None]), "Escape cancels"
        assert wait_for(lambda: bool(shell.showing("VPN password"))), "and the next request follows"
        shell.tell("withdraw gone")
        assert wait_for(lambda: not shell.showing("Password")), "a withdrawn request closes"
        assert len(answers(shell)) == 3, "without an answer"
        shell.tell("ask wifi")
        assert wait_for(lambda: bool(shell.showing("Wi-Fi: enter the password")))
        shell.tell("withdraw pin")  # not queued any more: nothing happens
        assert shell.act("Cancel", "button")
        assert wait_for(lambda: answers(shell)[3:] == [None]), "Cancel answers None"
        assert wait_for(lambda: not shell.showing("Wi-Fi: enter the password")), "and the prompt goes"


def test_every_prompt_control_is_named(tmp_path: Path) -> None:
    with running(tmp_path, command=[DEMO, "show"], ready_line="ready") as shell:
        assert wait_for(lambda: bool(shell.showing("Connect", "button")))
        interactive = [n for n in shell.tree() if n["showing"] and n["focusable"]]
        names = {str(n["name"]) for n in interactive}
        assert {"User name", "Password", "Save password", "Cancel", "Connect"} <= names, names
        assert "password text" in {n["role"] for n in interactive}, "secret fields are checked too"
        assert [n for n in interactive if not n["name"]] == []


def test_the_prompt_looks_like_the_reference(tmp_path: Path) -> None:
    native = capture_prompt(tmp_path, [DEMO, "show"], "ready")
    save(native, tmp_path / "prompt-vpn.png")
    difference = compare(load(PROMPT), native, TOLERANCE)
    assert difference.pixels == 0, f"{tmp_path / 'prompt-vpn.png'}: {difference}"
