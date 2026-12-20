# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's cargo-deny and cargo-mutants set-up holds what the crate depends on and tests.

cargo-deny and cargo-mutants are not installed on the reference machine yet (``just deny-explorer`` and
``just mutants-explorer`` run them once they are); this checks their configuration against the crate as it is: every
dependency's licence is one ``deny.toml`` allows, MPL-2.0 only for the two crates translated from Files, and every
file ``mutants.toml`` mutates exists.
"""

import json
import re
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).parents[2]
DENY = ROOT / "crates" / "neodesk-explorer" / "deny.toml"
MUTANTS = ROOT / ".cargo" / "mutants.toml"
MPL = "MPL-2.0"
OURS = {"neodesk-explorer", "neodesk-explorer-core"}
METADATA_TIMEOUT_S = 120


def satisfied(expression: str, allowed: set[str]) -> bool:
    """Whether an SPDX expression (AND binds tighter than OR, "/" an old OR) is met by ``allowed``."""
    expression = expression.replace("/", " OR ").replace("(", " ").replace(")", " ")
    choices = re.split(r"\s+OR\s+", expression)
    # a choice of terms joined by AND (a parenthesised OR inside an AND is a choice of its own)
    return any(all(term.strip() in allowed for term in re.split(r"\s+AND\s+", c)) for c in choices) or all(
        any(part.strip() in allowed for part in re.split(r"\s+OR\s+", group)) for group in expression.split(" AND ")
    )


def licences() -> dict[str, str]:
    """Every package of the crate's graph, for every platform, as cargo-deny sees it: its licence.

    Not ``--offline``: the graph holds packages of other platforms that no local build downloads (``bumpalo``, for
    WebAssembly), so the check passed only where something else had fetched them (the owner's cache). Cargo fetches
    what is missing, exactly as Cargo.lock pins it (``--locked``).
    """
    proc = subprocess.run(  # noqa: S603 - cargo with fixed arguments
        ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(DENY.parent / "Cargo.toml")],  # noqa: S607 - cargo from PATH, as the developer runs it
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
        timeout=METADATA_TIMEOUT_S,
    )
    packages = json.loads(proc.stdout)["packages"]
    return {p["name"]: p["license"] for p in packages if p.get("license")}


def test_every_dependency_has_a_licence_deny_allows() -> None:
    config = tomllib.loads(DENY.read_text(encoding="utf-8"))["licenses"]
    allowed = set(config["allow"])
    assert MPL not in allowed, "MPL-2.0 is allowed for File Explorer's own crates only"
    excepted = {e["crate"] for e in config["exceptions"] if MPL in e["allow"]}
    assert excepted == OURS
    found = licences()
    refused = {
        name: licence
        for name, licence in found.items()
        if not satisfied(licence, allowed | ({MPL} if name in excepted else set()))
    }
    assert refused == {}, refused
    assert found["neodesk-explorer"] == "MIT AND MPL-2.0", "the crate's licence names both"


def test_an_mpl_dependency_would_be_refused() -> None:
    allowed = set(tomllib.loads(DENY.read_text(encoding="utf-8"))["licenses"]["allow"])
    assert not satisfied("MPL-2.0", allowed)
    assert not satisfied("MIT AND MPL-2.0", allowed)
    assert satisfied("MIT OR MPL-2.0", allowed)
    assert satisfied("(MIT OR Apache-2.0) AND Unicode-3.0", allowed)


def test_mutants_examines_files_that_exist() -> None:
    config = tomllib.loads(MUTANTS.read_text(encoding="utf-8"))
    for pattern in config["examine_globs"]:
        assert list(ROOT.glob(pattern)), f"{pattern} names no file"
    assert set(config["test_package"]) == OURS
