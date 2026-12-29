#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Generate channel.json metadata for NeoDesk OS's Cloudflare R2 update server.

Reads authoritative package records from `neodesk.db.tar.zst` when present so incremental
publishes always emit the complete channel catalog (including unchanged companion packages),
falling back to scanning local `.pkg.tar.zst` archives when no DB exists yet.
"""

import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
from datetime import UTC, datetime
from pathlib import Path

PKG_RE = re.compile(r"^(?P<name>.+)-(?P<ver>[^-]+-[^-]+)-(?P<arch>x86_64|aarch64|any)\.pkg\.tar\.zst$")
MIN_ARGS = 4


def sha256_file(path: Path) -> str:
    """Compute the hex SHA-256 digest of `path` using streaming 1 MiB reads."""
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def category_for(name: str) -> str:
    """Map a `[neodesk]` package name to its channel metadata category."""
    if name in (
        "wine-neodesk",
        "opencl-mesa-neodesk",
        "darling-neodesk",
        "darling-neodesk-frameworks",
        "darling-neodesk-webkit",
        "neodesk-keyring",
        "evdi-dkms",
        "displaylink",
    ):
        return "runtime"
    if name.startswith("neodesk"):
        return "desktop"
    return "system"


def parse_desc(text: str) -> dict[str, list[str]]:
    """Parse an Arch Linux pacman `desc` entry into section -> list of lines."""
    sections: dict[str, list[str]] = {}
    current: str | None = None
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            current = None
            continue
        if line.startswith("%") and line.endswith("%"):
            current = line[1:-1]
            sections.setdefault(current, [])
        elif current is not None:
            sections[current].append(line)
    return sections


def packages_from_db(db_path: Path, repo_dir: Path) -> list[dict[str, object]]:
    """Read authoritative package records from `neodesk.db.tar.zst`."""
    raw = subprocess.check_output(["zstd", "-dc", str(db_path)])  # noqa: S603, S607
    entries: list[dict[str, object]] = []
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tf:
        for member in tf.getmembers():
            if not member.name.endswith("/desc"):
                continue
            extracted = tf.extractfile(member)
            if extracted is None:
                continue
            desc = parse_desc(extracted.read().decode("utf-8", errors="replace"))
            name = (desc.get("NAME") or [""])[0]
            version = (desc.get("VERSION") or [""])[0]
            arch = (desc.get("ARCH") or [""])[0]
            filename = (desc.get("FILENAME") or [""])[0]
            csize = int((desc.get("CSIZE") or ["0"])[0])
            sha256 = (desc.get("SHA256SUM") or [""])[0]
            has_pgpsig = bool(desc.get("PGPSIG")) or (repo_dir / f"{filename}.sig").is_file()
            if not (name and filename):
                continue
            entries.append(
                {
                    "name": name,
                    "version": version,
                    "arch": arch,
                    "filename": filename,
                    "size": csize,
                    "sha256": sha256,
                    "signed": has_pgpsig,
                    "category": category_for(name),
                }
            )
    entries.sort(key=lambda item: str(item["name"]))
    return entries


def packages_from_files(repo_dir: Path) -> list[dict[str, object]]:
    """Fallback scanner when `neodesk.db.tar.zst` has not been created yet."""
    packages: list[dict[str, object]] = []
    for p in sorted(repo_dir.glob("*.pkg.tar.zst")):
        m = PKG_RE.match(p.name)
        if not m:
            continue
        packages.append(
            {
                "name": m.group("name"),
                "version": m.group("ver"),
                "arch": m.group("arch"),
                "filename": p.name,
                "size": p.stat().st_size,
                "sha256": sha256_file(p),
                "signed": (repo_dir / f"{p.name}.sig").is_file(),
                "category": category_for(m.group("name")),
            }
        )
    return packages


def main() -> None:
    """Emit JSON channel metadata for all packages in `repo_dir` to stdout."""
    if len(sys.argv) < MIN_ARGS:
        usage = "usage: generate-channel-json.py <repo_dir> <channel> <arch>"
        raise SystemExit(usage)
    repo_dir = Path(sys.argv[1])
    channel = sys.argv[2]
    arch = sys.argv[3]

    db_path = repo_dir / "neodesk.db.tar.zst"
    packages = packages_from_db(db_path, repo_dir) if db_path.is_file() else packages_from_files(repo_dir)

    payload = {
        "schema": 1,
        "channel": channel,
        "arch": arch,
        "published_at": datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "packages": packages,
    }
    sys.stdout.write(json.dumps(payload, indent=2) + "\n")


if __name__ == "__main__":
    main()
