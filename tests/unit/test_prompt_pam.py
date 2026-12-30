# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""The PAM file of the administrator prompt (``data/pam/polkit-1``), run by PAM itself with its own folder.

A wrong password counts as a failed attempt (three lock the account), a prompt that is closed doesn't.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import os
import pwd
from pathlib import Path
from typing import TYPE_CHECKING, ClassVar

import pytest

if TYPE_CHECKING:
    from collections.abc import Sequence
    from ctypes import _CDataType
    from ctypes import _Pointer as Pointer

    type Fields = Sequence[tuple[str, type[_CDataType]] | tuple[str, type[_CDataType], int]]

STACK = Path(__file__).resolve().parents[2] / "data/pam/polkit-1"
PAM_SUCCESS, PAM_AUTH_ERR, PAM_CONV_ERR, PAM_AUTHTOK_ERR = 0, 7, 19, 20
PAM_PROMPT_ECHO_OFF = 1
WRONG = b"not the password of this account"


class Message(ctypes.Structure):
    """``struct pam_message``."""

    _fields_: ClassVar[Fields] = (("style", ctypes.c_int), ("text", ctypes.c_char_p))


class Response(ctypes.Structure):
    """``struct pam_response``."""

    _fields_: ClassVar[Fields] = (("text", ctypes.c_void_p), ("code", ctypes.c_int))


CONVERSATION = ctypes.CFUNCTYPE(
    ctypes.c_int,
    ctypes.c_int,
    ctypes.POINTER(ctypes.POINTER(Message)),
    ctypes.POINTER(ctypes.POINTER(Response)),
    ctypes.c_void_p,
)


class Conversation(ctypes.Structure):
    """``struct pam_conv``."""

    _fields_: ClassVar[Fields] = (("function", CONVERSATION), ("data", ctypes.c_void_p))


def authenticate(config: Path, user: str, answer: bytes | None) -> int:
    """Authenticate ``user`` with the ``polkit-1`` file in ``config``; without an ``answer`` the prompt is closed."""
    pam = ctypes.CDLL(ctypes.util.find_library("pam") or "libpam.so.0")
    libc = ctypes.CDLL(None)
    libc.calloc.restype = libc.strdup.restype = ctypes.c_void_p

    @CONVERSATION
    def converse(
        count: int, messages: Pointer[Pointer[Message]], responses: Pointer[Pointer[Response]], _data: object
    ) -> int:
        prompts = [messages[0][i].style == PAM_PROMPT_ECHO_OFF for i in range(count)]
        if any(prompts) and answer is None:
            return PAM_CONV_ERR
        answers = ctypes.cast(libc.calloc(count, ctypes.sizeof(Response)), ctypes.POINTER(Response))
        for i, prompt in enumerate(prompts):
            answers[i].text = libc.strdup(answer) if prompt else None
        responses[0] = answers
        return PAM_SUCCESS

    handle = ctypes.c_void_p()
    conversation = Conversation(converse, None)
    started = pam.pam_start_confdir(
        b"polkit-1", user.encode(), ctypes.byref(conversation), os.fsencode(config), ctypes.byref(handle)
    )
    assert started == PAM_SUCCESS
    result: int = pam.pam_authenticate(handle, 0)
    pam.pam_end(handle, result)
    return result


@pytest.fixture
def config(tmp_path: Path) -> Path:
    """A PAM folder with the prompt's file; failed attempts are written to its folder ``failed``."""
    folder = tmp_path / "pam.d"
    folder.mkdir()
    (tmp_path / "failed").mkdir()
    text = STACK.read_text(encoding="utf-8")
    assert text.count("pam_faillock.so") == len(("preauth", "authfail", "authsucc"))
    text = text.replace("pam_faillock.so", f"pam_faillock.so dir={tmp_path / 'failed'}")
    (folder / "polkit-1").write_text(text, encoding="utf-8")
    (folder / "system-auth").write_text(
        "".join(f"{kind} required pam_permit.so\n" for kind in ("account", "password", "session")), encoding="utf-8"
    )
    return folder


def failed_attempts(config: Path) -> int:
    """How many bytes of failed attempts there are."""
    return sum(file.stat().st_size for file in (config.parent / "failed").iterdir())


def test_a_closed_prompt_is_not_a_failed_attempt(config: Path) -> None:
    user = pwd.getpwuid(os.getuid()).pw_name
    assert authenticate(config, user, None) == PAM_AUTHTOK_ERR
    assert failed_attempts(config) == 0


def test_a_wrong_password_is_a_failed_attempt(config: Path) -> None:
    user = pwd.getpwuid(os.getuid()).pw_name
    assert authenticate(config, user, WRONG) == PAM_AUTH_ERR
    assert failed_attempts(config) > 0


def test_the_package_brings_the_file_and_leaves_one_of_the_owners() -> None:
    root = STACK.parents[2]
    pkgbuild = (root / "packaging/arch/PKGBUILD").read_text(encoding="utf-8")
    assert 'data/pam/polkit-1 "$pkgdir/usr/share/neodesk/pam-polkit-1"' in pkgbuild
    mark = "# Installed by NeoDesk"
    assert mark in STACK.read_text(encoding="utf-8").splitlines()[1]
    script = (root / "packaging/arch/neodesk.install").read_text(encoding="utf-8")
    assert f"[ ! -e /etc/pam.d/polkit-1 ] || grep -q '^{mark}' /etc/pam.d/polkit-1" in script
    assert f"grep -qs '^{mark}' /etc/pam.d/polkit-1" in script
