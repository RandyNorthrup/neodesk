#!/usr/bin/env python3
"""Pack and install NeoDesk's Windows Download Compatibility MV3 extension (CRX3).

Generates a valid CRX3 archive with an ephemeral RSA-2048 signing key (no private
key is ever committed or retained) and installs external-extension descriptors +
managed browser policies for Chrome, Chromium, and Brave.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import struct
import subprocess
import tempfile
import zipfile


def pb_varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def pb_bytes(field_num: int, data: bytes) -> bytes:
    tag = (field_num << 3) | 2
    return pb_varint(tag) + pb_varint(len(data)) + data


def crx_id_from_spki(spki_der: bytes) -> tuple[bytes, str]:
    raw_id = hashlib.sha256(spki_der).digest()[:16]
    chars = []
    for b in raw_id:
        chars.append(chr(ord("a") + (b >> 4)))
        chars.append(chr(ord("a") + (b & 0x0F)))
    return raw_id, "".join(chars)


def pack_crx3(src_dir: pathlib.Path, crx_out: pathlib.Path) -> tuple[str, str]:
    manifest = json.loads((src_dir / "manifest.json").read_text(encoding="utf-8"))
    version = str(manifest["version"])

    with tempfile.TemporaryDirectory(prefix="neodesk-crx3-") as td:
        tdir = pathlib.Path(td)
        zip_path = tdir / "ext.zip"
        key_pem = tdir / "key.pem"
        pub_der = tdir / "pub.der"
        sig_input = tdir / "sig_input.bin"
        sig_out = tdir / "sig.bin"

        with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for p in sorted(src_dir.rglob("*")):
                if p.is_file():
                    zf.write(p, p.relative_to(src_dir).as_posix())

        zip_bytes = zip_path.read_bytes()

        subprocess.run(
            ["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", str(key_pem)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        subprocess.run(
            ["openssl", "pkey", "-in", str(key_pem), "-pubout", "-outform", "DER", "-out", str(pub_der)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        spki_der = pub_der.read_bytes()
        raw_id, ext_id = crx_id_from_spki(spki_der)

        # SignedData protobuf: field 1 (bytes) = crx_id
        signed_header_data = pb_bytes(1, raw_id)
        # Signature payload: b"CRX3 SignedData\x00" + le32(len(signed_header_data)) + signed_header_data + zip
        payload = (
            b"CRX3 SignedData\x00"
            + struct.pack("<I", len(signed_header_data))
            + signed_header_data
            + zip_bytes
        )
        sig_input.write_bytes(payload)
        subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", str(key_pem), "-out", str(sig_out), str(sig_input)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        sig_bytes = sig_out.read_bytes()

        # AsymmetricKeyProof: field 1 = public_key (SPKI DER), field 2 = signature
        proof = pb_bytes(1, spki_der) + pb_bytes(2, sig_bytes)
        # CrxFileHeader: field 2 = sha256_with_rsa (AsymmetricKeyProof), field 10000 = signed_header_data
        header = pb_bytes(2, proof) + pb_bytes(10000, signed_header_data)

        crx_bytes = b"Cr24" + struct.pack("<II", 3, len(header)) + header + zip_bytes
        crx_out.parent.mkdir(parents=True, exist_ok=True)
        crx_out.write_bytes(crx_bytes)
        os.chmod(crx_out, 0o644)

    return ext_id, version


def install_all(src_dir: pathlib.Path, root: pathlib.Path) -> tuple[str, str]:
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
            os.chmod(dst, 0o644)

    # Local update manifest (file://) for managed policy force-install fallback.
    update_xml_rel = pathlib.Path("usr/share/neodesk/browser/update.xml")
    update_xml_dest = root / update_xml_rel
    update_xml_dest.write_text(
        f'<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<gupdate xmlns="http://www.google.com/update2/response" protocol="2.0">\n'
        f'  <app appid="{ext_id}">\n'
        f'    <updatecheck codebase="file://{crx_abs_runtime}" version="{version}" />\n'
        f'  </app>\n'
        f'</gupdate>\n',
        encoding="utf-8",
    )
    os.chmod(update_xml_dest, 0o644)

    ext_json = json.dumps(
        {
            "external_crx": crx_abs_runtime,
            "external_version": version,
        },
        indent=2,
    ) + "\n"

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
                pass
        f = p / f"{ext_id}.json"
        f.write_text(ext_json, encoding="utf-8")
        os.chmod(f, 0o644)

    policy = json.dumps(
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
    ) + "\n"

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
        os.chmod(f, 0o644)

    # Record metadata for diagnostics / Settings UI.
    meta = root / "usr/share/neodesk/browser/windows-compat-meta.json"
    meta.write_text(
        json.dumps({"extension_id": ext_id, "version": version, "crx": crx_abs_runtime}, indent=2) + "\n",
        encoding="utf-8",
    )
    os.chmod(meta, 0o644)

    return ext_id, version


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", required=True, type=pathlib.Path)
    ap.add_argument("--root", default=pathlib.Path("/"), type=pathlib.Path)
    args = ap.parse_args()
    ext_id, version = install_all(args.src, args.root)
    print(f"Installed NeoDesk Windows Download Compatibility CRX3: id={ext_id} version={version}")


if __name__ == "__main__":
    main()
