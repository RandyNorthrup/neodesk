// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Archive Compress & Extract for File Explorer (`.zip`, `.7z`, `.rar`, `.tar.zst`, `.tar.gz`, `.tar.xz`,
//! `.tar.bz2`, `.tar`).
//!
//! `7z` reads ZIP, 7z and RAR: unlike `bsdtar` it knows Deflate64, which Windows uses for large files in a ZIP, and
//! does not lock the folders that a ZIP from Windows marks read-only. `bsdtar` (libarchive) reads and writes the rest.
//! No shell runs, and every path in an archive is checked before a single byte is extracted.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use neodesk_explorer_core::zip;

use crate::strings;

/// System `bsdtar` binary (`libarchive`).
pub const BSDTAR: &str = "/usr/bin/bsdtar";
/// System `7z` binary (`7zip`).
pub const SEVEN_ZIP: &str = "/usr/bin/7z";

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

/// Supported archive extensions recognized for **Extract Here** and virtual inspection.
const ARCHIVE_SUFFIXES: &[&str] =
    &[".tar.zst", ".tar.gz", ".tar.xz", ".tar.bz2", ".zip", ".7z", ".rar", ".tar", ".tgz", ".tzst", ".txz", ".tbz2"];
/// The ones `7z` reads.
const SEVEN_ZIP_SUFFIXES: &[&str] = &[".zip", ".7z", ".rar"];

/// Why an archive could not be listed or extracted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    /// A password protects it, and none was given.
    PasswordNeeded,
    /// The password given is not the right one.
    WrongPassword,
    /// Anything else, in words for the user.
    Failed(String),
}

/// One member inside an archive reported by [`list_entries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Archive-relative member path (verified safe against zip-slip).
    pub path: String,
    /// Whether this member represents a directory.
    pub is_dir: bool,
    /// Uncompressed size in bytes (0 for directories or unparseable sizes).
    pub size: u64,
}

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

/// Parse `bsdtar -tvf` verbose listing output into validated [`ArchiveEntry`] records.
///
/// # Errors
/// Returns an error if any member path fails zip-slip validation.
pub fn parse_verbose_listing(stdout: &str) -> Result<Vec<ArchiveEntry>, String> {
    let mut entries = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        // POSIX `bsdtar -tvf` has 8 leading whitespace-delimited columns before the member name:
        // mode links owner group size month day time_or_year <path>[ -> target]
        let mut mode = "";
        let mut size_str = "";
        let mut path_start = None;
        let mut col = 0_usize;
        let mut in_token = false;
        let mut tok_start = 0_usize;
        for (idx, ch) in line.char_indices() {
            if ch.is_ascii_whitespace() {
                if in_token {
                    let tok = &line[tok_start..idx];
                    if col == 0 {
                        mode = tok;
                    } else if col == 4 {
                        size_str = tok;
                    }
                    col += 1;
                    in_token = false;
                }
            } else if !in_token {
                if col == 8 {
                    path_start = Some(idx);
                    break;
                }
                tok_start = idx;
                in_token = true;
            }
        }
        let Some(start) = path_start else {
            continue;
        };
        let raw_name = &line[start..];
        let member = raw_name.split_once(" -> ").map_or(raw_name, |(p, _)| p);
        validate_member_path(member)?;
        let is_dir = mode.starts_with('d') || member.ends_with('/');
        let size = if is_dir { 0 } else { size_str.parse::<u64>().unwrap_or(0) };
        entries.push(ArchiveEntry { path: member.to_owned(), is_dir, size });
    }
    Ok(entries)
}

/// Whether `7z` is the one to read `archive`.
fn is_for_seven_zip(archive: &Path) -> bool {
    let name = archive.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    SEVEN_ZIP_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// Run `7z` with `arguments` on `archive`. It asks for a password on its input, where no other program can see it;
/// without one it finds the end of the input there instead of waiting.
fn seven_zip(arguments: &[&OsStr], archive: &Path, password: Option<&str>) -> Result<Output, ArchiveError> {
    let could_not_run = |err: std::io::Error| ArchiveError::Failed(format!("could not run 7z: {err}"));
    let mut child = Command::new(SEVEN_ZIP)
        .args(arguments)
        .arg("--")
        .arg(archive)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(could_not_run)?;
    if let (Some(mut input), Some(password)) = (child.stdin.take(), password) {
        let _ = writeln!(input, "{password}"); // it ends early when the archive is damaged, and says so itself
    }
    child.wait_with_output().map_err(could_not_run)
}

/// What `7z` complained about, in words for the user.
fn seven_zip_error(out: &Output, archive: &Path, password: Option<&str>) -> ArchiveError {
    /// "Break signaled": the input ended where it wanted a password.
    const STOPPED: i32 = 255;
    let said = format!("{}\n{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    if out.status.code() == Some(STOPPED) && password.is_none() {
        return ArchiveError::PasswordNeeded;
    }
    if said.contains("Wrong password") {
        return if password.is_some() { ArchiveError::WrongPassword } else { ArchiveError::PasswordNeeded };
    }
    ArchiveError::Failed(explain(&said, archive))
}

/// One sentence for the user from what `7z` or `bsdtar` wrote (they write a line for every file they cannot read).
fn explain(said: &str, archive: &Path) -> String {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let has = |texts: &[&str]| texts.iter().any(|text| said.contains(text));
    let sentence = if has(&["No space left on device", "Disk quota exceeded"]) {
        strings::EXTRACT_NO_SPACE
    } else if has(&["Unsupported Method", "Unsupported ZIP compression", "unsupported compression"]) {
        strings::EXTRACT_UNKNOWN_METHOD
    } else if has(&["Permission denied", "Read-only file system"]) {
        strings::EXTRACT_NOT_ALLOWED
    } else {
        strings::EXTRACT_DAMAGED
    };
    strings::with_texts(sentence, &[&name])
}

/// The listing `7z l -slt -ba` writes: a block of `Key = value` lines for each member.
fn parse_seven_zip_listing(listing: &str) -> Vec<(ArchiveEntry, bool)> {
    let mut found: Vec<(ArchiveEntry, bool)> = Vec::new();
    for line in listing.lines() {
        let (key, value) = line.split_once(" =").unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        if key == "Path" {
            found.push((ArchiveEntry { path: value.to_owned(), is_dir: false, size: 0 }, false));
        } else if let Some((entry, encrypted)) = found.last_mut() {
            match key {
                "Folder" if value == "+" => entry.is_dir = true,
                "Attributes" if value.starts_with('D') => entry.is_dir = true,
                "Size" => entry.size = value.parse().unwrap_or(0),
                "Encrypted" => *encrypted = value == "+",
                _ => {}
            }
        }
    }
    found
}

/// What an archive holds.
#[derive(Debug, Default)]
struct Contents {
    entries: Vec<ArchiveEntry>,
    /// Whether a password protects any of it.
    encrypted: bool,
    /// For a ZIP, the name of each member as it is written in the file, in the order of `entries`.
    raw_names: Vec<Vec<u8>>,
}

fn contents(archive: &Path, password: Option<&str>) -> Result<Contents, ArchiveError> {
    let found = if is_for_seven_zip(archive) {
        let language = glib::language_names().first().map_or_default(ToString::to_string);
        // the ZIP's own table: `7z` cannot tell the code page of a name
        if let Ok(members) = zip::members(archive, zip::dos_code_page(&language)) {
            Contents {
                encrypted: members.iter().any(|m| m.encrypted),
                raw_names: members.iter().map(|m| m.raw.clone()).collect(),
                entries: members
                    .into_iter()
                    .map(|m| ArchiveEntry { path: m.name, is_dir: m.is_dir, size: if m.is_dir { 0 } else { m.size } })
                    .collect(),
            }
        } else {
            let out = seven_zip(&["l", "-slt", "-ba", "-sccUTF-8", "-spd"].map(OsStr::new), archive, password)?;
            if !out.status.success() {
                return Err(seven_zip_error(&out, archive, password));
            }
            let (entries, encrypted): (Vec<_>, Vec<bool>) =
                parse_seven_zip_listing(&String::from_utf8_lossy(&out.stdout)).into_iter().unzip();
            Contents { entries, encrypted: encrypted.contains(&true), raw_names: Vec::new() }
        }
    } else {
        let out = Command::new(BSDTAR)
            .arg("-tvf")
            .arg(archive)
            .env("LC_ALL", "C.UTF-8")
            .output()
            .map_err(|err| ArchiveError::Failed(format!("could not run bsdtar: {err}")))?;
        if !out.status.success() {
            return Err(ArchiveError::Failed(explain(&String::from_utf8_lossy(&out.stderr), archive)));
        }
        let entries = parse_verbose_listing(&String::from_utf8_lossy(&out.stdout)).map_err(ArchiveError::Failed)?;
        Contents { entries, ..Contents::default() }
    };
    for entry in &found.entries {
        validate_member_path(&entry.path).map_err(ArchiveError::Failed)?;
    }
    Ok(found)
}

/// What is in `archive`, without extracting it.
///
/// # Errors
/// The archive cannot be read, needs a password for its list of files, or a member path is unsafe.
pub fn list_entries(archive: &Path, password: Option<&str>) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    contents(archive, password).map(|found| found.entries)
}

/// Safely extract `archive` into a new conflict-free subfolder inside `dest_dir`; nothing stays behind when it fails.
///
/// # Errors
/// The archive is damaged, needs a password, has an unsafe member path, or the folder cannot be written to.
pub fn extract_archive(archive: &Path, dest_dir: &Path, password: Option<&str>) -> Result<PathBuf, ArchiveError> {
    let found = contents(archive, password)?;
    if found.encrypted && password.is_none() {
        return Err(ArchiveError::PasswordNeeded);
    }
    let target = unique_target(dest_dir, &archive_stem(archive), "");
    fs::create_dir_all(&target).map_err(|err| ArchiveError::Failed(explain_io(&err, archive)))?;
    let extracted = extract_into(&target, archive, password, &found);
    if extracted.is_err() {
        remove_tree(&target);
    }
    extracted.map(|()| target)
}

fn extract_into(target: &Path, archive: &Path, password: Option<&str>, found: &Contents) -> Result<(), ArchiveError> {
    if is_for_seven_zip(archive) {
        /// "Warning": everything was extracted, but something about the archive is unusual.
        const WARNING: i32 = 1;
        let mut into = std::ffi::OsString::from("-o");
        into.push(target);
        let out = seven_zip(
            &[OsStr::new("x"), OsStr::new("-y"), OsStr::new("-bso0"), OsStr::new("-bsp0"), OsStr::new("-spd"), &into],
            archive,
            password,
        )?;
        if !matches!(out.status.code(), Some(0 | WARNING)) {
            return Err(seven_zip_error(&out, archive, password));
        }
        give_names(target, found);
        return Ok(());
    }
    let out = Command::new(BSDTAR)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(target)
        .arg("--no-same-owner")
        .arg("--no-same-permissions")
        .env("LC_ALL", "C.UTF-8")
        .output()
        .map_err(|err| ArchiveError::Failed(format!("could not run bsdtar: {err}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(ArchiveError::Failed(explain(&String::from_utf8_lossy(&out.stderr), archive)))
    }
}

fn explain_io(err: &std::io::Error, archive: &Path) -> String {
    explain(
        match err.kind() {
            std::io::ErrorKind::PermissionDenied => "Permission denied",
            std::io::ErrorKind::ReadOnlyFilesystem => "Read-only file system",
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => "No space left on device",
            _ => "",
        },
        archive,
    )
}

/// Give the members of a ZIP their names: `7z` extracts a name in a DOS code page byte for byte, and takes the byte of
/// a backslash inside a Japanese or Chinese character for the end of a folder's name.
fn give_names(target: &Path, found: &Contents) {
    let mut wanted: HashMap<Vec<u8>, &str> = HashMap::new();
    for (raw, entry) in found.raw_names.iter().zip(&found.entries) {
        if raw != entry.path.as_bytes() {
            let split = raw.iter().map(|b| if *b == b'\\' { b'/' } else { *b }).collect();
            let _ = wanted.entry(raw.clone()).or_insert(&entry.path);
            let _ = wanted.entry(split).or_insert(&entry.path);
        }
    }
    if wanted.is_empty() {
        return;
    }
    let mut emptied = Vec::new();
    for path in files_in(target) {
        let Ok(inside) = path.strip_prefix(target) else { continue };
        let Some(name) = wanted.get(inside.as_os_str().as_bytes()) else { continue };
        let named = target.join(name);
        if named == path || named.symlink_metadata().is_ok() || !make_folders(target, Path::new(name)) {
            continue;
        }
        if fs::rename(&path, &named).is_ok() {
            emptied.extend(path.ancestors().skip(1).take_while(|p| *p != target).map(Path::to_path_buf));
        }
    }
    for entry in found.entries.iter().filter(|entry| entry.is_dir) {
        let _ = make_folders(target, &Path::new(&entry.path).join("file"));
    }
    // the folders with the undecoded names: the ones in others first, and only the empty ones go
    let names: Vec<PathBuf> = found.entries.iter().map(|e| target.join(e.path.trim_end_matches('/'))).collect();
    emptied.extend(folders_in(target).into_iter().filter(|p| p.as_os_str().to_str().is_none()));
    emptied.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for folder in emptied {
        if !names.contains(&folder) {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Make the folders for `name` in `target`, never through a link that came out of the archive; whether they are there.
fn make_folders(target: &Path, name: &Path) -> bool {
    let mut folder = target.to_path_buf();
    for part in name.parent().unwrap_or(Path::new("")).components() {
        folder.push(part);
        let there = folder.symlink_metadata().map(|found| found.is_dir());
        if !there.unwrap_or_else(|_| fs::create_dir(&folder).is_ok()) {
            return false;
        }
    }
    true
}

/// Every file (and link) under `folder`.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    walk(folder).into_iter().filter(|(_, is_dir)| !is_dir).map(|(path, _)| path).collect()
}

/// Every folder under `folder`.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    walk(folder).into_iter().filter(|(_, is_dir)| *is_dir).map(|(path, _)| path).collect()
}

/// Everything under `folder`, and whether each is a folder; links are not followed.
fn walk(folder: &Path) -> Vec<(PathBuf, bool)> {
    let mut found = Vec::new();
    let mut waiting = vec![folder.to_path_buf()];
    while let Some(folder) = waiting.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if is_dir {
                waiting.push(entry.path());
            }
            found.push((entry.path(), is_dir));
        }
    }
    found
}

/// Delete what a failed extraction left in `folder`, folders the archive made read-only included.
fn remove_tree(folder: &Path) {
    let mut waiting = vec![folder.to_path_buf()];
    while let Some(folder) = waiting.pop() {
        let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(0o700));
        let inside = fs::read_dir(&folder).into_iter().flatten().flatten();
        waiting.extend(inside.filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir())).map(|e| e.path()));
    }
    let _ = fs::remove_dir_all(folder);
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
        assert!(is_archive(Path::new("/tmp/bundle.7z")));
        assert!(is_archive(Path::new("/tmp/backup.tar.zst")));
        assert!(is_archive(Path::new("/tmp/SRC.TAR.GZ")));
        assert!(is_archive(Path::new("/tmp/photos.rar")));
        assert!(!is_archive(Path::new("/tmp/readme.txt")));
        assert!(!is_archive(Path::new("/tmp/.zip")));

        assert_eq!(archive_stem(Path::new("/tmp/backup.tar.zst")), "backup");
        assert_eq!(archive_stem(Path::new("/tmp/docs.zip")), "docs");
        assert_eq!(archive_stem(Path::new("/tmp/bundle.7z")), "bundle");
        assert_eq!(archive_stem(Path::new("/tmp/pkg.tgz")), "pkg");
    }

    #[test]
    fn verbose_listing_parser_handles_spaces_dirs_and_rejects_zip_slip() {
        let sample = "\
drwxr-xr-x  0 alex   alex        0 Dec  6 10:00 project/
-rw-r--r--  0 alex   alex     1024 Dec  6 10:01 project/my report.pdf
lrwxrwxrwx  0 alex   alex        0 Dec  6 10:01 project/latest -> my report.pdf
";
        let entries = parse_verbose_listing(sample).expect("parse safe listing");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], ArchiveEntry { path: "project/".to_owned(), is_dir: true, size: 0 });
        assert_eq!(entries[1], ArchiveEntry { path: "project/my report.pdf".to_owned(), is_dir: false, size: 1024 });
        assert_eq!(entries[2], ArchiveEntry { path: "project/latest".to_owned(), is_dir: false, size: 0 });

        let evil = "-rw-r--r--  0 alex   alex        5 Dec  6 10:01 ../escape.txt\n";
        assert!(parse_verbose_listing(evil).is_err());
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

            let entries = list_entries(&archive, None).expect("list entries");
            assert!(
                entries.iter().any(|e| e.path.ends_with("hello.txt") && !e.is_dir && e.size == 15),
                "expected hello.txt (15 bytes) in {entries:?}"
            );
            assert!(
                entries.iter().any(|e| e.path.ends_with("sub/nested.txt") && !e.is_dir && e.size == 14),
                "expected sub/nested.txt (14 bytes) in {entries:?}"
            );

            let extracted = extract_archive(&archive, &out_dir, None).expect("extract");
            assert_eq!(fs::read_to_string(extracted.join("hello.txt")).expect("read"), "Hello NeoDesk!\n");
            assert_eq!(fs::read_to_string(extracted.join("sub/nested.txt")).expect("read"), "Nested payload");
        }
    }

    /// A ZIP of stored files as DOS and Windows write it: (name, attributes, contents).
    fn dos_zip(path: &Path, entries: &[(&[u8], u8, &[u8])]) {
        fn checksum(bytes: &[u8]) -> u32 {
            !bytes.iter().fold(u32::MAX, |crc, byte| {
                (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0xEDB8_8320 * (crc & 1)))
            })
        }
        let (mut files, mut table) = (Vec::new(), Vec::new());
        for (name, attributes, contents) in entries {
            let length = u32::try_from(contents.len()).expect("small").to_le_bytes();
            let mut common = vec![20, 0, 0, 0, 0, 0, 0x62, 0x18, 0x22, 0x5C];
            common.extend_from_slice(&checksum(contents).to_le_bytes());
            common.extend_from_slice(&length);
            common.extend_from_slice(&length);
            common.extend_from_slice(&u16::try_from(name.len()).expect("small").to_le_bytes());
            common.extend_from_slice(&[0, 0]);
            table.extend_from_slice(b"PK\x01\x02\x14\x00");
            table.extend_from_slice(&common);
            table.extend_from_slice(&[0; 6]);
            table.extend_from_slice(&[*attributes, 0, 0, 0]);
            table.extend_from_slice(&u32::try_from(files.len()).expect("small").to_le_bytes());
            table.extend_from_slice(name);
            files.extend_from_slice(b"PK\x03\x04");
            files.extend_from_slice(&common);
            files.extend_from_slice(name);
            files.extend_from_slice(contents);
        }
        let count = u16::try_from(entries.len()).expect("small").to_le_bytes();
        let start = u32::try_from(files.len()).expect("small").to_le_bytes();
        let length = u32::try_from(table.len()).expect("small").to_le_bytes();
        files.extend_from_slice(&table);
        files.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        for field in [&count[..], &count[..], &length[..], &start[..], &[0, 0][..]] {
            files.extend_from_slice(field);
        }
        fs::write(path, files).expect("write zip");
    }

    /// Everything under `folder`: its path inside, its permissions, and what is in it.
    fn tree(folder: &Path) -> Vec<(String, u32, String)> {
        let mut found: Vec<_> = walk(folder)
            .into_iter()
            .map(|(path, is_dir)| {
                let mode = path.metadata().expect("metadata").permissions().mode() & 0o777;
                let text = if is_dir { "folder".to_owned() } else { fs::read_to_string(&path).expect("read") };
                (path.strip_prefix(folder).expect("inside").to_string_lossy().into_owned(), mode, text)
            })
            .collect();
        found.sort();
        found
    }

    fn seven_zip_made(root: &Path, name: &str, options: &[&str], text: &str) -> PathBuf {
        fs::write(root.join("letter.txt"), text).expect("write");
        let made = Command::new(SEVEN_ZIP)
            .args(["a", "-bso0", "-bsp0"])
            .args(options)
            .args([name, "letter.txt"])
            .current_dir(root)
            .status()
            .expect("run 7z");
        assert!(made.success(), "{name}");
        root.join(name)
    }

    #[test]
    fn read_only_folders_of_a_zip_from_windows_stay_usable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip = dir.path().join("ro.zip");
        dos_zip(&zip, &[(b"top/", 0x11, b""), (b"top/a.txt", 0x20, b"a"), (b"top/ro.txt", 0x21, b"b")]);
        let made = extract_archive(&zip, dir.path(), None).expect("extract");
        assert_eq!(
            tree(&made),
            [
                ("top".to_owned(), 0o755, "folder".to_owned()),
                ("top/a.txt".to_owned(), 0o644, "a".to_owned()),
                ("top/ro.txt".to_owned(), 0o444, "b".to_owned()),
            ]
        );
    }

    #[test]
    fn names_in_a_dos_code_page_come_out_readable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip = dir.path().join("names.zip");
        dos_zip(
            &zip,
            &[(b"Gr\x94\xE1e\\", 0x10, b""), (b"Gr\x94\xE1e\\\x9Abung.txt", 0x20, b"1"), (b"a.txt", 0x20, b"2")],
        );
        let made = extract_archive(&zip, dir.path(), None).expect("extract");
        let names: Vec<String> = tree(&made).into_iter().map(|(name, _, _)| name).collect();
        assert_eq!(names, ["Größe", "Größe/Übung.txt", "a.txt"]);
        let listed: Vec<String> = list_entries(&zip, None).expect("list").into_iter().map(|entry| entry.path).collect();
        assert_eq!(listed, ["Größe/", "Größe/Übung.txt", "a.txt"]);
    }

    #[test]
    fn a_backslash_inside_a_character_makes_no_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let raw = b"\x83\x5C\x83t\x83g/\x97\x5C\x92\xE8\x95\x5C.txt";
        let zip = dir.path().join("japanese.zip");
        dos_zip(&zip, &[(raw, 0x20, b"plan")]);
        let target = dir.path().join("out");
        fs::create_dir(&target).expect("mkdir");
        let found = Contents {
            entries: vec![ArchiveEntry { path: "ソフト/予定表.txt".to_owned(), is_dir: false, size: 4 }],
            encrypted: false,
            raw_names: vec![raw.to_vec()],
        };
        extract_into(&target, &zip, None, &found).expect("extract");
        let names: Vec<String> = tree(&target).into_iter().map(|(name, _, _)| name).collect();
        assert_eq!(names, ["ソフト", "ソフト/予定表.txt"]);
    }

    #[test]
    fn decoded_names_never_follow_a_link_out_of_the_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (outside, target) = (dir.path().join("outside"), dir.path().join("target"));
        fs::create_dir(&outside).expect("mkdir");
        fs::create_dir(&target).expect("mkdir");
        std::os::unix::fs::symlink(&outside, target.join("link")).expect("link");
        assert!(!make_folders(&target, Path::new("link/file")));
        assert!(!make_folders(&target, Path::new("link/deeper/file")));
        assert!(make_folders(&target, Path::new("new/deeper/file")));
        assert_eq!(fs::read_dir(&outside).expect("read").count(), 0);
        remove_tree(&target);
        assert!(!target.exists() && outside.exists());
    }

    #[test]
    fn every_method_windows_and_other_programs_use_is_unpacked() {
        let text = "NeoDesk ".repeat(20_000);
        for method in ["Copy", "Deflate", "Deflate64", "BZip2", "LZMA", "PPMd"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let zip = seven_zip_made(dir.path(), "a.zip", &["-tzip", &format!("-mm={method}")], &text);
            let made = extract_archive(&zip, dir.path(), None).unwrap_or_else(|err| panic!("{method}: {err:?}"));
            assert!(fs::read_to_string(made.join("letter.txt")).expect("read") == text, "{method}");
        }
    }

    #[test]
    fn a_password_is_asked_for_and_checked() {
        for (name, options) in [
            ("old.zip", &["-tzip", "-psecret"][..]),
            ("aes.zip", &["-tzip", "-psecret", "-mem=AES256"]),
            ("a.7z", &["-t7z", "-psecret"]),
            ("names-too.7z", &["-t7z", "-psecret", "-mhe=on"]),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let archive = seven_zip_made(dir.path(), name, options, "hidden");
            let before = tree_names(dir.path()).len();
            assert_eq!(extract_archive(&archive, dir.path(), None), Err(ArchiveError::PasswordNeeded), "{name}");
            assert_eq!(extract_archive(&archive, dir.path(), Some("no")), Err(ArchiveError::WrongPassword), "{name}");
            assert_eq!(tree_names(dir.path()).len(), before, "{name} left something behind");
            let made = extract_archive(&archive, dir.path(), Some("secret")).expect(name);
            assert_eq!(fs::read_to_string(made.join("letter.txt")).expect("read"), "hidden", "{name}");
            let listed = list_entries(&archive, Some("secret")).expect(name);
            assert_eq!(listed, [ArchiveEntry { path: "letter.txt".to_owned(), is_dir: false, size: 6 }], "{name}");
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let hidden = seven_zip_made(dir.path(), "a.7z", &["-t7z", "-psecret", "-mhe=on"], "hidden");
        assert_eq!(list_entries(&hidden, None), Err(ArchiveError::PasswordNeeded));
    }

    fn tree_names(folder: &Path) -> Vec<PathBuf> {
        walk(folder).into_iter().map(|(path, _)| path).collect()
    }

    #[test]
    fn a_damaged_archive_leaves_nothing_behind_and_says_one_sentence() {
        let text = (0..60_000).map(|n: u32| n.wrapping_mul(2_654_435_761).to_string()).collect::<String>();
        for (name, options) in [("a.zip", &["-tzip"][..]), ("a.7z", &["-t7z"])] {
            let dir = tempfile::tempdir().expect("tempdir");
            let archive = seven_zip_made(dir.path(), name, options, &text);
            let whole = fs::read(&archive).expect("read");
            let mut changed = whole.clone();
            changed[whole.len() / 2] ^= 0xFF;
            for (what, bytes) in [
                ("half", &whole[..whole.len() / 2]),
                ("changed", &changed[..]),
                ("a web page", b"<html></html>"),
                ("empty", b""),
            ] {
                fs::write(&archive, bytes).expect("write");
                let before = tree_names(dir.path()).len();
                let why = extract_archive(&archive, dir.path(), None).expect_err(what);
                let sentence = strings::with_texts(strings::EXTRACT_DAMAGED, &[name]);
                assert_eq!(why, ArchiveError::Failed(sentence), "{name}, {what}");
                assert_eq!(tree_names(dir.path()).len(), before, "{name}, {what}");
            }
        }
    }

    #[test]
    fn a_folder_that_cannot_be_written_to_is_named_as_the_reason() {
        let err = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let sentence = strings::with_texts(strings::EXTRACT_NOT_ALLOWED, &["a.zip"]);
        assert_eq!(explain_io(&err, Path::new("/x/a.zip")), sentence);
        let many = "ERROR: Unsupported Method : a.txt\nERROR: Unsupported Method : b.txt";
        assert_eq!(
            explain(many, Path::new("/x/a.zip")),
            strings::with_texts(strings::EXTRACT_UNKNOWN_METHOD, &["a.zip"])
        );
    }

    #[test]
    fn links_and_program_rights_survive_a_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir(root.join("app")).expect("mkdir");
        fs::write(root.join("app/run.sh"), "#!/bin/sh\n").expect("write");
        fs::set_permissions(root.join("app/run.sh"), fs::Permissions::from_mode(0o755)).expect("chmod");
        std::os::unix::fs::symlink("run.sh", root.join("app/latest")).expect("link");
        let zip = compress_paths(&[root.join("app")], root, ArchiveFormat::Zip).expect("compress");
        let out = root.join("out");
        fs::create_dir(&out).expect("mkdir");
        let made = extract_archive(&zip, &out, None).expect("extract").join("app");
        assert_eq!(made.join("run.sh").metadata().expect("metadata").permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read_link(made.join("latest")).expect("link"), Path::new("run.sh"));
    }
}
