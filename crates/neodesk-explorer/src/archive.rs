// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Archive Compress & Extract for File Explorer (`.zip`, `.tar.zst`, `.tar.gz`, `.tar.xz`, `.tar.bz2`, `.tar`).
//!
//! Uses system `bsdtar` (libarchive, always present on Arch Linux) with zero shell execution and mandatory pre-flight
//! zip-slip / path-traversal validation before extracting a single byte.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// System `bsdtar` binary (`libarchive`).
pub const BSDTAR: &str = "/usr/bin/bsdtar";

/// Supported output formats for right-click compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    /// Standard `.zip` archive.
    Zip,
    /// Fast Zstandard-compressed `.tar.zst` archive.
    TarZst,
}

impl ArchiveFormat {
    /// File extension including leading dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::TarZst => ".tar.zst",
        }
    }

    /// Human-readable label for dialogs and progress banners.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::TarZst => "TAR.ZST",
        }
    }
}

/// Supported archive extensions recognized for **Extract Here**.
const ARCHIVE_SUFFIXES: &[&str] =
    &[".tar.zst", ".tar.gz", ".tar.xz", ".tar.bz2", ".zip", ".tar", ".tgz", ".tzst", ".txz", ".tbz2"];

/// Whether `path` has a supported archive extension (case-insensitive).
#[must_use]
pub fn is_archive(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let lower = name.to_ascii_lowercase();
    ARCHIVE_SUFFIXES.iter().any(|ext| lower.ends_with(ext) && lower.len() > ext.len())
}

/// Strip the archive suffix from `path`'s filename (e.g. `project.tar.zst` → `project`).
#[must_use]
pub fn archive_stem(path: &Path) -> String {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return "Extracted".to_owned() };
    let lower = name.to_ascii_lowercase();
    for ext in ARCHIVE_SUFFIXES {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].to_owned();
        }
    }
    name.to_owned()
}

/// Validate a single archive member path against zip-slip / path-traversal attacks.
///
/// Rejects empty entries, NUL bytes, absolute paths, drive prefixes, backslashes escaping upward, and any `..`
/// component.
///
/// # Errors
/// Returns a descriptive security error when `member` could write outside the extraction root.
pub fn validate_member_path(member: &str) -> Result<(), String> {
    let trimmed = member.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err("archive contains an empty member path".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("archive member path contains a NUL byte".to_owned());
    }
    // Normalize Windows-style separators so `..\evil` is caught on Linux too.
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("refused unsafe absolute archive path: {trimmed}"));
    }
    if normalized.as_bytes().get(1) == Some(&b':') && normalized.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
    {
        return Err(format!("refused unsafe drive-prefixed archive path: {trimmed}"));
    }
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("refused unsafe path-traversal archive entry: {trimmed}"));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

/// Pick a conflict-free path in `dir` for `base` + `suffix` (e.g. `foo.zip`, `foo (2).zip`).
#[must_use]
pub fn unique_target(dir: &Path, base: &str, suffix: &str) -> PathBuf {
    let first = dir.join(format!("{base}{suffix}"));
    if !first.exists() {
        return first;
    }
    for n in 2..=9999_u32 {
        let candidate = dir.join(format!("{base} ({n}){suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{base}-new{suffix}"))
}

/// Inspect archive members via `bsdtar -tf` and reject any unsafe path before extraction.
///
/// # Errors
/// `bsdtar` failed to read the archive or any member path failed zip-slip validation.
pub fn verify_archive_safety(archive: &Path) -> Result<usize, String> {
    let out =
        Command::new(BSDTAR).arg("-tf").arg(archive).output().map_err(|err| format!("could not run bsdtar: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "could not read archive contents".to_owned() } else { msg });
    }
    let listing = String::from_utf8_lossy(&out.stdout);
    let mut count = 0_usize;
    for line in listing.lines() {
        if line.trim().is_empty() {
            continue;
        }
        validate_member_path(line)?;
        count += 1;
    }
    Ok(count)
}

/// Safely extract `archive` into a new conflict-free subfolder inside `dest_dir`.
///
/// # Errors
/// Archive failed safety verification, destination folder could not be created, or `bsdtar` failed.
pub fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    verify_archive_safety(archive)?;
    let target = unique_target(dest_dir, &archive_stem(archive), "");
    fs::create_dir_all(&target).map_err(|err| format!("could not create {}: {err}", target.display()))?;
    let out = Command::new(BSDTAR)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&target)
        .arg("--no-same-owner")
        .arg("--no-same-permissions")
        .output()
        .map_err(|err| format!("could not run bsdtar: {err}"))?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&target);
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "extraction failed".to_owned() } else { msg });
    }
    Ok(target)
}

/// Compress `sources` (sharing `output_dir` as parent) into a conflict-free archive of `format`.
///
/// # Errors
/// No sources provided, paths are outside `output_dir`, or `bsdtar` failed.
pub fn compress_paths(sources: &[PathBuf], output_dir: &Path, format: ArchiveFormat) -> Result<PathBuf, String> {
    if sources.is_empty() {
        return Err("no files selected to compress".to_owned());
    }
    let mut rel_names = Vec::with_capacity(sources.len());
    for src in sources {
        let name =
            src.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("invalid file name: {}", src.display()))?;
        rel_names.push(name.to_owned());
    }
    let base = if sources.len() == 1 {
        sources[0].file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("Archive").to_owned()
    } else {
        "Archive".to_owned()
    };
    let archive_path = unique_target(output_dir, &base, format.extension());
    let mut cmd = Command::new(BSDTAR);
    match format {
        ArchiveFormat::Zip => {
            cmd.args(["-a", "-cf"]);
        }
        ArchiveFormat::TarZst => {
            cmd.args(["--zstd", "-cf"]);
        }
    }
    cmd.arg(&archive_path).arg("-C").arg(output_dir).arg("--").args(&rel_names);
    let out = cmd.output().map_err(|err| format!("could not run bsdtar: {err}"))?;
    if !out.status.success() {
        let _ = fs::remove_file(&archive_path);
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "compression failed".to_owned() } else { msg });
    }
    Ok(archive_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_detection_and_stems_cover_common_formats() {
        assert!(is_archive(Path::new("/tmp/docs.zip")));
        assert!(is_archive(Path::new("/tmp/backup.tar.zst")));
        assert!(is_archive(Path::new("/tmp/SRC.TAR.GZ")));
        assert!(!is_archive(Path::new("/tmp/readme.txt")));
        assert!(!is_archive(Path::new("/tmp/.zip")));

        assert_eq!(archive_stem(Path::new("/tmp/backup.tar.zst")), "backup");
        assert_eq!(archive_stem(Path::new("/tmp/docs.zip")), "docs");
        assert_eq!(archive_stem(Path::new("/tmp/pkg.tgz")), "pkg");
    }

    #[test]
    fn zip_slip_validator_rejects_traversal_and_absolute_paths() {
        for safe in ["readme.md", "sub/dir/file.txt", "./nested/a.rs", "folder/"] {
            assert_eq!(validate_member_path(safe), Ok(()), "expected safe: {safe}");
        }
        for evil in [
            "../evil.txt",
            "sub/../../etc/passwd",
            "/etc/shadow",
            "\\Windows\\System32",
            "..\\escape.txt",
            "C:/evil.exe",
            "a\0b",
            "",
        ] {
            assert!(validate_member_path(evil).is_err(), "expected rejection: {evil:?}");
        }
    }

    #[test]
    fn compress_and_extract_round_trip_for_zip_and_tar_zst() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("hello.txt"), "Hello NeoDesk!\n").expect("write file");
        fs::create_dir_all(root.join("sub")).expect("mkdir");
        fs::write(root.join("sub/nested.txt"), "Nested payload").expect("write nested");

        let inputs = vec![root.join("hello.txt"), root.join("sub")];
        for fmt in [ArchiveFormat::Zip, ArchiveFormat::TarZst] {
            let out_dir = root.join(format!("out-{}", fmt.label()));
            fs::create_dir_all(&out_dir).expect("mkdir out");
            let archive = compress_paths(&inputs, root, fmt).expect("compress");
            assert!(archive.is_file(), "archive created: {}", archive.display());
            assert!(is_archive(&archive));
            let header = fs::read(&archive).expect("read archive header");
            match fmt {
                ArchiveFormat::Zip => assert!(header.starts_with(b"PK"), "expected PKZIP magic header"),
                ArchiveFormat::TarZst => {
                    assert!(header.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]), "expected Zstandard magic header");
                }
            }

            let extracted = extract_archive(&archive, &out_dir).expect("extract");
            assert_eq!(fs::read_to_string(extracted.join("hello.txt")).expect("read"), "Hello NeoDesk!\n");
            assert_eq!(fs::read_to_string(extracted.join("sub/nested.txt")).expect("read"), "Nested payload");
        }
    }
}
