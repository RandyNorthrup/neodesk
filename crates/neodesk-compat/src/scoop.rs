// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS `scoop` CLI package manager (`#186`).
//!
//! Uses official upstream Scoop buckets (`ScoopInstaller/Main`, `Extras`, etc.), enforces
//! cryptographic file hashes (`sha256`/`sha512`/`sha1`/`md5`), extracts `.zip`/`.7z`/`.tar.*`/
//! `.msi`/Inno Setup packages into isolated NeoDesk prefixes, preserves `persist` user files
//! and directories across `scoop update`, wires `env_set`/`env_add_path`, exposes `bin` shims
//! on `PATH`, and registers GUI `shortcuts` in the launcher.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use neodesk_compat_core::pkgmgr::{
    InstalledPackage, PackageLedger, PkgSource, compat_bin_dir, package_app_id, package_ledger_path,
};
use neodesk_compat_core::scoop::{
    KNOWN_BUCKETS, ScoopBucket, ScoopBucketConfig, ScoopHash, ScoopHashAlgo, ScoopManifest, ScoopPersist,
    is_valid_scoop_name, parse_scoop_manifest,
};
use neodesk_core::paths::XdgDirs;

use crate::pkgmgr::{
    DiscoveredCandidate, PWSH_TIMEOUT, TempWorkDir, compute_sha256_hex, copy_dir_recursive, curl_download_file,
    extract_archive_into, extract_msi_into, filename_from_url, finalize_pkg_registration, pick_primary_executable,
    pkgmgr_temp_dir, prepare_isolated_pkg_prefix, truncate_col, try_extract_inno_setup, uninstall_managed_package,
    wait_child_with_timeout, walk_exes_in_dir,
};

/// Reported `scoop --version` string.
pub const SCOOP_VERSION: &str = "0.5.3-neodesk";

const GIT: &str = "/usr/bin/git";
const PWSH: &str = "/usr/bin/pwsh";
const SYSTEM_SCOOP_HELPERS: &str = "/usr/share/neodesk/os/neodesk-scoop-helpers.psm1";

fn out_line(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn err_line(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn verify_scoop_hash(path: &Path, expected: &ScoopHash) -> Result<(), String> {
    let actual = match expected.algo {
        ScoopHashAlgo::Sha256 => compute_sha256_hex(path)?,
        ScoopHashAlgo::Sha512 | ScoopHashAlgo::Sha1 | ScoopHashAlgo::Md5 => {
            let tool = match expected.algo {
                ScoopHashAlgo::Sha512 => "/usr/bin/sha512sum",
                ScoopHashAlgo::Sha1 => "/usr/bin/sha1sum",
                ScoopHashAlgo::Md5 => "/usr/bin/md5sum",
                ScoopHashAlgo::Sha256 => unreachable!(),
            };
            let out = Command::new(tool).arg("--").arg(path).output().map_err(|e| format!("run {tool}: {e}"))?;
            if !out.status.success() {
                return Err(format!("{tool} failed for {}", path.display()));
            }
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches('\\')
                .to_ascii_lowercase()
        }
    };
    if actual != expected.hex {
        return Err(format!("checksum mismatch for {} (got {actual}, expected {})", path.display(), expected.hex));
    }
    Ok(())
}

fn ensure_buckets_synced(dirs: &XdgDirs, cfg: &ScoopBucketConfig, force_pull: bool) -> Result<(), String> {
    let root = ScoopBucketConfig::buckets_dir(dirs);
    fs::create_dir_all(&root).map_err(|e| format!("mkdir {}: {e}", root.display()))?;
    for bucket in &cfg.buckets {
        let dir = root.join(&bucket.name);
        if dir.join(".git").is_dir() {
            if force_pull {
                out_line(&format!("Updating bucket '{}'...", bucket.name));
                let status = Command::new(GIT)
                    .args(["-C"])
                    .arg(&dir)
                    .args(["pull", "--ff-only", "--quiet"])
                    .status()
                    .map_err(|e| format!("git pull {}: {e}", bucket.name))?;
                if !status.success() {
                    return Err(format!("failed to update scoop bucket '{}'", bucket.name));
                }
            }
        } else {
            out_line(&format!("Syncing bucket '{}' ({})...", bucket.name, bucket.repo_url));
            let _ = fs::remove_dir_all(&dir);
            let status = Command::new(GIT)
                .args(["clone", "--depth=1", "--quiet", &bucket.repo_url])
                .arg(&dir)
                .status()
                .map_err(|e| format!("git clone {}: {e}", bucket.name))?;
            if !status.success() {
                return Err(format!("failed to clone scoop bucket '{}'", bucket.name));
            }
        }
    }
    Ok(())
}

fn bucket_manifests_dir(bucket_root: &Path) -> PathBuf {
    let sub = bucket_root.join("bucket");
    if sub.is_dir() { sub } else { bucket_root.to_path_buf() }
}

fn load_manifest_by_spec(dirs: &XdgDirs, cfg: &ScoopBucketConfig, spec: &str) -> Result<ScoopManifest, String> {
    let (wanted_bucket, raw_id) = match spec.split_once('/') {
        Some((b, p)) => (Some(b.trim().to_ascii_lowercase()), p.trim().to_ascii_lowercase()),
        None => (None, spec.trim().to_ascii_lowercase()),
    };
    if !is_valid_scoop_name(&raw_id) {
        return Err(format!("invalid scoop package name {spec:?}"));
    }
    let root = ScoopBucketConfig::buckets_dir(dirs);
    for bucket in &cfg.buckets {
        if let Some(ref wb) = wanted_bucket
            && !bucket.name.eq_ignore_ascii_case(wb)
        {
            continue;
        }
        let path = bucket_manifests_dir(&root.join(&bucket.name)).join(format!("{raw_id}.json"));
        if path.is_file() {
            let text = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            return parse_scoop_manifest(&bucket.name, &raw_id, &text);
        }
    }
    Err(format!("scoop package '{spec}' not found in enabled buckets"))
}

fn search_buckets(dirs: &XdgDirs, cfg: &ScoopBucketConfig, query: &str) -> Vec<(String, String, String, String)> {
    let q = query.trim().to_ascii_lowercase();
    let root = ScoopBucketConfig::buckets_dir(dirs);
    let mut hits = Vec::new();
    for bucket in &cfg.buckets {
        let mdir = bucket_manifests_dir(&root.join(&bucket.name));
        let Ok(entries) = fs::read_dir(&mdir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let stem_low = stem.to_ascii_lowercase();
            let Ok(raw) = fs::read_to_string(&path) else { continue };
            let matches_name = q.is_empty() || stem_low.contains(&q);
            if !matches_name && !raw.to_ascii_lowercase().contains(&q) {
                continue;
            }
            if let Ok(m) = parse_scoop_manifest(&bucket.name, stem, &raw) {
                let matches_meta = matches_name
                    || m.description.to_ascii_lowercase().contains(&q)
                    || m.bins.iter().any(|b| b.alias.to_ascii_lowercase().contains(&q));
                if matches_meta {
                    hits.push((m.id, m.version, m.bucket, m.description));
                }
            }
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    hits.truncate(50);
    hits
}

fn is_scoop_archive(path: &Path) -> bool {
    if path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("zip")
            || ext.eq_ignore_ascii_case("7z")
            || ext.eq_ignore_ascii_case("tgz")
            || ext.eq_ignore_ascii_case("nupkg")
    }) {
        return true;
    }
    let low = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    low.ends_with(".tar.gz") || low.ends_with(".tar.xz") || low.ends_with(".tar.zst")
}

fn is_msi_package(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
}

/// Resolve a declared `extract_dir` inside `stage` (case-insensitively across components so
/// Windows MSI/archive directory names like `Files\7-Zip` match reliably) and fail closed if
/// the requested subdirectory does not exist.
fn resolve_required_extract_dir(stage: &Path, sub: &str) -> Result<PathBuf, String> {
    let norm = sub.trim().replace('\\', "/");
    let trimmed = norm.trim_matches('/');
    if trimmed.is_empty() {
        return Ok(stage.to_path_buf());
    }
    if trimmed.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(format!("unsafe extract_dir {sub:?}"));
    }
    let mut cur = stage.to_path_buf();
    for seg in trimmed.split('/') {
        let exact = cur.join(seg);
        if exact.is_dir() {
            cur = exact;
            continue;
        }
        let found = fs::read_dir(&cur).ok().and_then(|entries| {
            entries
                .flatten()
                .find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(seg)) && e.path().is_dir())
                .map(|e| e.path())
        });
        match found {
            Some(next) => cur = next,
            None => {
                return Err(format!("declared extract_dir '{sub}' was not found inside extracted archive"));
            }
        }
    }
    Ok(cur)
}

fn resolve_scoop_helper_module() -> Result<PathBuf, String> {
    let system = Path::new(SYSTEM_SCOOP_HELPERS);
    if system.is_file() {
        return Ok(system.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        let dev = cwd.join("data/os/powershell/neodesk-scoop-helpers.psm1");
        if dev.is_file() {
            return Ok(dev);
        }
    }
    let manifest_dev =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/os/powershell/neodesk-scoop-helpers.psm1");
    if manifest_dev.is_file() {
        return Ok(manifest_dev);
    }
    Err(format!("Scoop PowerShell helper module not found at {SYSTEM_SCOOP_HELPERS}"))
}

fn escape_ps_single_quoted(s: &str) -> String {
    s.replace('\'', "''")
}

/// Execute a Scoop manifest PowerShell hook (`pre_install`, `installer.script`, or `post_install`)
/// using PowerShell 7 (`/usr/bin/pwsh`) with NeoDesk's Scoop helper module loaded so Windows-style
/// backslash paths (`"$dir\foo"`, `"$persist_dir\bar"`) and Scoop helper functions work natively.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_scoop_pwsh_hook(
    dirs: &XdgDirs,
    pfx: &Path,
    manifest: &ScoopManifest,
    hook_name: &str,
    lines: &[String],
    dir: &Path,
    persist_dir: &Path,
    fnames: &[String],
    cmd_name: &str,
) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    if !Path::new(PWSH).is_file() {
        return Err(format!("PowerShell runtime ({PWSH}) not found; cannot execute {hook_name} for '{}'", manifest.id));
    }
    let helper_psm1 = resolve_scoop_helper_module()?;
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &format!("scoop-hook-{}", manifest.id))?);
    let ps_tmp = work.0.join("tmp");
    fs::create_dir_all(&ps_tmp).map_err(|e| format!("mkdir {}: {e}", ps_tmp.display()))?;

    let buckets_dir = ScoopBucketConfig::buckets_dir(dirs);
    let scoop_dir = dirs.data_home.join("neodesk/compat/scoop");
    let manifest_json = bucket_manifests_dir(&buckets_dir.join(&manifest.bucket)).join(format!("{}.json", manifest.id));

    let fname_expr = match fnames {
        [] => "$null".to_owned(),
        [single] => format!("'{}'", escape_ps_single_quoted(single)),
        many => {
            let items: Vec<String> = many.iter().map(|f| format!("'{}'", escape_ps_single_quoted(f))).collect();
            format!("@({})", items.join(", "))
        }
    };

    let manifest_expr = if manifest_json.is_file() {
        format!(
            "Microsoft.PowerShell.Management\\Get-Content -Raw -LiteralPath '{}' | ConvertFrom-Json",
            escape_ps_single_quoted(&manifest_json.to_string_lossy())
        )
    } else {
        format!(
            "[pscustomobject]@{{ version = '{}'; description = '{}'; homepage = '{}'; license = '{}' }}",
            escape_ps_single_quoted(&manifest.version),
            escape_ps_single_quoted(&manifest.description),
            escape_ps_single_quoted(&manifest.homepage),
            escape_ps_single_quoted(&manifest.license),
        )
    };

    let mut script = String::new();
    script.push_str("$ErrorActionPreference = 'Stop'\n");
    let _ = writeln!(
        script,
        "Import-Module '{}' -DisableNameChecking -Force",
        escape_ps_single_quoted(&helper_psm1.to_string_lossy())
    );
    let _ = writeln!(script, "$dir = '{}'", escape_ps_single_quoted(&dir.to_string_lossy()));
    let _ = writeln!(script, "$original_dir = '{}'", escape_ps_single_quoted(&dir.to_string_lossy()));
    let _ = writeln!(script, "$persist_dir = '{}'", escape_ps_single_quoted(&persist_dir.to_string_lossy()));
    let _ = writeln!(script, "$bucketsdir = '{}'", escape_ps_single_quoted(&buckets_dir.to_string_lossy()));
    let _ = writeln!(script, "$scoopdir = '{}'", escape_ps_single_quoted(&scoop_dir.to_string_lossy()));
    let _ = writeln!(script, "$version = '{}'", escape_ps_single_quoted(&manifest.version));
    let _ = writeln!(script, "$app = '{}'", escape_ps_single_quoted(&manifest.id));
    let _ = writeln!(script, "$bucket = '{}'", escape_ps_single_quoted(&manifest.bucket));
    script.push_str("$architecture = '64bit'\n");
    script.push_str("$global = $false\n");
    let _ = writeln!(script, "$cmd = '{}'", escape_ps_single_quoted(cmd_name));
    script.push_str("$cfg = @{}\n");
    let _ = writeln!(script, "$fname = {fname_expr}");
    let _ = writeln!(script, "$manifest = {manifest_expr}");
    script.push_str("Microsoft.PowerShell.Management\\Set-Location -LiteralPath $dir\n");
    for line in lines {
        script.push_str(line);
        script.push('\n');
    }

    let script_path = work.0.join(format!("{hook_name}.ps1"));
    fs::write(&script_path, &script).map_err(|e| format!("write {}: {e}", script_path.display()))?;

    let drive_c = pfx.join("pfx/drive_c");
    let compat_bin = compat_bin_dir(dirs);
    let current_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let hook_path = format!("{}:{current_path}", compat_bin.to_string_lossy());

    let mut child = Command::new(PWSH)
        .args(["-NoProfile", "-NonInteractive", "-File"])
        .arg(&script_path)
        .env("PATH", hook_path)
        .env("NEODESK_DRIVE_C", &drive_c)
        .env("NEODESK_WINEPREFIX", pfx.join("pfx"))
        .env("TEMP", &ps_tmp)
        .env("TMP", &ps_tmp)
        .env("ProgramFiles", drive_c.join("Program Files"))
        .env("ProgramFiles(x86)", drive_c.join("Program Files (x86)"))
        .env("ProgramData", drive_c.join("ProgramData"))
        .env("LOCALAPPDATA", drive_c.join("users/steamuser/AppData/Local"))
        .env("APPDATA", drive_c.join("users/steamuser/AppData/Roaming"))
        .env("USERPROFILE", drive_c.join("users/steamuser"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("launch pwsh {hook_name} for {}: {e}", manifest.id))?;

    let rc = wait_child_with_timeout(&mut child, PWSH_TIMEOUT)?;
    let output = child.wait_with_output().ok();
    if rc != 0 {
        let stderr = output.as_ref().map_or_else(String::new, |o| String::from_utf8_lossy(&o.stderr).trim().to_owned());
        let stdout = output.as_ref().map_or_else(String::new, |o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
        let raw_detail = if stderr.is_empty() { stdout } else { stderr };
        let detail = raw_detail.lines().take(4).collect::<Vec<_>>().join(" | ");
        return Err(format!("scoop {hook_name} hook failed for '{}' (exit {rc}): {detail}", manifest.id));
    }
    Ok(())
}

fn stage_scoop_downloads(dirs: &XdgDirs, manifest: &ScoopManifest, install_root: &Path) -> Result<Vec<String>, String> {
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &format!("scoop-{}", manifest.id))?);
    let mut fnames = Vec::with_capacity(manifest.downloads.len());

    for (idx, dl) in manifest.downloads.iter().enumerate() {
        let fname =
            dl.rename_to.clone().unwrap_or_else(|| filename_from_url(&dl.url, &format!("{}-{idx}.bin", manifest.id)));
        fnames.push(fname.clone());
        let dl_path = work.0.join(&fname);
        out_line(&format!("Downloading {} {} ({fname})...", manifest.id, manifest.version));
        curl_download_file(&dl.url, &dl_path)?;
        verify_scoop_hash(&dl_path, &dl.hash)?;

        let target_dir = match &dl.extract_to {
            Some(rel) if !rel.is_empty() && !rel.contains("..") => {
                let d = install_root.join(rel.replace('\\', "/"));
                fs::create_dir_all(&d).map_err(|e| format!("mkdir {}: {e}", d.display()))?;
                d
            }
            _ => install_root.to_path_buf(),
        };

        let stage = work.0.join(format!("extract-{idx}"));
        fs::create_dir_all(&stage).map_err(|e| format!("mkdir {}: {e}", stage.display()))?;

        if manifest.innosetup && try_extract_inno_setup(&dl_path, &stage) {
            let src = match dl.extract_dir.as_deref() {
                Some(sub) => resolve_required_extract_dir(&stage, sub)?,
                None => stage.clone(),
            };
            copy_dir_recursive(&src, &target_dir)?;
        } else if is_msi_package(&dl_path) {
            extract_msi_into(&dl_path, &stage)?;
            let src = match dl.extract_dir.as_deref() {
                Some(sub) => resolve_required_extract_dir(&stage, sub)?,
                None => stage.clone(),
            };
            copy_dir_recursive(&src, &target_dir)?;
        } else if is_scoop_archive(&dl_path) {
            extract_archive_into(&dl_path, &stage)?;
            let src = match dl.extract_dir.as_deref() {
                Some(sub) => resolve_required_extract_dir(&stage, sub)?,
                None => stage.clone(),
            };
            copy_dir_recursive(&src, &target_dir)?;
        } else {
            if let Some(ref sub) = dl.extract_dir
                && !sub.trim().is_empty()
            {
                return Err(format!("declared extract_dir '{sub}' cannot be applied to non-archive download {fname}"));
            }
            fs::copy(&dl_path, target_dir.join(&fname)).map_err(|e| format!("install portable file {fname}: {e}"))?;
        }
    }
    Ok(fnames)
}

/// Reconcile any persisted entry in `old_path` that an application replaced with a real
/// file/directory (e.g. Qt `QSettings` / `MoveFileEx` atomic write-temp-then-rename replacing a
/// single-file symlink in `install_root` while `persist_root` still holds an older or empty copy).
///
/// When `old_path` is a regular file or directory rather than a symlink, its latest contents win
/// and are copied into `persist_path`. If `persist_path` already holds different non-empty file
/// contents, a `.bak` copy is preserved alongside it before updating.
fn reconcile_detached_scoop_persist_entry(old_path: &Path, persist_path: &Path) -> Result<(), String> {
    let Ok(old_meta) = fs::symlink_metadata(old_path) else {
        return Ok(());
    };
    if old_meta.file_type().is_symlink() {
        return Ok(());
    }
    if let Some(parent) = persist_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    if old_meta.is_dir() {
        copy_dir_recursive(old_path, persist_path)?;
    } else if old_meta.is_file() {
        if let Ok(existing_bytes) = fs::read(persist_path)
            && !existing_bytes.is_empty()
            && let Ok(new_bytes) = fs::read(old_path)
            && existing_bytes != new_bytes
            && let Some(file_name) = persist_path.file_name().and_then(|n| n.to_str())
        {
            let bak_path = persist_path.with_file_name(format!("{file_name}.bak"));
            let _ = fs::write(&bak_path, &existing_bytes);
        }
        fs::copy(old_path, persist_path).map_err(|e| format!("migrate persist file {}: {e}", old_path.display()))?;
    }
    Ok(())
}

/// Save any detached persisted files/directories from `install_root` back into `persist_root`
/// before `scoop uninstall` deletes the app directory (covers both manifest-declared entries and
/// existing files inside `persist_root` if the bucket manifest is no longer available).
fn reconcile_detached_scoop_persist_before_uninstall(
    dirs: &XdgDirs,
    cfg: &ScoopBucketConfig,
    rec: &InstalledPackage,
) -> Result<(), String> {
    let pfx = neodesk_compat_core::prefix::prefix_dir(dirs, &rec.app_id);
    let install_root = pfx.join("pfx/drive_c/Program Files").join(&rec.id);
    if !install_root.is_dir() {
        return Ok(());
    }
    let persist_root = ScoopBucketConfig::persist_dir(dirs).join(&rec.id);
    let spec = rec.bucket.as_deref().map_or_else(|| rec.id.clone(), |b| format!("{b}/{}", rec.id));
    if let Ok(manifest) = load_manifest_by_spec(dirs, cfg, &spec) {
        for item in &manifest.persist {
            reconcile_detached_scoop_persist_entry(&install_root.join(&item.source), &persist_root.join(&item.target))?;
        }
        return Ok(());
    }
    // Fallback when bucket manifest is unavailable: reconcile any matching top-level persist entries.
    if let Ok(entries) = fs::read_dir(&persist_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().ends_with(".bak") {
                continue;
            }
            reconcile_detached_scoop_persist_entry(&install_root.join(&name), &entry.path())?;
        }
    }
    Ok(())
}

/// Bind every declared Scoop `persist` entry into `install_stage` via symlinks pointing into
/// `persist_root` (`$XDG_DATA_HOME/neodesk/compat/scoop/persist/<id>/`).
fn bind_scoop_persist(
    persist_root: &Path,
    existing_root: Option<&Path>,
    install_stage: &Path,
    entries: &[ScoopPersist],
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(persist_root).map_err(|e| format!("mkdir {}: {e}", persist_root.display()))?;

    for item in entries {
        let persist_path = persist_root.join(&item.target);
        let stage_path = install_stage.join(&item.source);

        // 1. Reconcile any real user file/dir from a prior install — ALWAYS runs even when
        //    `persist_path` already exists, because apps using atomic `MoveFileEx`/rename saves
        //    (e.g. Qt `.ini` files) replace the symlink in `existing_root` with a regular file.
        if let Some(old_root) = existing_root {
            reconcile_detached_scoop_persist_entry(&old_root.join(&item.source), &persist_path)?;
        }

        // 2. Seed defaults from the newly staged package ONLY when `persist_path` does not exist yet,
        //    then remove the staged path so it can be replaced with the symlink.
        if let Ok(stage_meta) = fs::symlink_metadata(&stage_path) {
            if !persist_path.exists() {
                if let Some(parent) = persist_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                }
                if stage_meta.is_dir() {
                    copy_dir_recursive(&stage_path, &persist_path)?;
                } else if stage_meta.is_file() {
                    fs::copy(&stage_path, &persist_path)
                        .map_err(|e| format!("seed persist file {}: {e}", stage_path.display()))?;
                }
            }
            if stage_meta.is_dir() {
                fs::remove_dir_all(&stage_path)
                    .map_err(|e| format!("replace staged dir {}: {e}", stage_path.display()))?;
            } else {
                fs::remove_file(&stage_path)
                    .map_err(|e| format!("replace staged file {}: {e}", stage_path.display()))?;
            }
        } else if !persist_path.exists() {
            // Neither old install, archive, nor `pre_install`/`installer.script` created this entry:
            // - For directory entries (e.g. `backup`, `config`, `plugins`), create the persisted
            //   directory and symlink it so writes inside the folder go straight to `persist_root`.
            // - For uncreated file entries (e.g. `settings.ini`), leave the slot absent rather than
            //   creating a 0-byte file or a dangling symlink: dangling symlinks cause Win32
            //   `CreateFile(CREATE_NEW)` and `CopyFile(..., failIfExists=TRUE)` to fail with
            //   `ERROR_FILE_EXISTS`. Once the app writes the file, `reconcile_detached_scoop_persist`
            //   migrates it into `persist_root` on `scoop update` / `scoop uninstall`.
            let looks_like_file =
                Path::new(&item.source).extension().and_then(|e| e.to_str()).is_some_and(|ext| !ext.is_empty());
            if looks_like_file {
                continue;
            }
            fs::create_dir_all(&persist_path)
                .map_err(|e| format!("create persist dir {}: {e}", persist_path.display()))?;
        }

        // 3. Symlink `install_stage/<source>` -> `persist_root/<target>`.
        if let Some(parent) = stage_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&persist_path, &stage_path)
            .map_err(|e| format!("symlink {} -> {}: {e}", stage_path.display(), persist_path.display()))?;
    }
    Ok(())
}

fn expand_scoop_env_vars(manifest: &ScoopManifest, install_root: &Path, persist_root: &Path) -> Vec<(String, String)> {
    let win_dir = format!("C:\\Program Files\\{}", manifest.id);
    let win_persist = format!("Z:{}", persist_root.to_string_lossy().replace('/', "\\"));
    let mut out = Vec::new();
    for (k, raw_v) in &manifest.env_set {
        let expanded = raw_v.replace("$dir", &win_dir).replace("$persist_dir", &win_persist);
        out.push((k.clone(), expanded));
    }
    if !manifest.env_add_path.is_empty() {
        let mut win_parts = Vec::new();
        for rel in &manifest.env_add_path {
            if rel == "." {
                win_parts.push(win_dir.clone());
            } else if install_root.join(rel).is_dir() {
                win_parts.push(format!("{win_dir}\\{}", rel.replace('/', "\\")));
            }
        }
        if !win_parts.is_empty() {
            out.push(("NEODESK_SCOOP_PATH".to_owned(), win_parts.join(";")));
        }
    }
    out
}

fn dir_has_any_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() || (p.is_dir() && dir_has_any_files(&p)) {
            return true;
        }
    }
    false
}

fn install_scoop_manifest_recursive(
    dirs: &XdgDirs,
    cfg: &ScoopBucketConfig,
    manifest: &ScoopManifest,
    visiting: &mut BTreeSet<String>,
    completed: &mut BTreeSet<String>,
) -> Result<InstalledPackage, String> {
    let key = manifest.id.to_ascii_lowercase();
    let ledger_path = package_ledger_path(dirs);
    if completed.contains(&key)
        && let Ok(ledger) = PackageLedger::load(&ledger_path)
        && let Some(existing) = ledger.find(PkgSource::Scoop, &manifest.id)
    {
        return Ok(existing.clone());
    }
    if !visiting.insert(key.clone()) {
        return Err(format!("cyclic scoop dependency on '{}'", manifest.id));
    }

    let result = (|| -> Result<InstalledPackage, String> {
        for dep in &manifest.depends {
            let dep_id = dep.split('/').next_back().unwrap_or(dep).trim();
            let ledger = PackageLedger::load(&ledger_path)?;
            if ledger.find(PkgSource::Scoop, dep_id).is_none()
                && let Ok(dep_manifest) = load_manifest_by_spec(dirs, cfg, dep)
            {
                let _ = install_scoop_manifest_recursive(dirs, cfg, &dep_manifest, visiting, completed)?;
            }
        }
        install_scoop_manifest_staged(dirs, manifest)
    })();

    visiting.remove(&key);
    if result.is_ok() {
        completed.insert(key);
    }
    result
}

type ExplicitCliBin = (String, PathBuf, Option<String>);

fn discover_scoop_bins_and_primary(
    install_root: &Path,
    manifest: &ScoopManifest,
    display_name: &str,
) -> (Vec<ExplicitCliBin>, Option<PathBuf>) {
    let mut explicit_bins: Vec<(String, PathBuf, Option<String>)> = Vec::new();
    let mut seen_aliases: BTreeSet<String> = BTreeSet::new();

    for b in &manifest.bins {
        let candidate = install_root.join(&b.target);
        if candidate.is_file() && seen_aliases.insert(b.alias.to_ascii_lowercase()) {
            explicit_bins.push((b.alias.clone(), candidate, b.args.clone()));
        }
    }

    // Expose executables inside declared `env_add_path` directories (e.g. `nodejs-lts` `node.exe`, `npm.cmd`, `npx.cmd`).
    for rel in &manifest.env_add_path {
        let scan_dir = if rel == "." { install_root.to_path_buf() } else { install_root.join(rel) };
        if let Ok(entries) = fs::read_dir(&scan_dir) {
            let mut found: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension().is_some_and(|e| {
                            e.eq_ignore_ascii_case("exe")
                                || e.eq_ignore_ascii_case("cmd")
                                || e.eq_ignore_ascii_case("bat")
                        })
                })
                .collect();
            found.sort();
            for p in found {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                    && seen_aliases.insert(stem.to_ascii_lowercase())
                {
                    explicit_bins.push((stem.to_owned(), p, None));
                }
            }
        }
    }

    let discovered = walk_exes_in_dir(install_root);
    let mut candidates: Vec<DiscoveredCandidate> = discovered
        .keys()
        .map(|p| DiscoveredCandidate {
            path: p.clone(),
            from_shortcut: false,
            from_explicit: explicit_bins.iter().any(|(_, bp, _)| bp == p),
        })
        .collect();
    for s in &manifest.shortcuts {
        let p = install_root.join(&s.target);
        if p.is_file() {
            candidates.push(DiscoveredCandidate { path: p, from_shortcut: true, from_explicit: false });
        }
    }
    let cmd_names: Vec<String> = explicit_bins.iter().map(|(alias, _, _)| alias.clone()).collect();
    let primary_exe = manifest
        .shortcuts
        .first()
        .map(|s| install_root.join(&s.target))
        .filter(|p| p.is_file())
        .or_else(|| explicit_bins.first().map(|(_, p, _)| p.clone()))
        .or_else(|| pick_primary_executable(&candidates, &manifest.id, display_name, &cmd_names));
    (explicit_bins, primary_exe)
}

#[allow(clippy::too_many_lines)]
fn install_scoop_manifest_staged(dirs: &XdgDirs, manifest: &ScoopManifest) -> Result<InstalledPackage, String> {
    // Refuse upfront only when a manifest relies on an external `installer.file` executable
    // without a PowerShell `installer.script` (those require running an interactive/custom
    // Windows setup binary directly). Manifests with `installer.script`, `pre_install`, and
    // `post_install` execute natively under PowerShell 7 (`/usr/bin/pwsh`).
    if manifest.installer_file.is_some() && manifest.installer_script.is_empty() {
        return Err(format!(
            "scoop package '{}' requires an external `installer.file` executable that is not supported automatically; install a native package (`pacman`/`brew`) or run the Windows installer directly",
            manifest.id
        ));
    }

    let display_name = manifest.shortcuts.first().map_or_else(|| manifest.id.clone(), |s| s.name.clone());
    let app_id = package_app_id(PkgSource::Scoop, &manifest.id);
    let (pfx, mut app_manifest, _env) = prepare_isolated_pkg_prefix(dirs, &app_id, &display_name, &[])?;
    let program_files = pfx.join("pfx/drive_c/Program Files");
    let install_root = program_files.join(&manifest.id);
    let install_stage = program_files.join(format!(".{}.staging", manifest.id));
    let install_backup = program_files.join(format!(".{}.backup", manifest.id));
    let persist_root = ScoopBucketConfig::persist_dir(dirs).join(&manifest.id);
    let _ = fs::remove_dir_all(&install_stage);
    let _ = fs::remove_dir_all(&install_backup);
    fs::create_dir_all(&install_stage).map_err(|e| format!("mkdir {}: {e}", install_stage.display()))?;

    let had_existing = install_root.exists();
    let cmd_name = if had_existing { "update" } else { "install" };

    // 1. Stage, verify hashes, and extract into a temporary directory BEFORE touching any
    //    existing installation so a network/checksum/extract failure never wipes a working app.
    let fnames = match stage_scoop_downloads(dirs, manifest, &install_stage) {
        Ok(names) => names,
        Err(err) => {
            let _ = fs::remove_dir_all(&install_stage);
            return Err(err);
        }
    };

    // 2. On updates, reconcile any detached persisted files (e.g. atomic `MoveFileEx` renames)
    //    into `persist_root` BEFORE running `pre_install` so `Test-Path "$persist_dir\..."`
    //    accurately sees the user's saved settings.
    if had_existing {
        for item in &manifest.persist {
            if let Err(err) = reconcile_detached_scoop_persist_entry(
                &install_root.join(&item.source),
                &persist_root.join(&item.target),
            ) {
                let _ = fs::remove_dir_all(&install_stage);
                return Err(err);
            }
        }
    }

    // 3. Execute Scoop `pre_install` and `installer.script` PowerShell hooks against `install_stage`
    //    (matching official Scoop `lib/install.ps1`: extract -> pre_install -> installer.script -> persist).
    if let Err(err) = run_scoop_pwsh_hook(
        dirs,
        &pfx,
        manifest,
        "pre_install",
        &manifest.pre_install,
        &install_stage,
        &persist_root,
        &fnames,
        cmd_name,
    ) {
        let _ = fs::remove_dir_all(&install_stage);
        return Err(err);
    }
    if let Err(err) = run_scoop_pwsh_hook(
        dirs,
        &pfx,
        manifest,
        "installer",
        &manifest.installer_script,
        &install_stage,
        &persist_root,
        &fnames,
        cmd_name,
    ) {
        let _ = fs::remove_dir_all(&install_stage);
        return Err(err);
    }

    let staged_exes = walk_exes_in_dir(&install_stage);
    let staged_has_exe = manifest.shortcuts.iter().any(|s| install_stage.join(&s.target).is_file())
        || manifest.bins.iter().any(|b| install_stage.join(&b.target).is_file())
        || !staged_exes.is_empty();
    let is_library_pkg = !staged_has_exe && !manifest.env_set.is_empty() && dir_has_any_files(&install_stage);

    if !staged_has_exe && !is_library_pkg {
        let _ = fs::remove_dir_all(&install_stage);
        return Err(format!("no runnable Windows executable found inside scoop package '{}'", manifest.id));
    }

    // 4. Bind `persist` user data symlinks BEFORE swapping `install_stage` -> `install_root` so
    //    `scoop update` migrates and preserves every persisted file/directory cleanly.
    if let Err(err) = bind_scoop_persist(
        &persist_root,
        had_existing.then_some(install_root.as_path()),
        &install_stage,
        &manifest.persist,
    ) {
        let _ = fs::remove_dir_all(&install_stage);
        return Err(err);
    }

    if had_existing {
        fs::rename(&install_root, &install_backup)
            .map_err(|e| format!("backup existing {}: {e}", install_root.display()))?;
    }
    if let Err(err) = fs::rename(&install_stage, &install_root) {
        let _ = fs::remove_dir_all(&install_stage);
        if had_existing {
            let _ = fs::rename(&install_backup, &install_root);
        }
        return Err(format!("activate staged {}: {err}", install_root.display()));
    }

    // Apply `env_set` and `env_add_path` to prefix manifest overrides.
    for (k, v) in expand_scoop_env_vars(manifest, &install_root, &persist_root) {
        app_manifest.extra_env.insert(k, v);
    }

    // Library-only packages (e.g. `boost` C++ headers/libs with `env_set` and no executables).
    if is_library_pkg {
        app_manifest.name.clone_from(&display_name);
        app_manifest.executable = install_root.to_string_lossy().into_owned();
        app_manifest.working_dir = Some(install_root.clone());
        app_manifest.source = Some(PkgSource::Scoop.as_str().to_owned());
        if let Err(err) = neodesk_compat_core::prefix::save_manifest(&pfx, &app_manifest) {
            let _ = fs::remove_dir_all(&install_root);
            if had_existing {
                let _ = fs::rename(&install_backup, &install_root);
            }
            return Err(format!("save manifest.toml: {err}"));
        }
        let now_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let record = InstalledPackage {
            source: PkgSource::Scoop,
            id: manifest.id.clone(),
            name: display_name,
            version: manifest.version.clone(),
            app_id: app_manifest.app_id,
            executable: install_root.to_string_lossy().into_owned(),
            subsystem: "library".to_owned(),
            installer_type: "scoop".to_owned(),
            commands: Vec::new(),
            installed_epoch: now_epoch,
            checksum_verified: true,
            source_url: manifest.downloads.first().map(|d| d.url.clone()),
            bucket: Some(manifest.bucket.clone()),
            version_code: 0,
            signer_sha256: None,
        };
        let ledger_path = package_ledger_path(dirs);
        let mut ledger = PackageLedger::load(&ledger_path)?;
        ledger.upsert(record.clone());
        ledger.save(&ledger_path)?;
        if let Err(err) = run_scoop_pwsh_hook(
            dirs,
            &pfx,
            manifest,
            "post_install",
            &manifest.post_install,
            &install_root,
            &persist_root,
            &fnames,
            cmd_name,
        ) {
            let _ = fs::remove_dir_all(&install_root);
            if had_existing {
                let _ = fs::rename(&install_backup, &install_root);
            } else {
                let _ = uninstall_managed_package(dirs, PkgSource::Scoop, &manifest.id);
            }
            return Err(err);
        }
        if had_existing {
            let _ = fs::remove_dir_all(&install_backup);
        }
        return Ok(record);
    }

    let (explicit_bins, primary_exe) = discover_scoop_bins_and_primary(&install_root, manifest, &display_name);
    let Some(primary_exe) = primary_exe else {
        let _ = fs::remove_dir_all(&install_root);
        if had_existing {
            let _ = fs::rename(&install_backup, &install_root);
        }
        return Err(format!("no runnable Windows executable found inside scoop package '{}'", manifest.id));
    };

    app_manifest.args = manifest.shortcuts.first().and_then(|s| s.args.clone()).into_iter().collect();

    let reg = finalize_pkg_registration(
        dirs,
        PkgSource::Scoop,
        &manifest.id,
        &display_name,
        &manifest.version,
        "scoop",
        &pfx,
        app_manifest,
        &primary_exe,
        &explicit_bins,
        true,
        manifest.downloads.first().map(|d| d.url.clone()),
        Some(manifest.bucket.clone()),
    );
    match reg {
        Ok(rec) => {
            // 5. Execute Scoop `post_install` hook after activation and CLI shim registration so
            //    hooks can update symlinked persist folders or invoke newly shimmed binaries.
            if let Err(err) = run_scoop_pwsh_hook(
                dirs,
                &pfx,
                manifest,
                "post_install",
                &manifest.post_install,
                &install_root,
                &persist_root,
                &fnames,
                cmd_name,
            ) {
                let _ = fs::remove_dir_all(&install_root);
                if had_existing {
                    let _ = fs::rename(&install_backup, &install_root);
                } else {
                    let _ = uninstall_managed_package(dirs, PkgSource::Scoop, &manifest.id);
                }
                return Err(err);
            }
            if had_existing {
                let _ = fs::remove_dir_all(&install_backup);
            }
            Ok(rec)
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&install_root);
            if had_existing {
                let _ = fs::rename(&install_backup, &install_root);
            }
            Err(err)
        }
    }
}

fn print_usage() {
    out_line("Usage: scoop <command> [args]");
    out_line("Commands:");
    out_line("  search <query>                  Search Scoop buckets (main, extras, ...)");
    out_line("  info <app>                      Show Scoop manifest details");
    out_line("  install [bucket/]<app>          Verify hashes and install Windows app/tool");
    out_line("  list                            List installed Scoop packages");
    out_line("  status                          Check for outdated Scoop packages");
    out_line("  update [app|*]                  Update buckets or upgrade installed Scoop apps");
    out_line("  uninstall [--purge] <app>       Uninstall Scoop package (preserves persist unless --purge)");
    out_line("  bucket list|known|add|rm ...    Manage Scoop buckets");
}

/// Top-level CLI entrypoint for `/usr/bin/scoop` (`neodesk-compat --scoop`).
#[allow(clippy::too_many_lines)]
pub fn run_scoop_cli(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return ExitCode::SUCCESS;
    };
    let cfg_path = ScoopBucketConfig::config_path(dirs);
    let mut cfg = match ScoopBucketConfig::load(&cfg_path) {
        Ok(c) => c,
        Err(err) => {
            err_line(&format!("scoop: {err}"));
            return ExitCode::FAILURE;
        }
    };

    match cmd.as_str() {
        "-v" | "--version" | "version" => {
            out_line(SCOOP_VERSION);
            ExitCode::SUCCESS
        }
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "search" => {
            if let Err(err) = ensure_buckets_synced(dirs, &cfg, false) {
                err_line(&format!("scoop search failed: {err}"));
                return ExitCode::FAILURE;
            }
            let query = rest.join(" ");
            let hits = search_buckets(dirs, &cfg, &query);
            if hits.is_empty() {
                out_line(&format!("No Scoop packages matching '{query}'."));
                return ExitCode::SUCCESS;
            }
            out_line(&format!("{:<24} {:<16} {:<12} {}", "Name", "Version", "Bucket", "Description"));
            out_line(&"-".repeat(96));
            for (id, ver, bucket, desc) in hits {
                out_line(&format!(
                    "{:<24} {:<16} {:<12} {}",
                    truncate_col(&id, 23),
                    truncate_col(&ver, 15),
                    truncate_col(&bucket, 11),
                    truncate_col(&desc, 42),
                ));
            }
            ExitCode::SUCCESS
        }
        "info" | "show" => {
            let Some(spec) = rest.first() else {
                err_line("Usage: scoop info <app>");
                return ExitCode::FAILURE;
            };
            if let Err(err) = ensure_buckets_synced(dirs, &cfg, false) {
                err_line(&format!("scoop info failed: {err}"));
                return ExitCode::FAILURE;
            }
            match load_manifest_by_spec(dirs, &cfg, spec) {
                Ok(m) => {
                    out_line(&format!("Name:        {}", m.id));
                    out_line(&format!("Version:     {}", m.version));
                    out_line(&format!("Bucket:      {}", m.bucket));
                    if !m.description.is_empty() {
                        out_line(&format!("Description: {}", m.description));
                    }
                    if !m.homepage.is_empty() {
                        out_line(&format!("Website:     {}", m.homepage));
                    }
                    if !m.license.is_empty() {
                        out_line(&format!("License:     {}", m.license));
                    }
                    if !m.bins.is_empty() {
                        let cmds: Vec<&str> = m.bins.iter().map(|b| b.alias.as_str()).collect();
                        out_line(&format!("Binaries:    {}", cmds.join(", ")));
                    }
                    if !m.persist.is_empty() {
                        let ps: Vec<&str> = m.persist.iter().map(|p| p.source.as_str()).collect();
                        out_line(&format!("Persisted:   {}", ps.join(", ")));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("scoop info: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "install" => {
            if rest.is_empty() {
                err_line("Usage: scoop install [bucket/]<app>...");
                return ExitCode::FAILURE;
            }
            if let Err(err) = ensure_buckets_synced(dirs, &cfg, false) {
                err_line(&format!("scoop install failed: {err}"));
                return ExitCode::FAILURE;
            }
            for spec in rest {
                if spec.starts_with('-') {
                    continue;
                }
                let manifest = match load_manifest_by_spec(dirs, &cfg, spec) {
                    Ok(m) => m,
                    Err(err) => {
                        err_line(&format!("scoop install: {err}"));
                        return ExitCode::FAILURE;
                    }
                };
                let mut visiting = BTreeSet::new();
                let mut completed = BTreeSet::new();
                match install_scoop_manifest_recursive(dirs, &cfg, &manifest, &mut visiting, &mut completed) {
                    Ok(rec) => {
                        out_line(&format!("Installed {} ({}) via scoop.", rec.name, rec.version));
                        if !rec.commands.is_empty() {
                            out_line(&format!("Commands on PATH: {}", rec.commands.join(", ")));
                        }
                    }
                    Err(err) => {
                        err_line(&format!("scoop install {spec} failed: {err}"));
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        "list" => {
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("scoop list failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let items = ledger.list(Some(PkgSource::Scoop));
            if items.is_empty() {
                out_line("No Scoop packages installed.");
                return ExitCode::SUCCESS;
            }
            out_line(&format!("{:<24} {:<16} {}", "Name", "Version", "Commands"));
            out_line(&"-".repeat(70));
            for item in items {
                out_line(&format!(
                    "{:<24} {:<16} {}",
                    truncate_col(&item.id, 23),
                    truncate_col(&item.version, 15),
                    item.commands.join(", ")
                ));
            }
            ExitCode::SUCCESS
        }
        "status" => {
            if let Err(err) = ensure_buckets_synced(dirs, &cfg, false) {
                err_line(&format!("scoop status failed: {err}"));
                return ExitCode::FAILURE;
            }
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("scoop status failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let mut outdated = 0_usize;
            for item in ledger.list(Some(PkgSource::Scoop)) {
                let spec = item.bucket.as_deref().map_or_else(|| item.id.clone(), |b| format!("{b}/{}", item.id));
                if let Ok(m) = load_manifest_by_spec(dirs, &cfg, &spec)
                    && m.version != item.version
                {
                    out_line(&format!("{:<24} {} -> {}", item.id, item.version, m.version));
                    outdated += 1;
                }
            }
            if outdated == 0 {
                out_line("Everything is ok! All Scoop packages are up to date.");
            }
            ExitCode::SUCCESS
        }
        "update" | "upgrade" => {
            if let Err(err) = ensure_buckets_synced(dirs, &cfg, true) {
                err_line(&format!("scoop update failed: {err}"));
                return ExitCode::FAILURE;
            }
            if rest.is_empty() {
                out_line("Scoop buckets updated successfully.");
                return ExitCode::SUCCESS;
            }
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("scoop update failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let upgrade_all = rest.iter().any(|a| a == "*" || a == "--all");
            let targets: Vec<InstalledPackage> = ledger
                .list(Some(PkgSource::Scoop))
                .into_iter()
                .filter(|p| upgrade_all || rest.iter().any(|q| q.eq_ignore_ascii_case(&p.id)))
                .cloned()
                .collect();
            let mut upgraded = 0_usize;
            for item in targets {
                let spec = item.bucket.as_deref().map_or_else(|| item.id.clone(), |b| format!("{b}/{}", item.id));
                if let Ok(m) = load_manifest_by_spec(dirs, &cfg, &spec)
                    && m.version != item.version
                {
                    let mut visiting = BTreeSet::new();
                    let mut completed = BTreeSet::new();
                    match install_scoop_manifest_recursive(dirs, &cfg, &m, &mut visiting, &mut completed) {
                        Ok(rec) => {
                            out_line(&format!("Updated {} {} -> {}.", rec.id, item.version, rec.version));
                            upgraded += 1;
                        }
                        Err(err) => {
                            err_line(&format!("scoop update {} failed: {err}", item.id));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            }
            if upgraded == 0 {
                out_line("Latest versions for all requested packages are already installed.");
            }
            ExitCode::SUCCESS
        }
        "uninstall" | "rm" | "remove" => {
            let mut purge = false;
            let mut spec = None;
            for arg in rest {
                match arg.as_str() {
                    "-p" | "--purge" => purge = true,
                    other if !other.starts_with('-') && spec.is_none() => spec = Some(other),
                    _ => {}
                }
            }
            let Some(spec) = spec else {
                err_line("Usage: scoop uninstall [--purge] <app>");
                return ExitCode::FAILURE;
            };
            if !purge
                && let Ok(ledger) = PackageLedger::load(&package_ledger_path(dirs))
                && let Some(rec) = ledger.find(PkgSource::Scoop, spec)
                && let Err(err) = reconcile_detached_scoop_persist_before_uninstall(dirs, &cfg, rec)
            {
                err_line(&format!("scoop uninstall: failed to save persisted settings: {err}"));
                return ExitCode::FAILURE;
            }
            match uninstall_managed_package(dirs, PkgSource::Scoop, spec) {
                Ok(rec) => {
                    if purge {
                        let _ = fs::remove_dir_all(ScoopBucketConfig::persist_dir(dirs).join(&rec.id));
                    }
                    out_line(&format!("Uninstalled {} ({}).", rec.name, rec.version));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("scoop uninstall failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "bucket" => match rest.first().map(String::as_str) {
            Some("list") | None => {
                for b in &cfg.buckets {
                    out_line(&format!("{:<14} {}", b.name, b.repo_url));
                }
                ExitCode::SUCCESS
            }
            Some("known") => {
                for (name, url) in KNOWN_BUCKETS {
                    out_line(&format!("{name:<14} {url}"));
                }
                ExitCode::SUCCESS
            }
            Some("add") => {
                let Some(name) = rest.get(1) else {
                    err_line("Usage: scoop bucket add <name> [https-git-url]");
                    return ExitCode::FAILURE;
                };
                let clean = name.to_ascii_lowercase();
                if !is_valid_scoop_name(&clean) {
                    err_line(&format!("scoop bucket add: invalid bucket name '{name}'."));
                    return ExitCode::FAILURE;
                }
                let url = if let Some(u) = rest.get(2) {
                    if !u.starts_with("https://") {
                        err_line("scoop bucket add: bucket URL must use https://.");
                        return ExitCode::FAILURE;
                    }
                    u.clone()
                } else if let Some((_, known_url)) = KNOWN_BUCKETS.iter().find(|(k, _)| *k == clean) {
                    (*known_url).to_owned()
                } else {
                    err_line(&format!("scoop bucket add: unknown bucket '{clean}' — pass its https:// git URL."));
                    return ExitCode::FAILURE;
                };
                cfg.buckets.retain(|b| b.name != clean);
                cfg.buckets.push(ScoopBucket { name: clean.clone(), repo_url: url });
                if let Err(err) = cfg.save(&cfg_path) {
                    err_line(&format!("scoop bucket add failed: {err}"));
                    return ExitCode::FAILURE;
                }
                if let Err(err) = ensure_buckets_synced(dirs, &cfg, false) {
                    err_line(&format!("scoop bucket sync failed: {err}"));
                    return ExitCode::FAILURE;
                }
                out_line(&format!("Added bucket '{clean}'."));
                ExitCode::SUCCESS
            }
            Some("rm" | "remove") => {
                let Some(name) = rest.get(1) else {
                    err_line("Usage: scoop bucket rm <name>");
                    return ExitCode::FAILURE;
                };
                let before = cfg.buckets.len();
                cfg.buckets.retain(|b| !b.name.eq_ignore_ascii_case(name));
                if cfg.buckets.len() == before {
                    err_line(&format!("scoop bucket rm: bucket '{name}' not found."));
                    return ExitCode::FAILURE;
                }
                let _ = fs::remove_dir_all(ScoopBucketConfig::buckets_dir(dirs).join(name.to_ascii_lowercase()));
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        out_line(&format!("Removed bucket '{name}'."));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("scoop bucket rm failed: {err}"));
                        ExitCode::FAILURE
                    }
                }
            }
            Some(other) => {
                err_line(&format!("scoop bucket: unknown subcommand '{other}'."));
                ExitCode::FAILURE
            }
        },
        other => {
            err_line(&format!("scoop: unknown command '{other}'. Run `scoop --help`."));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmgr::create_cli_shim;

    #[test]
    fn cli_shim_preserves_declared_scoop_default_arguments() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let pfx = tmp.path().join("pfx");
        let exe = pfx.join("pfx/drive_c/Program Files/npp/notepad++.exe");
        fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir");
        fs::write(&exe, b"MZ").expect("write exe");

        let cmd = create_cli_shim(&dirs, "npp", &pfx, &exe, Some("-multiInst -nosession"), "scoop:notepadplusplus")
            .expect("shim created");
        assert_eq!(cmd, "npp");
        let shim = fs::read_to_string(compat_bin_dir(&dirs).join("npp")).expect("read");
        assert!(shim.contains("'-multiInst' '-nosession' \"$@\""), "unexpected shim:\n{shim}");
    }

    #[test]
    fn scoop_persist_preserves_user_configs_plugins_and_backups_across_updates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let persist_root = tmp.path().join("persist/notepadplusplus");
        let v1_root = tmp.path().join("install-v1");
        let v2_stage = tmp.path().join("stage-v2");
        fs::create_dir_all(v1_root.join("plugins")).expect("mkdir v1 plugins");
        fs::create_dir_all(v1_root.join("backup")).expect("mkdir v1 backup");
        fs::write(v1_root.join("config.xml"), b"<user-config/>").expect("write v1 cfg");
        fs::write(v1_root.join("backup/unsaved.txt"), b"important draft").expect("write v1 backup");
        fs::write(v1_root.join("plugins/custom.dll"), b"USER_PLUGIN").expect("write v1 plugin");

        // v2 ships a fresh default config.xml and plugins/default.dll
        fs::create_dir_all(v2_stage.join("plugins")).expect("mkdir v2 plugins");
        fs::write(v2_stage.join("config.xml"), b"<default-v2/>").expect("write v2 cfg");
        fs::write(v2_stage.join("plugins/default.dll"), b"DEFAULT").expect("write v2 plugin");

        let entries = vec![
            ScoopPersist { source: "config.xml".to_owned(), target: "config.xml".to_owned() },
            ScoopPersist { source: "backup".to_owned(), target: "backup".to_owned() },
            ScoopPersist { source: "plugins".to_owned(), target: "plugins".to_owned() },
            ScoopPersist { source: "config".to_owned(), target: "config".to_owned() },
        ];
        bind_scoop_persist(&persist_root, Some(&v1_root), &v2_stage, &entries).expect("bind persist");

        // User's config, unsaved backup, and installed plugin must survive untouched!
        assert_eq!(fs::read_to_string(v2_stage.join("config.xml")).expect("read cfg"), "<user-config/>");
        assert_eq!(fs::read_to_string(v2_stage.join("backup/unsaved.txt")).expect("read bak"), "important draft");
        assert_eq!(fs::read_to_string(v2_stage.join("plugins/custom.dll")).expect("read dll"), "USER_PLUGIN");
        assert!(v2_stage.join("config").is_dir());
        assert!(fs::symlink_metadata(v2_stage.join("config.xml")).expect("meta").file_type().is_symlink());

        // Removing the old v1 directory after swap must NEVER touch persisted data.
        fs::remove_dir_all(&v1_root).expect("rm v1");
        assert_eq!(fs::read_to_string(v2_stage.join("backup/unsaved.txt")).expect("still there"), "important draft");
    }

    #[test]
    fn scoop_persist_reconciles_atomic_rename_files_and_avoids_dangling_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let persist_root = tmp.path().join("persist/xnviewmp");
        let v1_stage = tmp.path().join("install-v1");
        let v2_stage = tmp.path().join("stage-v2");
        let v3_stage = tmp.path().join("stage-v3");
        fs::create_dir_all(&v1_stage).expect("mkdir v1");
        fs::create_dir_all(&v2_stage).expect("mkdir v2");
        fs::create_dir_all(&v3_stage).expect("mkdir v3");

        let entries = vec![
            ScoopPersist { source: "xnview.ini".to_owned(), target: "xnview.ini".to_owned() },
            ScoopPersist { source: "stylers.xml".to_owned(), target: "stylers.xml".to_owned() },
            ScoopPersist { source: "thumbs".to_owned(), target: "thumbs".to_owned() },
        ];

        // Initial install: uncreated file entries must NOT create 0-byte stubs AND must NOT create
        // dangling symlinks (which cause `CreateFile(CREATE_NEW)` / `CopyFile(failIfExists)` to
        // fail with `ERROR_FILE_EXISTS`), while missing persist directories (`thumbs/`) are created
        // and symlinked.
        bind_scoop_persist(&persist_root, None, &v1_stage, &entries).expect("bind v1");
        assert!(!persist_root.join("xnview.ini").exists(), "must not create empty 0-byte xnview.ini");
        assert!(!persist_root.join("stylers.xml").exists(), "must not create empty 0-byte stylers.xml");
        assert!(
            fs::symlink_metadata(v1_stage.join("xnview.ini")).is_err(),
            "must not create dangling symlink for uncreated xnview.ini"
        );
        assert!(
            fs::symlink_metadata(v1_stage.join("stylers.xml")).is_err(),
            "must not create dangling symlink for uncreated stylers.xml"
        );
        assert!(persist_root.join("thumbs").is_dir());
        assert!(fs::symlink_metadata(v1_stage.join("thumbs")).expect("thumbs symlink").file_type().is_symlink());

        // App creates `xnview.ini` cleanly on first launch (`CREATE_NEW` succeeds because no
        // dangling symlink blocks it).
        fs::write(v1_stage.join("xnview.ini"), b"[General]\nold=1\n").expect("first launch writes xnview.ini");

        // Update v1 -> v2: rescues `v1_stage/xnview.ini` into `persist_root` and links `v2_stage`.
        bind_scoop_persist(&persist_root, Some(&v1_stage), &v2_stage, &entries).expect("bind v2");
        assert_eq!(fs::read_to_string(persist_root.join("xnview.ini")).expect("rescued persist"), "[General]\nold=1\n");
        assert!(fs::symlink_metadata(v2_stage.join("xnview.ini")).expect("v2 symlink").file_type().is_symlink());

        // Now simulate the app saving via atomic rename (`MoveFileEx`/Qt), replacing the symlink
        // in `v2_stage` with a regular file while `persist/` still holds the older copy.
        let tmp_ini = v2_stage.join("xnview.ini.tmp");
        fs::write(&tmp_ini, b"[General]\ntheme=dark\nzoom=150\n").expect("write tmp");
        fs::rename(&tmp_ini, v2_stage.join("xnview.ini")).expect("atomic rename over symlink");
        assert!(
            !fs::symlink_metadata(v2_stage.join("xnview.ini")).expect("meta").file_type().is_symlink(),
            "atomic rename replaces symlink with regular file"
        );

        // Update v2 -> v3 MUST promote the newer regular file into `persist/` and save a `.bak`
        // of the previous non-empty copy.
        bind_scoop_persist(&persist_root, Some(&v2_stage), &v3_stage, &entries).expect("bind v3");
        assert_eq!(
            fs::read_to_string(persist_root.join("xnview.ini")).expect("updated persist"),
            "[General]\ntheme=dark\nzoom=150\n"
        );
        assert_eq!(fs::read_to_string(persist_root.join("xnview.ini.bak")).expect("backup"), "[General]\nold=1\n");
        assert_eq!(
            fs::read_to_string(v3_stage.join("xnview.ini")).expect("v3 reads updated settings"),
            "[General]\ntheme=dark\nzoom=150\n"
        );

        // Simulate another atomic rename before `uninstall`, then verify direct reconcile saves it.
        let tmp_ini2 = v3_stage.join("xnview.ini.tmp");
        fs::write(&tmp_ini2, b"[General]\ntheme=light\n").expect("write tmp2");
        fs::rename(&tmp_ini2, v3_stage.join("xnview.ini")).expect("rename 2");
        reconcile_detached_scoop_persist_entry(&v3_stage.join("xnview.ini"), &persist_root.join("xnview.ini"))
            .expect("reconcile uninstall");
        assert_eq!(
            fs::read_to_string(persist_root.join("xnview.ini")).expect("saved on uninstall"),
            "[General]\ntheme=light\n"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn scoop_pwsh_hooks_execute_real_xnviewmp_notepadplusplus_and_keepassxc_scripts() {
        if !Path::new(PWSH).is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let pfx = tmp.path().join("pfx");
        fs::create_dir_all(pfx.join("pfx/drive_c")).expect("mkdir drive_c");

        let make_manifest = |id: &str, bucket: &str| ScoopManifest {
            id: id.to_owned(),
            bucket: bucket.to_owned(),
            version: "1.0.0".to_owned(),
            description: "Test".to_owned(),
            homepage: String::new(),
            license: "MIT".to_owned(),
            downloads: Vec::new(),
            bins: Vec::new(),
            shortcuts: Vec::new(),
            persist: Vec::new(),
            env_set: std::collections::BTreeMap::new(),
            env_add_path: Vec::new(),
            depends: Vec::new(),
            innosetup: false,
            installer_file: None,
            installer_script: Vec::new(),
            pre_install: Vec::new(),
            post_install: Vec::new(),
        };

        // 1. XnView MP `pre_install`: creates `$dir\xnview.ini` when `$persist_dir\xnview.ini` is absent,
        //    and cleans up a stale directory at `$persist_dir\xnview.ini`.
        let xn_dir = tmp.path().join("xnviewmp");
        let xn_persist = tmp.path().join("persist/xnviewmp");
        fs::create_dir_all(&xn_dir).expect("mkdir xn");
        fs::create_dir_all(xn_persist.join("xnview.ini")).expect("stale dir");
        let xn_manifest = make_manifest("xnviewmp", "extras");
        let xn_pre = vec![
            "if (Test-Path \"$persist_dir\\xnview.ini\" -PathType Container) { Remove-Item \"$persist_dir\\xnview.ini\" -Force -Recurse }".to_owned(),
            "if (!(Test-Path \"$persist_dir\\xnview.ini\")) { New-Item \"$dir\\xnview.ini\" -ItemType File | Out-Null }".to_owned(),
        ];
        run_scoop_pwsh_hook(&dirs, &pfx, &xn_manifest, "pre_install", &xn_pre, &xn_dir, &xn_persist, &[], "install")
            .expect("xnviewmp pre_install");
        assert!(!xn_persist.join("xnview.ini").exists(), "stale container removed");
        assert!(xn_dir.join("xnview.ini").is_file(), "pre_install created staged xnview.ini");
        bind_scoop_persist(
            &xn_persist,
            None,
            &xn_dir,
            &[ScoopPersist { source: "xnview.ini".to_owned(), target: "xnview.ini".to_owned() }],
        )
        .expect("bind xnviewmp persist");
        assert!(xn_persist.join("xnview.ini").is_file());
        assert!(fs::symlink_metadata(xn_dir.join("xnview.ini")).expect("symlink").file_type().is_symlink());

        // 2. Notepad++ `pre_install` + `post_install` (`stylers.model.xml` -> `stylers.xml`,
        //    `-Encoding Ascii` `.reg` templating, and `Copy-Item -Recurse plugins.original\* plugins\`).
        let npp_dir = tmp.path().join("notepadplusplus");
        let npp_persist = tmp.path().join("persist/notepadplusplus");
        let npp_scripts = ScoopBucketConfig::buckets_dir(&dirs).join("extras/scripts/notepadplusplus");
        fs::create_dir_all(npp_dir.join("plugins.original/NppExport")).expect("mkdir plugins.original");
        fs::create_dir_all(&npp_scripts).expect("mkdir scripts");
        fs::write(npp_dir.join("stylers.model.xml"), b"<NotepadPlus><LexerStyles/></NotepadPlus>").expect("stylers");
        fs::write(npp_dir.join("plugins.original/NppExport/NppExport.dll"), b"NPP_EXPORT").expect("dll");
        fs::write(npp_scripts.join("install-context.reg"), b"\"@\"=\"$npp\"\n").expect("reg");
        let npp_manifest = make_manifest("notepadplusplus", "extras");
        let npp_pre = vec![
            "'config.xml', 'session.xml' | ForEach-Object { if (!(Test-Path \"$persist_dir\\$_\")) { New-Item \"$dir\\$_\" -ItemType File | Out-Null } }".to_owned(),
            "if (!(Test-Path \"$persist_dir\\stylers.xml\")) { Copy-Item \"$dir\\stylers.model.xml\" \"$dir\\stylers.xml\" }".to_owned(),
        ];
        run_scoop_pwsh_hook(
            &dirs,
            &pfx,
            &npp_manifest,
            "pre_install",
            &npp_pre,
            &npp_dir,
            &npp_persist,
            &[],
            "install",
        )
        .expect("notepadplusplus pre_install");
        bind_scoop_persist(
            &npp_persist,
            None,
            &npp_dir,
            &[
                ScoopPersist { source: "plugins".to_owned(), target: "plugins".to_owned() },
                ScoopPersist { source: "config.xml".to_owned(), target: "config.xml".to_owned() },
                ScoopPersist { source: "session.xml".to_owned(), target: "session.xml".to_owned() },
                ScoopPersist { source: "stylers.xml".to_owned(), target: "stylers.xml".to_owned() },
            ],
        )
        .expect("bind npp persist");
        assert_eq!(
            fs::read_to_string(npp_persist.join("stylers.xml")).expect("seeded stylers.xml"),
            "<NotepadPlus><LexerStyles/></NotepadPlus>"
        );
        let npp_post = vec![
            "if (Test-Path \"$bucketsdir\\extras\\scripts\\notepadplusplus\\install-context.reg\") { $nppPath = \"$dir\\notepad++.exe\".Replace('\\', '\\\\'); $content = (Get-Content \"$bucketsdir\\extras\\scripts\\notepadplusplus\\install-context.reg\").Replace('$npp', $nppPath); Set-Content \"$dir\\install-context.reg\" $content -Encoding Ascii -Force }".to_owned(),
            "if (Test-Path \"$dir\\plugins.original\") { Copy-Item -Recurse \"$dir\\plugins.original\\*\" \"$dir\\plugins\\\" -Force }".to_owned(),
        ];
        run_scoop_pwsh_hook(
            &dirs,
            &pfx,
            &npp_manifest,
            "post_install",
            &npp_post,
            &npp_dir,
            &npp_persist,
            &[],
            "install",
        )
        .expect("notepadplusplus post_install");
        assert!(npp_dir.join("install-context.reg").is_file());
        assert_eq!(
            fs::read_to_string(npp_persist.join("plugins/NppExport/NppExport.dll")).expect("plugin copied"),
            "NPP_EXPORT"
        );

        // 3. KeePassXC `post_install`: moves legacy `$persist_dir\keepassxc.ini` into symlinked `$dir\config`.
        let kp_dir = tmp.path().join("keepassxc");
        let kp_persist = tmp.path().join("persist/keepassxc");
        fs::create_dir_all(&kp_dir).expect("mkdir kp");
        fs::create_dir_all(&kp_persist).expect("mkdir kp persist");
        fs::write(kp_persist.join("keepassxc.ini"), b"[General]\nAutoSave=true\n").expect("legacy ini");
        bind_scoop_persist(
            &kp_persist,
            None,
            &kp_dir,
            &[ScoopPersist { source: "config".to_owned(), target: "config".to_owned() }],
        )
        .expect("bind kp persist");
        let kp_manifest = make_manifest("keepassxc", "extras");
        let kp_post = vec![
            "if (Test-Path \"$persist_dir\\keepassxc.ini\") { Move-Item \"$persist_dir\\keepassxc.ini\" \"$dir\\config\" -Force }".to_owned(),
        ];
        run_scoop_pwsh_hook(&dirs, &pfx, &kp_manifest, "post_install", &kp_post, &kp_dir, &kp_persist, &[], "install")
            .expect("keepassxc post_install");
        assert!(fs::symlink_metadata(kp_dir.join("config")).expect("config symlink").file_type().is_symlink());
        assert_eq!(
            fs::read_to_string(kp_persist.join("config/keepassxc.ini")).expect("moved ini"),
            "[General]\nAutoSave=true\n"
        );

        // 4. `installer.script`: binds `$fname` and fails cleanly on error.
        let inst_dir = tmp.path().join("inst-pkg");
        let inst_persist = tmp.path().join("persist/inst-pkg");
        fs::create_dir_all(&inst_dir).expect("mkdir inst");
        fs::write(inst_dir.join("payload.bin"), b"MZ").expect("payload");
        let inst_manifest = make_manifest("inst-pkg", "main");
        run_scoop_pwsh_hook(
            &dirs,
            &pfx,
            &inst_manifest,
            "installer",
            &["Rename-Item \"$dir\\$fname\" 'app.exe'".to_owned()],
            &inst_dir,
            &inst_persist,
            &["payload.bin".to_owned()],
            "install",
        )
        .expect("installer.script");
        assert!(inst_dir.join("app.exe").is_file());
        let err = run_scoop_pwsh_hook(
            &dirs,
            &pfx,
            &inst_manifest,
            "installer",
            &["abort 'unsupported installer bundle'".to_owned()],
            &inst_dir,
            &inst_persist,
            &[],
            "install",
        )
        .expect_err("abort must return Err");
        assert!(err.contains("unsupported installer bundle"), "unexpected error: {err}");
    }

    #[test]
    fn resolve_required_extract_dir_rejects_missing_subdir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(tmp.path().join("Files/7-Zip")).expect("mkdir");
        assert!(resolve_required_extract_dir(tmp.path(), r"files\7-zip").is_ok());
        assert!(resolve_required_extract_dir(tmp.path(), r"Files\Missing").is_err());
        assert!(resolve_required_extract_dir(tmp.path(), r"..\escape").is_err());
    }

    #[test]
    fn scoop_ledger_retains_originating_bucket_across_save_and_load() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger_path = tmp.path().join("packages.toml");
        let mut ledger = PackageLedger::default();
        ledger.upsert(InstalledPackage {
            source: PkgSource::Scoop,
            id: "demo".to_owned(),
            name: "Demo".to_owned(),
            version: "1.0.0".to_owned(),
            app_id: "sc-demo".to_owned(),
            executable: "/tmp/demo.exe".to_owned(),
            subsystem: "console".to_owned(),
            installer_type: "scoop".to_owned(),
            commands: vec!["demo".to_owned()],
            installed_epoch: 1_700_000_000,
            checksum_verified: true,
            source_url: Some("https://example.com/demo.zip".to_owned()),
            bucket: Some("extras".to_owned()),
            version_code: 0,
            signer_sha256: None,
        });
        ledger.save(&ledger_path).expect("save ledger");
        let reloaded = PackageLedger::load(&ledger_path).expect("load ledger");
        assert_eq!(reloaded.find(PkgSource::Scoop, "demo").and_then(|p| p.bucket.as_deref()), Some("extras"));
    }
}
