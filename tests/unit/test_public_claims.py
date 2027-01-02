# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""What NeoDesk says in public matches its own test records (issue #183)."""

from __future__ import annotations

import json
import os
import re
import tomllib
from pathlib import Path
from typing import Any

import pytest

from benchmarks import claims, fleet_certify

ROOT = Path(__file__).parents[2]
INDEX = ROOT / "docs" / "compat-index"
PUBLIC_TEXTS = sorted(
    [ROOT / "README.md", ROOT / "ROADMAP.md", INDEX / "index.html", *(ROOT / "docs" / "wiki").glob("*.md")]
)

COUNTED_TEXTS = [*PUBLIC_TEXTS, ROOT / "docs" / "install.md", ROOT / "docs" / "openssf-gold-checklist.md"]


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


def _entry(platform: str, kind: str, *devices: str) -> dict[str, Any]:
    return {"platform": platform, "kind": kind, "devices": {name: {} for name in devices}, "status": "high_confidence"}


def test_a_number_that_differs_from_the_records_is_reported() -> None:
    catalog = [_entry("Windows", "gui", "a", "b"), _entry("Android", "gui", "a"), _entry("Windows", "cli", "b")]
    recorded = claims.recorded_numbers(catalog, [_entry("Windows", "gui", "c")])
    good = (
        "**3** verified fleet apps (2 GUI, 1 CLI), **1** GPU-verified Android apps, **1** deep-certified, "
        "1 multi-GPU tested, 4 hardware GPU runs, 3-GPU Hardware Fleet, Records span 2 GPUs"
    )
    assert claims.wrong_claims(good, recorded) == []
    bad = (
        "**`4`** unique verified fleet apps (5 GUI, 6 CLI), `7` total Android apps, 8 deep-certified, "
        "9 multi-GPU tested, 1,000 hardware runs, across 5 GPUs"
    )
    assert len(claims.wrong_claims(bad, recorded)) == len(recorded)


@pytest.mark.parametrize(
    ("platform", "kind", "proof", "kept"),
    [
        ("Windows", "gui", "Bare-metal GPU painted GUI (360x193, std=28.42, edge=0.05, 0 Wine dialogs).", 0),
        ("Windows", "gui", "Opened its window (640x480, std=30.00, edge=0.10), program 'app.exe', title 'App'.", 1),
        ("Native Linux", "gui", "Bare-metal GPU painted GUI (640x480, std=28.42, edge=0.05).", 1),
        ("Windows", "cli", "Bare-metal CLI verified (rc=0, args=['--version'], out='app 1.2').", 1),
        ("Windows", "cli", "Bare-metal CLI verified (rc=1, args=['--version'], out='Unknown option').", 0),
    ],
)
def test_what_counts_as_a_proof(platform: str, kind: str, proof: str, kept: int) -> None:
    entry = {"id": "x", "platform": platform, "kind": kind, "devices": {"a": {"proof": proof}}}
    assert claims.only_with_proof([entry]) == [entry][:kept]
    assert claims.without_proof([entry]) == [("x", "a")][kept:]


def test_a_device_without_a_proof_is_left_out() -> None:
    good, bad = {"proof": "(rc=0, args=[], out='app 1.2')."}, {"proof": "(rc=0, args=[], out='Error: no')."}
    entry = {"id": "x", "platform": "Windows", "kind": "cli", "devices": {"a": bad, "b": good}}
    assert claims.only_with_proof([entry]) == [{**entry, "devices": {"b": good}}]


def test_a_merge_does_not_bring_back_results_without_a_proof(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    window = "Opened its window (640x480, std=30.00, edge=0.10), program 'app.exe', title 'App'."
    results = [
        {"id": "old", "name": "Old", "device": "a", "passed": True, "proof": "Bare-metal GPU painted GUI (360x193)."},
        {"id": "new", "name": "New", "device": "a", "passed": True, "proof": window},
        {"id": "bad", "name": "Bad", "device": "a", "passed": False, "proof": "installer_only"},
    ]
    (tmp_path / "reports").mkdir()
    path = tmp_path / "reports" / "fleet-results-a.jsonl"
    path.write_text("\n".join(map(json.dumps, results)), encoding="utf-8")
    catalog = tmp_path / "catalog.json"
    catalog.write_text('{"summary": {}, "entries": []}', encoding="utf-8")
    monkeypatch.setattr(fleet_certify, "REPO_ROOT", tmp_path)
    monkeypatch.setattr(fleet_certify, "FLEET_CATALOG", catalog)
    assert fleet_certify.merge_results()["unique_verified_apps"] == 1
    assert [entry["id"] for entry in json.loads(catalog.read_text(encoding="utf-8"))["entries"]] == ["new"]
    # What has no proof is run again.
    assert fleet_certify.load_jsonl_ids(path) == {"new", "bad"}


def test_every_result_in_the_catalog_has_a_real_proof() -> None:
    entries = _load("fleet-catalog.json")["entries"]
    assert len(entries) > 1000, "the catalog must be the real one"
    without = claims.without_proof(entries)
    assert without == [], f"{len(without)} results have no proof"


def test_the_tables_in_the_wiki_are_written_from_the_records() -> None:
    for path, text in claims.generated_pages().items():
        assert path.read_text(encoding="utf-8") == text, f"{path.name}: run python -m benchmarks.claims"


def test_a_page_without_a_generated_part_is_refused() -> None:
    with pytest.raises(ValueError, match="no part"):
        claims.with_tables("# A page", "")


def test_an_error_does_not_count_for_a_package() -> None:
    def record(mode: str, *, exit_code: int = 0, output_sample: str = "", window_title: str = "") -> dict[str, Any]:
        texts = {"output_sample": output_sample, "window_title": window_title}
        return {"proof": {"mode": mode, "exit_code": exit_code, **texts}}

    assert claims.manager_app_works(record("cli", exit_code=0, output_sample="tool 1.0"))
    assert not claims.manager_app_works(record("cli", exit_code=2, output_sample="tool 1.0"))
    assert not claims.manager_app_works(record("cli", exit_code=0, output_sample="Error: no"))
    assert claims.manager_app_works(record("gui", window_title="WinSCP"))
    assert not claims.manager_app_works(record("gui", window_title="Error \u2013 WinSCP"))


@pytest.mark.parametrize("path", PUBLIC_TEXTS, ids=lambda path: path.name)
def test_public_numbers_match_the_records(path: Path) -> None:
    recorded = claims.recorded_numbers(_load("fleet-catalog.json")["entries"], _load("data.json")["entries"])
    assert claims.wrong_claims(path.read_text(encoding="utf-8"), recorded) == []


def test_the_text_about_packages_matches_the_records() -> None:
    ledger = json.loads(claims.MANAGERS.read_text(encoding="utf-8"))
    records = [*ledger["winget_certified"], *ledger["choco_certified"]]
    good = [record["proof"]["mode"] for record in records if claims.manager_app_works(record)]
    told = (
        f"{len(records)} packages were installed, started and removed again: "
        f"{good.count('gui')} open their window and {good.count('cli')} commands answer without an error"
    )
    assert told in (ROOT / "README.md").read_text(encoding="utf-8")


def test_the_summary_matches_the_entries() -> None:
    catalog = _load("fleet-catalog.json")
    text = claims.catalog_text(catalog["summary"]["updated"], catalog["entries"])
    assert (INDEX / "fleet-catalog.json").read_text(encoding="utf-8") == text


def _crates() -> dict[str, dict[str, Any]]:
    manifests = (ROOT / "crates").glob("*/Cargo.toml")
    return {path.parent.name: tomllib.loads(path.read_text(encoding="utf-8")) for path in manifests}


def _packaged_binaries() -> set[str]:
    package = (ROOT / "packaging" / "arch" / "PKGBUILD").read_text(encoding="utf-8")
    return _crates().keys() & set(re.findall(r'target/release/([\w-]+) "\$pkgdir', package))


@pytest.mark.parametrize("path", COUNTED_TEXTS, ids=lambda path: path.name)
def test_the_crates_and_programs_are_counted_right(path: Path) -> None:
    text, crates = path.read_text(encoding="utf-8"), _crates()
    # Crates that call C libraries allow unsafe code, all others inherit the lint that denies it.
    safe = sum(manifest.get("lints", {}).get("workspace", False) for manifest in crates.values())
    assert set(re.findall(r"(?i)([\d/]+)[- ]crates?\b", text)) <= {str(len(crates)), f"{safe}/{len(crates)}"}
    programs = set(re.findall(r"(?i)\b(\d+) (?:[\w+]+ ){0,6}binaries", text))
    assert programs <= {str(len(_packaged_binaries()))}


def test_every_crate_is_listed() -> None:
    crates, programs = _crates().keys(), _packaged_binaries()
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    listed = re.search(r"packaged native binaries \((.*?)\) \+ (\d+) shared, FFI, and test libraries \((.*?)\)", readme)
    assert listed is not None
    assert set(re.findall(r"`([\w-]+)`", listed[1])) == programs
    assert set(re.findall(r"`([\w-]+)`", listed[3])) == crates - programs
    assert int(listed[2]) == len(crates - programs)
    table = (ROOT / "docs" / "wiki" / "Architecture.md").read_text(encoding="utf-8")
    rows = {name for row in re.findall(r"(?m)^\| (`.*?`) \|", table) for name in re.findall(r"`([\w-]+)`", row)}
    assert crates <= rows


DOWNLOAD_DOCS = [
    ROOT / "README.md",
    ROOT / "docs" / "install.md",
    ROOT / "docs" / "wiki" / "Installation-and-Setup.md",
]
R2_BASE = "https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev"
GH_RELEASES = "https://github.com/RandyNorthrup/neodesk/releases"


def _workspace_version() -> str:
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    version: str = manifest["workspace"]["package"]["version"]
    return version


@pytest.mark.parametrize("path", DOWNLOAD_DOCS, ids=lambda path: path.name)
def test_download_links_and_checksums_match_current_version(path: Path) -> None:
    """ISO download links and checksum file names always match the version in Cargo.toml (#498)."""
    version = _workspace_version()
    text = path.read_text(encoding="utf-8")

    assert f"{GH_RELEASES}/download/v{version}/neodesk-os-online-{version}-x86_64.iso" in text
    assert f"{R2_BASE}/releases/v{version}/neodesk-os-{version}-x86_64.iso" in text
    assert f"{GH_RELEASES}/download/v{version}/ISO-SHA512SUMS" in text
    assert f"{R2_BASE}/releases/v{version}/SHA512SUMS" in text
    assert "sha512sum -c --ignore-missing ISO-SHA512SUMS" in text
    assert "sha512sum -c --ignore-missing SHA512SUMS" in text
    assert f"[`SHA512SUMS`]({GH_RELEASES}/latest)" not in text

    iso_versions = set(re.findall(r"neodesk-os-(?:online-)?(\d+\.\d+\.\d+)-x86_64\.iso", text))
    assert iso_versions == {version}, f"{path.name} references stale ISO versions: {iso_versions}"
    url_versions = set(re.findall(r"releases/(?:download/)?v(\d+\.\d+\.\d+)/", text))
    assert url_versions == {version}, f"{path.name} references stale release URLs: {url_versions}"
