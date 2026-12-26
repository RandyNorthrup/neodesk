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
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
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
const WAYDROID_OVERLAY_VND: &str = "/var/lib/waydroid/overlay/vendor";
const DEBUGFS: &str = "/usr/bin/debugfs";
const NEODESK_BT_HAL_BIN: &str = "/usr/lib/neodesk/android.hardware.bluetooth@1.1-service.neodesk";
const NEODESK_ANDROID_CACHE_DIR: &str = "/usr/share/neodesk/android";
const AOSP13_X86_64_IMG_URL: &str = "https://dl.google.com/android/repository/sys-img/android/x86_64-33_r02.zip";
const AOSP13_ARM64_IMG_URL: &str = "https://dl.google.com/android/repository/sys-img/android/arm64-v8a-33_r02.zip";

const BT_HAL_INIT_RC: &str = "service vendor.bluetooth-1-1-neodesk /vendor/bin/hw/android.hardware.bluetooth@1.1-service.neodesk\n    class hal\n    user root\n    group bluetooth system\n";

const BT_HAL_VINTF_XML: &str = r#"<manifest version="1.0" type="device">
    <hal format="hidl">
        <name>android.hardware.bluetooth</name>
        <transport>hwbinder</transport>
        <version>1.1</version>
        <interface>
            <name>IBluetoothHci</name>
            <instance>default</instance>
        </interface>
    </hal>
</manifest>
"#;

const BT_FEATURE_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<permissions>
    <feature name="android.hardware.bluetooth" />
</permissions>
"#;

const BT_LE_FEATURE_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<permissions>
    <feature name="android.hardware.bluetooth_le" />
</permissions>
"#;

const BT_DEFAULT_PERMS_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<exceptions>
    <exception package="com.android.bluetooth">
        <permission name="android.permission.BLUETOOTH_CONNECT" fixed="false" />
        <permission name="android.permission.BLUETOOTH_SCAN" fixed="false" />
        <permission name="android.permission.BLUETOOTH_ADVERTISE" fixed="false" />
        <permission name="android.permission.ACCESS_FINE_LOCATION" fixed="false" />
        <permission name="android.permission.ACCESS_COARSE_LOCATION" fixed="false" />
        <permission name="android.permission.POST_NOTIFICATIONS" fixed="false" />
    </exception>
</exceptions>
"#;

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
pub(crate) fn android_init(env: &mut Environment<'_>) -> Result<(), HelperError> {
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
    // Provision native Bluetooth/BLE passthrough overlay when the static HAL binary is installed.
    if Path::new(NEODESK_BT_HAL_BIN).is_file() {
        let _ = android_enable_bluetooth(env);
    }
    let _ = writeln!(std::io::stdout(), "Native Android runtime initialized and active.");
    Ok(())
}

fn write_overlay_file(path: &Path, content: &[u8], mode: u32) -> Result<(), HelperError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    Ok(())
}

/// Locate the byte offset and byte length of the dynamic `system` ext4 partition inside an AOSP
/// emulator GPT + LP (`super`) disk image (`x86_64/system.img` or `arm64-v8a/system.img`).
fn parse_lp_system_partition(img: &Path) -> Result<(u64, u64), HelperError> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    const SUPER_OFF: u64 = 4096 * 512;
    const META_OFF: u64 = SUPER_OFF + 12288;
    let mut f = fs::File::open(img)?;
    f.seek(SeekFrom::Start(META_OFF))?;
    let mut hdr = [0_u8; 128];
    f.read_exact(&mut hdr)?;
    let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if magic != 0x414C_5030 {
        return Err(HelperError::Failed(format!("unexpected Android LP metadata magic 0x{magic:08x}")));
    }
    let hdr_sz = u64::from(u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]));
    let part_off = u64::from(u32::from_le_bytes([hdr[80], hdr[81], hdr[82], hdr[83]]));
    let part_n = usize::try_from(u32::from_le_bytes([hdr[84], hdr[85], hdr[86], hdr[87]])).unwrap_or(0);
    let part_sz = usize::try_from(u32::from_le_bytes([hdr[88], hdr[89], hdr[90], hdr[91]])).unwrap_or(0);
    let ext_off = u64::from(u32::from_le_bytes([hdr[92], hdr[93], hdr[94], hdr[95]]));
    let ext_n = usize::try_from(u32::from_le_bytes([hdr[96], hdr[97], hdr[98], hdr[99]])).unwrap_or(0);
    let ext_sz = usize::try_from(u32::from_le_bytes([hdr[100], hdr[101], hdr[102], hdr[103]])).unwrap_or(0);
    if part_sz < 52 || ext_sz < 24 || part_n > 64 || ext_n > 256 {
        return Err(HelperError::Failed("invalid Android LP partition table geometry".to_owned()));
    }

    let mut parts_buf = vec![0_u8; part_n * part_sz];
    f.seek(SeekFrom::Start(META_OFF + hdr_sz + part_off))?;
    f.read_exact(&mut parts_buf)?;
    let mut exts_buf = vec![0_u8; ext_n * ext_sz];
    f.seek(SeekFrom::Start(META_OFF + hdr_sz + ext_off))?;
    f.read_exact(&mut exts_buf)?;

    for i in 0..part_n {
        let p = &parts_buf[i * part_sz..(i + 1) * part_sz];
        let name_end = p[..36].iter().position(|&b| b == 0).unwrap_or(36);
        let name = std::str::from_utf8(&p[..name_end]).unwrap_or("");
        if name == "system" {
            let first_ext = usize::try_from(u32::from_le_bytes([p[40], p[41], p[42], p[43]])).unwrap_or(0);
            let num_ext = usize::try_from(u32::from_le_bytes([p[44], p[45], p[46], p[47]])).unwrap_or(0);
            if num_ext == 0 || first_ext >= ext_n {
                break;
            }
            let e = &exts_buf[first_ext * ext_sz..(first_ext + 1) * ext_sz];
            let num_sectors = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
            let target_sector = u64::from_le_bytes([e[12], e[13], e[14], e[15], e[16], e[17], e[18], e[19]]);
            return Ok((SUPER_OFF + target_sector * 512, num_sectors * 512));
        }
    }
    Err(HelperError::Failed("Android LP metadata did not contain a system partition".to_owned()))
}

/// Patch Android 13 Fluoride/GD `Alarm` and `RepeatingAlarm` `timerfd_create(CLOCK_BOOTTIME_ALARM, 0)`
/// call sites in `libbluetooth_jni.so` to use `CLOCK_BOOTTIME` (`7`) instead of `CLOCK_BOOTTIME_ALARM` (`9`).
///
/// Waydroid's `/system/bin/init` deliberately drops `CAP_WAKE_ALARM` from `CapBnd` so Android alarms
/// cannot wake a suspended Linux laptop; without this fix `timerfd_create(9, 0)` returns `EPERM` and
/// aborts `com.android.bluetooth` during stack initialization.
fn patch_bt_jni_clock_boottime(data: &mut [u8]) -> usize {
    // x86_64: `mov $0x9, %edi; xor %esi, %esi; call ...` (bf 09 00 00 00 31 f6 e8)
    // Preceded by `mov %rsi, 0x8(%rdi)` (48 89 77 08) in both Alarm::Alarm and RepeatingAlarm::RepeatingAlarm.
    const X86_SIG: [u8; 12] = [0x48, 0x89, 0x77, 0x08, 0xbf, 0x09, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8];
    let mut patched = 0_usize;
    let mut i = 0_usize;
    while i + X86_SIG.len() <= data.len() {
        if data[i..i + X86_SIG.len()] == X86_SIG {
            data[i + 5] = 0x07; // CLOCK_BOOTTIME
            patched += 1;
            i += X86_SIG.len();
        } else {
            i += 1;
        }
    }
    patched
}

/// Provision NeoDesk's native host-safe Android 13 Bluetooth/BLE passthrough overlay (`H139`):
/// - Static HIDL 1.1 HAL (`/vendor/bin/hw/android.hardware.bluetooth@1.1-service.neodesk`), init `.rc`,
///   VINTF manifest, and `android.hardware.{bluetooth,bluetooth_le}.xml` feature permissions.
/// - Matched AOSP Android 13 `com.android.btservices` `Bluetooth.apk` + `CLOCK_BOOTTIME`-patched
///   `libbluetooth_jni.so` + default runtime permission exceptions for `com.android.bluetooth`.
pub(crate) fn android_enable_bluetooth(_env: &mut Environment<'_>) -> Result<(), HelperError> {
    let cfg = Path::new(WAYDROID_CFG);
    if !cfg.is_file() {
        return Err(HelperError::Failed("Android runtime is not initialized yet — run android-init first.".to_owned()));
    }
    if !Path::new(NEODESK_BT_HAL_BIN).is_file() {
        return Err(HelperError::Failed(format!(
            "NeoDesk Bluetooth HAL binary missing at {NEODESK_BT_HAL_BIN}; reinstall neodesk package."
        )));
    }

    let overlay_vnd = Path::new(WAYDROID_OVERLAY_VND);
    let overlay_sys = Path::new(WAYDROID_OVERLAY_SYS);
    let hal_dst = overlay_vnd.join("bin/hw/android.hardware.bluetooth@1.1-service.neodesk");
    if let Some(parent) = hal_dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(NEODESK_BT_HAL_BIN, &hal_dst)?;
    let _ = fs::set_permissions(&hal_dst, fs::Permissions::from_mode(0o755));

    write_overlay_file(
        &overlay_vnd.join("etc/init/android.hardware.bluetooth@1.1-service.neodesk.rc"),
        BT_HAL_INIT_RC.as_bytes(),
        0o644,
    )?;
    write_overlay_file(
        &overlay_vnd.join("etc/vintf/manifest/android.hardware.bluetooth@1.1-service.neodesk.xml"),
        BT_HAL_VINTF_XML.as_bytes(),
        0o644,
    )?;
    write_overlay_file(
        &overlay_vnd.join("etc/permissions/android.hardware.bluetooth.xml"),
        BT_FEATURE_XML.as_bytes(),
        0o644,
    )?;
    write_overlay_file(
        &overlay_vnd.join("etc/permissions/android.hardware.bluetooth_le.xml"),
        BT_LE_FEATURE_XML.as_bytes(),
        0o644,
    )?;
    write_overlay_file(
        &overlay_sys.join("etc/default-permissions/default-permissions-com.android.bluetooth.xml"),
        BT_DEFAULT_PERMS_XML.as_bytes(),
        0o644,
    )?;

    let apk_dst = overlay_sys.join("apex/com.android.btservices/app/Bluetooth/Bluetooth.apk");
    let jni_dst = overlay_sys.join("apex/com.android.btservices/lib64/libbluetooth_jni.so");
    if !apk_dst.is_file() || !jni_dst.is_file() {
        let cached_apk = Path::new(NEODESK_ANDROID_CACHE_DIR).join("Bluetooth.apk");
        let cached_jni = Path::new(NEODESK_ANDROID_CACHE_DIR).join("libbluetooth_jni.so");
        if cached_apk.is_file() && cached_jni.is_file() {
            if let Some(p) = apk_dst.parent() {
                fs::create_dir_all(p)?;
            }
            if let Some(p) = jni_dst.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(&cached_apk, &apk_dst)?;
            let mut jni_bytes = fs::read(&cached_jni)?;
            let _ = patch_bt_jni_clock_boottime(&mut jni_bytes);
            fs::write(&jni_dst, &jni_bytes)?;
            let _ = fs::set_permissions(&apk_dst, fs::Permissions::from_mode(0o644));
            let _ = fs::set_permissions(&jni_dst, fs::Permissions::from_mode(0o644));
        } else {
            provision_aosp13_btservices(&apk_dst, &jni_dst)?;
        }
    }

    let _ = run_checked(WAYDROID, &["upgrade", "-o"]);
    let _ = run_checked(SYSTEMCTL, &["restart", "waydroid-container.service"]);
    let _ = writeln!(std::io::stdout(), "Native Android Bluetooth/BLE passthrough provisioned.");
    Ok(())
}

fn provision_aosp13_btservices(apk_dst: &Path, jni_dst: &Path) -> Result<(), HelperError> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    let (url, arch_dir) = if cfg!(target_arch = "aarch64") {
        (AOSP13_ARM64_IMG_URL, "arm64-v8a")
    } else {
        (AOSP13_X86_64_IMG_URL, "x86_64")
    };
    let work = Path::new(WAYDROID_DIR).join(format!(".neodesk-btservices-staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::DirBuilder::new().mode(0o700).create(&work)?;

    let res = (|| -> Result<(), HelperError> {
        let zip_path = work.join("aosp13.zip");
        run_checked(
            CURL,
            &["-fsSL", "--retry", "3", "--connect-timeout", "20", "-o", &zip_path.to_string_lossy(), url],
        )?;

        let img_member = format!("{arch_dir}/system.img");
        run_checked(BSDTAR, &["-xf", &zip_path.to_string_lossy(), "-C", &work.to_string_lossy(), &img_member])?;
        let _ = fs::remove_file(&zip_path);

        let disk_img = work.join(&img_member);
        let (sys_off, sys_len) = parse_lp_system_partition(&disk_img)?;
        let sys_part = work.join("system_part.img");
        {
            let mut src = fs::File::open(&disk_img)?;
            src.seek(SeekFrom::Start(sys_off))?;
            let mut dst = fs::File::create(&sys_part)?;
            let mut limited = src.take(sys_len);
            std::io::copy(&mut limited, &mut dst)?;
        }
        let _ = fs::remove_file(&disk_img);

        let apex_path = work.join("com.android.btservices.apex");
        let dump_apex = format!("dump /system/apex/com.android.btservices.apex {}", apex_path.display());
        run_checked(DEBUGFS, &["-R", &dump_apex, &sys_part.to_string_lossy()])?;
        let _ = fs::remove_file(&sys_part);

        run_checked(BSDTAR, &["-xf", &apex_path.to_string_lossy(), "-C", &work.to_string_lossy(), "apex_payload.img"])?;
        let _ = fs::remove_file(&apex_path);

        let payload = work.join("apex_payload.img");
        let app_ls = run_checked(DEBUGFS, &["-R", "ls -p /app", &payload.to_string_lossy()])?;
        let bt_subdir =
            app_ls.lines().filter_map(|l| l.split('/').nth(5)).find(|name| name.starts_with("Bluetooth")).ok_or_else(
                || HelperError::Failed("Bluetooth app directory missing in com.android.btservices.apex".to_owned()),
            )?;

        if let Some(parent) = apk_dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(parent) = jni_dst.parent() {
            fs::create_dir_all(parent)?;
        }
        let dump_apk = format!("dump /app/{bt_subdir}/Bluetooth.apk {}", apk_dst.display());
        run_checked(DEBUGFS, &["-R", &dump_apk, &payload.to_string_lossy()])?;
        let jni_tmp = work.join("libbluetooth_jni.so");
        let dump_jni = format!("dump /lib64/libbluetooth_jni.so {}", jni_tmp.display());
        run_checked(DEBUGFS, &["-R", &dump_jni, &payload.to_string_lossy()])?;
        let _ = fs::remove_file(&payload);

        let mut jni_bytes = fs::read(&jni_tmp)?;
        let _ = patch_bt_jni_clock_boottime(&mut jni_bytes);
        fs::write(jni_dst, &jni_bytes)?;
        let _ = fs::set_permissions(apk_dst, fs::Permissions::from_mode(0o644));
        let _ = fs::set_permissions(jni_dst, fs::Permissions::from_mode(0o644));
        Ok(())
    })();

    let _ = fs::remove_dir_all(&work);
    res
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

    // Stage downloads in a root-owned 0700 directory under `/var/lib/neodesk` (never world-writable `/var/tmp`, `M2`).
    let staging_root = Path::new("/var/lib/neodesk");
    fs::create_dir_all(staging_root)?;
    let _ = fs::set_permissions(staging_root, PermissionsExt::from_mode(0o700));
    let work = staging_root.join(format!("arm-{translator}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let _ = fs::set_permissions(&work, PermissionsExt::from_mode(0o700));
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
    fn patches_clock_boottime_alarm_to_clock_boottime_in_bt_jni() {
        let mut fake_jni = vec![0x90, 0x48, 0x89, 0x77, 0x08, 0xbf, 0x09, 0x00, 0x00, 0x00, 0x31, 0xf6, 0xe8, 0x11];
        assert_eq!(patch_bt_jni_clock_boottime(&mut fake_jni), 1);
        assert_eq!(fake_jni[6], 0x07);
        assert_eq!(patch_bt_jni_clock_boottime(&mut fake_jni), 0);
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
