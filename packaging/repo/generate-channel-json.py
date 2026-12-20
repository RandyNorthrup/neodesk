#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Generate channel.json metadata for NeoDesk OS's Cloudflare R2 update server."""

import hashlib
import json
import re
import sys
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
    if name in ("wine-neodesk", "opencl-mesa-neodesk", "neodesk-keyring", "evdi-dkms", "displaylink"):
        return "runtime"
    if name.startswith("neodesk"):
        return "desktop"
    return "system"


def main() -> None:
    """Emit JSON channel metadata for all `.pkg.tar.zst` files in `repo_dir` to stdout."""
    if len(sys.argv) < MIN_ARGS:
        usage = "usage: generate-channel-json.py <repo_dir> <channel> <arch>"
        raise SystemExit(usage)
    repo_dir = Path(sys.argv[1])
    channel = sys.argv[2]
    arch = sys.argv[3]

    packages = []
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
