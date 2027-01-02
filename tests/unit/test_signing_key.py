# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Checks for the NeoDesk package signing keyring (`packaging/repo/neodesk-keyring/`)."""

import hashlib
import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KEYRING_DIR = ROOT / "packaging" / "repo" / "neodesk-keyring"
KEY_FILE = KEYRING_DIR / "neodesk.gpg"
TRUSTED_FILE = KEYRING_DIR / "neodesk-trusted"
PKGBUILD = KEYRING_DIR / "PKGBUILD"
GPG = shutil.which("gpg") or "gpg"


def _parse_key_records(key_path: Path) -> tuple[list[str], list[tuple[str, str]]]:
    """Return `(fingerprints, [(validity, uid), ...])` from `gpg --show-keys --with-colons`."""
    out = subprocess.check_output(  # noqa: S603
        [GPG, "--show-keys", "--with-colons", str(key_path)],
        text=True,
    )
    fingerprints: list[str] = []
    uids: list[tuple[str, str]] = []
    for line in out.splitlines():
        fields = line.split(":")
        if fields[0] == "fpr" and len(fields) > 9:
            fingerprints.append(fields[9])
        elif fields[0] == "uid" and len(fields) > 9:
            uids.append((fields[1], fields[9]))
    return fingerprints, uids


def test_signing_key_keeps_fingerprint_and_has_no_stranger_domain_uid() -> None:
    """Issue #492: active signing key UID carries no email at a third-party domain, while fingerprint stays stable."""
    trusted_fprs = [
        line.split(":")[0].strip()
        for line in TRUSTED_FILE.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    assert trusted_fprs, "neodesk-trusted must list the trusted signing key fingerprint"

    fingerprints, uids = _parse_key_records(KEY_FILE)
    assert fingerprints == trusted_fprs, f"key fingerprints {fingerprints} != neodesk-trusted {trusted_fprs}"

    active_uids = [uid for validity, uid in uids if validity != "r"]
    assert active_uids == ["NeoDesk OS Package Signing Key"], f"unexpected active UIDs: {active_uids}"
    assert all("@" not in uid for uid in active_uids), (
        f"active signing key UID must not contain an email: {active_uids}"
    )


def test_signing_key_pkgbuild_sha256_matches_exported_key() -> None:
    """PKGBUILD sha256sums[0] matches `packaging/repo/neodesk-keyring/neodesk.gpg`."""
    digest = hashlib.sha256(KEY_FILE.read_bytes()).hexdigest()
    pkgbuild = PKGBUILD.read_text(encoding="utf-8")
    match = re.search(r"sha256sums=\(\s*'([0-9a-f]{64})'", pkgbuild)
    assert match is not None, "sha256sums[0] not found in neodesk-keyring/PKGBUILD"
    assert match.group(1) == digest
