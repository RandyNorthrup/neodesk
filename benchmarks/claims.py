# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Compare what NeoDesk says in public with what the test records show.

A number in the README, the wiki or on the compatibility site must come from the records in
``docs/compat-index`` and ``reports``. ``tests/unit/test_public_claims.py`` runs these checks in CI.
``python -m benchmarks.claims`` writes the tables in the wiki again after the records have changed.
"""

from __future__ import annotations

import json
import re
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from benchmarks import window_proof

ROOT = Path(__file__).resolve().parent.parent
FLAGSHIP = ROOT / "docs" / "compat-index" / "data.json"
CATALOG = ROOT / "docs" / "compat-index" / "fleet-catalog.json"
MANAGERS = ROOT / "reports" / "certified-500-apps.json"
INDEX_PAGE = ROOT / "docs" / "wiki" / "Compatibility-Index.md"
MANAGERS_PAGE = ROOT / "docs" / "wiki" / "Certified-500-Apps.md"
COMPARISON = ROOT / "reports" / "benchmarks-compare.json"
PERFORMANCE_PAGE = ROOT / "docs" / "wiki" / "Performance-and-Benchmarks.md"
DEVICES = {
    "uhd617": "Intel UHD 617",
    "irisxe": "Intel Iris Xe",
    "gtx1650": "NVIDIA GTX 1650",
    "l40s": "NVIDIA L40S 48 GB",
}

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
_NAMED_WINDOW = re.compile(r"\bprogram '[^']+', title ")
#: The same states that the site counts as tested, see TESTED_STATUSES in docs/compat-index/app.js.
_TESTED = {"stress", "certified", "launch_ui", "issue"}
_GENERATED = re.compile(r"(?P<start><!-- written by benchmarks/claims\.py -->\n).*?(?P<end><!-- end -->)", re.DOTALL)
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
    "gui": rf"{_NUMBER} GUI\b",
    "cli": rf"{_NUMBER} (?:clean (?:exit-0 )?|recorded exit-0 )?CLI\b",
    "several": rf"{_NUMBER} multi-GPU tested",
    "runs": rf"{_NUMBER} (?:fleet )?(?:hardware|HW)(?: GPU)? runs",
    "gpus": rf"(?:(?:across|span) (?:our )?{_NUMBER} GPUs|(?P<fleet>\d+)-GPU (?:\w+ ){{0,3}}(?:fleet|hardware))",
}


def is_error_text(output: str) -> bool:
    """Return whether the first line of a program's output is an error message."""
    lines = [line for line in output.splitlines() if line.strip()]
    return bool(lines) and _ERROR_TEXT.match(lines[0]) is not None


def proof_is_error(proof: str) -> bool:
    """Return whether a stored command line proof shows nothing but an error message."""
    match = _PROOF_OUTPUT.search(proof)
    return match is not None and is_error_text(match["output"])


def is_proof(entry: dict[str, Any], proof: str) -> bool:
    """Return whether the text that a test wrote down shows that the program of this entry works."""
    if entry["kind"] == "cli":
        return not proof_is_error(proof)
    # The first window test took messages, installers and Wine's own windows for the program.
    return entry["platform"] != "Windows" or _NAMED_WINDOW.search(proof) is not None


def without_proof(entries: list[dict[str, Any]]) -> list[tuple[str, str]]:
    """Name every entry of the catalog and the device on which nothing shows that the program works."""
    return [(e["id"], name) for e in entries for name, d in e["devices"].items() if not is_proof(e, d["proof"])]


def only_with_proof(entries: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Return the entries with the devices that have a proof, and leave out entries without any."""
    kept = []
    for entry in entries:
        devices = {name: d for name, d in entry["devices"].items() if is_proof(entry, d["proof"])}
        if devices:
            kept.append({**entry, "devices": devices})
    return kept


def manager_app_works(record: dict[str, Any]) -> bool:
    """Return whether a record of ``reports/certified-500-apps.json`` shows the program itself."""
    proof = record["proof"]
    if proof["mode"] == "cli":
        return bool(proof["exit_code"] == 0 and not is_error_text(proof["output_sample"]))
    return not window_proof.problem_with_title(proof["window_title"])


def catalog_text(updated: str, entries: list[dict[str, Any]]) -> str:
    """Return the text of ``fleet-catalog.json``: the counted summary and one line for each entry."""
    summary = {
        "updated": updated,
        "unique_verified_apps": len(entries),
        "unique_verified_gui": sum(entry["kind"] == "gui" for entry in entries),
        "unique_verified_cli": sum(entry["kind"] == "cli" for entry in entries),
        "multi_gpu_verified": sum(len(entry["devices"]) > 1 for entry in entries),
        "total_hardware_verifications": sum(len(entry["devices"]) for entry in entries),
    }
    lines = [json.dumps(part, ensure_ascii=False, separators=(",", ":")) for part in (summary, *entries)]
    return f'{{"summary":{lines[0]},"entries":[\n' + ",\n".join(lines[1:]) + "\n]}\n"


def _source(entry: dict[str, Any]) -> str:
    return "scoop" if entry["source"].startswith("scoop") else str(entry["source"])


def index_table(catalog: list[dict[str, Any]], flagship: list[dict[str, Any]]) -> str:
    """Return the Markdown table with the number of entries for each device, and the sources."""
    kinds = {
        "Linux apps open": [e for e in catalog if (e["kind"], e["platform"]) == ("gui", "Native Linux")],
        "Android apps open (Waydroid)": [e for e in catalog if (e["kind"], e["platform"]) == ("gui", "Android")],
        "Windows apps open": [e for e in catalog if (e["kind"], e["platform"]) == ("gui", "Windows")],
        "Commands answer": [e for e in catalog if e["kind"] == "cli"],
        "Flagship apps tried by hand": flagship,
    }
    kinds = {name: entries for name, entries in kinds.items() if entries}
    rows = [f"| Checked on | {' | '.join(kinds)} |", "|---" + "|---:" * len(kinds) + "|"]
    for device, name in DEVICES.items():
        cells = [f"{sum(_tested(e, device) for e in entries):,}" for entries in kinds.values()]
        rows.append(f"| {name} | {' | '.join(cells)} |")
    rows.append(f"| **All, each entry once** | {' | '.join(f'{len(entries):,}' for entries in kinds.values())} |")
    sources = ", ".join(f"{name} {count:,}" for name, count in Counter(map(_source, catalog)).most_common())
    rows += ["", f"The {len(catalog):,} automated entries come from: {sources}."]
    if "Windows apps open" not in kinds:
        rows += [
            "",
            "Windows apps with a window are being tested again with a stricter window check and will be added here.",
        ]
    return "\n".join(rows) + "\n"


def _tested(entry: dict[str, Any], device: str) -> bool:
    return entry["devices"].get(device, {}).get("status") in _TESTED


def managers_tables(ledger: dict[str, Any]) -> str:
    """Return the Markdown tables of the programs that were installed with ``winget`` and ``choco``."""
    sources = {name: ledger[f"{name}_certified"] for name in ("winget", "choco")}
    good = {name: [r for r in records if manager_app_works(r)] for name, records in sources.items()}
    lines = ["| | `winget` | `choco` | Together |", "|---|---:|---:|---:|"]

    def row(text: str, counts: list[int]) -> None:
        lines.append(f"| {text} | {counts[0]:,} | {counts[1]:,} | {sum(counts):,} |")

    row("Installed and removed again", [len(records) for records in sources.values()])
    row("Opens a window of its own", [sum(r["proof"]["mode"] == "gui" for r in part) for part in good.values()])
    row("Command answers without an error", [sum(r["proof"]["mode"] == "cli" for r in part) for part in good.values()])
    row(
        "Not shown to work: error, installer or message",
        [len(records) - len(good[name]) for name, records in sources.items()],
    )
    for name, part in good.items():
        lines += ["", f"## `{name}`", "", "| Package | Version | Category | What was seen |", "|---|---|---|---|"]
        for record in part:
            proof = record["proof"]
            title = proof.get("window_title") or "(no title)"
            seen = f"Window: {title}" if proof["mode"] == "gui" else f"Answer: {proof['output_sample'][:60]}"
            seen = re.sub(r"[|<>`\x00-\x1f]", " ", seen).strip()
            lines.append(f"| `{record['id']}` | {record['version']} | {record['category']} | {seen} |")
    return "\n".join(lines) + "\n"


@dataclass(frozen=True)
class Column:
    """A column of a comparison: its heading, its value in the report, and how to read it."""

    title: str
    key: str
    digits: int = 0
    less_is_better: bool = True
    share: float = 1.0


_COMPARED = {
    "compositors": (
        "Compositor",
        (
            Column("First window after the start, ms", "start_ms"),
            Column("Memory, MiB", "memory.total_mib"),
            Column("Graphics memory, MiB", "memory.graphics_mib"),
            Column("Answer to a program, µs", "roundtrip.p50_us"),
            Column("`vkmark`", "graphics.vkmark.score", less_is_better=False),
            Column("`glmark2`", "graphics.glmark2.score", less_is_better=False),
            Column("Frames per second", "graphics.frames_unlimited.avg_fps", less_is_better=False),
            Column("Slowest 1 %, FPS", "graphics.frames_unlimited.fps_1pct_low", less_is_better=False),
            Column("VSync: slowest 1 %, ms", "graphics.frames_with_screen.frametime_p99_ms", 1),
        ),
    ),
    "desktops": (
        "Desktop",
        (
            Column("First window after the sign-in, s", "ready_ms", 1, share=0.001),
            Column("Memory, MiB", "memory.total_mib"),
            Column("Graphics memory, MiB", "memory.graphics_mib"),
            Column("Processor when idle, %", "idle.cpu_pct", 1),
        ),
    ),
}


def comparison_tables(report: dict[str, Any]) -> str:
    """Return the Markdown tables that compare NeoDesk with the other compositors and desktops, NeoDesk first."""
    lines: list[str] = []
    for part, (heading, columns) in _COMPARED.items():
        if part not in report:
            continue
        about = report[part]["provenance"]
        measured = {key: r for key, r in report[part]["results"].items() if "summary" in r}
        best = {
            c.key: (min if c.less_is_better else max)(r["summary"][c.key]["median"] for r in measured.values())
            for c in columns
        }
        lines += [f"| {heading} | {' | '.join(c.title for c in columns)} |", "|---" + "|---:" * len(columns) + "|"]
        for key in sorted(measured, key=lambda name: (name != "neodesk", measured[name]["title"].lower())):
            result = measured[key]
            cells = []
            for column in columns:
                value = result["summary"][column.key]["median"]
                text = f"{value * column.share:,.{column.digits}f}"
                cells.append(f"**{text}**" if value == best[column.key] else text)
            lines.append(f"| {result['title']} {result['version']} | {' | '.join(cells)} |")
        broken = [
            f"{r['title']} ({'; '.join(r['failures'])})" for r in report[part]["results"].values() if r.get("failures")
        ]
        lines += [
            "",
            f"{about['measured_at_utc'][:10]}, NeoDesk `{about['git_commit'][:8]}`, {about['cpu']}, {about['gpu']}, "
            f"Linux {about['kernel']}. The middle of {about['runs']} runs; bold is the best of each column."
            + (f" Not measured: {', '.join(broken)}." if broken else ""),
            "",
        ]
    return "\n".join(lines)


def with_tables(page: str, tables: str) -> str:
    """Return a wiki page with its generated part replaced."""
    if _GENERATED.search(page) is None:
        msg = "the page has no part that is written by benchmarks/claims.py"
        raise ValueError(msg)
    return _GENERATED.sub(lambda match: match["start"] + tables + match["end"], page, count=1)


def generated_pages() -> dict[Path, str]:
    """Return the wiki pages as they have to look with the records of today."""
    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))["entries"]
    flagship = json.loads(FLAGSHIP.read_text(encoding="utf-8"))["entries"]
    ledger = json.loads(MANAGERS.read_text(encoding="utf-8"))
    comparison = json.loads(COMPARISON.read_text(encoding="utf-8"))
    return {
        INDEX_PAGE: with_tables(INDEX_PAGE.read_text(encoding="utf-8"), index_table(catalog, flagship)),
        MANAGERS_PAGE: with_tables(MANAGERS_PAGE.read_text(encoding="utf-8"), managers_tables(ledger)),
        PERFORMANCE_PAGE: with_tables(PERFORMANCE_PAGE.read_text(encoding="utf-8"), comparison_tables(comparison)),
    }


def recorded_numbers(catalog: list[dict[str, Any]], flagship: list[dict[str, Any]]) -> dict[str, set[int]]:
    """Count in the records what the public texts talk about."""
    devices = {device for entry in [*catalog, *flagship] for device in entry["devices"]}
    return {
        "entries": {len(catalog)},
        "android": {sum(entry["platform"] == "Android" for entry in catalog)},
        "deep": {sum(entry["status"] == "high_confidence" for entry in flagship)},
        "gui": {sum(entry["kind"] == "gui" for entry in catalog)},
        "cli": {sum(entry["kind"] == "cli" for entry in catalog)},
        "several": {sum(len(entry["devices"]) > 1 for entry in catalog)},
        "runs": {sum(len(entry["devices"]) for entry in catalog)},
        "gpus": {len(devices), len({device for entry in catalog for device in entry["devices"]})},
    }


def wrong_claims(text: str, recorded: dict[str, set[int]]) -> list[str]:
    """List every number in a public text that differs from the records."""
    plain = _MARKUP.sub("", text)
    wrong = []
    for name, pattern in _CLAIMS.items():
        for match in re.finditer(pattern, plain, re.IGNORECASE):
            claimed = int(next(group for group in match.groups() if group).replace(",", ""))
            if claimed not in recorded[name]:
                wrong.append(f"{match[0]!r}: the records show {', '.join(map(str, sorted(recorded[name])))}")
    return wrong


def main() -> None:
    """Write the generated part of the wiki pages."""
    for path, text in generated_pages().items():
        path.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
