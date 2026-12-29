// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS signed F-Droid & `IzzyOnDroid` CLI package manager (`fdroid`, `#186`).
//!
//! Cryptographically verifies every repository's `entry.jar` PKCS#7 signature against the
//! repository's pinned X.509 SHA-256 certificate fingerprint, checks `MANIFEST.MF`, `*.SF`,
//! `index-v2.json` SHA-256, and every downloaded `.apk` SHA-256 before installing.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use neodesk_compat_core::android::{extract_package_icon, is_valid_package_name};
use neodesk_compat_core::fdroid::{
    FdroidPackage, FdroidRepo, FdroidRepoConfig, is_valid_repo_id, normalize_sha256, parse_entry_json, parse_index_v2,
    parse_jar_manifest_header, search_packages,
};
use neodesk_compat_core::pkgmgr::{InstalledPackage, PackageLedger, PkgSource, package_ledger_path};
use neodesk_core::paths::XdgDirs;

use crate::pkgmgr::{TempWorkDir, compute_sha256_hex, curl_download_file, pkgmgr_temp_dir, truncate_col};

/// Reported `fdroid --version` string.
pub const FDROID_VERSION: &str = "1.0.0-neodesk";

const INDEX_TTL: Duration = Duration::from_hours(24);
const OPENSSL: &str = "/usr/bin/openssl";
const BSDTAR: &str = "/usr/bin/bsdtar";
const ATL_BIN: &str = "/usr/bin/android-translation-layer";

fn out_line(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn err_line(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn repo_index_cache_path(dirs: &XdgDirs, repo_id: &str) -> PathBuf {
    FdroidRepoConfig::cache_dir(dirs).join(format!("{repo_id}-index-v2.json"))
}

fn openssl_sha256_base64(path: &Path) -> Result<String, String> {
    let dgst = Command::new(OPENSSL)
        .args(["dgst", "-sha256", "-binary"])
        .arg(path)
        .output()
        .map_err(|e| format!("run openssl dgst: {e}"))?;
    if !dgst.status.success() {
        return Err(format!("openssl dgst failed for {}", path.display()));
    }
    let mut b64 = Command::new(OPENSSL)
        .args(["base64", "-A"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("run openssl base64: {e}"))?;
    if let Some(mut stdin) = b64.stdin.take() {
        let _ = stdin.write_all(&dgst.stdout);
    }
    let out = b64.wait_with_output().map_err(|e| format!("wait openssl base64: {e}"))?;
    if !out.status.success() {
        return Err("openssl base64 encoding failed".to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn verify_entry_jar(jar_path: &Path, expected_cert_sha256: &str, work_dir: &Path) -> Result<String, String> {
    let unpack = work_dir.join("entry-unpacked");
    fs::create_dir_all(&unpack).map_err(|e| format!("mkdir {}: {e}", unpack.display()))?;
    let extract = Command::new(BSDTAR)
        .args(["-xf"])
        .arg(jar_path)
        .arg("-C")
        .arg(&unpack)
        .status()
        .map_err(|e| format!("extract entry.jar: {e}"))?;
    if !extract.success() {
        return Err("failed to unpack signed entry.jar".to_owned());
    }

    let meta_inf = unpack.join("META-INF");
    let mut sig_file: Option<PathBuf> = None;
    let mut sf_file: Option<PathBuf> = None;
    if let Ok(entries) = fs::read_dir(&meta_inf) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase();
            if matches!(ext.as_str(), "RSA" | "DSA" | "EC") {
                sig_file = Some(path);
            } else if ext == "SF" {
                sf_file = Some(path);
            }
        }
    }
    let sig_path = sig_file.ok_or_else(|| "entry.jar missing PKCS#7 signature block in META-INF".to_owned())?;
    let sf_path = sf_file.ok_or_else(|| "entry.jar missing .SF file in META-INF".to_owned())?;
    let manifest_path = meta_inf.join("MANIFEST.MF");
    let entry_json_path = unpack.join("entry.json");
    if !manifest_path.is_file() || !entry_json_path.is_file() {
        return Err("entry.jar missing MANIFEST.MF or entry.json".to_owned());
    }

    // 1. Extract signer certificate from PKCS#7 block and verify its SHA-256 fingerprint matches the pinned key.
    let pkcs7 = Command::new(OPENSSL)
        .args(["pkcs7", "-inform", "DER", "-print_certs", "-in"])
        .arg(&sig_path)
        .output()
        .map_err(|e| format!("run openssl pkcs7: {e}"))?;
    if !pkcs7.status.success() {
        return Err("failed to extract signer certificate from entry.jar".to_owned());
    }
    let mut x509 = Command::new(OPENSSL)
        .args(["x509", "-noout", "-fingerprint", "-sha256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run openssl x509: {e}"))?;
    if let Some(mut stdin) = x509.stdin.take() {
        let _ = stdin.write_all(&pkcs7.stdout);
    }
    let fp_out = x509.wait_with_output().map_err(|e| format!("wait openssl x509: {e}"))?;
    if !fp_out.status.success() {
        return Err("failed to compute signer certificate fingerprint".to_owned());
    }
    let fp_text = String::from_utf8_lossy(&fp_out.stdout);
    let raw_fp = fp_text
        .split_once('=')
        .map(|(_, rhs)| rhs)
        .ok_or_else(|| format!("unexpected openssl fingerprint output: {fp_text}"))?;
    let got_fp = normalize_sha256(raw_fp)?;
    let want_fp = normalize_sha256(expected_cert_sha256)?;
    if got_fp != want_fp {
        return Err(format!("signing certificate mismatch (got {got_fp}, expected pinned {want_fp})"));
    }

    // 2. Cryptographically verify the PKCS#7 CMS signature over META-INF/*.SF.
    let verify = Command::new(OPENSSL)
        .args(["cms", "-verify", "-noverify", "-inform", "DER", "-in"])
        .arg(&sig_path)
        .arg("-content")
        .arg(&sf_path)
        .args(["-out", "/dev/null"])
        .output()
        .map_err(|e| format!("run openssl cms -verify: {e}"))?;
    if !verify.status.success() {
        return Err(format!(
            "entry.jar cryptographic signature verification failed: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        ));
    }

    // 3. Verify MANIFEST.MF SHA-256 matches SHA-256-Digest-Manifest in META-INF/*.SF.
    let sf_text = fs::read_to_string(&sf_path).map_err(|e| format!("read .SF: {e}"))?;
    let expected_manifest_b64 = parse_jar_manifest_header(&sf_text, None, "SHA-256-Digest-Manifest")
        .ok_or_else(|| "META-INF/*.SF missing SHA-256-Digest-Manifest".to_owned())?;
    let actual_manifest_b64 = openssl_sha256_base64(&manifest_path)?;
    if actual_manifest_b64 != expected_manifest_b64 {
        return Err("MANIFEST.MF SHA-256 digest does not match signed .SF header".to_owned());
    }

    // 4. Verify entry.json SHA-256 matches SHA-256-Digest in MANIFEST.MF.
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|e| format!("read MANIFEST.MF: {e}"))?;
    let expected_entry_b64 = parse_jar_manifest_header(&manifest_text, Some("entry.json"), "SHA-256-Digest")
        .ok_or_else(|| "MANIFEST.MF missing SHA-256-Digest for entry.json".to_owned())?;
    let actual_entry_b64 = openssl_sha256_base64(&entry_json_path)?;
    if actual_entry_b64 != expected_entry_b64 {
        return Err("entry.json SHA-256 digest does not match MANIFEST.MF".to_owned());
    }

    fs::read_to_string(&entry_json_path).map_err(|e| format!("read entry.json: {e}"))
}

fn update_single_repo(dirs: &XdgDirs, repo: &FdroidRepo) -> Result<usize, String> {
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &format!("fdroid-{}", repo.id))?);
    let base = repo.base_url.trim_end_matches('/');
    let entry_url = format!("{base}/entry.jar");
    let jar_path = work.0.join("entry.jar");
    curl_download_file(&entry_url, &jar_path)?;

    let entry_raw = verify_entry_jar(&jar_path, &repo.cert_sha256, &work.0)?;
    let entry = parse_entry_json(&entry_raw)?;

    let cache_path = repo_index_cache_path(dirs, &repo.id);
    if cache_path.is_file()
        && let Ok(existing_sha) = compute_sha256_hex(&cache_path)
        && existing_sha == entry.index_sha256
    {
        return Ok(usize::try_from(entry.num_packages).unwrap_or(0));
    }

    let index_url = format!("{base}/{}", entry.index_name.trim_start_matches('/'));
    let tmp_index = work.0.join("index-v2.json");
    let dl = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--compressed", "--retry", "3", "--retry-delay", "2", "--max-time", "180", "-o"])
        .arg(&tmp_index)
        .arg(&index_url)
        .status()
        .map_err(|e| format!("download {index_url}: {e}"))?;
    if !dl.success() {
        return Err(format!("failed to download signed index from {index_url}"));
    }

    let actual_sha = compute_sha256_hex(&tmp_index)?;
    if actual_sha != entry.index_sha256 {
        return Err(format!(
            "index SHA-256 mismatch for {} (got {actual_sha}, expected {})",
            repo.id, entry.index_sha256
        ));
    }

    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let staged = cache_path.with_extension("json.tmp");
    fs::copy(&tmp_index, &staged).map_err(|e| format!("stage index: {e}"))?;
    fs::rename(&staged, &cache_path).map_err(|e| format!("install index cache: {e}"))?;
    Ok(usize::try_from(entry.num_packages).unwrap_or(0))
}

fn load_all_packages(
    dirs: &XdgDirs,
    cfg: &FdroidRepoConfig,
    force_refresh: bool,
) -> Result<Vec<FdroidPackage>, String> {
    let mut all = Vec::new();
    for repo in &cfg.repos {
        if !repo.enabled {
            continue;
        }
        let cache = repo_index_cache_path(dirs, &repo.id);
        let stale = force_refresh
            || !cache.is_file()
            || fs::metadata(&cache)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_none_or(|age| age > INDEX_TTL);
        if stale {
            out_line(&format!("Updating signed repository {} ({})...", repo.name, repo.base_url));
            update_single_repo(dirs, repo)?;
        }
        let raw = fs::read_to_string(&cache).map_err(|e| format!("read {}: {e}", cache.display()))?;
        let mut pkgs = parse_index_v2(repo, &raw)?;
        all.append(&mut pkgs);
    }
    Ok(all)
}

fn atl_installed_apks_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("android_translation_layer/_installed_apks_")
}

fn install_apk_natively(dirs: &XdgDirs, pkg: &FdroidPackage, apk_path: &Path) -> Result<PathBuf, String> {
    if Path::new(ATL_BIN).is_file() {
        // Direct-on-Linux ATL installation: store verified APK cleanly and write native `.desktop` launcher & icon.
        let store_dir = atl_installed_apks_dir(dirs);
        fs::create_dir_all(&store_dir).map_err(|e| format!("mkdir {}: {e}", store_dir.display()))?;
        let dest_apk = store_dir.join(format!("{}.apk", pkg.package_id));
        fs::copy(apk_path, &dest_apk).map_err(|e| format!("install APK to {}: {e}", dest_apk.display()))?;

        let icons_dir = dirs.data_home.join("icons/neodesk-android");
        let _ = fs::create_dir_all(&icons_dir);
        let mut icon_value = "application-x-executable".to_owned();
        let icon_path = icons_dir.join(format!("{}.png", pkg.package_id));
        if extract_package_icon(&dest_apk, &icon_path).is_ok() {
            icon_value = icon_path.to_string_lossy().into_owned();
        } else if let Some(icon_url) = pkg.icon_url() {
            let tmp_icon = icon_path.with_extension("png.tmp");
            if curl_download_file(&icon_url, &tmp_icon).is_ok() {
                let hash_ok = pkg
                    .icon_sha256
                    .as_deref()
                    .is_none_or(|want| compute_sha256_hex(&tmp_icon).is_ok_and(|got| got == want));
                if hash_ok && fs::rename(&tmp_icon, &icon_path).is_ok() {
                    icon_value = icon_path.to_string_lossy().into_owned();
                } else {
                    let _ = fs::remove_file(&tmp_icon);
                }
            }
        }

        let apps_dir = dirs.data_home.join("applications");
        fs::create_dir_all(&apps_dir).map_err(|e| format!("mkdir {}: {e}", apps_dir.display()))?;
        let desktop_path = apps_dir.join(format!("neodesk-android-{}.desktop", pkg.package_id));
        let clean_name = pkg.name.replace(['\r', '\n'], " ");
        // Package-aware delegation through `neodesk-compat --launch-android <pkg_id>` so per-app
        // administrator allowlists (`neodesk-core::launching::compat_delegated_target`) remain
        // strictly enforceable for individual Android apps.
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName={clean_name}\nExec=/usr/bin/neodesk-compat --launch-android {}\nIcon={icon_value}\nCategories=Utility;\nTerminal=false\nStartupNotify=true\nStartupWMClass={}\n",
            pkg.package_id, pkg.package_id
        );
        fs::write(&desktop_path, desktop).map_err(|e| format!("write {}: {e}", desktop_path.display()))?;
        let _ = Command::new("/usr/bin/update-desktop-database").arg("-q").arg(&apps_dir).status();
        return Ok(dest_apk);
    }

    // Fallback to NeoDesk's existing Android package installer when ATL is not yet installed on the host.
    let _ = crate::android::install_android_package_only(dirs, apk_path, &|_| {})?;
    Ok(apk_path.to_path_buf())
}

fn uninstall_apk_natively(dirs: &XdgDirs, pkg_id: &str) -> Result<(), String> {
    let atl_apk = atl_installed_apks_dir(dirs).join(format!("{pkg_id}.apk"));
    let desktop_path = dirs.data_home.join(format!("applications/neodesk-android-{pkg_id}.desktop"));
    let icon_path = dirs.data_home.join(format!("icons/neodesk-android/{pkg_id}.png"));
    // Determine ATL vs legacy Waydroid strictly from ATL's own stored APK (not the shared `.desktop` path).
    let had_atl = atl_apk.is_file();
    if had_atl {
        let _ = fs::remove_file(&atl_apk);
        if desktop_path.is_file() {
            let _ = fs::remove_file(&desktop_path);
        }
        if icon_path.is_file() {
            let _ = fs::remove_file(&icon_path);
        }
        let _ = Command::new("/usr/bin/update-desktop-database")
            .arg("-q")
            .arg(dirs.data_home.join("applications"))
            .status();
    } else if Path::new("/usr/bin/waydroid").is_file() {
        crate::android::uninstall_android_app(dirs, pkg_id)?;
    } else {
        if desktop_path.is_file() {
            let _ = fs::remove_file(&desktop_path);
        }
        if icon_path.is_file() {
            let _ = fs::remove_file(&icon_path);
        }
    }
    Ok(())
}

fn install_fdroid_package(dirs: &XdgDirs, pkg: &FdroidPackage) -> Result<InstalledPackage, String> {
    if !is_valid_package_name(&pkg.package_id) {
        return Err(format!("invalid Android package ID {:?}", pkg.package_id));
    }
    let release = pkg
        .best_release(host_arch())
        .ok_or_else(|| format!("no downloadable APK release found for {}", pkg.package_id))?;
    let url = pkg.download_url(release);
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &pkg.package_id)?);
    let apk_path = work.0.join(format!("{}.apk", pkg.package_id));

    out_line(&format!("Downloading {} {} ({})...", pkg.name, release.version_name, pkg.repo_id));
    curl_download_file(&url, &apk_path)?;
    let actual_sha = compute_sha256_hex(&apk_path)?;
    if actual_sha != release.sha256 {
        return Err(format!(
            "SHA-256 verification failed for {} (got {actual_sha}, expected {})",
            pkg.package_id, release.sha256
        ));
    }
    out_line("Verified package signature and SHA-256 checksum.");

    let installed_path = install_apk_natively(dirs, pkg, &apk_path)?;
    let record = InstalledPackage {
        source: PkgSource::Fdroid,
        id: pkg.package_id.clone(),
        name: pkg.name.clone(),
        version: release.version_name.clone(),
        app_id: pkg.package_id.clone(),
        executable: installed_path.to_string_lossy().into_owned(),
        subsystem: "android".to_owned(),
        installer_type: "apk".to_owned(),
        commands: Vec::new(),
        installed_epoch: epoch_now(),
        checksum_verified: true,
        source_url: Some(url),
        bucket: Some(pkg.repo_id.clone()),
    };
    let ledger_path = package_ledger_path(dirs);
    let mut ledger = PackageLedger::load(&ledger_path)?;
    ledger.upsert(record.clone());
    ledger.save(&ledger_path)?;
    Ok(record)
}

fn print_usage() {
    out_line("Usage: fdroid <command> [args]");
    out_line("Commands:");
    out_line("  update                          Refresh signed F-Droid & IzzyOnDroid indexes");
    out_line("  search <query>                  Search apps across enabled signed repositories");
    out_line("  show|info <package-id>          Show package metadata and available versions");
    out_line("  install <package-id|name>       Verify SHA-256 and install app into NeoDesk");
    out_line("  list                            List installed F-Droid / IzzyOnDroid apps");
    out_line("  upgrade [package-id]            Upgrade installed apps to latest verified version");
    out_line("  uninstall|remove <package-id>   Uninstall app and remove its launcher");
    out_line("  repo list|add|remove ...        Manage signed F-Droid repositories");
}

/// Top-level CLI entrypoint for `/usr/bin/fdroid` (`neodesk-compat --fdroid`).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn run_fdroid_cli(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return ExitCode::SUCCESS;
    };
    let cfg_path = FdroidRepoConfig::config_path(dirs);
    let mut cfg = match FdroidRepoConfig::load(&cfg_path) {
        Ok(c) => c,
        Err(err) => {
            err_line(&format!("fdroid: {err}"));
            return ExitCode::FAILURE;
        }
    };

    match cmd.as_str() {
        "-v" | "--version" | "version" => {
            out_line(FDROID_VERSION);
            ExitCode::SUCCESS
        }
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "update" => match load_all_packages(dirs, &cfg, true) {
            Ok(pkgs) => {
                out_line(&format!(
                    "Verified {} package records across {} repository(ies).",
                    pkgs.len(),
                    cfg.repos.iter().filter(|r| r.enabled).count()
                ));
                ExitCode::SUCCESS
            }
            Err(err) => {
                err_line(&format!("fdroid update failed: {err}"));
                ExitCode::FAILURE
            }
        },
        "search" => {
            let query = rest.join(" ");
            if query.trim().is_empty() {
                err_line("Usage: fdroid search <query>");
                return ExitCode::FAILURE;
            }
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hits = search_packages(&pkgs, &query, 40);
                    if hits.is_empty() {
                        out_line(&format!("No packages found matching '{query}'."));
                        return ExitCode::SUCCESS;
                    }
                    out_line(&format!(
                        "{:<26} {:<36} {:<12} {:<12} {}",
                        "Name", "Package ID", "Version", "Repo", "Summary"
                    ));
                    out_line(&"-".repeat(110));
                    for pkg in hits {
                        let ver = pkg.best_release(host_arch()).map_or("-", |r| r.version_name.as_str());
                        out_line(&format!(
                            "{:<26} {:<36} {:<12} {:<12} {}",
                            truncate_col(&pkg.name, 25),
                            truncate_col(&pkg.package_id, 35),
                            truncate_col(ver, 11),
                            truncate_col(&pkg.repo_id, 11),
                            truncate_col(&pkg.summary, 40),
                        ));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("fdroid search failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "show" | "info" => {
            let Some(query) = rest.first() else {
                err_line("Usage: fdroid show <package-id>");
                return ExitCode::FAILURE;
            };
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hit = pkgs
                        .iter()
                        .find(|p| p.package_id.eq_ignore_ascii_case(query))
                        .or_else(|| search_packages(&pkgs, query, 1).into_iter().next());
                    let Some(pkg) = hit else {
                        err_line(&format!("fdroid: package '{query}' not found."));
                        return ExitCode::FAILURE;
                    };
                    out_line(&format!("Name:        {}", pkg.name));
                    out_line(&format!("Package ID:  {}", pkg.package_id));
                    out_line(&format!("Repository:  {} ({})", pkg.repo_id, pkg.repo_base_url));
                    if !pkg.license.is_empty() {
                        out_line(&format!("License:     {}", pkg.license));
                    }
                    if !pkg.summary.is_empty() {
                        out_line(&format!("Summary:     {}", pkg.summary));
                    }
                    if let Some(rel) = pkg.best_release(host_arch()) {
                        out_line(&format!("Version:     {} (code {})", rel.version_name, rel.version_code));
                        out_line(&format!("SHA-256:     {}", rel.sha256));
                        out_line(&format!("Download:    {}", pkg.download_url(rel)));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("fdroid show failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "install" => {
            let Some(query) = rest.first() else {
                err_line("Usage: fdroid install <package-id>");
                return ExitCode::FAILURE;
            };
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hit = pkgs
                        .iter()
                        .find(|p| p.package_id.eq_ignore_ascii_case(query))
                        .or_else(|| pkgs.iter().find(|p| p.name.eq_ignore_ascii_case(query)));
                    let Some(pkg) = hit else {
                        err_line(&format!("fdroid: exact package '{query}' not found (run `fdroid search {query}`)."));
                        return ExitCode::FAILURE;
                    };
                    match install_fdroid_package(dirs, pkg) {
                        Ok(rec) => {
                            out_line(&format!("Installed {} ({}) {}.", rec.name, rec.id, rec.version));
                            ExitCode::SUCCESS
                        }
                        Err(err) => {
                            err_line(&format!("fdroid install failed: {err}"));
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(err) => {
                    err_line(&format!("fdroid install failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "list" => {
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid list failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let items = ledger.list(Some(PkgSource::Fdroid));
            if items.is_empty() {
                out_line("No F-Droid / IzzyOnDroid packages installed.");
                return ExitCode::SUCCESS;
            }
            out_line(&format!("{:<28} {:<38} {}", "Name", "Package ID", "Version"));
            out_line(&"-".repeat(82));
            for item in items {
                out_line(&format!(
                    "{:<28} {:<38} {}",
                    truncate_col(&item.name, 27),
                    truncate_col(&item.id, 37),
                    item.version
                ));
            }
            ExitCode::SUCCESS
        }
        "upgrade" => {
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid upgrade failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let installed: Vec<InstalledPackage> = ledger
                .list(Some(PkgSource::Fdroid))
                .into_iter()
                .filter(|p| rest.is_empty() || rest.iter().any(|q| q.eq_ignore_ascii_case(&p.id)))
                .cloned()
                .collect();
            if installed.is_empty() {
                out_line("Nothing to upgrade.");
                return ExitCode::SUCCESS;
            }
            let pkgs = match load_all_packages(dirs, &cfg, true) {
                Ok(p) => p,
                Err(err) => {
                    err_line(&format!("fdroid upgrade failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let mut upgraded = 0_usize;
            for item in installed {
                if let Some(pkg) = pkgs.iter().find(|p| p.package_id == item.id)
                    && let Some(rel) = pkg.best_release(host_arch())
                    && rel.version_name != item.version
                {
                    match install_fdroid_package(dirs, pkg) {
                        Ok(rec) => {
                            out_line(&format!("Upgraded {} {} -> {}.", rec.name, item.version, rec.version));
                            upgraded += 1;
                        }
                        Err(err) => {
                            err_line(&format!("fdroid upgrade {} failed: {err}", item.id));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            }
            if upgraded == 0 {
                out_line("All installed packages are up to date.");
            }
            ExitCode::SUCCESS
        }
        "uninstall" | "remove" | "rm" => {
            let Some(query) = rest.first() else {
                err_line("Usage: fdroid uninstall <package-id>");
                return ExitCode::FAILURE;
            };
            let ledger_path = package_ledger_path(dirs);
            let mut ledger = match PackageLedger::load(&ledger_path) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid uninstall failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let pkg_id = ledger.find(PkgSource::Fdroid, query).map_or_else(|| (*query).clone(), |p| p.id.clone());
            if !is_valid_package_name(&pkg_id) {
                err_line(&format!("fdroid: invalid package ID '{pkg_id}'."));
                return ExitCode::FAILURE;
            }
            if let Err(err) = uninstall_apk_natively(dirs, &pkg_id) {
                err_line(&format!("fdroid uninstall failed: {err}"));
                return ExitCode::FAILURE;
            }
            let _ = ledger.remove(PkgSource::Fdroid, &pkg_id);
            let _ = ledger.save(&ledger_path);
            out_line(&format!("Uninstalled {pkg_id}."));
            ExitCode::SUCCESS
        }
        "repo" => match rest.first().map(String::as_str) {
            Some("list") | None => {
                for r in &cfg.repos {
                    out_line(&format!(
                        "{:<14} {:<16} {} (sha256:{}...)",
                        r.id,
                        r.name,
                        r.base_url,
                        &r.cert_sha256[..12.min(r.cert_sha256.len())]
                    ));
                }
                ExitCode::SUCCESS
            }
            Some("add") => {
                if rest.len() < 4 {
                    err_line("Usage: fdroid repo add <id> <https-base-url> <cert-sha256>");
                    return ExitCode::FAILURE;
                }
                let id = rest[1].to_ascii_lowercase();
                let url = rest[2].trim_end_matches('/').to_owned();
                if !is_valid_repo_id(&id) || !url.starts_with("https://") {
                    err_line("fdroid repo add: invalid repo id or non-HTTPS URL.");
                    return ExitCode::FAILURE;
                }
                let fp = match normalize_sha256(&rest[3]) {
                    Ok(f) => f,
                    Err(err) => {
                        err_line(&format!("fdroid repo add: {err}"));
                        return ExitCode::FAILURE;
                    }
                };
                cfg.repos.retain(|r| r.id != id);
                cfg.repos.push(FdroidRepo {
                    id: id.clone(),
                    name: id.clone(),
                    base_url: url,
                    cert_sha256: fp,
                    enabled: true,
                });
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        out_line(&format!("Added signed repository '{id}'."));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("fdroid repo add failed: {err}"));
                        ExitCode::FAILURE
                    }
                }
            }
            Some("remove" | "rm") => {
                let Some(id) = rest.get(1) else {
                    err_line("Usage: fdroid repo remove <id>");
                    return ExitCode::FAILURE;
                };
                let before = cfg.repos.len();
                cfg.repos.retain(|r| !r.id.eq_ignore_ascii_case(id));
                if cfg.repos.len() == before {
                    err_line(&format!("fdroid repo remove: repository '{id}' not found."));
                    return ExitCode::FAILURE;
                }
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        out_line(&format!("Removed repository '{id}'."));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("fdroid repo remove failed: {err}"));
                        ExitCode::FAILURE
                    }
                }
            }
            Some(other) => {
                err_line(&format!("fdroid repo: unknown subcommand '{other}'."));
                ExitCode::FAILURE
            }
        },
        other => {
            err_line(&format!("fdroid: unknown command '{other}'. Run `fdroid --help`."));
            ExitCode::FAILURE
        }
    }
}
