# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Checks for the NeoDesk package signing keyring (`packaging/repo/neodesk-keyring/`)."""

import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from collections.abc import Iterator
from pathlib import Path

import pytest

from tests.sandbox import SOCKET_ROOT

ROOT = Path(__file__).resolve().parents[2]
KEYRING_DIR = ROOT / "packaging" / "repo" / "neodesk-keyring"
KEY_FILE = KEYRING_DIR / "neodesk.gpg"
TRUSTED_FILE = KEYRING_DIR / "neodesk-trusted"
PKGBUILD = KEYRING_DIR / "PKGBUILD"
INSTALL_HOOK = KEYRING_DIR / "neodesk-keyring.install"
INSTALL_SCRIPT = ROOT / "install.sh"
GPG = shutil.which("gpg") or "gpg"
GPGCONF = shutil.which("gpgconf") or "gpgconf"


def _trusted_fingerprints() -> list[str]:
    return [
        line.split(":")[0].strip()
        for line in TRUSTED_FILE.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]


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


def _gpg(home: Path, *args: str, stdin_text: str | None = None) -> str:
    env = os.environ | {"GNUPGHOME": str(home), "LANG": "C"}
    return subprocess.check_output(  # noqa: S603
        [GPG, *args],
        env=env,
        input=stdin_text,
        text=True,
        stderr=subprocess.STDOUT,
    )


@pytest.fixture
def gpg_homes() -> Iterator[Path]:
    """Give a folder for gpg's homes whose path is short.

    Without ``/run/user/<uid>`` (a container, CI) gpg-agent makes its socket in gpg's home, and a socket's path is
    limited to 107 characters. Under ``tmp_path`` it has 110, so the agent didn't start.
    """
    with tempfile.TemporaryDirectory(prefix="nd-gpg-", dir=SOCKET_ROOT) as folder:
        yield Path(folder)


def _kill_gpg_daemons(home: Path) -> None:
    subprocess.run(  # noqa: S603
        [GPGCONF, "--homedir", str(home), "--kill", "all"],
        check=False,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def _key_validity(home: Path, fpr: str) -> str:
    out = _gpg(home, "--list-keys", "--with-colons", fpr)
    for line in out.splitlines():
        fields = line.split(":")
        if fields[0] == "pub":
            return fields[1]
    return ""


def test_signing_key_keeps_fingerprint_and_has_no_stranger_domain_uid() -> None:
    """Issue #492: active signing key UID carries no email at a third-party domain, while fingerprint stays stable."""
    trusted_fprs = _trusted_fingerprints()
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


def test_existing_keyring_upgrade_stays_trusted_after_faked_trustdb_check(tmp_path: Path, gpg_homes: Path) -> None:
    """Upgrading a key whose old UID is revoked keeps trust after a future trustdb check only when re-lsigned."""
    signer = gpg_homes / "signer"
    pacman_gnupg = gpg_homes / "pacman"
    for directory in (signer, pacman_gnupg):
        directory.mkdir(mode=0o700)

    old_uid = "NeoDesk OS Package Signing Key <old@example.invalid>"
    new_uid = "NeoDesk OS Package Signing Key"

    try:
        # 1. Create a signing key with the old UID and sign a package payload before the UID migration.
        _gpg(signer, "--batch", "--passphrase", "", "--quick-generate-key", old_uid, "ed25519", "sign", "5y")
        fpr = next(
            line.split(":")[9]
            for line in _gpg(signer, "--list-keys", "--with-colons").splitlines()
            if line.startswith("fpr:")
        )
        old_pub = tmp_path / "old.gpg"
        old_pub.write_bytes(
            subprocess.check_output(  # noqa: S603
                [GPG, "--export", fpr], env=os.environ | {"GNUPGHOME": str(signer)}
            )
        )
        payload = tmp_path / "repo.db"
        payload.write_text("signed-before-uid-change\n", encoding="utf-8")
        sig = tmp_path / "repo.db.sig"
        _gpg(signer, "--batch", "--yes", "--detach-sign", "-u", fpr, "-o", str(sig), str(payload))

        # 2. Populate an existing pacman keyring: local master key + old key locally signed.
        _gpg(
            pacman_gnupg,
            "--batch",
            "--passphrase",
            "",
            "--quick-generate-key",
            "Pacman Keyring Master",
            "ed25519",
            "cert",
        )
        _gpg(pacman_gnupg, "--import", str(old_pub))
        _gpg(pacman_gnupg, "--command-fd", "0", "--batch", "--lsign-key", fpr, stdin_text="y\ny\n")
        _gpg(pacman_gnupg, "--check-trustdb")
        assert _key_validity(pacman_gnupg, fpr) == "f"

        # 3. Migrate the signing key to the new UID, revoke the old UID, and import it into the existing keyring.
        _gpg(signer, "--batch", "--yes", "--quick-add-uid", fpr, new_uid)
        _gpg(signer, "--batch", "--yes", "--quick-set-primary-uid", fpr, new_uid)
        _gpg(signer, "--batch", "--yes", "--quick-revoke-uid", fpr, old_uid)
        new_pub = tmp_path / "new.gpg"
        new_pub.write_bytes(
            subprocess.check_output(  # noqa: S603
                [GPG, "--export", fpr], env=os.environ | {"GNUPGHOME": str(signer)}
            )
        )
        _gpg(pacman_gnupg, "--import", str(new_pub))

        # Without re-running `--lsign-key`, the next trustdb check loses trust once the old UID is revoked.
        _gpg(pacman_gnupg, "--faked-system-time", "20270203T120000", "--check-trustdb")
        assert _key_validity(pacman_gnupg, fpr) != "f", "expected trust drop before re-lsigning the new UID"

        # With `--lsign-key` (exact `pacman-key --lsign-key` flow), trust stays full and signatures verify.
        _gpg(pacman_gnupg, "--command-fd", "0", "--batch", "--lsign-key", fpr, stdin_text="y\ny\n")
        _gpg(pacman_gnupg, "--faked-system-time", "20270203T120000", "--check-trustdb")
        assert _key_validity(pacman_gnupg, fpr) == "f"
        verify = _gpg(pacman_gnupg, "--faked-system-time", "20270203T120000", "--verify", str(sig), str(payload))
        assert "Good signature" in verify
    finally:
        _kill_gpg_daemons(signer)
        _kill_gpg_daemons(pacman_gnupg)


def test_install_hooks_lsign_signing_key_after_populate() -> None:
    """Both `neodesk-keyring.install` and `install.sh` run `pacman-key --lsign-key` after `--populate neodesk`."""
    (fpr,) = _trusted_fingerprints()
    hook = INSTALL_HOOK.read_text(encoding="utf-8")
    for fn in ("post_upgrade", "post_install"):
        block = re.search(rf"{fn}\(\)\s*\{{(.*?)\n\}}", hook, re.DOTALL)
        assert block is not None, f"{fn} missing from {INSTALL_HOOK}"
        body = block.group(1)
        pop_idx = body.find("--populate neodesk")
        lsign_idx = body.find(f"--lsign-key {fpr}")
        assert pop_idx >= 0, f"{fn} missing --populate neodesk"
        assert lsign_idx > pop_idx, f"{fn} must run --lsign-key {fpr} after --populate neodesk"

    script = INSTALL_SCRIPT.read_text(encoding="utf-8")
    pop_idx = script.find("pacman-key --populate neodesk")
    lsign_idx = script.find(f"pacman-key --lsign-key {fpr}")
    assert pop_idx >= 0, "install.sh missing pacman-key --populate neodesk"
    assert lsign_idx > pop_idx, f"install.sh must run --lsign-key {fpr} after --populate neodesk"
