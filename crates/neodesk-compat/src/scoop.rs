// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS `scoop` CLI package manager (`#186`).
//!
//! Uses official upstream Scoop buckets (`ScoopInstaller/Main`, `Extras`, etc.), verifies
//! cryptographic file hashes (`sha256`/`sha512`/`sha1`/`md5`), extracts packages into isolated
//! NeoDesk prefixes, exposes `bin` shims on `PATH`, and registers GUI `shortcuts` in the launcher.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use neodesk_compat_core::pkgmgr::{InstalledPackage, PackageLedger, PkgSource, package_app_id, package_ledger_path};
use neodesk_compat_core::scoop::{
    KNOWN_BUCKETS, ScoopBucket, ScoopBucketConfig, ScoopHash, ScoopHashAlgo, ScoopManifest, is_valid_scoop_name,
    parse_scoop_manifest,
};
use neodesk_core::paths::XdgDirs;

use crate::pkgmgr::{
    DiscoveredCandidate, TempWorkDir, compute_sha256_hex, copy_dir_recursive, curl_download_file, extract_archive_into,
    filename_from_url, finalize_pkg_registration, pick_primary_executable, pkgmgr_temp_dir,
    prepare_isolated_pkg_prefix, snapshot_prefix_exes, truncate_col, try_extract_inno_setup, uninstall_managed_package,
};

/// Reported `scoop --version` string.
pub const SCOOP_VERSION: &str = "0.5.3-neodesk";

const GIT: &str = "/usr/bin/git";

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
            let out = Command::new(tool).arg(path).output().map_err(|e| format!("run {tool}: {e}"))?;
            if !out.status.success() {
                return Err(format!("{tool} failed for {}", path.display()));
            }
            String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_ascii_lowercase()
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

fn stage_scoop_downloads(dirs: &XdgDirs, manifest: &ScoopManifest, install_root: &Path) -> Result<bool, String> {
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &format!("scoop-{}", manifest.id))?);
    let mut all_verified = !manifest.downloads.is_empty();

    for (idx, dl) in manifest.downloads.iter().enumerate() {
        let fname =
            dl.rename_to.clone().unwrap_or_else(|| filename_from_url(&dl.url, &format!("{}-{idx}.bin", manifest.id)));
        let dl_path = work.0.join(&fname);
        out_line(&format!("Downloading {} {} ({fname})...", manifest.id, manifest.version));
        curl_download_file(&dl.url, &dl_path)?;
        if let Some(ref hash) = dl.hash {
            verify_scoop_hash(&dl_path, hash)?;
        } else {
            all_verified = false;
        }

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
            let src = dl
                .extract_dir
                .as_deref()
                .map(|sub| stage.join(sub.replace('\\', "/")))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| stage.clone());
            copy_dir_recursive(&src, &target_dir)?;
        } else if is_scoop_archive(&dl_path) {
            extract_archive_into(&dl_path, &stage)?;
            let src = dl
                .extract_dir
                .as_deref()
                .map(|sub| stage.join(sub.replace('\\', "/")))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| stage.clone());
            copy_dir_recursive(&src, &target_dir)?;
        } else {
            fs::copy(&dl_path, target_dir.join(&fname)).map_err(|e| format!("install portable file {fname}: {e}"))?;
        }
    }
    Ok(all_verified)
}

fn install_scoop_manifest_recursive(
    dirs: &XdgDirs,
    cfg: &ScoopBucketConfig,
    manifest: &ScoopManifest,
    visited: &mut BTreeSet<String>,
) -> Result<InstalledPackage, String> {
    if !visited.insert(manifest.id.clone()) {
        return Err(format!("cyclic scoop dependency on '{}'", manifest.id));
    }

    // Install declared Scoop dependencies first (if not already present in ledger).
    let ledger_path = package_ledger_path(dirs);
    let ledger = PackageLedger::load(&ledger_path)?;
    for dep in &manifest.depends {
        let dep_id = dep.split('/').next_back().unwrap_or(dep).trim();
        if ledger.find(PkgSource::Scoop, dep_id).is_none()
            && let Ok(dep_manifest) = load_manifest_by_spec(dirs, cfg, dep)
        {
            let _ = install_scoop_manifest_recursive(dirs, cfg, &dep_manifest, visited)?;
        }
    }

    let display_name = manifest.shortcuts.first().map_or_else(|| manifest.id.clone(), |s| s.name.clone());
    let app_id = package_app_id(PkgSource::Scoop, &manifest.id);
    let (pfx, mut app_manifest, _env) = prepare_isolated_pkg_prefix(dirs, &app_id, &display_name, &[])?;
    let before = snapshot_prefix_exes(&pfx);
    let install_root = pfx.join("pfx/drive_c/Program Files").join(&manifest.id);
    let _ = fs::remove_dir_all(&install_root);
    fs::create_dir_all(&install_root).map_err(|e| format!("mkdir {}: {e}", install_root.display()))?;

    let all_verified = stage_scoop_downloads(dirs, manifest, &install_root)?;

    let mut explicit_bins: Vec<(String, PathBuf)> = Vec::new();
    for b in &manifest.bins {
        let candidate = install_root.join(&b.target);
        if candidate.is_file() {
            explicit_bins.push((b.alias.clone(), candidate));
        }
    }

    let after = snapshot_prefix_exes(&pfx);
    let mut candidates: Vec<DiscoveredCandidate> = after
        .keys()
        .filter(|p| !before.contains_key(*p) || p.starts_with(&install_root))
        .map(|p| DiscoveredCandidate {
            path: p.clone(),
            from_shortcut: false,
            from_explicit: explicit_bins.iter().any(|(_, bp)| bp == p),
        })
        .collect();
    for s in &manifest.shortcuts {
        let p = install_root.join(&s.target);
        if p.is_file() {
            candidates.push(DiscoveredCandidate { path: p, from_shortcut: true, from_explicit: false });
        }
    }
    let cmd_names: Vec<String> = explicit_bins.iter().map(|(alias, _)| alias.clone()).collect();

    let primary_exe = manifest
        .shortcuts
        .first()
        .map(|s| install_root.join(&s.target))
        .filter(|p| p.is_file())
        .or_else(|| explicit_bins.first().map(|(_, p)| p.clone()))
        .or_else(|| pick_primary_executable(&candidates, &manifest.id, &display_name, &cmd_names))
        .ok_or_else(|| format!("no runnable Windows executable found inside scoop package '{}'", manifest.id))?;

    app_manifest.args = manifest.shortcuts.first().and_then(|s| s.args.clone()).into_iter().collect();

    finalize_pkg_registration(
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
        all_verified,
        manifest.downloads.first().map(|d| d.url.clone()),
    )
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
    out_line("  uninstall <app>                 Uninstall Scoop package, shims, and launcher");
    out_line("  bucket list|known|add|rm ...    Manage Scoop buckets");
}

/// Top-level CLI entrypoint for `/usr/bin/scoop` (`neodesk-compat --scoop`).
#[must_use]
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
                let mut visited = BTreeSet::new();
                match install_scoop_manifest_recursive(dirs, &cfg, &manifest, &mut visited) {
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
                if let Ok(m) = load_manifest_by_spec(dirs, &cfg, &item.id)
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
                if let Ok(m) = load_manifest_by_spec(dirs, &cfg, &item.id)
                    && m.version != item.version
                {
                    let mut visited = BTreeSet::new();
                    match install_scoop_manifest_recursive(dirs, &cfg, &m, &mut visited) {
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
            let Some(spec) = rest.first() else {
                err_line("Usage: scoop uninstall <app>");
                return ExitCode::FAILURE;
            };
            match uninstall_managed_package(dirs, PkgSource::Scoop, spec) {
                Ok(rec) => {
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
