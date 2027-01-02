// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS `winget` (Windows Package Manager) and `choco` (`Chocolatey`) runtime engines.
//!
//! Dispatched seamlessly via multicall symlinks (`/usr/bin/winget -> neodesk-compat`,
//! `/usr/bin/choco -> neodesk-compat`) as well as `neodesk-compat --winget ...` /
//! `neodesk-compat --choco ...` and native Win32 PE shims (`C:\Windows\System32\{winget,choco}.exe`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neodesk_compat_core::pe::{self, Architecture, BinaryKind, InstallerFramework, Subsystem};
use neodesk_compat_core::pkgmgr::{
    CHOCO_API_BASE_URL, ChocoDependency, ChocoPackageInfo, ChocoPlan, InstalledPackage, PackageLedger, PkgSource,
    ResolvedWingetInstaller, WINGET_SOURCE_MSIX_URL, WingetInstallerType, choco_dep_to_runtime_verb, compat_bin_dir,
    default_silent_switches, is_ignorable_choco_dep, package_app_id, package_ledger_path, parse_choco_atom_feed,
    parse_nuspec, parse_winget_locale, parse_winget_manifest, select_best_winget_installer, split_windows_args,
    winget_manifest_urls,
};
use neodesk_compat_core::prefix::{
    AppManifest, DiscoveredShortcut, GraphicsDriver, WindowsEngine, discover_shortcut_entries,
    ensure_isolated_library_link, is_secondary_shortcut_name, load_manifest, prefix_dir, render_desktop_entry,
    render_registry_patch_with_dpi, sanitize_app_id, save_manifest, sync_user_folder_links, write_registry_patch,
};
use neodesk_core::paths::{self, XdgDirs};
use rusqlite::{Connection, OpenFlags};

use crate::{
    active_palette, build_windows_env, disable_wine_coredumps, headless_wine_env, primary_monitor_dpi, provision,
    run_wineserver_wait, stop_prefix_wineserver, sync_registry_if_needed, uninstall_installed_app, unix_to_wine_path,
    write_extracted_icon,
};

/// Reported `winget --version` string compatible with scripts parsing `vX.Y.Z`.
pub const WINGET_VERSION: &str = "v1.10.340-neodesk";
/// Reported `choco --version` string compatible with scripts parsing `X.Y.Z`.
pub const CHOCO_VERSION: &str = "2.4.1-neodesk";

const WINGET_INDEX_TTL_SECS: u64 = 24 * 60 * 60;
/// The longest that an installation may take, as with Chocolatey.
const INSTALLER_TIMEOUT: Duration = Duration::from_mins(45);
/// An installer that neither computes nor reads or writes for so long waits for an answer that nobody can give.
const INSTALLER_IDLE: Duration = Duration::from_secs(150);
const ACTIVITY_INTERVAL: Duration = Duration::from_secs(5);
/// Less than this in an [`ACTIVITY_INTERVAL`] is a window that only shows itself: clock ticks (1/100 s), and bytes.
const WORKING_TICKS: u64 = 5;
const WORKING_BYTES: u64 = 64 * 1024;
/// How a package's script ends when all is well, as with Chocolatey: 1605 and 1614 say that the app wasn't there.
const CHOCO_SCRIPT_CODES: [i32; 5] = [0, 1605, 1614, 1641, 3010];
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const SYSTEM_CHOCO_HELPERS: &str = "/usr/share/neodesk/os/neodesk-choco-helpers.psm1";

fn out_line(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn err_line(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn winget_cache_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.cache_home.join(paths::APP_NAME).join("winget")
}

fn winget_index_path(dirs: &XdgDirs) -> PathBuf {
    winget_cache_dir(dirs).join("index.db")
}

pub(crate) fn pkgmgr_temp_dir(dirs: &XdgDirs, label: &str) -> Result<PathBuf, String> {
    let base = dirs.cache_home.join(paths::APP_NAME).join("pkgmgr-tmp");
    remove_abandoned_work(&base);
    let clean = sanitize_app_id(label);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let dir = base.join(format!("{clean}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|err| format!("create temp dir {}: {err}", dir.display()))?;
    Ok(dir)
}

/// Delete the work folders in `base` of processes that were ended before they could do it themselves.
fn remove_abandoned_work(base: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let process = name.to_str().and_then(|name| name.rsplit('-').nth(1)?.parse::<u32>().ok());
        if process.is_some_and(|process| !Path::new("/proc").join(process.to_string()).exists()) {
            let _ = paths::remove_tree(&entry.path());
        }
    }
}

/// RAII temp directory cleanup so installer payloads never accumulate on disk.
pub(crate) struct TempWorkDir(pub(crate) PathBuf);

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        if let Err(err) = paths::remove_tree(&self.0) {
            err_line(&format!("could not delete {}: {err}", self.0.display()));
        }
    }
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HttpFetchError {
    NotFound(String),
    TransientBusy { status: u16, url: String },
    Other(String),
}

impl HttpFetchError {
    fn into_user_message(self, id: &str, version: &str) -> String {
        match self {
            Self::TransientBusy { status, .. } => {
                format!("GitHub is busy right now (HTTP {status} fetching {id} {version}) — try again in a minute.")
            }
            Self::NotFound(url) => format!("winget manifest not found for {id} {version} ({url})"),
            Self::Other(msg) => format!("fetch winget manifest for {id} {version}: {msg}"),
        }
    }
}

fn curl_fetch_text_classified(url: &str, accept: Option<&str>) -> Result<String, HttpFetchError> {
    const BACKOFF_SECS: &[Option<u64>] = &[Some(2), Some(4), Some(8), None];
    const STATUS_SENTINEL: &str = "\nNEODESK_HTTP_STATUS:";

    for &next_delay in BACKOFF_SECS {
        let mut cmd = Command::new("/usr/bin/curl");
        cmd.args([
            "-sSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "45",
            "-A",
            concat!("NeoDesk-PkgMgr/", env!("CARGO_PKG_VERSION")),
            "-w",
            "\nNEODESK_HTTP_STATUS:%{http_code}",
        ]);
        if let Some(hdr) = accept {
            cmd.args(["-H", &format!("Accept: {hdr}")]);
        }
        let output = cmd
            .arg(url)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| HttpFetchError::Other(format!("spawn curl for {url}: {err}")))?;
        let raw = String::from_utf8_lossy(&output.stdout);
        let (body, status_str) = raw.rsplit_once(STATUS_SENTINEL).unwrap_or((raw.as_ref(), "0"));
        let status: u16 = status_str.trim().parse().unwrap_or(0);
        if output.status.success() && (200..300).contains(&status) {
            return Ok(body.to_owned());
        }
        if status == 404 {
            return Err(HttpFetchError::NotFound(url.to_owned()));
        }
        if status == 429 || (500..=599).contains(&status) {
            if let Some(delay) = next_delay {
                std::thread::sleep(Duration::from_secs(delay));
                continue;
            }
            return Err(HttpFetchError::TransientBusy { status, url: url.to_owned() });
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if status == 0
            && let Some(delay) = next_delay
        {
            std::thread::sleep(Duration::from_secs(delay));
            continue;
        }
        return Err(HttpFetchError::Other(format!("HTTP {status} for {url}: {}", stderr.trim())));
    }
    Err(HttpFetchError::Other(format!("HTTP fetch failed for {url}")))
}

fn is_winget_version_manifest(yaml: &str) -> bool {
    yaml.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("ManifestType") && v.trim().eq_ignore_ascii_case("version")
        })
    })
}

fn fetch_winget_manifest_with<F>(
    id: &str,
    version: &str,
    mut fetch: F,
) -> Result<(neodesk_compat_core::pkgmgr::WingetManifest, neodesk_compat_core::pkgmgr::WingetLocale), String>
where
    F: FnMut(&str) -> Result<String, HttpFetchError>,
{
    let urls = winget_manifest_urls(id, version);
    // Only fall back to `<id>.yaml` (singleton manifest) when `<id>.installer.yaml` returns 404.
    // Never mask transient 429/503 GitHub errors by downloading the `<id>.yaml` version stub (`#113`).
    let yaml = match fetch(&urls.installer_yaml) {
        Ok(body) => body,
        Err(HttpFetchError::NotFound(_)) => {
            fetch(&urls.singleton_yaml).map_err(|err| err.into_user_message(id, version))?
        }
        Err(err) => return Err(err.into_user_message(id, version)),
    };
    if is_winget_version_manifest(&yaml) {
        return Err(format!(
            "winget manifest for {id} {version} is a version stub (ManifestType: version) without installer entries — try again shortly."
        ));
    }
    let manifest = parse_winget_manifest(&yaml);
    let locale = fetch(&urls.locale_yaml)
        .map_or_else(|_| neodesk_compat_core::pkgmgr::WingetLocale::default(), |raw| parse_winget_locale(&raw));
    Ok((manifest, locale))
}

fn curl_fetch_text(url: &str, accept: Option<&str>) -> Result<String, String> {
    curl_fetch_text_classified(url, accept).map_err(|err| match err {
        HttpFetchError::NotFound(u) => format!("HTTP 404 for {u}"),
        HttpFetchError::TransientBusy { status, url: u } => format!("GitHub/upstream busy (HTTP {status} for {u})"),
        HttpFetchError::Other(msg) => msg,
    })
}

/// Convert an internal compat prefix path into a clean Windows-style display path (`C:\...`).
#[must_use]
pub(crate) fn format_windows_display_path(unix_path: &str) -> String {
    if let Some((_, rel)) = unix_path.split_once("/pfx/drive_c/") {
        let win_rel = rel.replace('/', "\\");
        return format!("C:\\{win_rel}");
    }
    if let Some((_, rel)) = unix_path.split_once("/drive_c/") {
        let win_rel = rel.replace('/', "\\");
        return format!("C:\\{win_rel}");
    }
    Path::new(unix_path).file_name().and_then(|n| n.to_str()).unwrap_or(unix_path).to_owned()
}

/// Emit a structured progress line when `NEODESK_PROGRESS=1` is active (consumed by Store UIs).
pub(crate) fn emit_gui_progress(pct: u8, received: &str, total: &str, phase: &str) {
    if std::env::var_os("NEODESK_PROGRESS").is_some_and(|v| v == "1") {
        let _ = writeln!(std::io::stdout(), "NEODESK_PROGRESS:{pct}:{received}:{total}:{phase}");
        let _ = std::io::stdout().flush();
    }
}

/// Parsed fields from one line of `curl`'s standard transfer meter.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CurlProgress {
    pct: u8,
    total: String,
    received: String,
}

fn parse_curl_progress_line(line: &str) -> Option<CurlProgress> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 6 {
        return None;
    }
    let pct: u8 = cols[0].parse().ok()?;
    if pct > 100 {
        return None;
    }
    // Verify cols[2] is also a percentage (0..=100) so header or error lines never match.
    let recv_pct: u8 = cols[2].parse().ok()?;
    if recv_pct > 100 {
        return None;
    }
    let total = cols[1].to_owned();
    let received = cols[3].to_owned();
    Some(CurlProgress { pct, total, received })
}

fn format_winget_progress_bar(pct: u8, received: &str, total: &str) -> String {
    const WIDTH: usize = 30;
    let filled = ((usize::from(pct.min(100)) * WIDTH) + 50) / 100;
    let empty = WIDTH.saturating_sub(filled);
    let bar: String = "\u{2588}".repeat(filled) + &"\u{2591}".repeat(empty);
    if total != "0" && !total.is_empty() {
        format!("  [{bar}] {pct:>3}%  {received} / {total}")
    } else if received != "0" && !received.is_empty() {
        format!("  [{bar}]  {received} downloaded")
    } else {
        format!("  [{bar}] {pct:>3}%")
    }
}

#[allow(clippy::too_many_lines)]
pub(crate) fn curl_download_file(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let ua = if url.contains("chocolatey.org") {
        "Chocolatey Command Line"
    } else {
        concat!("NeoDesk-PkgMgr/", env!("CARGO_PKG_VERSION"))
    };
    let gui_mode = std::env::var_os("NEODESK_PROGRESS").is_some_and(|v| v == "1");
    let quiet_cli = std::env::var_os("NEODESK_QUIET_PROGRESS").is_some_and(|v| v == "1");
    let is_tty = std::io::stderr().is_terminal();

    let mut child = Command::new("/usr/bin/curl")
        .args([
            "-fSL",
            "--retry",
            "4",
            "--retry-delay",
            "2",
            "--retry-all-errors",
            "--connect-timeout",
            "20",
            "--max-time",
            "900",
            "-A",
            ua,
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn curl for {url}: {err}"))?;

    let mut error_lines = Vec::new();
    let mut last_progress: Option<CurlProgress> = None;
    let mut last_draw = Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now);
    let mut last_non_tty_pct: Option<u8> = None;
    let mut drew_tty_line = false;

    if let Some(mut stderr) = child.stderr.take() {
        let mut buf = [0_u8; 512];
        let mut line_buf = Vec::with_capacity(256);
        let mut process_line = |raw: &[u8]| {
            let text = String::from_utf8_lossy(raw);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some(prog) = parse_curl_progress_line(trimmed) {
                let now = Instant::now();
                let should_emit = prog.pct == 100
                    || last_progress.as_ref().is_none_or(|p| p.pct != prog.pct || p.received != prog.received)
                        && now.duration_since(last_draw) >= Duration::from_millis(120);
                if should_emit {
                    last_draw = now;
                    if gui_mode {
                        let scaled = u8::try_from((u16::from(prog.pct) * 85) / 100).unwrap_or(85);
                        emit_gui_progress(scaled, &prog.received, &prog.total, "Downloading");
                    } else if !quiet_cli {
                        let rendered = format_winget_progress_bar(prog.pct, &prog.received, &prog.total);
                        if is_tty {
                            let _ = write!(std::io::stderr(), "\r{rendered:<68}");
                            let _ = std::io::stderr().flush();
                            drew_tty_line = true;
                        } else if prog.pct == 100 || last_non_tty_pct.is_none_or(|prev| prog.pct >= prev + 20) {
                            let _ = writeln!(std::io::stderr(), "{rendered}");
                            let _ = std::io::stderr().flush();
                            last_non_tty_pct = Some(prog.pct);
                        }
                    }
                }
                last_progress = Some(prog);
            } else if trimmed.starts_with("curl:") {
                error_lines.push(trimmed.to_owned());
            }
        };

        loop {
            match stderr.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\r' || b == b'\n' {
                            if !line_buf.is_empty() {
                                process_line(&line_buf);
                                line_buf.clear();
                            }
                        } else if line_buf.len() < 4096 {
                            line_buf.push(b);
                        }
                    }
                }
            }
        }
        if !line_buf.is_empty() {
            process_line(&line_buf);
        }
    }

    let status = child.wait().map_err(|err| format!("wait curl for {url}: {err}"))?;
    if drew_tty_line {
        if status.success()
            && let Some(ref prog) = last_progress
        {
            let total_disp = if prog.total == "0" { prog.received.as_str() } else { prog.total.as_str() };
            let rendered = format_winget_progress_bar(100, total_disp, total_disp);
            let _ = writeln!(std::io::stderr(), "\r{rendered:<68}");
        } else {
            let _ = writeln!(std::io::stderr());
        }
        let _ = std::io::stderr().flush();
    }

    if !status.success() || !dest.is_file() {
        let detail = if error_lines.is_empty() { format!("exit status {status}") } else { error_lines.join("; ") };
        return Err(format!("download failed for {url}: {detail}"));
    }
    Ok(())
}

pub(crate) fn compute_sha256_hex(path: &Path) -> Result<String, String> {
    let out = Command::new("/usr/bin/sha256sum")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("run sha256sum: {err}"))?;
    if !out.status.success() {
        return Err(format!("sha256sum failed on {}", path.display()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().next().map(str::to_ascii_lowercase).ok_or_else(|| "empty sha256sum output".to_owned())
}

fn extract_archive_into(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("create extract dir {}: {err}", dest.display()))?;
    let is_7z = archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("7z") || e.eq_ignore_ascii_case("exe"));

    if is_7z
        && Path::new("/usr/bin/7z").is_file()
        && Command::new("/usr/bin/7z")
            .args(["x", "-y", &format!("-o{}", dest.display())])
            .arg(archive)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        return Ok(());
    }
    if Path::new("/usr/bin/bsdtar").is_file()
        && Command::new("/usr/bin/bsdtar")
            .args(["-xf"])
            .arg(archive)
            .args(["-C"])
            .arg(dest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        return Ok(());
    }
    if Path::new("/usr/bin/unzip").is_file()
        && Command::new("/usr/bin/unzip")
            .args(["-oq"])
            .arg(archive)
            .args(["-d"])
            .arg(dest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        return Ok(());
    }
    if Path::new("/usr/bin/7z").is_file()
        && Command::new("/usr/bin/7z")
            .args(["x", "-y", &format!("-o{}", dest.display())])
            .arg(archive)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        return Ok(());
    }
    Err(format!("could not extract archive {}", archive.display()))
}

pub(crate) fn filename_from_url(url: &str, fallback: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    let mut parts = base.rsplit('/');
    let mut raw = parts.next().unwrap_or("");
    if raw.eq_ignore_ascii_case("download")
        && let Some(prev) = parts.next()
        && !prev.is_empty()
    {
        raw = prev;
    }
    let cleaned: String =
        raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+')).collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." { fallback.to_owned() } else { cleaned }
}

/// Download or refresh the official Microsoft `winget` SQLite catalog (`source2.msix -> index.db`).
///
/// # Errors
/// Returns an error if downloading or extracting `source2.msix` fails.
pub fn ensure_winget_index(dirs: &XdgDirs, force_refresh: bool) -> Result<PathBuf, String> {
    let db_path = winget_index_path(dirs);
    if !force_refresh
        && db_path.is_file()
        && let Ok(meta) = fs::metadata(&db_path)
        && meta.len() > 65_536
        && let Ok(modified) = meta.modified()
        && modified.elapsed().is_ok_and(|age| age.as_secs() < WINGET_INDEX_TTL_SECS)
    {
        return Ok(db_path);
    }

    let cache_dir = winget_cache_dir(dirs);
    fs::create_dir_all(&cache_dir).map_err(|err| format!("create {}: {err}", cache_dir.display()))?;
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, "winget-source")?);
    let msix_path = work.0.join("source2.msix");
    let extract_dir = work.0.join("msix");

    curl_download_file(WINGET_SOURCE_MSIX_URL, &msix_path)?;
    extract_archive_into(&msix_path, &extract_dir)?;

    let extracted_db = extract_dir.join("Public/index.db");
    if !extracted_db.is_file() {
        return Err("source2.msix did not contain Public/index.db".to_owned());
    }

    // Validate SQLite readability before atomically replacing cache.
    let conn = Connection::open_with_flags(&extracted_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("open winget index.db: {err}"))?;
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM packages", [], |r| r.get(0))
        .map_err(|err| format!("validate winget index.db: {err}"))?;
    drop(conn);
    if count < 100 {
        return Err(format!("winget index.db appears corrupt (only {count} packages)"));
    }

    let tmp_db = cache_dir.join(format!("index.db.tmp.{}", std::process::id()));
    fs::copy(&extracted_db, &tmp_db).map_err(|err| format!("stage index.db: {err}"))?;
    fs::rename(&tmp_db, &db_path).map_err(|err| {
        let _ = fs::remove_file(&tmp_db);
        format!("commit index.db: {err}")
    })?;
    Ok(db_path)
}

/// One search result row from the local `winget` SQLite catalog.
#[derive(Debug, Clone)]
pub struct WingetSearchHit {
    /// Canonical `PackageIdentifier`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Latest catalog version.
    pub version: String,
    /// Optional short moniker.
    pub moniker: String,
    /// Matched reason (e.g. `Tag: editor`, `Command: jq`, or empty for name/id).
    pub matched: String,
}

fn search_winget_catalog(db_path: &Path, query: &str, limit: usize) -> Result<Vec<WingetSearchHit>, String> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("open winget catalog: {err}"))?;
    let q = query.trim();
    let like_pat = format!("%{q}%");
    let prefix_pat = format!("{q}%");

    let sql = "
        SELECT p.id, p.name, p.latest_version, COALESCE(p.moniker, ''),
               CASE
                   WHEN LOWER(p.id) = LOWER(?1) THEN 0
                   WHEN LOWER(COALESCE(p.moniker, '')) = LOWER(?1) THEN 1
                   WHEN LOWER(p.name) = LOWER(?1) THEN 2
                   WHEN LOWER(p.id) LIKE LOWER(?2) THEN 3
                   WHEN LOWER(p.name) LIKE LOWER(?2) THEN 4
                   ELSE 5
               END AS rank_ord
        FROM packages p
        WHERE p.id LIKE ?3 COLLATE NOCASE
           OR p.name LIKE ?3 COLLATE NOCASE
           OR COALESCE(p.moniker, '') LIKE ?3 COLLATE NOCASE
           OR p.rowid IN (
                SELECT tm.package FROM tags2 t JOIN tags2_map tm ON tm.tag = t.rowid
                WHERE t.tag LIKE ?3 COLLATE NOCASE
           )
           OR p.rowid IN (
                SELECT cm.package FROM commands2 c JOIN commands2_map cm ON cm.command = c.rowid
                WHERE c.command LIKE ?3 COLLATE NOCASE
           )
        ORDER BY rank_ord ASC, LENGTH(p.id) ASC, p.id ASC
        LIMIT ?4
    ";

    let mut stmt = conn.prepare(sql).map_err(|err| format!("prepare winget query: {err}"))?;
    #[allow(clippy::cast_possible_wrap)]
    let limit_i64 = limit.clamp(1, 500) as i64;
    let rows = stmt
        .query_map((q, &prefix_pat, &like_pat, limit_i64), |r| {
            Ok(WingetSearchHit {
                id: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                moniker: r.get(3)?,
                matched: String::new(),
            })
        })
        .map_err(|err| format!("run winget query: {err}"))?;

    let mut hits = Vec::new();
    for row in rows.flatten() {
        hits.push(row);
    }
    Ok(hits)
}

fn resolve_winget_hit(db_path: &Path, query: &str, exact: bool) -> Result<WingetSearchHit, String> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("open winget catalog: {err}"))?;
    let q = query.trim();

    // 1. Exact case-insensitive PackageIdentifier, Moniker, or PackageName match.
    let exact_sql = "
        SELECT id, name, latest_version, COALESCE(moniker, '')
        FROM packages
        WHERE LOWER(id) = LOWER(?1)
           OR LOWER(COALESCE(moniker, '')) = LOWER(?1)
           OR LOWER(name) = LOWER(?1)
        ORDER BY CASE
            WHEN LOWER(id) = LOWER(?1) THEN 0
            WHEN LOWER(COALESCE(moniker, '')) = LOWER(?1) THEN 1
            ELSE 2
        END
        LIMIT 1
    ";
    if let Ok(hit) = conn.query_row(exact_sql, [q], |r| {
        Ok(WingetSearchHit {
            id: r.get(0)?,
            name: r.get(1)?,
            version: r.get(2)?,
            moniker: r.get(3)?,
            matched: String::new(),
        })
    }) {
        return Ok(hit);
    }

    if exact {
        return Err(format!("No package found matching exact query '{q}'"));
    }

    let hits = search_winget_catalog(db_path, q, 5)?;
    hits.into_iter().next().ok_or_else(|| format!("No package found matching '{q}'"))
}

fn fetch_winget_manifest_and_locale(
    id: &str,
    version: &str,
) -> Result<(neodesk_compat_core::pkgmgr::WingetManifest, neodesk_compat_core::pkgmgr::WingetLocale), String> {
    fetch_winget_manifest_with(id, version, |url| curl_fetch_text_classified(url, None))
}

pub(crate) fn prepare_isolated_pkg_prefix(
    dirs: &XdgDirs,
    app_id: &str,
    display_name: &str,
    runtime_verbs: &[String],
) -> Result<(PathBuf, AppManifest, HashMap<String, String>), String> {
    let pfx = prefix_dir(dirs, app_id);
    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare prefix: {err}"))?;
    sync_user_folder_links(&pfx, &dirs.home);
    let dpi = primary_monitor_dpi();
    let reg = render_registry_patch_with_dpi(GraphicsDriver::Wayland, active_palette(dirs), dpi);
    write_registry_patch(&pfx.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

    let manifest = AppManifest {
        app_id: app_id.to_owned(),
        name: display_name.to_owned(),
        executable: String::new(),
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        runtime_verbs: runtime_verbs.to_vec(),
        dpi: 0,
        ..AppManifest::default()
    };
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, &mut |_| {})?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, &mut |_| {});
    let _ = provision::stage_universal_vcredist(dirs, &pfx, true);
    if !runtime_verbs.is_empty() {
        provision::apply_runtime_components(dirs, &pfx, runtime_verbs, &env, &mut |_| {});
    }
    Ok((pfx, manifest, env))
}

fn snapshot_prefix_exes(pfx: &Path) -> BTreeMap<PathBuf, u64> {
    let mut found = BTreeMap::new();
    let drive_c = pfx.join("pfx/drive_c");
    let mut roots = vec![
        drive_c.join("Program Files"),
        drive_c.join("Program Files (x86)"),
        drive_c.join("tools"),
        drive_c.join("ProgramData"),
    ];
    let users_dir = drive_c.join("users");
    if let Ok(entries) = fs::read_dir(&users_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                roots.push(p.join("AppData/Local"));
                roots.push(p.join("AppData/Roaming"));
            }
        }
    }
    for root in roots {
        walk_exes(&root, 0, 6, &mut found);
    }
    found
}

fn walk_exes(dir: &Path, depth: usize, max_depth: usize, out: &mut BTreeMap<PathBuf, u64>) {
    if depth > max_depth || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let low = name.to_ascii_lowercase();
                if matches!(
                    low.as_str(),
                    "temp"
                        | "tmp"
                        | "package cache"
                        | "winsxs"
                        | "assembly"
                        | "cache"
                        | "windows"
                        | "common files"
                        | "internet explorer"
                        | "windows media player"
                        | "windows nt"
                ) && depth <= 1
                {
                    continue;
                }
            }
            walk_exes(&path, depth + 1, max_depth, out);
        } else if meta.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            out.insert(path, meta.len());
        }
    }
}

fn is_noise_executable(path: &Path) -> bool {
    const NOISE_PREFIXES: [&str; 12] = [
        "unins",
        "uninstall",
        "uninst",
        "setup",
        "update",
        "updater",
        "crash",
        "createdump",
        "vc_redist",
        "vcredist",
        "elevate",
        "dxsetup",
    ];
    const NOISE_SUBSTRS: [&str; 6] = ["uninst", "crashpad", "crashreporter", "squirrel", "helper", "installer"];
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if stem.is_empty() {
        return true;
    }
    if NOISE_PREFIXES.iter().any(|p| stem.starts_with(p)) {
        return true;
    }
    NOISE_SUBSTRS.iter().any(|s| stem.contains(s))
}

fn is_ignored_by_choco(exe: &Path) -> bool {
    let mut ignore = exe.as_os_str().to_os_string();
    ignore.push(".ignore");
    PathBuf::from(ignore).is_file()
}

fn is_windows_system_exe(path: &Path) -> bool {
    let mut prev_drive_c = false;
    for comp in path.components() {
        let std::path::Component::Normal(seg) = comp else {
            prev_drive_c = false;
            continue;
        };
        let low = seg.to_string_lossy().to_ascii_lowercase();
        if prev_drive_c && low == "windows" {
            return true;
        }
        prev_drive_c = low == "drive_c";
    }
    false
}

#[derive(Debug, Clone)]
struct DiscoveredCandidate {
    path: PathBuf,
    from_shortcut: bool,
    from_explicit: bool,
    shortcut_name: Option<String>,
    shortcut_args: Vec<String>,
    shortcut_working_dir: Option<PathBuf>,
}

impl DiscoveredCandidate {
    fn new(path: PathBuf, from_shortcut: bool, from_explicit: bool) -> Self {
        Self {
            path,
            from_shortcut,
            from_explicit,
            shortcut_name: None,
            shortcut_args: Vec::new(),
            shortcut_working_dir: None,
        }
    }

    fn from_shortcut(shortcut: DiscoveredShortcut) -> Self {
        Self {
            path: shortcut.executable,
            from_shortcut: true,
            from_explicit: false,
            shortcut_name: Some(shortcut.name),
            shortcut_args: shortcut.args,
            shortcut_working_dir: shortcut.working_dir,
        }
    }
}

/// What was in an app's drive before its installation, to tell afterwards what the installation brought.
struct BeforeInstall {
    started: SystemTime,
    exes: BTreeMap<PathBuf, u64>,
}

impl BeforeInstall {
    fn look(pfx: &Path) -> Self {
        Self { started: SystemTime::now(), exes: snapshot_prefix_exes(pfx) }
    }

    /// The programs that the installation brought: those it made shortcuts for, and all new or changed ones.
    fn arrived(&self, pfx: &Path) -> Vec<DiscoveredCandidate> {
        let shortcuts =
            discover_shortcut_entries(pfx, self.started).into_iter().map(DiscoveredCandidate::from_shortcut);
        let exes = snapshot_prefix_exes(pfx).into_iter().filter(|(path, size)| self.exes.get(path) != Some(size));
        shortcuts.chain(exes.map(|(path, _)| DiscoveredCandidate::new(path, false, false))).collect()
    }

    /// Existing executables already in the prefix (marked `from_shortcut = false`), used only when
    /// a reinstall or upgrade writes no `.lnk` files and leaves every binary's size unchanged.
    fn existing_fallback(pfx: &Path) -> Vec<DiscoveredCandidate> {
        snapshot_prefix_exes(pfx).into_keys().map(|path| DiscoveredCandidate::new(path, false, false)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PrimaryLaunch {
    executable: PathBuf,
    args: Vec<String>,
    working_dir: Option<PathBuf>,
}

fn package_id_tokens(pkg_id: &str) -> (String, String) {
    let base_pkg = pkg_id
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".portable")
        .trim_end_matches(".install")
        .trim_end_matches(".commandline")
        .trim_end_matches(".tool")
        .trim_end_matches(".app")
        .to_owned();
    let id_tail = base_pkg.rsplit(['.', '-', '_']).next().unwrap_or(&base_pkg).to_owned();
    let base_clean: String = base_pkg.chars().filter(char::is_ascii_alphanumeric).collect();
    (id_tail, base_clean)
}

fn score_candidate(
    cand: &DiscoveredCandidate,
    info: Option<&pe::PeInfo>,
    id_tail: &str,
    base_clean: &str,
    name_clean: &str,
    cmd_stems: &HashSet<String>,
) -> i32 {
    let stem = cand.path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let stem_clean: String = stem.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut rank: i32 = 0;

    if cand.from_explicit {
        rank += 140;
    }
    if cand.from_shortcut {
        rank += 100;
        if cand.shortcut_args.is_empty() {
            rank += 80;
        }
        if let Some(sc_name) = cand.shortcut_name.as_deref() {
            if is_secondary_shortcut_name(sc_name) {
                rank -= 120;
            }
            let sc_clean: String =
                sc_name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
            if !name_clean.is_empty() && (sc_clean == name_clean || sc_clean.contains(name_clean)) {
                rank += 30;
            }
        }
    }
    if is_windows_system_exe(&cand.path) {
        rank -= 250;
    }
    if cmd_stems.contains(&stem) {
        rank += 110;
    }
    if !id_tail.is_empty() && (stem == id_tail || stem_clean == id_tail || stem_clean == base_clean) {
        rank += 160;
    } else if !name_clean.is_empty()
        && (stem_clean == name_clean || name_clean.contains(&stem_clean))
        && stem_clean.len() >= 2
    {
        rank += 70;
    }

    if let Some(info) = info {
        rank += 40;
        if matches!(info.binary_kind, BinaryKind::Installer(_)) {
            rank -= 500;
        }
        if info.subsystem == Subsystem::Gui {
            if cand.from_shortcut {
                rank += 140;
            } else if cmd_stems.is_empty() {
                rank += 30;
            }
        }
        if info.best_icon.is_some() {
            rank += 10;
        }
    }

    // Prefer shallower paths (e.g. `App/app.exe` over `App/resources/sub/tool.exe`).
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let depth_penalty = (cand.path.components().count() as i32) * 3;
    rank - depth_penalty
}

fn pick_primary_launch(
    candidates: &[DiscoveredCandidate],
    pkg_id: &str,
    pkg_name: &str,
    commands: &[String],
) -> Option<PrimaryLaunch> {
    let (id_tail, base_clean) = package_id_tokens(pkg_id);
    let name_clean: String =
        pkg_name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let cmd_stems: HashSet<String> = commands
        .iter()
        .map(|c| c.trim().trim_end_matches(".exe").to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let non_noise: Vec<&DiscoveredCandidate> = candidates
        .iter()
        .filter(|c| c.path.is_file() && !is_ignored_by_choco(&c.path) && !is_noise_executable(&c.path))
        .collect();
    let pool: Vec<&DiscoveredCandidate> = if non_noise.is_empty() {
        candidates.iter().filter(|c| c.path.is_file() && !is_ignored_by_choco(&c.path)).collect()
    } else {
        non_noise
    };

    let inspected: Vec<(&DiscoveredCandidate, Option<pe::PeInfo>)> = pool
        .into_iter()
        .filter_map(|cand| {
            let info = pe::inspect_path(&cand.path).ok();
            if info.as_ref().is_some_and(|i| i.arch == Architecture::Arm64) {
                // Never select a foreign ARM64 PE over an x86_64/x86 executable on x86_64 hosts.
                return None;
            }
            Some((cand, info))
        })
        .collect();

    // Dual GUI+CLI suites (e.g. 7-Zip `7zFM.exe` + `7z.exe`, Python IDLE + `python.exe`,
    // Git GUI/Bash + `git.exe`, VLC) must register their Start Menu GUI application as the
    // launcher entry while keeping CLI commands available via terminal shims.
    let gui_shortcuts: Vec<(&DiscoveredCandidate, Option<&pe::PeInfo>)> = inspected
        .iter()
        .filter_map(|(cand, info)| {
            let pe_info = info.as_ref()?;
            if cand.from_shortcut
                && !is_windows_system_exe(&cand.path)
                && !matches!(pe_info.binary_kind, BinaryKind::Installer(_))
                && pe_info.subsystem == Subsystem::Gui
            {
                Some((*cand, Some(pe_info)))
            } else {
                None
            }
        })
        .collect();

    let active_pool: Vec<(&DiscoveredCandidate, Option<&pe::PeInfo>)> = if gui_shortcuts.is_empty() {
        inspected.iter().map(|(c, i)| (*c, i.as_ref())).collect()
    } else {
        gui_shortcuts
    };

    let mut best: Option<(i32, bool, usize, &DiscoveredCandidate)> = None;
    for (cand, info) in active_pool {
        let rank = score_candidate(cand, info, &id_tail, &base_clean, &name_clean, &cmd_stems);
        let key = (rank, cand.shortcut_args.is_empty(), usize::MAX - cand.shortcut_args.len());
        let beats = match best {
            None => true,
            Some((b_rank, b_no_args, b_inv_len, b_cand)) => {
                (key, std::cmp::Reverse(&cand.path)) > ((b_rank, b_no_args, b_inv_len), std::cmp::Reverse(&b_cand.path))
            }
        };
        if beats {
            best = Some((rank, cand.shortcut_args.is_empty(), usize::MAX - cand.shortcut_args.len(), cand));
        }
    }

    best.map(|(_, _, _, cand)| PrimaryLaunch {
        executable: cand.path.clone(),
        args: if cand.from_shortcut { cand.shortcut_args.clone() } else { Vec::new() },
        working_dir: if cand.from_shortcut { cand.shortcut_working_dir.clone() } else { None },
    })
}

fn pick_console_fallback(
    candidates: &[DiscoveredCandidate],
    pkg_id: &str,
    pkg_name: &str,
    commands: &[String],
) -> Option<PathBuf> {
    let (id_tail, base_clean) = package_id_tokens(pkg_id);
    let name_clean: String =
        pkg_name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let cmd_stems: HashSet<String> = commands
        .iter()
        .map(|c| c.trim().trim_end_matches(".exe").to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut best: Option<(i32, &PathBuf)> = None;
    for cand in candidates {
        if !cand.path.is_file()
            || is_ignored_by_choco(&cand.path)
            || is_noise_executable(&cand.path)
            || is_windows_system_exe(&cand.path)
        {
            continue;
        }
        let Ok(info) = pe::inspect_path(&cand.path) else {
            continue;
        };
        if info.arch == Architecture::Arm64
            || matches!(info.binary_kind, BinaryKind::Installer(_))
            || info.subsystem != Subsystem::Console
        {
            continue;
        }
        let rank = score_candidate(cand, Some(&info), &id_tail, &base_clean, &name_clean, &cmd_stems);
        if best
            .is_none_or(|(b_rank, b_path)| (rank, std::cmp::Reverse(&cand.path)) > (b_rank, std::cmp::Reverse(b_path)))
        {
            best = Some((rank, &cand.path));
        }
    }
    best.map(|(_, path)| path.clone())
}

fn resolve_declared_command_bins(
    candidates: &[DiscoveredCandidate],
    pkg_id: &str,
    pkg_name: &str,
    commands: &[String],
    primary_exe: &Path,
    explicit_bins: &mut Vec<(String, PathBuf)>,
) {
    let cli_fallback = pick_console_fallback(candidates, pkg_id, pkg_name, commands);
    for cmd in commands {
        if !explicit_bins.iter().any(|(c, _)| c.eq_ignore_ascii_case(cmd)) {
            let wanted = cmd.trim_end_matches(".exe");
            let matched = candidates
                .iter()
                .find(|cand| {
                    cand.path.file_stem().and_then(|s| s.to_str()).is_some_and(|st| st.eq_ignore_ascii_case(wanted))
                })
                .map(|c| c.path.clone())
                .or_else(|| cli_fallback.clone())
                .unwrap_or_else(|| primary_exe.to_path_buf());
            explicit_bins.push((cmd.clone(), matched));
        }
    }
}

fn append_console_cli_bins(
    candidates: &[DiscoveredCandidate],
    pkg_id: &str,
    primary_exe: &Path,
    explicit_bins: &mut Vec<(String, PathBuf)>,
) {
    if !pe::inspect_path(primary_exe).is_ok_and(|info| info.subsystem == Subsystem::Gui) {
        return;
    }
    let (id_tail, base_clean) = package_id_tokens(pkg_id);
    for cand in candidates {
        if !cand.path.is_file()
            || is_ignored_by_choco(&cand.path)
            || is_noise_executable(&cand.path)
            || is_windows_system_exe(&cand.path)
        {
            continue;
        }
        let Ok(info) = pe::inspect_path(&cand.path) else {
            continue;
        };
        if info.arch == Architecture::Arm64 || info.subsystem != Subsystem::Console {
            continue;
        }
        let Some(stem) = cand.path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let stem_low = stem.to_ascii_lowercase();
        let stem_clean: String = stem_low.chars().filter(char::is_ascii_alphanumeric).collect();
        let matches_pkg =
            !id_tail.is_empty() && (stem_low == id_tail || stem_clean == id_tail || stem_clean == base_clean);
        let plain_console_shortcut = cand.from_shortcut && cand.shortcut_args.is_empty();
        if (matches_pkg || plain_console_shortcut) && !explicit_bins.iter().any(|(c, _)| c.eq_ignore_ascii_case(stem)) {
            explicit_bins.push((stem.to_owned(), cand.path.clone()));
        }
    }
}

fn append_sibling_cmd_bins(primary_exe: &Path, explicit_bins: &mut Vec<(String, PathBuf)>) {
    if !pe::inspect_path(primary_exe).is_ok_and(|info| info.subsystem == Subsystem::Console) {
        return;
    }
    let Some(dir) = primary_exe.parent() else {
        return;
    };
    let primary_stem = primary_exe.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut cmd_files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")))
        .collect();
    cmd_files.sort();
    for path in cmd_files {
        if is_ignored_by_choco(&path) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let low = stem.to_ascii_lowercase();
        if low.is_empty()
            || stem.eq_ignore_ascii_case(primary_stem)
            || low.contains("uninstall")
            || low.contains("unins")
            || low.contains("install")
            || low.contains("setup")
            || low.contains("update")
            || low.contains("repair")
            || low.ends_with("vars")
        {
            continue;
        }
        if !explicit_bins.iter().any(|(c, _)| c.eq_ignore_ascii_case(stem)) {
            explicit_bins.push((stem.to_owned(), path));
        }
    }
}

fn is_valid_installer_exit_code(exit_code: i32, accepted: &[i32]) -> bool {
    let valid = if accepted.is_empty() { &[0, 3010, 1641][..] } else { accepted };
    valid.iter().any(|&code| {
        exit_code == code
            // Wine truncates 32-bit Win32 exit codes to 8-bit POSIX wait status (e.g. 3010 -> 194,
            // 1641 -> 105). Never treat 0 as matching a non-zero multiple of 256.
            || (code > 0 && exit_code > 0 && (code & 0xFF) == exit_code)
    })
}

fn cleanup_failed_install_if_new(dirs: &XdgDirs, app_id: &str, existed_before: bool) {
    if !existed_before {
        let _ = uninstall_installed_app(dirs, app_id);
    }
}

/// What the programs of an installation have done so far: for each process its clock ticks and the bytes it moved.
fn work_in_prefix(wine_pfx: &Path) -> BTreeMap<u32, (u64, u64)> {
    let prefix = wine_pfx.to_string_lossy();
    let is_part = |pid: u32| {
        fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| {
            String::from_utf8_lossy(&env).split('\0').any(|variable| {
                variable.strip_prefix("NEODESK_").unwrap_or(variable).strip_prefix("WINEPREFIX=")
                    == Some(prefix.as_ref())
            })
        })
    };
    let work_of = |pid: u32| {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_name = stat.rsplit_once(") ")?.1;
        let ticks = after_name.split(' ').skip(11).take(2).filter_map(|field| field.parse::<u64>().ok()).sum();
        let io = fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
        let bytes = io.lines().take(2).filter_map(|line| line.split_once(": ")?.1.parse::<u64>().ok()).sum();
        Some((pid, (ticks, bytes)))
    };
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = processes.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
    pids.filter(|pid| is_part(*pid)).filter_map(work_of).collect()
}

fn has_worked(before: &BTreeMap<u32, (u64, u64)>, now: &BTreeMap<u32, (u64, u64)>) -> bool {
    if before.len() != now.len() || before.keys().ne(now.keys()) {
        return true;
    }
    let (ticks, bytes) = before.values().zip(now.values()).fold((0, 0), |(ticks, bytes), (before, now)| {
        (ticks + now.0.saturating_sub(before.0), bytes + now.1.saturating_sub(before.1))
    });
    ticks >= WORKING_TICKS || bytes >= WORKING_BYTES
}

/// Wait for an installation in the Wine prefix `wine_pfx`, as long as it works.
///
/// A limit in time alone is either too short for a large app on a slow PC, or lets one wait for an installer that shows
/// a question where nobody can see it.
fn wait_while_it_works(
    child: &mut std::process::Child,
    wine_pfx: &Path,
    idle: Duration,
    interval: Duration,
) -> Result<i32, String> {
    let started = Instant::now();
    let (mut looked, mut worked) = (started, started);
    let mut work = BTreeMap::new();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(err) => return Err(format!("wait error: {err}")),
        }
        if looked.elapsed() >= interval {
            let now = work_in_prefix(wine_pfx);
            if has_worked(&work, &now) {
                worked = Instant::now();
            }
            (looked, work) = (Instant::now(), now);
        }
        let problem = if worked.elapsed() >= idle {
            format!("it did nothing for {} seconds, it probably waits for an answer", idle.as_secs())
        } else if started.elapsed() >= INSTALLER_TIMEOUT {
            format!("it took longer than {} minutes", INSTALLER_TIMEOUT.as_secs() / 60)
        } else {
            continue;
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("the installer was stopped: {problem}"));
    }
}

fn installer_wine_env<S: std::hash::BuildHasher>(env: &HashMap<String, String, S>) -> HashMap<String, String> {
    // Win32 silent installers (Inno Setup /VERYSILENT, NSIS /S, WiX Burn /quiet, WinRAR /S)
    // create hidden message windows and abort under Wine's `nodrv` when no display driver is
    // available. Preserve `WAYLAND_DISPLAY` (so `winewayland.drv` loads silently without flashing
    // X11 dialogs) while keeping `WINEDEBUG=-all` and `winemenubuilder.exe=` disabled.
    let mut out = headless_wine_env(env);
    if let Ok(wd) = std::env::var("WAYLAND_DISPLAY")
        && !wd.is_empty()
    {
        out.insert("WAYLAND_DISPLAY".to_owned(), wd);
    }
    out
}

struct EphemeralHeadlessDisplay {
    child: std::process::Child,
    socket_name: String,
    ipc_path: PathBuf,
}

impl EphemeralHeadlessDisplay {
    fn start_if_needed(env: &mut HashMap<String, String>) -> Option<Self> {
        if env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) || !Path::new("/usr/bin/neodesk-comp").is_file() {
            return None;
        }
        let runtime = env
            .get("XDG_RUNTIME_DIR")
            .cloned()
            .or_else(|| std::env::var("XDG_RUNTIME_DIR").ok())
            .filter(|s| !s.is_empty())?;
        let sock_name = format!("neodesk-pkginst-{}", std::process::id());
        let ipc_path = PathBuf::from(&runtime).join(format!("{sock_name}.ipc"));
        let sock_file = PathBuf::from(&runtime).join(&sock_name);
        let _ = fs::remove_file(&ipc_path);
        let child = Command::new("/usr/bin/neodesk-comp")
            .args([
                "--headless",
                "--width",
                "1280",
                "--height",
                "800",
                "--scale",
                "1",
                "--socket",
                &sock_name,
                "--ipc-socket",
            ])
            .arg(&ipc_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if sock_file.exists() {
                env.insert("WAYLAND_DISPLAY".to_owned(), sock_name.clone());
                return Some(Self { child, socket_name: sock_name, ipc_path });
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(Self { child, socket_name: sock_name, ipc_path })
    }
}

impl Drop for EphemeralHeadlessDisplay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.ipc_path);
        if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
            let _ = fs::remove_file(Path::new(&rt).join(&self.socket_name));
        }
    }
}

fn try_extract_inno_setup(installer_path: &Path, target_dir: &Path) -> bool {
    if !Path::new("/usr/bin/innoextract").is_file() {
        return false;
    }
    let stage = target_dir.with_extension(format!("inno.{}", std::process::id()));
    let _ = paths::remove_tree(&stage);
    if fs::create_dir_all(&stage).is_err() {
        return false;
    }
    let ok = Command::new("/usr/bin/innoextract")
        .args(["-s", "-d"])
        .arg(&stage)
        .arg(installer_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = paths::remove_tree(&stage);
        return false;
    }
    let payload_src = if stage.join("app").is_dir() { stage.join("app") } else { stage.clone() };
    let mut exes = BTreeMap::new();
    walk_exes(&payload_src, 0, 5, &mut exes);
    if exes.is_empty() {
        let _ = paths::remove_tree(&stage);
        return false;
    }
    let copied = copy_dir_recursive(&payload_src, target_dir).is_ok();
    let _ = paths::remove_tree(&stage);
    copied
}

fn run_silent_installer_in_prefix(
    pfx: &Path,
    env: &HashMap<String, String>,
    installer_path: &Path,
    inst_type: &WingetInstallerType,
    switches: &[String],
    valid_exit_codes: &[i32],
) -> Result<i32, String> {
    let mut inst_env = installer_wine_env(env);
    let _ephemeral_display = EphemeralHeadlessDisplay::start_if_needed(&mut inst_env);
    let is_msi = matches!(inst_type, WingetInstallerType::Msi | WingetInstallerType::Wix)
        || installer_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));

    let mut effective_switches = switches.to_vec();
    if !is_msi && effective_switches.is_empty() {
        if let Ok(pe_info) = pe::inspect_path(installer_path) {
            effective_switches = match pe_info.binary_kind {
                BinaryKind::Installer(InstallerFramework::InnoSetup) => {
                    default_silent_switches(&WingetInstallerType::Inno)
                }
                BinaryKind::Installer(InstallerFramework::Nsis) => {
                    default_silent_switches(&WingetInstallerType::Nullsoft)
                }
                BinaryKind::Installer(InstallerFramework::WixBurn) => {
                    default_silent_switches(&WingetInstallerType::Burn)
                }
                BinaryKind::Installer(InstallerFramework::Squirrel) => vec!["--silent".to_owned()],
                _ => default_silent_switches(inst_type),
            };
        } else {
            effective_switches = default_silent_switches(inst_type);
        }
    }

    let mut cmd = Command::new("/usr/bin/wine");
    if is_msi {
        cmd.args(["msiexec", "/i"]).arg(unix_to_wine_path(&installer_path.to_string_lossy()));
        if effective_switches.is_empty() {
            cmd.args(["/qn", "/norestart", "ALLUSERS=1"]);
        } else {
            // Strip any redundant `/i <file>` prefix if Chocolatey script included it.
            for sw in &effective_switches {
                if !sw.eq_ignore_ascii_case("/i") && !sw.to_ascii_lowercase().ends_with(".msi") {
                    cmd.arg(sw);
                }
            }
            if !effective_switches.iter().any(|s| s.to_ascii_lowercase().starts_with("/q")) {
                cmd.arg("/qn");
            }
            if !effective_switches.iter().any(|s| s.eq_ignore_ascii_case("/norestart")) {
                cmd.arg("/norestart");
            }
        }
    } else {
        cmd.arg(installer_path);
        cmd.args(&effective_switches);
    }

    if let Some(parent) = installer_path.parent() {
        cmd.current_dir(parent);
    }
    disable_wine_coredumps();
    let mut child = cmd
        .env_clear()
        .envs(&inst_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("spawn installer {}: {err}", installer_path.display()))?;

    let code = wait_while_it_works(&mut child, &pfx.join("pfx"), INSTALLER_IDLE, ACTIVITY_INTERVAL);
    run_wineserver_wait(&inst_env);
    stop_prefix_wineserver(pfx);

    let exit_code = code?;
    let accepted = if valid_exit_codes.is_empty() { &[0, 3010, 1641][..] } else { valid_exit_codes };
    if !is_valid_installer_exit_code(exit_code, accepted) {
        let kind = if is_msi { "msiexec" } else { "installer" };
        return Err(format!(
            "{kind} failed for '{}' with exit code {exit_code} (expected one of {accepted:?})",
            installer_path.display()
        ));
    }
    Ok(exit_code)
}

fn sanitize_shim_name(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .trim_end_matches(".cmd")
        .trim_end_matches(".CMD")
        .trim_end_matches(".bat")
        .trim_end_matches(".BAT");
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let clean: String =
        trimmed.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+')).collect();
    if clean.is_empty() || clean.starts_with('.') { None } else { Some(clean) }
}

fn prefix_unix_to_win_path(pfx: &Path, path: &Path) -> String {
    let drive_c = pfx.join("pfx/drive_c");
    if let Ok(rel) = path.strip_prefix(&drive_c) {
        format!("C:\\{}", rel.to_string_lossy().replace('/', "\\"))
    } else {
        unix_to_wine_path(&path.to_string_lossy())
    }
}

fn create_cli_shim(dirs: &XdgDirs, cmd_name: &str, pfx: &Path, exe_path: &Path, tag: &str) -> Option<String> {
    let clean = sanitize_shim_name(cmd_name)?;
    let bin_dir = compat_bin_dir(dirs);
    fs::create_dir_all(&bin_dir).ok()?;
    let shim_path = bin_dir.join(&clean);
    let wine_pfx = pfx.join("pfx");
    let escape_sq = |s: &str| s.replace('\'', "'\\''");
    let is_batch = exe_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let exec_line = if is_batch {
        let win_script = prefix_unix_to_win_path(pfx, exe_path);
        format!("exec /usr/bin/wine cmd /c '{}' \"$@\"", escape_sq(&win_script))
    } else {
        format!("exec /usr/bin/wine '{}' \"$@\"", escape_sq(&exe_path.to_string_lossy()))
    };
    let script = format!(
        "#!/bin/sh\n# NeoDesk OS managed Windows CLI shim ({tag})\nexport WINEPREFIX='{}'\nexport WINEDEBUG=\"${{WINEDEBUG:--all}}\"\nexport NEODESK_FAST_DIRCACHE=\"${{NEODESK_FAST_DIRCACHE:-1}}\"\nexport NEODESK_FAST_REGCACHE=\"${{NEODESK_FAST_REGCACHE:-1}}\"\nexport NEODESK_VIRTUAL_THP=\"${{NEODESK_VIRTUAL_THP:-1}}\"\n{exec_line}\n",
        escape_sq(&wine_pfx.to_string_lossy()),
    );
    fs::write(&shim_path, script).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&shim_path, fs::Permissions::from_mode(0o755));
    }
    Some(clean)
}

pub(crate) fn remove_cli_shims(dirs: &XdgDirs, commands: &[String]) {
    let bin_dir = compat_bin_dir(dirs);
    for cmd in commands {
        if let Some(clean) = sanitize_shim_name(cmd) {
            let p = bin_dir.join(clean);
            if p.is_file()
                && fs::read_to_string(&p).is_ok_and(|content| content.contains("# NeoDesk OS managed Windows CLI shim"))
            {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|err| format!("create {}: {err}", dst.display()))?;
    let entries = fs::read_dir(src).map_err(|err| format!("read {}: {err}", src.display()))?;
    for entry in entries.flatten() {
        let s = entry.path();
        let d = dst.join(entry.file_name());
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            copy_dir_recursive(&s, &d)?;
        } else if meta.is_file() {
            fs::copy(&s, &d).map_err(|err| format!("copy {} -> {}: {err}", s.display(), d.display()))?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finalize_pkg_registration(
    dirs: &XdgDirs,
    source: PkgSource,
    pkg_id: &str,
    display_name: &str,
    version: &str,
    installer_type: &str,
    pfx: &Path,
    mut manifest: AppManifest,
    primary_exe: &Path,
    explicit_bins: &[(String, PathBuf)],
    checksum_verified: bool,
    source_url: Option<String>,
) -> Result<InstalledPackage, String> {
    let pe_info = pe::inspect_path(primary_exe).ok();
    let subsystem = match pe_info.as_ref().map(|p| p.subsystem) {
        Some(Subsystem::Gui) => "gui",
        Some(Subsystem::Console) => "console",
        _ => "other",
    };

    let mut clean_name = display_name.trim().to_owned();
    if clean_name.is_empty() {
        clean_name = pe_info
            .as_ref()
            .and_then(|p| p.version.best_display_name())
            .map_or_else(|| pkg_id.to_owned(), str::to_owned);
    }

    manifest.name.clone_from(&clean_name);
    manifest.executable = primary_exe.to_string_lossy().into_owned();
    if manifest.working_dir.is_none() {
        manifest.working_dir = primary_exe.parent().map(Path::to_path_buf);
    }
    manifest.source = Some(source.as_str().to_owned());

    detect_and_append_runtime_verbs(&mut manifest, pe_info.as_ref(), primary_exe);

    if let Some(icon) = pe_info.as_ref().and_then(|p| p.best_icon.as_ref())
        && let Ok(icon_path) = write_extracted_icon(dirs, &manifest.app_id, icon)
    {
        manifest.icon_path = Some(icon_path);
    }

    // Only emit a desktop launcher entry for graphical desktop apps so installing hundreds of
    // console/CLI tools never clutters the graphical application launcher.
    if subsystem == "gui" {
        let apps_dir = dirs.data_home.join("applications");
        let _ = fs::create_dir_all(&apps_dir);
        let desktop_path = apps_dir.join(format!("neodesk-win-{}.desktop", manifest.app_id));
        if fs::write(&desktop_path, render_desktop_entry(&manifest)).is_ok() {
            manifest.desktop_entry = Some(desktop_path);
        }
    }

    save_manifest(pfx, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    crate::open_files::refresh_later(&manifest.app_id);

    // Install native CLI wrapper shims for declared commands and console executables.
    let tag = format!("{}:{pkg_id}", source.as_str());
    let mut created_cmds: BTreeSet<String> = BTreeSet::new();
    for (cmd_name, bin_path) in explicit_bins {
        if bin_path.is_file()
            && let Some(c) = create_cli_shim(dirs, cmd_name, pfx, bin_path, &tag)
        {
            created_cmds.insert(c);
        }
    }
    if subsystem == "console"
        && let Some(stem) = primary_exe.file_stem().and_then(|s| s.to_str())
        && let Some(c) = create_cli_shim(dirs, stem, pfx, primary_exe, &tag)
    {
        created_cmds.insert(c);
    }

    let record = InstalledPackage {
        source,
        id: pkg_id.to_owned(),
        name: clean_name,
        version: version.to_owned(),
        app_id: manifest.app_id,
        executable: primary_exe.to_string_lossy().into_owned(),
        subsystem: subsystem.to_owned(),
        installer_type: installer_type.to_owned(),
        commands: created_cmds.into_iter().collect(),
        installed_epoch: epoch_now(),
        checksum_verified,
        source_url,
    };

    let ledger_path = package_ledger_path(dirs);
    let mut ledger = PackageLedger::load(&ledger_path)?;
    ledger.upsert(record.clone());
    ledger.save(&ledger_path)?;
    Ok(record)
}

pub(crate) fn dir_references_webview2(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if matches!(name.as_str(), "webview2loader.dll" | "webview2.tlb" | "webviewinstaller.exe") {
                return true;
            }
        } else if depth > 0 && path.is_dir() && dir_references_webview2(&path, depth - 1) {
            return true;
        }
    }
    false
}

/// Auto-detect required Windows runtime verbs (`.NET 6-10`, `WebView2`, `JRE`, `VB6`, `MFC42`)
/// from PE import tables and the app's install tree so users never hit missing-runtime dialogs.
fn detect_and_append_runtime_verbs(manifest: &mut AppManifest, pe_info: Option<&pe::PeInfo>, primary_exe: &Path) {
    let mut push_unique = |verb: &str| {
        if !manifest.runtime_verbs.iter().any(|v| v.eq_ignore_ascii_case(verb)) {
            manifest.runtime_verbs.push(verb.to_owned());
        }
    };
    let mut needs_webview2 = false;
    if let Some(info) = pe_info {
        if let Some(major) = info.dotnet_desktop_major {
            push_unique(&format!("dotnetdesktop{major}"));
        }
        if info.imported_dlls.iter().any(|d| d == "webview2loader.dll") {
            needs_webview2 = true;
        }
        if info.imported_dlls.iter().any(|d| d == "msvbvm60.dll") {
            push_unique("vb6run");
        }
        if info.imported_dlls.iter().any(|d| d == "mfc42.dll" || d == "mfc42u.dll") {
            push_unique("mfc42");
        }
    }
    if let Some(app_dir) = primary_exe.parent() {
        if !needs_webview2 && dir_references_webview2(app_dir, 5) {
            needs_webview2 = true;
        }
        if dir_needs_windows_jre(app_dir) {
            push_unique("jre");
        }
    }
    if needs_webview2 {
        push_unique("webview2");
    }
}

/// Detect Java/Launch4j desktop apps that ship `.jar` archives without a bundled `jvm.dll` so
/// NeoDesk auto-provisions the shared Windows JRE (`jre`) instead of showing Launch4j's missing
/// JRE popup.
fn dir_needs_windows_jre(dir: &Path) -> bool {
    fn scan(d: &Path, depth: usize, has_jar: &mut bool, has_bundled_jvm: &mut bool) {
        let Ok(entries) = fs::read_dir(d) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jar")) {
                    *has_jar = true;
                } else {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name == "jvm.dll" || name == "java.exe" {
                        *has_bundled_jvm = true;
                    }
                }
            } else if depth > 0 && path.is_dir() {
                scan(&path, depth - 1, has_jar, has_bundled_jvm);
            }
        }
    }
    let mut has_jar = false;
    let mut has_bundled_jvm = false;
    scan(dir, 2, &mut has_jar, &mut has_bundled_jvm);
    has_jar && !has_bundled_jvm
}

fn find_relative_file_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let normalized = rel.replace('\\', "/");
    let direct = root.join(&normalized);
    if direct.is_file() {
        return Some(direct);
    }
    let needle_parts: Vec<String> =
        normalized.split('/').filter(|p| !p.is_empty() && *p != ".").map(str::to_ascii_lowercase).collect();
    if needle_parts.is_empty() {
        return None;
    }
    let mut cur = root.to_path_buf();
    for part in &needle_parts {
        let mut next = None;
        if let Ok(entries) = fs::read_dir(&cur) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().eq_ignore_ascii_case(part) {
                    next = Some(entry.path());
                    break;
                }
            }
        }
        cur = next?;
    }
    cur.is_file().then_some(cur)
}

fn parse_appx_manifest_display_name(extract_dir: &Path) -> Option<String> {
    let manifest_path = find_relative_file_ci(extract_dir, "AppxManifest.xml")?;
    let xml = fs::read_to_string(&manifest_path).ok()?;
    let start_tag = "<DisplayName>";
    let end_tag = "</DisplayName>";
    let s = xml.find(start_tag)? + start_tag.len();
    let e = xml[s..].find(end_tag)? + s;
    let raw = xml[s..e].trim();
    if raw.is_empty() || raw.starts_with("ms-resource:") { None } else { Some(raw.to_owned()) }
}

/// Refuse updating an app whose Wine prefix currently has live processes so files are never
/// swapped out from underneath a running program (`#504`).
pub(crate) fn ensure_prefix_not_running(pfx: &Path, display_name: &str) -> Result<(), String> {
    let wine_pfx = pfx.join("pfx");
    if crate::any_wine_process_in_prefix(&wine_pfx) {
        let label = display_name.trim();
        let who = if label.is_empty() { "the app" } else { label };
        return Err(format!("Close {who} to update it"));
    }
    Ok(())
}

/// Atomically unpack an MSIX/APPX (or `.msixbundle`/`.appxbundle`) into
/// `pfx/drive_c/Program Files/<app_id>` and return its primary `(display_name, executable)`.
///
/// Resolves the primary executable from `AppxManifest.xml` (or the best candidate if the package
/// names none). Unpacks and validates into a sibling staging directory first, checks that no Wine
/// process is running in the prefix, and atomically swaps via `renameat2(RENAME_EXCHANGE)` so
/// there is no gap between old and new versions while user settings in `pfx/drive_c/users/` and
/// registry hives stay untouched.
pub(crate) fn install_local_msix_into_prefix(
    source_path: &Path,
    pfx: &Path,
    app_id: &str,
    fallback_name: &str,
) -> Result<DiscoveredShortcut, String> {
    let prog_files = pfx.join("pfx/drive_c/Program Files");
    fs::create_dir_all(&prog_files).map_err(|err| format!("create Program Files dir: {err}"))?;
    let safe_id = sanitize_app_id(app_id);
    let target_dir = prog_files.join(&safe_id);
    let staging_dir = prog_files.join(format!(".{safe_id}.neodesk-staging"));
    let legacy_backup_dir = prog_files.join(format!(".{safe_id}.neodesk-backup"));
    let _ = paths::remove_tree(&legacy_backup_dir);
    if target_dir.exists() {
        ensure_prefix_not_running(pfx, fallback_name)?;
    }
    let _ = paths::remove_tree(&staging_dir);
    fs::create_dir_all(&staging_dir).map_err(|err| format!("create package staging dir: {err}"))?;

    let unpack_res: Result<(String, PathBuf), String> = (|| {
        let is_bundle = source_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("msixbundle") || e.eq_ignore_ascii_case("appxbundle"));
        if is_bundle {
            let bundle_tmp = staging_dir.join(".neodesk-bundle-unpack");
            let _ = paths::remove_tree(&bundle_tmp);
            extract_archive_into(source_path, &bundle_tmp)?;
            let inner = find_first_with_ext(&bundle_tmp, "msix")
                .or_else(|| find_first_with_ext(&bundle_tmp, "appx"))
                .ok_or_else(|| {
                format!("bundle {} contained no compatible x64/x86 .msix or .appx package", source_path.display())
            })?;
            let res = extract_archive_into(&inner, &staging_dir);
            let _ = paths::remove_tree(&bundle_tmp);
            res?;
        } else {
            extract_archive_into(source_path, &staging_dir)?;
        }

        let staged_exe = find_appx_manifest_executable(&staging_dir)
            .or_else(|| {
                let mut exes = BTreeMap::new();
                walk_exes(&staging_dir, 0, 5, &mut exes);
                let found: Vec<_> = exes.into_keys().map(|path| DiscoveredCandidate::new(path, false, false)).collect();
                pick_primary_launch(&found, app_id, fallback_name, &[]).map(|primary| primary.executable)
            })
            .ok_or_else(|| format!("package {} contained no runnable Windows executable", source_path.display()))?;
        let rel_exe = staged_exe
            .strip_prefix(&staging_dir)
            .map(Path::to_path_buf)
            .map_err(|_| format!("invalid staged executable path {}", staged_exe.display()))?;
        let name = parse_appx_manifest_display_name(&staging_dir).unwrap_or_else(|| fallback_name.to_owned());
        Ok((name, rel_exe))
    })();

    let (name, rel_exe) = match unpack_res {
        Ok(ok) => ok,
        Err(err) => {
            let _ = paths::remove_tree(&staging_dir);
            return Err(err);
        }
    };

    if target_dir.exists() {
        if let Err(err) = ensure_prefix_not_running(pfx, &name) {
            let _ = paths::remove_tree(&staging_dir);
            return Err(err);
        }
        // Zero-gap atomic directory exchange: `target_dir` receives the new version and
        // `staging_dir` receives the old version in a single kernel operation.
        if let Err(err) = rustix::fs::renameat_with(
            rustix::fs::CWD,
            &staging_dir,
            rustix::fs::CWD,
            &target_dir,
            rustix::fs::RenameFlags::EXCHANGE,
        ) {
            let _ = paths::remove_tree(&staging_dir);
            return Err(format!("swap updated package dir: {err}"));
        }
        let _ = paths::remove_tree(&staging_dir);
    } else if let Err(err) = fs::rename(&staging_dir, &target_dir) {
        let _ = paths::remove_tree(&staging_dir);
        return Err(format!("activate package dir: {err}"));
    }

    let executable = target_dir.join(rel_exe);
    let working_dir = executable.parent().map(Path::to_path_buf);
    Ok(DiscoveredShortcut { name, executable, args: Vec::new(), working_dir })
}

/// The program that an unpacked `MSIX` package names as its app.
fn find_appx_manifest_executable(extract_dir: &Path) -> Option<PathBuf> {
    let manifest_path = find_relative_file_ci(extract_dir, "AppxManifest.xml")?;
    let xml = fs::read_to_string(&manifest_path).ok()?;
    let app = xml.match_indices("<Application").map(|(at, tag)| &xml[at + tag.len()..]);
    let app = app.into_iter().find(|rest| rest.starts_with(char::is_whitespace))?;
    let (_, value) = app[..app.find('>')?].split_once("Executable")?;
    let value = value.trim_start().strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (name, _) = value[1..].split_once(quote)?;
    find_relative_file_ci(extract_dir, name)
}

/// Install a `winget` package end-to-end into an isolated NeoDesk OS Windows prefix.
///
/// # Errors
/// Returns a descriptive error on catalog, network, checksum, or installation failure.
#[allow(clippy::too_many_lines)]
pub fn install_winget_package(
    dirs: &XdgDirs,
    query: &str,
    requested_version: Option<&str>,
    preferred_arch: Option<&str>,
    exact: bool,
    override_args: Option<&str>,
) -> Result<InstalledPackage, String> {
    let db_path = ensure_winget_index(dirs, false)?;
    let hit = resolve_winget_hit(&db_path, query, exact)?;
    let version = requested_version.unwrap_or(&hit.version).trim().to_owned();
    let (manifest_yaml, locale) = fetch_winget_manifest_and_locale(&hit.id, &version)?;
    let resolved = select_best_winget_installer(&manifest_yaml, preferred_arch)
        .ok_or_else(|| format!("no x86_64/x86 installer entry found for {} {}", hit.id, version))?;

    let display_name =
        locale.package_name.clone().or_else(|| manifest_yaml.package_name.clone()).unwrap_or_else(|| hit.name.clone());

    let app_id = package_app_id(PkgSource::Winget, &hit.id);
    let existing_pfx = prefix_dir(dirs, &app_id);
    let existed_before = existing_pfx.join("manifest.toml").is_file();
    if existed_before {
        ensure_prefix_not_running(&existing_pfx, &display_name)?;
    }
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &app_id)?);

    let default_fname = match resolved.installer_type {
        WingetInstallerType::Msi | WingetInstallerType::Wix => format!("{app_id}.msi"),
        WingetInstallerType::Zip => format!("{app_id}.zip"),
        WingetInstallerType::Msix => format!("{app_id}.msix"),
        _ => format!("{app_id}.exe"),
    };
    let dl_name = filename_from_url(&resolved.installer_url, &default_fname);
    let dl_path = work.0.join(&dl_name);

    out_line(&format!("Downloading {display_name} ({}) v{version}...", hit.id));
    curl_download_file(&resolved.installer_url, &dl_path)?;

    let mut checksum_verified = false;
    if !resolved.installer_sha256.is_empty() {
        let actual = compute_sha256_hex(&dl_path)?;
        if actual != resolved.installer_sha256 {
            return Err(format!(
                "SHA-256 mismatch for {}: expected {}, got {actual}",
                hit.id, resolved.installer_sha256
            ));
        }
        checksum_verified = true;
    }

    let existed_before = load_manifest(&prefix_dir(dirs, &app_id)).is_ok();
    let (pfx, app_manifest, env) = prepare_isolated_pkg_prefix(dirs, &app_id, &display_name, &[])?;
    let install_res = install_winget_payload(
        dirs,
        &hit.id,
        &display_name,
        &version,
        &resolved,
        &dl_path,
        &work.0,
        &pfx,
        app_manifest,
        &env,
        override_args,
        checksum_verified,
    );
    if install_res.is_err() {
        cleanup_failed_install_if_new(dirs, &app_id, existed_before);
    }
    install_res
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn install_winget_payload(
    dirs: &XdgDirs,
    pkg_id: &str,
    display_name: &str,
    version: &str,
    resolved: &ResolvedWingetInstaller,
    dl_path: &Path,
    work_dir: &Path,
    pfx: &Path,
    app_manifest: AppManifest,
    env: &HashMap<String, String>,
    override_args: Option<&str>,
    checksum_verified: bool,
) -> Result<InstalledPackage, String> {
    ensure_prefix_not_running(pfx, display_name)?;
    let before = BeforeInstall::look(pfx);
    let mut named_by_package: Option<PrimaryLaunch> = None;
    let mut explicit_candidates: Vec<DiscoveredCandidate> = Vec::new();
    let mut explicit_bins: Vec<(String, PathBuf)> = Vec::new();

    match resolved.installer_type {
        WingetInstallerType::Portable => {
            let target_dir = pfx.join("pfx/drive_c/Program Files").join(sanitize_app_id(pkg_id));
            fs::create_dir_all(&target_dir).map_err(|err| format!("create portable dir: {err}"))?;
            // Some upstream winget manifests declare `InstallerType: portable` while serving a
            // `.zip` archive (e.g. SumatraPDF). Detect ZIP payloads by extension or `PK\x03\x04`
            // magic bytes and extract them cleanly instead of copying the `.zip` as an executable.
            let is_zip_magic = fs::File::open(dl_path).is_ok_and(|mut f| {
                use std::io::Read as _;
                let mut hdr = [0_u8; 4];
                f.read_exact(&mut hdr).is_ok() && hdr == [0x50, 0x4b, 0x03, 0x04]
            });
            let is_zip_ext = dl_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if is_zip_magic || is_zip_ext {
                extract_archive_into(dl_path, &target_dir)?;
                let mut exes = BTreeMap::new();
                walk_exes(&target_dir, 0, 6, &mut exes);
                for p in exes.into_keys() {
                    explicit_candidates.push(DiscoveredCandidate::new(p, false, true));
                }
            } else {
                let bin_name = resolved.commands.first().map_or_else(
                    || dl_path.file_name().and_then(|n| n.to_str()).unwrap_or("app.exe").to_owned(),
                    |c| {
                        if Path::new(c).extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                            c.clone()
                        } else {
                            format!("{c}.exe")
                        }
                    },
                );
                let dest = target_dir.join(&bin_name);
                fs::copy(dl_path, &dest).map_err(|err| format!("copy portable exe: {err}"))?;
                explicit_candidates.push(DiscoveredCandidate::new(dest.clone(), false, true));
                for cmd in &resolved.commands {
                    explicit_bins.push((cmd.clone(), dest.clone()));
                }
            }
        }
        WingetInstallerType::Zip => {
            let nested_is_installer =
                resolved.nested_installer_type.as_ref().is_some_and(WingetInstallerType::is_installer);
            if nested_is_installer {
                let unpack = work_dir.join("zip-installer");
                extract_archive_into(dl_path, &unpack)?;
                let nested_path = resolved
                    .nested_files
                    .iter()
                    .find_map(|nf| find_relative_file_ci(&unpack, &nf.relative_file_path))
                    .or_else(|| {
                        let mut exes = BTreeMap::new();
                        walk_exes(&unpack, 0, 5, &mut exes);
                        exes.into_keys().next()
                    })
                    .or_else(|| find_first_with_ext(&unpack, "msi"))
                    .ok_or_else(|| format!("zip archive for {pkg_id} contained no nested installer"))?;
                let nested_kind = resolved.nested_installer_type.as_ref().unwrap_or(&WingetInstallerType::Exe);
                let switches = build_winget_switches(resolved, nested_kind, override_args);
                let _ = run_silent_installer_in_prefix(pfx, env, &nested_path, nested_kind, &switches, &[])?;
            } else {
                let target_dir = pfx.join("pfx/drive_c/Program Files").join(sanitize_app_id(pkg_id));
                extract_archive_into(dl_path, &target_dir)?;
                for nf in &resolved.nested_files {
                    if let Some(found) = find_relative_file_ci(&target_dir, &nf.relative_file_path) {
                        explicit_candidates.push(DiscoveredCandidate::new(found.clone(), false, true));
                        if let Some(alias) = &nf.portable_command_alias {
                            explicit_bins.push((alias.clone(), found));
                        }
                    }
                }
                if explicit_candidates.is_empty() {
                    let mut exes = BTreeMap::new();
                    walk_exes(&target_dir, 0, 6, &mut exes);
                    for p in exes.into_keys() {
                        explicit_candidates.push(DiscoveredCandidate::new(p, false, false));
                    }
                }
            }
        }
        WingetInstallerType::Msix => {
            let shortcut = install_local_msix_into_prefix(dl_path, pfx, pkg_id, display_name)?;
            named_by_package =
                Some(PrimaryLaunch { executable: shortcut.executable.clone(), args: Vec::new(), working_dir: None });
            explicit_candidates.push(DiscoveredCandidate::new(shortcut.executable, false, true));
        }
        _ => {
            let is_inno = resolved.installer_type == WingetInstallerType::Inno
                || pe::inspect_path(dl_path)
                    .is_ok_and(|info| matches!(info.binary_kind, BinaryKind::Installer(InstallerFramework::InnoSetup)));
            let target_dir = pfx.join("pfx/drive_c/Program Files").join(sanitize_app_id(pkg_id));

            // Fast, 100% deterministic Inno Setup extraction path (`innoextract` < 50 ms) with
            // automatic fallback to live silent Wine execution when encrypted/custom.
            let inno_done = is_inno && try_extract_inno_setup(dl_path, &target_dir);
            if !inno_done {
                let is_msi = matches!(resolved.installer_type, WingetInstallerType::Msi | WingetInstallerType::Wix)
                    || dl_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));
                let switches = build_winget_switches(resolved, &resolved.installer_type, override_args);
                let first_res =
                    run_silent_installer_in_prefix(pfx, env, dl_path, &resolved.installer_type, &switches, &[]);
                if is_msi {
                    let _ = first_res?;
                } else {
                    let after_check = snapshot_prefix_exes(pfx);
                    let installed_any = after_check.keys().any(|p| !before.exes.contains_key(p));
                    if !installed_any {
                        // Fallback 1: self-extracting archive (7-Zip / WinRAR / NSIS / electron-builder) via `7z x`.
                        if extract_archive_into(dl_path, &target_dir).is_ok() {
                            extract_nsis_electron_builder_payload(&target_dir);
                            let mut exes = BTreeMap::new();
                            walk_exes(&target_dir, 0, 5, &mut exes);
                            for p in exes.into_keys() {
                                explicit_candidates.push(DiscoveredCandidate::new(p, false, false));
                            }
                            if explicit_candidates.is_empty() {
                                let _ = first_res?;
                            }
                        } else if first_res.is_err() && switches != vec!["/S"] {
                            run_silent_installer_in_prefix(
                                pfx,
                                env,
                                dl_path,
                                &WingetInstallerType::Nullsoft,
                                &["/S".to_owned()],
                                &[],
                            )
                            .map(|_| ())
                            .or(first_res.map(|_| ()))?;
                        } else {
                            let _ = first_res?;
                        }
                    } else if let Err(why) = first_res {
                        err_line(&format!("{display_name} is there, but its installer reported an error: {why}"));
                    }
                }
            }
        }
    }

    let mut candidates = explicit_candidates;
    candidates.extend(before.arrived(pfx));
    if candidates.is_empty() {
        candidates.extend(BeforeInstall::existing_fallback(pfx));
    }

    let primary = named_by_package
        .or_else(|| pick_primary_launch(&candidates, pkg_id, display_name, &resolved.commands))
        .ok_or_else(|| format!("installer for {pkg_id} completed but no Windows executable was found"))?;
    let primary_exe = primary.executable;
    let mut app_manifest = app_manifest;
    app_manifest.args = primary.args;
    app_manifest.working_dir = primary.working_dir;

    resolve_declared_command_bins(
        &candidates,
        pkg_id,
        display_name,
        &resolved.commands,
        &primary_exe,
        &mut explicit_bins,
    );
    append_console_cli_bins(&candidates, pkg_id, &primary_exe, &mut explicit_bins);
    append_sibling_cmd_bins(&primary_exe, &mut explicit_bins);

    finalize_pkg_registration(
        dirs,
        PkgSource::Winget,
        pkg_id,
        display_name,
        version,
        resolved.installer_type.as_str(),
        pfx,
        app_manifest,
        &primary_exe,
        &explicit_bins,
        checksum_verified,
        Some(resolved.installer_url.clone()),
    )
}

/// Returns `true` when an archive filename unambiguously targets an incompatible CPU architecture
/// (e.g. `Install Blackmagic RAW 6.1 ARM.msi` or `app_arm64.msix` on an `x86_64` host).
fn is_incompatible_arch_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).collect();
    if cfg!(target_arch = "x86_64") {
        tokens.iter().any(|t| matches!(*t, "arm" | "arm64" | "aarch64"))
    } else {
        cfg!(target_arch = "aarch64")
            && tokens.iter().any(|t| matches!(*t, "x64" | "x86" | "amd64" | "win32" | "win64" | "i386" | "i686"))
    }
}

fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(p);
        } else if p.is_dir() {
            collect_files_with_ext(&p, ext, out);
        }
    }
}

fn find_first_with_ext(dir: &Path, ext: &str) -> Option<PathBuf> {
    let mut hits = Vec::new();
    collect_files_with_ext(dir, ext, &mut hits);
    hits.sort();
    // Prefer host-compatible x64/x86 candidates and skip explicit ARM/ARM64 installers on x86_64.
    let compatible: Vec<PathBuf> = hits
        .iter()
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_none_or(|name| !is_incompatible_arch_filename(name)))
        .cloned()
        .collect();
    if let Some(preferred) = compatible.iter().find(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
            let l = name.to_ascii_lowercase();
            l.contains("x64") || l.contains("amd64") || l.contains("x86_64") || l.contains("win64")
        })
    }) {
        return Some(preferred.clone());
    }
    compatible.into_iter().next().or_else(|| hits.into_iter().next())
}

fn build_winget_switches(
    resolved: &ResolvedWingetInstaller,
    inst_type: &WingetInstallerType,
    override_args: Option<&str>,
) -> Vec<String> {
    if let Some(ovr) = override_args
        && !ovr.trim().is_empty()
    {
        return split_windows_args(ovr);
    }
    let mut out = if let Some(silent) = resolved.switches.silent.as_deref() {
        split_windows_args(silent)
    } else if let Some(swp) = resolved.switches.silent_with_progress.as_deref() {
        split_windows_args(swp)
    } else {
        default_silent_switches(inst_type)
    };
    if let Some(custom) = resolved.switches.custom.as_deref() {
        out.extend(split_windows_args(custom));
    }
    out
}

fn resolve_choco_helper_module() -> Result<PathBuf, String> {
    if let Some(override_path) = std::env::var_os("NEODESK_CHOCO_HELPERS") {
        let p = PathBuf::from(override_path);
        if p.is_file() {
            return Ok(p);
        }
    }
    let system = Path::new(SYSTEM_CHOCO_HELPERS);
    if system.is_file() {
        return Ok(system.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        let dev = cwd.join("data/os/powershell/neodesk-choco-helpers.psm1");
        if dev.is_file() {
            return Ok(dev);
        }
    }
    if let Some(in_crate) = std::env::var_os("CARGO_MANIFEST_DIR") {
        let dev = Path::new(&in_crate).join("../../data/os/powershell/neodesk-choco-helpers.psm1");
        if dev.is_file() {
            return Ok(dev);
        }
    }
    Err(format!("Chocolatey PowerShell helper module not found at {SYSTEM_CHOCO_HELPERS}"))
}

/// Query Chocolatey Community Repository `OData` v2 API for matching packages.
///
/// # Errors
/// Returns an error if the network fetch fails.
pub fn search_choco_packages(query: &str, exact: bool, limit: usize) -> Result<Vec<ChocoPackageInfo>, String> {
    let q = query.trim();
    let top = limit.clamp(1, 100);
    let url = if exact {
        let escaped = q.replace('\'', "''");
        format!(
            "{CHOCO_API_BASE_URL}/Packages()?$filter=tolower(Id)%20eq%20'{}'%20and%20IsLatestVersion&$top={top}",
            url_encode_query(&escaped.to_ascii_lowercase())
        )
    } else if q.is_empty() {
        format!("{CHOCO_API_BASE_URL}/Packages()?$filter=IsLatestVersion&$orderby=DownloadCount%20desc&$top={top}")
    } else {
        let escaped = q.replace('\'', "''");
        format!(
            "{CHOCO_API_BASE_URL}/Search()?$filter=IsLatestVersion&searchTerm='{}'&targetFramework=''&includePrerelease=false&$orderby=DownloadCount%20desc&$top={top}",
            url_encode_query(&escaped)
        )
    };
    let xml = curl_fetch_text(&url, Some("application/atom+xml, application/xml"))?;
    Ok(parse_choco_atom_feed(&xml))
}

fn find_file_ci_recursive(dir: &Path, target_name: &str, depth: usize) -> Option<PathBuf> {
    if depth > 4 || !dir.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(target_name)) {
            return Some(p);
        }
        if p.is_dir()
            && let Some(hit) = find_file_ci_recursive(&p, target_name, depth + 1)
        {
            return Some(hit);
        }
    }
    None
}

fn find_nuspec_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nuspec")) {
            return Some(p);
        }
    }
    None
}

/// The programs that a package brought, and how.
#[derive(Default)]
struct Brought {
    candidates: Vec<DiscoveredCandidate>,
    explicit_bins: Vec<(String, PathBuf)>,
    installer_type: String,
}

struct ChocoExecState {
    before: BeforeInstall,
    /// By the packages that the chosen one needs: this is the app, if the chosen one has no program of its own.
    by_needed: Brought,
    brought: Brought,
    checksum_verified: bool,
    source_url: Option<String>,
    runtime_verbs: Vec<String>,
}

impl ChocoExecState {
    fn new(pfx: &Path) -> Self {
        Self {
            before: BeforeInstall::look(pfx),
            by_needed: Brought::default(),
            brought: Brought::default(),
            checksum_verified: false,
            source_url: None,
            runtime_verbs: Vec::new(),
        }
    }

    /// All that is there now came with packages that the next one needs.
    fn needed_are_installed(&mut self, pfx: &Path) {
        let Brought { candidates, explicit_bins, installer_type } = std::mem::take(&mut self.brought);
        self.by_needed.candidates.extend(candidates);
        self.by_needed.candidates.extend(self.before.arrived(pfx));
        self.by_needed.explicit_bins.extend(explicit_bins);
        self.by_needed.installer_type = installer_type;
        self.before = BeforeInstall::look(pfx);
    }
}

/// The version to install of a package that another one needs, if it can't be the newest: of `[2.1]` only that one
/// fits, and of `[2.1,3.0)` the lowest, as `NuGet` does.
fn needed_version(range: Option<&str>) -> Option<&str> {
    let range = range?.trim().strip_prefix('[')?;
    let (lowest, highest) = range.split_once(',').unwrap_or((range, "exact"));
    let is_open = highest.trim_matches([' ', ')', ']']).is_empty();
    Some(lowest.trim_matches([' ', ']'])).filter(|lowest| !lowest.is_empty() && !is_open)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn execute_choco_nupkg_recursive(
    dirs: &XdgDirs,
    pkg_id: &str,
    version: Option<&str>,
    params: &str,
    pfx: &Path,
    env: &HashMap<String, String>,
    work_root: &Path,
    visited: &mut HashSet<String>,
    depth: usize,
    state: &mut ChocoExecState,
) -> Result<ChocoPackageInfo, String> {
    if depth > 3 {
        return Err(format!("Chocolatey dependency recursion limit exceeded at '{pkg_id}'"));
    }
    let key = pkg_id.to_ascii_lowercase();
    if !visited.insert(key) {
        return Ok(ChocoPackageInfo { id: pkg_id.to_owned(), ..ChocoPackageInfo::default() });
    }

    let nupkg_url = match version.filter(|v| !v.trim().is_empty()) {
        Some(v) => format!("{CHOCO_API_BASE_URL}/package/{}/{}", url_encode_query(pkg_id), url_encode_query(v)),
        None => format!("{CHOCO_API_BASE_URL}/package/{}", url_encode_query(pkg_id)),
    };
    let step_dir = work_root.join(format!("pkg-{depth}-{}", sanitize_app_id(pkg_id)));
    fs::create_dir_all(&step_dir).map_err(|err| format!("create {}: {err}", step_dir.display()))?;
    let nupkg_file = step_dir.join(format!("{}.nupkg", sanitize_app_id(pkg_id)));
    let unpack_dir = step_dir.join("unpacked");

    out_line(&format!("Downloading Chocolatey package '{pkg_id}'..."));
    curl_download_file(&nupkg_url, &nupkg_file)?;
    extract_archive_into(&nupkg_file, &unpack_dir)?;

    let nuspec_path = find_nuspec_in_dir(&unpack_dir)
        .ok_or_else(|| format!("Chocolatey package '{pkg_id}' missing .nuspec manifest"))?;
    let nuspec_xml = fs::read_to_string(&nuspec_path).map_err(|err| format!("read nuspec: {err}"))?;
    let info = parse_nuspec(&nuspec_xml)?;
    if state.source_url.is_none() {
        state.source_url = Some(nupkg_url);
    }

    // Collect runtime verbs from declared Chocolatey runtime dependencies (e.g. vcredist140, dotnet48).
    for dep in &info.dependencies {
        if let Some(verb) = choco_dep_to_runtime_verb(&dep.id)
            && !state.runtime_verbs.iter().any(|v| v == verb)
        {
            state.runtime_verbs.push(verb.to_owned());
        }
    }
    if !state.runtime_verbs.is_empty() {
        provision::apply_runtime_components(dirs, pfx, &state.runtime_verbs, env, &mut |_| {});
    }

    let install_ps1 = find_file_ci_recursive(&unpack_dir, "chocolateyInstall.ps1", 0);
    let tools_dir = find_subdir_ci(&unpack_dir, "tools");
    let mut embedded_exes = BTreeMap::new();
    if let Some(ref td) = tools_dir {
        walk_exes(td, 0, 4, &mut embedded_exes);
    }
    let embedded_msi = tools_dir.as_ref().and_then(|td| find_first_with_ext(td, "msi"));

    // The packages that this one needs come first, as with Chocolatey. Many packages have nothing but these (`7zip` ->
    // `7zip.install`), some with a script in which everything is commented out (`notepadplusplus`, `autohotkey`).
    let is_meta = install_ps1.is_none() && embedded_exes.is_empty() && embedded_msi.is_none();
    let mut needed: Vec<&ChocoDependency> =
        info.dependencies.iter().filter(|needed| !is_ignorable_choco_dep(&needed.id)).collect();
    if is_meta && needed.is_empty() {
        return Err(format!("Chocolatey meta-package '{pkg_id}' has no installable script or payload"));
    }
    if !needed.is_empty() {
        // Prioritize `<pkg>.install` or `<pkg>.portable` first.
        needed.sort_by_key(|needed| {
            let low = needed.id.to_ascii_lowercase();
            let base = pkg_id.to_ascii_lowercase();
            if low == format!("{base}.portable") {
                0
            } else if low == format!("{base}.install") {
                1
            } else {
                2
            }
        });
        for dependency in needed {
            let _ = execute_choco_nupkg_recursive(
                dirs,
                &dependency.id,
                needed_version(dependency.version_range.as_deref()),
                params,
                pfx,
                env,
                work_root,
                visited,
                depth + 1,
                state,
            )?;
        }
        if is_meta {
            return Ok(info);
        }
        state.needed_are_installed(pfx);
    }

    // Stage extracted package tools folder inside prefix so portable packages that unpack into
    // `$PSScriptRoot` (or embed `.exe`s directly in `tools/`) persist after temp cleanup!
    let persistent_pkg_dir = pfx.join("pfx/drive_c/tools").join(sanitize_app_id(&info.id));
    fs::create_dir_all(&persistent_pkg_dir).map_err(|err| format!("create tools dir: {err}"))?;
    copy_dir_recursive(&unpack_dir, &persistent_pkg_dir)?;

    let staged_ps1 = find_file_ci_recursive(&persistent_pkg_dir, "chocolateyInstall.ps1", 0);
    let staged_tools = find_subdir_ci(&persistent_pkg_dir, "tools");

    let ran_ps1 = staged_ps1.is_some();
    if let Some(ps1_path) = staged_ps1 {
        let helper_psm1 = resolve_choco_helper_module()?;
        let plan_path = step_dir.join("plan.json");
        let ps_tmp = step_dir.join("ps-temp");
        // A script doesn't know where it is started, and may delete "setup.exe" there when it means another one.
        let started_in = step_dir.join("started-in");
        for folder in [&ps_tmp, &started_in] {
            fs::create_dir_all(folder).map_err(|err| format!("create {}: {err}", folder.display()))?;
        }
        let drive_c = pfx.join("pfx/drive_c");
        let tools_root = drive_c.join("tools");
        let _ = fs::create_dir_all(&tools_root);

        let escape_ps = |s: &str| s.replace('\'', "''");
        let ps_command = format!(
            "$packageName = $env:packageName; $packageVersion = $env:packageVersion; $packageFolder = $env:packageFolder; Import-Module '{}' -DisableNameChecking -Force -ErrorAction Stop; & '{}'; $succeeded = $?; Sync-NeoDeskRegistry; if ($env:ChocolateyExitCode) {{ exit [int]$env:ChocolateyExitCode }}; if (-not $succeeded) {{ exit 1 }}",
            escape_ps(&helper_psm1.to_string_lossy()),
            escape_ps(&ps1_path.to_string_lossy()),
        );

        let mut ps_env = installer_wine_env(env);
        let _ephemeral_display = EphemeralHeadlessDisplay::start_if_needed(&mut ps_env);
        let user = drive_c.join("users").join(std::env::var("USER").unwrap_or_else(|_| "user".to_owned()));
        // Files, because a script that writes more than a pipe holds would wait for somebody to read it.
        let (output_path, errors_path) = (step_dir.join("script.out"), step_dir.join("script.err"));
        let file = |path: &Path| fs::File::create(path).map_err(|err| format!("create {}: {err}", path.display()));
        let (output, errors) = (file(&output_path)?, file(&errors_path)?);
        let mut child = Command::new("/usr/bin/pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_command])
            .current_dir(&started_in)
            .env("NEODESK_CHOCO_PLAN_OUT", &plan_path)
            .env("NEODESK_DRIVE_C", &drive_c)
            .env("NEODESK_WINEPREFIX", pfx.join("pfx"))
            .env("WAYLAND_DISPLAY", ps_env.get("WAYLAND_DISPLAY").map_or("", String::as_str))
            .env("ChocolateyInstall", &tools_root)
            .env("chocolateyInstall", &tools_root)
            .env("ChocolateyToolsLocation", &tools_root)
            .env("chocolateyToolsLocation", &tools_root)
            .env("chocolateyPackageFolder", &persistent_pkg_dir)
            .env("ChocolateyPackageFolder", &persistent_pkg_dir)
            .env("packageName", &info.id)
            .env("packageVersion", &info.version)
            .env("packageFolder", &persistent_pkg_dir)
            .env("chocolateyPackageName", &info.id)
            .env("ChocolateyPackageName", &info.id)
            .env("chocolateyPackageVersion", &info.version)
            .env("ChocolateyPackageVersion", &info.version)
            .env("chocolateyPackageParameters", params)
            .env("ChocolateyPackageParameters", params)
            .env("TEMP", &ps_tmp)
            .env("TMP", &ps_tmp)
            .env("ProgramFiles", drive_c.join("Program Files"))
            .env("ProgramFiles(x86)", drive_c.join("Program Files (x86)"))
            .env("ProgramData", drive_c.join("ProgramData"))
            .env("ALLUSERSPROFILE", drive_c.join("ProgramData"))
            .env("PUBLIC", drive_c.join("users/Public"))
            .env("SystemRoot", drive_c.join("windows"))
            .env("WINDIR", drive_c.join("windows"))
            .env("LOCALAPPDATA", user.join("AppData/Local"))
            .env("APPDATA", user.join("AppData/Roaming"))
            .env("USERPROFILE", &user)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .map_err(|err| format!("launch pwsh for {}: {err}", info.id))?;

        let ended = wait_while_it_works(&mut child, &pfx.join("pfx"), INSTALLER_IDLE, ACTIVITY_INTERVAL);
        if ended.is_err() {
            stop_prefix_wineserver(pfx);
        }
        let ps_rc = ended?;
        let plan: ChocoPlan = if plan_path.is_file() {
            fs::read_to_string(&plan_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        } else {
            ChocoPlan::default()
        };

        let told = |path: &Path| {
            fs::read(path).map_or_else(|_| String::new(), |text| String::from_utf8_lossy(&text).trim().to_owned())
        };
        let errors = told(&errors_path);
        if !is_valid_installer_exit_code(ps_rc, &CHOCO_SCRIPT_CODES) {
            let detail = if errors.is_empty() { told(&output_path) } else { errors };
            return Err(format!(
                "chocolateyInstall.ps1 failed for {} (exit {ps_rc}): {}",
                info.id,
                detail.lines().take(8).collect::<Vec<_>>().join(" | ")
            ));
        }
        if !errors.is_empty() {
            err_line(&format!("The script of {} went on after an error:\n{errors}", info.id)); // as with Chocolatey
        }

        for action in &plan.actions {
            if action.checksum_verified {
                state.checksum_verified = true;
            }
            if let Some(ref u) = action.url {
                state.source_url = Some(u.clone());
            }
            match action.kind.as_str() {
                "installed_inline" => {
                    let ft = action.file_type.as_deref().unwrap_or("exe");
                    let kind = WingetInstallerType::parse(ft);
                    kind.as_str().clone_into(&mut state.brought.installer_type);
                    stop_prefix_wineserver(pfx);
                }
                "install_package" | "install_local" | "process" => {
                    if let Some(ref fp) = action.file_path {
                        let installer = Path::new(fp);
                        if installer.is_file() {
                            let ft = action.file_type.as_deref().unwrap_or("exe");
                            let kind = WingetInstallerType::parse(ft);
                            kind.as_str().clone_into(&mut state.brought.installer_type);
                            let switches = action.silent_args.as_deref().map_or_else(Vec::new, split_windows_args);
                            let _ = run_silent_installer_in_prefix(
                                pfx,
                                env,
                                installer,
                                &kind,
                                &switches,
                                &action.valid_exit_codes,
                            )?;
                        }
                    }
                }
                "zip_extracted" => {
                    if state.brought.installer_type.is_empty() {
                        "zip".clone_into(&mut state.brought.installer_type);
                    }
                    if let Some(ref dst) = action.destination {
                        let mut exes = BTreeMap::new();
                        walk_exes(Path::new(dst), 0, 5, &mut exes);
                        for p in exes.into_keys() {
                            state.brought.candidates.push(DiscoveredCandidate::new(p, false, false));
                        }
                    }
                }
                "bin_file" => {
                    if let Some(ref fp) = action.file_path {
                        let p = PathBuf::from(fp);
                        if p.is_file() {
                            let name = action
                                .name
                                .clone()
                                .filter(|s| !s.is_empty())
                                .or_else(|| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
                                .unwrap_or_else(|| info.id.clone());
                            state.brought.explicit_bins.push((name, p.clone()));
                            state.brought.candidates.push(DiscoveredCandidate::new(p, false, true));
                        }
                    }
                }
                "shortcut" => {
                    if let Some(ref fp) = action.file_path {
                        let p = PathBuf::from(fp);
                        if p.is_file() {
                            let shortcut_args = action.silent_args.as_deref().map_or_else(Vec::new, split_windows_args);
                            let shortcut_working_dir =
                                action.destination.as_deref().map(PathBuf::from).filter(|d| d.is_dir());
                            state.brought.candidates.push(DiscoveredCandidate {
                                path: p,
                                from_shortcut: true,
                                from_explicit: true,
                                shortcut_name: action.name.clone().filter(|s| !s.is_empty()),
                                shortcut_args,
                                shortcut_working_dir,
                            });
                        }
                    }
                }
                "web_file" => {
                    if let Some(ref fp) = action.file_path {
                        let p = PathBuf::from(fp);
                        if p.is_file()
                            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                            && p.starts_with(pfx)
                        {
                            if state.brought.installer_type.is_empty() {
                                "portable".clone_into(&mut state.brought.installer_type);
                            }
                            state.brought.candidates.push(DiscoveredCandidate::new(p, false, true));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Also include any embedded `.exe` binaries shipped directly inside the `.nupkg`'s `tools/` folder!
    if let Some(ref td) = staged_tools {
        let mut exes = BTreeMap::new();
        walk_exes(td, 0, 4, &mut exes);
        let single_exe = exes.len() == 1;
        for p in exes.into_keys() {
            if is_ignored_by_choco(&p) {
                continue;
            }
            if ran_ps1 && pe::inspect_path(&p).is_ok_and(|pi| matches!(pi.binary_kind, BinaryKind::Installer(_))) {
                continue;
            }
            if state.brought.installer_type.is_empty() {
                "portable".clone_into(&mut state.brought.installer_type);
            }
            // If an exe has no `.gui` sidecar and is a console tool, register as CLI shim.
            let mut gui_sidecar = p.as_os_str().to_os_string();
            gui_sidecar.push(".gui");
            let is_gui_sidecar = PathBuf::from(gui_sidecar).is_file();
            if !is_gui_sidecar
                && pe::inspect_path(&p).is_ok_and(|pi| pi.subsystem == Subsystem::Console)
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            {
                state.brought.explicit_bins.push((stem.to_owned(), p.clone()));
            }
            state.brought.candidates.push(DiscoveredCandidate::new(p, false, single_exe));
        }
    }

    // Remove the temporary `.ps1` installers or embedded `.msi` setup archives if they aren't needed,
    // keeping portable binaries intact in `drive_c/tools/<pkg>`.
    Ok(info)
}

fn find_subdir_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

/// Install a Chocolatey package end-to-end into an isolated NeoDesk OS Windows prefix.
///
/// # Errors
/// Returns a descriptive error if fetching, PowerShell script execution, or installation fails.
pub fn install_choco_package(
    dirs: &XdgDirs,
    pkg_id: &str,
    version: Option<&str>,
    params: &str,
) -> Result<InstalledPackage, String> {
    let clean_id = pkg_id.trim();
    if clean_id.is_empty() {
        return Err("package ID cannot be empty".to_owned());
    }
    let app_id = package_app_id(PkgSource::Choco, clean_id);
    let existed_before = load_manifest(&prefix_dir(dirs, &app_id)).is_ok();
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &app_id)?);

    let (pfx, app_manifest, env) = prepare_isolated_pkg_prefix(dirs, &app_id, clean_id, &[])?;
    let mut visited = HashSet::new();
    let mut state = ChocoExecState::new(&pfx);

    let exec_res = execute_choco_nupkg_recursive(
        dirs,
        clean_id,
        version,
        params,
        &pfx,
        &env,
        &work.0,
        &mut visited,
        0,
        &mut state,
    );
    let info = match exec_res {
        Ok(i) => i,
        Err(err) => {
            cleanup_failed_install_if_new(dirs, &app_id, existed_before);
            return Err(err);
        }
    };

    state.brought.candidates.extend(state.before.arrived(&pfx));
    if state.brought.candidates.is_empty() {
        state.brought = std::mem::take(&mut state.by_needed);
    }
    if state.brought.candidates.is_empty() {
        state.brought.candidates.extend(BeforeInstall::existing_fallback(&pfx));
    }

    let cmd_names: Vec<String> = state.brought.explicit_bins.iter().map(|(c, _)| c.clone()).collect();
    let display_name = if info.title.is_empty() { info.id.clone() } else { info.title.clone() };
    let Some(primary) = pick_primary_launch(&state.brought.candidates, &info.id, &display_name, &cmd_names) else {
        cleanup_failed_install_if_new(dirs, &app_id, existed_before);
        return Err(format!("Chocolatey package '{}' completed but no Windows executable was found", info.id));
    };
    let primary_exe = primary.executable;
    let mut app_manifest = app_manifest;
    app_manifest.args = primary.args;
    app_manifest.working_dir = primary.working_dir;
    append_console_cli_bins(&state.brought.candidates, &info.id, &primary_exe, &mut state.brought.explicit_bins);
    append_sibling_cmd_bins(&primary_exe, &mut state.brought.explicit_bins);

    let inst_type =
        if state.brought.installer_type.is_empty() { "portable" } else { state.brought.installer_type.as_str() };
    let res = finalize_pkg_registration(
        dirs,
        PkgSource::Choco,
        &info.id,
        &display_name,
        &info.version,
        inst_type,
        &pfx,
        app_manifest,
        &primary_exe,
        &state.brought.explicit_bins,
        state.checksum_verified,
        state.source_url,
    );
    if res.is_err() {
        cleanup_failed_install_if_new(dirs, &app_id, existed_before);
    }
    res
}

/// Atomically uninstall a managed `winget` or `choco` package, removing its isolated prefix,
/// `.desktop` file, extracted icon, CLI shims, and `packages.toml` record.
///
/// # Errors
/// Returns an error if the package is not installed or removal fails.
pub fn uninstall_managed_package(dirs: &XdgDirs, source: PkgSource, query: &str) -> Result<InstalledPackage, String> {
    let ledger_path = package_ledger_path(dirs);
    let ledger = PackageLedger::load(&ledger_path)?;
    let target = ledger
        .find(source, query)
        .cloned()
        .ok_or_else(|| format!("no installed {} package matching '{query}'", source.as_str()))?;
    uninstall_installed_app(dirs, &target.app_id)?;
    Ok(target)
}

fn truncate_col(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        s.to_owned()
    } else if max > 1 {
        let mut out: String = chars[..max - 1].iter().collect();
        out.push('…');
        out
    } else {
        chars[..max].iter().collect()
    }
}

/// Native `winget` CLI entrypoint (`/usr/bin/winget` or `neodesk-compat --winget`).
#[allow(clippy::too_many_lines)]
pub fn run_winget_cli(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.first().copied() {
        None | Some("-h" | "--help" | "help") => {
            out_line(&format!("NeoDesk Windows Package Manager (winget) {WINGET_VERSION}"));
            out_line("Usage: winget <command> [options]");
            out_line("");
            out_line("Commands:");
            out_line("  search <query>     Search the official Microsoft winget catalog");
            out_line("  show <id>          Show manifest metadata for a package");
            out_line("  install <id>       Download, verify, and install a Windows app");
            out_line("  list [query]       List installed winget packages");
            out_line("  upgrade [id|--all] Upgrade installed winget packages");
            out_line("  uninstall <id>     Atomically remove an installed winget package");
            out_line("  source list|update Inspect or refresh the local winget catalog");
            out_line("  --version | --info Print version or environment diagnostics");
            ExitCode::SUCCESS
        }
        Some("-v" | "--version") => {
            out_line(WINGET_VERSION);
            ExitCode::SUCCESS
        }
        Some("--info") => {
            out_line(&format!("Windows Package Manager {WINGET_VERSION}"));
            out_line("OS: NeoDesk OS (x86_64 Native)");
            out_line("Architecture: X64");
            out_line(&format!("Catalog: {}", winget_index_path(dirs).display()));
            out_line(&format!("Ledger:  {}", package_ledger_path(dirs).display()));
            out_line(&format!("Shims:   {}", compat_bin_dir(dirs).display()));
            ExitCode::SUCCESS
        }
        Some("source") => {
            if words.get(1).copied() == Some("update") {
                match ensure_winget_index(dirs, true) {
                    Ok(p) => {
                        out_line(&format!("Updated winget source catalog: {}", p.display()));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("winget: {err}"));
                        ExitCode::FAILURE
                    }
                }
            } else {
                out_line("Name    Argument                                          Explicit");
                out_line("------------------------------------------------------------------");
                out_line(&format!("winget  {WINGET_SOURCE_MSIX_URL}  false"));
                ExitCode::SUCCESS
            }
        }
        Some("search" | "find") => run_winget_search(dirs, &args[1..]),
        Some("show") => run_winget_show(dirs, &args[1..]),
        Some("install" | "add") => run_winget_install(dirs, &args[1..]),
        Some("list" | "ls") => run_winget_list(dirs, &args[1..]),
        Some("upgrade" | "update") => run_winget_upgrade(dirs, &args[1..]),
        Some("uninstall" | "remove" | "rm") => run_winget_uninstall(dirs, &args[1..]),
        Some(other) => {
            err_line(&format!("winget: unrecognized command '{other}' (run `winget --help`)"));
            ExitCode::FAILURE
        }
    }
}

fn run_winget_search(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut query_parts = Vec::new();
    let mut limit: usize = 25;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-n" | "--count" if i + 1 < args.len() => {
                limit = args[i + 1].parse().unwrap_or(25);
                i += 2;
            }
            "--id" | "--name" | "--moniker" | "--tag" | "-q" | "--query" if i + 1 < args.len() => {
                query_parts.push(args[i + 1].clone());
                i += 2;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                query_parts.push(pos.to_owned());
                i += 1;
            }
        }
    }
    let query = query_parts.join(" ");
    let db_path = match ensure_winget_index(dirs, false) {
        Ok(p) => p,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let hits = match search_winget_catalog(&db_path, &query, limit) {
        Ok(h) => h,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    if json_out {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|h| {
                serde_json::json!({
                    "id": h.id,
                    "name": h.name,
                    "version": h.version,
                    "moniker": h.moniker,
                    "source": "winget",
                })
            })
            .collect();
        if let Ok(text) = serde_json::to_string_pretty(&rows) {
            out_line(&text);
        }
        return ExitCode::SUCCESS;
    }
    if hits.is_empty() {
        out_line("No package found matching input criteria.");
        return ExitCode::FAILURE;
    }
    out_line(&format!("{:<34} {:<36} {:<16} Source", "Name", "Id", "Version"));
    out_line(&"-".repeat(94));
    for h in hits {
        out_line(&format!(
            "{:<34} {:<36} {:<16} winget",
            truncate_col(&h.name, 33),
            truncate_col(&h.id, 35),
            truncate_col(&h.version, 15),
        ));
    }
    ExitCode::SUCCESS
}

fn run_winget_show(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut query = String::new();
    let mut version: Option<String> = None;
    let mut exact = false;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" | "-q" | "--query" | "--name" if i + 1 < args.len() => {
                query.clone_from(&args[i + 1]);
                i += 2;
            }
            "-v" | "--version" if i + 1 < args.len() => {
                version = Some(args[i + 1].clone());
                i += 2;
            }
            "-e" | "--exact" => {
                exact = true;
                i += 1;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                if query.is_empty() {
                    pos.clone_into(&mut query);
                }
                i += 1;
            }
        }
    }
    if query.is_empty() {
        err_line("winget show: missing package query or --id");
        return ExitCode::FAILURE;
    }
    let db_path = match ensure_winget_index(dirs, false) {
        Ok(p) => p,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let hit = match resolve_winget_hit(&db_path, &query, exact) {
        Ok(h) => h,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let ver = version.as_deref().unwrap_or(&hit.version);
    let (manifest, locale) = match fetch_winget_manifest_and_locale(&hit.id, ver) {
        Ok(pair) => pair,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let best = select_best_winget_installer(&manifest, None);
    if json_out {
        let payload = serde_json::json!({
            "id": hit.id,
            "name": locale.package_name.as_deref().unwrap_or(&hit.name),
            "version": ver,
            "publisher": locale.publisher,
            "description": locale.short_description,
            "license": locale.license,
            "homepage": locale.package_url,
            "installer": best,
        });
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            out_line(&text);
        }
        return ExitCode::SUCCESS;
    }
    out_line(&format!("Found {} [{}]", locale.package_name.as_deref().unwrap_or(&hit.name), hit.id));
    out_line(&format!("Version:     {ver}"));
    if let Some(pub_name) = &locale.publisher {
        out_line(&format!("Publisher:   {pub_name}"));
    }
    if let Some(desc) = &locale.short_description {
        out_line(&format!("Description: {desc}"));
    }
    if let Some(url) = &locale.package_url {
        out_line(&format!("Homepage:    {url}"));
    }
    if let Some(lic) = &locale.license {
        out_line(&format!("License:     {lic}"));
    }
    if let Some(inst) = best {
        out_line(&format!("Installer:   {} ({})", inst.installer_type.as_str(), inst.architecture));
        out_line(&format!("Download:    {}", inst.installer_url));
        out_line(&format!("SHA256:      {}", inst.installer_sha256));
    }
    ExitCode::SUCCESS
}

fn run_winget_install(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut query = String::new();
    let mut version: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut override_args: Option<String> = None;
    let mut exact = false;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" | "-q" | "--query" | "--name" | "--moniker" if i + 1 < args.len() => {
                query.clone_from(&args[i + 1]);
                i += 2;
            }
            "-v" | "--version" if i + 1 < args.len() => {
                version = Some(args[i + 1].clone());
                i += 2;
            }
            "-a" | "--architecture" if i + 1 < args.len() => {
                arch = Some(args[i + 1].clone());
                i += 2;
            }
            "--override" if i + 1 < args.len() => {
                override_args = Some(args[i + 1].clone());
                i += 2;
            }
            "-l" | "--location" | "-s" | "--source" | "--scope" | "--locale" if i + 1 < args.len() => {
                i += 2;
            }
            "-e" | "--exact" => {
                exact = true;
                i += 1;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                if query.is_empty() {
                    pos.clone_into(&mut query);
                }
                i += 1;
            }
        }
    }
    if query.is_empty() {
        err_line("winget install: missing package ID or query");
        return ExitCode::FAILURE;
    }
    match install_winget_package(dirs, &query, version.as_deref(), arch.as_deref(), exact, override_args.as_deref()) {
        Ok(pkg) => {
            if json_out {
                if let Ok(text) = serde_json::to_string_pretty(&pkg) {
                    out_line(&text);
                }
            } else {
                let win_path = format_windows_display_path(&pkg.executable);
                out_line(&format!(
                    "Successfully installed {} [{}] v{} -> {} ({}, sha256={})",
                    pkg.name,
                    pkg.id,
                    pkg.version,
                    win_path,
                    pkg.subsystem,
                    if pkg.checksum_verified { "verified" } else { "unverified" },
                ));
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            err_line(&format!("winget install failed: {err}"));
            ExitCode::FAILURE
        }
    }
}

fn run_winget_list(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut filter = String::new();
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" | "-q" | "--query" | "--name" if i + 1 < args.len() => {
                filter.clone_from(&args[i + 1]);
                i += 2;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                if filter.is_empty() {
                    pos.clone_into(&mut filter);
                }
                i += 1;
            }
        }
    }
    let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
        Ok(l) => l,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let q_low = filter.to_ascii_lowercase();
    let rows: Vec<&InstalledPackage> = ledger
        .list(Some(PkgSource::Winget))
        .into_iter()
        .filter(|p| {
            q_low.is_empty()
                || p.id.to_ascii_lowercase().contains(&q_low)
                || p.name.to_ascii_lowercase().contains(&q_low)
        })
        .collect();
    if json_out {
        if let Ok(text) = serde_json::to_string_pretty(&rows) {
            out_line(&text);
        }
        return ExitCode::SUCCESS;
    }
    out_line(&format!("{:<30} {:<34} {:<14} Type", "Name", "Id", "Version"));
    out_line(&"-".repeat(88));
    for p in rows {
        out_line(&format!(
            "{:<30} {:<34} {:<14} {}",
            truncate_col(&p.name, 29),
            truncate_col(&p.id, 33),
            truncate_col(&p.version, 13),
            p.installer_type
        ));
    }
    ExitCode::SUCCESS
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WingetUpgradeSource {
    WingetCatalog,
    MicrosoftStore(String),
}

fn classify_winget_upgrade_source(pkg_id: &str) -> WingetUpgradeSource {
    if let Some(pid) = crate::msstore::extract_msstore_product_id(pkg_id) {
        WingetUpgradeSource::MicrosoftStore(pid)
    } else {
        WingetUpgradeSource::WingetCatalog
    }
}

fn matches_winget_upgrade_target(pkg: &InstalledPackage, target: Option<&str>) -> bool {
    let Some(t) = target else { return true };
    if pkg.id.eq_ignore_ascii_case(t) || pkg.name.eq_ignore_ascii_case(t) {
        return true;
    }
    crate::msstore::extract_msstore_product_id(&pkg.id).is_some_and(|pid| pid.eq_ignore_ascii_case(t))
}

fn collect_winget_upgrade_candidates(
    dirs: &XdgDirs,
    ledger: &PackageLedger,
    target: Option<&str>,
) -> Vec<InstalledPackage> {
    let mut installed: Vec<InstalledPackage> = ledger
        .list(Some(PkgSource::Winget))
        .into_iter()
        .filter(|p| matches_winget_upgrade_target(p, target))
        .cloned()
        .collect();

    // Include any installed Microsoft Store prefix missing from the package ledger so `winget upgrade`
    // covers every Store app on the system (#504).
    let mut seen_store_pids: HashSet<String> =
        installed.iter().filter_map(|p| crate::msstore::extract_msstore_product_id(&p.id)).collect();
    for (pid, app_id, name, ver) in crate::msstore::list_installed_msstore_records(dirs) {
        if !seen_store_pids.insert(pid) {
            continue;
        }
        let synth = InstalledPackage {
            source: PkgSource::Winget,
            id: app_id.clone(),
            name,
            version: ver,
            app_id,
            executable: String::new(),
            subsystem: String::new(),
            installer_type: String::new(),
            installed_epoch: 0,
            checksum_verified: true,
            commands: Vec::new(),
            source_url: None,
        };
        if matches_winget_upgrade_target(&synth, target) {
            installed.push(synth);
        }
    }
    installed
}

fn print_winget_upgrade_list(
    pending: &[(InstalledPackage, String, WingetUpgradeSource)],
    had_lookup_err: bool,
) -> ExitCode {
    if pending.is_empty() {
        if had_lookup_err {
            err_line("Could not check all installed packages for upgrades.");
        } else {
            out_line("No installed winget or Microsoft Store packages have available upgrades.");
        }
    } else {
        out_line(&format!("{:<30} {:<34} {:<14} Available", "Name", "Id", "Version"));
        out_line(&"-".repeat(92));
        for (pkg, avail, _) in pending {
            out_line(&format!(
                "{:<30} {:<34} {:<14} {avail}",
                truncate_col(&pkg.name, 29),
                truncate_col(&pkg.id, 33),
                truncate_col(&pkg.version, 13),
            ));
        }
    }
    if had_lookup_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn run_winget_upgrade(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let upgrade_all = args.iter().any(|a| a == "--all" || a == "-r");
    let target = args.iter().find(|a| !a.starts_with('-')).map(String::as_str);
    let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
        Ok(l) => l,
        Err(err) => {
            err_line(&format!("winget: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let installed = collect_winget_upgrade_candidates(dirs, &ledger, target);
    if target.is_some() && installed.is_empty() {
        err_line("No installed package found matching input criteria.");
        return ExitCode::FAILURE;
    }

    let has_catalog_pkg =
        installed.iter().any(|p| matches!(classify_winget_upgrade_source(&p.id), WingetUpgradeSource::WingetCatalog));
    let db_path = if has_catalog_pkg {
        match ensure_winget_index(dirs, false) {
            Ok(p) => Some(p),
            Err(err) => {
                err_line(&format!("winget: {err}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let has_store_pkg = installed
        .iter()
        .any(|p| matches!(classify_winget_upgrade_source(&p.id), WingetUpgradeSource::MicrosoftStore(_)));
    let store_work = if has_store_pkg {
        match pkgmgr_temp_dir(dirs, "winget-msstore-upgrade") {
            Ok(p) => Some(TempWorkDir(p)),
            Err(err) => {
                err_line(&format!("winget: {err}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let mut pending: Vec<(InstalledPackage, String, WingetUpgradeSource)> = Vec::new();
    let mut had_lookup_err = false;
    for pkg in &installed {
        match classify_winget_upgrade_source(&pkg.id) {
            WingetUpgradeSource::WingetCatalog => {
                if let Some(ref db) = db_path {
                    match resolve_winget_hit(db, &pkg.id, true) {
                        Ok(hit) => {
                            if crate::msstore::is_version_newer(&pkg.version, &hit.version) {
                                pending.push((pkg.clone(), hit.version, WingetUpgradeSource::WingetCatalog));
                            }
                        }
                        Err(err) => {
                            err_line(&format!("winget upgrade: could not check {} ({}): {err}", pkg.name, pkg.id));
                            had_lookup_err = true;
                        }
                    }
                }
            }
            WingetUpgradeSource::MicrosoftStore(pid) => {
                if let Some(ref work) = store_work {
                    match crate::msstore::check_latest_msstore_version(&pid, &work.0) {
                        Ok(latest) => {
                            if crate::msstore::is_version_newer(&pkg.version, &latest.version) {
                                pending.push((pkg.clone(), latest.version, WingetUpgradeSource::MicrosoftStore(pid)));
                            }
                        }
                        Err(err) => {
                            err_line(&format!("winget upgrade: could not check {} ({pid}): {err}", pkg.name));
                            had_lookup_err = true;
                        }
                    }
                }
            }
        }
    }

    if !upgrade_all && target.is_none() {
        return print_winget_upgrade_list(&pending, had_lookup_err);
    }

    if pending.is_empty() && !had_lookup_err {
        out_line("No available upgrade found.");
    }
    let mut had_err = had_lookup_err;
    for (pkg, avail, src) in pending {
        out_line(&format!("Upgrading {} ({} -> {avail})...", pkg.id, pkg.version));
        let res = match src {
            WingetUpgradeSource::WingetCatalog => install_winget_package(dirs, &pkg.id, Some(&avail), None, true, None),
            WingetUpgradeSource::MicrosoftStore(pid) => crate::msstore::install_msstore_product(dirs, &pid),
        };
        match res {
            Ok(done) => out_line(&format!("Successfully upgraded {} [{}] to v{}", done.name, done.id, done.version)),
            Err(err) => {
                err_line(&format!("winget upgrade {}: {err}", pkg.id));
                had_err = true;
            }
        }
    }
    if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn run_winget_uninstall(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut query = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" | "-q" | "--query" | "--name" if i + 1 < args.len() => {
                query.clone_from(&args[i + 1]);
                i += 2;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                if query.is_empty() {
                    pos.clone_into(&mut query);
                }
                i += 1;
            }
        }
    }
    if query.is_empty() {
        err_line("winget uninstall: missing package ID");
        return ExitCode::FAILURE;
    }
    match uninstall_managed_package(dirs, PkgSource::Winget, &query) {
        Ok(pkg) => {
            out_line(&format!("Successfully uninstalled {} [{}] v{}", pkg.name, pkg.id, pkg.version));
            ExitCode::SUCCESS
        }
        Err(err) => {
            err_line(&format!("winget uninstall failed: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// Native `choco` (`Chocolatey`) CLI entrypoint (`/usr/bin/choco` or `neodesk-compat --choco`).
#[allow(clippy::too_many_lines)]
pub fn run_choco_cli(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.first().copied() {
        None | Some("-h" | "--help" | "-?" | "help") => {
            out_line(&format!("NeoDesk Chocolatey Package Manager (choco) v{CHOCO_VERSION}"));
            out_line("Usage: choco <command> [options]");
            out_line("");
            out_line("Commands:");
            out_line("  search <query>     Search Chocolatey Community Repository (OData v2)");
            out_line("  info <id>          Display package metadata, tags & dependencies");
            out_line("  install <id...>    Download, verify, and install a Windows app");
            out_line("  list [query]       List locally installed Chocolatey packages");
            out_line("  upgrade <id|all>   Upgrade installed Chocolatey packages");
            out_line("  uninstall <id...>  Atomically remove installed Chocolatey packages");
            out_line("  --version          Print Chocolatey version");
            ExitCode::SUCCESS
        }
        Some("-v" | "--version") => {
            out_line(CHOCO_VERSION);
            ExitCode::SUCCESS
        }
        Some("search" | "find") => run_choco_search(&args[1..]),
        Some("info") => run_choco_info(&args[1..]),
        Some("install" | "cinst") => run_choco_install(dirs, &args[1..]),
        Some("list" | "clist") => run_choco_list(dirs, &args[1..]),
        Some("upgrade" | "cup") => run_choco_upgrade(dirs, &args[1..]),
        Some("uninstall" | "cuninst") => run_choco_uninstall(dirs, &args[1..]),
        Some(other) => {
            err_line(&format!("choco: unrecognized command '{other}' (run `choco --help`)"));
            ExitCode::FAILURE
        }
    }
}

fn run_choco_search(args: &[String]) -> ExitCode {
    let mut query_parts = Vec::new();
    let mut exact = false;
    let mut limit: usize = 25;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-e" | "--exact" => {
                exact = true;
                i += 1;
            }
            "--page-size" | "-n" if i + 1 < args.len() => {
                limit = args[i + 1].parse().unwrap_or(25);
                i += 2;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                query_parts.push(pos.to_owned());
                i += 1;
            }
        }
    }
    let query = query_parts.join(" ");
    match search_choco_packages(&query, exact, limit) {
        Ok(pkgs) => {
            if json_out {
                if let Ok(text) = serde_json::to_string_pretty(&pkgs) {
                    out_line(&text);
                }
                return ExitCode::SUCCESS;
            }
            for p in &pkgs {
                out_line(&format!("{} {} - {}", p.id, p.version, truncate_col(&p.summary, 70)));
            }
            out_line(&format!("{} packages found.", pkgs.len()));
            ExitCode::SUCCESS
        }
        Err(err) => {
            err_line(&format!("choco search failed: {err}"));
            ExitCode::FAILURE
        }
    }
}

fn run_choco_info(args: &[String]) -> ExitCode {
    let json_out = args.iter().any(|a| a == "--json");
    let Some(id) = args.iter().find(|a| !a.starts_with('-')) else {
        err_line("choco info: missing package ID");
        return ExitCode::FAILURE;
    };
    match search_choco_packages(id, true, 1) {
        Ok(pkgs) if !pkgs.is_empty() => {
            let p = &pkgs[0];
            if json_out {
                if let Ok(text) = serde_json::to_string_pretty(p) {
                    out_line(&text);
                }
                return ExitCode::SUCCESS;
            }
            out_line(&format!("{} {}", p.id, p.version));
            out_line(&format!(" Title:     {}", p.title));
            if !p.authors.is_empty() {
                out_line(&format!(" Authors:   {}", p.authors));
            }
            if !p.summary.is_empty() {
                out_line(&format!(" Summary:   {}", p.summary));
            }
            if !p.tags.is_empty() {
                out_line(&format!(" Tags:      {}", p.tags.join(" ")));
            }
            out_line(&format!(" Downloads: {}", p.download_count));
            if !p.dependencies.is_empty() {
                let deps: Vec<String> = p.dependencies.iter().map(|d| d.id.clone()).collect();
                out_line(&format!(" Depends:   {}", deps.join(", ")));
            }
            ExitCode::SUCCESS
        }
        Ok(_) => {
            err_line(&format!("choco info: package '{id}' not found"));
            ExitCode::FAILURE
        }
        Err(err) => {
            err_line(&format!("choco info failed: {err}"));
            ExitCode::FAILURE
        }
    }
}

fn run_choco_install(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let mut pkgs = Vec::new();
    let mut version: Option<String> = None;
    let mut params = String::new();
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" if i + 1 < args.len() => {
                version = Some(args[i + 1].clone());
                i += 2;
            }
            "--params" | "--package-parameters" if i + 1 < args.len() => {
                params.clone_from(&args[i + 1]);
                i += 2;
            }
            "-s" | "--source" if i + 1 < args.len() => i += 2,
            "--json" => {
                json_out = true;
                i += 1;
            }
            flag if flag.starts_with('-') => i += 1,
            pos => {
                pkgs.push(pos.to_owned());
                i += 1;
            }
        }
    }
    if pkgs.is_empty() {
        err_line("choco install: missing package name(s)");
        return ExitCode::FAILURE;
    }
    let mut installed = Vec::new();
    let mut had_err = false;
    for id in &pkgs {
        match install_choco_package(dirs, id, version.as_deref(), &params) {
            Ok(pkg) => {
                if !json_out {
                    let win_path = format_windows_display_path(&pkg.executable);
                    out_line(&format!(
                        "Chocolatey installed {} v{} -> {} ({}, checksum={})",
                        pkg.id,
                        pkg.version,
                        win_path,
                        pkg.subsystem,
                        if pkg.checksum_verified { "verified" } else { "nupkg" },
                    ));
                }
                installed.push(pkg);
            }
            Err(err) => {
                err_line(&format!("choco install {id} failed: {err}"));
                had_err = true;
            }
        }
    }
    if json_out && let Ok(text) = serde_json::to_string_pretty(&installed) {
        out_line(&text);
    }
    if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn run_choco_list(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let json_out = args.iter().any(|a| a == "--json");
    let filter = args.iter().find(|a| !a.starts_with('-')).map_or("", String::as_str).to_ascii_lowercase();
    let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
        Ok(l) => l,
        Err(err) => {
            err_line(&format!("choco: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let rows: Vec<&InstalledPackage> = ledger
        .list(Some(PkgSource::Choco))
        .into_iter()
        .filter(|p| {
            filter.is_empty()
                || p.id.to_ascii_lowercase().contains(&filter)
                || p.name.to_ascii_lowercase().contains(&filter)
        })
        .collect();
    if json_out {
        if let Ok(text) = serde_json::to_string_pretty(&rows) {
            out_line(&text);
        }
        return ExitCode::SUCCESS;
    }
    for p in &rows {
        out_line(&format!("{} {}", p.id, p.version));
    }
    out_line(&format!("{} packages installed.", rows.len()));
    ExitCode::SUCCESS
}

fn run_choco_upgrade(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let targets: Vec<&str> = args.iter().filter(|a| !a.starts_with('-')).map(String::as_str).collect();
    let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
        Ok(l) => l,
        Err(err) => {
            err_line(&format!("choco: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let all = targets.is_empty() || targets.iter().any(|t| t.eq_ignore_ascii_case("all"));
    let to_check: Vec<InstalledPackage> = ledger
        .list(Some(PkgSource::Choco))
        .into_iter()
        .filter(|p| all || targets.iter().any(|t| p.id.eq_ignore_ascii_case(t)))
        .cloned()
        .collect();

    let mut had_err = false;
    for pkg in to_check {
        match search_choco_packages(&pkg.id, true, 1) {
            Ok(found) if found.first().is_some_and(|f| f.version != pkg.version) => {
                let next_ver = &found[0].version;
                out_line(&format!("Upgrading {} ({} -> {next_ver})...", pkg.id, pkg.version));
                if let Err(err) = install_choco_package(dirs, &pkg.id, Some(next_ver), "") {
                    err_line(&format!("choco upgrade {}: {err}", pkg.id));
                    had_err = true;
                }
            }
            Ok(_) => out_line(&format!("{} v{} is up to date.", pkg.id, pkg.version)),
            Err(err) => {
                err_line(&format!("choco upgrade {}: {err}", pkg.id));
                had_err = true;
            }
        }
    }
    if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn run_choco_uninstall(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let pkgs: Vec<&str> = args.iter().filter(|a| !a.starts_with('-')).map(String::as_str).collect();
    if pkgs.is_empty() {
        err_line("choco uninstall: missing package name(s)");
        return ExitCode::FAILURE;
    }
    let mut had_err = false;
    for id in pkgs {
        match uninstall_managed_package(dirs, PkgSource::Choco, id) {
            Ok(pkg) => out_line(&format!("Chocolatey uninstalled {} v{}", pkg.id, pkg.version)),
            Err(err) => {
                err_line(&format!("choco uninstall {id} failed: {err}"));
                had_err = true;
            }
        }
    }
    if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// Select the architecture-matched payload archive inside an extracted `electron-builder` NSIS
/// `$PLUGINSDIR` (`app-64.7z` preferred over `app-32.7z`; `app-arm64.7z` is strictly ignored on
/// `x86_64` hosts so multi-arch NSIS installers never overwrite x64 binaries with ARM64 builds).
fn select_electron_builder_archive(plugins_dir: &Path) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = fs::read_dir(plugins_dir).ok()?.flatten().map(|e| e.path()).collect();
    let find_ci = |wanted: &str| {
        entries
            .iter()
            .find(|p| {
                p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(wanted))
            })
            .cloned()
    };
    find_ci("app-64.7z").or_else(|| find_ci("app-32.7z"))
}

fn extract_nsis_electron_builder_payload(target_dir: &Path) {
    let plugins_dir = target_dir.join("$PLUGINSDIR");
    if !plugins_dir.is_dir() {
        return;
    }
    if let Some(archive) = select_electron_builder_archive(&plugins_dir)
        && extract_archive_into(&archive, target_dir).is_ok()
    {
        let _ = paths::remove_tree(&plugins_dir);
    }
}

#[cfg(test)]
mod work_folder_tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn unpacked_installers_are_deleted_also_when_their_folders_are_read_only() {
        let scratch = tempfile::tempdir().expect("scratch");
        let unpack = |name: &str| {
            let app = scratch.path().join(name).join("payload/App");
            fs::create_dir_all(&app).expect("folders");
            fs::write(app.join("app.exe"), b"MZ").expect("app");
            fs::set_permissions(&app, fs::Permissions::from_mode(0o555)).expect("read-only");
            scratch.path().join(name)
        };
        let work = TempWorkDir(unpack("winget-app-1-1"));
        let folder = work.0.clone();
        drop(work);
        assert!(!folder.exists());

        // Those of processes that are gone, but not the one of an installation that is going on.
        let abandoned = unpack(&format!("winget-app-{}-1", u32::MAX));
        let mine = unpack(&format!("winget-app-{}-1", std::process::id()));
        remove_abandoned_work(scratch.path());
        assert!(!abandoned.exists() && mine.exists());
        paths::remove_tree(&mine).expect("delete");
    }
}

/// Another app's shortcut lies on the real desktop, which every app's drive shows as its own.
#[cfg(test)]
mod old_shortcut_tests {
    use neodesk_compat_core::pkgmgr::WingetSwitches;

    use super::*;

    const GUI: u8 = 2;

    struct Pc {
        folder: tempfile::TempDir,
        dirs: XdgDirs,
        pfx: PathBuf,
    }

    impl Pc {
        fn with_an_old_shortcut() -> Self {
            let folder = tempfile::tempdir().expect("folder");
            let at = |name: &str| folder.path().join(name);
            let dirs = XdgDirs {
                home: at("home"),
                config_home: at("config"),
                data_home: at("data"),
                state_home: at("state"),
                cache_home: at("cache"),
                runtime_dir: Some(at("run")),
            };
            let pfx = prefix_dir(&dirs, "calculator");
            let desktop = at("home/Desktop");
            fs::create_dir_all(&desktop).expect("desktop");
            fs::create_dir_all(pfx.join("pfx/drive_c/Program Files")).expect("drive");
            sync_user_folder_links(&pfx, &dirs.home);
            fs::write(desktop.join("other.exe"), program()).expect("other app");
            let user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
            let link = shortcut_to(&format!("C:\\users\\{user}\\Desktop\\other.exe"));
            fs::write(desktop.join("Other.lnk"), link).expect("shortcut");
            std::thread::sleep(Duration::from_millis(20)); // file times are a little less precise than the clock
            Self { folder, dirs, pfx }
        }

        /// Install an archive with these files, and return the program that the app starts.
        fn install(&self, kind: WingetInstallerType, archive: &str, files: &[(&str, &[u8])]) -> String {
            let content = self.folder.path().join("content");
            for (name, bytes) in files {
                let file = content.join(name);
                fs::create_dir_all(file.parent().expect("parent")).expect("folder");
                fs::write(file, bytes).expect("file");
            }
            let archive = self.folder.path().join(archive);
            let packed = Command::new("/usr/bin/bsdtar")
                .args(["--format", "zip", "-cf"])
                .arg(&archive)
                .arg("-C")
                .arg(&content)
                .arg(".")
                .status()
                .expect("bsdtar");
            assert!(packed.success());
            let resolved = ResolvedWingetInstaller {
                architecture: "x64".to_owned(),
                installer_type: kind,
                nested_installer_type: None,
                installer_url: String::new(),
                installer_sha256: String::new(),
                scope: None,
                switches: WingetSwitches::default(),
                nested_files: Vec::new(),
                commands: Vec::new(),
            };
            let installed = install_winget_payload(
                &self.dirs,
                "Vendor.Product",
                "Some Product",
                "1.0",
                &resolved,
                &archive,
                self.folder.path(),
                &self.pfx,
                AppManifest { app_id: "calculator".to_owned(), ..AppManifest::default() },
                &HashMap::new(),
                None,
                true,
            )
            .expect("install");
            let drive = self.pfx.join("pfx/drive_c");
            Path::new(&installed.executable).strip_prefix(&drive).expect("on its drive").display().to_string()
        }
    }

    /// The header of a 64-bit program with windows.
    fn program() -> Vec<u8> {
        let mut file = vec![0_u8; 0x600];
        for (at, bytes) in [
            (0, b"MZ".as_slice()),
            (0x3c, &[0x80]),
            (0x80, b"PE"),
            (0x84, &0x8664_u16.to_le_bytes()),
            (0x94, &240_u16.to_le_bytes()),
            (0x98, &0x20b_u16.to_le_bytes()),
            (0x98 + 68, &[GUI]),
            (0x98 + 108, &[16]),
        ] {
            file[at..at + bytes.len()].copy_from_slice(bytes);
        }
        file
    }

    fn shortcut_to(target: &str) -> Vec<u8> {
        let size = u32::try_from(28 + target.len() + 2).expect("size");
        let mut link = vec![0_u8; 76];
        link[0] = 0x4c;
        link[4..20].copy_from_slice(&[1, 20, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
        link[20] = 2; // only the part with the path of the program
        for number in [size, 28, 1, 0, 28, 0, size - 1] {
            link.extend_from_slice(&number.to_le_bytes());
        }
        link.extend_from_slice(target.as_bytes());
        link.extend_from_slice(&[0, 0]);
        link
    }

    #[test]
    fn an_app_from_an_archive_starts_its_own_program() {
        let pc = Pc::with_an_old_shortcut();
        let started = pc.install(WingetInstallerType::Zip, "app.zip", &[("bin/thing.exe", &program())]);
        assert_eq!(started, "Program Files/vendor-product/bin/thing.exe");
    }

    #[test]
    fn a_store_app_starts_the_program_that_its_package_names() {
        for named in [r#"Executable="App\Calc.exe""#, r"Executable = 'App\Calc.exe'"] {
            let pc = Pc::with_an_old_shortcut();
            let manifest =
                format!(r#"<Package><Applications><Application Id="App" {named}/></Applications></Package>"#);
            let files: [(&str, &[u8]); 3] =
                [("AppxManifest.xml", manifest.as_bytes()), ("App/Calc.exe", &program()), ("Product.exe", &program())];
            let started = pc.install(WingetInstallerType::Msix, "app.msix", &files);
            assert_eq!(started, "Program Files/vendor-product/App/Calc.exe", "{named}");
        }
    }

    #[test]
    fn a_package_that_names_no_program_starts_the_one_that_fits_its_name() {
        let pc = Pc::with_an_old_shortcut();
        let files: [(&str, &[u8]); 2] = [("AHelper.exe", &program()), ("Product.exe", &program())];
        let started = pc.install(WingetInstallerType::Msix, "app.msix", &files);
        assert_eq!(started, "Program Files/vendor-product/Product.exe");
    }

    #[test]
    fn an_app_with_a_setup_starts_its_own_program() {
        let pc = Pc::with_an_old_shortcut();
        let before = BeforeInstall::look(&pc.pfx);
        // What a setup does: programs on its drive, and a shortcut on the desktop to one of them.
        let folder = pc.pfx.join("pfx/drive_c/Program Files/Thing");
        fs::create_dir_all(&folder).expect("folder");
        for name in ["main.exe", "tool.exe"] {
            fs::write(folder.join(name), program()).expect("program");
        }
        std::thread::sleep(Duration::from_millis(20));
        let link = shortcut_to("C:\\Program Files\\Thing\\main.exe");
        fs::write(pc.dirs.home.join("Desktop/Thing.lnk"), link).expect("shortcut");
        let found = before.arrived(&pc.pfx);
        assert!(found.iter().all(|c| !c.path.ends_with("other.exe")), "{found:?}");
        assert_eq!(
            pick_primary_launch(&found, "Vendor.Product", "Some Product", &[]).map(|primary| primary.executable),
            Some(folder.join("main.exe"))
        );
    }
}

#[cfg(test)]
mod webview2_detection_tests {
    use super::{
        dir_references_webview2, find_first_with_ext, is_incompatible_arch_filename, parse_appx_manifest_display_name,
        select_electron_builder_archive,
    };
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn find_first_msi_skips_arm_installers_on_x86_64() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("neodesk-pkgmgr-msi-arch-{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(dir.join("Install Blackmagic RAW 6.1 ARM.msi"), b"arm").expect("arm msi");
        fs::write(dir.join("Install Blackmagic RAW 6.1 x86.msi"), b"x86").expect("x86 msi");
        assert!(is_incompatible_arch_filename("Install Blackmagic RAW 6.1 ARM.msi"));
        assert!(!is_incompatible_arch_filename("Install Blackmagic RAW 6.1 x86.msi"));
        assert_eq!(find_first_with_ext(&dir, "msi"), Some(dir.join("Install Blackmagic RAW 6.1 x86.msi")));
        fs::write(dir.join("Install Blackmagic RAW 6.1 x64.msi"), b"x64").expect("x64 msi");
        assert_eq!(find_first_with_ext(&dir, "msi"), Some(dir.join("Install Blackmagic RAW 6.1 x64.msi")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_appx_manifest_display_name_ignoring_ms_resource_tokens() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("neodesk-pkgmgr-appx-{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(dir.join("AppxManifest.xml"), "<Properties><DisplayName>Elgato Wave Link</DisplayName></Properties>")
            .expect("manifest");
        assert_eq!(parse_appx_manifest_display_name(&dir).as_deref(), Some("Elgato Wave Link"));
        fs::write(
            dir.join("AppxManifest.xml"),
            "<Properties><DisplayName>ms-resource:AppName</DisplayName></Properties>",
        )
        .expect("manifest resource");
        assert_eq!(parse_appx_manifest_display_name(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_webview2_markers_in_install_directory() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let root = std::env::temp_dir().join(format!("neodesk-pkgmgr-wv2-{nanos}"));
        let sub = root.join("webview/lib/runtimes/win-x64/native");
        fs::create_dir_all(&sub).expect("create temp test dir");
        assert!(!dir_references_webview2(&root, 5));

        fs::write(sub.join("WebView2Loader.dll"), b"stub").expect("write marker");
        assert!(dir_references_webview2(&root, 5));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn electron_builder_nsis_prefers_x64_and_never_picks_arm64() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let plugins = std::env::temp_dir().join(format!("neodesk-pkgmgr-nsis-{nanos}"));
        fs::create_dir_all(&plugins).expect("create plugins dir");
        fs::write(plugins.join("app-arm64.7z"), b"arm64").expect("arm64");
        assert_eq!(select_electron_builder_archive(&plugins), None);

        fs::write(plugins.join("app-32.7z"), b"x86").expect("x86");
        assert_eq!(select_electron_builder_archive(&plugins), Some(plugins.join("app-32.7z")));

        fs::write(plugins.join("app-64.7z"), b"x64").expect("x64");
        assert_eq!(select_electron_builder_archive(&plugins), Some(plugins.join("app-64.7z")));
        let _ = fs::remove_dir_all(&plugins);
    }

    #[test]
    fn winget_manifest_fetch_never_falls_back_to_version_stub_on_503() {
        use super::{HttpFetchError, fetch_winget_manifest_with};

        // 503 on .installer.yaml MUST report GitHub busy, never download the 200 version stub (#113).
        let version_stub = "PackageIdentifier: VideoLAN.VLC\nPackageVersion: 3.0.24\nManifestType: version\n";
        let err = fetch_winget_manifest_with("VideoLAN.VLC", "3.0.24", |url| {
            if url.ends_with(".installer.yaml") {
                Err(HttpFetchError::TransientBusy { status: 503, url: url.to_owned() })
            } else {
                Ok(version_stub.to_owned())
            }
        })
        .expect_err("503 must not succeed via version stub");
        assert!(err.contains("GitHub is busy right now"), "expected busy error, got: {err}");
        assert!(err.contains("503"), "expected status 503 in error: {err}");

        // 404 on .installer.yaml that falls back to a version-only .yaml must also error clearly.
        let err_ver = fetch_winget_manifest_with("VideoLAN.VLC", "3.0.24", |url| {
            if url.ends_with(".installer.yaml") {
                Err(HttpFetchError::NotFound(url.to_owned()))
            } else {
                Ok(version_stub.to_owned())
            }
        })
        .expect_err("ManifestType: version must be rejected");
        assert!(err_ver.contains("ManifestType: version"), "expected version-stub error, got: {err_ver}");

        // 404 on .installer.yaml with a valid singleton .yaml succeeds cleanly.
        let singleton = "PackageIdentifier: Example.App\nPackageVersion: 1.0\nManifestType: singleton\nInstallers:\n- Architecture: x64\n  InstallerType: inno\n  InstallerUrl: https://example.com/app.exe\n  InstallerSha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let (manifest, _) = fetch_winget_manifest_with("Example.App", "1.0", |url| {
            if url.ends_with(".installer.yaml") || url.ends_with(".locale.en-US.yaml") {
                Err(HttpFetchError::NotFound(url.to_owned()))
            } else {
                Ok(singleton.to_owned())
            }
        })
        .expect("404 should fall back to singleton manifest");
        assert_eq!(manifest.installers.len(), 1);
    }

    #[test]
    fn windows_display_path_and_curl_progress_bar_hide_internals() {
        use super::{format_windows_display_path, format_winget_progress_bar, parse_curl_progress_line};

        assert_eq!(
            format_windows_display_path(
                "/home/user/.local/share/neodesk/compat/windows/wg-notepad-notepad/pfx/drive_c/Program Files/Notepad++/notepad++.exe"
            ),
            r"C:\Program Files\Notepad++\notepad++.exe"
        );
        assert_eq!(format_windows_display_path("/tmp/tool.exe"), "tool.exe");

        let line = " 42 43.8M   42 18.4M    0     0  12.3M      0  0:00:03  0:00:01  0:00:02 12.4M";
        let p = parse_curl_progress_line(line).expect("parse curl meter");
        assert_eq!(p.pct, 42);
        assert_eq!(p.total, "43.8M");
        assert_eq!(p.received, "18.4M");
        let bar = format_winget_progress_bar(p.pct, &p.received, &p.total);
        assert!(bar.contains("42%"));
        assert!(bar.contains("18.4M / 43.8M"));
        assert!(parse_curl_progress_line("  % Total    % Received % Xferd").is_none());
        assert!(parse_curl_progress_line("curl: (22) The requested URL returned error: 404").is_none());
    }
}

#[cfg(test)]
mod primary_launcher_selection_tests {
    use neodesk_compat_core::prefix::load_manifest;

    use super::*;

    const PE_SUBSYSTEM_GUI: u8 = 2;
    const PE_SUBSYSTEM_CONSOLE: u8 = 3;

    fn pe_binary(subsystem: u8) -> Vec<u8> {
        let mut file = vec![0_u8; 0x600];
        for (at, bytes) in [
            (0, b"MZ".as_slice()),
            (0x3c, &[0x80]),
            (0x80, b"PE"),
            (0x84, &0x8664_u16.to_le_bytes()),
            (0x94, &240_u16.to_le_bytes()),
            (0x98, &0x20b_u16.to_le_bytes()),
            (0x98 + 68, &[subsystem]),
            (0x98 + 108, &[16]),
        ] {
            file[at..at + bytes.len()].copy_from_slice(bytes);
        }
        file
    }

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.join("home"),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn seven_zip_choco_opens_gui_file_manager_and_keeps_cli_shim() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(td.path());
        let pfx = td.path().join("ch-7zip");
        let dir = pfx.join("pfx/drive_c/Program Files/7-Zip");
        fs::create_dir_all(&dir).expect("mkdir 7zip");

        let cli = dir.join("7z.exe");
        let gui_helper = dir.join("7zG.exe");
        let gui_fm = dir.join("7zFM.exe");
        fs::write(&cli, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("7z.exe");
        fs::write(&gui_helper, pe_binary(PE_SUBSYSTEM_GUI)).expect("7zG.exe");
        fs::write(&gui_fm, pe_binary(PE_SUBSYSTEM_GUI)).expect("7zFM.exe");

        let candidates = vec![
            DiscoveredCandidate::new(cli.clone(), false, true),
            DiscoveredCandidate::new(gui_helper, false, false),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "7-Zip File Manager".to_owned(),
                executable: gui_fm.clone(),
                args: Vec::new(),
                working_dir: Some(dir.clone()),
            }),
        ];
        let commands = vec!["7z".to_owned()];
        let primary = pick_primary_launch(&candidates, "7zip", "7-Zip", &commands).expect("primary");
        assert_eq!(primary.executable, gui_fm);
        assert_eq!(primary.args, Vec::<String>::new());

        let mut explicit_bins = vec![("7z".to_owned(), cli.clone())];
        append_console_cli_bins(&candidates, "7zip", &primary.executable, &mut explicit_bins);
        let mut manifest = AppManifest { app_id: "ch-7zip".to_owned(), ..AppManifest::default() };
        manifest.args = primary.args;
        manifest.working_dir = primary.working_dir;
        let record = finalize_pkg_registration(
            &dirs,
            PkgSource::Choco,
            "7zip",
            "7-Zip",
            "26.7.0",
            "exe",
            &pfx,
            manifest,
            &primary.executable,
            &explicit_bins,
            false,
            None,
        )
        .expect("register 7zip");

        assert_eq!(record.subsystem, "gui");
        assert_eq!(PathBuf::from(&record.executable), gui_fm);
        assert!(
            record.commands.contains(&"7z".to_owned()),
            "7z CLI shim must remain registered: {:?}",
            record.commands
        );
        assert!(dirs.data_home.join("applications/neodesk-win-ch-7zip.desktop").is_file());
        assert!(compat_bin_dir(&dirs).join("7z").is_file());
    }

    #[test]
    fn python_idle_preserves_shortcut_args_and_keeps_python_cli_shim() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(td.path());
        let pfx = td.path().join("ch-python");
        let dir = pfx.join("pfx/drive_c/Program Files/Python312");
        fs::create_dir_all(&dir).expect("mkdir python");

        let py_cli = dir.join("python.exe");
        let py_gui = dir.join("pythonw.exe");
        fs::write(&py_cli, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("python.exe");
        fs::write(&py_gui, pe_binary(PE_SUBSYSTEM_GUI)).expect("pythonw.exe");

        let idle_script = r"C:\Program Files\Python312\Lib\idlelib\idle.pyw".to_owned();
        let candidates = vec![
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Python 3.12 (64-bit)".to_owned(),
                executable: py_cli.clone(),
                args: Vec::new(),
                working_dir: Some(dir.clone()),
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "IDLE (Python 3.12 64-bit)".to_owned(),
                executable: py_gui.clone(),
                args: vec![idle_script.clone()],
                working_dir: Some(dir.clone()),
            }),
        ];

        let primary =
            pick_primary_launch(&candidates, "python", "Python 3.12", &["python".to_owned()]).expect("primary");
        assert_eq!(primary.executable, py_gui);
        assert_eq!(primary.args, vec![idle_script.clone()]);

        let mut explicit_bins = Vec::new();
        append_console_cli_bins(&candidates, "python", &primary.executable, &mut explicit_bins);
        let mut manifest = AppManifest { app_id: "ch-python".to_owned(), ..AppManifest::default() };
        manifest.args = primary.args;
        manifest.working_dir = primary.working_dir;
        let record = finalize_pkg_registration(
            &dirs,
            PkgSource::Choco,
            "python",
            "Python 3.12",
            "3.12.8",
            "exe",
            &pfx,
            manifest,
            &primary.executable,
            &explicit_bins,
            true,
            None,
        )
        .expect("register python");

        assert_eq!(record.subsystem, "gui");
        assert!(record.commands.contains(&"python".to_owned()), "python CLI shim missing: {:?}", record.commands);
        let saved = load_manifest(&pfx).expect("load manifest");
        assert_eq!(saved.args, vec![idle_script]);
    }

    #[test]
    fn git_selects_gui_shortcut_and_keeps_git_cli_shim() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("ch-git");
        let git_root = pfx.join("pfx/drive_c/Program Files/Git");
        let git_cmd_dir = git_root.join("cmd");
        fs::create_dir_all(&git_cmd_dir).expect("mkdir git");

        let git_cli = git_cmd_dir.join("git.exe");
        let git_cmd = git_root.join("git-cmd.exe");
        let git_bash = git_root.join("git-bash.exe");
        let git_gui = git_cmd_dir.join("git-gui.exe");
        fs::write(&git_cli, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("git.exe");
        fs::write(&git_cmd, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("git-cmd.exe");
        fs::write(&git_bash, pe_binary(PE_SUBSYSTEM_GUI)).expect("git-bash.exe");
        fs::write(&git_gui, pe_binary(PE_SUBSYSTEM_GUI)).expect("git-gui.exe");

        let candidates = vec![
            DiscoveredCandidate::new(git_cli.clone(), false, true),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Git CMD".to_owned(),
                executable: git_cmd,
                args: vec!["--cd-to-home".to_owned()],
                working_dir: None,
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Git Bash".to_owned(),
                executable: git_bash.clone(),
                args: vec!["--cd-to-home".to_owned()],
                working_dir: None,
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Git GUI".to_owned(),
                executable: git_gui.clone(),
                args: Vec::new(),
                working_dir: None,
            }),
        ];
        let primary = pick_primary_launch(&candidates, "git", "Git", &["git".to_owned()]).expect("git primary");
        assert_eq!(primary.executable, git_gui);
        assert_eq!(primary.args, Vec::<String>::new());

        let mut explicit_bins = Vec::new();
        append_console_cli_bins(&candidates, "git", &primary.executable, &mut explicit_bins);
        assert!(explicit_bins.iter().any(|(name, p)| name == "git" && p == &git_cli));

        // When only Git Bash is installed, it still beats console git.exe and preserves --cd-to-home.
        let bash_only = vec![
            DiscoveredCandidate::new(git_cli, false, true),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Git Bash".to_owned(),
                executable: git_bash.clone(),
                args: vec!["--cd-to-home".to_owned()],
                working_dir: None,
            }),
        ];
        let bash_primary = pick_primary_launch(&bash_only, "git", "Git", &["git".to_owned()]).expect("git bash");
        assert_eq!(bash_primary.executable, git_bash);
        assert_eq!(bash_primary.args, vec!["--cd-to-home"]);
    }

    #[test]
    fn nodejs_console_only_shortcuts_stay_console_and_ignore_windows_system_helpers() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(td.path());
        let pfx = td.path().join("ch-nodejs");
        let node_dir = pfx.join("pfx/drive_c/Program Files/nodejs");
        let sys_dir = pfx.join("pfx/drive_c/windows/system32");
        let win_dir = pfx.join("pfx/drive_c/windows");
        fs::create_dir_all(&node_dir).expect("mkdir node");
        fs::create_dir_all(&sys_dir).expect("mkdir sys32");

        let node_exe = node_dir.join("node.exe");
        let cmd_exe = sys_dir.join("cmd.exe");
        let hh_exe = win_dir.join("hh.exe");
        fs::write(&node_exe, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("node.exe");
        fs::write(&cmd_exe, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("cmd.exe");
        // Windows Help Viewer (hh.exe) is GUI, but lives in C:\windows and must never hijack a CLI package.
        fs::write(&hh_exe, pe_binary(PE_SUBSYSTEM_GUI)).expect("hh.exe");

        let candidates = vec![
            DiscoveredCandidate::new(node_exe.clone(), false, true),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Node.js".to_owned(),
                executable: node_exe.clone(),
                args: Vec::new(),
                working_dir: Some(node_dir),
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Node.js command prompt".to_owned(),
                executable: cmd_exe,
                args: vec!["/k".to_owned(), r"C:\Program Files\nodejs\nodevars.bat".to_owned()],
                working_dir: None,
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "Node.js documentation".to_owned(),
                executable: hh_exe,
                args: vec!["node.chm".to_owned()],
                working_dir: None,
            }),
        ];

        let primary =
            pick_primary_launch(&candidates, "nodejs", "Node.js", &["node".to_owned()]).expect("node primary");
        assert_eq!(primary.executable, node_exe);
        assert_eq!(primary.args, Vec::<String>::new());

        let record = finalize_pkg_registration(
            &dirs,
            PkgSource::Choco,
            "nodejs",
            "Node.js",
            "22.12.0",
            "msi",
            &pfx,
            AppManifest { app_id: "ch-nodejs".to_owned(), ..AppManifest::default() },
            &primary.executable,
            &[],
            true,
            None,
        )
        .expect("register nodejs");

        assert_eq!(record.subsystem, "console");
        assert!(!dirs.data_home.join("applications/neodesk-win-ch-nodejs.desktop").exists());
        assert!(compat_bin_dir(&dirs).join("node").is_file());
    }

    #[test]
    fn vlc_prefers_plain_shortcut_over_reset_preferences_or_skinned_shortcuts() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("ch-vlc");
        let vlc_dir = pfx.join("pfx/drive_c/Program Files/VideoLAN/VLC");
        fs::create_dir_all(&vlc_dir).expect("mkdir vlc");

        let vlc_exe = vlc_dir.join("vlc.exe");
        let cache_gen = vlc_dir.join("vlc-cache-gen.exe");
        fs::write(&vlc_exe, pe_binary(PE_SUBSYSTEM_GUI)).expect("vlc.exe");
        fs::write(&cache_gen, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("vlc-cache-gen.exe");

        let candidates = vec![
            DiscoveredCandidate::new(cache_gen, false, false),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "VLC media player - reset preferences and cache files".to_owned(),
                executable: vlc_exe.clone(),
                args: vec!["--reset-config".to_owned(), "--reset-plugins-cache".to_owned(), "vlc://quit".to_owned()],
                working_dir: Some(vlc_dir.clone()),
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "VLC media player skinned".to_owned(),
                executable: vlc_exe.clone(),
                args: vec!["-Iskins".to_owned()],
                working_dir: Some(vlc_dir.clone()),
            }),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "VLC media player".to_owned(),
                executable: vlc_exe.clone(),
                args: Vec::new(),
                working_dir: Some(vlc_dir),
            }),
        ];

        let primary = pick_primary_launch(&candidates, "vlc", "VLC media player", &[]).expect("vlc primary");
        assert_eq!(primary.executable, vlc_exe);
        assert!(primary.args.is_empty(), "expected plain VLC shortcut with no args, got {:?}", primary.args);
    }

    #[test]
    fn reinstall_without_shortcuts_retains_unchanged_executables_as_non_shortcuts() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("ch-tool");
        let tool_dir = pfx.join("pfx/drive_c/Program Files/MyTool");
        let ie_dir = pfx.join("pfx/drive_c/Program Files/Internet Explorer");
        fs::create_dir_all(&tool_dir).expect("mkdir tool");
        fs::create_dir_all(&ie_dir).expect("mkdir ie");

        let tool_exe = tool_dir.join("mytool.exe");
        let ie_exe = ie_dir.join("iexplore.exe");
        fs::write(&tool_exe, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("mytool.exe");
        fs::write(&ie_exe, pe_binary(PE_SUBSYSTEM_GUI)).expect("iexplore.exe");

        // Reinstall leaves file sizes unchanged and writes no .lnk shortcuts.
        let before = BeforeInstall::look(&pfx);
        assert_eq!(before.arrived(&pfx).len(), 0);
        let fallback = BeforeInstall::existing_fallback(&pfx);
        assert_eq!(fallback.len(), 1, "expected only mytool.exe (skipping Wine IE stub), got {fallback:?}");
        assert_eq!(fallback[0].path, tool_exe);
        assert!(!fallback[0].from_shortcut, "existing fallback must never impersonate a Start Menu shortcut");
        let primary = pick_primary_launch(&fallback, "mytool", "MyTool", &[]).expect("reinstall primary");
        assert_eq!(primary.executable, tool_exe);
    }

    #[test]
    fn declared_command_aliases_resolve_to_console_binary_not_gui_launcher() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("wg-python");
        let dir = pfx.join("pfx/drive_c/Program Files/Python312");
        fs::create_dir_all(&dir).expect("mkdir python");

        let py_cli = dir.join("python.exe");
        let py_gui = dir.join("pythonw.exe");
        fs::write(&py_cli, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("python.exe");
        fs::write(&py_gui, pe_binary(PE_SUBSYSTEM_GUI)).expect("pythonw.exe");

        let candidates = vec![
            DiscoveredCandidate::new(py_cli.clone(), false, false),
            DiscoveredCandidate::from_shortcut(DiscoveredShortcut {
                name: "IDLE (Python 3.12 64-bit)".to_owned(),
                executable: py_gui.clone(),
                args: vec![r"C:\Program Files\Python312\Lib\idlelib\idle.pyw".to_owned()],
                working_dir: Some(dir),
            }),
        ];
        let commands = vec!["python".to_owned(), "python3".to_owned()];
        let primary =
            pick_primary_launch(&candidates, "Python.Python.3.12", "Python 3.12", &commands).expect("primary");
        assert_eq!(primary.executable, py_gui);

        let mut explicit_bins = Vec::new();
        resolve_declared_command_bins(
            &candidates,
            "Python.Python.3.12",
            "Python 3.12",
            &commands,
            &primary.executable,
            &mut explicit_bins,
        );
        assert!(explicit_bins.iter().any(|(c, p)| c == "python" && p == &py_cli), "{explicit_bins:?}");
        assert!(
            explicit_bins.iter().any(|(c, p)| c == "python3" && p == &py_cli),
            "python3 alias must target console python.exe, not GUI pythonw.exe: {explicit_bins:?}"
        );
    }

    #[test]
    fn valid_installer_exit_code_handles_wine_8bit_truncation_and_rejects_msi_failure() {
        // Default accepted codes: 0, 3010 (0xBC2 -> POSIX 194), 1641 (0x669 -> POSIX 105).
        assert!(is_valid_installer_exit_code(0, &[]));
        assert!(is_valid_installer_exit_code(3010, &[]));
        assert!(is_valid_installer_exit_code(194, &[]));
        assert!(is_valid_installer_exit_code(1641, &[]));
        assert!(is_valid_installer_exit_code(105, &[]));

        // MSI ERROR_INSTALL_FAILURE (1603 = 0x643 -> POSIX 67) and other failures must be rejected.
        assert!(!is_valid_installer_exit_code(67, &[]));
        assert!(!is_valid_installer_exit_code(1603, &[]));
        assert!(!is_valid_installer_exit_code(1, &[]));
        assert!(!is_valid_installer_exit_code(256, &[]));
        assert!(!is_valid_installer_exit_code(67, &[0]));
        assert!(!is_valid_installer_exit_code(194, &[0]));
    }

    #[test]
    fn failed_install_preserves_previously_installed_package_and_cleans_up_fresh_install() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(td.path());

        let existing_id = "ch-existing";
        let existing_pfx = prefix_dir(&dirs, existing_id);
        let existing_bin = existing_pfx.join("pfx/drive_c/Program Files/Tool/tool.exe");
        fs::create_dir_all(existing_bin.parent().expect("parent")).expect("mkdir");
        fs::write(&existing_bin, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("tool.exe");
        finalize_pkg_registration(
            &dirs,
            PkgSource::Choco,
            "existing",
            "Existing Tool",
            "1.0.0",
            "msi",
            &existing_pfx,
            AppManifest { app_id: existing_id.to_owned(), ..AppManifest::default() },
            &existing_bin,
            &[],
            true,
            None,
        )
        .expect("register existing");

        // A failed upgrade/reinstall must never uninstall a previously installed package.
        cleanup_failed_install_if_new(&dirs, existing_id, true);
        assert!(load_manifest(&existing_pfx).is_ok(), "existing manifest must survive a failed reinstall");
        assert!(compat_bin_dir(&dirs).join("tool").is_file(), "existing CLI shim must survive a failed reinstall");

        // A failed brand-new install cleans up its partial prefix.
        cleanup_failed_install_if_new(&dirs, existing_id, false);
        assert!(load_manifest(&existing_pfx).is_err(), "brand-new failed install should clean up");
    }

    #[test]
    fn nodejs_console_package_registers_sibling_npm_and_npx_cmd_shims_without_desktop_entry() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(td.path());
        let pfx = prefix_dir(&dirs, "ch-nodejs");
        let node_dir = pfx.join("pfx/drive_c/Program Files/nodejs");
        fs::create_dir_all(&node_dir).expect("mkdir node");

        let node_exe = node_dir.join("node.exe");
        let pkg_mgr_cmd = node_dir.join("npm.cmd");
        let exec_runner_cmd = node_dir.join("npx.cmd");
        let nodevars_bat = node_dir.join("nodevars.bat");
        let install_tools_bat = node_dir.join("install_tools.bat");
        fs::write(&node_exe, pe_binary(PE_SUBSYSTEM_CONSOLE)).expect("node.exe");
        fs::write(&pkg_mgr_cmd, "@ECHO OFF\r\n").expect("npm.cmd");
        fs::write(&exec_runner_cmd, "@ECHO OFF\r\n").expect("npx.cmd");
        fs::write(&nodevars_bat, "@ECHO OFF\r\n").expect("nodevars.bat");
        fs::write(&install_tools_bat, "@ECHO OFF\r\n").expect("install_tools.bat");

        let mut explicit_bins = Vec::new();
        append_sibling_cmd_bins(&node_exe, &mut explicit_bins);
        assert_eq!(
            explicit_bins,
            vec![("npm".to_owned(), pkg_mgr_cmd), ("npx".to_owned(), exec_runner_cmd)],
            "expected npm and npx .cmd shims only"
        );

        let record = finalize_pkg_registration(
            &dirs,
            PkgSource::Choco,
            "nodejs",
            "Node.js",
            "26.15.1",
            "msi",
            &pfx,
            AppManifest { app_id: "ch-nodejs".to_owned(), ..AppManifest::default() },
            &node_exe,
            &explicit_bins,
            true,
            None,
        )
        .expect("register nodejs");

        assert_eq!(record.subsystem, "console");
        assert!(!dirs.data_home.join("applications/neodesk-win-ch-nodejs.desktop").exists());
        assert_eq!(record.commands, vec!["node".to_owned(), "npm".to_owned(), "npx".to_owned()]);

        let npm_shim = fs::read_to_string(compat_bin_dir(&dirs).join("npm")).expect("read npm shim");
        assert!(
            npm_shim.contains(r"exec /usr/bin/wine cmd /c 'C:\Program Files\nodejs\npm.cmd'"),
            "npm shim must run Windows cmd.exe with C:\\ path so %~dp0 works: {npm_shim}"
        );
        assert!(!compat_bin_dir(&dirs).join("nodevars").exists());
        assert!(!compat_bin_dir(&dirs).join("install_tools").exists());
    }

    #[test]
    fn scripts_of_chocolatey_packages_find_what_they_find_on_windows() {
        if !Path::new("/usr/bin/pwsh").is_file() {
            assert!(std::env::var_os("CI").is_none(), "packaging/ci-prepare.sh installs PowerShell");
            return;
        }
        let pc = tempfile::tempdir().expect("folder");
        let (pfx, tools) = (pc.path().join("pfx"), pc.path().join("tools"));
        for folder in ["Program Files/TestApp", "ProgramData/Microsoft/Windows/Start Menu/Programs"] {
            fs::create_dir_all(pfx.join("drive_c").join(folder)).expect("folder");
        }
        fs::create_dir_all(tools.join("sub")).expect("folder");
        fs::create_dir_all(pc.path().join("temp")).expect("folder");
        for file in ["Installer-64.exe", "a.txt", "sub/b.txt"] {
            fs::write(tools.join(file), "stub").expect("file");
        }
        let registry = "WINE REGISTRY Version 2\n\n\
             [Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Uninstall\\\\TestApp] 1700000000\n\
             \"DisplayName\"=\"TestApp 1.0\"\n\
             \"DisplayVersion\"=\"1.0.0\"\n\
             \"InstallLocation\"=\"C:\\\\Program Files\\\\TestApp\"\n\
             \"ModifyPath\"=str(2):\"%ProgramFiles%\\\\TestApp\\\\x.exe\"\n\n\
             [Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Uninstall\\\\Cafe] 1700000000\n\
             \"DisplayName\"=\"Caf\\x00e9\"\n\n\
             [Software\\\\Microsoft\\\\Windows NT\\\\CurrentVersion] 1700000000\n\
             \"CurrentBuild\"=\"26100\"\n\n\
             [Software\\\\Classes\\\\.txt] 1700000000\n@=\"txtfile\"\n\n\
             [Software\\\\Wow6432Node\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Uninstall\\\\Old] 1700000000\n\
             \"DisplayName\"=\"Old 32\"\n";
        fs::write(pfx.join("system.reg"), registry).expect("registry");
        fs::write(pfx.join("user.reg"), "WINE REGISTRY Version 2\n\n[Software] 1700000000\n").expect("registry");

        let in_crate = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("run by cargo"));
        let command = format!(
            "Import-Module '{}' -DisableNameChecking -Force -ErrorAction Stop; & '{}'",
            in_crate.join("../../data/os/powershell/neodesk-choco-helpers.psm1").display(),
            in_crate.join("src/testdata/choco-script.ps1").display(),
        );
        let out = Command::new("/usr/bin/pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .env("NEODESK_WINEPREFIX", &pfx)
            .env("NEODESK_DRIVE_C", pfx.join("drive_c"))
            .env("ProgramFiles", pfx.join("drive_c/Program Files"))
            .env("TOOLS", &tools)
            .env("TEMP", pc.path().join("temp"))
            .output()
            .expect("run pwsh");
        let told = String::from_utf8_lossy(&out.stdout);
        let problems = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && told.contains("ALL-AS-ON-WINDOWS"), "{told}\n{problems}");
    }

    #[test]
    fn a_needed_package_gets_the_version_that_is_asked_for() {
        for (range, version) in [
            (Some("[8.9.1]"), Some("8.9.1")),
            (Some(" [8.9.1] "), Some("8.9.1")),
            (Some("[2.1, 3.0)"), Some("2.1")),
            (Some("[2.1,)"), None),
            (Some("2.1"), None),
            (Some("(2.1,3.0)"), None),
            (Some("(,3.0]"), None),
            (Some("[]"), None),
            (None, None),
        ] {
            assert_eq!(needed_version(range), version, "{range:?}");
        }
    }

    #[test]
    fn an_installer_may_take_as_long_as_it_works() {
        let pfx = tempfile::tempdir().expect("folder");
        let (idle, look) = (Duration::from_millis(1500), Duration::from_millis(300));
        let run = |script: &str| {
            let start = |command: &mut Command| command.env("WINEPREFIX", pfx.path()).spawn().expect("sh");
            let mut installer = start(Command::new("/bin/sh").args(["-c", script]));
            wait_while_it_works(&mut installer, pfx.path(), idle, look)
        };
        let busy =
            "end=$(($(date +%s) + 4)); while [ $(date +%s) -lt $end ]; do head -c 200000 /dev/zero >/dev/null; done";
        assert_eq!(run(&format!("{busy}; exit 7")), Ok(7), "it worked all the time");
        let stopped = run("exec sleep 30").expect_err("it only waits");
        assert!(stopped.contains("waits for an answer"), "{stopped}");
    }

    #[test]
    fn winget_upgrade_routes_msstore_packages_and_matches_product_ids() {
        assert_eq!(
            classify_winget_upgrade_source("msstore-9wzdncrfhvn5"),
            WingetUpgradeSource::MicrosoftStore("9WZDNCRFHVN5".to_owned())
        );
        assert_eq!(
            classify_winget_upgrade_source("msstore-xpdm1zw6815mqm"),
            WingetUpgradeSource::MicrosoftStore("XPDM1ZW6815MQM".to_owned())
        );
        assert_eq!(classify_winget_upgrade_source("VideoLAN.VLC"), WingetUpgradeSource::WingetCatalog);

        let store_pkg = InstalledPackage {
            source: PkgSource::Winget,
            id: "msstore-9wzdncrfhvn5".to_owned(),
            name: "Windows Calculator".to_owned(),
            version: "2021.2400.0.0".to_owned(),
            app_id: "msstore-9wzdncrfhvn5".to_owned(),
            executable: String::new(),
            subsystem: "gui".to_owned(),
            installer_type: "msix".to_owned(),
            installed_epoch: 0,
            checksum_verified: true,
            commands: Vec::new(),
            source_url: None,
        };
        assert!(matches_winget_upgrade_target(&store_pkg, None));
        assert!(matches_winget_upgrade_target(&store_pkg, Some("msstore-9wzdncrfhvn5")));
        assert!(matches_winget_upgrade_target(&store_pkg, Some("9WZDNCRFHVN5")));
        assert!(matches_winget_upgrade_target(&store_pkg, Some("Windows Calculator")));
        assert!(!matches_winget_upgrade_target(&store_pkg, Some("VideoLAN.VLC")));
    }

    #[test]
    fn atomic_msix_update_preserves_settings_and_rolls_back_on_corrupt_archive() {
        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("msstore-9testapp00001");
        let settings_file = pfx.join("pfx/drive_c/users/randy/AppData/Local/TestApp/settings.ini");
        fs::create_dir_all(settings_file.parent().expect("parent")).expect("mkdir settings");
        fs::write(&settings_file, "theme=dark\n").expect("write settings");

        let make_msix = |path: &Path, marker: &[u8]| {
            let src = td.path().join(format!("src-{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("pkg")));
            let _ = fs::remove_dir_all(&src);
            fs::create_dir_all(&src).expect("mkdir src");
            fs::write(
                src.join("AppxManifest.xml"),
                "<Package><Properties><DisplayName>TestApp</DisplayName></Properties>\
                 <Applications><Application Id=\"App\" Executable=\"TestApp.exe\" /></Applications></Package>",
            )
            .expect("write manifest");
            let mut exe = pe_binary(PE_SUBSYSTEM_GUI);
            exe.extend_from_slice(marker);
            fs::write(src.join("TestApp.exe"), &exe).expect("write exe");
            let out = Command::new("/usr/bin/python3")
                .args([
                    "-c",
                    "import pathlib, sys, zipfile\nsrc = pathlib.Path(sys.argv[1])\nwith zipfile.ZipFile(sys.argv[2], 'w') as z:\n    for p in src.iterdir(): z.write(p, p.name)\n",
                    &src.to_string_lossy(),
                    &path.to_string_lossy(),
                ])
                .output()
                .expect("zip msix");
            assert!(out.status.success(), "zip failed: {}", String::from_utf8_lossy(&out.stderr));
        };

        let v1_msix = td.path().join("app-v1.msix");
        make_msix(&v1_msix, b"VER_1");
        let s1 =
            install_local_msix_into_prefix(&v1_msix, &pfx, "msstore-9testapp00001", "TestApp").expect("v1 install");
        assert!(fs::read(&s1.executable).expect("read v1").ends_with(b"VER_1"));

        // Corrupt update archive MUST fail AND leave v1 binary + user settings completely intact.
        let bad_msix = td.path().join("app-corrupt.msix");
        fs::write(&bad_msix, b"not-a-valid-msix-zip").expect("write bad");
        assert!(install_local_msix_into_prefix(&bad_msix, &pfx, "msstore-9testapp00001", "TestApp").is_err());
        assert!(fs::read(&s1.executable).expect("v1 still intact").ends_with(b"VER_1"));
        assert_eq!(fs::read_to_string(&settings_file).expect("settings intact"), "theme=dark\n");

        // Valid v2 update atomically swaps the binary via RENAME_EXCHANGE AND keeps user settings intact.
        let v2_msix = td.path().join("app-v2.msix");
        make_msix(&v2_msix, b"VER_2");

        // While a process is running in the prefix (`WINEPREFIX=<pfx>/pfx`), updating MUST be refused
        // with a plain message without touching or moving any installed file. The process has its
        // `/proc/<pid>/environ` once it prints "ready", and stays the same program from then on.
        let mut live_proc = KillOnDrop(
            Command::new("/bin/sh")
                .args(["-c", "echo ready; read _"])
                .env("WINEPREFIX", pfx.join("pfx"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn dummy prefix process"),
        );
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(live_proc.0.stdout.take().expect("piped stdout")),
            &mut ready,
        )
        .expect("wait for execve");
        assert_eq!(ready.trim(), "ready");
        let running_err = install_local_msix_into_prefix(&v2_msix, &pfx, "msstore-9testapp00001", "TestApp")
            .expect_err("running app must refuse update");
        drop(live_proc);
        assert_eq!(running_err, "Close TestApp to update it");
        assert!(fs::read(&s1.executable).expect("v1 untouched while running").ends_with(b"VER_1"));

        let s2 = install_local_msix_into_prefix(&v2_msix, &pfx, "msstore-9testapp00001", "TestApp").expect("v2 update");
        assert_eq!(s2.executable, s1.executable);
        assert!(fs::read(&s2.executable).expect("read v2").ends_with(b"VER_2"));
        assert_eq!(fs::read_to_string(&settings_file).expect("settings preserved"), "theme=dark\n");
    }
}
