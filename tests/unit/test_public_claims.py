# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""What NeoDesk says in public matches its own test records (issue #183)."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

import pytest

from benchmarks import claims, fleet_certify

ROOT = Path(__file__).parents[2]
INDEX = ROOT / "docs" / "compat-index"
PUBLIC_TEXTS = sorted(
    [ROOT / "README.md", ROOT / "ROADMAP.md", INDEX / "index.html", *(ROOT / "docs" / "wiki").glob("*.md")]
)


def _load(name: str) -> dict[str, Any]:
    data: dict[str, Any] = json.loads((INDEX / name).read_text(encoding="utf-8"))
    return data


@pytest.mark.parametrize(
    "output",
    [
        "Error: unknown flag: --version",
        "error: unexpected argument '--version' found",
        "Unknown option --version",
        "bf_tar: unknown option --version",
        "option --version not recognized",
        "Traceback (most recent call last):",
        "dbus[4242]: arguments to dbus_connection_send_with_reply_and_block() were incorrect",
        "\n  readlink: invalid option -- '-'",
        "flag provided but not defined: -version",
        "cat: cannot open --version",
        "Must run as root",
    ],
)
def test_an_error_message_is_not_a_pass(output: str) -> None:
    assert claims.is_error_text(output)
    assert claims.proof_is_error(f"Bare-metal CLI verified (rc=1, args=['--version'], out='{output}').")


@pytest.mark.parametrize(
    "output",
    [
        "7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov",
        "v1.2.3",
        "Usage: tool [options] <file>",
        "errcheck 1.9.0",
        "",
    ],
)
def test_a_real_answer_is_a_pass(output: str) -> None:
    assert not claims.is_error_text(output)


def _program(path: Path, help_text: str) -> list[str]:
    """Write a program that ends with code 0 and only knows ``--help``."""
    path.write_text(f"""#!/bin/sh
[ "$1" = --help ] && echo "{help_text}" || echo "Error: unknown flag: $1"
""")
    path.chmod(0o755)
    return [str(path)]


def test_the_fleet_script_asks_again_after_an_error(tmp_path: Path) -> None:
    tool = _program(tmp_path / "tool", "Usage: tool [options] <file>")
    passed, args, proof = fleet_certify.verify_cli_binary(tool, dict(os.environ), None)
    assert (passed, args) == (True, ["--help"])
    assert "Usage: tool" in proof


def test_the_fleet_script_rejects_a_program_that_only_shows_errors(tmp_path: Path) -> None:
    tool = _program(tmp_path / "tool", "Error: unknown flag: --help")
    passed, _, reason = fleet_certify.verify_cli_binary(tool, dict(os.environ), None)
    assert (passed, reason) == (False, "cli_error_text")


def test_a_number_that_differs_from_the_records_is_reported() -> None:
    recorded = {"entries": 20, "android": 3, "deep": 2, "gpus": 4}
    good = "**20** verified fleet apps, **3** GPU-verified Android apps, **2** deep-certified, 4-GPU Hardware Fleet"
    assert claims.wrong_claims(good, recorded) == []
    bad = "**`21`** unique verified fleet apps, `5` total Android apps, 9 deep-certified, across 5 GPUs"
    assert len(claims.wrong_claims(bad, recorded)) == 4


def test_every_command_line_entry_has_a_real_proof() -> None:
    entries = _load("fleet-catalog.json")["entries"]
    assert len(entries) > 1000, "the catalog must be the real one"
    without = claims.entries_without_proof(entries)
    assert without == [], f"{len(without)} entries have only an error message as proof"


@pytest.mark.parametrize("path", PUBLIC_TEXTS, ids=lambda path: path.name)
def test_public_numbers_match_the_records(path: Path) -> None:
    recorded = claims.recorded_numbers(_load("fleet-catalog.json")["entries"], _load("data.json")["entries"])
    assert claims.wrong_claims(path.read_text(encoding="utf-8"), recorded) == []


def test_the_summary_matches_the_entries() -> None:
    catalog = _load("fleet-catalog.json")
    kinds = [entry["kind"] for entry in catalog["entries"]]
    summary = catalog["summary"]
    assert summary["unique_verified_apps"] == len(kinds)
    assert summary["unique_verified_gui"] == kinds.count("gui")
    assert summary["unique_verified_cli"] == kinds.count("cli")
    assert summary["total_hardware_verifications"] == sum(len(entry["devices"]) for entry in catalog["entries"])
