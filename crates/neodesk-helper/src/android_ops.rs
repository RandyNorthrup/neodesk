// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged invisible Android runtime provisioning for `neodesk-helper` (`H46`):
//! - `android-init`: initializes Waydroid `LineageOS` + `GApps` images, enables `waydroid-container.service`,
//!   and configures seamless multi-window Wayland integration (`persist.waydroid.multi_windows=true`).
//! - `android-start`: ensures `waydroid-container.service` is active.
//! - `android-install-arm <libhoudini|libndk>`: installs Android 13 Intel `libhoudini` or AMD `libndk`
//!   ARM64/ARM32 binary translation cleanly into `/var/lib/waydroid/overlay/system/` and refreshes props.
//! - `android-install-splits <staging_dir>`: atomically installs split `.apk` files (`.xapk`/`.apkm`/`.apks`)
//!   inside the running container via `pm install-create` / `pm install-write` / `pm install-commit`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::{Environment, HelperError};

const WAYDROID: &str = "/usr/bin/waydroid";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const CURL: &str = "/usr/bin/curl";
const BSDTAR: &str = "/usr/bin/bsdtar";
const WAYDROID_DIR: &str = "/var/lib/waydroid";
const WAYDROID_CFG: &str = "/var/lib/waydroid/waydroid.cfg";
const WAYDROID_OVERLAY_SYS: &str = "/var/lib/waydroid/overlay/system";

const HOUDINI_13_URL: &str = "https://github.com/supremegamers/vendor_intel_proprietary_houdini/archive/2f8f088671182e17e67321e098e8411a3972a628.zip";
const HOUDINI_13_SUBDIR: &str = "vendor_intel_proprietary_houdini-2f8f088671182e17e67321e098e8411a3972a628/prebuilts";
const HOUDINI_INIT_RC: &str = r#"on early-init
    mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc

on property:ro.enable.native.bridge.exec=1
    exec -- /system/bin/sh -c "cat /system/etc/binfmt_misc/arm_exe > /proc/sys/fs/binfmt_misc/register"
    exec -- /system/bin/sh -c "cat /system/etc/binfmt_misc/arm_dyn > /proc/sys/fs/binfmt_misc/register"
    exec -- /system/bin/sh -c "cat /system/etc/binfmt_misc/arm64_exe > /proc/sys/fs/binfmt_misc/register"
    exec -- /system/bin/sh -c "cat /system/etc/binfmt_misc/arm64_dyn > /proc/sys/fs/binfmt_misc/register"
"#;

const NDK_13_URL: &str = "https://github.com/supremegamers/vendor_google_proprietary_ndk_translation-prebuilt/archive/68734c52556d3d7a6db34c603dd9276915c29f2f.zip";
const NDK_13_SUBDIR: &str =
    "vendor_google_proprietary_ndk_translation-prebuilt-68734c52556d3d7a6db34c603dd9276915c29f2f/prebuilts";

fn merge_waydroid_properties(cfg_path: &Path, props: &[(&str, &str)]) -> Result<(), HelperError> {
    let existing = fs::read_to_string(cfg_path).unwrap_or_default();
    let mut sections: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut current_sec = String::new();
    for raw in existing.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            sec.trim().clone_into(&mut current_sec);
            if !sections.iter().any(|(name, _)| name == &current_sec) {
                sections.push((current_sec.clone(), BTreeMap::new()));
            }
        } else if let Some((k, v)) = line.split_once('=') {
            if let Some((_, map)) = sections.iter_mut().find(|(name, _)| name == &current_sec) {
                map.insert(k.trim().to_owned(), v.trim().to_owned());
            } else {
                let mut map = BTreeMap::new();
                map.insert(k.trim().to_owned(), v.trim().to_owned());
                sections.push((current_sec.clone(), map));
            }
        }
    }
    if !sections.iter().any(|(name, _)| name == "properties") {
        sections.push(("properties".to_owned(), BTreeMap::new()));
    }
    if let Some((_, map)) = sections.iter_mut().find(|(name, _)| name == "properties") {
        for &(k, v) in props {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    let mut out = String::new();
    for (sec, map) in sections {
        if !sec.is_empty() {
            out.push('[');
            out.push_str(&sec);
            out.push_str("]\n");
        }
        for (k, v) in map {
            out.push_str(&k);
            out.push_str(" = ");
            out.push_str(&v);
            out.push('\n');
        }
        out.push('\n');
    }
    fs::write(cfg_path, out)?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), HelperError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path)?;
            let _ = fs::remove_file(&dst_path);
            std::os::unix::fs::symlink(target, &dst_path)?;
        } else if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
            let mode = meta.permissions().mode();
            let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

fn run_checked(prog: &str, args: &[&str]) -> Result<String, HelperError> {
    if !Path::new(prog).is_file() {
        return Err(HelperError::Failed(format!("required runtime binary {prog} is not installed")));
    }
    let out = Command::new(prog).args(args).output()?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(HelperError::Failed(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{prog} exited with {}", out.status.code().unwrap_or(1))
        }))
    }
}

/// Initialize the invisible native Android runtime container with `GApps` and seamless multi-window integration.
pub(crate) fn android_init(_env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !Path::new(WAYDROID).is_file() {
        return Err(HelperError::Failed("Android runtime package (waydroid) is not installed.".to_owned()));
    }
    let sys_img = Path::new(WAYDROID_DIR).join("images/system.img");
    if !sys_img.is_file() {
        run_checked(WAYDROID, &["init", "-s", "GAPPS", "-f"])?;
    }
    let cfg = Path::new(WAYDROID_CFG);
    if cfg.is_file() {
        merge_waydroid_properties(
            cfg,
            &[
                ("persist.waydroid.multi_windows", "true"),
                ("persist.waydroid.uevent", "true"),
                ("persist.waydroid.cursor_on_subsurface", "true"),
                ("persist.waydroid.invert_colors", "false"),
            ],
        )?;
        let _ = run_checked(WAYDROID, &["upgrade", "-o"]);
    }
    run_checked(SYSTEMCTL, &["enable", "--now", "waydroid-container.service"])?;
    let _ = writeln!(std::io::stdout(), "Native Android runtime initialized and active.");
    Ok(())
}

/// Ensure the background container service is active (recovering cleanly if stuck in FROZEN state).
pub(crate) fn android_start(_env: &mut Environment<'_>) -> Result<(), HelperError> {
    let status = run_checked(WAYDROID, &["status"]).unwrap_or_default();
    if status.contains("Container:\tFROZEN") || status.contains("Container: FROZEN") {
        let _ = run_checked(WAYDROID, &["container", "stop"]);
        let _ = run_checked(SYSTEMCTL, &["restart", "waydroid-container.service"]);
    } else {
        run_checked(SYSTEMCTL, &["start", "waydroid-container.service"])?;
    }
    let _ = writeln!(std::io::stdout(), "Native Android container active.");
    Ok(())
}

/// Resize the running Android task for `package_name` to `(0, 0, width, height)` physical pixels so it fills its
/// tiled NeoDesk Wayland window edge-to-edge without freeform pillarbox offset.
pub(crate) fn android_fit_window(
    package_name: &str,
    width_raw: &str,
    height_raw: &str,
    _env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    if package_name.is_empty()
        || package_name.len() > 200
        || !package_name.contains('.')
        || !package_name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
    {
        return Err(HelperError::Refused(format!("invalid Android package name {package_name:?}")));
    }
    let width: u32 = width_raw
        .parse()
        .ok()
        .filter(|&v| (200..=16384).contains(&v))
        .ok_or_else(|| HelperError::Refused(format!("invalid window width {width_raw:?}")))?;
    let height: u32 = height_raw
        .parse()
        .ok()
        .filter(|&v| (200..=16384).contains(&v))
        .ok_or_else(|| HelperError::Refused(format!("invalid window height {height_raw:?}")))?;

    let dump = run_checked(WAYDROID, &["shell", "--", "dumpsys", "activity", "activities"])?;
    let Some(task_id) = find_task_id_for_package(&dump, package_name) else {
        return Ok(()); // task not visible yet; harmless no-op
    };
    let w_s = width.to_string();
    let h_s = height.to_string();
    let _ = run_checked(WAYDROID, &["shell", "--", "am", "task", "resize", &task_id, "0", "0", &w_s, &h_s]);
    let _ = writeln!(std::io::stdout(), "Fitted {package_name} task #{task_id} to {width}x{height}.");
    Ok(())
}

fn find_task_id_for_package(dumpsys: &str, package_name: &str) -> Option<String> {
    let needle = format!(":{package_name}");
    for line in dumpsys.lines() {
        if line.contains("Task{")
            && line.contains(&needle)
            && let Some(hash_pos) = line.find('#')
        {
            let digits: String = line[hash_pos + 1..].chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                return Some(digits);
            }
        }
    }
    None
}

/// Provision Android 13 ARM64/ARM32 binary translation (`libhoudini` on Intel or `libndk` on AMD) into the Waydroid
/// overlay cleanly in pure Rust (zero external Python script dependency).
pub(crate) fn android_install_arm(translator: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (url, subdir, props): (&str, &str, &[(&str, &str)]) = match translator {
        "libhoudini" => (
            HOUDINI_13_URL,
            HOUDINI_13_SUBDIR,
            &[
                ("ro.product.cpu.abilist", "x86_64,x86,arm64-v8a,armeabi-v7a,armeabi"),
                ("ro.product.cpu.abilist32", "x86,armeabi-v7a,armeabi"),
                ("ro.product.cpu.abilist64", "x86_64,arm64-v8a"),
                ("ro.dalvik.vm.native.bridge", "libhoudini.so"),
                ("ro.enable.native.bridge.exec", "1"),
                ("ro.dalvik.vm.isa.arm", "x86"),
                ("ro.dalvik.vm.isa.arm64", "x86_64"),
            ],
        ),
        "libndk" => (
            NDK_13_URL,
            NDK_13_SUBDIR,
            &[
                ("ro.product.cpu.abilist", "x86_64,x86,arm64-v8a,armeabi-v7a,armeabi"),
                ("ro.product.cpu.abilist32", "x86,armeabi-v7a,armeabi"),
                ("ro.product.cpu.abilist64", "x86_64,arm64-v8a"),
                ("ro.dalvik.vm.native.bridge", "libndk_translation.so"),
                ("ro.enable.native.bridge.exec", "1"),
                ("ro.vendor.enable.native.bridge.exec", "1"),
                ("ro.vendor.enable.native.bridge.exec64", "1"),
                ("ro.ndk_translation.version", "0.2.3"),
                ("ro.dalvik.vm.isa.arm", "x86"),
                ("ro.dalvik.vm.isa.arm64", "x86_64"),
            ],
        ),
        other => {
            return Err(HelperError::Refused(format!(
                "unsupported ARM translator {other:?} (expected libhoudini or libndk)"
            )));
        }
    };

    let cfg = Path::new(WAYDROID_CFG);
    if !cfg.is_file() {
        return Err(HelperError::Failed("Android runtime is not initialized yet — run android-init first.".to_owned()));
    }

    let work = PathBuf::from(format!("/var/tmp/neodesk-arm-{translator}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let archive = work.join("translator.zip");
    let extract_dir = work.join("unpack");
    fs::create_dir_all(&extract_dir)?;

    let dl_res =
        run_checked(CURL, &["-fsSL", "--retry", "3", "--connect-timeout", "20", "-o", &archive.to_string_lossy(), url]);
    if let Err(err) = dl_res {
        let _ = fs::remove_dir_all(&work);
        return Err(err);
    }

    if let Err(err) = run_checked(BSDTAR, &["-xf", &archive.to_string_lossy(), "-C", &extract_dir.to_string_lossy()]) {
        let _ = fs::remove_dir_all(&work);
        return Err(err);
    }

    let prebuilts = extract_dir.join(subdir);
    if !prebuilts.is_dir() {
        let _ = fs::remove_dir_all(&work);
        return Err(HelperError::Failed(format!(
            "archive missing expected prebuilts directory {}",
            prebuilts.display()
        )));
    }

    let overlay_sys = Path::new(WAYDROID_OVERLAY_SYS);
    fs::create_dir_all(overlay_sys)?;
    copy_dir_recursive(&prebuilts, overlay_sys)?;

    if translator == "libhoudini" {
        let init_rc = overlay_sys.join("etc/init/houdini.rc");
        if let Some(parent) = init_rc.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&init_rc, HOUDINI_INIT_RC)?;
        let _ = fs::set_permissions(&init_rc, fs::Permissions::from_mode(0o644));
        for rel in ["bin/houdini", "bin/houdini64"] {
            let p = overlay_sys.join(rel);
            if p.is_file() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
            }
        }
    } else {
        for rel in
            ["bin/ndk_translation_program_runner_binfmt_misc", "bin/ndk_translation_program_runner_binfmt_misc_arm64"]
        {
            let p = overlay_sys.join(rel);
            if p.is_file() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
            }
        }
    }

    let _ = fs::remove_dir_all(&work);
    merge_waydroid_properties(cfg, props)?;
    // Apply overlay & properties cleanly into waydroid_base.prop and restart container.
    let _ = run_checked(WAYDROID, &["upgrade", "-o"]);
    let _ = run_checked(SYSTEMCTL, &["restart", "waydroid-container.service"]);
    let _ = writeln!(std::io::stdout(), "Installed ARM64/ARM32 translator ({translator}) cleanly.");
    Ok(())
}

/// Atomically install a folder of split `.apk` files (`.xapk`/`.apkm`/`.apks`) into the running Android container
/// via `pm install-create` → `pm install-write` → `pm install-commit`.
pub(crate) fn android_install_splits(staging_dir_raw: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    if staging_dir_raw.is_empty()
        || !staging_dir_raw.starts_with('/')
        || Path::new(staging_dir_raw).components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(HelperError::Refused(format!("invalid split APK staging directory {staging_dir_raw:?}")));
    }
    let staging = fs::canonicalize(staging_dir_raw)
        .map_err(|err| HelperError::Refused(format!("staging directory not accessible: {err}")))?;
    if !staging.is_dir() {
        return Err(HelperError::Refused("staging path is not a directory".to_owned()));
    }
    let mut apks: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&staging)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("apk")) {
            apks.push(p);
        }
    }
    apks.sort();
    if apks.is_empty() {
        return Err(HelperError::Refused("no .apk files found in staging directory".to_owned()));
    }

    let total_size: u64 = apks.iter().filter_map(|p| fs::metadata(p).ok().map(|m| m.len())).sum();
    let total_str = total_size.to_string();
    let create_out = run_checked(WAYDROID, &["shell", "--", "pm", "install-create", "-r", "-S", &total_str])?;
    let session_id = parse_pm_session_id(&create_out)
        .ok_or_else(|| HelperError::Failed(format!("pm install-create failed: {create_out}")))?;

    for (idx, apk) in apks.iter().enumerate() {
        let size = fs::metadata(apk)?.len();
        let size_str = size.to_string();
        let split_name = format!("split_{idx}.apk");
        let file = fs::File::open(apk)?;
        let out = Command::new(WAYDROID)
            .args(["shell", "--", "pm", "install-write", "-S", &size_str, &session_id, &split_name, "-"])
            .stdin(file)
            .output()?;
        if !out.status.success() {
            let _ = run_checked(WAYDROID, &["shell", "--", "pm", "install-abandon", &session_id]);
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(HelperError::Failed(format!("pm install-write failed on {}: {err}", apk.display())));
        }
    }

    let commit_out = run_checked(WAYDROID, &["shell", "--", "pm", "install-commit", &session_id])?;
    if !commit_out.contains("Success") {
        let _ = run_checked(WAYDROID, &["shell", "--", "pm", "install-abandon", &session_id]);
        return Err(HelperError::Failed(format!("pm install-commit failed: {commit_out}")));
    }
    let _ = writeln!(std::io::stdout(), "Installed {} split APK(s) cleanly.", apks.len());
    Ok(())
}

fn parse_pm_session_id(output: &str) -> Option<String> {
    let start = output.find('[')?;
    let end = output[start + 1..].find(']')?;
    let id = output[start + 1..start + 1 + end].trim();
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unknown_arm_translators_and_parses_pm_session_id() {
        let mut runner = |_cmd: &[&str]| 0;
        let mut env = Environment::system(&mut runner);
        assert!(matches!(android_install_arm("evil;rm", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_install_splits("../etc", &mut env), Err(HelperError::Refused(_))));

        assert_eq!(parse_pm_session_id("Success: created install session [184920341]"), Some("184920341".to_owned()));
        assert_eq!(parse_pm_session_id("Failure: error"), None);
    }

    #[test]
    fn merges_waydroid_properties_cleanly_preserving_existing_sections() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg = tmp.path().join("waydroid.cfg");
        fs::write(&cfg, "[waydroid]\narch = x86_64\n\n[properties]\npersist.waydroid.uevent = true\n").unwrap();
        merge_waydroid_properties(
            &cfg,
            &[("persist.waydroid.multi_windows", "true"), ("ro.dalvik.vm.native.bridge", "libhoudini.so")],
        )
        .expect("merge");
        let text = fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("[waydroid]"));
        assert!(text.contains("arch = x86_64"));
        assert!(text.contains("persist.waydroid.multi_windows = true"));
        assert!(text.contains("ro.dalvik.vm.native.bridge = libhoudini.so"));
    }

    #[test]
    fn houdini_init_rc_never_uses_echo_with_hex_escapes() {
        // mksh/toybox `echo` decodes `\x00` into a literal NUL byte, truncating binfmt_misc magic
        // to `7f454c46020101` (every 64-bit ELF on Linux). `cat /system/etc/binfmt_misc/*` passes
        // literal `\x..` escapes verbatim to the kernel.
        assert!(!HOUDINI_INIT_RC.contains("echo "));
        assert!(!HOUDINI_INIT_RC.contains("\\x00"));
        assert!(HOUDINI_INIT_RC.contains("cat /system/etc/binfmt_misc/arm64_exe"));
    }
}
