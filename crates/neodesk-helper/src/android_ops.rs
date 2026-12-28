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
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::fs::{FileType, Mode, OFlags, Stat, fstat, open, openat};
use rustix::mount::{UnmountFlags, mount_bind, unmount};

use crate::{Environment, HelperError};

const ANDROID_SAFE_MOUNTS_ROOT: &str = "/run/neodesk/android-mounts";
const ANDROID_IO_OWNER_FILE: &str = "/var/lib/neodesk/android-io-owner";
const MAX_ICON_BYTES: usize = 4 * 1024 * 1024;

const WAYDROID: &str = "/usr/bin/waydroid";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const CURL: &str = "/usr/bin/curl";
const BSDTAR: &str = "/usr/bin/bsdtar";
const WAYDROID_DIR: &str = "/var/lib/waydroid";
const WAYDROID_CFG: &str = "/var/lib/waydroid/waydroid.cfg";
const WAYDROID_LXC_CONFIG: &str = "/var/lib/waydroid/lxc/waydroid/config";
const WAYDROID_LXC_NEODESK: &str = "/var/lib/waydroid/lxc/waydroid/config_neodesk";
const WAYDROID_OVERLAY_SYS: &str = "/var/lib/waydroid/overlay/system";
const WAYDROID_OVERLAY_VND: &str = "/var/lib/waydroid/overlay/vendor";
const SETFACL: &str = "/usr/bin/setfacl";
const FIREWALL_CMD: &str = "/usr/bin/firewall-cmd";
/// Android `media_rw` UID/GID owning `/data/media/0` and supplementary group of `MediaProvider`.
const ANDROID_MEDIA_RW_ID: u32 = 1023;
const USB_HOST_FEATURE_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<permissions>
    <feature name="android.hardware.usb.host" />
</permissions>
"#;
/// Android `init` trigger that propagates host user folders into `/mnt/pass_through/0/emulated/0/*`
/// once `vold` and `MediaProvider` finish starting.
const SHARED_FOLDERS_INIT_RC: &str =
    "on property:sys.boot_completed=1\n    exec -- /system/bin/sh /vendor/bin/neodesk-mount-shared-folders.sh\n";
const SHARED_FOLDERS_MOUNT_SH: &str = r#"#!/system/bin/sh
# Bind-mount NeoDesk host user folders from /mnt_extra/neodesk_host/* into
# /mnt/pass_through/0/emulated/0/* after vold starts so Linux mount propagation
# exposes them atomically to /data/media/0/* and MediaProvider's /storage/emulated/0/* FUSE view.
# Also disable Google Play Protect cloud-verifier stalls on local sideloaded APKs so F-Droid /
# third-party APK installs complete natively in ~1s without requiring a Google Play sign-in,
# suppress Android's on-screen soft keyboard by default when a physical keyboard is attached (H271),
# and enable full dynamic portrait/landscape resizability across all Android apps (H274).
settings put global package_verifier_enable 0 2>/dev/null || true
settings put global verifier_verify_adb_installs 0 2>/dev/null || true
settings put global force_resizable_activities 1 2>/dev/null || true
settings put global enable_freeform_support 1 2>/dev/null || true
settings put secure show_ime_with_hard_keyboard 0 2>/dev/null || true
for ime_id in $(ime list -s 2>/dev/null); do
    ime disable "$ime_id" 2>/dev/null || true
done
pm disable-user --user 0 com.android.inputmethod.latin 2>/dev/null || true
wm set-ignore-orientation-request true 2>/dev/null || true
wm set-sandbox-display-apis true 2>/dev/null || true
wm set-letterbox-style --aspectRatio 1.0 --minAspectRatioForUnresizable 1.0 2>/dev/null || true
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -d /mnt/pass_through/0/emulated/0 ] && break
    sleep 0.5
done
for d in Download Documents Pictures Music Movies; do
    src="/mnt_extra/neodesk_host/$d"
    dst="/mnt/pass_through/0/emulated/0/$d"
    if [ -d "$src" ] && grep -q " $src " /proc/mounts 2>/dev/null; then
        mkdir -p "$dst" 2>/dev/null || true
        if ! grep -q " $dst " /proc/mounts 2>/dev/null; then
            mount --bind "$src" "$dst"
        fi
    fi
done
"#;
/// Host `$HOME` folders bind-mounted directly into Android shared storage (`/storage/emulated/0`).
const USER_FOLDER_MOUNTS: [(&str, &str); 5] = [
    ("Downloads", "Download"),
    ("Documents", "Documents"),
    ("Pictures", "Pictures"),
    ("Music", "Music"),
    ("Videos", "Movies"),
];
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
                ("persist.waydroid.suspend", "false"),
            ],
        )?;
        let _ = run_checked(WAYDROID, &["upgrade", "-o"]);
    }
    run_checked(SYSTEMCTL, &["enable", "--now", "waydroid-container.service"])?;
    // Provision native Bluetooth/BLE passthrough overlay when the static HAL binary is installed.
    if Path::new(NEODESK_BT_HAL_BIN).is_file() {
        let _ = android_enable_bluetooth(env);
    }
    // Advertise USB Host (`UsbManager`) support inside the Android overlay.
    let _ = write_overlay_file(
        &Path::new(WAYDROID_OVERLAY_VND).join("etc/permissions/android.hardware.usb.host.xml"),
        USB_HOST_FEATURE_XML.as_bytes(),
        0o644,
    );
    let _ = writeln!(std::io::stdout(), "Native Android runtime initialized and active.");
    Ok(())
}

/// Detect attached joystick/gamepad device nodes under `/dev/input` while strictly excluding
/// keyboards and mice (preventing both double input alongside Wayland `wl_seat` and raw keystroke
/// exposure).
fn detect_gamepad_nodes(dev_input: &Path, sys_input: &Path) -> Vec<PathBuf> {
    let mut nodes = Vec::new();
    let Ok(entries) = fs::read_dir(dev_input) else {
        return nodes;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(fname) = name.to_str() else { continue };
        if fname.starts_with("js") && fname[2..].bytes().all(|b| b.is_ascii_digit()) {
            nodes.push(entry.path());
            continue;
        }
        if fname.starts_with("event") && fname[5..].bytes().all(|b| b.is_ascii_digit()) {
            let caps_dir = sys_input.join(fname).join("device/capabilities");
            let key_hex = fs::read_to_string(caps_dir.join("key")).unwrap_or_default();
            if is_gamepad_only_key_bitmap(&key_hex) {
                nodes.push(entry.path());
            }
        }
    }
    nodes.sort();
    nodes
}

/// Check Linux `capabilities/key` space-separated hex bitmask: returns true only when gamepad or
/// joystick buttons (`BTN_JOYSTICK` 0x120 / `BTN_GAMEPAD` 0x130) are present AND alphanumeric
/// keyboard keys (`KEY_Q`..`KEY_P` 16..25) are absent.
fn is_gamepad_only_key_bitmap(bitmap_hex: &str) -> bool {
    let words: Vec<u64> = bitmap_hex.split_whitespace().rev().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
    let bit = |code: usize| -> bool {
        let word_idx = code / 64;
        let bit_idx = code % 64;
        words.get(word_idx).is_some_and(|w| (w & (1_u64 << bit_idx)) != 0)
    };
    let has_keyboard_letters = (16..=25).all(bit); // KEY_Q..KEY_P
    let has_gamepad_btn = bit(0x120) || bit(0x130) || bit(0x131); // BTN_TRIGGER / BTN_SOUTH / BTN_EAST
    has_gamepad_btn && !has_keyboard_letters
}

/// Detect existing V4L2 media controller nodes (`/dev/media*`).
fn detect_media_nodes(dev_dir: &Path) -> Vec<PathBuf> {
    let mut nodes = Vec::new();
    let Ok(entries) = fs::read_dir(dev_dir) else {
        return nodes;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(fname) = name.to_str()
            && fname.starts_with("media")
            && !fname[5..].is_empty()
            && fname[5..].bytes().all(|b| b.is_ascii_digit())
        {
            nodes.push(entry.path());
        }
    }
    nodes.sort();
    nodes
}

/// Open `dir` strictly without following a trailing symlink and verify it is a directory.
fn open_dir_nofollow(dir: &Path) -> Result<(OwnedFd, Stat), HelperError> {
    let fd = open(dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
        .map_err(|err| HelperError::Refused(format!("refusing {}: {err}", dir.display())))?;
    let st = fstat(&fd).map_err(|err| HelperError::Refused(format!("fstat {}: {err}", dir.display())))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
        return Err(HelperError::Refused(format!("{} is not a directory", dir.display())));
    }
    Ok((fd, st))
}

/// Walk `rel` underneath an already-opened directory descriptor `root_fd` component-by-component
/// with `O_NOFOLLOW`, rejecting `..`, absolute paths, and any symbolic link along the way.
fn open_no_symlink_dir_under(root_fd: &OwnedFd, rel: &Path) -> Result<OwnedFd, HelperError> {
    let mut cur: Option<OwnedFd> = None;
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let parent = cur.as_ref().unwrap_or(root_fd);
                let next = openat(
                    parent,
                    seg,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|err| {
                    HelperError::Refused(format!(
                        "refusing symlink or inaccessible dir component {}: {err}",
                        seg.display()
                    ))
                })?;
                cur = Some(next);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HelperError::Refused(format!("invalid path component in {}", rel.display())));
            }
        }
    }
    if let Some(fd) = cur {
        Ok(fd)
    } else {
        openat(root_fd, ".", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
            .map_err(|err| HelperError::Refused(format!("reopen dir fd: {err}")))
    }
}

/// Walk `rel` underneath `root_fd` using `openat(..., O_NOFOLLOW)` on every component and open the
/// final target as a regular file (`O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`) with verified `fstat`
/// metadata. Eliminates TOCTOU symlink races and FIFO/device-node hangs completely.
fn open_no_symlink_file_under(root_fd: &OwnedFd, rel: &Path) -> Result<(fs::File, Stat), HelperError> {
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HelperError::Refused(format!("invalid path component in {}", rel.display())));
            }
        }
    }
    let Some((leaf, dirs)) = parts.split_last() else {
        return Err(HelperError::Refused("empty relative file path".to_owned()));
    };
    let mut cur: Option<OwnedFd> = None;
    for seg in dirs {
        let parent = cur.as_ref().unwrap_or(root_fd);
        let next = openat(
            parent,
            *seg,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| HelperError::Refused(format!("refusing symlink or dir component {}: {err}", seg.display())))?;
        cur = Some(next);
    }
    let parent = cur.as_ref().unwrap_or(root_fd);
    let fd =
        openat(parent, *leaf, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(|err| {
                HelperError::Refused(format!("refusing symlink or unreadable file {}: {err}", leaf.display()))
            })?;
    let st = fstat(&fd).map_err(|err| HelperError::Refused(format!("fstat {}: {err}", leaf.display())))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(HelperError::Refused(format!("refusing non-regular file {}", leaf.display())));
    }
    Ok((fs::File::from(fd), st))
}

/// Walk `rel` underneath `root` component-by-component, refusing `..`/absolute components and ANY
/// symbolic link at `root` or along `rel`. Prevents root helper symlink-following attacks inside `$HOME`.
fn resolve_no_symlink_path(root: &Path, rel: &Path) -> Result<PathBuf, HelperError> {
    let root_meta = fs::symlink_metadata(root)
        .map_err(|err| HelperError::Refused(format!("cannot inspect {}: {err}", root.display())))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(HelperError::Refused(format!("refusing symlink or non-directory root {}", root.display())));
    }
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                let meta = fs::symlink_metadata(&cur)
                    .map_err(|err| HelperError::Refused(format!("cannot inspect {}: {err}", cur.display())))?;
                if meta.file_type().is_symlink() {
                    return Err(HelperError::Refused(format!("refusing symbolic link at {}", cur.display())));
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HelperError::Refused(format!("invalid path component in {}", rel.display())));
            }
        }
    }
    Ok(cur)
}

/// Validate that `<home>/<folder>` is a real directory owned by `expected_uid`, NOT a symlink, and
/// canonicalizes strictly to `<canonical(home)>/<folder>`.
fn validate_safe_user_folder(home: &Path, folder: &str, expected_uid: u32) -> Option<PathBuf> {
    if folder.is_empty() || folder.contains('/') || folder.contains("..") {
        return None;
    }
    let (home_fd, home_st) = open_dir_nofollow(home).ok()?;
    if home_st.st_uid != expected_uid {
        return None;
    }
    let dir_fd = openat(
        &home_fd,
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let st = fstat(&dir_fd).ok()?;
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory || st.st_uid != expected_uid {
        return None;
    }
    let canon_home = fs::canonicalize(home).ok()?;
    let canon_target = fs::canonicalize(home.join(folder)).ok()?;
    if canon_target != canon_home.join(folder) {
        return None;
    }
    if canon_target.to_string_lossy().chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(canon_target)
}

fn is_path_mountpoint(target: &Path) -> bool {
    let want = target.to_string_lossy();
    let Ok(info) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    info.lines().any(|line| line.split_whitespace().nth(4) == Some(want.as_ref()))
}

fn ensure_root_owned_dir(path: &Path) -> Result<(), HelperError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(HelperError::Refused(format!("refusing non-directory staging path {}", path.display())));
        }
    } else {
        fs::create_dir(path)?;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// Bind-mount each verified, non-symlink, user-owned `$HOME` folder through its `openat(O_NOFOLLOW)`
/// file descriptor into root-owned `/run/neodesk/android-mounts/<uid>/<AndroidName>` (`H-2`).
/// Because LXC mounts ONLY from `/run/neodesk/android-mounts/<uid>/*` (which the user cannot tamper
/// with) and this function re-validates on every container start, swapping `$HOME/Downloads` to a
/// symlink after `android-configure-io` can never expose `/root` or another user's directory.
fn stage_verified_user_folders(uid: u32, home: &Path) -> Result<Vec<(PathBuf, &'static str)>, HelperError> {
    ensure_root_owned_dir(Path::new("/run/neodesk"))?;
    ensure_root_owned_dir(Path::new(ANDROID_SAFE_MOUNTS_ROOT))?;
    let user_stage_root = PathBuf::from(ANDROID_SAFE_MOUNTS_ROOT).join(uid.to_string());
    ensure_root_owned_dir(&user_stage_root)?;

    let (home_fd, home_st) = open_dir_nofollow(home)?;
    if home_st.st_uid != uid {
        return Err(HelperError::Refused(format!("home directory {} is not owned by uid {uid}", home.display())));
    }

    let mut staged: Vec<(PathBuf, &'static str)> = Vec::new();
    for (host_name, android_name) in USER_FOLDER_MOUNTS {
        let stage_dir = user_stage_root.join(android_name);
        if is_path_mountpoint(&stage_dir) {
            let _ = unmount(&stage_dir, UnmountFlags::DETACH);
        }
        let opened = openat(
            &home_fd,
            host_name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()
        .and_then(|fd| {
            let st = fstat(&fd).ok()?;
            (FileType::from_raw_mode(st.st_mode) == FileType::Directory && st.st_uid == uid).then_some(fd)
        });

        let Some(dir_fd) = opened else {
            // Folder missing, replaced with a symlink, or not owned by `uid`: remove staging dir so LXC skips it.
            let _ = fs::remove_dir(&stage_dir);
            continue;
        };

        ensure_root_owned_dir(&stage_dir)?;
        let proc_fd_path = format!("/proc/self/fd/{}", dir_fd.as_raw_fd());
        mount_bind(&proc_fd_path, &stage_dir)
            .map_err(|err| HelperError::Failed(format!("bind-mount verified folder {host_name}: {err}")))?;
        staged.push((stage_dir, android_name));
    }
    Ok(staged)
}

fn lookup_home_by_uid(uid: u32, env: &Environment<'_>) -> Option<PathBuf> {
    let passwd = fs::read_to_string(&env.passwd_file).ok()?;
    for line in passwd.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() >= 6 && cols[2].parse::<u32>().ok() == Some(uid) && uid >= 1000 {
            let home = PathBuf::from(cols[5]);
            if home.is_absolute() && home != Path::new("/") {
                return Some(home);
            }
        }
    }
    None
}

/// Re-validate and refresh root-owned `/run/neodesk/android-mounts/<uid>/*` before container start (`H-2`).
fn refresh_staged_android_mounts(env: &Environment<'_>) -> Result<(), HelperError> {
    let Ok(raw_uid) = fs::read_to_string(ANDROID_IO_OWNER_FILE) else {
        return Ok(());
    };
    let Ok(uid) = raw_uid.trim().parse::<u32>() else {
        return Ok(());
    };
    if uid < 1000 {
        return Err(HelperError::Refused("invalid Android I/O owner UID".to_owned()));
    }
    let Some(home) = lookup_home_by_uid(uid, env) else {
        return Ok(());
    };
    let _ = stage_verified_user_folders(uid, &home)?;
    Ok(())
}

/// Internal root-only entry point invoked by `waydroid-container.service` `ExecStartPre` so verified
/// host-folder bind mounts are always re-checked against `O_NOFOLLOW` before LXC starts (`H-2`).
pub(crate) fn android_refresh_mounts(env: &mut Environment<'_>) -> Result<(), HelperError> {
    refresh_staged_android_mounts(env)
}

/// Render `/var/lib/waydroid/lxc/waydroid/config_neodesk` staging ONLY root-owned verified bind-mount
/// paths under `/run/neodesk/android-mounts/<uid>/*` into `/mnt_extra/neodesk_host/*` (propagated into
/// `/mnt/pass_through/0/emulated/0/*` on boot so Android 13 `MediaProvider` FUSE exposes them at
/// `/storage/emulated/0/*`) alongside USB Host (`/dev/bus/usb`), V4L2 media nodes, and gamepads.
fn render_neodesk_lxc_io_config(
    safe_folder_mounts: &[(PathBuf, &str)],
    media_nodes: &[PathBuf],
    gamepad_nodes: &[PathBuf],
) -> String {
    use std::fmt::Write as _;

    let mut out = String::from(
        "# Managed automatically by NeoDesk OS (neodesk-helper android-configure-io).\n\
         # Bind-mounts verified user folders (staged under root-owned /run/neodesk/android-mounts) and safe hardware I/O.\n",
    );
    for (src, android_name) in safe_folder_mounts {
        let src_s = src.to_string_lossy();
        if src_s.chars().any(|c| c.is_control() || c.is_whitespace()) {
            continue;
        }
        let _ = writeln!(
            out,
            "lxc.mount.entry = {src_s} mnt_extra/neodesk_host/{android_name} none rbind,create=dir,optional 0 0",
        );
    }
    out.push_str("lxc.mount.entry = /dev/bus/usb dev/bus/usb none rbind,create=dir,optional 0 0\n");
    for node in media_nodes.iter().chain(gamepad_nodes.iter()) {
        let rel = node.to_string_lossy();
        if let Some(stripped) = rel.strip_prefix('/') {
            let _ = writeln!(out, "lxc.mount.entry = {rel} {stripped} none bind,create=file,optional 0 0");
        }
    }
    out
}

/// Ensure `lxc.include = <neodesk_cfg>` is present in Waydroid's LXC `config` strictly AFTER
/// `config_session` so user folder bind mounts layer cleanly over `data`.
fn ensure_lxc_include_line(config_text: &str, include_path: &Path) -> String {
    let directive = format!("lxc.include = {}", include_path.display());
    if config_text.lines().any(|line| line.trim() == directive) {
        return config_text.to_owned();
    }
    let mut lines: Vec<String> = config_text.lines().map(str::to_owned).collect();
    if let Some(pos) = lines.iter().position(|line| line.contains("config_session")) {
        lines.insert(pos + 1, directive);
    } else {
        lines.push(directive);
    }
    lines.join("\n") + "\n"
}

fn resolve_authorized_human_user(username: &str, env: &Environment<'_>) -> Result<(u32, u32, PathBuf), HelperError> {
    if username.is_empty()
        || username.len() > 64
        || !username.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || username.starts_with('-')
    {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    }
    let passwd = fs::read_to_string(&env.passwd_file)?;
    let caller_uid = env.caller_uid_override.or_else(|| {
        std::env::var("PKEXEC_UID").ok().and_then(|s| s.parse::<u32>().ok()).or_else(|| {
            fs::read_to_string("/proc/self/status").ok().and_then(|s| {
                s.lines().find_map(|l| l.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok())
            })
        })
    });
    for line in passwd.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() >= 6 && cols[0] == username {
            let uid = cols[2].parse::<u32>().unwrap_or(0);
            let gid = cols[3].parse::<u32>().unwrap_or(0);
            let home = PathBuf::from(cols[5]);
            if uid < 1000 || !home.is_absolute() || home == Path::new("/") {
                return Err(HelperError::Refused(format!("user {username:?} is not a human desktop account")));
            }
            if let Some(caller) = caller_uid
                && caller != 0
                && caller != uid
            {
                return Err(HelperError::Refused(format!(
                    "caller uid {caller} is not authorized to mount folders for {username:?}"
                )));
            }
            if home.to_string_lossy().chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(HelperError::Refused("home directory path contains unsupported whitespace".to_owned()));
            }
            return Ok((uid, gid, home));
        }
    }
    Err(HelperError::Refused(format!("unknown user {username:?}")))
}

/// Configure full native Android I/O for `username` (`H261`, hardened `H-2`):
/// - Validate non-symlink user-owned `$HOME/{Downloads,Documents,Pictures,Music,Videos}` via
///   `openat(O_NOFOLLOW)` + `fstat(st_uid == uid)`, apply symmetric `media_rw` (`1023`) + user POSIX ACLs
///   as unprivileged `(uid, gid)`, and bind-mount through the verified descriptor into root-owned
///   `/run/neodesk/android-mounts/<uid>/*`.
/// - Clean up any legacy broken host symlinks inside `~/.local/share/waydroid/data/media/0/` without
///   traversing symlinks along the path.
/// - Expose `/dev/bus/usb`, `/dev/media*`, and verified non-keyboard gamepads into LXC.
/// - Advertise `android.hardware.usb.host.xml` and reload `firewalld` so `waydroid0` NAT is active.
pub(crate) fn android_configure_io(username: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (uid, gid, home) = resolve_authorized_human_user(username, env)?;
    let lxc_config = Path::new(WAYDROID_LXC_CONFIG);
    let lxc_neodesk = Path::new(WAYDROID_LXC_NEODESK);
    if !lxc_config.is_file() {
        return Err(HelperError::Failed("Android runtime is not initialized yet — run android-init first.".to_owned()));
    }

    // 1. Apply POSIX ACLs as unprivileged `(uid, gid)` on validated user folders and clean legacy symlinks.
    let safe_media_root = resolve_no_symlink_path(&home, Path::new(".local/share/waydroid/data/media/0")).ok();
    let acl_spec = format!(
        "u:{ANDROID_MEDIA_RW_ID}:rwx,d:u:{ANDROID_MEDIA_RW_ID}:rwx,\
         g:{ANDROID_MEDIA_RW_ID}:rwx,d:g:{ANDROID_MEDIA_RW_ID}:rwx,\
         u:{uid}:rwx,d:u:{uid}:rwx"
    );
    for (host_name, android_name) in USER_FOLDER_MOUNTS {
        if let Some(real_dir) = validate_safe_user_folder(&home, host_name, uid)
            && Path::new(SETFACL).is_file()
        {
            // Drop root privileges before calling setfacl so even a TOCTOU swap cannot alter
            // ACLs on any path the target user does not own.
            let _ = Command::new(SETFACL).uid(uid).gid(gid).args(["-m", &acl_spec]).arg(&real_dir).status();
        }
        if let Some(ref media_root) = safe_media_root
            && media_root.is_dir()
        {
            let mp = media_root.join(android_name);
            if let Ok(meta) = fs::symlink_metadata(&mp)
                && meta.file_type().is_symlink()
            {
                let _ = fs::remove_file(&mp);
                let _ = fs::create_dir(&mp);
            }
        }
    }

    // 2. Stage verified non-symlink user folders under root-owned `/run/neodesk/android-mounts/<uid>/*`
    //    and record the authorized UID in root-only `/var/lib/neodesk/android-io-owner` so every future
    //    `android-start` / `waydroid-container.service` startup re-validates via `O_NOFOLLOW`.
    let owner_dir = Path::new("/var/lib/neodesk");
    fs::create_dir_all(owner_dir)?;
    fs::set_permissions(owner_dir, fs::Permissions::from_mode(0o700))?;
    let owner_tmp = Path::new(ANDROID_IO_OWNER_FILE).with_extension("neodesk-tmp");
    fs::write(&owner_tmp, format!("{uid}\n"))?;
    fs::set_permissions(&owner_tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&owner_tmp, ANDROID_IO_OWNER_FILE)?;
    let staged_mounts = stage_verified_user_folders(uid, &home)?;

    // 3. Write `/var/lib/waydroid/lxc/waydroid/config_neodesk` pointing strictly at root-owned staging paths.
    let media_nodes = detect_media_nodes(Path::new("/dev"));
    let gamepads = detect_gamepad_nodes(Path::new("/dev/input"), Path::new("/sys/class/input"));
    let body = render_neodesk_lxc_io_config(&staged_mounts, &media_nodes, &gamepads);
    let tmp = lxc_neodesk.with_extension("neodesk-tmp");
    fs::write(&tmp, body.as_bytes())?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, lxc_neodesk)?;

    let cfg_text = fs::read_to_string(lxc_config)?;
    let updated_cfg = ensure_lxc_include_line(&cfg_text, lxc_neodesk);
    if updated_cfg != cfg_text {
        let cfg_tmp = lxc_config.with_extension("neodesk-tmp");
        fs::write(&cfg_tmp, updated_cfg.as_bytes())?;
        fs::set_permissions(&cfg_tmp, fs::Permissions::from_mode(0o644))?;
        fs::rename(&cfg_tmp, lxc_config)?;
    }

    // 4. Provision USB Host feature + boot-time FUSE shared-folder propagator inside vendor overlay.
    let overlay_vnd = Path::new(WAYDROID_OVERLAY_VND);
    write_overlay_file(
        &overlay_vnd.join("etc/permissions/android.hardware.usb.host.xml"),
        USB_HOST_FEATURE_XML.as_bytes(),
        0o644,
    )?;
    write_overlay_file(
        &overlay_vnd.join("bin/neodesk-mount-shared-folders.sh"),
        SHARED_FOLDERS_MOUNT_SH.as_bytes(),
        0o755,
    )?;
    write_overlay_file(
        &overlay_vnd.join("etc/init/neodesk-shared-folders.rc"),
        SHARED_FOLDERS_INIT_RC.as_bytes(),
        0o644,
    )?;

    // Apply physical-keyboard soft-IME policy (`H271`) and full dynamic portrait/landscape
    // resizability (`H274`) immediately only if the runtime container is actively running.
    if container_is_running() {
        sync_android_soft_ime(neodesk_core::devices::has_physical_keyboard(Path::new("/sys")));
        apply_android_orientation_resizability();
    }

    // 5. Ensure `firewalld` has loaded the declarative `neodesk-android` zone & NAT policy.
    if Path::new(FIREWALL_CMD).is_file()
        && Command::new(SYSTEMCTL)
            .args(["is-active", "--quiet", "firewalld.service"])
            .status()
            .is_ok_and(|s| s.success())
    {
        let zone_ok = Command::new(FIREWALL_CMD)
            .args(["--zone=neodesk-android", "--query-interface=waydroid0"])
            .output()
            .is_ok_and(|o| o.status.success());
        if !zone_ok {
            let _ = Command::new(FIREWALL_CMD).arg("--reload").status();
        }
    }

    let _ = writeln!(
        std::io::stdout(),
        "Configured Android I/O for {username} ({} user folders, USB host, {} gamepad node(s)).",
        staged_mounts.len(),
        gamepads.len()
    );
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

/// Ensure the background container service is active (recovering cleanly if stuck in FROZEN state),
/// disables idle container auto-freeze (`persist.waydroid.suspend = false` for `#125`), and always
/// re-validates verified host folder bind mounts under `/run/neodesk/android-mounts` first (`H-2`).
pub(crate) fn android_start(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let _ = refresh_staged_android_mounts(env);
    let cfg = Path::new(WAYDROID_CFG);
    if cfg.is_file() && !fs::read_to_string(cfg).is_ok_and(|s| s.contains("persist.waydroid.suspend = false")) {
        let _ = merge_waydroid_properties(cfg, &[("persist.waydroid.suspend", "false")]);
    }
    let status = run_checked(WAYDROID, &["status"]).unwrap_or_default();
    if status.contains("Container:\tFROZEN") || status.contains("Container: FROZEN") {
        let _ = run_checked(WAYDROID, &["container", "unfreeze"]);
        let after = run_checked(WAYDROID, &["status"]).unwrap_or_default();
        if after.contains("Container:\tFROZEN") || after.contains("Container: FROZEN") {
            let _ = run_checked(WAYDROID, &["container", "stop"]);
            let _ = run_checked(SYSTEMCTL, &["restart", "waydroid-container.service"]);
        }
    } else {
        run_checked(SYSTEMCTL, &["start", "waydroid-container.service"])?;
    }
    let _ = writeln!(std::io::stdout(), "Native Android container active.");
    Ok(())
}

/// Query Android's authoritative `sys.boot_completed` property inside the running container (`#125`),
/// unfreezing cleanly if the container was paused by idle suspend. Prints `1` when fully booted,
/// `0` otherwise.
pub(crate) fn android_boot_status(_env: &mut Environment<'_>) {
    let status = run_checked(WAYDROID, &["status"]).unwrap_or_default();
    if status.contains("Container:\tFROZEN") || status.contains("Container: FROZEN") {
        let _ = run_checked(WAYDROID, &["container", "unfreeze"]);
    }
    let ready =
        run_checked(WAYDROID, &["shell", "--", "getprop", "sys.boot_completed"]).is_ok_and(|val| val.trim() == "1");
    let _ = writeln!(std::io::stdout(), "{}", if ready { "1" } else { "0" });
}

/// Parse `pm list packages -s` output into validated, deduplicated, sorted Android system package IDs (`#126`).
fn parse_pm_system_packages(raw: &str) -> Vec<String> {
    let mut pkgs: Vec<String> = raw
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let pkg = trimmed.strip_prefix("package:").unwrap_or(trimmed).trim();
            validate_android_pkg_name(pkg).ok().map(|()| pkg.to_owned())
        })
        .collect();
    pkgs.sort();
    pkgs.dedup();
    pkgs
}

/// List every system-partition Android package (`pm list packages -s`) inside the running container so
/// user-space app sync and notification filtering hide all built-in image/GApps packages automatically (`#126`).
pub(crate) fn android_system_packages(_env: &mut Environment<'_>) -> Result<(), HelperError> {
    let out = run_checked(WAYDROID, &["shell", "--", "pm", "list", "packages", "-s"])?;
    let mut stdout = std::io::stdout();
    for pkg in parse_pm_system_packages(&out) {
        let _ = writeln!(stdout, "{pkg}");
    }
    Ok(())
}

/// Parsed freeform Android standard task from `dumpsys activity containers`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidFreeformTask {
    task_id: String,
    bounds: (i32, i32, i32, i32),
    packages: Vec<String>,
}

/// Snapshot of Android `Display 0` size and visible freeform tasks parsed from `dumpsys activity containers`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct AndroidContainerSnapshot {
    display_size: Option<(u32, u32)>,
    freeform_tasks: Vec<AndroidFreeformTask>,
}

fn container_is_running() -> bool {
    run_checked(WAYDROID, &["status"])
        .is_ok_and(|s| s.contains("Container:\tRUNNING") || s.contains("Container: RUNNING"))
}

fn parse_rect_bounds(line: &str, key: &str) -> Option<(i32, i32, i32, i32)> {
    // Match strictly whole whitespace-delimited tokens so `"bounds="` never matches `"requested-bounds="`.
    let rest = line.split_whitespace().find_map(|tok| tok.strip_prefix(key))?;
    let rest = rest.strip_prefix('[')?;
    let (first, after_first) = rest.split_once("][")?;
    let (second, _) = after_first.split_once(']')?;
    let (l, t) = first.split_once(',')?;
    let (r, b) = second.split_once(',')?;
    Some((l.trim().parse().ok()?, t.trim().parse().ok()?, r.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn extract_activity_package(line: &str) -> Option<String> {
    let ar_pos = line.find("ActivityRecord{")?;
    let rest = &line[ar_pos + "ActivityRecord{".len()..];
    for tok in rest.split_whitespace() {
        if let Some((pkg, _)) = tok.split_once('/')
            && validate_android_pkg_name(pkg).is_ok()
        {
            return Some(pkg.to_owned());
        }
    }
    None
}

fn parse_android_containers(dump: &str) -> AndroidContainerSnapshot {
    let mut snap = AndroidContainerSnapshot::default();
    let mut cur_task_idx: Option<(usize, usize)> = None; // (indent, idx)

    for line in dump.lines() {
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let trimmed = line.trim();
        if let Some((task_indent, _)) = cur_task_idx
            && indent <= task_indent
        {
            cur_task_idx = None;
        }

        if (trimmed.contains("Display 0 ") || (snap.display_size.is_none() && trimmed.starts_with("ROOT ")))
            && let Some((l, t, r, b)) = parse_rect_bounds(trimmed, "bounds=")
            && r > l
            && b > t
            && let (Ok(w), Ok(h)) = (u32::try_from(r - l), u32::try_from(b - t))
            && (200..=16384).contains(&w)
            && (200..=16384).contains(&h)
        {
            snap.display_size = Some((w, h));
        }

        if let Some(tpos) = trimmed.find("Task=")
            && trimmed.contains("type=standard")
            && trimmed.contains("mode=freeform")
            && let Some(bounds) = parse_rect_bounds(trimmed, "bounds=")
        {
            let digits: String = trimmed[tpos + "Task=".len()..].chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                let idx = snap.freeform_tasks.len();
                snap.freeform_tasks.push(AndroidFreeformTask { task_id: digits, bounds, packages: Vec::new() });
                cur_task_idx = Some((indent, idx));
            }
            continue;
        }

        if let Some((_, idx)) = cur_task_idx
            && let Some(pkg) = extract_activity_package(trimmed)
            && !snap.freeform_tasks[idx].packages.contains(&pkg)
        {
            snap.freeform_tasks[idx].packages.push(pkg);
        }
    }
    snap
}

fn parse_window_spec(raw: &str) -> Result<(String, u32, u32), HelperError> {
    let (pkg, dims) = raw
        .split_once(':')
        .ok_or_else(|| HelperError::Refused(format!("invalid window fit spec {raw:?} (expected pkg:WxH)")))?;
    validate_android_pkg_name(pkg)?;
    let (w_s, h_s) = dims
        .split_once('x')
        .ok_or_else(|| HelperError::Refused(format!("invalid dimensions in window fit spec {raw:?}")))?;
    let w: u32 = w_s
        .parse()
        .ok()
        .filter(|&v| (200..=16384).contains(&v))
        .ok_or_else(|| HelperError::Refused(format!("invalid window width {w_s:?}")))?;
    let h: u32 = h_s
        .parse()
        .ok()
        .filter(|&v| (200..=16384).contains(&v))
        .ok_or_else(|| HelperError::Refused(format!("invalid window height {h_s:?}")))?;
    Ok((pkg.to_owned(), w, h))
}

fn parse_dpi_spec(raw: &str) -> Result<Option<u32>, HelperError> {
    let Some(val) = raw.strip_prefix("dpi:") else {
        return Ok(None);
    };
    let dpi: u32 =
        val.parse().ok().filter(|&v| (120..=480).contains(&v)).ok_or_else(|| {
            HelperError::Refused(format!("invalid Android display density {val:?} (expected 120..=480)"))
        })?;
    Ok(Some(dpi))
}

fn parse_effective_wm_density(output: &str) -> Option<u32> {
    let mut physical = None;
    let mut override_dpi = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("Override density:") {
            override_dpi = val.trim().parse::<u32>().ok();
        } else if let Some(val) = trimmed.strip_prefix("Physical density:") {
            physical = val.trim().parse::<u32>().ok();
        }
    }
    override_dpi.or(physical)
}

fn sync_android_display_density(target_dpi: u32) {
    let cur = run_checked(WAYDROID, &["shell", "--", "wm", "density"]).unwrap_or_default();
    if parse_effective_wm_density(&cur) == Some(target_dpi) {
        return;
    }
    let dpi_s = target_dpi.to_string();
    let _ = run_checked(WAYDROID, &["shell", "--", "wm", "density", &dpi_s]);
}

fn compute_task_resizes(
    snap: &AndroidContainerSnapshot,
    specs: &BTreeMap<String, (u32, u32)>,
) -> Vec<(String, u32, u32)> {
    let single_tile_fallback = (specs.len() == 1).then(|| specs.values().next().copied()).flatten();
    let mut actions = Vec::new();
    for task in &snap.freeform_tasks {
        let raw_target =
            task.packages.iter().find_map(|p| specs.get(p).copied()).or(single_tile_fallback).or(snap.display_size);
        let Some((mut target_width, mut target_height)) = raw_target else { continue };
        // Never resize a task larger than Android's active Display 0 bounds so app contents never
        // overflow past the visible Wayland tile surface (`H287`).
        if let Some((disp_w, disp_h)) = snap.display_size {
            target_width = target_width.min(disp_w).max(200);
            target_height = target_height.min(disp_h).max(200);
        }
        let Ok(right_px) = i32::try_from(target_width) else { continue };
        let Ok(bottom_px) = i32::try_from(target_height) else { continue };
        if task.bounds != (0, 0, right_px, bottom_px) {
            actions.push((task.task_id.clone(), target_width, target_height));
        }
    }
    actions
}

/// Ensure Android 13 `WindowManager` allows EVERY app (including fixed-orientation or non-resizable
/// phone apps) to dynamically reflow between portrait (`w < h`) and landscape (`w >= h`) layouts
/// matching its live NeoDesk tile dimensions without letterboxing (`H274`).
///
/// Gated by volatile per-boot property `sys.neodesk.wm_resizable` so volatile in-memory `wm`
/// settings (`set-sandbox-display-apis`, `set-letterbox-style`, `set-ignore-orientation-request`)
/// are always applied once per container boot even when persistent `enable_freeform_support` is
/// already `1`, while subsequent syncs pay only a single `getprop` check.
fn apply_android_orientation_resizability() {
    let applied = run_checked(WAYDROID, &["shell", "--", "getprop", "sys.neodesk.wm_resizable"]).unwrap_or_default();
    if applied.trim() == "1" {
        return;
    }
    let _ = run_checked(WAYDROID, &["shell", "--", "settings", "put", "global", "force_resizable_activities", "1"]);
    let _ = run_checked(WAYDROID, &["shell", "--", "settings", "put", "global", "enable_freeform_support", "1"]);
    let _ = run_checked(WAYDROID, &["shell", "--", "wm", "set-ignore-orientation-request", "true"]);
    let _ = run_checked(WAYDROID, &["shell", "--", "wm", "set-sandbox-display-apis", "true"]);
    let _ = run_checked(
        WAYDROID,
        &["shell", "--", "wm", "set-letterbox-style", "--aspectRatio", "1.0", "--minAspectRatioForUnresizable", "1.0"],
    );
    let _ = run_checked(WAYDROID, &["shell", "--", "setprop", "sys.neodesk.wm_resizable", "1"]);
}

/// Validate an Android IME component identifier (e.g. `com.android.inputmethod.latin/.LatinIME`).
fn is_valid_ime_component(id: &str) -> bool {
    let Some((pkg, svc)) = id.split_once('/') else {
        return false;
    };
    validate_android_pkg_name(pkg).is_ok()
        && !svc.is_empty()
        && svc.len() <= 200
        && svc.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$'))
}

/// Enforce Android soft on-screen keyboard suppression whenever a physical keyboard is attached
/// (`H271`), and automatically re-enable `LatinIME` on keyboardless touch tablets.
///
/// Android 13 ignores `show_ime_with_hard_keyboard=0` whenever an app calls `showSoftInput`
/// explicitly (`SHOW_EXPLICIT`), so disabling enabled soft IME services + `com.android.inputmethod.latin`
/// while a physical keyboard is present guarantees the Android on-screen keyboard can NEVER pop up,
/// while physical hardware keyboard input (`wayland_keyboard`) continues working natively.
fn sync_android_soft_ime(has_physical_keyboard: bool) {
    let desired_setting = if has_physical_keyboard { "0" } else { "1" };
    let current_setting =
        run_checked(WAYDROID, &["shell", "--", "settings", "get", "secure", "show_ime_with_hard_keyboard"])
            .unwrap_or_default();
    if current_setting.trim() != desired_setting {
        let _ = run_checked(
            WAYDROID,
            &["shell", "--", "settings", "put", "secure", "show_ime_with_hard_keyboard", desired_setting],
        );
    }

    let enabled_imes = run_checked(WAYDROID, &["shell", "--", "ime", "list", "-s"]).unwrap_or_default();
    let active_ids: Vec<&str> = enabled_imes.lines().map(str::trim).filter(|l| is_valid_ime_component(l)).collect();
    if has_physical_keyboard {
        if !active_ids.is_empty() {
            for ime_id in active_ids {
                let _ = run_checked(WAYDROID, &["shell", "--", "ime", "disable", ime_id]);
            }
            let _ = run_checked(
                WAYDROID,
                &["shell", "--", "pm", "disable-user", "--user", "0", "com.android.inputmethod.latin"],
            );
        }
    } else if active_ids.is_empty() {
        let _ = run_checked(WAYDROID, &["shell", "--", "pm", "enable", "com.android.inputmethod.latin"]);
        let _ = run_checked(WAYDROID, &["shell", "--", "ime", "enable", "com.android.inputmethod.latin/.LatinIME"]);
        let _ = run_checked(WAYDROID, &["shell", "--", "ime", "set", "com.android.inputmethod.latin/.LatinIME"]);
    }
}

/// Synchronize live desktop ergonomics inside the running Android runtime (`H271`, `H272`, `H274`):
/// 1. Suppress Android's software on-screen keyboard (`show_ime_with_hard_keyboard=0` + soft IME
///    disable) whenever a real physical keyboard is attached (or re-enable on touch tablets).
/// 2. Ensure dynamic portrait/landscape resizability (`force_resizable_activities=1`,
///    `enable_freeform_support=1`, `set-ignore-orientation-request true`, `set-sandbox-display-apis true`).
/// 3. Fit every visible freeform standard Android task cleanly to `(0, 0, target_w, target_h)` —
///    using each mapped `neodesk-comp` Wayland window's exact physical tile dimensions (or `Display 0`
///    size for auxiliary/in-app tasks) — skipping tasks whose bounds already match so zero flicker occurs.
pub(crate) fn android_sync_desktop(specs_raw: &[&str], _env: &mut Environment<'_>) -> Result<(), HelperError> {
    let mut target_dpi: Option<u32> = None;
    let mut specs = BTreeMap::new();
    let mut window_spec_count = 0_usize;
    for &raw in specs_raw {
        if let Some(dpi) = parse_dpi_spec(raw)? {
            target_dpi = Some(dpi);
            continue;
        }
        window_spec_count += 1;
        if window_spec_count > 16 {
            return Err(HelperError::Refused("too many Android window specs (maximum 16)".to_owned()));
        }
        let (pkg, w, h) = parse_window_spec(raw)?;
        specs.insert(pkg, (w, h));
    }

    // 1. Enforce physical-keyboard soft IME suppression idempotently (`H271`).
    let has_kbd = neodesk_core::devices::has_physical_keyboard(Path::new("/sys"));
    sync_android_soft_ime(has_kbd);
    let desired_ime = if has_kbd { "0" } else { "1" };

    // 2. Enforce dynamic portrait/landscape orientation & resizability across all Android apps (`H274`).
    apply_android_orientation_resizability();

    // 3. Match Android logical display density (160 dpi * Wayland monitor scale) so Play Store and
    //    Android apps scale 1:1 with native desktop UI instead of Waydroid's oversized 360 dpi default (`H287`).
    if let Some(dpi) = target_dpi {
        sync_android_display_density(dpi);
    }

    // 4. Fit every visible freeform task whose bounds differ from `[0, 0][target_w, target_h]` (`H272`, `H287`).
    let dump = run_checked(WAYDROID, &["shell", "--", "dumpsys", "activity", "containers"])?;
    let snap = parse_android_containers(&dump);
    let resizes = compute_task_resizes(&snap, &specs);
    for (task_id, tw, th) in &resizes {
        let w_s = tw.to_string();
        let h_s = th.to_string();
        let _ = run_checked(WAYDROID, &["shell", "--", "am", "task", "resize", task_id, "0", "0", &w_s, &h_s]);
    }
    let _ = writeln!(
        std::io::stdout(),
        "Synced Android desktop (show_ime_with_hard_keyboard={desired_ime}, resized {} task(s)).",
        resizes.len()
    );
    Ok(())
}

/// Resize the running Android task(s) for `package_name` to `(0, 0, width, height)` physical pixels so it fills its
/// tiled NeoDesk Wayland window edge-to-edge without freeform pillarbox offset.
pub(crate) fn android_fit_window(
    package_name: &str,
    width_raw: &str,
    height_raw: &str,
    _env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    validate_android_pkg_name(package_name)?;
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

    let w_s = width.to_string();
    let h_s = height.to_string();
    if let Ok(containers) = run_checked(WAYDROID, &["shell", "--", "dumpsys", "activity", "containers"]) {
        let snap = parse_android_containers(&containers);
        let mut matched = false;
        let Ok(width_px) = i32::try_from(width) else { return Ok(()) };
        let Ok(height_px) = i32::try_from(height) else { return Ok(()) };
        for task in snap.freeform_tasks.iter().filter(|t| t.packages.iter().any(|p| p == package_name)) {
            matched = true;
            if task.bounds != (0, 0, width_px, height_px) {
                let _ = run_checked(
                    WAYDROID,
                    &["shell", "--", "am", "task", "resize", &task.task_id, "0", "0", &w_s, &h_s],
                );
            }
            let _ = writeln!(std::io::stdout(), "Fitted {package_name} task #{} to {width}x{height}.", task.task_id);
        }
        if matched {
            return Ok(());
        }
    }

    let dump = run_checked(WAYDROID, &["shell", "--", "dumpsys", "activity", "activities"])?;
    let Some(task_id) = find_task_id_for_package(&dump, package_name) else {
        return Ok(()); // task not visible yet; harmless no-op
    };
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

fn validate_android_pkg_name(package_name: &str) -> Result<(), HelperError> {
    if package_name.is_empty()
        || package_name.len() > 200
        || !package_name.contains('.')
        || !package_name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
        || package_name.starts_with('.')
        || package_name.ends_with('.')
        || package_name.contains("..")
    {
        return Err(HelperError::Refused(format!("invalid Android package name {package_name:?}")));
    }
    Ok(())
}

/// Resolve the calling human desktop user's `(uid, gid, home)` from `PKEXEC_UID` (or effective UID) and `/etc/passwd`.
fn resolve_caller_human_user(env: &Environment<'_>) -> Result<(u32, u32, PathBuf), HelperError> {
    let caller_uid = env
        .caller_uid_override
        .or_else(|| std::env::var("PKEXEC_UID").ok().and_then(|s| s.parse::<u32>().ok()))
        .or_else(|| {
            fs::read_to_string("/proc/self/status").ok().and_then(|s| {
                s.lines().find_map(|l| l.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok())
            })
        })
        .ok_or_else(|| HelperError::Refused("unable to identify calling desktop user".to_owned()))?;
    let passwd = fs::read_to_string(&env.passwd_file)?;
    for line in passwd.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() >= 6
            && let Ok(uid) = cols[2].parse::<u32>()
            && let Ok(gid) = cols[3].parse::<u32>()
            && uid == caller_uid
        {
            let home = PathBuf::from(cols[5]);
            if uid < 1000 && caller_uid != 0 {
                return Err(HelperError::Refused("caller is not a human desktop user".to_owned()));
            }
            if !home.is_absolute() || home == Path::new("/") {
                return Err(HelperError::Refused("invalid home directory".to_owned()));
            }
            return Ok((uid, gid, home));
        }
    }
    Err(HelperError::Refused(format!("no passwd entry for caller uid {caller_uid}")))
}

/// Read the Android Google Services Framework numeric `android_id` needed for Google Play Protect
/// device certification (`https://www.google.com/android/uncertified/`) (`H263`).
pub(crate) fn android_gsf_id(env: &mut Environment<'_>) -> Result<(), HelperError> {
    const QUERY: &str = "select value from main where name = 'android_id';";
    const CONTAINER_DB: &str = "/data/data/com.google.android.gsf/databases/gservices.db";

    // 1. Prefer querying inside the running container (captures freshly minted GSF ID immediately).
    let mut raw = run_checked(WAYDROID, &["shell", "--", "sqlite3", CONTAINER_DB, QUERY]).ok();
    // 2. Fallback to reading the host-side gservices.db via `/usr/bin/sqlite3` when container sqlite3 is absent/stopped.
    if raw.as_deref().is_none_or(|s| s.trim().is_empty())
        && Path::new("/usr/bin/sqlite3").is_file()
        && let Ok((_, _, home)) = resolve_caller_human_user(env)
        && let Ok(host_db) = resolve_no_symlink_path(
            &home,
            Path::new(".local/share/waydroid/data/data/com.google.android.gsf/databases/gservices.db"),
        )
        && host_db.is_file()
    {
        raw = run_checked("/usr/bin/sqlite3", &[&host_db.to_string_lossy(), QUERY]).ok();
    }
    let id = raw.as_deref().and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty())).unwrap_or("");
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HelperError::Failed(
            "Google Play Services device ID is not initialized yet — open Google Play Store once first.".to_owned(),
        ));
    }
    let _ = writeln!(std::io::stdout(), "{id}");
    Ok(())
}

/// Score an APK archive icon entry (higher = sharper launcher icon) when extracting icons from Play Store-installed APKs.
fn score_apk_icon_entry(name: &str) -> i32 {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_png = ext.eq_ignore_ascii_case("png");
    if !(is_png || ext.eq_ignore_ascii_case("webp")) {
        return -1;
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("_background") || lower.contains("_monochrome") || lower.contains("notification") {
        return -1;
    }
    let mut score = 0;
    if lower.contains("ic_launcher") {
        score += 100;
    } else if lower.contains("launcher") || lower.contains("app_icon") {
        score += 60;
    } else if lower.contains("mipmap") {
        score += 30;
    } else {
        return -1;
    }
    if lower.contains("xxxhdpi") {
        score += 50;
    } else if lower.contains("xxhdpi") {
        score += 40;
    } else if lower.contains("xhdpi") {
        score += 30;
    } else if lower.contains("hdpi") {
        score += 20;
    } else if lower.contains("mdpi") {
        score += 10;
    }
    if is_png {
        score += 8;
    }
    if lower.contains("_round") {
        score += 4;
    }
    score
}

fn is_valid_raster_icon(bytes: &[u8]) -> bool {
    if bytes.len() < 128 || bytes.len() > MAX_ICON_BYTES {
        return false;
    }
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let is_webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    is_png || is_webp
}

fn read_bounded_bytes(mut reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, HelperError> {
    let mut buf = Vec::new();
    reader.by_ref().take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(HelperError::Refused("icon payload exceeds maximum 4 MiB bound".to_owned()));
    }
    Ok(buf)
}

/// Extract the highest-resolution raster launcher icon for an already-installed Android package
/// (including apps installed directly inside Google Play Store) and stream raw PNG/WebP bytes to
/// stdout (`H263`, hardened `M-1`):
/// - Every file inside `$HOME/.local/share/waydroid/data` is opened strictly via `openat(O_NOFOLLOW)`
///   on an already-verified `home_fd` (`st_uid == uid`, `st_nlink == 1`) with zero TOCTOU race.
/// - `bsdtar` parses APK archives strictly with dropped unprivileged `(uid, gid)` and bounded 4 MiB reads.
pub(crate) fn android_export_icon(package_name: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    validate_android_pkg_name(package_name)?;
    let (uid, gid, home) = resolve_caller_human_user(env)?;
    let (home_fd, home_st) = open_dir_nofollow(&home)?;
    if home_st.st_uid != uid {
        return Err(HelperError::Refused("home directory is not owned by caller".to_owned()));
    }
    let waydroid_data_fd = open_no_symlink_dir_under(&home_fd, Path::new(".local/share/waydroid/data"))?;

    // 1. Prefer Waydroid's already-rendered adaptive PNG icon via race-free `openat(O_NOFOLLOW)`.
    if let Ok((icon_file, icon_st)) =
        open_no_symlink_file_under(&waydroid_data_fd, Path::new(&format!("icons/{package_name}.png")))
        && icon_st.st_nlink == 1
        && (icon_st.st_uid == uid || icon_st.st_uid == 1000)
        && let Ok(bytes) = read_bounded_bytes(icon_file, MAX_ICON_BYTES)
        && bytes.len() >= 256
        && is_valid_raster_icon(&bytes)
    {
        std::io::stdout().write_all(&bytes)?;
        return Ok(());
    }

    // 2. Locate base.apk via `pm path <pkg>`, open race-free with `openat(O_NOFOLLOW)`, and parse the
    //    APK archive strictly with unprivileged `(uid, gid)` and a hard 4 MiB output ceiling.
    let pm_out = run_checked(WAYDROID, &["shell", "--", "pm", "path", package_name])?;
    let rel_apk = pm_out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .find(|p| p.ends_with("/base.apk"))
        .or_else(|| pm_out.lines().find_map(|l| l.trim().strip_prefix("package:")))
        .and_then(|p| p.strip_prefix("/data/"))
        .ok_or_else(|| HelperError::Failed(format!("could not locate installed APK for {package_name}")))?;
    let (mut apk_file, apk_st) = open_no_symlink_file_under(&waydroid_data_fd, Path::new(rel_apk))?;
    if apk_st.st_nlink != 1 || !(apk_st.st_uid == uid || apk_st.st_uid == 1000) {
        return Err(HelperError::Refused(format!(
            "refusing untrusted APK file ownership/link count for {package_name}"
        )));
    }

    let list_child = Command::new(BSDTAR)
        .args(["-tf", "-"])
        .uid(uid)
        .gid(gid)
        .stdin(apk_file.try_clone()?)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let list_out = list_child.wait_with_output()?;
    if !list_out.status.success() {
        return Err(HelperError::Failed(format!("could not list APK entries for {package_name}")));
    }
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    let best_entry = list_text
        .lines()
        .map(str::trim)
        .filter_map(|name| {
            let s = score_apk_icon_entry(name);
            (s > 0).then_some((s, name))
        })
        .max_by_key(|(s, _)| *s)
        .map(|(_, name)| name.to_owned())
        .ok_or_else(|| HelperError::Failed(format!("no raster icon entry in APK for {package_name}")))?;

    apk_file.seek(SeekFrom::Start(0))?;
    let mut extract_child = Command::new(BSDTAR)
        .args(["-xOf", "-", "--", &best_entry])
        .uid(uid)
        .gid(gid)
        .stdin(apk_file)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let bytes = {
        let Some(stdout) = extract_child.stdout.take() else {
            let _ = extract_child.kill();
            let _ = extract_child.wait();
            return Err(HelperError::Failed("missing bsdtar stdout pipe".to_owned()));
        };
        let res = read_bounded_bytes(stdout, MAX_ICON_BYTES);
        if res.is_err() {
            let _ = extract_child.kill();
        }
        res
    };
    let status = extract_child.wait()?;
    let bytes = bytes?;
    if !status.success() || !is_valid_raster_icon(&bytes) {
        return Err(HelperError::Failed(format!("could not extract valid raster icon entry {best_entry}")));
    }
    std::io::stdout().write_all(&bytes)?;
    Ok(())
}

/// Core Android / `LineageOS` / `GApps` system packages that must never be uninstalled, while
/// allowing user-installed Play Store Google apps (`com.google.android.youtube`, `com.google.android.gm`,
/// `com.google.android.calculator`, `com.android.chrome`, etc.) that reside under `/data/app/`.
fn is_protected_android_system_pkg(pkg: &str) -> bool {
    const EXACT_PROTECTED: &[&str] = &[
        "com.android.vending",
        "com.google.android.gms",
        "com.google.android.gsf",
        "com.google.android.gsf.login",
        "com.google.android.setupwizard",
        "com.google.android.packageinstaller",
        "com.google.android.permissioncontroller",
        "com.google.android.webview",
        "com.google.android.googlequicksearchbox",
        "com.google.android.tts",
        "com.google.android.inputmethod.latin",
        "com.google.android.partnersetup",
        "com.google.android.feedback",
        "com.google.android.backuptransport",
        "com.google.android.configupdater",
        "com.google.android.onetimeinitializer",
    ];
    if EXACT_PROTECTED.contains(&pkg) {
        return true;
    }
    if pkg == "com.android.chrome" {
        return false;
    }
    for prefix in [
        "com.android.",
        "org.lineageos.",
        "android.",
        "com.google.android.ext.",
        "com.google.android.overlay.",
        "com.google.android.providers.",
    ] {
        if pkg.starts_with(prefix) {
            return true;
        }
    }
    false
}

/// Atomically uninstall a user-installed Android app cleanly inside the running container via `pm uninstall`
/// (upstream `waydroid app remove` fails with code `-3` on Android 13 while still returning exit code 0).
/// Protects both core system/GApps packages AND any ROM-resident package outside `/data/app/`.
pub(crate) fn android_uninstall(package_name: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    validate_android_pkg_name(package_name)?;
    if is_protected_android_system_pkg(package_name) {
        return Err(HelperError::Refused(format!("refusing to uninstall system Android package {package_name:?}")));
    }
    // Defense in depth: verify installed package lives in `/data/app/` (never `/system/`, `/product/`, `/vendor/`).
    if let Ok(paths) = run_checked(WAYDROID, &["shell", "--", "pm", "path", package_name]) {
        let mut saw_path = false;
        let mut has_data_apk = false;
        for line in paths.lines() {
            if let Some(p) = line.trim().strip_prefix("package:") {
                saw_path = true;
                if p.starts_with("/data/app/") {
                    has_data_apk = true;
                }
            }
        }
        if saw_path && !has_data_apk {
            return Err(HelperError::Refused(format!("refusing to uninstall ROM system package {package_name:?}")));
        }
    }
    let out = run_checked(WAYDROID, &["shell", "--", "pm", "uninstall", package_name])?;
    if out.contains("Success") || out.contains("Unknown package") || out.contains("not installed") {
        let _ = writeln!(std::io::stdout(), "Uninstalled Android package {package_name}.");
        return Ok(());
    }
    Err(HelperError::Failed(format!("pm uninstall {package_name} failed: {out}")))
}

/// Atomically install a folder of split `.apk` files (`.xapk`/`.apkm`/`.apks`) into the running Android container
/// via `pm install-create` → `pm install-write` → `pm install-commit`.
/// Hardened (`H-1`): opens staging directory and every `.apk` with `O_NOFOLLOW | O_NONBLOCK`, verifying via
/// `fstat` that every descriptor is a regular file owned by the calling user (never root/other users) before
/// streaming the already-opened descriptor directly into `pm install-write`.
pub(crate) fn android_install_splits(staging_dir_raw: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if staging_dir_raw.is_empty()
        || !staging_dir_raw.starts_with('/')
        || Path::new(staging_dir_raw).components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(HelperError::Refused(format!("invalid split APK staging directory {staging_dir_raw:?}")));
    }
    let (caller_uid, _caller_gid, _home) = resolve_caller_human_user(env)?;
    let (staging_fd, staging_st) = open_dir_nofollow(Path::new(staging_dir_raw))?;
    if caller_uid != 0 && staging_st.st_uid != caller_uid {
        return Err(HelperError::Refused("staging directory must be owned by calling user".to_owned()));
    }

    let mut apk_names: Vec<String> = Vec::new();
    for entry in fs::read_dir(staging_dir_raw)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        if Path::new(&fname).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("apk")) {
            apk_names.push(fname);
        }
    }
    apk_names.sort();
    if apk_names.is_empty() {
        return Err(HelperError::Refused("no .apk files found in staging directory".to_owned()));
    }

    let mut opened_apks: Vec<(String, fs::File, u64)> = Vec::with_capacity(apk_names.len());
    for fname in apk_names {
        let (file, st) = open_no_symlink_file_under(&staging_fd, Path::new(&fname))?;
        if caller_uid != 0 && st.st_uid != caller_uid {
            return Err(HelperError::Refused(format!("refusing split APK {fname:?} not owned by calling user")));
        }
        let Ok(size) = u64::try_from(st.st_size) else {
            return Err(HelperError::Refused(format!("invalid file size for split APK {fname:?}")));
        };
        opened_apks.push((fname, file, size));
    }

    let total_size: u64 = opened_apks.iter().map(|(_, _, sz)| *sz).sum();
    let total_str = total_size.to_string();
    let create_out = run_checked(WAYDROID, &["shell", "--", "pm", "install-create", "-r", "-S", &total_str])?;
    let session_id = parse_pm_session_id(&create_out)
        .ok_or_else(|| HelperError::Failed(format!("pm install-create failed: {create_out}")))?;

    for (idx, (fname, file, size)) in opened_apks.into_iter().enumerate() {
        let size_str = size.to_string();
        let split_name = format!("split_{idx}.apk");
        let out = Command::new(WAYDROID)
            .args(["shell", "--", "pm", "install-write", "-S", &size_str, &session_id, &split_name, "-"])
            .stdin(file)
            .output()?;
        if !out.status.success() {
            let _ = run_checked(WAYDROID, &["shell", "--", "pm", "install-abandon", &session_id]);
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(HelperError::Failed(format!("pm install-write failed on {fname}: {err}")));
        }
    }

    let commit_out = run_checked(WAYDROID, &["shell", "--", "pm", "install-commit", &session_id])?;
    if !commit_out.contains("Success") {
        let _ = run_checked(WAYDROID, &["shell", "--", "pm", "install-abandon", &session_id]);
        return Err(HelperError::Failed(format!("pm install-commit failed: {commit_out}")));
    }
    let _ = writeln!(std::io::stdout(), "Installed {} split APK(s) cleanly.", idx_count_msg(total_size));
    Ok(())
}

fn idx_count_msg(total_bytes: u64) -> String {
    format!("split APK set ({total_bytes} bytes)")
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
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn refuses_unknown_arm_translators_and_parses_pm_session_id() {
        let mut runner = |_cmd: &[&str]| 0;
        let mut env = Environment::system(&mut runner);
        assert!(matches!(android_install_arm("evil;rm", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_install_splits("../etc", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_uninstall("com.android.settings", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_uninstall("com.google.android.gms", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_uninstall("com.android.vending", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_uninstall("bad;pkg", &mut env), Err(HelperError::Refused(_))));
        assert!(!is_protected_android_system_pkg("com.google.android.calculator"));
        assert!(!is_protected_android_system_pkg("com.google.android.youtube"));
        assert!(!is_protected_android_system_pkg("com.android.chrome"));

        assert_eq!(parse_pm_session_id("Success: created install session [184920341]"), Some("184920341".to_owned()));
        assert_eq!(parse_pm_session_id("Failure: error"), None);
        assert!(
            score_apk_icon_entry("res/mipmap-xxxhdpi-v4/ic_launcher.png")
                > score_apk_icon_entry("res/mipmap-hdpi-v4/ic_launcher.png")
        );
        assert_eq!(score_apk_icon_entry("res/mipmap-xxxhdpi-v4/ic_launcher_background.png"), -1);
        assert!(matches!(android_export_icon("../evil", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_export_icon("bad;pkg", &mut env), Err(HelperError::Refused(_))));
    }

    #[test]
    fn refuses_symlink_traversal_in_user_folders_and_waydroid_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_home = tmp.path().join("home");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(fake_home.join("Documents")).expect("docs");
        fs::create_dir_all(&outside).expect("outside");
        std::os::unix::fs::symlink(&outside, fake_home.join("Downloads")).expect("symlink downloads");
        let my_uid = fs::symlink_metadata(&fake_home).expect("meta").uid();

        // Real user-owned directory passes; symlinked directory is strictly refused.
        assert_eq!(
            validate_safe_user_folder(&fake_home, "Documents", my_uid),
            Some(fs::canonicalize(fake_home.join("Documents")).expect("canon"))
        );
        assert_eq!(validate_safe_user_folder(&fake_home, "Downloads", my_uid), None);
        assert_eq!(validate_safe_user_folder(&fake_home, "Documents", my_uid.wrapping_add(1)), None);

        // `resolve_no_symlink_path` rejects symlinks anywhere along the path and rejects `..`.
        fs::create_dir_all(fake_home.join(".local/share")).expect("share");
        std::os::unix::fs::symlink(&outside, fake_home.join(".local/share/waydroid")).expect("symlink wd");
        assert!(matches!(
            resolve_no_symlink_path(&fake_home, Path::new(".local/share/waydroid/data")),
            Err(HelperError::Refused(_))
        ));
        assert!(matches!(
            resolve_no_symlink_path(&fake_home, Path::new("Documents/../outside")),
            Err(HelperError::Refused(_))
        ));
        assert!(resolve_no_symlink_path(&fake_home, Path::new("Documents")).is_ok());

        // `open_no_symlink_file_under` blocks symlinked leaf files and `..` while accepting regular files.
        let secret = outside.join("secret.txt");
        fs::write(&secret, b"top-secret").expect("secret");
        let regular = fake_home.join("Documents/ok.apk");
        fs::write(&regular, b"PK\x03\x04demo").expect("regular");
        std::os::unix::fs::symlink(&secret, fake_home.join("Documents/evil.apk")).expect("evil symlink");
        let (home_fd, _) = open_dir_nofollow(&fake_home).expect("open home");
        assert!(open_no_symlink_file_under(&home_fd, Path::new("Documents/ok.apk")).is_ok());
        assert!(matches!(
            open_no_symlink_file_under(&home_fd, Path::new("Documents/evil.apk")),
            Err(HelperError::Refused(_))
        ));

        // `android_install_splits` refuses staging dirs containing symlinked `.apk` entries (`H-1`).
        let mut runner = |_cmd: &[&str]| 0;
        let mut env = crate::tests::test_env(tmp.path(), &mut runner);
        fs::write(&env.passwd_file, format!("alex:x:{my_uid}:{my_uid}:Alex:{}:/bin/bash\n", fake_home.display()))
            .expect("passwd");
        env.caller_uid_override = Some(my_uid);
        assert!(matches!(
            android_install_splits(&fake_home.join("Documents").to_string_lossy(), &mut env),
            Err(HelperError::Refused(_))
        ));
        // Staging dir owned by a different user is also refused.
        env.caller_uid_override = Some(my_uid.wrapping_add(1));
        fs::write(
            &env.passwd_file,
            format!(
                "alex:x:{my_uid}:{my_uid}:Alex:{}:/bin/bash\nbob:x:{}:{}:Bob:{}:/bin/bash\n",
                fake_home.display(),
                my_uid.wrapping_add(1),
                my_uid.wrapping_add(1),
                outside.display()
            ),
        )
        .expect("passwd2");
        assert!(matches!(
            android_install_splits(&fake_home.join("Documents").to_string_lossy(), &mut env),
            Err(HelperError::Refused(_))
        ));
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

    #[test]
    fn renders_neodesk_lxc_io_config_and_inserts_include_after_session() {
        let safe_mounts =
            vec![(PathBuf::from("/home/alex/Downloads"), "Download"), (PathBuf::from("/home/alex/Videos"), "Movies")];
        let cfg = render_neodesk_lxc_io_config(
            &safe_mounts,
            &[PathBuf::from("/dev/media0")],
            &[PathBuf::from("/dev/input/js0"), PathBuf::from("/dev/input/event14")],
        );
        assert!(
            cfg.contains("/home/alex/Downloads mnt_extra/neodesk_host/Download none rbind,create=dir,optional 0 0")
        );
        assert!(cfg.contains("/home/alex/Videos mnt_extra/neodesk_host/Movies none rbind,create=dir,optional 0 0"));
        assert!(cfg.contains("/dev/bus/usb dev/bus/usb none rbind,create=dir,optional 0 0"));
        assert!(cfg.contains("/dev/media0 dev/media0 none bind,create=file,optional 0 0"));
        assert!(cfg.contains("/dev/input/js0 dev/input/js0 none bind,create=file,optional 0 0"));
        assert!(cfg.contains("/dev/input/event14 dev/input/event14 none bind,create=file,optional 0 0"));
        assert!(SHARED_FOLDERS_INIT_RC.contains("sys.boot_completed=1"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("/mnt/pass_through/0/emulated/0/"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("show_ime_with_hard_keyboard 0"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("com.android.inputmethod.latin"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("force_resizable_activities 1"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("enable_freeform_support 1"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("set-ignore-orientation-request true"));
        assert!(SHARED_FOLDERS_MOUNT_SH.contains("set-sandbox-display-apis true"));
        assert!(is_valid_ime_component("com.android.inputmethod.latin/.LatinIME"));
        assert!(!is_valid_ime_component("bad;cmd/.Ime"));

        let base = "lxc.include = /var/lib/waydroid/lxc/waydroid/config_nodes\nlxc.include = /var/lib/waydroid/lxc/waydroid/config_session\nlxc.uts.name = waydroid\n";
        let updated = ensure_lxc_include_line(base, Path::new(WAYDROID_LXC_NEODESK));
        let sess_pos = updated.find("config_session").expect("session");
        let nd_pos = updated.find("config_neodesk").expect("neodesk");
        assert!(nd_pos > sess_pos, "config_neodesk must follow config_session so bind mounts layer over session");
        assert_eq!(ensure_lxc_include_line(&updated, Path::new(WAYDROID_LXC_NEODESK)), updated, "idempotent");
    }

    #[test]
    fn gamepad_bitmap_filter_allows_controllers_and_blocks_keyboards() {
        // Pure gamepad: BTN_SOUTH (0x130 = bit 304 -> word 4 bit 48 = 0x0001000000000000).
        let gamepad = "1000000000000 0 0 0 0";
        assert!(is_gamepad_only_key_bitmap(gamepad));
        // Full keyboard (has KEY_Q..KEY_P in word 0 = bits 16..=25 = 0x03ff0000) even if a gamepad bit is set.
        let keyboard = "1000000000000 0 0 0 03ff0000";
        assert!(!is_gamepad_only_key_bitmap(keyboard));
        assert!(!is_gamepad_only_key_bitmap("0"));
    }

    #[test]
    fn refuses_unauthorized_or_system_users_for_android_io() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |_argv: &[&str]| 0;
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::write(
            &env.passwd_file,
            "root:x:0:0:root:/root:/bin/bash\nalex:x:1000:1000:Alex:/home/alex:/bin/bash\nbob:x:1001:1001:Bob:/home/bob:/bin/bash\n",
        )
        .expect("passwd");
        env.caller_uid_override = Some(1000);
        assert!(matches!(resolve_authorized_human_user("root", &env), Err(HelperError::Refused(_))));
        assert!(matches!(resolve_authorized_human_user("bob", &env), Err(HelperError::Refused(_))));
        assert!(matches!(resolve_authorized_human_user("../evil", &env), Err(HelperError::Refused(_))));
        assert_eq!(
            resolve_authorized_human_user("alex", &env).expect("alex"),
            (1000, 1000, PathBuf::from("/home/alex"))
        );
    }

    #[test]
    fn parses_android_containers_and_computes_minimal_idempotent_task_resizes() {
        let sample = "\
ACTIVITY MANAGER CONTAINERS (dumpsys activity containers)
ROOT type=undefined mode=fullscreen override-mode=undefined requested-bounds=[0,0][0,0] bounds=[0,0][1260,1516]
  #0 Display 0 name=\"Built-in Screen\" type=undefined mode=fullscreen override-mode=fullscreen requested-bounds=[0,0][0,0] bounds=[0,0][1260,1516]
       #1 DefaultTaskDisplayArea type=undefined mode=freeform override-mode=freeform requested-bounds=[0,0][0,0] bounds=[0,0][1260,1516]
        #4 Task=170 type=standard mode=freeform override-mode=undefined requested-bounds=[0,0][1260,1516] bounds=[0,0][2519,1456]
         #0 ActivityRecord{31a7a4d u0 com.android.vending/com.google.android.finsky.activities.MainActivityPrivate} t170} type=standard mode=freeform
        #3 Task=171 type=standard mode=freeform override-mode=undefined requested-bounds=[0,0][0,0] bounds=[841,61][1696,1515]
         #0 ActivityRecord{abc1234 u0 com.google.android.gms/.auth.uiflows.minutemaid.MinuteMaidActivity} t171} type=standard mode=freeform
        #2 Task=172 type=standard mode=freeform override-mode=undefined requested-bounds=[0,0][0,0] bounds=[0,0][960,1516]
         #0 ActivityRecord{def5678 u0 com.google.android.calculator/com.android.calculator2.Calculator} t172} type=standard mode=freeform
        #1 Task=173 type=standard mode=freeform override-mode=undefined requested-bounds=[0,0][1260,1516] bounds=[120,40][1380,1556]
         #0 ActivityRecord{fed9999 u0 com.example.offset/.MainActivity} t173} type=standard mode=freeform
        #0 Task=1 type=home mode=fullscreen override-mode=undefined requested-bounds=[0,0][0,0] bounds=[0,0][1260,1516]
         #0 ActivityRecord{f7b4026 u0 com.android.launcher3/.uioverrides.QuickstepLauncher} t161} type=home mode=fullscreen
";
        let snap = parse_android_containers(sample);
        assert_eq!(snap.display_size, Some((1260, 1516)), "must parse bounds=, never requested-bounds=[0,0][0,0]");
        assert_eq!(snap.freeform_tasks.len(), 4, "home fullscreen task must be excluded");
        assert_eq!(snap.freeform_tasks[0].task_id, "170");
        assert_eq!(snap.freeform_tasks[0].bounds, (0, 0, 2519, 1456), "must use actual bounds, not requested-bounds");
        assert_eq!(snap.freeform_tasks[0].packages, vec!["com.android.vending"]);
        assert_eq!(snap.freeform_tasks[1].bounds, (841, 61, 1696, 1515));
        assert_eq!(snap.freeform_tasks[2].packages, vec!["com.google.android.calculator"]);
        assert_eq!(snap.freeform_tasks[2].bounds, (0, 0, 960, 1516));
        assert_eq!(snap.freeform_tasks[3].bounds, (120, 40, 1380, 1556));

        let mut specs = BTreeMap::new();
        specs.insert("com.android.vending".to_owned(), (1260, 1516));
        specs.insert("com.google.android.calculator".to_owned(), (960, 1516));
        let resizes = compute_task_resizes(&snap, &specs);
        // Task 170 overflows (despite requested-bounds matching) -> resize to 1260x1516;
        // Task 171 (gms) has offset -> fallback to Display 0 1260x1516;
        // Task 172 (calculator) actual bounds match [0,0][960,1516] (despite requested-bounds=[0,0][0,0]) -> skipped!
        // Task 173 (offset) requested-bounds matched but actual bounds shifted -> resized to Display 0 1260x1516!
        assert_eq!(
            resizes,
            vec![("170".to_owned(), 1260, 1516), ("171".to_owned(), 1260, 1516), ("173".to_owned(), 1260, 1516)]
        );

        let mut runner = |_cmd: &[&str]| 0;
        let mut env = Environment::system(&mut runner);
        assert!(matches!(android_sync_desktop(&["bad;pkg:1200x800"], &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_sync_desktop(&["com.example.app:50x50"], &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_sync_desktop(&["com.example.app:99999x800"], &mut env), Err(HelperError::Refused(_))));
        let too_many = vec!["com.example.app:1200x800"; 17];
        assert!(matches!(android_sync_desktop(&too_many, &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_sync_desktop(&["dpi:90"], &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(android_sync_desktop(&["dpi:999"], &mut env), Err(HelperError::Refused(_))));
        assert_eq!(parse_dpi_spec("dpi:320").expect("valid dpi"), Some(320));
        assert_eq!(parse_dpi_spec("dpi:160").expect("valid dpi"), Some(160));
        assert_eq!(parse_effective_wm_density("Physical density: 360\nOverride density: 320\n"), Some(320));
        assert_eq!(parse_effective_wm_density("Physical density: 360\n"), Some(360));

        // Oversized spec is safely clamped to Display 0 bounds (1260x1516) so contents never clip (`H287`).
        let mut oversized_specs = BTreeMap::new();
        oversized_specs.insert("com.android.vending".to_owned(), (2536, 1516));
        let clamped = compute_task_resizes(&snap, &oversized_specs);
        assert_eq!(clamped[0], ("170".to_owned(), 1260, 1516));

        // Verify `pm list packages -s` parser strips `package:`, rejects invalid lines, and sorts (`#126`).
        let sys_pkgs = parse_pm_system_packages(
            "package:com.google.android.contacts\npackage:com.google.android.apps.restore\npackage:bad;cmd\npackage:com.google.android.contacts\n",
        );
        assert_eq!(
            sys_pkgs,
            vec!["com.google.android.apps.restore".to_owned(), "com.google.android.contacts".to_owned()]
        );
    }
}
