// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Linux-native `ClickOnce` deployer & updater for NeoDesk OS (`H55`).
//!
//! Bypasses Windows' notoriously fragile `dfsvc.exe` / `dfshim.dll` Wine deployment service by
//! natively parsing `.application` / `.appref-ms` / Visual Studio `setup.exe` bootstrappers,
//! fetching the `.exe.manifest` over native Linux TLS, verifying SHA-256 / SHA-1 digests in pure
//! Rust, and deploying all assemblies cleanly into `pfx/drive_c/Program Files/<AppName>/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use neodesk_compat_core::clickonce::{self, ClickOnceApplicationManifest, ClickOnceDeployment, ClickOnceFile};

/// Result of natively installing or updating a `ClickOnce` Windows application inside a prefix.
#[derive(Debug, Clone)]
pub struct InstalledClickOnce {
    /// Human-readable product name.
    pub name: String,
    /// Sanitized `app_id`.
    pub app_id: String,
    /// Installed entry-point `.exe` path inside `pfx/drive_c/Program Files/...`.
    pub executable: PathBuf,
    /// Optional command-line arguments from `<entryPoint><commandLine parameters="..."/>`.
    pub args: Vec<String>,
    /// Working directory containing the entry-point `.exe`.
    pub working_dir: PathBuf,
    /// Remote `<deploymentProvider>` URL saved for future automatic updates.
    pub deployment_url: String,
    /// Deployed version string.
    pub version: String,
}

/// Detect whether `source` is a `ClickOnce` deployment (`.application`, `.appref-ms`, or Visual
/// Studio `ClickOnce` `setup.exe` bootstrapper), and if so install/update all payload files
/// natively into `pfx/drive_c/Program Files/<ProductName>/`.
///
/// Returns `Ok(None)` when `source` is NOT a `ClickOnce` app so normal `.exe`/`.msi` flow proceeds.
///
/// # Errors
/// Returns a descriptive error string if fetching, parsing, verifying, or writing payload files fails.
pub fn install_clickonce_if_applicable(
    source: &Path,
    pfx: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<Option<InstalledClickOnce>, String> {
    let fallback_name = source.file_stem().and_then(|s| s.to_str()).unwrap_or("ClickOnce App");
    let deployment = if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("application")) {
        let local_bytes = fs::read(source).map_err(|e| format!("read {}: {e}", source.display()))?;
        let local_dep = clickonce::parse_deployment_manifest(&local_bytes, None, fallback_name)?;
        // Refresh from live `<deploymentProvider>` when reachable so updates stay current.
        if !local_dep.deployment_url.is_empty()
            && let Ok(remote_bytes) = fetch_url_bytes(&local_dep.deployment_url)
            && let Ok(remote_dep) =
                clickonce::parse_deployment_manifest(&remote_bytes, Some(&local_dep.deployment_url), fallback_name)
        {
            remote_dep
        } else {
            local_dep
        }
    } else if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("appref-ms")) {
        let bytes = fs::read(source).map_err(|e| format!("read {}: {e}", source.display()))?;
        let url = clickonce::parse_appref_ms(&bytes)
            .ok_or_else(|| format!("could not extract ClickOnce URL from {}", source.display()))?;
        progress("Fetching ClickOnce deployment manifest…");
        let xml = fetch_url_bytes(&url)?;
        clickonce::parse_deployment_manifest(&xml, Some(&url), fallback_name)?
    } else if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        // Only scan modest bootstrapper EXEs (< 16 MiB) for embedded Visual Studio ClickOnce config.
        let meta = fs::metadata(source).map_err(|e| format!("stat {}: {e}", source.display()))?;
        if meta.len() > 16 * 1024 * 1024 {
            return Ok(None);
        }
        let bytes = fs::read(source).map_err(|e| format!("read {}: {e}", source.display()))?;
        let Some(url) = clickonce::extract_bootstrapper_application_url(&bytes) else {
            return Ok(None);
        };
        progress(&format!("Detected ClickOnce bootstrapper — fetching manifest for {fallback_name}…"));
        let xml = fetch_url_bytes(&url)?;
        clickonce::parse_deployment_manifest(&xml, Some(&url), fallback_name)?
    } else {
        return Ok(None);
    };

    let installed = deploy_clickonce(&deployment, pfx, progress)?;
    Ok(Some(installed))
}

/// Deploy or incrementally update a parsed [`ClickOnceDeployment`] into `pfx`.
///
/// # Errors
/// Returns a descriptive error string on network, XML, digest, or filesystem failure.
pub fn deploy_clickonce(
    dep: &ClickOnceDeployment,
    pfx: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<InstalledClickOnce, String> {
    if dep.deployment_url.is_empty() {
        return Err(format!("ClickOnce manifest for {} has no deploymentProvider URL", dep.name));
    }
    let app_manifest_url = clickonce::resolve_relative_url(&dep.deployment_url, &dep.manifest_codebase);
    progress(&format!("Downloading {} {} application manifest…", dep.name, dep.version));
    let app_xml = fetch_url_bytes(&app_manifest_url)?;
    let app_manifest = clickonce::parse_application_manifest(&app_xml)?;

    let safe_dir_name = sanitize_dir_name(&dep.name);
    let install_dir = pfx.join("pfx/drive_c/Program Files").join(&safe_dir_name);
    fs::create_dir_all(&install_dir).map_err(|e| format!("create {}: {e}", install_dir.display()))?;

    download_payload_files(&app_manifest, &app_manifest_url, dep.map_file_extensions, &install_dir, progress)?;

    let _ = fs::write(pfx.join("clickonce-provider.txt"), format!("{}\n", dep.deployment_url));
    let _ = fs::write(pfx.join("clickonce-version.txt"), format!("{}\n", dep.version));

    let exe_path = install_dir.join(&app_manifest.entry_exe);
    if !exe_path.is_file() {
        return Err(format!("ClickOnce entry executable missing after deploy: {}", exe_path.display()));
    }
    let args = app_manifest.entry_args.split_whitespace().map(str::to_owned).collect();
    let working_dir = exe_path.parent().unwrap_or(&install_dir).to_path_buf();
    Ok(InstalledClickOnce {
        name: dep.name.clone(),
        app_id: dep.app_id.clone(),
        executable: exe_path,
        args,
        working_dir,
        deployment_url: dep.deployment_url.clone(),
        version: dep.version.clone(),
    })
}

fn download_payload_files(
    manifest: &ClickOnceApplicationManifest,
    app_manifest_url: &str,
    map_file_extensions: bool,
    install_dir: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let total = manifest.files.len();
    let pending: Vec<ClickOnceFile> = manifest
        .files
        .iter()
        .filter(|file| !file_matches_on_disk(&install_dir.join(&file.relative_path), file))
        .cloned()
        .collect();
    let skipped = total.saturating_sub(pending.len());
    if pending.is_empty() {
        progress(&format!("All {total} ClickOnce files already up to date."));
        return Ok(());
    }
    progress(&format!("Downloading {} of {total} ClickOnce files ({skipped} cached)…", pending.len()));

    let worker_count = pending.len().min(8);
    let queue = Arc::new(Mutex::new(pending.into_iter()));
    let done = Arc::new(AtomicUsize::new(skipped));
    let first_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let done = Arc::clone(&done);
            let first_error = Arc::clone(&first_error);
            handles.push(scope.spawn(move || {
                loop {
                    if first_error.lock().is_ok_and(|e| e.is_some()) {
                        break;
                    }
                    let next = queue.lock().ok().and_then(|mut it| it.next());
                    let Some(file) = next else {
                        break;
                    };
                    if let Err(err) = download_one_file(&file, app_manifest_url, map_file_extensions, install_dir) {
                        if let Ok(mut slot) = first_error.lock()
                            && slot.is_none()
                        {
                            *slot = Some(err);
                        }
                        break;
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        let mut last_reported = usize::MAX;
        while handles.iter().any(|h| !h.is_finished()) {
            let cur = done.load(Ordering::Relaxed);
            if cur != last_reported {
                progress(&format!("Downloading ClickOnce payload ({cur}/{total})…"));
                last_reported = cur;
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        for h in handles {
            let _ = h.join();
        }
    });

    if let Ok(mut slot) = first_error.lock()
        && let Some(err) = slot.take()
    {
        return Err(err);
    }
    progress(&format!("Verified all {total} ClickOnce files."));
    Ok(())
}

fn download_one_file(
    file: &ClickOnceFile,
    app_manifest_url: &str,
    map_file_extensions: bool,
    install_dir: &Path,
) -> Result<(), String> {
    let dest = install_dir.join(&file.relative_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let remote_rel =
        if map_file_extensions { format!("{}.deploy", file.relative_path) } else { file.relative_path.clone() };
    let url = clickonce::resolve_relative_url(app_manifest_url, &remote_rel);
    // Append `.neodesk-part` to the full filename (never `with_extension`, which collides
    // sibling stems like `Card.dll` and `Card.pdb` under parallel workers!).
    let mut part_name = dest.as_os_str().to_os_string();
    part_name.push(".neodesk-part");
    let tmp = PathBuf::from(part_name);

    let mut last_err = String::new();
    for attempt in 0..3 {
        match fetch_url_to_file(&url, &tmp) {
            Ok(()) if verify_digest(&tmp, file) => {
                fs::rename(&tmp, &dest).map_err(|e| format!("commit {}: {e}", dest.display()))?;
                return Ok(());
            }
            Ok(()) => {
                let _ = fs::remove_file(&tmp);
                last_err = format!("digest mismatch for ClickOnce file {}", file.relative_path);
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                last_err = err;
            }
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(500 * (attempt + 1)));
        }
    }
    Err(last_err)
}

fn file_matches_on_disk(path: &Path, expected: &ClickOnceFile) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if expected.size > 0 && meta.len() != expected.size {
        return false;
    }
    verify_digest(path, expected)
}

fn verify_digest(path: &Path, expected: &ClickOnceFile) -> bool {
    let (kind, want) = if let Some(ref b64) = expected.sha256_b64 {
        (glib::ChecksumType::Sha256, b64.as_str())
    } else if let Some(ref b64) = expected.sha1_b64 {
        (glib::ChecksumType::Sha1, b64.as_str())
    } else {
        return true;
    };
    let Ok(data) = fs::read(path) else {
        return false;
    };
    let Some(mut hasher) = glib::Checksum::new(kind) else {
        return true;
    };
    hasher.update(&data);
    let digest = hasher.digest();
    glib::base64_encode(&digest) == want
}

fn fetch_url_bytes(url: &str) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args(["-sSL", "--fail", "--retry", "3", "--connect-timeout", "15", "--max-time", "60", url])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("launch curl for {url}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("download {url} failed: {}", err.trim()));
    }
    Ok(out.stdout)
}

fn fetch_url_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let status = Command::new("curl")
        .args(["-sSL", "--fail", "--retry", "3", "--connect-timeout", "15", "--max-time", "600", "-o"])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("launch curl for {url}: {e}"))?;
    if !status.success() {
        return Err(format!("download {url} failed with status {status}"));
    }
    Ok(())
}

fn sanitize_dir_name(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { ' ' })
        .collect();
    let collapsed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() { "ClickOnce App".to_owned() } else { collapsed }
}
