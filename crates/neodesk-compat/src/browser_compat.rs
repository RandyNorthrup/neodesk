// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust CRX3 packager & installer for the NeoDesk Windows Download Compatibility MV3 extension.
//!
//! Replaces the build-time Python helper so `packaging/arch/PKGBUILD` remains 100% pure native Rust
//! with zero Python build or runtime dependencies (`makedepends=('rust')`).

use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_core::paths;

const OPENSSL: &str = "/usr/bin/openssl";

fn pb_varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    loop {
        #[allow(clippy::cast_possible_truncation)] // masked to low 7 bits
        let chunk = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            out.push(chunk | 0x80);
        } else {
            out.push(chunk);
            break;
        }
    }
    out
}

fn pb_bytes(field_num: u64, data: &[u8]) -> Vec<u8> {
    let mut out = pb_varint((field_num << 3) | 2);
    out.extend_from_slice(&pb_varint(data.len() as u64));
    out.extend_from_slice(data);
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn collect_files_sorted(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut stack = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
        for entry in rd {
            let entry = entry.map_err(|e| format!("dir entry {}: {e}", dir.display()))?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| format!("strip_prefix: {e}"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push((rel, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Build an uncompressed (STORE) standard PKZIP archive in memory for `files`.
fn build_store_zip(files: &[(String, PathBuf)]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for (rel, path) in files {
        let data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let name = rel.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| format!("filename too long: {rel}"))?;
        let data_len = u32::try_from(data.len()).map_err(|_| format!("file too large: {rel}"))?;
        let local_offset = u32::try_from(out.len()).map_err(|_| "zip archive exceeded 4 GiB".to_owned())?;
        let crc = crc32_ieee(&data);

        // Local file header (30 bytes + name + data)
        out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes()); // version needed (2.0)
        out.extend_from_slice(&0_u16.to_le_bytes()); // flags
        out.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        out.extend_from_slice(name);
        out.extend_from_slice(&data);

        // Central directory header (46 bytes + name)
        central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0_u16.to_le_bytes()); // flags
        central.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
        central.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0_u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name);
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| "zip central directory offset overflow".to_owned())?;
    let cd_size = u32::try_from(central.len()).map_err(|_| "zip central directory size overflow".to_owned())?;
    let count = u16::try_from(files.len()).map_err(|_| "too many files in zip".to_owned())?;
    out.extend_from_slice(&central);

    // End of central directory record (22 bytes)
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0_u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // comment len
    Ok(out)
}

fn run_openssl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(OPENSSL)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to run {OPENSSL}: {e}"))?;
    if !out.status.success() {
        return Err(format!("openssl {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout)
}

fn crx_id_from_sha256(digest: &[u8]) -> Result<([u8; 16], String), String> {
    if digest.len() < 16 {
        return Err("openssl sha256 digest shorter than 16 bytes".to_owned());
    }
    let mut raw = [0_u8; 16];
    raw.copy_from_slice(&digest[..16]);
    let mut ext_id = String::with_capacity(32);
    for b in raw {
        ext_id.push(char::from(b'a' + (b >> 4)));
        ext_id.push(char::from(b'a' + (b & 0x0F)));
    }
    Ok((raw, ext_id))
}

/// Pack `src_dir` into a signed CRX3 archive at `crx_out` using an ephemeral RSA-2048 key and
/// return `(extension_id, version)`.
///
/// # Errors
/// Returns an error if reading `manifest.json`, zipping, OpenSSL signing, or writing fails.
pub fn pack_crx3(src_dir: &Path, crx_out: &Path) -> Result<(String, String), String> {
    let manifest_raw =
        fs::read_to_string(src_dir.join("manifest.json")).map_err(|e| format!("read manifest.json: {e}"))?;
    let manifest: serde_json::Value =
        serde_json::from_str(&manifest_raw).map_err(|e| format!("parse manifest.json: {e}"))?;
    let version = manifest
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "manifest.json missing string 'version'".to_owned())?
        .to_owned();

    let files = collect_files_sorted(src_dir)?;
    let zip_bytes = build_store_zip(&files)?;

    // Ephemeral 0700 scratch directory (private key never leaves this directory and is removed below).
    let scratch = std::env::temp_dir().join(format!(
        "neodesk-crx3-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    ));
    fs::DirBuilder::new().mode(0o700).create(&scratch).map_err(|e| format!("mkdir {}: {e}", scratch.display()))?;
    let res = (|| -> Result<(String, String), String> {
        let key_pem = scratch.join("key.pem");
        let pub_der = scratch.join("pub.der");
        let sig_input = scratch.join("sig_input.bin");
        let sig_out = scratch.join("sig.bin");

        let key_s = key_pem.to_string_lossy().into_owned();
        let pub_s = pub_der.to_string_lossy().into_owned();
        let sig_in_s = sig_input.to_string_lossy().into_owned();
        let sig_out_s = sig_out.to_string_lossy().into_owned();

        run_openssl(&["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", &key_s])?;
        run_openssl(&["pkey", "-in", &key_s, "-pubout", "-outform", "DER", "-out", &pub_s])?;
        let spki_der = fs::read(&pub_der).map_err(|e| format!("read pub.der: {e}"))?;
        let digest = run_openssl(&["dgst", "-sha256", "-binary", &pub_s])?;
        let (raw_id, ext_id) = crx_id_from_sha256(&digest)?;

        let signed_header_data = pb_bytes(1, &raw_id);
        let shd_len =
            u32::try_from(signed_header_data.len()).map_err(|_| "CRX3 signed_header_data overflow".to_owned())?;
        let mut payload = Vec::with_capacity(16 + 4 + signed_header_data.len() + zip_bytes.len());
        payload.extend_from_slice(b"CRX3 SignedData\0");
        payload.extend_from_slice(&shd_len.to_le_bytes());
        payload.extend_from_slice(&signed_header_data);
        payload.extend_from_slice(&zip_bytes);
        fs::write(&sig_input, &payload).map_err(|e| format!("write sig_input: {e}"))?;

        run_openssl(&["dgst", "-sha256", "-sign", &key_s, "-out", &sig_out_s, &sig_in_s])?;
        let sig_bytes = fs::read(&sig_out).map_err(|e| format!("read sig.bin: {e}"))?;

        let mut proof = pb_bytes(1, &spki_der);
        proof.extend_from_slice(&pb_bytes(2, &sig_bytes));
        let mut header = pb_bytes(2, &proof);
        header.extend_from_slice(&pb_bytes(10_000, &signed_header_data));

        let hdr_len = u32::try_from(header.len()).map_err(|_| "CRX3 header overflow".to_owned())?;
        let mut crx_bytes = Vec::with_capacity(12 + header.len() + zip_bytes.len());
        crx_bytes.extend_from_slice(b"Cr24");
        crx_bytes.extend_from_slice(&3_u32.to_le_bytes());
        crx_bytes.extend_from_slice(&hdr_len.to_le_bytes());
        crx_bytes.extend_from_slice(&header);
        crx_bytes.extend_from_slice(&zip_bytes);

        if let Some(parent) = crx_out.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        fs::write(crx_out, &crx_bytes).map_err(|e| format!("write {}: {e}", crx_out.display()))?;
        Ok((ext_id, version))
    })();
    let _ = paths::remove_tree(&scratch);
    res
}

/// Package and install the NeoDesk Windows Download Compatibility CRX3, unpacked sources,
/// local `update.xml`, external descriptors, and Chromium/Chrome/Brave managed policies under `root`.
///
/// # Errors
/// Returns an error if packaging or writing any file under `root` fails.
pub fn install_browser_compat(src_dir: &Path, root: &Path) -> Result<(String, String), String> {
    let crx_rel = "usr/share/neodesk/browser/neodesk-windows-compat.crx";
    let crx_abs_runtime = format!("/{crx_rel}");
    let (ext_id, version) = pack_crx3(src_dir, &root.join(crx_rel))?;

    // Copy unpacked extension source for Chromium/Electron/wrapper inspection.
    let unpacked_dest = root.join("usr/share/neodesk/browser/windows-download-compat");
    for (rel, src_file) in collect_files_sorted(src_dir)? {
        let dst = unpacked_dest.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        fs::copy(&src_file, &dst).map_err(|e| format!("copy {} -> {}: {e}", src_file.display(), dst.display()))?;
    }

    // Local update manifest (file://) for managed policy force-install fallback.
    let update_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <gupdate xmlns=\"http://www.google.com/update2/response\" protocol=\"2.0\">\n\
           <app appid=\"{ext_id}\">\n\
             <updatecheck codebase=\"file://{crx_abs_runtime}\" version=\"{version}\" />\n\
           </app>\n\
         </gupdate>\n"
    );
    fs::write(root.join("usr/share/neodesk/browser/update.xml"), update_xml)
        .map_err(|e| format!("write update.xml: {e}"))?;

    let ext_json = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::json!({
            "external_crx": crx_abs_runtime,
            "external_version": version,
        }))
        .map_err(|e| format!("serialize ext json: {e}"))?
    );

    for d in [
        "opt/google/chrome/extensions",
        "usr/share/google-chrome/extensions",
        "usr/share/chromium/extensions",
        "usr/share/brave/extensions",
    ] {
        let dir = root.join(d);
        fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("json")
                    && fs::read_to_string(&p).is_ok_and(|s| s.contains("neodesk-windows-compat.crx"))
                {
                    let _ = fs::remove_file(&p);
                }
            }
        }
        fs::write(dir.join(format!("{ext_id}.json")), &ext_json)
            .map_err(|e| format!("write {d}/{ext_id}.json: {e}"))?;
    }

    let policy = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::json!({
            "ExtensionInstallForcelist": [
                format!("{ext_id};file:///usr/share/neodesk/browser/update.xml"),
            ],
            "ExtensionSettings": {
                &ext_id: {
                    "installation_mode": "force_installed",
                    "update_url": "file:///usr/share/neodesk/browser/update.xml",
                    "toolbar_pin": "force_pinned",
                }
            }
        }))
        .map_err(|e| format!("serialize policy json: {e}"))?
    );

    for d in ["etc/opt/chrome/policies/managed", "etc/chromium/policies/managed", "etc/brave/policies/managed"] {
        let dir = root.join(d);
        fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        fs::write(dir.join("neodesk-windows-compat.json"), &policy)
            .map_err(|e| format!("write {d}/neodesk-windows-compat.json: {e}"))?;
    }

    let meta = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::json!({
            "extension_id": ext_id,
            "version": version,
            "crx": crx_abs_runtime,
        }))
        .map_err(|e| format!("serialize meta json: {e}"))?
    );
    fs::write(root.join("usr/share/neodesk/browser/windows-compat-meta.json"), meta)
        .map_err(|e| format!("write windows-compat-meta.json: {e}"))?;

    Ok((ext_id, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_valid_crx3_and_installs_browser_policies_pure_rust() {
        let src = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../../data/browser/windows-download-compat");
        let tmp = tempfile::tempdir().expect("tempdir");
        let (ext_id, version) = install_browser_compat(&src, tmp.path()).expect("install_browser_compat");
        assert_eq!(ext_id.len(), 32);
        assert!(ext_id.bytes().all(|b| (b'a'..=b'p').contains(&b)));
        assert_ne!(version, "");

        let crx = fs::read(tmp.path().join("usr/share/neodesk/browser/neodesk-windows-compat.crx")).expect("crx");
        assert_eq!(&crx[..4], b"Cr24");
        assert_eq!(u32::from_le_bytes([crx[4], crx[5], crx[6], crx[7]]), 3);
        let hdr_len = u32::from_le_bytes([crx[8], crx[9], crx[10], crx[11]]) as usize;
        let zip_part = &crx[12 + hdr_len..];
        assert_eq!(&zip_part[..4], b"PK\x03\x04");
        assert!(zip_part.windows(4).any(|w| w == b"PK\x05\x06"));

        let policy = fs::read_to_string(tmp.path().join("etc/opt/chrome/policies/managed/neodesk-windows-compat.json"))
            .expect("policy");
        assert!(policy.contains(&ext_id));
        assert!(policy.contains("force_installed"));
    }
}
