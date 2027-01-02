// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native OS Scripted Game Installer Executor & Community Catalog Client.
//!
//! Executes Lutris-compatible JSON/YAML game installer scripts and built-in PC storefront
//! recipes natively inside NeoDesk's isolated runtime sandboxes — zero external Lutris binary
//! required.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use neodesk_compat_core::installer_script::{
    CatalogGame, InstallScript, ScriptFileSource, ScriptStep, ScriptVars, builtin_catalog_games,
    builtin_script_by_slug, parse_catalog_search_json, parse_installer_api_json, split_args,
};
use neodesk_compat_core::pe;
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, WindowsEngine, discover_installed_shortcuts, ensure_isolated_library_link, prefix_dir,
    render_desktop_entry, render_registry_patch_with_dpi, sanitize_app_id, save_manifest, sync_user_folder_links,
    write_registry_patch,
};
use neodesk_core::paths::{self, XdgDirs};

use crate::provision::{self, curl_download, extract_tar, extract_zip};

const CATALOG_SEARCH_API: &str = "https://lutris.net/api/games?search=";
const CATALOG_INSTALLERS_API: &str = "https://lutris.net/api/installers/";

/// Directory caching downloaded cover & banner artwork for NeoDesk Games.
#[must_use]
pub fn covers_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/covers")
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else if byte == b' ' {
            out.push_str("%20");
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Search built-in NeoDesk storefront scripts AND the live community game installer catalog.
/// Works offline (returns built-in verified scripts) and enriches with live results when online.
#[must_use]
pub fn search_community_catalog(query: &str) -> Vec<CatalogGame> {
    let mut results = builtin_catalog_games(query);
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return results;
    }
    let url = format!("{CATALOG_SEARCH_API}{}", percent_encode_query(trimmed));
    let Ok(out) = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-A",
            concat!("NeoDesk/", env!("CARGO_PKG_VERSION")),
            &url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return results;
    };
    if !out.status.success() {
        return results;
    }
    let remote = parse_catalog_search_json(&String::from_utf8_lossy(&out.stdout));
    let mut seen: std::collections::HashSet<String> = results.iter().map(|g| g.name.to_ascii_lowercase()).collect();
    for item in remote {
        if seen.insert(item.name.to_ascii_lowercase()) {
            results.push(item);
        }
    }
    results
}

/// Fetch installer script variants for `slug`, prioritizing verified built-in NeoDesk scripts
/// and appending live community scripts when online.
///
/// # Errors
/// Returns an error if neither a built-in script nor a live community script is available.
pub fn fetch_installers_for_slug(slug: &str) -> Result<Vec<InstallScript>, String> {
    let mut out = Vec::new();
    if let Some(builtin) = builtin_script_by_slug(slug) {
        out.push(builtin);
    }
    let clean_slug: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    if !clean_slug.is_empty() {
        let url = format!("{CATALOG_INSTALLERS_API}{clean_slug}");
        if let Ok(resp) = Command::new("curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "8",
                "--max-time",
                "15",
                "-A",
                concat!("NeoDesk/", env!("CARGO_PKG_VERSION")),
                &url,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            && resp.status.success()
            && let Ok(remote) = parse_installer_api_json(&String::from_utf8_lossy(&resp.stdout))
        {
            for script in remote {
                if !out.iter().any(|existing| existing.slug == script.slug) {
                    out.push(script);
                }
            }
        }
    }
    if out.is_empty() { Err(format!("No installer scripts available for '{slug}'.")) } else { Ok(out) }
}

/// Download cover art or banner image for `app_id` into NeoDesk's cover cache.
#[must_use]
pub fn download_cover_art(dirs: &XdgDirs, app_id: &str, url: &str) -> Option<PathBuf> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let ext = if url.to_ascii_lowercase().contains(".png") { "png" } else { "jpg" };
    let dest = covers_dir(dirs).join(format!("{}.{ext}", sanitize_app_id(app_id)));
    if curl_download(url, &dest).is_ok() && dest.is_file() { Some(dest) } else { None }
}

/// Execute a validated [`InstallScript`] natively inside an isolated NeoDesk game prefix,
/// returning the saved, ready-to-launch [`AppManifest`].
///
/// # Errors
/// Returns a descriptive error string if downloading required files, verifying sandbox paths,
/// or running a script step fails.
#[allow(clippy::too_many_lines)] // sequential script execution pipeline with clear step progress
pub fn execute_install_script<S: std::hash::BuildHasher>(
    dirs: &XdgDirs,
    script: &InstallScript,
    local_files: &HashMap<String, PathBuf, S>,
    progress: &mut dyn FnMut(&str),
) -> Result<AppManifest, String> {
    let app_id = sanitize_app_id(&script.game_slug);
    let pfx_root = prefix_dir(dirs, &app_id);
    let is_native_linux = script.runner == "linux";
    let gamedir = if is_native_linux { pfx_root.join("game") } else { pfx_root.join("pfx") };
    let cache_dir = pfx_root.join(".install-cache");

    fs::create_dir_all(&gamedir).map_err(|err| format!("create game dir: {err}"))?;
    fs::create_dir_all(&cache_dir).map_err(|err| format!("create install cache: {err}"))?;
    if !is_native_linux {
        ensure_isolated_library_link(&pfx_root).map_err(|err| format!("create isolated library: {err}"))?;
        sync_user_folder_links(&pfx_root, &dirs.home);
    }

    let started = SystemTime::now();
    let mut resolved_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file_spec in &script.files {
        match &file_spec.source {
            ScriptFileSource::Url { url, filename } => {
                let dest = cache_dir.join(filename);
                if !dest.is_file() {
                    progress(&format!("Downloading {filename}…"));
                    curl_download(url, &dest)?;
                }
                resolved_files.insert(file_spec.id.clone(), dest);
            }
            ScriptFileSource::LocalPrompt { prompt } => {
                let selected = local_files
                    .get(&file_spec.id)
                    .ok_or_else(|| format!("Please select the required file: {prompt}"))?;
                if !selected.is_file() {
                    return Err(format!("Selected file not found: {}", selected.display()));
                }
                let fname = selected.file_name().and_then(|n| n.to_str()).unwrap_or("installer.bin");
                let staged = cache_dir.join(fname);
                if selected != &staged {
                    fs::copy(selected, &staged).map_err(|err| format!("stage local file '{fname}': {err}"))?;
                }
                resolved_files.insert(file_spec.id.clone(), staged);
            }
        }
    }

    let vars = ScriptVars {
        gamedir: gamedir.clone(),
        cache: cache_dir.clone(),
        home: dirs.home.clone(),
        user: std::env::var("USER").unwrap_or_else(|_| "user".to_owned()),
        resolution_width: 1920,
        resolution_height: 1080,
        files: resolved_files,
    };

    let mut manifest = AppManifest {
        app_id: app_id.clone(),
        name: script.name.clone(),
        executable: String::new(),
        args: script.game.args.clone(),
        engine: if is_native_linux { WindowsEngine::Wine11 } else { WindowsEngine::GeProton },
        runner_version: script.wine.version.clone(),
        driver: GraphicsDriver::Wayland,
        dll_overrides: script.wine.overrides.clone(),
        extra_env: script.system.env.clone(),
        is_game: true,
        is_native_linux,
        source: Some("script".to_owned()),
        enable_dxvk: script.wine.dxvk,
        enable_vkd3d: script.wine.vkd3d,
        enable_esync: script.wine.esync,
        enable_fsync: script.wine.fsync,
        enable_gamemode: script.system.gamemode,
        gamescope_enabled: script.system.gamescope,
        show_fps_overlay: script.system.mangohud,
        ..AppManifest::default()
    };

    if !is_native_linux {
        let effective_dpi =
            neodesk_compat_core::prefix::resolve_effective_dpi(manifest.dpi, crate::primary_monitor_dpi());
        let reg = render_registry_patch_with_dpi(manifest.driver, crate::active_palette(dirs), effective_dpi);
        write_registry_patch(&pfx_root.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
    }

    let mut runtime_env = if is_native_linux { HashMap::new() } else { crate::build_windows_env(&manifest, &pfx_root) };
    let mut resolved_runner: Option<provision::ResolvedWindowsRunner> = None;

    for step in &script.steps {
        match step {
            ScriptStep::CreatePrefix { arch, description } => {
                if !is_native_linux {
                    progress(description.as_deref().unwrap_or("Preparing isolated game runtime…"));
                    if arch.eq_ignore_ascii_case("win32") {
                        runtime_env.insert("WINEARCH".to_owned(), "win32".to_owned());
                    }
                    let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
                    runtime_env.extend(runner.extra_env.clone());
                    crate::sync_registry_if_needed(&pfx_root, &runtime_env, runner.is_umu, progress);
                    resolved_runner = Some(runner);
                }
            }
            ScriptStep::SetRegedit { path, key, value, value_type, description } => {
                if !is_native_linux {
                    progress(description.as_deref().unwrap_or("Configuring game registry settings…"));
                    apply_regedit_entry(&pfx_root, &runtime_env, path, key, value, value_type.as_deref())?;
                }
            }
            ScriptStep::Winetricks { app, description } => {
                if !is_native_linux {
                    progress(description.as_deref().unwrap_or("Installing required runtime components…"));
                    let verbs: Vec<String> = app.split_whitespace().map(str::to_owned).collect();
                    if resolved_runner.is_none() {
                        let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
                        runtime_env.extend(runner.extra_env.clone());
                        crate::sync_registry_if_needed(&pfx_root, &runtime_env, runner.is_umu, progress);
                        resolved_runner = Some(runner);
                    }
                    provision::apply_runtime_components(dirs, &pfx_root, &verbs, &runtime_env, progress);
                    for v in verbs {
                        if !manifest.runtime_verbs.contains(&v) {
                            manifest.runtime_verbs.push(v);
                        }
                    }
                }
            }
            ScriptStep::WineExec { executable, args, working_dir, description, blocking } => {
                if !is_native_linux {
                    progress(description.as_deref().unwrap_or("Running game installer…"));
                    if resolved_runner.is_none() {
                        let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
                        runtime_env.extend(runner.extra_env.clone());
                        crate::sync_registry_if_needed(&pfx_root, &runtime_env, runner.is_umu, progress);
                        resolved_runner = Some(runner);
                    }
                    let runner = resolved_runner.as_ref().ok_or_else(|| "Windows runtime unavailable".to_owned())?;
                    let target = vars.resolve_contained(executable, true)?;
                    let is_msi = target.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));
                    let mut cmd = Command::new(&runner.program);
                    if is_msi {
                        cmd.args(["msiexec", "/i"]).arg(&target);
                    } else {
                        cmd.arg(&target);
                    }
                    if let Some(arg_str) = args {
                        for tok in split_args(&vars.expand(arg_str)) {
                            cmd.arg(tok);
                        }
                    }
                    if let Some(wd) = working_dir
                        && let Ok(wd_path) = vars.resolve_contained(wd, true)
                        && wd_path.is_dir()
                    {
                        cmd.current_dir(wd_path);
                    }
                    let mut child = cmd
                        .env_clear()
                        .envs(&runtime_env)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|err| format!("launch installer '{}': {err}", target.display()))?;
                    if *blocking {
                        let _ = child.wait();
                    }
                }
            }
            ScriptStep::WineServer { args } => {
                if !is_native_linux {
                    let flag = args.as_deref().unwrap_or("-w");
                    let _ = Command::new("wineserver")
                        .arg(flag)
                        .env_clear()
                        .envs(&runtime_env)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
            ScriptStep::Extract { file, dst, format, description } => {
                progress(description.as_deref().unwrap_or("Extracting game files…"));
                let src_path = vars.resolve_contained(file, true)?;
                let dst_path = vars.resolve_contained(dst, false)?;
                extract_archive_native(&src_path, &dst_path, format.as_deref())?;
            }
            ScriptStep::Move { src, dst } => {
                let src_path = vars.resolve_contained(src, true)?;
                let dst_path = vars.resolve_contained(dst, false)?;
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent).map_err(|err| format!("create move parent: {err}"))?;
                }
                if fs::rename(&src_path, &dst_path).is_err() {
                    copy_recursive(&src_path, &dst_path)?;
                    if src_path.is_dir() {
                        let _ = paths::remove_tree(&src_path);
                    } else {
                        let _ = fs::remove_file(&src_path);
                    }
                }
            }
            ScriptStep::Merge { src, dst } | ScriptStep::Copy { src, dst } => {
                let src_path = vars.resolve_contained(src, true)?;
                let dst_path = vars.resolve_contained(dst, false)?;
                copy_recursive(&src_path, &dst_path)?;
            }
            ScriptStep::ChmodX { file } => {
                let target = vars.resolve_contained(file, false)?;
                if target.is_file() {
                    let mut perms = fs::metadata(&target).map_err(|err| format!("stat chmodx: {err}"))?.permissions();
                    perms.set_mode(perms.mode() | 0o111);
                    fs::set_permissions(&target, perms).map_err(|err| format!("chmod +x: {err}"))?;
                }
            }
            ScriptStep::WriteFile { file, content } => {
                let dest = vars.resolve_contained(file, false)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|err| format!("create write_file parent: {err}"))?;
                }
                fs::write(&dest, vars.expand(content)).map_err(|err| format!("write file: {err}"))?;
            }
            ScriptStep::WriteJson { file, data, merge } => {
                let dest = vars.resolve_contained(file, false)?;
                write_or_merge_json(&dest, data, *merge)?;
            }
            ScriptStep::WriteConfig { file, section, key, value } => {
                let dest = vars.resolve_contained(file, false)?;
                write_ini_key(&dest, section, key, &vars.expand(value))?;
            }
            ScriptStep::Execute { file, args, working_dir } => {
                let target = vars.resolve_contained(file, true)?;
                if !target.is_file() {
                    return Err(format!("script executable not found: {}", target.display()));
                }
                let mut cmd = Command::new(&target);
                for arg in args {
                    cmd.arg(vars.expand(arg));
                }
                if let Some(wd) = working_dir
                    && let Ok(wd_path) = vars.resolve_contained(wd, false)
                    && wd_path.is_dir()
                {
                    cmd.current_dir(wd_path);
                }
                let status = cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map_err(|err| format!("execute step '{}': {err}", target.display()))?;
                if !status.success() {
                    return Err(format!("installer step '{}' exited with status {status}", target.display()));
                }
            }
        }
    }

    // Stage DXVK / VKD3D-Proton into Wine prefixes when requested by the script.
    if !is_native_linux {
        let mut gfx_verbs = Vec::new();
        if manifest.enable_dxvk {
            gfx_verbs.push("dxvk".to_owned());
        }
        if manifest.enable_vkd3d {
            gfx_verbs.push("vkd3d".to_owned());
        }
        if !gfx_verbs.is_empty() {
            provision::stage_graphics_dlls_if_needed(dirs, &pfx_root, &gfx_verbs, progress);
        }
    }

    // Resolve final game executable: explicit script `game.exe` first, else auto-discovered shortcut.
    progress("Finalizing game library entry & shortcuts…");
    let resolved_exe =
        if script.game.exe.is_empty() { None } else { vars.resolve_contained(&script.game.exe, false).ok() };
    if let Some(exe_path) = resolved_exe.filter(|p| p.exists() || is_native_linux) {
        manifest.executable = exe_path.to_string_lossy().into_owned();
        if let Some(ref wd) = script.game.working_dir
            && let Ok(wd_path) = vars.resolve_contained(wd, false)
        {
            manifest.working_dir = Some(wd_path);
        } else {
            manifest.working_dir = exe_path.parent().map(Path::to_path_buf);
        }
    } else if !is_native_linux {
        let shortcuts = discover_installed_shortcuts(&pfx_root, started);
        if let Some(primary) = shortcuts.first() {
            manifest.executable = primary.executable.to_string_lossy().into_owned();
            if manifest.args.is_empty() {
                manifest.args.clone_from(&primary.args);
            }
            manifest.working_dir.clone_from(&primary.working_dir);
        } else if !script.game.exe.is_empty() {
            manifest.executable = vars.expand(&script.game.exe);
        }
    }

    // Extract icon from executable or download community cover art.
    if !manifest.executable.is_empty()
        && let Ok(pe_info) = pe::inspect_path(Path::new(&manifest.executable))
        && let Some(icon) = pe_info.best_icon
        && let Ok(icon_path) = crate::write_extracted_icon(dirs, &manifest.app_id, &icon)
    {
        manifest.icon_path = Some(icon_path);
    }
    if let Some(ref cover_url) = script.cover_url {
        manifest.cover_path = download_cover_art(dirs, &manifest.app_id, cover_url);
    }

    let apps_dir = dirs.data_home.join("applications");
    let _ = fs::create_dir_all(&apps_dir);
    let desktop_path = apps_dir.join(format!("neodesk-win-{}.desktop", manifest.app_id));
    manifest.desktop_entry = Some(desktop_path.clone());
    let _ = fs::write(&desktop_path, render_desktop_entry(&manifest));
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    crate::open_files::refresh_later(&manifest.app_id);
    let _ = paths::remove_tree(&cache_dir);
    Ok(manifest)
}

fn apply_regedit_entry<S: std::hash::BuildHasher>(
    pfx_root: &Path,
    env: &HashMap<String, String, S>,
    path: &str,
    key: &str,
    value: &str,
    value_type: Option<&str>,
) -> Result<(), String> {
    let reg_path = pfx_root.join(".script-step.reg");
    let escaped_key = key.replace('\\', "\\\\").replace('"', "\\\"");
    let value_rhs = if value_type.is_some_and(|t| t.eq_ignore_ascii_case("REG_DWORD")) {
        let parsed = value.trim_start_matches("0x").parse::<u32>().unwrap_or(0);
        format!("dword:{parsed:08x}")
    } else {
        let escaped_val = value.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped_val}\"")
    };
    let body = format!("Windows Registry Editor Version 5.00\r\n\r\n[{path}]\r\n\"{escaped_key}\"={value_rhs}\r\n");
    fs::write(&reg_path, body).map_err(|err| format!("write regedit patch: {err}"))?;
    let headless = crate::headless_wine_env(env);
    let _ = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(&reg_path)
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    crate::run_wineserver_wait(&headless);
    let _ = fs::remove_file(&reg_path);
    Ok(())
}

fn extract_archive_native(src: &Path, dst: &Path, format_hint: Option<&str>) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|err| format!("create extract destination: {err}"))?;
    let hint = format_hint.unwrap_or_default().to_ascii_lowercase();
    let lower = src.to_string_lossy().to_ascii_lowercase();

    let ext_is = |want: &str| src.extension().is_some_and(|e| e.eq_ignore_ascii_case(want));
    if hint == "innoextract" || (hint.is_empty() && ext_is("exe")) {
        let status = Command::new("innoextract")
            .args(["-e", "-s", "-d"])
            .arg(dst)
            .arg(src)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|err| format!("run innoextract: {err}"))?;
        if status.success() {
            return Ok(());
        }
        return Err(format!("innoextract failed on '{}'", src.display()));
    }
    if hint == "zip" || ext_is("zip") {
        return extract_zip(src, dst);
    }
    if hint == "tar"
        || ext_is("tar")
        || ext_is("tgz")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.bz2")
    {
        return extract_tar(src, dst);
    }
    // 7z handles .7z, .rar, .cab, .iso, and self-extracting archives cleanly.
    let status = Command::new("7z")
        .args(["x", "-y", &format!("-o{}", dst.display())])
        .arg(src)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("run 7z extractor: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("could not extract archive '{}'", src.display())) }
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|err| format!("create dir '{}': {err}", dst.display()))?;
        for entry in fs::read_dir(src).map_err(|err| format!("read dir '{}': {err}", src.display()))?.flatten() {
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create parent dir: {err}"))?;
        }
        fs::copy(src, dst).map_err(|err| format!("copy '{}' -> '{}': {err}", src.display(), dst.display()))?;
        Ok(())
    }
}

fn write_or_merge_json(dest: &Path, payload: &serde_json::Value, merge: bool) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create json parent: {err}"))?;
    }
    let final_val = if merge
        && let Ok(existing_raw) = fs::read_to_string(dest)
        && let Ok(mut existing) = serde_json::from_str::<serde_json::Value>(&existing_raw)
        && let (Some(base), Some(patch)) = (existing.as_object_mut(), payload.as_object())
    {
        for (k, v) in patch {
            base.insert(k.clone(), v.clone());
        }
        existing
    } else {
        payload.clone()
    };
    let rendered = serde_json::to_string_pretty(&final_val).map_err(|err| format!("serialize json: {err}"))?;
    fs::write(dest, rendered).map_err(|err| format!("write json '{}': {err}", dest.display()))
}

fn write_ini_key(dest: &Path, section: &str, key: &str, value: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create ini parent: {err}"))?;
    }
    let existing = fs::read_to_string(dest).unwrap_or_default();
    let target_header = format!("[{section}]");
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let mut in_section = false;
    let mut found_section = false;
    let mut replaced = false;
    let mut insert_at = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_section && !replaced {
                insert_at = Some(idx);
            }
            in_section = trimmed.eq_ignore_ascii_case(&target_header);
            if in_section {
                found_section = true;
            }
        } else if in_section
            && let Some((lhs, _)) = trimmed.split_once('=')
            && lhs.trim().eq_ignore_ascii_case(key)
        {
            *line = format!("{key}={value}");
            replaced = true;
        }
    }

    if !replaced {
        if let Some(idx) = insert_at {
            lines.insert(idx, format!("{key}={value}"));
        } else if found_section {
            lines.push(format!("{key}={value}"));
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
                lines.push(String::new());
            }
            lines.push(target_header);
            lines.push(format!("{key}={value}"));
        }
    }

    let mut rendered = lines.join("\n");
    rendered.push('\n');
    fs::write(dest, rendered).map_err(|err| format!("write ini '{}': {err}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use neodesk_compat_core::installer_script::parse_script_file;

    #[test]
    fn executes_local_linux_game_script_end_to_end_with_copy_json_ini_and_chmodx() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().to_path_buf(),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: None,
        };
        let payload_bin = td.path().join("sample-game.sh");
        fs::write(&payload_bin, "#!/bin/sh\necho ok\n").expect("write payload");

        let yaml = r#"
name: Sample Native Game
game_slug: sample-native-game
version: Native Linux Script
runner: linux
files:
  - bin: "N/A:Select game binary"
game:
  exe: $GAMEDIR/bin/sample-game.sh
  args: "--windowed"
system:
  gamemode: true
  mangohud: true
  env:
    SDL_VIDEODRIVER: wayland
installer:
  - copy:
      src: bin
      dst: $GAMEDIR/bin/sample-game.sh
  - chmodx: $GAMEDIR/bin/sample-game.sh
  - write_json:
      file: $GAMEDIR/settings.json
      data: {"graphics": "ultra"}
  - write_config:
      file: $GAMEDIR/game.ini
      section: Display
      key: Fullscreen
      value: 1
"#;
        let script = parse_script_file(yaml).expect("parse script");
        let locals = HashMap::from([("bin".to_owned(), payload_bin)]);
        let mut logs = Vec::new();
        let manifest = execute_install_script(&dirs, &script, &locals, &mut |msg| logs.push(msg.to_owned()))
            .expect("execute script");

        assert_eq!(manifest.app_id, "sample-native-game");
        assert!(manifest.is_native_linux);
        assert!(manifest.is_game);
        assert!(manifest.show_fps_overlay);
        assert_eq!(manifest.extra_env.get("SDL_VIDEODRIVER").map(String::as_str), Some("wayland"));
        assert!(Path::new(&manifest.executable).is_file());
        let mode = fs::metadata(&manifest.executable).expect("stat").permissions().mode();
        assert_ne!(mode & 0o111, 0, "chmodx must set execute bit");

        let gamedir = prefix_dir(&dirs, "sample-native-game").join("game");
        let ini = fs::read_to_string(gamedir.join("game.ini")).expect("read ini");
        assert!(ini.contains("[Display]") && ini.contains("Fullscreen=1"));
        let json = fs::read_to_string(gamedir.join("settings.json")).expect("read json");
        assert!(json.contains("\"graphics\": \"ultra\""));
        assert!(manifest.desktop_entry.as_ref().is_some_and(|p| p.is_file()));
    }
}
