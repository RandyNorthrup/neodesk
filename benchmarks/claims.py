# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Compare what NeoDesk says in public with what the test records show.

A number in the README, the wiki or on the compatibility site must come from the records in
``docs/compat-index``. ``tests/unit/test_public_claims.py`` runs these checks in CI.
"""

from __future__ import annotations

import re
from typing import Any

# A program that answers a question for its version with one of these did not show that it works.
_ERROR_TEXT = re.compile(
    r"""^\W*(?:
        dbus\[\d+\]:\ arguments\ to\ dbus
        | error\b
        | traceback\b
        | fatal\ error\b
        | (?:incorrect|wrong)\ usage\b
        | (?:must|need\ to)\ (?:run\ as|be)\ root\b
        | missing\ (?!.*\busage:)
        | .{0,60}?(?:
            (?:unknown|unrecogni[sz]ed|invalid|unexpected|unsupported|illegal|bad)\ (?:\S+\ ){0,2}?
                (?:flag|option|command|subcommand|argument|switch|param(?:eter)?|path)s?\b
            | no\ such\ (?:file|option|command|subcommand)\b
            | flag\ provided\ but\ not\ defined
            | (?:option|argument|command)\ \S+\ (?:is\ |does\ )?not\ (?:recognized|found|valid|supported|exist)
            | not\ found\b | exception\b
        )
        | (?!.*\bwarning\b).{0,40}?(?<!you\ )
            (?:cannot|can't|could\ not|couldn't|unable\ to|failed\ to)\ (?!.*\busing\ def)
    )""",
    re.IGNORECASE | re.VERBOSE,
)
_PROOF_OUTPUT = re.compile(r"out='(?P<output>.*)'\)\.?$", re.DOTALL)
_NUMBER = r"(?P<number>\d{1,3}(?:,\d{3})+|\d+)"
_MARKUP = re.compile(r"<[^>]*>|[*`]|&nbsp;")

# What a public text may count, and the record that it has to match.
_CLAIMS = {
    "entries": (
        rf"{_NUMBER} (?:\w+[ -])*(?:verified|unique|total|deduplicated)\b"
        rf"[^.\d]{{0,40}}\bfleet (?:apps|(?:catalog )?entries)"
    ),
    "android": rf"{_NUMBER} (?:total )?(?:bare-metal )?(?:GPU-verified )?Android apps",
    "deep": rf"{_NUMBER} deep-certified",
    "gpus": rf"(?:across (?:our )?{_NUMBER} GPUs|(?P<fleet>\d+)-GPU (?:\w+ ){{0,3}}(?:fleet|hardware))",
}


def is_error_text(output: str) -> bool:
    """Return whether the first line of a program's output is an error message."""
    lines = [line for line in output.splitlines() if line.strip()]
    return bool(lines) and _ERROR_TEXT.match(lines[0]) is not None


def proof_is_error(proof: str) -> bool:
    """Return whether a stored command line proof shows nothing but an error message."""
    match = _PROOF_OUTPUT.search(proof)
    return match is not None and is_error_text(match["output"])


def entries_without_proof(entries: list[dict[str, Any]]) -> list[str]:
    """Name the command line entries whose proof is an error message on every device."""
    return [
        entry["id"]
        for entry in entries
        if entry["kind"] == "cli" and all(proof_is_error(d["proof"]) for d in entry["devices"].values())
    ]


def recorded_numbers(catalog: list[dict[str, Any]], flagship: list[dict[str, Any]]) -> dict[str, int]:
    """Count in the records what the public texts talk about."""
    return {
        "entries": len(catalog),
        "android": sum(entry["platform"] == "Android" for entry in catalog),
        "deep": sum(entry["status"] == "high_confidence" for entry in flagship),
        "gpus": len({device for entry in [*catalog, *flagship] for device in entry["devices"]}),
    }


def wrong_claims(text: str, recorded: dict[str, int]) -> list[str]:
    """List every number in a public text that differs from the records."""
    plain = _MARKUP.sub("", text)
    wrong = []
    for name, pattern in _CLAIMS.items():
        for match in re.finditer(pattern, plain, re.IGNORECASE):
            claimed = int(next(group for group in match.groups() if group).replace(",", ""))
            if claimed != recorded[name]:
                wrong.append(f"{match[0]!r}: the records show {recorded[name]:,}")
    return wrong
