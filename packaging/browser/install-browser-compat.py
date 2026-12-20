#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Package and install the NeoDesk Windows Download Compatibility browser extension.

Creates a valid CRX3 package signed with an ephemeral RSA-2048 key, derives its
deterministic Chromium extension ID, and writes external extension descriptors +
managed enterprise policy files for Google Chrome, Chromium, and Brave so
downloads on Adobe/vendor sites default to Windows installers out of the box.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import zipfile

OPENSSL = "/usr/bin/openssl"
VARINT_CONTINUATION = 0x80


def pb_varint(value: int) -> bytes:
    """Encode an unsigned integer as a Protobuf base-128 varint."""
    out = bytearray()
    while True:
        chunk = value & 0x7F
        value >>= 7
        if value:
            out.append(chunk | VARINT_CONTINUATION)
        else:
            out.append(chunk)
            break
    return bytes(out)


def pb_bytes(field_num: int, data: bytes) -> bytes:
    """Encode a length-delimited Protobuf bytes field."""
    tag = (field_num << 3) | 2
    return pb_varint(tag) + pb_varint(len(data)) + data


def crx_id_from_spki(spki_der: bytes) -> tuple[bytes, str]:
    """Derive raw 16-byte CRX ID and 32-char `a`-`p` Chromium extension ID from SPKI DER."""
    raw_id = hashlib.sha256(spki_der).digest()[:16]
    chars = []
    for b in raw_id:
        chars.append(chr(ord("a") + (b >> 4)))
        chars.append(chr(ord("a") + (b & 0x0F)))
    return raw_id, "".join(chars)


def pack_crx3(src_dir: pathlib.Path, crx_out: pathlib.Path) -> tuple[str, str]:
    """Pack `src_dir` into a signed CRX3 archive at `crx_out` and return `(ext_id, version)`."""
    manifest = json.loads((src_dir / "manifest.json").read_text(encoding="utf-8"))
    version = str(manifest["version"])

    with tempfile.TemporaryDirectory(prefix="neodesk-crx3-") as td:
        tmp = pathlib.Path(td)
        zip_path = tmp / "ext.zip"
        key_pem = tmp / "key.pem"
        pub_der = tmp / "pub.der"
        sig_input = tmp / "sig_input.bin"
        sig_out = tmp / "sig.bin"

        with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for p in sorted(src_dir.rglob("*")):
                if p.is_file():
                    zf.write(p, p.relative_to(src_dir).as_posix())
        zip_bytes = zip_path.read_bytes()

        subprocess.run(  # noqa: S603
            [OPENSSL, "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", str(key_pem)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        subprocess.run(  # noqa: S603
            [OPENSSL, "pkey", "-in", str(key_pem), "-pubout", "-outform", "DER", "-out", str(pub_der)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        spki_der = pub_der.read_bytes()
        raw_id, ext_id = crx_id_from_spki(spki_der)

        # SignedData: field 1 = crx_id (16 raw bytes)
        signed_header_data = pb_bytes(1, raw_id)
        # Signature payload: b"CRX3 SignedData\x00" + le32(len(signed_header_data)) + signed_header_data + zip
        payload = (
            b"CRX3 SignedData\x00" + len(signed_header_data).to_bytes(4, "little") + signed_header_data + zip_bytes
        )
        sig_input.write_bytes(payload)
        subprocess.run(  # noqa: S603
            [OPENSSL, "dgst", "-sha256", "-sign", str(key_pem), "-out", str(sig_out), str(sig_input)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        sig_bytes = sig_out.read_bytes()

        # AsymmetricKeyProof: field 1 = public_key (SPKI DER), field 2 = signature
        proof = pb_bytes(1, spki_der) + pb_bytes(2, sig_bytes)
        # CrxFileHeader: field 2 = sha256_with_rsa (AsymmetricKeyProof), field 10000 = signed_header_data
        header = pb_bytes(2, proof) + pb_bytes(10000, signed_header_data)

        crx_bytes = b"Cr24" + (3).to_bytes(4, "little") + len(header).to_bytes(4, "little") + header + zip_bytes
        crx_out.parent.mkdir(parents=True, exist_ok=True)
        crx_out.write_bytes(crx_bytes)

    return ext_id, version


def install_all(src_dir: pathlib.Path, root: pathlib.Path) -> tuple[str, str]:
    """Install packed CRX3, unpacked sources, update manifest, and Chromium policies under `root`."""
    # Public browser extension & managed-policy files under /usr/share and /etc inherit 0644 from umask 0022.
    prev_umask = os.umask(0o022)
    try:
        return _install_all_with_umask(src_dir, root)
    finally:
        os.umask(prev_umask)


def _install_all_with_umask(src_dir: pathlib.Path, root: pathlib.Path) -> tuple[str, str]:
    crx_rel = pathlib.Path("usr/share/neodesk/browser/neodesk-windows-compat.crx")
    crx_abs_runtime = "/" + crx_rel.as_posix()
    crx_dest = root / crx_rel
    ext_id, version = pack_crx3(src_dir, crx_dest)

    # Also copy unpacked extension source for Chromium/Electron/wrapper inspection.
    unpacked_dest = root / "usr/share/neodesk/browser/windows-download-compat"
    unpacked_dest.mkdir(parents=True, exist_ok=True)
    for p in sorted(src_dir.rglob("*")):
        if p.is_file():
            dst = unpacked_dest / p.relative_to(src_dir)
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_bytes(p.read_bytes())

    # Local update manifest (file://) for managed policy force-install fallback.
    update_xml_rel = pathlib.Path("usr/share/neodesk/browser/update.xml")
    update_xml_dest = root / update_xml_rel
    update_xml_dest.write_text(
        f'<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<gupdate xmlns="http://www.google.com/update2/response" protocol="2.0">\n'
        f'  <app appid="{ext_id}">\n'
        f'    <updatecheck codebase="file://{crx_abs_runtime}" version="{version}" />\n'
        f"  </app>\n"
        f"</gupdate>\n",
        encoding="utf-8",
    )

    ext_json = (
        json.dumps(
            {
                "external_crx": crx_abs_runtime,
                "external_version": version,
            },
            indent=2,
        )
        + "\n"
    )

    ext_dirs = [
        "opt/google/chrome/extensions",
        "usr/share/google-chrome/extensions",
        "usr/share/chromium/extensions",
        "usr/share/brave/extensions",
    ]
    for d in ext_dirs:
        p = root / d
        p.mkdir(parents=True, exist_ok=True)
        # Remove any stale previous neodesk extension descriptor (if repacked with new key).
        for old in p.glob("*.json"):
            try:
                if "neodesk-windows-compat.crx" in old.read_text(encoding="utf-8", errors="ignore"):
                    old.unlink()
            except OSError:
                continue
        f = p / f"{ext_id}.json"
        f.write_text(ext_json, encoding="utf-8")

    policy = (
        json.dumps(
            {
                "ExtensionInstallForcelist": [
                    f"{ext_id};file:///usr/share/neodesk/browser/update.xml",
                ],
                "ExtensionSettings": {
                    ext_id: {
                        "installation_mode": "force_installed",
                        "update_url": "file:///usr/share/neodesk/browser/update.xml",
                        "toolbar_pin": "force_pinned",
                    }
                },
            },
            indent=2,
        )
        + "\n"
    )

    policy_dirs = [
        "etc/opt/chrome/policies/managed",
        "etc/chromium/policies/managed",
        "etc/brave/policies/managed",
    ]
    for d in policy_dirs:
        p = root / d
        p.mkdir(parents=True, exist_ok=True)
        f = p / "neodesk-windows-compat.json"
        f.write_text(policy, encoding="utf-8")

    # Record metadata for diagnostics / Settings UI.
    meta = root / "usr/share/neodesk/browser/windows-compat-meta.json"
    meta.write_text(
        json.dumps({"extension_id": ext_id, "version": version, "crx": crx_abs_runtime}, indent=2) + "\n",
        encoding="utf-8",
    )

    return ext_id, version


def main() -> None:
    """CLI entry point for packaging and installing the Windows download compat extension."""
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", required=True, type=pathlib.Path)
    ap.add_argument("--root", default=pathlib.Path("/"), type=pathlib.Path)
    args = ap.parse_args()
    ext_id, version = install_all(args.src, args.root)
    sys.stdout.write(f"Installed NeoDesk Windows Download Compatibility CRX3: id={ext_id} version={version}\n")


if __name__ == "__main__":
    main()
