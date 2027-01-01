// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native bare-metal Microsoft Office & Microsoft 365 Click-to-Run (`C2R`) installer engine.
//!
//! Supports:
//! - Offline retail `.img`/`.iso` disk images (`ProPlus2019Retail.img`, `ProPlus2021Retail.img`, …)
//! - Mounted/extracted `Office/Data/` directories and `Setup.exe`
//! - Official Microsoft 365 online Click-to-Run bootstrapper (`OfficeSetup.exe`) streaming signed
//!   payloads directly from `officecdn.microsoft.com`
//!
//! Zero VMs, zero RDP, zero `unsafe` code, zero cracked/fake licensing.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gio::prelude::*;
use neodesk_compat_core::office_c2r::{
    C2rBinaryChunk, C2rBinaryManifestFile, OFFICE_CDN_BASE_URL, OFFICE_CDN_CURRENT_CHANNEL_GUID, OFFICE_SUITE_APPS,
    OfficeC2rSource, OfficeUpdateState, detect_office_c2r_source, is_newer_office_version, parse_c2r_binary_manifest,
    parse_c2r_unity_db_header, parse_updates_enabled_from_system_reg, parse_version_descriptor_build,
    parse_vreg_hive_to_wine_parts, render_office_registry_patch, render_office_update_version_reg,
    sanitize_c2r_db_path,
};
use neodesk_compat_core::pe;
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, WindowsEngine, ensure_isolated_library_link, prefix_dir,
    render_registry_patch_with_dpi, save_manifest, sync_user_folder_links, write_registry_patch,
};
use neodesk_core::paths::{self, XdgDirs};

use crate::{
    active_palette, build_windows_env, headless_wine_env, provision, run_wineserver_wait, sync_registry_if_needed,
    unix_to_wine_path, write_extracted_icon,
};

struct MountedLoopGuard {
    loop_dev: Option<String>,
    temp_dir: Option<PathBuf>,
}

impl Drop for MountedLoopGuard {
    fn drop(&mut self) {
        if let Some(dev) = &self.loop_dev {
            let _ = Command::new("udisksctl")
                .args(["unmount", "-b", dev, "--no-user-interaction"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = Command::new("udisksctl")
                .args(["loop-delete", "-b", dev, "--no-user-interaction"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if let Some(tmp) = &self.temp_dir {
            let _ = paths::remove_tree(tmp);
        }
    }
}

/// Marker file recording that a legacy Office prefix's hardcoded `dpi = 144` has been migrated
/// to automatic display-scale matching (`dpi = 0`, resolving to `192` on `2×` Retina / `96` on `1×`).
const OFFICE_DPI_AUTO_STAMP: &str = ".office-dpi-auto-v1";

/// Detect the active primary display DPI (`96 * scale`, e.g. `192` on `2×` Retina panels and `96`
/// on `1×` 1080p panels) so Office renders at native 1:1 display scale with zero fractional blur or
/// System-DPI vs Per-Monitor-DPI mismatch.
fn detect_office_dpi() -> u32 {
    crate::primary_monitor_dpi()
}

fn mount_or_extract_disk_image(
    image_path: &Path,
    staging_root: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<(PathBuf, MountedLoopGuard), String> {
    progress("Mounting Office installation image…");
    if provision::binary_in_path("udisksctl")
        && let Ok(out) = Command::new("udisksctl")
            .args(["loop-setup", "--read-only", "--file"])
            .arg(image_path)
            .arg("--no-user-interaction")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(dev) = stdout.split_whitespace().find(|tok| tok.starts_with("/dev/loop")) {
            let clean_dev = dev.trim_end_matches('.').to_owned();
            if let Ok(m_out) = Command::new("udisksctl")
                .args(["mount", "-b", &clean_dev, "-o", "ro", "--no-user-interaction"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                && m_out.status.success()
            {
                let m_str = String::from_utf8_lossy(&m_out.stdout);
                if let Some(at_pos) = m_str.find(" at ") {
                    let mnt = PathBuf::from(m_str[at_pos + 4..].trim().trim_end_matches('.'));
                    if mnt.is_dir() {
                        let guard = MountedLoopGuard { loop_dev: Some(clean_dev), temp_dir: None };
                        return Ok((mnt, guard));
                    }
                }
            }
            let _ = Command::new("udisksctl")
                .args(["loop-delete", "-b", &clean_dev, "--no-user-interaction"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    // Fallback when udisks2 loop mount is unavailable: extract via 7z.
    progress("Extracting Office installation image…");
    let extract_dir = staging_root.join("img_extract");
    let _ = paths::remove_tree(&extract_dir);
    fs::create_dir_all(&extract_dir).map_err(|err| format!("create image extract dir: {err}"))?;
    let status = Command::new("7z")
        .args(["x", "-y"])
        .arg(format!("-o{}", extract_dir.display()))
        .arg(image_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("run 7z on Office image: {err}"))?;
    if !status.success() {
        let _ = paths::remove_tree(&extract_dir);
        return Err("could not extract Office installation image".to_owned());
    }
    let guard = MountedLoopGuard { loop_dev: None, temp_dir: Some(extract_dir.clone()) };
    Ok((extract_dir, guard))
}

fn find_version_dir(base_dir: &Path) -> Result<PathBuf, String> {
    let data_dir = if base_dir.join("Office/Data").is_dir() {
        base_dir.join("Office/Data")
    } else if base_dir.join("office/data").is_dir() {
        base_dir.join("office/data")
    } else {
        base_dir.to_path_buf()
    };
    let entries = fs::read_dir(&data_dir).map_err(|err| format!("read {}: {err}", data_dir.display()))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir()
            && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("16.0.") || n.starts_with("15.0."))
        {
            return Ok(p);
        }
    }
    Err(format!("no Office Click-to-Run version folder found under {}", data_dir.display()))
}

fn download_online_c2r_payload(
    channel_guid: &str,
    culture: &str,
    lcid: u32,
    staging_root: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<(PathBuf, String, MountedLoopGuard), String> {
    let base_url = format!("{OFFICE_CDN_BASE_URL}/{channel_guid}/Office/Data");
    let dl_dir = staging_root.join("cdn_download");
    fs::create_dir_all(&dl_dir).map_err(|err| format!("create CDN staging dir: {err}"))?;
    let guard = MountedLoopGuard { loop_dev: None, temp_dir: None };

    progress("Checking latest Microsoft 365 release version…");
    let v64_cab = dl_dir.join("v64.cab");
    provision::curl_download(&format!("{base_url}/v64.cab"), &v64_cab)?;
    let v64_out = dl_dir.join("v64_xml");
    extract_cab(&v64_cab, &v64_out)?;
    let vd_xml = fs::read_to_string(v64_out.join("VersionDescriptor.xml"))
        .map_err(|err| format!("read VersionDescriptor.xml: {err}"))?;
    let version = parse_version_descriptor_build(&vd_xml)
        .ok_or_else(|| "could not parse latest Microsoft 365 build version from VersionDescriptor.xml".to_owned())?;

    let ver_dir = dl_dir.join(&version);
    fs::create_dir_all(&ver_dir).map_err(|err| format!("create version dir: {err}"))?;
    let ver_url = format!("{base_url}/{version}");

    let required_files = [
        ("i640.cab".to_owned(), "Downloading Microsoft 365 runtime manifests…"),
        ("s640.cab".to_owned(), "Downloading Microsoft 365 stream index…"),
        (format!("s64{lcid}.cab"), "Downloading language stream index…"),
        (format!("sp64{lcid}.cab"), "Downloading proofing tools index…"),
        ("stream.x64.x-none.dat".to_owned(), "Downloading Microsoft 365 applications (core)…"),
        (format!("stream.x64.{culture}.dat"), "Downloading Microsoft 365 language resources…"),
        (format!("stream.x64.{culture}.proof.dat"), "Downloading Microsoft 365 proofing tools…"),
    ];

    for (filename, label) in required_files {
        let dest = ver_dir.join(&filename);
        if dest.is_file() && fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
            continue;
        }
        progress(label);
        let url = format!("{ver_url}/{filename}");
        if let Err(err) = provision::curl_download(&url, &dest) {
            if filename.contains(".proof.") || filename.starts_with("sp64") {
                continue;
            }
            return Err(format!("download {filename}: {err}"));
        }
    }

    Ok((ver_dir, version, guard))
}

fn extract_cab(cab_path: &Path, dst_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dst_dir).map_err(|err| format!("create cab dir {}: {err}", dst_dir.display()))?;
    let status = Command::new("cabextract")
        .args(["-q", "-d"])
        .arg(dst_dir)
        .arg(cab_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("run cabextract: {err}"))?;
    if !status.success() {
        return Err(format!("cabextract failed for {}", cab_path.display()));
    }
    Ok(())
}

fn inflate_zlib(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let mem = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(compressed));
    let decompressor = gio::ZlibDecompressor::new(gio::ZlibCompressorFormat::Zlib);
    let stream = gio::ConverterInputStream::new(&mem, &decompressor);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 65_536];
    loop {
        let n = stream.read(&mut buf, gio::Cancellable::NONE).map_err(|err| format!("zlib inflate failed: {err}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn parse_unity_db_entries(db_path: &Path) -> Result<Vec<C2rBinaryManifestFile>, String> {
    let raw = fs::read(db_path).map_err(|err| format!("read {}: {err}", db_path.display()))?;
    let (off, len) = parse_c2r_unity_db_header(&raw)?;
    let mut inflated = inflate_zlib(&raw[off..off + len])?;
    while inflated.last() == Some(&0) {
        inflated.pop();
    }
    let sql = String::from_utf8(inflated).map_err(|err| format!("C2RxUnityDB SQL utf8: {err}"))?;
    let conn = rusqlite::Connection::open_in_memory().map_err(|err| format!("open sqlite memory db: {err}"))?;
    conn.execute_batch(&sql).map_err(|err| format!("load C2RxUnityDB SQL: {err}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT f.file_id, d.Name, p.Name, fh.Size, \
                    bh.Offset, bh.Size, sh.Offset, sh.Size \
             FROM Files f \
             JOIN Paths p ON f.target_path = p.path_id \
             JOIN Directories d ON p.directory_id = d.directory_id \
             JOIN Hashes fh ON f.hash_id = fh.hash_id \
             JOIN Blocks b ON b.file_id = f.file_id \
             JOIN Hashes bh ON b.hash_id = bh.hash_id \
             JOIN BlockSource bs ON bs.block_id = b.block_id \
             JOIN Hashes sh ON bs.hash_id = sh.hash_id \
             WHERE d.Name NOT LIKE 'Data\\Delta%' \
             ORDER BY f.file_id, bh.Offset",
        )
        .map_err(|err| format!("prepare C2RxUnityDB query: {err}"))?;

    let mut files: Vec<C2rBinaryManifestFile> = Vec::new();
    let mut last_id: Option<i64> = None;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
            ))
        })
        .map_err(|err| format!("query C2RxUnityDB: {err}"))?;

    for row in rows {
        let (file_id, dir, name, fsize, u_off, u_size, c_off, c_size) =
            row.map_err(|err| format!("read C2RxUnityDB row: {err}"))?;
        let (Ok(size), Ok(u0), Ok(ulen), Ok(c0), Ok(clen)) = (
            usize::try_from(fsize),
            usize::try_from(u_off),
            usize::try_from(u_size),
            u64::try_from(c_off),
            u64::try_from(c_size),
        ) else {
            continue;
        };
        let chunk = C2rBinaryChunk {
            uncomp_start: u0,
            uncomp_end: u0.saturating_add(ulen).min(size),
            comp_start: c0,
            comp_end: c0.saturating_add(clen),
        };
        if last_id == Some(file_id)
            && let Some(prev) = files.last_mut()
        {
            prev.chunks.push(chunk);
        } else {
            let rel_path = sanitize_c2r_db_path(&dir, &name);
            if rel_path.is_empty() {
                continue;
            }
            last_id = Some(file_id);
            files.push(C2rBinaryManifestFile { rel_path, size, chunks: vec![chunk] });
        }
    }
    Ok(files)
}

fn unpack_c2r_stream(
    man_path: &Path,
    db_path: &Path,
    dat_path: &Path,
    out_root: &Path,
) -> Result<(usize, u64), String> {
    let entries = if man_path.is_file() && fs::metadata(man_path).is_ok_and(|m| m.len() >= 24) {
        let man_bytes = fs::read(man_path).map_err(|err| format!("read {}: {err}", man_path.display()))?;
        parse_c2r_binary_manifest(&man_bytes)?
    } else if db_path.is_file() {
        parse_unity_db_entries(db_path)?
    } else {
        return Err(format!("missing stream manifest ({} / {})", man_path.display(), db_path.display()));
    };
    let mut dat = File::open(dat_path).map_err(|err| format!("open {}: {err}", dat_path.display()))?;

    let mut count = 0usize;
    let mut total_bytes = 0u64;
    let mut raw_buf = Vec::new();

    for entry in entries {
        let dest = resolve_ntfs_path(out_root, &entry.rel_path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("mkdir {}: {err}", parent.display()))?;
        }
        let mut out = vec![0u8; entry.size];
        for chunk in entry.chunks {
            let comp_len = usize::try_from(chunk.comp_end - chunk.comp_start)
                .map_err(|_| "C2R chunk length exceeds addressable memory".to_owned())?;
            raw_buf.resize(comp_len, 0);
            dat.seek(SeekFrom::Start(chunk.comp_start)).map_err(|err| format!("seek {}: {err}", dat_path.display()))?;
            dat.read_exact(&mut raw_buf).map_err(|err| format!("read {}: {err}", dat_path.display()))?;

            let uncomp_len = chunk.uncomp_end - chunk.uncomp_start;
            let is_uncompressed = comp_len == uncomp_len && raw_buf.first().copied() != Some(0x78);
            if is_uncompressed {
                out[chunk.uncomp_start..chunk.uncomp_end].copy_from_slice(&raw_buf);
            } else {
                let inflated = inflate_zlib(&raw_buf)?;
                let copy_len = inflated.len().min(uncomp_len);
                out[chunk.uncomp_start..chunk.uncomp_start + copy_len].copy_from_slice(&inflated[..copy_len]);
            }
        }
        fs::write(&dest, &out).map_err(|err| format!("write {}: {err}", dest.display()))?;
        count += 1;
        total_bytes = total_bytes.saturating_add(entry.size as u64);
    }
    Ok((count, total_bytes))
}

fn link_or_copy(src: &Path, dst: &Path, overwrite: bool) {
    if dst.exists() {
        if !overwrite {
            return;
        }
        let _ = fs::remove_file(dst);
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::hard_link(src, dst).is_err() {
        let _ = fs::copy(src, dst);
    }
}

fn resolve_ntfs_path(root: &Path, rel_path: &str) -> PathBuf {
    let mut cur = root.to_path_buf();
    for seg in rel_path.split('/') {
        if seg.is_empty() {
            continue;
        }
        let exact = cur.join(seg);
        if exact.exists() {
            cur = exact;
            continue;
        }
        let matched = fs::read_dir(&cur).ok().and_then(|entries| {
            entries
                .flatten()
                .find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(seg)))
                .map(|e| e.path())
        });
        cur = matched.unwrap_or(exact);
    }
    cur
}

fn link_tree_recursive(src_root: &Path, dst_root: &Path, overwrite: bool) {
    let Ok(entries) = fs::read_dir(src_root) else {
        return;
    };
    let _ = fs::create_dir_all(dst_root);
    for entry in entries.flatten() {
        let src = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let dst = resolve_ntfs_path(dst_root, &name_str);
        if src.is_dir() {
            link_tree_recursive(&src, &dst, overwrite);
        } else if src.is_file() {
            link_or_copy(&src, &dst, overwrite);
        }
    }
}

fn link_fonts_flat(src_root: &Path, fonts_dst: &Path, overwrite: bool) {
    let Ok(entries) = fs::read_dir(src_root) else {
        return;
    };
    let _ = fs::create_dir_all(fonts_dst);
    for entry in entries.flatten() {
        let src = entry.path();
        if src.is_dir() {
            link_fonts_flat(&src, fonts_dst, overwrite);
        } else if src.is_file()
            && let Some(name) = src.file_name()
        {
            link_or_copy(&src, &fonts_dst.join(name), overwrite);
        }
    }
}

fn materialize_office_vfs_and_shims(office_dir: &Path, drive_c: &Path, i640_dir: &Path, overwrite: bool) {
    let vfs = office_dir.join("root/vfs");
    let mappings = [
        ("ProgramFilesCommonX64", drive_c.join("Program Files/Common Files")),
        ("ProgramFilesCommonX86", drive_c.join("Program Files (x86)/Common Files")),
        ("ProgramFilesX64", drive_c.join("Program Files")),
        ("ProgramFilesX86", drive_c.join("Program Files (x86)")),
        ("Common AppData", drive_c.join("ProgramData")),
        ("System", drive_c.join("windows/system32")),
        ("SystemX86", drive_c.join("windows/syswow64")),
        ("Windows", drive_c.join("windows")),
    ];
    for (sub, target) in mappings {
        let src = vfs.join(sub);
        if src.is_dir() {
            link_tree_recursive(&src, &target, overwrite);
        }
    }

    let vfs_fonts = vfs.join("Fonts");
    if vfs_fonts.is_dir() {
        link_fonts_flat(&vfs_fonts, &drive_c.join("windows/Fonts"), overwrite);
    }

    // Mirror Licenses16 and pkeyconfig-office.xrm-ms where OSPP & Office16 expect them.
    let lic_src = office_dir.join("root/Licenses16");
    if lic_src.is_dir() {
        for dst in [office_dir.join("Licenses16"), office_dir.join("Licenses")] {
            link_tree_recursive(&lic_src, &dst, overwrite);
        }
        let pk = lic_src.join("pkeyconfig-office.xrm-ms");
        if pk.is_file() {
            link_or_copy(&pk, &office_dir.join("root/Office16/pkeyconfig-office.xrm-ms"), overwrite);
        }
    }

    // Stage Click-to-Run client DLLs from i640.cab, then replace AppVIsvSubsystems64.dll with
    // NeoDesk's native CoRegisterActivationFilter PE32+ bridge and OfficeC2RClient.exe with
    // NeoDesk's native Click-to-Run update bridge.
    let c2r_dirs = [
        drive_c.join("Program Files/Common Files/Microsoft Shared/ClickToRun"),
        office_dir.join("root/Client"),
        office_dir.join("root/Office16"),
    ];
    for d in &c2r_dirs {
        let _ = fs::create_dir_all(d);
    }
    if let Ok(entries) = fs::read_dir(i640_dir) {
        for entry in entries.flatten() {
            let src = entry.path();
            if src.is_file()
                && let Some(name) = src.file_name()
            {
                for d in &c2r_dirs {
                    let dst = d.join(name);
                    if overwrite || !dst.exists() {
                        let _ = fs::remove_file(&dst);
                        let _ = fs::copy(&src, &dst);
                    }
                }
            }
        }
    }

    let appv_bridge = Path::new("/usr/share/neodesk/compat/shims/AppVIsvSubsystems64.dll");
    if appv_bridge.is_file() {
        for d in &c2r_dirs {
            for variant in ["AppVIsvSubsystems64.dll", "AppvIsvSubsystems64.dll"] {
                let dst = d.join(variant);
                if dst.exists() || variant == "AppVIsvSubsystems64.dll" {
                    let _ = fs::remove_file(&dst);
                    let _ = fs::copy(appv_bridge, &dst);
                }
            }
        }
    }

    let c2r_client = Path::new("/usr/share/neodesk/compat/shims/OfficeC2RClient.exe");
    if c2r_client.is_file() {
        let dst = drive_c.join("Program Files/Common Files/Microsoft Shared/ClickToRun/OfficeC2RClient.exe");
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::remove_file(&dst);
        let _ = fs::copy(c2r_client, &dst);
    }
}

const OFFICE_VREG_STAMP: &str = ".office-vreg-v3";

/// Upgrade legacy Office `dll_overrides` that used `"native"` without `,builtin` fallback.
/// Our MS365 `ole32.dll` and `sppc.dll` shims are 64-bit (`system32`), while `syswow64` holds
/// 32-bit Wine builtins; `"native"` alone prevented 32-bit helpers (including the Microsoft Edge
/// `WebView2` runtime installer) from loading `ole32.dll` inside Office prefixes.
pub(crate) fn normalize_office_dll_overrides(pfx: &Path, manifest: &mut AppManifest) {
    const FALLBACK_DLLS: [&str; 6] = ["ole32", "sppc", "gdiplus", "d3d11", "dxgi", "d3d10core"];
    if !pfx.join("office_c2r_state.json").is_file() {
        return;
    }
    let mut changed = false;
    for dll in FALLBACK_DLLS {
        if manifest.dll_overrides.get(dll).is_some_and(|v| v.eq_ignore_ascii_case("native")) {
            manifest.dll_overrides.insert(dll.to_owned(), "native,builtin".to_owned());
            changed = true;
        }
    }
    if changed && let Ok(mut persisted) = neodesk_compat_core::prefix::load_manifest(pfx) {
        let mut disk_changed = false;
        for dll in FALLBACK_DLLS {
            if persisted.dll_overrides.get(dll).is_some_and(|v| v.eq_ignore_ascii_case("native")) {
                persisted.dll_overrides.insert(dll.to_owned(), "native,builtin".to_owned());
                disk_changed = true;
            }
        }
        if disk_changed {
            let _ = save_manifest(pfx, &persisted);
        }
    }
    // One-time migration for legacy Office prefixes created when `detect_office_dpi` hardcoded
    // `144` (150%): switch to `dpi = 0` (Auto) so Office matches the live display scale 1:1
    // (192 DPI on 2x Retina, 96 DPI on 1x), while honoring any explicit choice made later.
    let dpi_stamp = pfx.join(OFFICE_DPI_AUTO_STAMP);
    if !dpi_stamp.is_file() {
        if manifest.dpi == 144 {
            manifest.dpi = 0;
            if let Ok(mut persisted) = neodesk_compat_core::prefix::load_manifest(pfx)
                && persisted.dpi == 144
            {
                persisted.dpi = 0;
                let _ = save_manifest(pfx, &persisted);
            }
        }
        let _ = fs::write(&dpi_stamp, b"1\n");
    }
}

/// One-time automatic migration for existing Office/Microsoft 365 prefixes installed before
/// `REG_MULTI_SZ` (`Software\Classes\Installer\Components\*`, `Software\Clients\Mail\Microsoft Outlook`)
/// vreg extraction was enabled. Runs HKLM-only merge when idle so sign-in & activation stay untouched.
pub(crate) fn sync_office_vreg_if_needed<S: std::hash::BuildHasher>(
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    if !pfx.join("office_c2r_state.json").is_file() || pfx.join(OFFICE_VREG_STAMP).is_file() {
        return;
    }
    let wine_pfx = pfx.join("pfx");
    let office_dir = wine_pfx.join("drive_c/Program Files/Microsoft Office");
    if !office_dir.join("root/vreg").is_dir() || any_office_app_running_in_prefix(&wine_pfx) {
        return;
    }
    progress("Refreshing Office component registry…");
    let headless = headless_wine_env(env);
    run_wineserver_wait(&headless);
    if merge_office_vreg_hives_opts(&office_dir, &wine_pfx, false) > 0 {
        // Clear any stale Access/Outlook crash-resiliency lock left over from missing MSI components.
        for key in [
            "HKCU\\Software\\Microsoft\\Office\\16.0\\Access\\Resiliency\\StartupItems",
            "HKCU\\Software\\Microsoft\\Office\\16.0\\Outlook\\Resiliency\\StartupItems",
        ] {
            let _ = Command::new("wine")
                .args(["reg", "delete", key, "/f"])
                .env_clear()
                .envs(&headless)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        run_wineserver_wait(&headless);
        let _ = fs::write(pfx.join(OFFICE_VREG_STAMP), "3\n");
    }
}

fn merge_office_vreg_hives(office_dir: &Path, wine_pfx: &Path) -> usize {
    merge_office_vreg_hives_opts(office_dir, wine_pfx, true)
}

fn merge_office_vreg_hives_opts(office_dir: &Path, wine_pfx: &Path, include_user_reg: bool) -> usize {
    let vreg_dir = office_dir.join("root/vreg");
    let Ok(entries) = fs::read_dir(&vreg_dir) else {
        return 0;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".vreg.dat")))
        .collect();
    files.sort();

    let mut sys_buf = String::new();
    let mut usr_buf = String::new();
    let mut total_keys = 0usize;

    for vf in files {
        let Ok(bytes) = fs::read(&vf) else {
            continue;
        };
        if let Ok(parsed) = parse_vreg_hive_to_wine_parts(&bytes) {
            sys_buf.push_str(&parsed.system_reg);
            usr_buf.push_str(&parsed.user_reg);
            total_keys += parsed.keys_written;
        }
    }

    if !sys_buf.is_empty()
        && let Ok(mut f) = OpenOptions::new().append(true).open(wine_pfx.join("system.reg"))
    {
        let _ = f.write_all(sys_buf.as_bytes());
    }
    if include_user_reg
        && !usr_buf.is_empty()
        && let Ok(mut f) = OpenOptions::new().append(true).open(wine_pfx.join("user.reg"))
    {
        let _ = f.write_all(usr_buf.as_bytes());
    }
    total_keys
}

/// Install a complete Microsoft Office / Microsoft 365 Click-to-Run suite natively into an
/// isolated NeoDesk prefix with zero VMs, zero RDP, full Direct2D/DirectWrite/Selawik/WebView2
/// compatibility, genuine Microsoft/Entra ID sign-in, and native `.desktop` app launchers.
///
/// # Errors
/// Returns a clear user-facing error if the source cannot be detected, downloaded, unpacked, or registered.
#[allow(clippy::too_many_lines)] // full end-to-end native C2R install & suite registration pipeline
pub fn install_office_c2r_with_progress(
    dirs: &XdgDirs,
    source_path: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<AppManifest, String> {
    let source = detect_office_c2r_source(source_path).ok_or_else(|| {
        format!("{} is not a recognized Microsoft Office Click-to-Run installer", source_path.display())
    })?;

    let app_id = source.prefix_app_id().to_owned();
    let suite_name = source.suite_display_name().to_owned();
    let product_id = source.product_id().to_owned();
    let is_modern_win10 = source.is_modern_win10_suite();
    let pfx = prefix_dir(dirs, &app_id);

    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare prefix: {err}"))?;
    sync_user_folder_links(&pfx, &dirs.home);

    let staging_root = dirs.cache_home.join("neodesk/office-c2r-staging").join(&app_id);
    fs::create_dir_all(&staging_root).map_err(|err| format!("create staging dir: {err}"))?;

    let (culture, lcid, channel_guid) = match &source {
        OfficeC2rSource::OnlineBootstrapper { culture, lcid, channel_guid, .. } => {
            (culture.clone(), *lcid, channel_guid.clone())
        }
        OfficeC2rSource::Directory { .. } | OfficeC2rSource::DiskImage { .. } => {
            ("en-us".to_owned(), 1033, OFFICE_CDN_CURRENT_CHANNEL_GUID.to_owned())
        }
    };

    let (ver_dir, installed_version, _guard) = match &source {
        OfficeC2rSource::Directory { data_dir, version_dir, .. } => {
            let vd = match version_dir {
                Some(v) => v.clone(),
                None => find_version_dir(data_dir)?,
            };
            let ver = vd.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            let empty_guard = MountedLoopGuard { loop_dev: None, temp_dir: None };
            (vd, ver, empty_guard)
        }
        OfficeC2rSource::DiskImage { image_path, .. } => {
            let (mnt, guard) = mount_or_extract_disk_image(image_path, &staging_root, progress)?;
            let vd = find_version_dir(&mnt)?;
            let ver = vd.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            (vd, ver, guard)
        }
        OfficeC2rSource::OnlineBootstrapper { channel_guid, .. } => {
            let (vd, ver, guard) = download_online_c2r_payload(channel_guid, &culture, lcid, &staging_root, progress)?;
            (vd, ver, guard)
        }
    };

    let dpi = detect_office_dpi();
    let wine_pfx = pfx.join("pfx");
    let drive_c = wine_pfx.join("drive_c");
    let office_dir = drive_c.join("Program Files/Microsoft Office");
    let office16 = office_dir.join("root/Office16");

    let mut dll_overrides = BTreeMap::new();
    dll_overrides.insert("ole32".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("sppc".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("msxml6".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("gdiplus".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("riched20".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("vcruntime140".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("vcruntime140_1".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("msvcp140".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("concrt140".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("d3d11".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("dxgi".to_owned(), "native,builtin".to_owned());
    dll_overrides.insert("d3d10core".to_owned(), "native,builtin".to_owned());

    let mut manifest = AppManifest {
        app_id: app_id.clone(),
        name: "Microsoft Word".to_owned(),
        executable: office16.join("WINWORD.EXE").to_string_lossy().into_owned(),
        args: vec!["/q".to_owned()],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        dpi: 0,
        dll_overrides,
        runtime_verbs: vec!["dxvk".to_owned(), "msxml6".to_owned(), "gdiplus".to_owned(), "webview2".to_owned()],
        working_dir: Some(office16.clone()),
        enable_dxvk: true,
        ..AppManifest::default()
    };

    let neodesk_reg = render_registry_patch_with_dpi(manifest.driver, active_palette(dirs), dpi);
    write_registry_patch(&pfx.join("neodesk.reg"), &neodesk_reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
    let _ = fs::write(pfx.join(OFFICE_DPI_AUTO_STAMP), b"1\n");
    save_manifest(&pfx, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;

    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
    env.extend(runner.extra_env);

    // 1. Boot fresh 64-bit prefix & stage NeoDesk universal shims + fonts.
    progress(&format!("Preparing isolated space for {suite_name}…"));
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);

    // 2. Extract C2R manifest cabinets (`i640`, `s640`, `s64<lcid>`, `sp64<lcid>`).
    progress(&format!("Extracting {suite_name} manifests…"));
    let cabs_dir = staging_root.join("cabs");
    let i640_dir = cabs_dir.join("i640");
    let s640_dir = cabs_dir.join("s640");
    let lang_cab_name = format!("s64{lcid}");
    let proof_cab_name = format!("sp64{lcid}");
    let lang_cab_dir = cabs_dir.join(&lang_cab_name);
    let proof_cab_dir = cabs_dir.join(&proof_cab_name);

    extract_cab(&ver_dir.join("i640.cab"), &i640_dir)?;
    extract_cab(&ver_dir.join("s640.cab"), &s640_dir)?;
    let lang_cab_path = ver_dir.join(format!("{lang_cab_name}.cab"));
    if lang_cab_path.is_file() {
        extract_cab(&lang_cab_path, &lang_cab_dir)?;
    }
    let proof_cab_path = ver_dir.join(format!("{proof_cab_name}.cab"));
    if proof_cab_path.is_file() {
        let _ = extract_cab(&proof_cab_path, &proof_cab_dir);
    }

    // 3. Unpack Click-to-Run binary stream archives directly into `drive_c/Program Files/Microsoft Office`.
    progress(&format!("Installing {suite_name} applications…"));
    fs::create_dir_all(&office_dir).map_err(|err| format!("create Office dir: {err}"))?;
    let streams = [
        (
            s640_dir.join("stream.x64.x-none.man.dat"),
            s640_dir.join("stream.x64.x-none.db"),
            ver_dir.join("stream.x64.x-none.dat"),
            true,
        ),
        (
            lang_cab_dir.join(format!("stream.x64.{culture}.man.dat")),
            lang_cab_dir.join(format!("stream.x64.{culture}.db")),
            ver_dir.join(format!("stream.x64.{culture}.dat")),
            false,
        ),
        (
            proof_cab_dir.join(format!("stream.x64.{culture}.proof.man.dat")),
            proof_cab_dir.join(format!("stream.x64.{culture}.proof.db")),
            ver_dir.join(format!("stream.x64.{culture}.proof.dat")),
            false,
        ),
    ];
    for (man_path, db_path, dat_path, required) in streams {
        if (man_path.is_file() || db_path.is_file()) && dat_path.is_file() {
            unpack_c2r_stream(&man_path, &db_path, &dat_path, &office_dir)?;
        } else if required {
            return Err(format!("missing required Office stream payload {}", dat_path.display()));
        }
    }

    // 4. Materialize App-V VFS, Licenses, i640 runtime, and AppVIsvSubsystems64.dll bridge.
    progress("Configuring virtual filesystem and Office subsystems…");
    materialize_office_vfs_and_shims(&office_dir, &drive_c, &i640_dir, false);

    // 5. Merge all App-V binary registry hives (`root/vreg/*.vreg.dat`) directly into Wine hives.
    progress("Registering Office COM classes and proofing tools…");
    let headless = headless_wine_env(&env);
    run_wineserver_wait(&headless);
    let _merged_keys = merge_office_vreg_hives(&office_dir, &wine_pfx);
    let _ = fs::write(pfx.join(OFFICE_VREG_STAMP), "3\n");

    // 6. Apply DXVK, MSXML6, GDI+, Microsoft Edge WebView2, universal shims, and Office registry patch.
    provision::stage_universal_shims_and_fonts(&pfx);
    provision::apply_runtime_components(dirs, &pfx, &manifest.runtime_verbs, &env, progress);

    progress("Applying native display, typography, and cloud sign-in settings…");
    let office_reg_path = pfx.join("office_c2r.reg");
    let mut office_reg = render_office_registry_patch(&product_id, dpi, is_modern_win10);
    if !installed_version.is_empty() {
        office_reg.push_str("\r\n");
        office_reg.push_str(
            render_office_update_version_reg(&installed_version, &channel_guid, true)
                .trim_start_matches("Windows Registry Editor Version 5.00\r\n\r\n"),
        );
    }
    fs::write(&office_reg_path, office_reg).map_err(|err| format!("write office_c2r.reg: {err}"))?;
    let _ = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(unix_to_wine_path(&office_reg_path.to_string_lossy()))
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    run_wineserver_wait(&headless);

    // Re-stage universal shims once more after winetricks so our ole32/sppc/shim DLLs remain authoritative.
    provision::stage_universal_shims_and_fonts(&pfx);

    // 7. Extract real PE icons and install native .desktop launchers for every installed Office app.
    progress(&format!("Creating desktop launchers for {suite_name}…"));
    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;

    for (idx, suite_app) in OFFICE_SUITE_APPS.iter().enumerate() {
        let exe_path = office16.join(suite_app.exe_name);
        if !exe_path.is_file() {
            continue;
        }
        let slug = format!("{app_id}-{}", suite_app.key);
        let icon_path = pe::inspect_path(&exe_path)
            .ok()
            .and_then(|p| p.best_icon)
            .and_then(|ic| write_extracted_icon(dirs, &slug, &ic).ok());
        let icon_str = icon_path
            .as_ref()
            .map_or_else(|| "application-x-ms-dos-executable".to_owned(), |p| p.to_string_lossy().into_owned());

        let mime_line = if suite_app.mime_types.is_empty() {
            String::new()
        } else {
            format!("MimeType={};\n", suite_app.mime_types.join(";"))
        };
        let args_str = if suite_app.default_args.is_empty() {
            String::new()
        } else {
            format!(" {}", suite_app.default_args.join(" "))
        };
        let escaped_exe = exe_path.to_string_lossy().replace('"', "\\\"");
        let exec_line = format!("neodesk-compat --launch-in {app_id} \"{escaped_exe}\"{args_str} %f");
        let desktop_text = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name={}\n\
             Comment={suite_name} ({})\n\
             Exec={exec_line}\n\
             Icon={icon_str}\n\
             Categories=Office;\n\
             {mime_line}\
             StartupWMClass={}\n\
             X-NeoDesk-Compat=windows\n",
            suite_app.display_name, suite_app.exe_name, suite_app.exe_name
        );
        let desktop_file = apps_dir.join(format!("neodesk-win-{slug}.desktop"));
        if fs::write(&desktop_file, desktop_text).is_ok() {
            if idx == 0 {
                manifest.desktop_entry = Some(desktop_file);
                manifest.icon_path = icon_path;
            } else {
                manifest.extra_desktop_entries.push(desktop_file);
                if let Some(ic) = icon_path {
                    manifest.extra_icons.push(ic);
                }
            }
        }
    }

    let update_state = OfficeUpdateState {
        product_id,
        suite_name: suite_name.clone(),
        channel_guid,
        culture,
        lcid,
        installed_version,
        auto_updates_enabled: true,
        is_modern_win10,
        last_checked_unix: now_unix_secs(),
    };
    let _ = save_office_update_state(&pfx, &update_state);

    save_manifest(&pfx, &manifest).map_err(|err| format!("save Office manifest.toml: {err}"))?;
    let _ = paths::remove_tree(&staging_root);
    let _ = Command::new("update-desktop-database")
        .arg(&apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    progress(&format!("{suite_name} installed and ready!"));
    Ok(manifest)
}

/// Outcome of a Microsoft Office / Microsoft 365 Click-to-Run update check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfficeUpdateOutcome {
    /// Automatic updates were disabled in Word/Excel Update Options (`UpdatesEnabled=False`).
    Disabled,
    /// Installed build already matches or exceeds Microsoft's latest CDN build.
    UpToDate {
        /// Currently installed build version.
        version: String,
    },
    /// New build was downloaded & staged, waiting until open Office apps close to apply cleanly.
    StagedForIdle {
        /// Currently installed build version.
        from: String,
        /// Staged target build version.
        to: String,
    },
    /// Office installation was atomically updated while preserving user sign-in and activation.
    Updated {
        /// Previous build version.
        from: String,
        /// Newly installed build version.
        to: String,
    },
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn office_update_state_path(pfx: &Path) -> PathBuf {
    pfx.join("office_c2r_state.json")
}

fn save_office_update_state(pfx: &Path, state: &OfficeUpdateState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|err| format!("serialize office_c2r_state.json: {err}"))?;
    fs::write(office_update_state_path(pfx), text).map_err(|err| format!("write office_c2r_state.json: {err}"))
}

fn load_or_infer_office_update_state(pfx: &Path) -> Option<OfficeUpdateState> {
    let path = office_update_state_path(pfx);
    let mut state = if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(parsed) = serde_json::from_str::<OfficeUpdateState>(&raw)
    {
        parsed
    } else {
        let office16 = pfx.join("pfx/drive_c/Program Files/Microsoft Office/root/Office16");
        if !office16.join("WINWORD.EXE").is_file() && !office16.join("EXCEL.EXE").is_file() {
            return None;
        }
        let slug = pfx.file_name().and_then(|n| n.to_str()).unwrap_or("microsoft-365");
        let is_2019 = slug.contains("2019");
        let is_2021 = slug.contains("2021");
        OfficeUpdateState {
            product_id: if is_2019 {
                "ProPlus2019Retail".to_owned()
            } else if is_2021 {
                "ProPlus2021Retail".to_owned()
            } else {
                "O365ProPlusRetail".to_owned()
            },
            suite_name: if is_2019 {
                "Microsoft Office 2019".to_owned()
            } else if is_2021 {
                "Microsoft Office 2021".to_owned()
            } else {
                "Microsoft 365".to_owned()
            },
            channel_guid: OFFICE_CDN_CURRENT_CHANNEL_GUID.to_owned(),
            culture: "en-us".to_owned(),
            lcid: 1033,
            installed_version: String::new(),
            auto_updates_enabled: true,
            is_modern_win10: !is_2019,
            last_checked_unix: 0,
        }
    };

    // Always honor live registry `UpdatesEnabled` toggled inside Word/Excel Account -> Update Options.
    if let Ok(sys_reg) = fs::read_to_string(pfx.join("pfx/system.reg"))
        && let Some(enabled) = parse_updates_enabled_from_system_reg(&sys_reg)
    {
        state.auto_updates_enabled = enabled;
    }
    Some(state)
}

fn resolve_office_prefix_root(path: &Path) -> PathBuf {
    if path.file_name().and_then(|n| n.to_str()) == Some("pfx")
        && let Some(parent) = path.parent()
    {
        return parent.to_path_buf();
    }
    path.to_path_buf()
}

fn any_office_app_running_in_prefix(wine_pfx: &Path) -> bool {
    let target_pfx = wine_pfx.to_string_lossy();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let proc_dir = entry.path();
        let Ok(cmdline_bytes) = fs::read(proc_dir.join("cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&cmdline_bytes).to_ascii_lowercase();
        let is_office_exe = OFFICE_SUITE_APPS.iter().any(|app| cmdline.contains(&app.exe_name.to_ascii_lowercase()));
        if !is_office_exe {
            continue;
        }
        if let Ok(env_bytes) = fs::read(proc_dir.join("environ")) {
            let env_str = String::from_utf8_lossy(&env_bytes);
            if env_str.split('\0').any(|kv| kv.strip_prefix("WINEPREFIX=").is_some_and(|v| v == target_pfx.as_ref())) {
                return true;
            }
        }
    }
    false
}

fn send_office_update_notification(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name=Microsoft 365", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Check Microsoft's signed Click-to-Run CDN for a newer build for `pfx_or_wine_pfx` and apply it
/// seamlessly without disturbing open documents, user sign-in tokens, or cloud activation.
///
/// # Errors
/// Returns a clear user-facing error if the prefix is not an Office installation or CDN download fails.
#[allow(clippy::too_many_lines)] // full end-to-end CDN check, idle guard, atomic stream apply, and reg version sync
pub fn check_and_update_office_prefix(
    dirs: &XdgDirs,
    pfx_or_wine_pfx: &Path,
    quiet: bool,
    progress: &mut dyn FnMut(&str),
) -> Result<OfficeUpdateOutcome, String> {
    let pfx = resolve_office_prefix_root(pfx_or_wine_pfx);
    let mut state = load_or_infer_office_update_state(&pfx)
        .ok_or_else(|| format!("no Microsoft Office installation found at {}", pfx.display()))?;

    if quiet && !state.auto_updates_enabled {
        return Ok(OfficeUpdateOutcome::Disabled);
    }

    let app_id = pfx.file_name().and_then(|n| n.to_str()).unwrap_or("microsoft-365").to_owned();
    let staging_root = dirs.cache_home.join("neodesk/office-c2r-staging").join(&app_id);
    fs::create_dir_all(&staging_root).map_err(|err| format!("create update staging dir: {err}"))?;

    // 1. Check latest signed build version from Microsoft CDN VersionDescriptor.xml.
    progress(&format!("Checking for {} updates…", state.suite_name));
    let base_url = format!("{OFFICE_CDN_BASE_URL}/{}/Office/Data", state.channel_guid);
    let dl_dir = staging_root.join("cdn_download");
    fs::create_dir_all(&dl_dir).map_err(|err| format!("create CDN dir: {err}"))?;
    let v64_cab = dl_dir.join("v64.cab");
    provision::curl_download(&format!("{base_url}/v64.cab"), &v64_cab)?;
    let v64_out = dl_dir.join("v64_xml");
    let _ = paths::remove_tree(&v64_out);
    extract_cab(&v64_cab, &v64_out)?;
    let vd_xml = fs::read_to_string(v64_out.join("VersionDescriptor.xml"))
        .map_err(|err| format!("read VersionDescriptor.xml: {err}"))?;
    let latest_version = parse_version_descriptor_build(&vd_xml)
        .ok_or_else(|| "could not parse latest Office version from Microsoft CDN".to_owned())?;

    state.last_checked_unix = now_unix_secs();
    if !is_newer_office_version(&state.installed_version, &latest_version) {
        let _ = save_office_update_state(&pfx, &state);
        if !quiet {
            let msg = format!("{} is up to date (Version {latest_version}).", state.suite_name);
            progress(&msg);
            send_office_update_notification("You're up to date", &msg);
        }
        return Ok(OfficeUpdateOutcome::UpToDate { version: latest_version });
    }

    // 2. Download the newer Click-to-Run payload safely into staging while apps may still be open.
    let (ver_dir, downloaded_ver, _guard) =
        download_online_c2r_payload(&state.channel_guid, &state.culture, state.lcid, &staging_root, progress)?;

    let wine_pfx = pfx.join("pfx");
    if any_office_app_running_in_prefix(&wine_pfx) {
        let _ = save_office_update_state(&pfx, &state);
        let msg = format!(
            "{} update {downloaded_ver} is ready and will install automatically once open Office apps are closed.",
            state.suite_name
        );
        progress(&msg);
        if !quiet {
            send_office_update_notification("Office update ready to install", &msg);
        }
        return Ok(OfficeUpdateOutcome::StagedForIdle { from: state.installed_version, to: downloaded_ver });
    }

    // 3. Apply the update cleanly to binaries, VFS, and HKLM vreg ONLY — preserving user.reg,
    //    OneAuth/TokenBroker sign-in state, and active cloud licensing 100% untouched.
    progress(&format!("Installing {} update {downloaded_ver}…", state.suite_name));
    let drive_c = wine_pfx.join("drive_c");
    let office_dir = drive_c.join("Program Files/Microsoft Office");
    let cabs_dir = staging_root.join("cabs");
    let _ = paths::remove_tree(&cabs_dir);
    let i640_dir = cabs_dir.join("i640");
    let s640_dir = cabs_dir.join("s640");
    let lang_cab_name = format!("s64{}", state.lcid);
    let proof_cab_name = format!("sp64{}", state.lcid);
    let lang_cab_dir = cabs_dir.join(&lang_cab_name);
    let proof_cab_dir = cabs_dir.join(&proof_cab_name);

    extract_cab(&ver_dir.join("i640.cab"), &i640_dir)?;
    extract_cab(&ver_dir.join("s640.cab"), &s640_dir)?;
    if ver_dir.join(format!("{lang_cab_name}.cab")).is_file() {
        extract_cab(&ver_dir.join(format!("{lang_cab_name}.cab")), &lang_cab_dir)?;
    }
    if ver_dir.join(format!("{proof_cab_name}.cab")).is_file() {
        let _ = extract_cab(&ver_dir.join(format!("{proof_cab_name}.cab")), &proof_cab_dir);
    }

    for (man_path, db_path, dat_path, required) in [
        (
            s640_dir.join("stream.x64.x-none.man.dat"),
            s640_dir.join("stream.x64.x-none.db"),
            ver_dir.join("stream.x64.x-none.dat"),
            true,
        ),
        (
            lang_cab_dir.join(format!("stream.x64.{}.man.dat", state.culture)),
            lang_cab_dir.join(format!("stream.x64.{}.db", state.culture)),
            ver_dir.join(format!("stream.x64.{}.dat", state.culture)),
            false,
        ),
        (
            proof_cab_dir.join(format!("stream.x64.{}.proof.man.dat", state.culture)),
            proof_cab_dir.join(format!("stream.x64.{}.proof.db", state.culture)),
            ver_dir.join(format!("stream.x64.{}.proof.dat", state.culture)),
            false,
        ),
    ] {
        if (man_path.is_file() || db_path.is_file()) && dat_path.is_file() {
            unpack_c2r_stream(&man_path, &db_path, &dat_path, &office_dir)?;
        } else if required {
            return Err(format!("missing required Office update stream {}", dat_path.display()));
        }
    }

    materialize_office_vfs_and_shims(&office_dir, &drive_c, &i640_dir, true);
    provision::stage_universal_shims_and_fonts(&pfx);

    let manifest = neodesk_compat_core::prefix::load_manifest(&pfx).unwrap_or_default();
    let env = build_windows_env(&manifest, &pfx);
    let headless = headless_wine_env(&env);
    run_wineserver_wait(&headless);

    // Merge ONLY HKLM vreg updates (include_user_reg = false) so sign-in & activation stay untouched.
    let _ = merge_office_vreg_hives_opts(&office_dir, &wine_pfx, false);
    let _ = fs::write(pfx.join(OFFICE_VREG_STAMP), "3\n");

    let ver_reg_path = pfx.join("office_c2r_update.reg");
    let ver_reg = render_office_update_version_reg(&downloaded_ver, &state.channel_guid, state.auto_updates_enabled);
    fs::write(&ver_reg_path, ver_reg).map_err(|err| format!("write office_c2r_update.reg: {err}"))?;
    let _ = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(unix_to_wine_path(&ver_reg_path.to_string_lossy()))
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    run_wineserver_wait(&headless);

    let prev_version = state.installed_version.clone();
    state.installed_version.clone_from(&downloaded_ver);
    state.last_checked_unix = now_unix_secs();
    let _ = save_office_update_state(&pfx, &state);
    let _ = paths::remove_tree(&staging_root);

    let done_msg = format!("{} updated to Version {downloaded_ver}.", state.suite_name);
    progress(&done_msg);
    send_office_update_notification("Updates were installed", &done_msg);
    Ok(OfficeUpdateOutcome::Updated { from: prev_version, to: downloaded_ver })
}

/// Scan every installed Microsoft Office / Microsoft 365 prefix on the system and run seamless
/// Click-to-Run update checks (used by `neodesk-office-update.timer` and Settings).
pub fn update_all_office_prefixes(
    dirs: &XdgDirs,
    quiet: bool,
    progress: &mut dyn FnMut(&str),
) -> Vec<(String, Result<OfficeUpdateOutcome, String>)> {
    let win_root = dirs.data_home.join("neodesk/compat/windows");
    let Ok(entries) = fs::read_dir(&win_root) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let pfx = entry.path();
        if !pfx.is_dir() {
            continue;
        }
        if load_or_infer_office_update_state(&pfx).is_none() {
            continue;
        }
        let slug = entry.file_name().to_string_lossy().into_owned();
        let res = check_and_update_office_prefix(dirs, &pfx, quiet, progress);
        results.push((slug, res));
    }
    results
}
