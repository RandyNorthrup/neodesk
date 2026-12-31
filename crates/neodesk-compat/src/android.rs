// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Direct-on-Linux native Android application installer, updater, launcher, uninstaller,
//! and File Explorer thumbnailer backed by `android-translation-layer-neodesk` (`#182`).
//!
//! Runs Android `.apk`/`.xapk`/`.apkm`/`.apks` packages directly as native GTK 4 / Wayland
//! user-space Linux processes — zero second Android OS, zero LXC container, zero network
//! router/bridge, zero privileged daemon, and zero internal translation-layer branding.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_long;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::net::IpAddr;
use std::os::fd::{AsFd, AsRawFd as _, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use glib::prelude::ToVariant as _;
use gtk::gdk_pixbuf::prelude::PixbufLoaderExt as _;
pub use neodesk_compat_core::android::{AndroidMediaFolder, AndroidMediaGrants};
use neodesk_compat_core::android::{
    AndroidPackageInfo, AndroidPackageKind, ApkSignatureInfo, derive_install_portal_digest, extract_package_icon,
    format_android_portal_app_id, inspect_apk_manifest, inspect_apk_permissions, inspect_package,
    is_valid_package_name, render_native_desktop_entry_with_wm_class, verify_apk_signature,
};
use neodesk_core::cluster::{sha256_file_hex, sha256_hex};
use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::neodesk::{NeoDeskComp, WireWindow};
use neodesk_core::paths::XdgDirs;
use nix::fcntl::{AT_FDCWD, FcntlArg, FdFlag, Flock, FlockArg, OFlag, RenameFlags, fcntl, renameat2};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, geteuid};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};

/// Installed direct-on-Linux Android runtime binary (`android-translation-layer-neodesk`).
pub const ATL_BIN: &str = "/usr/bin/android-translation-layer";
const BWRAP_BIN: &str = "/usr/bin/bwrap";
const PASTA_BIN: &str = "/usr/bin/pasta";
const XDG_DBUS_PROXY_BIN: &str = "/usr/bin/xdg-dbus-proxy";
const BSDTAR: &str = "/usr/bin/bsdtar";
const PKEXEC_BIN: &str = "/usr/bin/pkexec";
const NEODESK_HELPER_BIN: &str = "/usr/lib/neodesk/neodesk-helper";
const ATL_PACKAGE_NAME: &str = "android-translation-layer-neodesk";
const PASST_PACKAGE_NAME: &str = "passt";
/// Link-local address inside `pasta`'s isolated network namespace used to forward DNS queries to
/// the host resolver ONLY when host `/etc/resolv.conf` points at a loopback stub (e.g. `127.0.0.53`).
const PASTA_DNS_FORWARD_ADDR: &str = "169.254.2.53";

const SANDBOX_HOME: &str = "/run/neodesk-android";
const SANDBOX_DATA_HOME: &str = "/run/neodesk-android/.local/share";
const SANDBOX_CONFIG_HOME: &str = "/run/neodesk-android/.config";
const SANDBOX_CACHE_HOME: &str = "/run/neodesk-android/.cache";
const SANDBOX_APP_DIR: &str = "/run/neodesk-app";
const SANDBOX_MEDIA_DIR: &str = "/run/neodesk-android/Media";

/// Minimal safe host environment variables forwarded into the cleared `bwrap --clearenv` sandbox
/// (locale, theme, cursor, and graphics renderer hints only — never credentials, API tokens, or
/// raw host display/session IPC addresses).
const SANDBOX_PASSTHROUGH_ENV_VARS: &[&str] = &[
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "LC_MESSAGES",
    "TZ",
    "GTK_THEME",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
    "GSK_RENDERER",
    "GALLIUM_DRIVER",
    "LIBGL_ALWAYS_SOFTWARE",
    "MESA_LOADER_DRIVER_OVERRIDE",
];

static INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Read-only host `/etc` entries required for TLS, DNS, fonts, locales, and GPU/GTK drivers
/// inside the per-app Android sandbox (never exposing host `$HOME`, `/etc/machine-id`, or
/// NetworkManager secrets).
///
/// Notes:
/// - `/etc/localtime` and `/etc/timezone` are mounted separately via [`bind_host_timezone`] so both
///   the `/usr/share/zoneinfo/` symlink target and `/etc/timezone` (which `core-oj-hostdex.jar`
///   reads on Arch systems that omit `/etc/timezone`) resolve the host timezone (`#182`).
/// - `/etc/machine-id` is bind-mounted read-only from a per-app, per-install random identifier
///   ([`app_machine_id_path`]) so `Settings.Secure.ANDROID_ID` cannot correlate across apps,
///   reinstalls, or host services.
const SANDBOX_RO_ETC_PATHS: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/hostname",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/fonts",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/vulkan",
    "/etc/OpenCL",
    "/etc/gtk-4.0",
    "/etc/xdg",
    "/etc/speech-dispatcher",
];

/// Whether the direct-on-Linux Android runtime package is installed on this system.
#[must_use]
pub fn is_runtime_available() -> bool {
    Path::new(ATL_BIN).is_file()
}

/// Directory holding installed user APKs (`$XDG_DATA_HOME/android_translation_layer/_installed_apks_`).
#[must_use]
pub fn installed_apks_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("android_translation_layer/_installed_apks_")
}

/// Stored APK path for an installed package ID.
#[must_use]
pub fn installed_apk_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    installed_apks_dir(dirs).join(format!("{package_name}.apk"))
}

/// Companion split-APK directory for `.xapk`/`.apkm`/`.apks` bundles.
#[must_use]
pub fn installed_splits_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    installed_apks_dir(dirs).join(format!("{package_name}.splits"))
}

/// Sorted list of installed companion split `.apk` files for `package_name` (skips symlinks).
#[must_use]
pub fn installed_split_apk_paths(dirs: &XdgDirs, package_name: &str) -> Vec<PathBuf> {
    let splits_dir = installed_splits_dir(dirs, package_name);
    let Ok(entries) = fs::read_dir(&splits_dir) else {
        return Vec::new();
    };
    let mut splits = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"))
        {
            splits.push(p);
        }
    }
    splits.sort();
    splits
}

/// Per-app user data directory managed by ATL (`$XDG_DATA_HOME/android_translation_layer/<pkg>.apk_`).
///
/// Matches pinned upstream ATL's `<data_home>/android_translation_layer/<apk-basename>_` convention.
#[must_use]
pub fn app_data_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer").join(format!("{package_name}.apk_"))
}

fn legacy_app_data_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer").join(package_name)
}

/// Per-app ART oat/dalvik cache directory (`$XDG_CACHE_HOME/neodesk/android-art/<pkg>`).
///
/// Keeping ART's compiled boot/dex cache per-app avoids cross-app cache sharing while making
/// subsequent launches near-instant after the first `dex2oat` compilation.
#[must_use]
pub fn app_art_cache_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.cache_home.join("neodesk/android-art").join(package_name)
}

/// Expansion OBB directory for an installed package.
#[must_use]
pub fn app_obb_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer/obb").join(package_name)
}

/// Extracted PNG icon path for an installed Android app.
#[must_use]
pub fn app_icon_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("icons/neodesk-android").join(format!("{package_name}.png"))
}

/// Native `.desktop` launcher path for an installed Android app.
#[must_use]
pub fn app_desktop_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("applications").join(format!("neodesk-android-{package_name}.desktop"))
}

/// Pinned cryptographic APK signer record (`$XDG_DATA_HOME/neodesk/android/signers/<pkg>.json`).
#[must_use]
pub fn app_signer_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/android/signers").join(format!("{package_name}.json"))
}

/// Pinned SHA-256 integrity manifest for installed base & split APKs
/// (`$XDG_DATA_HOME/neodesk/android/signers/<pkg>.integrity.json`).
#[must_use]
pub fn app_integrity_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/android/signers").join(format!("{package_name}.integrity.json"))
}

/// Per-install random portal generation token (`$XDG_DATA_HOME/neodesk/android/generations/<pkg>.id`).
///
/// Created fresh on install, rotated on verified key-rotation updates, and deleted on uninstall so
/// reinstalled packages or compromised retired signing keys can never reclaim prior document-portal grants.
#[must_use]
pub fn app_portal_generation_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/android/generations").join(format!("{package_name}.id"))
}

/// Per-app, per-install random 128-bit machine ID (`$XDG_DATA_HOME/neodesk/android/machine-ids/<pkg>.id`).
///
/// Bind-mounted read-only as `/etc/machine-id` inside the sandbox so `Settings.Secure.ANDROID_ID`
/// stays stable across launches for the same installation while never exposing the host
/// `/etc/machine-id` or enabling cross-app/cross-reinstall correlation. Rotated on signer
/// rotation and removed on uninstall.
#[must_use]
pub fn app_machine_id_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/android/machine-ids").join(format!("{package_name}.id"))
}

fn generate_random_hex_id() -> Result<String, String> {
    let mut raw = [0_u8; 16];
    let mut urandom = File::open("/dev/urandom")
        .map_err(|err| format!("Could not read system entropy for application identity: {err}"))?;
    urandom.read_exact(&mut raw).map_err(|err| format!("Could not generate application identity token: {err}"))?;
    let mut hex = String::with_capacity(32);
    for b in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn generate_portal_install_generation() -> Result<String, String> {
    generate_random_hex_id()
}

fn load_app_machine_id(dirs: &XdgDirs, package_name: &str) -> Option<String> {
    let path = app_machine_id_path(dirs, package_name);
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn save_app_machine_id(dirs: &XdgDirs, package_name: &str, id: &str) -> Result<(), String> {
    let content = format!("{id}\n");
    write_private_bytes_atomic(&app_machine_id_path(dirs, package_name), content.as_bytes())
}

fn load_or_create_app_machine_id_path(dirs: &XdgDirs, package_name: &str) -> Result<PathBuf, String> {
    if load_app_machine_id(dirs, package_name).is_none() {
        let fresh = generate_random_hex_id()?;
        save_app_machine_id(dirs, package_name, &fresh)?;
    }
    Ok(app_machine_id_path(dirs, package_name))
}

fn load_portal_install_generation(dirs: &XdgDirs, package_name: &str) -> Option<String> {
    let raw = fs::read_to_string(app_portal_generation_path(dirs, package_name)).ok()?;
    let trimmed = raw.trim();
    if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn save_portal_install_generation(dirs: &XdgDirs, package_name: &str, generation: &str) -> Result<(), String> {
    write_private_bytes_atomic(&app_portal_generation_path(dirs, package_name), generation.as_bytes())
}

fn load_or_create_portal_install_generation(dirs: &XdgDirs, package_name: &str) -> Result<String, String> {
    if let Some(existing) = load_portal_install_generation(dirs, package_name) {
        return Ok(existing);
    }
    let fresh = generate_portal_install_generation()?;
    save_portal_install_generation(dirs, package_name, &fresh)?;
    Ok(fresh)
}

fn list_document_portal_grants_for_app(bus: &gio::DBusConnection, app_id: &str) -> Vec<(String, Vec<String>)> {
    let Ok(list_ty) = glib::VariantTy::new("(a{say})") else {
        return Vec::new();
    };
    let Ok(info_ty) = glib::VariantTy::new("(aya{sas})") else {
        return Vec::new();
    };
    let Ok(list_res) = bus.call_sync(
        Some("org.freedesktop.portal.Documents"),
        "/org/freedesktop/portal/documents",
        "org.freedesktop.portal.Documents",
        "List",
        Some(&(app_id,).to_variant()),
        Some(list_ty),
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    let Some((docs,)) = list_res.get::<(HashMap<String, Vec<u8>>,)>() else {
        return Vec::new();
    };
    let mut granted = Vec::new();
    for doc_id in docs.keys() {
        let Ok(info_res) = bus.call_sync(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.Documents",
            "Info",
            Some(&(doc_id.as_str(),).to_variant()),
            Some(info_ty),
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        ) else {
            continue;
        };
        if let Some((_path, apps)) = info_res.get::<(Vec<u8>, HashMap<String, Vec<String>>)>()
            && let Some(perms) = apps.get(app_id)
            && !perms.is_empty()
        {
            granted.push((doc_id.clone(), perms.clone()));
        }
    }
    granted
}

/// Apply a single grant migration step: invoke `revoke` ONLY when `grant` succeeded so a transient
/// or failed `GrantPermissions` call never strips the user's existing document access (`#182`).
fn migrate_single_portal_grant<G, R>(grant: G, revoke: R) -> bool
where
    G: FnOnce() -> bool,
    R: FnOnce(),
{
    if grant() {
        revoke();
        true
    } else {
        false
    }
}

/// Migrate `xdg-document-portal` grants from `old_app_id` to `new_app_id` during a verified
/// in-place developer key rotation (`#182`), revoking the retired identity ONLY after the
/// replacement grant has been confirmed by `org.freedesktop.portal.Documents`.
fn migrate_document_portal_grants(old_app_id: &str, new_app_id: &str) {
    if old_app_id == new_app_id {
        return;
    }
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    for (doc_id, perms) in list_document_portal_grants_for_app(&bus, old_app_id) {
        let perm_refs: Vec<&str> = perms.iter().map(String::as_str).collect();
        let _ = migrate_single_portal_grant(
            || {
                bus.call_sync(
                    Some("org.freedesktop.portal.Documents"),
                    "/org/freedesktop/portal/documents",
                    "org.freedesktop.portal.Documents",
                    "GrantPermissions",
                    Some(&(doc_id.as_str(), new_app_id, perm_refs.as_slice()).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                )
                .is_ok()
            },
            || {
                let _ = bus.call_sync(
                    Some("org.freedesktop.portal.Documents"),
                    "/org/freedesktop/portal/documents",
                    "org.freedesktop.portal.Documents",
                    "RevokePermissions",
                    Some(&(doc_id.as_str(), old_app_id, perm_refs.as_slice()).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                );
            },
        );
    }
}

/// Revoke all `xdg-document-portal` grants held by `app_id` when an Android app is uninstalled (`#182`).
fn revoke_document_portal_grants(app_id: &str) {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    for (doc_id, perms) in list_document_portal_grants_for_app(&bus, app_id) {
        let perm_refs: Vec<&str> = perms.iter().map(String::as_str).collect();
        let _ = bus.call_sync(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.Documents",
            "RevokePermissions",
            Some(&(doc_id.as_str(), app_id, perm_refs.as_slice()).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        );
    }
}

/// Explicit per-app user media-folder grants (`$XDG_DATA_HOME/neodesk/android/grants/<pkg>.json`).
#[must_use]
pub fn app_media_grants_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/android/grants").join(format!("{package_name}.json"))
}

fn write_private_bytes_atomic(path: &Path, payload: &[u8]) -> Result<(), String> {
    static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(1);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("Could not prepare metadata storage: {err}"))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}-{seq}", std::process::id()));
    fs::write(&tmp, payload).map_err(|err| format!("Could not write metadata: {err}"))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("Could not persist metadata: {err}")
    })
}

/// Load explicit per-app user media-folder grants (fail-closed: all `false` when absent or invalid).
#[must_use]
pub fn load_android_media_grants(dirs: &XdgDirs, package_name: &str) -> AndroidMediaGrants {
    if !is_valid_package_name(package_name) {
        return AndroidMediaGrants::default();
    }
    let path = app_media_grants_path(dirs, package_name);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<AndroidMediaGrants>(&raw).ok())
        .unwrap_or_default()
}

/// Explicitly grant or revoke read-only access to one host media library or microphone for an installed app.
///
/// When revoking access (`granted == false`), any running authenticated sandbox for `package_name`
/// is stopped and reaped under the exclusive app lock BEFORE persisting the revoked grant so live
/// bind-mounts and `PulseAudio` proxy connections cannot continue capturing or reading revoked scopes.
///
/// # Errors
/// Returns a clean user-facing error if `package_name` is invalid, a running instance cannot be
/// stopped cleanly, or persistence fails.
pub fn set_android_media_grant(
    dirs: &XdgDirs,
    package_name: &str,
    folder: AndroidMediaFolder,
    granted: bool,
) -> Result<AndroidMediaGrants, String> {
    if !is_valid_package_name(package_name) {
        return Err("Invalid application identifier.".to_owned());
    }
    let _mutation_lock = acquire_package_mutation_lock(dirs, package_name)?;
    let _app_lock = if granted { None } else { Some(stop_and_lock_android_app(dirs, package_name)?) };
    let mut current = load_android_media_grants(dirs, package_name);
    match folder {
        AndroidMediaFolder::Pictures => current.pictures = granted,
        AndroidMediaFolder::Music => current.music = granted,
        AndroidMediaFolder::Videos => current.videos = granted,
        AndroidMediaFolder::Microphone => current.microphone = granted,
    }
    let payload = serde_json::to_vec_pretty(&current).map_err(|err| format!("Could not serialize grants: {err}"))?;
    write_private_bytes_atomic(&app_media_grants_path(dirs, package_name), &payload)?;
    Ok(current)
}

/// Inspect which standard media libraries an installed app's manifest declares interest in.
///
/// Declaring a permission does NOT grant access; it is only used to show relevant opt-in toggles
/// in the UI and enforce the intersection of declared and explicitly user-granted scopes.
#[must_use]
pub fn declared_android_media_requests(dirs: &XdgDirs, package_name: &str) -> AndroidMediaGrants {
    if !is_valid_package_name(package_name) {
        return AndroidMediaGrants::default();
    }
    let apk = installed_apk_path(dirs, package_name);
    if !apk.is_file() {
        return AndroidMediaGrants::default();
    }
    media_access_from_permissions(&inspect_apk_permissions(&apk))
}

fn load_pinned_signer(dirs: &XdgDirs, package_name: &str) -> Option<ApkSignatureInfo> {
    let path = app_signer_path(dirs, package_name);
    fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str::<ApkSignatureInfo>(&raw).ok())
}

fn save_pinned_signer(dirs: &XdgDirs, package_name: &str, sig: &ApkSignatureInfo) -> Result<(), String> {
    let payload = serde_json::to_vec_pretty(sig).map_err(|err| format!("Could not serialize signer record: {err}"))?;
    write_private_bytes_atomic(&app_signer_path(dirs, package_name), &payload)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledPackageIntegrity {
    base_sha256: String,
    splits: BTreeMap<String, String>,
}

fn load_installed_integrity(dirs: &XdgDirs, package_name: &str) -> Option<InstalledPackageIntegrity> {
    let raw = fs::read_to_string(app_integrity_path(dirs, package_name)).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let base_sha256 = val.get("base_sha256")?.as_str()?.trim().to_ascii_lowercase();
    if base_sha256.len() != 64 || !base_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut splits = BTreeMap::new();
    if let Some(obj) = val.get("splits").and_then(serde_json::Value::as_object) {
        for (k, v) in obj {
            let digest = v.as_str()?.trim().to_ascii_lowercase();
            if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            splits.insert(k.clone(), digest);
        }
    }
    Some(InstalledPackageIntegrity { base_sha256, splits })
}

fn save_installed_integrity(
    dirs: &XdgDirs,
    package_name: &str,
    integrity: &InstalledPackageIntegrity,
) -> Result<(), String> {
    let val = serde_json::json!({
        "base_sha256": integrity.base_sha256,
        "splits": integrity.splits,
    });
    let payload =
        serde_json::to_vec_pretty(&val).map_err(|err| format!("Could not serialize integrity record: {err}"))?;
    write_private_bytes_atomic(&app_integrity_path(dirs, package_name), &payload)
}

fn compute_installed_integrity(base_apk: &Path, splits: &[PathBuf]) -> Result<InstalledPackageIntegrity, String> {
    let base_sha256 =
        sha256_file_hex(base_apk).map_err(|err| format!("Could not hash installed application: {err}"))?;
    let mut split_map = BTreeMap::new();
    for split in splits {
        if let Some(fname) = split.file_name().and_then(|n| n.to_str()) {
            let digest =
                sha256_file_hex(split).map_err(|err| format!("Could not hash companion application file: {err}"))?;
            split_map.insert(fname.to_owned(), digest);
        }
    }
    Ok(InstalledPackageIntegrity { base_sha256, splits: split_map })
}

fn set_readonly_file(path: &Path) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o400));
}

fn remove_readonly_file(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    // NEVER call `set_permissions` on a symlink (it follows the link to the host target).
    if !meta.file_type().is_symlink()
        && let Ok(fd) = nix::fcntl::open(
            path,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            nix::sys::stat::Mode::empty(),
        )
    {
        let _ = nix::sys::stat::fchmod(&fd, nix::sys::stat::Mode::from_bits_truncate(0o600));
    }
    let _ = fs::remove_file(path);
}

fn open_dir_nofollow_writable_at(parent: &OwnedFd, name: &std::ffi::CStr) -> Option<OwnedFd> {
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    match nix::fcntl::openat(parent, name, flags, nix::sys::stat::Mode::empty()) {
        Ok(fd) => Some(fd),
        Err(nix::errno::Errno::EACCES) => {
            // Subdirectory was chmod'd unreadable (e.g. 0o000): pin its inode via O_PATH | O_NOFOLLOW | O_DIRECTORY
            // and restore 0o700 through `/proc/self/fd/<fd>` without ever following symlinks.
            let pinned = nix::fcntl::openat(
                parent,
                name,
                OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                nix::sys::stat::Mode::empty(),
            )
            .ok()?;
            let proc_fd = format!("/proc/self/fd/{}", pinned.as_raw_fd());
            let _ = fs::set_permissions(&proc_fd, fs::Permissions::from_mode(0o700));
            drop(pinned);
            nix::fcntl::openat(parent, name, flags, nix::sys::stat::Mode::empty()).ok()
        }
        Err(_) => None,
    }
}

fn remove_dir_contents_at(dir_fd: &OwnedFd) {
    let _ = nix::sys::stat::fchmod(dir_fd, nix::sys::stat::Mode::from_bits_truncate(0o700));
    let Ok(dup_fd) = nix::unistd::dup(dir_fd) else {
        return;
    };
    let Ok(mut dir) = nix::dir::Dir::from_fd(dup_fd) else {
        return;
    };
    for entry in dir.iter().flatten() {
        let cname = entry.file_name();
        if cname == c"." || cname == c".." {
            continue;
        }
        // Unlink regular files, symlinks, FIFOs, and sockets directly relative to `dir_fd`
        // without EVER dereferencing symlinks or touching any target outside `dir_fd`.
        match nix::unistd::unlinkat(dir_fd, cname, nix::unistd::UnlinkatFlags::NoRemoveDir) {
            Err(nix::errno::Errno::EISDIR | nix::errno::Errno::EPERM | nix::errno::Errno::EACCES) => {}
            Ok(()) | Err(_) => continue,
        }
        if let Some(child_fd) = open_dir_nofollow_writable_at(dir_fd, cname) {
            remove_dir_contents_at(&child_fd);
            drop(child_fd);
            let _ = nix::unistd::unlinkat(dir_fd, cname, nix::unistd::UnlinkatFlags::RemoveDir);
        } else {
            let _ = nix::unistd::unlinkat(dir_fd, cname, nix::unistd::UnlinkatFlags::NoRemoveDir);
        }
    }
}

/// Recursively remove `dir` using strictly descriptor-relative `O_NOFOLLOW | O_DIRECTORY` calls
/// and `unlinkat`, unlinking symlinks directly without EVER traversing or chmodding their targets.
fn remove_readonly_dir_all(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(dir);
        return;
    }
    if !meta.is_dir() {
        remove_readonly_file(dir);
        return;
    }
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let fd = match nix::fcntl::open(dir, flags, nix::sys::stat::Mode::empty()) {
        Ok(fd) => Some(fd),
        Err(nix::errno::Errno::EACCES) => nix::fcntl::open(
            dir,
            OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .ok()
        .and_then(|pinned| {
            let proc_fd = format!("/proc/self/fd/{}", pinned.as_raw_fd());
            let _ = fs::set_permissions(&proc_fd, fs::Permissions::from_mode(0o700));
            drop(pinned);
            nix::fcntl::open(dir, flags, nix::sys::stat::Mode::empty()).ok()
        }),
        Err(_) => None,
    };
    if let Some(dir_fd) = fd {
        remove_dir_contents_at(&dir_fd);
        drop(dir_fd);
    }
    let _ = fs::remove_dir(dir);
}

fn resolve_existing_installed_signer(dirs: &XdgDirs, package_name: &str) -> Result<Option<ApkSignatureInfo>, String> {
    if let Some(pinned) = load_pinned_signer(dirs, package_name) {
        return Ok(Some(pinned));
    }
    let existing_apk = installed_apk_path(dirs, package_name);
    if existing_apk.is_file() {
        return verify_apk_signature(&existing_apk);
    }
    Ok(None)
}

fn verify_install_or_update_signers(
    dirs: &XdgDirs,
    info: &AndroidPackageInfo,
    base_apk: &Path,
    companion_splits: &[&PathBuf],
) -> Result<Option<ApkSignatureInfo>, String> {
    let incoming_base_sig = verify_apk_signature(base_apk).map_err(|_| {
        format!("{} has an invalid or corrupted digital signature and cannot be installed.", info.app_name)
    })?;

    // Verify every companion split APK matches the base APK's package ID and signing identity.
    for split in companion_splits {
        if let Ok(split_info) = inspect_package(split)
            && !split_info.package_name.starts_with("local.neodesk.")
            && split_info.package_name != info.package_name
        {
            return Err(format!(
                "Cannot install {}: a companion package component belongs to a different application.",
                info.app_name
            ));
        }
        let split_sig = verify_apk_signature(split).map_err(|_| {
            format!("{} contains a companion component with an invalid or corrupted digital signature.", info.app_name)
        })?;
        match (incoming_base_sig.as_ref(), split_sig.as_ref()) {
            (Some(base_s), Some(split_s)) if split_s.matches_split_for(base_s) => {}
            (None, None) => {}
            _ => {
                return Err(format!(
                    "Cannot install {}: companion package components were not signed by the same developer.",
                    info.app_name
                ));
            }
        }
    }

    let is_existing_install = installed_apk_path(dirs, &info.package_name).is_file()
        || app_signer_path(dirs, &info.package_name).is_file()
        || app_data_dir(dirs, &info.package_name).exists()
        || legacy_app_data_dir(dirs, &info.package_name).exists();

    if is_existing_install {
        let existing_sig = resolve_existing_installed_signer(dirs, &info.package_name).map_err(|_| {
            format!(
                "Cannot update {}: the currently installed version does not have a valid digital signature. Uninstall it first to replace it.",
                info.app_name
            )
        })?;
        let Some(installed_s) = existing_sig else {
            return Err(format!(
                "Cannot update {}: the currently installed version is not cryptographically signed. Uninstall it first to replace it.",
                info.app_name
            ));
        };
        let Some(ref new_s) = incoming_base_sig else {
            return Err(format!(
                "Cannot update {}: the update package is not cryptographically signed.",
                info.app_name
            ));
        };
        if !new_s.is_compatible_update_for(&installed_s) {
            return Err(format!(
                "Cannot update {}: this package was signed by a different developer than the installed version. Uninstall the existing app first if you want to replace it.",
                info.app_name
            ));
        }
    }

    Ok(incoming_base_sig)
}

/// Remove internal runtime / plumbing names so users only ever see clean native OS messages (`R8`).
#[must_use]
pub fn sanitize_runtime_error(raw: &str) -> String {
    let mut cleaned = raw.trim().to_owned();
    if let Some(rest) = cleaned.strip_prefix("neodesk-helper:").map(|s| s.trim().to_owned()) {
        cleaned = rest;
    }
    for (needle, replacement) in [
        ("android-translation-layer-neodesk", "NeoDesk app runtime"),
        ("android-translation-layer", "NeoDesk app runtime"),
        ("android_translation_layer", "NeoDesk app runtime"),
        ("art_standalone", "app runtime"),
        ("bionic_translation", "app runtime"),
        ("WayDroid", "NeoDesk app runtime"),
        ("Waydroid", "NeoDesk app runtime"),
        ("waydroid", "app runtime"),
    ] {
        cleaned = cleaned.replace(needle, replacement);
    }
    if cleaned.is_empty() { "Application setup could not be completed.".to_owned() } else { cleaned }
}

/// Clean any legacy `waydroid.*.desktop` / `Waydroid.desktop` files left behind in a user's
/// `$XDG_DATA_HOME/applications` after upgrading from NeoDesk OS `0.2.11` (`#182`).
pub fn scrub_legacy_android_desktop_leaks(dirs: &XdgDirs) {
    let apps_dir = dirs.data_home.join("applications");
    let mut changed = false;
    if let Ok(entries) = fs::read_dir(&apps_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(fname) = name.to_str() else { continue };
            let lower = fname.to_ascii_lowercase();
            if (lower == "waydroid.desktop" || (lower.starts_with("waydroid.") && lower.ends_with(".desktop")))
                && fs::remove_file(entry.path()).is_ok()
            {
                changed = true;
            }
        }
    }
    if changed {
        refresh_desktop_database(&apps_dir);
    }
}

/// Extract an IANA timezone name (e.g. `America/Los_Angeles`) from a `/etc/localtime` symlink target.
fn iana_zone_from_localtime_target(target: &Path) -> Option<String> {
    let s = target.to_str()?;
    let zone = s.split("zoneinfo/").nth(1)?.trim().trim_matches('/');
    if zone.is_empty() || zone.contains("..") { None } else { Some(zone.to_owned()) }
}

/// Preserve `/etc/localtime` as a symlink into `/usr/share/zoneinfo/...` and materialize a
/// matching `/etc/timezone` inside the `bwrap` sandbox so ART's `TimeZone.getDefault()` (which
/// reads `/etc/timezone` on Arch systems that omit it) resolves the real host timezone rather
/// than falling back to UTC (`#182`).
fn bind_host_timezone(cmd: &mut Command, dirs: &XdgDirs) {
    let localtime = Path::new("/etc/localtime");
    let mut detected_tz = std::env::var("TZ")
        .ok()
        .map(|v| v.trim().trim_start_matches(':').to_owned())
        .filter(|v| !v.is_empty() && !v.contains(['\n', '\r', '\0']));
    if let Ok(target) = fs::read_link(localtime) {
        if detected_tz.is_none() {
            detected_tz = iana_zone_from_localtime_target(&target);
        }
        cmd.arg("--symlink").arg(&target).arg("/etc/localtime");
    } else if localtime.exists() {
        cmd.args(["--ro-bind-try", "/etc/localtime", "/etc/localtime"]);
    }
    if detected_tz.is_none()
        && let Ok(tz_file) = fs::read_to_string("/etc/timezone")
    {
        let trimmed = tz_file.trim();
        if !trimmed.is_empty() && !trimmed.contains('\n') {
            detected_tz = Some(trimmed.to_owned());
        }
    }
    if let Some(tz) = detected_tz {
        let tz_path = dirs.cache_home.join("neodesk/android/timezone");
        let payload = format!("{tz}\n");
        if write_private_bytes_atomic(&tz_path, payload.as_bytes()).is_ok() {
            cmd.arg("--ro-bind").arg(&tz_path).arg("/etc/timezone");
        } else {
            cmd.args(["--ro-bind-try", "/etc/timezone", "/etc/timezone"]);
        }
        cmd.args(["--setenv", "TZ", &tz]);
    } else {
        cmd.args(["--ro-bind-try", "/etc/timezone", "/etc/timezone"]);
    }
}

/// Resolve a clean human device name (computer hostname) so Android apps like KDE Connect display
/// the computer's name instead of `"unknown"`.
fn resolve_device_name() -> String {
    for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(raw) = fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && trimmed != "localhost" && trimmed != "(none)" {
                return trimmed.to_owned();
            }
        }
    }
    "NeoDesk".to_owned()
}

fn send_desktop_notification(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name=NeoDesk", "--icon=dialog-information", "--", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn refresh_desktop_database(apps_dir: &Path) {
    let _ = Command::new("update-desktop-database")
        .arg("-q")
        .arg(apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn check_android_web_filter_allowed() -> Result<(), String> {
    let policy = neodesk_core::restrictions::AccountRestrictions::load_current_user();
    if policy.web_filter_active() {
        return Err("Mobile apps are disabled while website filtering is active on this account.".to_owned());
    }
    Ok(())
}

/// RAII guard that always removes a temporary staging directory on scope exit (including early
/// error returns such as ZIP-bomb rejections or `ENOSPC`), preventing partial data leaks.
#[derive(Debug)]
struct ScopedDirGuard(PathBuf);

impl Drop for ScopedDirGuard {
    fn drop(&mut self) {
        remove_readonly_dir_all(&self.0);
    }
}

const MAX_BUNDLE_ENTRIES: usize = 256;
const MAX_BUNDLE_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MIN_BUNDLE_BUDGET_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_EXPANSION_FACTOR: u64 = 16;

fn is_safe_bundle_member_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return false;
    }
    Path::new(name).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn extract_bundle_member_bounded(
    archive: &Path,
    member: &str,
    dest_file: &Path,
    remaining_bytes: &mut u64,
) -> Result<(), String> {
    if let Some(parent) = dest_file.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("Could not prepare staging subfolder: {err}"))?;
    }
    let mut child = Command::new(BSDTAR)
        .args(["-xOf"])
        .arg(archive)
        .arg("--")
        .arg(member)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Could not unpack application archive: {err}"))?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("Could not unpack {}.", archive.display()));
    };
    let mut out = match File::create(dest_file) {
        Ok(f) => f,
        Err(err) => {
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not write staged file: {err}"));
        }
    };
    let mut buf = [0_u8; 16 * 1024];
    loop {
        let n = match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                drop(stdout);
                drop(out);
                let _ = fs::remove_file(dest_file);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not read application archive: {err}"));
            }
        };
        let n_u64 = n as u64;
        if n_u64 > *remaining_bytes {
            drop(stdout);
            drop(out);
            let _ = fs::remove_file(dest_file);
            let _ = child.kill();
            let _ = child.wait();
            return Err("Application bundle exceeds the maximum allowed unpacked size.".to_owned());
        }
        if let Err(err) = out.write_all(&buf[..n]) {
            drop(stdout);
            drop(out);
            let _ = fs::remove_file(dest_file);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not unpack application archive: {err}"));
        }
        *remaining_bytes -= n_u64;
    }
    drop(stdout);
    drop(out);
    let status = child.wait().map_err(|err| format!("Could not unpack application archive: {err}"))?;
    if !status.success() {
        let _ = fs::remove_file(dest_file);
        return Err(format!("Could not unpack {}.", archive.display()));
    }
    Ok(())
}

fn safe_extract_archive_with_limits(
    archive: &Path,
    dest: &Path,
    max_entries: usize,
    max_total_bytes: u64,
) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("Could not create staging folder: {err}"))?;
    let members = neodesk_compat_core::android::list_zip_entry_names(archive)
        .map_err(|_| format!("Could not inspect {}.", archive.display()))?;
    if members.len() > max_entries {
        return Err("Application bundle contains too many archive entries.".to_owned());
    }
    let archive_bytes = fs::metadata(archive).map_or(0, |m| m.len());
    let ratio_cap = archive_bytes.saturating_mul(MAX_BUNDLE_EXPANSION_FACTOR).max(MIN_BUNDLE_BUDGET_BYTES);
    let mut remaining_bytes = max_total_bytes.min(ratio_cap);

    for member in members {
        if member.ends_with('/') {
            continue;
        }
        let wanted = Path::new(&member)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("apk") || e.eq_ignore_ascii_case("obb"));
        if !wanted {
            continue;
        }
        if !is_safe_bundle_member_name(&member) {
            return Err("Application bundle contains an unsafe file path.".to_owned());
        }
        let target = dest.join(&member);
        extract_bundle_member_bounded(archive, &member, &target, &mut remaining_bytes)?;
    }
    Ok(())
}

fn safe_extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    safe_extract_archive_with_limits(archive, dest, MAX_BUNDLE_ENTRIES, MAX_BUNDLE_EXTRACTED_BYTES)
}

fn pick_base_apk(extracted_apks: &[PathBuf], package_name: &str) -> Option<PathBuf> {
    let pkg_apk = format!("{package_name}.apk");
    // 1. Inspect `AndroidManifest.xml` first: a real base APK has `manifest/@split` absent,
    //    whereas configuration/locale/ABI splits (`base-en.apk`, `base-arm64_v8a.apk`, `config.*.apk`)
    //    declare `manifest/@split="..."`.
    let mut manifest_base: Option<&PathBuf> = None;
    for candidate in extracted_apks {
        if let Some(manifest) = inspect_apk_manifest(candidate)
            && manifest.package_name.is_some()
            && manifest.split.is_none()
        {
            let matches_pkg = !package_name.is_empty() && manifest.package_name.as_deref() == Some(package_name);
            let is_named_base = candidate.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.eq_ignore_ascii_case("base.apk")
                    || n.eq_ignore_ascii_case("base-master.apk")
                    || (!package_name.is_empty() && n.eq_ignore_ascii_case(&pkg_apk))
            });
            if matches_pkg || is_named_base {
                return Some(candidate.clone());
            }
            if manifest_base.is_none() {
                manifest_base = Some(candidate);
            }
        }
    }
    if let Some(base) = manifest_base {
        return Some(base.clone());
    }

    // 2. Fallback by canonical base filename (`base.apk`, bundletool `base-master.apk`, `<pkg>.apk`).
    for candidate in extracted_apks {
        if let Some(name) = candidate.file_name().and_then(|n| n.to_str())
            && (name.eq_ignore_ascii_case("base.apk")
                || name.eq_ignore_ascii_case("base-master.apk")
                || (!package_name.is_empty() && name.eq_ignore_ascii_case(&pkg_apk)))
        {
            return Some(candidate.clone());
        }
    }
    // 3. Final fallback: prefer an APK that does not look like a config/locale split.
    for candidate in extracted_apks {
        if let Some(name) = candidate.file_name().and_then(|n| n.to_str()) {
            let low = name.to_ascii_lowercase();
            if !low.starts_with("config.") && !low.starts_with("split_config.") && !low.starts_with("base-") {
                return Some(candidate.clone());
            }
        }
    }
    extracted_apks.first().cloned()
}

fn collect_files_with_ext(root: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_with_ext(&p, ext, out);
        } else if meta.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(p);
        }
    }
}

/// Convert any extracted raster icon (including `.webp`) into a clean PNG at `dest_png` so
/// GTK 4, File Explorer, and launcher menus display it uniformly.
fn write_normalized_icon(source_pkg: &Path, dest_png: &Path) -> Option<PathBuf> {
    static ICON_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = ICON_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_tmp = dest_png.with_extension(format!("raw.tmp.{}-{seq}", std::process::id()));
    if extract_package_icon(source_pkg, &raw_tmp).is_err() {
        let _ = fs::remove_file(&raw_tmp);
        return None;
    }
    let bytes = fs::read(&raw_tmp).ok()?;
    let _ = fs::remove_file(&raw_tmp);
    if let Some(parent) = dest_png.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Fast path: already a PNG.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if fs::write(dest_png, &bytes).is_ok() {
            return Some(dest_png.to_path_buf());
        }
        return None;
    }
    // Decode WebP / JPEG via GdkPixbuf and save as standard PNG.
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    if loader.write(&bytes).is_ok()
        && loader.close().is_ok()
        && let Some(pb) = loader.pixbuf()
        && pb.savev(dest_png, "png", &[]).is_ok()
    {
        return Some(dest_png.to_path_buf());
    }
    None
}

fn reconcile_bundle_metadata_from_base_apk(info: &mut AndroidPackageInfo, base_apk: &Path) -> Result<(), String> {
    let Ok(base_info) = inspect_package(base_apk) else {
        return Ok(());
    };
    if base_info.package_name.starts_with("local.neodesk.") {
        return Ok(());
    }
    if info.package_name.starts_with("local.neodesk.") {
        if !is_valid_package_name(&base_info.package_name) {
            return Err(format!("Invalid package identifier '{}'.", base_info.package_name));
        }
        info.package_name = base_info.package_name;
        if !base_info.app_name.trim().is_empty() {
            info.app_name = base_info.app_name;
        }
        if info.version_name.is_none() {
            info.version_name = base_info.version_name;
        }
        if info.version_code.is_none() {
            info.version_code = base_info.version_code;
        }
        if info.min_sdk.is_none() {
            info.min_sdk = base_info.min_sdk;
        }
        if info.target_sdk.is_none() {
            info.target_sdk = base_info.target_sdk;
        }
        if info.uses_permissions.is_empty() {
            info.uses_permissions = base_info.uses_permissions;
        }
    } else if base_info.package_name != info.package_name {
        return Err(format!(
            "Cannot install {}: bundle metadata does not match the contained application.",
            info.app_name
        ));
    }
    Ok(())
}

struct PreInstallState {
    was_installed: bool,
    previous_signer: Option<ApkSignatureInfo>,
    previous_portal_id: Option<String>,
}

fn capture_pre_install_state(dirs: &XdgDirs, package_name: &str) -> PreInstallState {
    let was_installed = installed_apk_path(dirs, package_name).is_file()
        || app_signer_path(dirs, package_name).is_file()
        || app_data_dir(dirs, package_name).exists()
        || legacy_app_data_dir(dirs, package_name).exists();
    let previous_signer =
        if was_installed { resolve_existing_installed_signer(dirs, package_name).ok().flatten() } else { None };
    let previous_portal_id =
        if was_installed { resolve_existing_portal_app_id_if_present(dirs, package_name) } else { None };
    PreInstallState { was_installed, previous_signer, previous_portal_id }
}

struct PackagePublicationLocks {
    _mutation_lock: Flock<File>,
    _app_lock: Flock<File>,
}

fn install_split_android_bundle(
    dirs: &XdgDirs,
    info: &mut AndroidPackageInfo,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<(PathBuf, Option<ApkSignatureInfo>, PreInstallState, PackagePublicationLocks), String> {
    static SPLIT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SPLIT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage = dirs.cache_home.join(format!("neodesk/apk-stage-{}-{}-{seq}", info.package_name, std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    let stage_guard = ScopedDirGuard(stage.clone());
    safe_extract_archive(package_path, &stage)?;

    let mut extracted_apks = Vec::new();
    collect_files_with_ext(&stage, "apk", &mut extracted_apks);
    extracted_apks.sort();
    let base_apk = pick_base_apk(&extracted_apks, &info.package_name)
        .ok_or_else(|| format!("No installable APK found inside {}.", package_path.display()))?;
    reconcile_bundle_metadata_from_base_apk(info, &base_apk)?;

    // Acquire the per-package mutation lock as soon as the canonical base APK package ID is known
    // and hold it across pre-state capture, signature verification, stopping any running instance,
    // publication, integrity manifest, signer pin, and desktop registration so concurrent
    // installers never collide or leave an outdated sandbox running with stale permissions.
    let mutation_lock = acquire_package_mutation_lock(dirs, &info.package_name)?;
    let pre_state = capture_pre_install_state(dirs, &info.package_name);

    let dest_apk = installed_apk_path(dirs, &info.package_name);
    let splits_dir = installed_splits_dir(dirs, &info.package_name);

    let companion_splits: Vec<&PathBuf> = extracted_apks.iter().filter(|p| *p != &base_apk).collect();
    on_status(&format!("Verifying signatures for {}…", info.app_name));
    let verified_sig = verify_install_or_update_signers(dirs, info, &base_apk, &companion_splits)?;
    let app_lock = stop_and_lock_android_app(dirs, &info.package_name)?;

    let tmp_splits =
        installed_apks_dir(dirs).join(format!(".{}.splits.tmp.{}-{seq}", info.package_name, std::process::id()));
    let _ = fs::remove_dir_all(&tmp_splits);
    let _tmp_splits_guard = ScopedDirGuard(tmp_splits.clone());
    if !companion_splits.is_empty() {
        fs::create_dir_all(&tmp_splits).map_err(|err| format!("Could not prepare split application folder: {err}"))?;
        for split in &companion_splits {
            if let Some(fname) = split.file_name() {
                fs::copy(split, tmp_splits.join(fname))
                    .map_err(|err| format!("Could not install companion application file: {err}"))?;
            }
        }
    }

    let tmp_apk = installed_apks_dir(dirs).join(format!(".{}.apk.tmp.{}-{seq}", info.package_name, std::process::id()));
    remove_readonly_file(&tmp_apk);
    fs::copy(&base_apk, &tmp_apk).map_err(|err| format!("Could not install base APK: {err}"))?;
    remove_readonly_file(&dest_apk);
    fs::rename(&tmp_apk, &dest_apk).map_err(|err| {
        let _ = fs::remove_file(&tmp_apk);
        format!("Could not finalize base APK: {err}")
    })?;

    remove_readonly_dir_all(&splits_dir);
    if tmp_splits.is_dir() {
        fs::rename(&tmp_splits, &splits_dir)
            .map_err(|err| format!("Could not finalize split application folder: {err}"))?;
    }

    let mut obbs = Vec::new();
    collect_files_with_ext(&stage, "obb", &mut obbs);
    if !obbs.is_empty() {
        let obb_dest = app_obb_dir(dirs, &info.package_name);
        fs::create_dir_all(&obb_dest).map_err(|err| format!("Could not prepare expansion data folder: {err}"))?;
        for obb in obbs {
            if let Some(fname) = obb.file_name() {
                fs::copy(&obb, obb_dest.join(fname))
                    .map_err(|err| format!("Could not install expansion data file: {err}"))?;
            }
        }
    }
    let icon_probe = stage.join("icon-probe.tmp");
    let icon_src = if extract_package_icon(package_path, &icon_probe).is_ok() {
        let _ = fs::remove_file(&icon_probe);
        package_path.to_path_buf()
    } else {
        dest_apk
    };
    drop(stage_guard);
    Ok((
        icon_src,
        verified_sig,
        pre_state,
        PackagePublicationLocks { _mutation_lock: mutation_lock, _app_lock: app_lock },
    ))
}

/// Maximum size of a single incoming Android package staged into private storage (4 GiB).
const MAX_INCOMING_PACKAGE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Copy an untrusted installer input (`package_path`) once into a private `0700` staging directory
/// inside `store_dir` so inspection, cryptographic signature verification, icon extraction, and
/// atomic installation all operate strictly on the exact same immutable staged bytes (preventing
/// TOCTOU swaps on FUSE/network/shared paths).
fn stage_incoming_package(store_dir: &Path, package_path: &Path) -> Result<(ScopedDirGuard, PathBuf), String> {
    static INCOMING_SEQ: AtomicU64 = AtomicU64::new(1);
    fs::create_dir_all(store_dir).map_err(|err| format!("Could not prepare app storage: {err}"))?;
    let _ = fs::set_permissions(store_dir, fs::Permissions::from_mode(0o700));

    let mut stage_dir = None;
    for _ in 0..32 {
        let seq = INCOMING_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = store_dir.join(format!(".incoming-{}-{seq}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => {
                stage_dir = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Could not prepare package staging folder: {err}")),
        }
    }
    let stage_dir = stage_dir.ok_or_else(|| "Could not allocate a unique package staging folder.".to_owned())?;
    let guard = ScopedDirGuard(stage_dir.clone());

    let ext = package_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| matches!(e.as_str(), "apk" | "xapk" | "apkm" | "apks"))
        .unwrap_or_else(|| "apk".to_owned());
    let safe_stem: String = package_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("package")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(96)
        .collect();
    let stem = if safe_stem.is_empty() || safe_stem.starts_with('.') { "package" } else { &safe_stem };
    let staged_path = stage_dir.join(format!("{stem}.{ext}"));

    let src = OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_NONBLOCK.bits())
        .open(package_path)
        .map_err(|err| format!("Could not open application package: {err}"))?;
    let meta = src.metadata().map_err(|err| format!("Could not inspect application package: {err}"))?;
    if !meta.is_file() {
        return Err("Application package must be a regular file.".to_owned());
    }
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged_path)
        .map_err(|err| format!("Could not stage application package: {err}"))?;
    let copied = std::io::copy(&mut src.take(MAX_INCOMING_PACKAGE_BYTES + 1), &mut dst)
        .map_err(|err| format!("Could not copy application package for verification: {err}"))?;
    if copied > MAX_INCOMING_PACKAGE_BYTES {
        return Err("Application package exceeds the maximum supported size.".to_owned());
    }
    dst.flush().map_err(|err| format!("Could not finalize staged application package: {err}"))?;
    Ok((guard, staged_path))
}

/// Staged, signature-verified Android package awaiting explicit user confirmation before
/// installation. Dropping this value without confirming automatically deletes the private staging
/// directory and makes zero changes to installed apps.
#[derive(Debug)]
pub struct PendingAndroidInstall {
    incoming_guard: ScopedDirGuard,
    staged_package: PathBuf,
    /// Clean user-facing application name.
    pub app_name: String,
    /// Optional human-readable version string.
    pub version_name: Option<String>,
    /// True when updating an already-installed application.
    pub is_update: bool,
    /// Plain-language list of requested device/network capabilities shown before confirmation.
    pub capabilities: Vec<String>,
}

fn describe_android_install_capabilities(permissions: &[String]) -> Vec<String> {
    let mut caps = Vec::new();
    if manifest_requests_internet(permissions) {
        caps.push("Network access".to_owned());
    }
    if permissions.iter().any(|p| p == "android.permission.CAMERA") {
        caps.push("Camera access".to_owned());
    }
    let media = media_access_from_permissions(permissions);
    if media.microphone {
        caps.push("Microphone (blocked until you explicitly approve it after install)".to_owned());
    }
    if media.pictures || media.music || media.videos {
        caps.push("Media folders (blocked until you explicitly approve them after install)".to_owned());
    }
    if permissions.iter().any(|p| {
        matches!(
            p.as_str(),
            "android.permission.BLUETOOTH"
                | "android.permission.BLUETOOTH_ADMIN"
                | "android.permission.BLUETOOTH_CONNECT"
                | "android.permission.BLUETOOTH_SCAN"
                | "android.permission.BLUETOOTH_ADVERTISE"
        )
    }) {
        caps.push("Bluetooth devices".to_owned());
    }
    if permissions.iter().any(|p| p == "android.permission.REQUEST_INSTALL_PACKAGES") {
        caps.push("Request installation of other applications".to_owned());
    }
    if caps.is_empty() {
        caps.push("No network or hardware permissions requested".to_owned());
    }
    caps
}

/// Stage an incoming `.apk`/`.xapk`/`.apkm`/`.apks` into a private `0700` directory, verify its
/// cryptographic signature (and update signer continuity), and extract its plain-language
/// capability summary so the host UI can present an explicit user confirmation dialog bound to
/// these exact immutable bytes (`SECURITY.md`).
///
/// # Errors
/// Returns a clean user-facing error if policy blocks mobile apps, the package is malformed, or
/// cryptographic signature verification fails.
pub fn prepare_android_install_confirmation(
    dirs: &XdgDirs,
    package_path: &Path,
) -> Result<PendingAndroidInstall, String> {
    static INSPECT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    check_android_web_filter_allowed()?;
    let store_dir = installed_apks_dir(dirs);
    let (incoming_guard, staged_package) = stage_incoming_package(&store_dir, package_path)?;

    let mut info = inspect_package(&staged_package)?;
    if !is_valid_package_name(&info.package_name) {
        return Err(format!("Invalid package identifier '{}'.", info.package_name));
    }

    let (verified_sig, permissions) = match info.kind {
        AndroidPackageKind::Apk => {
            let sig = verify_install_or_update_signers(dirs, &info, &staged_package, &[])?;
            (sig, inspect_apk_permissions(&staged_package))
        }
        AndroidPackageKind::Xapk | AndroidPackageKind::Apkm | AndroidPackageKind::Apks => {
            let seq = INSPECT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
            let inspect_dir =
                dirs.cache_home.join(format!("neodesk/apk-confirm-{}-{}-{seq}", info.package_name, std::process::id()));
            let _ = fs::remove_dir_all(&inspect_dir);
            let _inspect_guard = ScopedDirGuard(inspect_dir.clone());
            safe_extract_archive(&staged_package, &inspect_dir)?;
            let mut extracted_apks = Vec::new();
            collect_files_with_ext(&inspect_dir, "apk", &mut extracted_apks);
            extracted_apks.sort();
            let base_apk = pick_base_apk(&extracted_apks, &info.package_name)
                .ok_or_else(|| format!("No installable package found inside {}.", package_path.display()))?;
            reconcile_bundle_metadata_from_base_apk(&mut info, &base_apk)?;
            let companion_splits: Vec<&PathBuf> = extracted_apks.iter().filter(|p| *p != &base_apk).collect();
            let sig = verify_install_or_update_signers(dirs, &info, &base_apk, &companion_splits)?;
            (sig, inspect_apk_permissions(&base_apk))
        }
    };

    let is_update = installed_apk_path(dirs, &info.package_name).is_file();
    let mut capabilities = describe_android_install_capabilities(&permissions);
    if verified_sig.is_none() {
        capabilities.insert(0, "Unsigned package — developer identity could not be verified".to_owned());
    }
    Ok(PendingAndroidInstall {
        incoming_guard,
        staged_package,
        app_name: info.app_name,
        version_name: info.version_name,
        is_update,
        capabilities,
    })
}

/// Complete installation and launch strictly from the pre-staged, user-confirmed
/// [`PendingAndroidInstall`] payload (prevents TOCTOU swaps between confirmation and install).
///
/// # Errors
/// Returns a clean user-facing error if installation or launch fails.
pub fn confirm_and_install_android_package(
    dirs: &XdgDirs,
    pending: PendingAndroidInstall,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    let info = install_staged_android_package_only(dirs, pending.incoming_guard, &pending.staged_package, on_status)?;
    on_status(&format!("Opening {}…", info.app_name));
    launch_android_app(dirs, &info.package_name)?;
    Ok(info)
}

/// Install or update an `.apk`, `.xapk`, `.apkm`, or `.apks` package natively without launching it.
///
/// Updates replace the stored APK, splits, OBBs, icon, and `.desktop` launcher cleanly while
/// preserving the user's existing app data under `$XDG_DATA_HOME/android_translation_layer/<pkg>`.
///
/// # Errors
/// Returns a clean user-facing error if inspection or installation fails.
pub fn install_android_package_only(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    check_android_web_filter_allowed()?;
    let store_dir = installed_apks_dir(dirs);
    let (incoming_guard, staged_package) = stage_incoming_package(&store_dir, package_path)?;
    install_staged_android_package_only(dirs, incoming_guard, &staged_package, on_status)
}

fn install_staged_android_package_only(
    dirs: &XdgDirs,
    incoming_guard: ScopedDirGuard,
    staged_package: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    check_android_web_filter_allowed()?;
    scrub_legacy_android_desktop_leaks(dirs);

    on_status("Inspecting application package…");
    let mut info = inspect_package(staged_package)?;
    if !is_valid_package_name(&info.package_name) {
        return Err(format!("Invalid package identifier '{}'.", info.package_name));
    }

    on_status(&format!("Installing {}…", info.app_name));

    let (icon_source_path, verified_signer, pre_state, _publication_locks) = match info.kind {
        AndroidPackageKind::Apk => {
            let mutation_lock = acquire_package_mutation_lock(dirs, &info.package_name)?;
            let pre_state = capture_pre_install_state(dirs, &info.package_name);
            let dest_apk = installed_apk_path(dirs, &info.package_name);
            let splits_dir = installed_splits_dir(dirs, &info.package_name);
            on_status(&format!("Verifying signature for {}…", info.app_name));
            let verified_sig = verify_install_or_update_signers(dirs, &info, staged_package, &[])?;
            let app_lock = stop_and_lock_android_app(dirs, &info.package_name)?;
            remove_readonly_file(&dest_apk);
            fs::rename(staged_package, &dest_apk).map_err(|err| format!("Could not finalize application: {err}"))?;
            remove_readonly_dir_all(&splits_dir);
            (
                dest_apk,
                verified_sig,
                pre_state,
                PackagePublicationLocks { _mutation_lock: mutation_lock, _app_lock: app_lock },
            )
        }
        AndroidPackageKind::Xapk | AndroidPackageKind::Apkm | AndroidPackageKind::Apks => {
            install_split_android_bundle(dirs, &mut info, staged_package, on_status)?
        }
    };
    let PreInstallState { was_installed, previous_signer, previous_portal_id } = pre_state;

    let installed_base = installed_apk_path(dirs, &info.package_name);
    let installed_splits = installed_split_apk_paths(dirs, &info.package_name);
    let integrity = compute_installed_integrity(&installed_base, &installed_splits)?;
    save_installed_integrity(dirs, &info.package_name, &integrity)?;
    set_readonly_file(&installed_base);
    for split in &installed_splits {
        set_readonly_file(split);
    }

    if let Some(ref sig) = verified_signer {
        save_pinned_signer(dirs, &info.package_name, sig)?;
    }

    let signer_rotated = previous_signer.as_ref().and_then(ApkSignatureInfo::portal_signer_digest)
        != verified_signer.as_ref().and_then(ApkSignatureInfo::portal_signer_digest);
    if !was_installed || signer_rotated || load_portal_install_generation(dirs, &info.package_name).is_none() {
        let fresh_gen = generate_portal_install_generation()?;
        save_portal_install_generation(dirs, &info.package_name, &fresh_gen)?;
    }
    if !was_installed || signer_rotated || load_app_machine_id(dirs, &info.package_name).is_none() {
        let fresh_mid = generate_random_hex_id()?;
        save_app_machine_id(dirs, &info.package_name, &fresh_mid)?;
    }
    if was_installed
        && let Some(old_portal_id) = previous_portal_id
        && let Ok(new_portal_id) =
            resolve_android_portal_app_id(dirs, &info.package_name, &installed_apk_path(dirs, &info.package_name))
        && old_portal_id != new_portal_id
    {
        migrate_document_portal_grants(&old_portal_id, &new_portal_id);
    }

    let icon_dest = app_icon_path(dirs, &info.package_name);
    let icon_opt = write_normalized_icon(&icon_source_path, &icon_dest);
    drop(incoming_guard);

    let launchers_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&launchers_dir).map_err(|err| format!("Could not prepare launcher folder: {err}"))?;
    let desktop_path = app_desktop_path(dirs, &info.package_name);
    let startup_wm_class = resolve_android_portal_app_id(dirs, &info.package_name, &installed_base)
        .unwrap_or_else(|_| info.package_name.clone());
    let desktop_text = render_native_desktop_entry_with_wm_class(
        &info.app_name,
        &info.package_name,
        &startup_wm_class,
        icon_opt.as_deref(),
    );
    fs::write(&desktop_path, desktop_text).map_err(|err| format!("Could not register app launcher: {err}"))?;
    refresh_desktop_database(&launchers_dir);

    on_status(&format!("{} is ready.", info.app_name));
    Ok(info)
}

/// Install an Android package and launch it directly as a native Wayland window.
///
/// # Errors
/// Returns a clean user-facing error if installation or launch fails.
pub fn install_android_package(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    let info = install_android_package_only(dirs, package_path, on_status)?;
    on_status(&format!("Opening {}…", info.app_name));
    launch_android_app(dirs, &info.package_name)?;
    Ok(info)
}

/// Install the direct-on-Linux mobile app runtime (and its loopback-isolating network sandbox
/// helper `passt`) automatically via Polkit-authorized `neodesk-helper` on package-only Arch
/// installations where either component is not yet present.
fn ensure_android_runtime_available(on_status: &dyn Fn(&str)) -> Result<(), String> {
    if !is_runtime_available() {
        if Path::new(PKEXEC_BIN).is_file() && Path::new(NEODESK_HELPER_BIN).is_file() {
            on_status("Installing mobile app runtime…");
            let status = Command::new(PKEXEC_BIN)
                .args([NEODESK_HELPER_BIN, "install-package", ATL_PACKAGE_NAME])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !status.is_ok_and(|s| s.success()) || !is_runtime_available() {
                return Err("The NeoDesk mobile app runtime is not installed on this system.".to_owned());
            }
        } else {
            return Err("The NeoDesk mobile app runtime is not installed on this system.".to_owned());
        }
    }
    if !Path::new(PASTA_BIN).is_file() && Path::new(PKEXEC_BIN).is_file() && Path::new(NEODESK_HELPER_BIN).is_file() {
        on_status("Installing network sandbox support…");
        let _ = Command::new(PKEXEC_BIN)
            .args([NEODESK_HELPER_BIN, "install-package", PASST_PACKAGE_NAME])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

struct PortalProxySession {
    portal_app_id: String,
    flatpak_dir: PathBuf,
    info_path: PathBuf,
    bwrapinfo_file: File,
    proxy_sock: PathBuf,
    app_sync: UnixStream,
    proxy_child: Child,
}

#[derive(Default)]
struct SecurityContextClientState {
    manager: Option<wp_security_context_manager_v1::WpSecurityContextManagerV1>,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    activation_token: Option<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for SecurityContextClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == "wp_security_context_manager_v1" {
                state.manager = Some(registry.bind(name, version.min(1), qh, ()));
            } else if interface == "xdg_activation_v1" {
                state.activation = Some(registry.bind(name, version.min(1), qh, ()));
            }
        }
    }
}

impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for SecurityContextClientState {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for SecurityContextClientState {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.activation_token = Some(token);
        }
    }
}

impl Dispatch<wp_security_context_manager_v1::WpSecurityContextManagerV1, ()> for SecurityContextClientState {
    fn event(
        _: &mut Self,
        _: &wp_security_context_manager_v1::WpSecurityContextManagerV1,
        _: wp_security_context_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_security_context_v1::WpSecurityContextV1, ()> for SecurityContextClientState {
    fn event(
        _: &mut Self,
        _: &wp_security_context_v1::WpSecurityContextV1,
        _: wp_security_context_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Active `wp_security_context_v1` sandboxed Wayland listener owned by the supervisor process.
///
/// The sandboxed Android process connects exclusively to `socket_path` instead of the raw host
/// Wayland socket, ensuring `neodesk-comp` hides privileged globals (screencopy, data-control,
/// session-lock, input-method, virtual-keyboard, and security-context-manager). Dropping this
/// session closes `close_write` (signalling the compositor via `POLLHUP` to close the listener)
/// and removes the private socket directory.
struct WaylandSecurityContextSession {
    dir: PathBuf,
    socket_path: PathBuf,
    activation_token: Option<String>,
    close_write: Option<UnixStream>,
    _conn: Connection,
}

impl Drop for WaylandSecurityContextSession {
    fn drop(&mut self) {
        // Close the `close_fd` peer first so the compositor unregisters the listener promptly.
        let _ = self.close_write.take();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Create and commit a `wp_security_context_v1` Wayland listener for one sandboxed Android app
/// launch. Always fails closed if the host Wayland socket is unavailable or if the compositor
/// does not advertise `wp_security_context_manager_v1` (never falls back to the raw host socket).
fn start_wayland_security_context(
    dirs: &XdgDirs,
    wayland_display: &str,
    portal_app_id: &str,
    instance_id: &str,
) -> Result<WaylandSecurityContextSession, String> {
    if wayland_display.is_empty() || wayland_display.contains('/') || wayland_display.contains("..") {
        return Err("Display session path is invalid.".to_owned());
    }
    let rt = dirs.runtime_dir.as_deref().ok_or_else(|| "Runtime directory is unavailable.".to_owned())?;
    let host_sock = rt.join(wayland_display);
    let stream = UnixStream::connect(&host_sock)
        .map_err(|_| "Could not connect to the display session for app isolation.".to_owned())?;
    let conn =
        Connection::from_socket(stream).map_err(|_| "Could not initialize display isolation session.".to_owned())?;
    let mut queue = conn.new_event_queue::<SecurityContextClientState>();
    let qh = queue.handle();
    let mut state = SecurityContextClientState::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).map_err(|_| "Could not query display isolation capabilities.".to_owned())?;

    let Some(manager) = state.manager.clone() else {
        return Err(
            "Your display session does not support window isolation required to run mobile apps safely.".to_owned()
        );
    };

    let dir = rt.join(format!("neodesk-android-wl-{instance_id}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|err| format!("Could not prepare display isolation directory: {err}"))?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    let socket_path = dir.join("wayland-0");
    let listener = UnixListener::bind(&socket_path).map_err(|err| {
        let _ = fs::remove_dir_all(&dir);
        format!("Could not bind isolated display socket: {err}")
    })?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    let (close_read, close_write) = UnixStream::pair().map_err(|err| {
        let _ = fs::remove_dir_all(&dir);
        format!("Could not create display isolation lifecycle pipe: {err}")
    })?;

    let sec_ctx = manager.create_listener(listener.as_fd(), close_read.as_fd(), &qh, ());
    sec_ctx.set_sandbox_engine("org.neodesk.android".to_owned());
    sec_ctx.set_app_id(portal_app_id.to_owned());
    sec_ctx.set_instance_id(instance_id.to_owned());
    sec_ctx.commit();
    if queue.roundtrip(&mut state).is_err() {
        let _ = fs::remove_dir_all(&dir);
        return Err("Display server rejected app window isolation context.".to_owned());
    }
    sec_ctx.destroy();
    // Mint a single-use, `portal_app_id`-bound host activation token via `xdg_activation_v1` so the
    // compositor grants keyboard focus only to this launch's first visibly mapped window (`#182`).
    if let Some(activation) = state.activation.clone() {
        let tok = activation.get_activation_token(&qh, ());
        tok.set_app_id(portal_app_id.to_owned());
        tok.commit();
        let _ = queue.roundtrip(&mut state);
        tok.destroy();
    }
    let _ = conn.flush();
    // Drop the supervisor's copies of `listener` and `close_read`; the compositor now owns them
    // and keeps the listener active strictly until `close_write` is dropped on app exit.
    drop(listener);
    drop(close_read);

    Ok(WaylandSecurityContextSession {
        dir,
        socket_path,
        activation_token: state.activation_token,
        close_write: Some(close_write),
        _conn: conn,
    })
}

/// Resolve the namespaced, signer-bound portal & security-context app ID for an installed APK.
///
/// Resolve an installed Android app's existing portal identity without mutating on-disk state
/// (used prior to verified key-rotation migration or uninstall revocation).
fn resolve_existing_portal_app_id_if_present(dirs: &XdgDirs, package_name: &str) -> Option<String> {
    let generation = load_portal_install_generation(dirs, package_name)?;
    let apk_path = installed_apk_path(dirs, package_name);
    if let Some(sig) = load_pinned_signer(dirs, package_name)
        .or_else(|| apk_path.is_file().then(|| verify_apk_signature(&apk_path).ok().flatten()).flatten())
    {
        let raw_digest = sig.portal_signer_digest()?;
        let bound = derive_install_portal_digest(&raw_digest, &generation).ok()?;
        return format_android_portal_app_id(package_name, Some(&bound), None).ok();
    }
    let apk_bytes = fs::read(&apk_path).ok()?;
    let apk_digest = sha256_hex(&apk_bytes);
    let bound = derive_install_portal_digest(&apk_digest, &generation).ok()?;
    format_android_portal_app_id(package_name, None, Some(&bound)).ok()
}

/// Resolve the namespaced, current-signer- and install-generation-bound portal & Wayland
/// security-context app ID for an installed Android app (`#182`).
///
/// Always authenticates the live `apk_path` bytes (manifest package ID, cryptographic APK
/// signature matched against any pinned signer, and pinned SHA-256 integrity manifest when
/// present) rather than trusting the saved signer file alone. Fails closed on any mismatch.
fn resolve_android_portal_app_id(dirs: &XdgDirs, package_name: &str, apk_path: &Path) -> Result<String, String> {
    let app_name = resolve_display_name(dirs, package_name);
    let live_info = inspect_package(apk_path).map_err(|_| format!("{app_name} is corrupted and cannot be opened."))?;
    if live_info.package_name != package_name
        && !(package_name.starts_with("local.neodesk.") && live_info.package_name.starts_with("local.neodesk."))
    {
        return Err(format!("{app_name} failed package identity verification and cannot be opened."));
    }
    let live_sig = verify_apk_signature(apk_path)
        .map_err(|_| format!("{app_name} has an invalid or corrupted digital signature and cannot be opened."))?;
    if let Some(pinned) = load_pinned_signer(dirs, package_name) {
        let pinned_digest = pinned
            .portal_signer_digest()
            .ok_or_else(|| format!("{app_name} has an incomplete digital signature record and cannot be opened."))?;
        let matches =
            live_sig.as_ref().and_then(ApkSignatureInfo::portal_signer_digest).is_some_and(|d| d == pinned_digest);
        if !matches {
            return Err(format!(
                "{app_name} failed digital signature verification and cannot be opened. Reinstall it to restore."
            ));
        }
    } else if let Some(ref sig) = live_sig {
        let _ = save_pinned_signer(dirs, package_name, sig);
    }
    if let Some(integrity) = load_installed_integrity(dirs, package_name) {
        let live_sha = sha256_file_hex(apk_path)
            .map_err(|err| format!("Could not verify installed application package: {err}"))?;
        if live_sha != integrity.base_sha256 {
            return Err(format!(
                "{app_name} failed integrity verification and cannot be opened. Reinstall it to restore."
            ));
        }
    }
    let generation = load_or_create_portal_install_generation(dirs, package_name)?;
    if let Some(sig) = live_sig {
        let raw_digest = sig
            .portal_signer_digest()
            .ok_or_else(|| format!("{app_name} has an incomplete digital signature record and cannot be opened."))?;
        let bound_digest = derive_install_portal_digest(&raw_digest, &generation)?;
        return format_android_portal_app_id(package_name, Some(&bound_digest), None);
    }
    let apk_digest =
        sha256_file_hex(apk_path).map_err(|err| format!("Could not read installed application package: {err}"))?;
    let bound_digest = derive_install_portal_digest(&apk_digest, &generation)?;
    format_android_portal_app_id(package_name, None, Some(&bound_digest))
}

struct VerifiedLaunchPackage {
    stage_guard: ScopedDirGuard,
    /// Exclusive lock held for the lifetime of the running launcher process so concurrent
    /// launches never prune this directory while alive, while dead/SIGKILL'd launchers release
    /// the kernel lock immediately and are garbage-collected on the next launch.
    _alive_lock: Flock<File>,
    staged_base_apk: PathBuf,
    staged_splits: Vec<PathBuf>,
    portal_app_id: String,
    permissions: Vec<String>,
}

fn launch_stage_root_dir(dirs: &XdgDirs) -> PathBuf {
    installed_apks_dir(dirs).join(".launch-stage")
}

fn is_launch_stage_dir_name(name: &str) -> bool {
    name.starts_with("neodesk-android-launch-")
}

fn dead_pid_for_prefix(dir_name: &str, prefix: &str) -> bool {
    let Some(rest) = dir_name.strip_prefix(prefix) else {
        return false;
    };
    let Some(pid_str) = rest.split('-').next() else {
        return false;
    };
    let Ok(pid) = pid_str.parse::<u32>() else {
        return false;
    };
    if pid == std::process::id() {
        return false;
    }
    !Path::new(&format!("/proc/{pid}")).exists()
}

fn launch_stage_pid_is_dead(dir_name: &str) -> bool {
    dead_pid_for_prefix(dir_name, "neodesk-android-launch-")
}

fn prune_dead_pid_dirs_in(parent: &Path, prefixes: &[&str]) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !prefixes.iter().any(|p| dead_pid_for_prefix(name_str, p)) {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(&path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            remove_readonly_dir_all(&path);
        }
    }
}

fn prune_launch_stage_dir_in(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_launch_stage_dir_name(name_str) {
            continue;
        }
        let path = entry.path();
        if !fs::symlink_metadata(&path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            continue;
        }
        let alive_path = path.join(".alive");
        if fs::symlink_metadata(&alive_path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
            // Try non-blocking exclusive flock: succeeds ONLY if the owning launcher is dead.
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(&alive_path)
                && let Ok(lock) = Flock::lock(f, FlockArg::LockExclusiveNonblock)
            {
                remove_readonly_dir_all(&path);
                drop(lock);
            }
        } else if launch_stage_pid_is_dead(name_str) {
            remove_readonly_dir_all(&path);
        }
    }
}

/// Remove stale launch staging directories and runtime proxy directories (`neodesk-android-wl-*`,
/// `neodesk-android-pa-*`, `.flatpak/neodesk-android-*`) left behind by killed launcher processes.
/// Live launchers hold an exclusive flock on `.alive` or have a live `/proc/<pid>` and are never touched.
fn prune_stale_launch_stage_dirs(dirs: &XdgDirs) {
    prune_launch_stage_dir_in(&launch_stage_root_dir(dirs));
    if let Some(rt) = dirs.runtime_dir.as_deref() {
        prune_launch_stage_dir_in(rt);
        prune_dead_pid_dirs_in(rt, &["neodesk-android-wl-neodesk-android-", "neodesk-android-pa-neodesk-android-"]);
        prune_dead_pid_dirs_in(&rt.join(".flatpak"), &["neodesk-android-"]);
    }
}

/// Copy a regular file bounded to `MAX_INCOMING_PACKAGE_BYTES`, preferring kernel
/// `copy_file_range(2)` (instant zero-space `CoW` reflink on Btrfs/XFS when source and destination
/// share a filesystem) with a bounded userspace read/write fallback on cross-device or unsupported
/// filesystems.
fn copy_regular_file_bounded(src_path: &Path, dst_path: &Path) -> Result<(), String> {
    let src = OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_NONBLOCK.bits())
        .open(src_path)
        .map_err(|err| format!("Could not open installed application file: {err}"))?;
    let meta = src.metadata().map_err(|err| format!("Could not inspect installed application file: {err}"))?;
    if !meta.is_file() {
        return Err("Installed application file must be a regular file.".to_owned());
    }
    if meta.len() > MAX_INCOMING_PACKAGE_BYTES {
        return Err("Installed application exceeds maximum supported size.".to_owned());
    }
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dst_path)
        .map_err(|err| format!("Could not prepare verified application image: {err}"))?;

    let mut copied: u64 = 0;
    let limit = MAX_INCOMING_PACKAGE_BYTES + 1;
    let mut fallback_needed = false;
    while copied < limit {
        let chunk = usize::try_from((limit - copied).min(1_u64 << 30)).unwrap_or(1 << 30);
        match nix::fcntl::copy_file_range(&src, None, &dst, None, chunk) {
            Ok(0) => break,
            Ok(n) => copied = copied.saturating_add(n as u64),
            Err(nix::errno::Errno::EINTR) => {}
            Err(
                nix::errno::Errno::EXDEV
                | nix::errno::Errno::ENOSYS
                | nix::errno::Errno::EINVAL
                | nix::errno::Errno::EOPNOTSUPP,
            ) => {
                fallback_needed = true;
                break;
            }
            Err(err) => {
                return Err(format!("Could not stage installed application for verification: {err}"));
            }
        }
    }
    if fallback_needed && copied < limit {
        let rem = limit - copied;
        let extra = std::io::copy(&mut src.take(rem), &mut dst)
            .map_err(|err| format!("Could not stage installed application for verification: {err}"))?;
        copied = copied.saturating_add(extra);
    }
    if copied > MAX_INCOMING_PACKAGE_BYTES {
        return Err("Installed application exceeds maximum supported size.".to_owned());
    }
    dst.flush().map_err(|err| format!("Could not finalize verified application image: {err}"))?;
    set_readonly_file(dst_path);
    Ok(())
}

/// Clone/copy the installed base APK and any companion splits once into a private `0700`
/// per-launch staging directory next to `_installed_apks_` (disk-backed with instant `CoW` reflink
/// on Btrfs/XFS instead of RAM-limited `$XDG_RUNTIME_DIR`, `0400` read-only files),
/// cryptographically verify manifest package ID, developer signatures, and pinned SHA-256
/// integrity strictly on those staged files, and return the verified paths + portal app ID +
/// manifest permissions for `bwrap --ro-bind`.
fn stage_and_verify_installed_package_for_launch(
    dirs: &XdgDirs,
    package_name: &str,
    apk_path: &Path,
    split_apks: &[PathBuf],
) -> Result<VerifiedLaunchPackage, String> {
    static LAUNCH_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let app_name = resolve_display_name(dirs, package_name);
    let stage_parent = launch_stage_root_dir(dirs);
    fs::create_dir_all(&stage_parent).map_err(|err| format!("Could not prepare launch staging directory: {err}"))?;
    let _ = fs::set_permissions(&stage_parent, fs::Permissions::from_mode(0o700));
    prune_stale_launch_stage_dirs(dirs);

    let mut stage_dir = None;
    for _ in 0..32 {
        let seq = LAUNCH_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = stage_parent.join(format!("neodesk-android-launch-{}-{seq}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => {
                stage_dir = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Could not prepare launch staging folder: {err}")),
        }
    }
    let stage_dir = stage_dir.ok_or_else(|| "Could not allocate a unique launch staging folder.".to_owned())?;
    let stage_guard = ScopedDirGuard(stage_dir.clone());
    let alive_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(stage_dir.join(".alive"))
        .map_err(|err| format!("Could not initialize launch staging lock: {err}"))?;
    let alive_lock = Flock::lock(alive_file, FlockArg::LockExclusiveNonblock)
        .map_err(|_| "Could not acquire launch staging lock.".to_owned())?;

    let staged_base_apk = stage_dir.join(format!("{package_name}.apk"));
    copy_regular_file_bounded(apk_path, &staged_base_apk)?;

    let mut staged_splits = Vec::with_capacity(split_apks.len());
    let mut actual_split_hashes = BTreeMap::new();
    if !split_apks.is_empty() {
        let splits_stage_dir = stage_dir.join("splits");
        DirBuilder::new()
            .mode(0o700)
            .create(&splits_stage_dir)
            .map_err(|err| format!("Could not prepare split verification folder: {err}"))?;
        for split in split_apks {
            let Some(fname) = split.file_name().and_then(|n| n.to_str()) else {
                return Err(format!("{app_name} contains an invalid companion file name."));
            };
            let dst = splits_stage_dir.join(fname);
            copy_regular_file_bounded(split, &dst)?;
            let digest =
                sha256_file_hex(&dst).map_err(|err| format!("Could not hash companion application file: {err}"))?;
            actual_split_hashes.insert(fname.to_owned(), digest);
            staged_splits.push(dst);
        }
    }

    let portal_app_id = resolve_android_portal_app_id(dirs, package_name, &staged_base_apk)?;
    let base_sig = verify_apk_signature(&staged_base_apk)
        .map_err(|_| format!("{app_name} has an invalid or corrupted digital signature and cannot be opened."))?;

    for split in &staged_splits {
        if let Ok(split_info) = inspect_package(split)
            && !split_info.package_name.starts_with("local.neodesk.")
            && split_info.package_name != package_name
        {
            return Err(format!("{app_name} contains a companion component belonging to another application."));
        }
        let split_sig = verify_apk_signature(split).map_err(|_| {
            format!("{app_name} contains a companion component with an invalid or corrupted digital signature.")
        })?;
        match (base_sig.as_ref(), split_sig.as_ref()) {
            (Some(base_s), Some(split_s)) if split_s.matches_split_for(base_s) => {}
            (None, None) => {}
            _ => {
                return Err(format!(
                    "{app_name} failed companion signature verification and cannot be opened. Reinstall it to restore."
                ));
            }
        }
    }

    if let Some(integrity) = load_installed_integrity(dirs, package_name)
        && actual_split_hashes != integrity.splits
    {
        return Err(format!(
            "{app_name} failed companion integrity verification and cannot be opened. Reinstall it to restore."
        ));
    }

    let permissions = inspect_apk_permissions(&staged_base_apk);
    Ok(VerifiedLaunchPackage {
        stage_guard,
        _alive_lock: alive_lock,
        staged_base_apk,
        staged_splits,
        portal_app_id,
        permissions,
    })
}

fn portal_proxy_filter_args(portal_app_id: &str, allow_network: bool) -> Vec<String> {
    let mut args = vec![
        "--filter".to_owned(),
        "--talk=org.freedesktop.portal.Documents".to_owned(),
        "--see=org.freedesktop.portal.Desktop".to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.DBus.Properties.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.DBus.Introspectable.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.DBus.Peer.*@/org/freedesktop/portal/desktop".to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.Settings.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.FileChooser.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.Notification.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.Request.*@/org/freedesktop/portal/desktop/request/*"
            .to_owned(),
        "--broadcast=org.freedesktop.portal.Desktop=org.freedesktop.portal.Settings.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--broadcast=org.freedesktop.portal.Desktop=org.freedesktop.portal.Notification.*@/org/freedesktop/portal/desktop"
            .to_owned(),
        "--broadcast=org.freedesktop.portal.Desktop=org.freedesktop.portal.Request.*@/org/freedesktop/portal/desktop/request/*"
            .to_owned(),
        format!("--own={portal_app_id}"),
        format!("--own=org.mpris.MediaPlayer2.{portal_app_id}"),
    ];
    if allow_network {
        args.extend([
            "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.OpenURI.*@/org/freedesktop/portal/desktop"
                .to_owned(),
            "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.Email.*@/org/freedesktop/portal/desktop"
                .to_owned(),
            "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.NetworkMonitor.*@/org/freedesktop/portal/desktop"
                .to_owned(),
            "--call=org.freedesktop.portal.Desktop=org.freedesktop.portal.ProxyResolver.*@/org/freedesktop/portal/desktop"
                .to_owned(),
            "--broadcast=org.freedesktop.portal.Desktop=org.freedesktop.portal.NetworkMonitor.*@/org/freedesktop/portal/desktop"
                .to_owned(),
        ]);
    }
    args
}

fn clear_cloexec<F: AsFd>(fd: &F) -> Result<(), String> {
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty()))
        .map(|_| ())
        .map_err(|err| format!("Could not configure sandbox descriptor: {err}"))
}

fn resolve_host_session_bus(dirs: &XdgDirs) -> Option<String> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.trim().is_empty()
    {
        return Some(addr);
    }
    let rt = dirs.runtime_dir.as_deref()?;
    let default_sock = rt.join("bus");
    default_sock.exists().then(|| format!("unix:path={}", default_sock.display()))
}

/// Start a Flatpak-style filtered `xdg-dbus-proxy` inside its own minimal `bwrap` with
/// `/.flatpak-info` using the namespaced, signer-bound `portal_app_id` so `xdg-desktop-portal`
/// honors `OpenURI`, `Settings`, `Notification`, and `FileChooser` (via `xdg-document-portal`)
/// without ever overlapping a desktop Flatpak's identity or exposing host D-Bus services (`#182`).
#[allow(clippy::too_many_lines)]
fn start_portal_proxy(
    dirs: &XdgDirs,
    portal_app_id: &str,
    instance_id: &str,
    allow_network: bool,
) -> Option<PortalProxySession> {
    if !Path::new(XDG_DBUS_PROXY_BIN).is_file() || !Path::new(BWRAP_BIN).is_file() {
        return None;
    }
    let rt = dirs.runtime_dir.as_deref()?;
    let host_bus = resolve_host_session_bus(dirs)?;
    let flatpak_dir = rt.join(".flatpak").join(instance_id);
    if fs::create_dir_all(&flatpak_dir).is_err() {
        return None;
    }
    let _ = fs::set_permissions(&flatpak_dir, fs::Permissions::from_mode(0o700));
    let info_path = flatpak_dir.join("info");
    let info_body = format!("[Application]\nname={portal_app_id}\n\n[Instance]\ninstance-id={instance_id}\n");
    if fs::write(&info_path, info_body).is_err() {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }
    let _ = fs::set_permissions(&info_path, fs::Permissions::from_mode(0o600));
    let bwrapinfo_path = flatpak_dir.join("bwrapinfo.json");
    let Ok(bwrapinfo_file) = File::create(&bwrapinfo_path) else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    let _ = fs::set_permissions(&bwrapinfo_path, fs::Permissions::from_mode(0o600));
    let proxy_sock = flatpak_dir.join("bus");

    let Ok((proxy_sync, mut app_sync)) = UnixStream::pair() else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    if clear_cloexec(&proxy_sync).is_err() {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }
    let mut proxy_cmd = Command::new(BWRAP_BIN);
    proxy_cmd
        .env_clear()
        .args([
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--die-with-parent",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/bin",
            "/sbin",
            "--ro-bind-try",
            "/etc",
            "/etc",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--bind",
        ])
        .arg(rt)
        .arg(rt)
        .arg("--ro-bind")
        .arg(&info_path)
        .arg("/.flatpak-info")
        .args(["--", XDG_DBUS_PROXY_BIN, &host_bus])
        .arg(&proxy_sock)
        .arg(format!("--fd={}", proxy_sync.as_raw_fd()))
        .args(portal_proxy_filter_args(portal_app_id, allow_network))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(mut proxy_child) = proxy_cmd.spawn() else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    drop(proxy_sync);

    let _ = app_sync.set_read_timeout(Some(Duration::from_secs(3)));
    let mut ready = [0_u8; 1];
    if app_sync.read_exact(&mut ready).is_err() || !proxy_sock.exists() {
        let _ = proxy_child.kill();
        let _ = proxy_child.wait();
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }

    Some(PortalProxySession {
        portal_app_id: portal_app_id.to_owned(),
        flatpak_dir,
        info_path,
        bwrapinfo_file,
        proxy_sock,
        app_sync,
        proxy_child,
    })
}

fn media_access_from_permissions(permissions: &[String]) -> AndroidMediaGrants {
    let has = |name: &str| permissions.iter().any(|p| p == name);
    let legacy = has("android.permission.READ_EXTERNAL_STORAGE") || has("android.permission.MANAGE_EXTERNAL_STORAGE");
    AndroidMediaGrants {
        pictures: legacy || has("android.permission.READ_MEDIA_IMAGES"),
        music: legacy || has("android.permission.READ_MEDIA_AUDIO"),
        videos: legacy || has("android.permission.READ_MEDIA_VIDEO"),
        microphone: has("android.permission.RECORD_AUDIO"),
    }
}

fn manifest_requests_internet(permissions: &[String]) -> bool {
    permissions.iter().any(|p| p == "android.permission.INTERNET")
}

/// If the host's `/etc/resolv.conf` points to any loopback nameserver (such as `systemd-resolved`'s
/// `127.0.0.53`), write a private `0600` sandbox `resolv.conf` inside `stage_dir` redirecting those
/// stub entries to [`PASTA_DNS_FORWARD_ADDR`] so DNS continues working while host loopback remains
/// completely isolated. Returns `Ok(None)` when the host uses non-loopback nameservers directly.
fn prepare_pasta_resolv_conf(stage_dir: &Path, host_resolv_contents: &str) -> Result<Option<PathBuf>, String> {
    let mut saw_loopback = false;
    let mut rewritten = String::new();
    let mut added_forward = false;
    for raw_line in host_resolv_contents.lines() {
        let line = raw_line.trim();
        let mut parts = line.split_whitespace();
        if parts.next() == Some("nameserver")
            && let Some(addr_token) = parts.next()
        {
            let addr_no_zone = addr_token.split('%').next().unwrap_or(addr_token);
            if addr_no_zone.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
                saw_loopback = true;
                if !added_forward {
                    rewritten.push_str("nameserver ");
                    rewritten.push_str(PASTA_DNS_FORWARD_ADDR);
                    rewritten.push('\n');
                    added_forward = true;
                }
                continue;
            }
        }
        rewritten.push_str(raw_line);
        rewritten.push('\n');
    }
    if !saw_loopback {
        return Ok(None);
    }
    let path = stage_dir.join("resolv.conf");
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|err| format!("Could not prepare sandbox resolver configuration: {err}"))?;
    f.write_all(rewritten.as_bytes())
        .map_err(|err| format!("Could not write sandbox resolver configuration: {err}"))?;
    Ok(Some(path))
}

/// Prepared Android sandbox command paired with its inherited anonymous seccomp BPF descriptor
/// (kept open across `Command::spawn()` so `bwrap --seccomp <fd>` loads the filter and closed
/// immediately when dropped in the supervisor).
#[derive(Debug)]
struct AtlSandboxCommand {
    cmd: Command,
    _seccomp_file: File,
}

fn encode_bpf_stmt(code: u16, jt: u8, jf: u8, k: u32) -> [u8; 8] {
    let mut out = [0_u8; 8];
    out[0..2].copy_from_slice(&code.to_ne_bytes());
    out[2] = jt;
    out[3] = jf;
    out[4..8].copy_from_slice(&k.to_ne_bytes());
    out
}

/// Build a classic seccomp-BPF filter blocking the Linux kernel keyring syscalls (`add_key`,
/// `request_key`, `keyctl`) with `EPERM` across native and compat ABIs while failing closed on
/// unexpected audit architectures.
fn build_keyring_seccomp_bpf() -> Vec<u8> {
    const BPF_LD_W_ABS: u16 = 0x20;
    const BPF_JMP_JEQ_K: u16 = 0x15;
    const BPF_RET_K: u16 = 0x06;
    const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
    const SECCOMP_RET_ERRNO_EPERM: u32 = 0x0005_0001; // SECCOMP_RET_ERRNO | EPERM(1)
    const OFF_NR: u32 = 0;
    const OFF_ARCH: u32 = 4;

    #[cfg(target_arch = "x86_64")]
    let instrs: &[(u16, u8, u8, u32)] = &[
        (BPF_LD_W_ABS, 0, 0, OFF_ARCH),
        (BPF_JMP_JEQ_K, 0, 8, 0xc000_003e),   // AUDIT_ARCH_X86_64 -> 2, else -> 10
        (BPF_LD_W_ABS, 0, 0, OFF_NR),         // 2
        (BPF_JMP_JEQ_K, 12, 0, 248),          // 3: x86_64 add_key -> 16
        (BPF_JMP_JEQ_K, 11, 0, 249),          // 4: x86_64 request_key -> 16
        (BPF_JMP_JEQ_K, 10, 0, 250),          // 5: x86_64 keyctl -> 16
        (BPF_JMP_JEQ_K, 9, 0, 0x4000_00f8),   // 6: x32 add_key -> 16
        (BPF_JMP_JEQ_K, 8, 0, 0x4000_00f9),   // 7: x32 request_key -> 16
        (BPF_JMP_JEQ_K, 7, 0, 0x4000_00fa),   // 8: x32 keyctl -> 16
        (BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW), // 9
        (BPF_JMP_JEQ_K, 0, 5, 0x4000_0003),   // 10: AUDIT_ARCH_I386 -> 11, else -> 16
        (BPF_LD_W_ABS, 0, 0, OFF_NR),         // 11
        (BPF_JMP_JEQ_K, 3, 0, 286),           // 12: i386 add_key -> 16
        (BPF_JMP_JEQ_K, 2, 0, 287),           // 13: i386 request_key -> 16
        (BPF_JMP_JEQ_K, 1, 0, 288),           // 14: i386 keyctl -> 16
        (BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW), // 15
        (BPF_RET_K, 0, 0, SECCOMP_RET_ERRNO_EPERM), // 16
    ];

    #[cfg(target_arch = "aarch64")]
    let instrs: &[(u16, u8, u8, u32)] = &[
        (BPF_LD_W_ABS, 0, 0, OFF_ARCH),
        (BPF_JMP_JEQ_K, 0, 5, 0xc000_00b7),   // AUDIT_ARCH_AARCH64 -> 2, else -> 7
        (BPF_LD_W_ABS, 0, 0, OFF_NR),         // 2
        (BPF_JMP_JEQ_K, 9, 0, 217),           // 3: aarch64 add_key -> 13
        (BPF_JMP_JEQ_K, 8, 0, 218),           // 4: aarch64 request_key -> 13
        (BPF_JMP_JEQ_K, 7, 0, 219),           // 5: aarch64 keyctl -> 13
        (BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW), // 6
        (BPF_JMP_JEQ_K, 0, 5, 0x4000_0028),   // 7: AUDIT_ARCH_ARM -> 8, else -> 13
        (BPF_LD_W_ABS, 0, 0, OFF_NR),         // 8
        (BPF_JMP_JEQ_K, 3, 0, 309),           // 9: arm add_key -> 13
        (BPF_JMP_JEQ_K, 2, 0, 310),           // 10: arm request_key -> 13
        (BPF_JMP_JEQ_K, 1, 0, 311),           // 11: arm keyctl -> 13
        (BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW), // 12
        (BPF_RET_K, 0, 0, SECCOMP_RET_ERRNO_EPERM), // 13
    ];

    let mut bytes = Vec::with_capacity(instrs.len() * 8);
    for &(code, jt, jf, k) in instrs {
        bytes.extend_from_slice(&encode_bpf_stmt(code, jt, jf, k));
    }
    bytes
}

/// Create an anonymous unlinked `0600` file containing the keyring-blocking seccomp BPF program,
/// rewound to offset 0 with `FD_CLOEXEC` cleared so `bwrap --seccomp <fd>` can read it directly.
fn create_keyring_seccomp_filter_file(dirs: &XdgDirs) -> Result<File, String> {
    static SECCOMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = dirs.runtime_dir.clone().unwrap_or_else(|| dirs.cache_home.join("neodesk"));
    fs::create_dir_all(&base).map_err(|err| format!("Could not prepare sandbox security directory: {err}"))?;
    let mut created = None;
    for _ in 0..32 {
        let seq = SECCOMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(".neodesk-android-seccomp-{}-{seq}.bpf", std::process::id()));
        match OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => {
                // Immediately unlink so the descriptor is strictly anonymous and unreachable by path.
                let _ = fs::remove_file(&path);
                created = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Could not prepare sandbox syscall filter: {err}")),
        }
    }
    let mut file = created.ok_or_else(|| "Could not allocate sandbox syscall filter descriptor.".to_owned())?;
    let bpf = build_keyring_seccomp_bpf();
    file.write_all(&bpf).map_err(|err| format!("Could not write sandbox syscall filter: {err}"))?;
    file.seek(SeekFrom::Start(0)).map_err(|err| format!("Could not rewind sandbox syscall filter: {err}"))?;
    clear_cloexec(&file)?;
    Ok(file)
}

/// Detach the sandboxed child from the host user's `pam_keyinit` login session keyring by joining
/// a brand-new empty anonymous session keyring (`KEYCTL_JOIN_SESSION_KEYRING(NULL)`) strictly
/// inside `pre_exec` right before `execve`.
#[allow(unsafe_code)]
fn attach_keyring_isolation_pre_exec(cmd: &mut Command) {
    unsafe extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
    }
    #[cfg(target_arch = "x86_64")]
    const SYS_KEYCTL: c_long = 250;
    #[cfg(target_arch = "aarch64")]
    const SYS_KEYCTL: c_long = 219;
    const KEYCTL_JOIN_SESSION_KEYRING: c_long = 1;
    const EPERM: i32 = 1;
    const EACCES: i32 = 13;
    const ENOSYS: i32 = 38;

    // SAFETY: The closure invokes only a single async-signal-safe raw `syscall(SYS_keyctl, ...)`
    // with zero heap allocation, locks, or Rust I/O before `execve`.
    unsafe {
        cmd.pre_exec(|| {
            let ret = syscall(SYS_KEYCTL, KEYCTL_JOIN_SESSION_KEYRING, 0_usize, 0_usize, 0_usize, 0_usize);
            if ret == -1 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(EPERM | EACCES | ENOSYS)) {
                    // Outer container/kernel policy already blocks `keyctl`; seccomp also enforces it.
                    return Ok(());
                }
                return Err(err);
            }
            Ok(())
        });
    }
}

/// Build the per-app `bubblewrap` (`bwrap`) sandbox command for launching an Android APK and any
/// companion split APKs directly via ATL without exposing host `$HOME`, `~/.ssh`, `~/.gnupg`,
/// other Android apps' data, host loopback services (`127.0.0.1`/`::1`), X11, the raw host Wayland
/// socket, raw host `pipewire-0`/`pulse/native` audio sockets, the host session kernel keyring,
/// or the raw session D-Bus.
///
/// - Apps that do NOT declare `android.permission.INTERNET` run inside `bwrap --unshare-net`
///   (zero network access, zero loopback access).
/// - Apps that declare `android.permission.INTERNET` run inside a rootless `pasta` private network
///   namespace (`--map-host-loopback none --no-map-gw -t none -u none -T none -U none`), allowing
///   outbound Internet while blocking all host loopback services (fail-closed if `pasta` is absent).
#[allow(clippy::too_many_arguments)]
fn build_atl_sandbox_command(
    dirs: &XdgDirs,
    package_name: &str,
    apk_path: &Path,
    split_apks: &[PathBuf],
    wayland_security_socket: Option<&Path>,
    wayland_activation_token: Option<&str>,
    pulse_proxy_socket: Option<&Path>,
    portal: Option<&PortalProxySession>,
    permissions: &[String],
    sandbox_resolv_conf: Option<&Path>,
) -> Result<AtlSandboxCommand, String> {
    build_atl_sandbox_command_with_bins(
        dirs,
        package_name,
        apk_path,
        split_apks,
        wayland_security_socket,
        wayland_activation_token,
        pulse_proxy_socket,
        portal,
        permissions,
        sandbox_resolv_conf,
        Path::new(BWRAP_BIN),
        Path::new(PASTA_BIN),
    )
}

/// Bind strictly the minimal GPU DRM sysfs metadata nodes (needed by `libdrm`/Mesa/Vulkan for
/// `/dev/dri`) and CPU count files into `bwrap`, never exposing `/sys/devices` or `/sys/dev/char`
/// wholesale (hiding disk/NVMe serials, NIC MAC addresses, DMI/SMBIOS UUIDs, USB serials, PCI
/// extended `config` space, and monitor EDID serials from sandboxed APKs).
fn add_scoped_sysfs_binds(cmd: &mut Command, sys_root: &Path) {
    let canon_sys = fs::canonicalize(sys_root).unwrap_or_else(|_| sys_root.to_path_buf());
    let mut bound_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut bound_files: BTreeSet<(PathBuf, PathBuf)> = BTreeSet::new();
    let mut bound_symlinks: BTreeSet<(PathBuf, PathBuf)> = BTreeSet::new();

    for cpu_attr in ["devices/system/cpu/online", "devices/system/cpu/possible", "devices/system/cpu/present"] {
        let host = canon_sys.join(cpu_attr);
        if fs::symlink_metadata(&host).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
            bound_files.insert((host, PathBuf::from("/sys").join(cpu_attr)));
        }
    }

    let dev_char = canon_sys.join("dev/char");
    if let Ok(entries) = fs::read_dir(&dev_char) {
        let mut drm_entries: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("226:")))
            .collect();
        drm_entries.sort();

        for entry in drm_entries {
            let Some(fname) = entry.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Ok(raw_target) = fs::read_link(&entry) else {
                continue;
            };
            let Ok(canon_drm) = fs::canonicalize(&entry) else {
                continue;
            };
            let Ok(rel_drm) = canon_drm.strip_prefix(&canon_sys) else {
                continue;
            };
            if !rel_drm.starts_with("devices") {
                continue;
            }
            let guest_drm = PathBuf::from("/sys").join(rel_drm);
            bound_dirs.insert(PathBuf::from("/sys/dev/char"));
            bound_dirs.insert(guest_drm.clone());
            bound_symlinks.insert((raw_target, PathBuf::from("/sys/dev/char").join(fname)));

            for attr in ["uevent", "dev"] {
                let host_attr = canon_drm.join(attr);
                if fs::symlink_metadata(&host_attr).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
                    bound_files.insert((host_attr, guest_drm.join(attr)));
                }
            }

            let drm_dev_link = canon_drm.join("device");
            if let Ok(dev_raw_target) = fs::read_link(&drm_dev_link)
                && let Ok(canon_dev) = fs::canonicalize(&drm_dev_link)
                && let Ok(rel_dev) = canon_dev.strip_prefix(&canon_sys)
                && rel_dev.starts_with("devices")
            {
                let guest_dev = PathBuf::from("/sys").join(rel_dev);
                bound_dirs.insert(guest_dev.clone());
                bound_symlinks.insert((dev_raw_target, guest_drm.join("device")));
                for attr in [
                    "uevent",
                    "vendor",
                    "device",
                    "subsystem_vendor",
                    "subsystem_device",
                    "revision",
                    "class",
                    "boot_vga",
                    "numa_node",
                    "compatible",
                ] {
                    let host_attr = canon_dev.join(attr);
                    if fs::symlink_metadata(&host_attr).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
                        bound_files.insert((host_attr, guest_dev.join(attr)));
                    }
                }
                let subsys_link = canon_dev.join("subsystem");
                if let Ok(subsys_raw) = fs::read_link(&subsys_link)
                    && let Ok(canon_subsys) = fs::canonicalize(&subsys_link)
                    && let Ok(rel_subsys) = canon_subsys.strip_prefix(&canon_sys)
                    && rel_subsys.starts_with("bus")
                {
                    bound_dirs.insert(PathBuf::from("/sys").join(rel_subsys));
                    bound_symlinks.insert((subsys_raw, guest_dev.join("subsystem")));
                }
            }
        }
    }

    for dir in bound_dirs {
        cmd.arg("--dir").arg(dir);
    }
    for (host, guest) in bound_files {
        cmd.arg("--ro-bind-try").arg(host).arg(guest);
    }
    for (target, link) in bound_symlinks {
        cmd.arg("--symlink").arg(target).arg(link);
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn build_atl_sandbox_command_with_bins(
    dirs: &XdgDirs,
    package_name: &str,
    apk_path: &Path,
    split_apks: &[PathBuf],
    wayland_security_socket: Option<&Path>,
    wayland_activation_token: Option<&str>,
    pulse_proxy_socket: Option<&Path>,
    portal: Option<&PortalProxySession>,
    permissions: &[String],
    sandbox_resolv_conf: Option<&Path>,
    bwrap_bin: &Path,
    pasta_bin: &Path,
) -> Result<AtlSandboxCommand, String> {
    if !bwrap_bin.is_file() {
        return Err("App sandboxing support is required to run mobile apps.".to_owned());
    }
    let wants_network = manifest_requests_internet(permissions);
    if wants_network && !pasta_bin.is_file() {
        return Err("Network sandboxing support is required to run mobile apps with internet access.".to_owned());
    }
    let host_data_dir = app_data_dir(dirs, package_name);
    fs::create_dir_all(&host_data_dir).map_err(|err| format!("Could not prepare app data storage: {err}"))?;
    let host_files_dir = host_data_dir.join("files");
    fs::create_dir_all(&host_files_dir).map_err(|err| format!("Could not prepare app files storage: {err}"))?;
    let host_art_cache = app_art_cache_dir(dirs, package_name);
    fs::create_dir_all(&host_art_cache).map_err(|err| format!("Could not prepare app cache storage: {err}"))?;
    let seccomp_file = create_keyring_seccomp_filter_file(dirs)?;
    let seccomp_fd_str = seccomp_file.as_raw_fd().to_string();

    let uid = nix::unistd::Uid::current().as_raw();
    let sandbox_runtime = format!("/run/user/{uid}");
    let sandbox_data_root = format!("{SANDBOX_DATA_HOME}/android_translation_layer");
    let sandbox_app_data = format!("{sandbox_data_root}/{package_name}.apk_");
    let sandbox_android_data = format!("/data/data/{package_name}");
    let sandbox_android_user_data = format!("/data/user/0/{package_name}");
    let sandbox_art_cache = format!("{SANDBOX_HOME}/.cache/art");
    let sandbox_base_apk = format!("{SANDBOX_APP_DIR}/{package_name}.apk");

    let mut cmd = if wants_network {
        let mut c = Command::new(pasta_bin);
        c.env_clear().args([
            "--pass-fds",
            "--no-pidns",
            "--config-net",
            "--map-host-loopback",
            "none",
            "--no-map-gw",
            "-t",
            "none",
            "-u",
            "none",
            "-T",
            "none",
            "-U",
            "none",
            "--ns-mac-addr",
            "02:00:00:00:00:01",
            "-I",
            "eth0",
            "--quiet",
        ]);
        if sandbox_resolv_conf.is_some() {
            c.args(["--dns-forward", PASTA_DNS_FORWARD_ADDR]);
        }
        c.arg("--").arg(bwrap_bin);
        c
    } else {
        let mut c = Command::new(bwrap_bin);
        c.env_clear();
        c
    };

    cmd.args([
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/local/bin:/usr/bin:/bin:/system/bin",
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-uts",
        "--unshare-ipc",
        "--seccomp",
        &seccomp_fd_str,
    ]);
    if !wants_network {
        cmd.arg("--unshare-net");
    }
    cmd.args([
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/dev/shm",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/home",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/bin",
        "/sbin",
        "--symlink",
        "/usr/bin",
        "/system/bin",
        "--ro-bind-try",
        "/var/cache/fontconfig",
        "/var/cache/fontconfig",
        "--dev-bind-try",
        "/dev/dri",
        "/dev/dri",
    ]);
    add_scoped_sysfs_binds(&mut cmd, Path::new("/sys"));

    for etc_path in SANDBOX_RO_ETC_PATHS {
        if *etc_path == "/etc/resolv.conf" && sandbox_resolv_conf.is_some() {
            continue;
        }
        cmd.args(["--ro-bind-try", etc_path, etc_path]);
    }
    let scoped_machine_id = load_or_create_app_machine_id_path(dirs, package_name)?;
    cmd.arg("--ro-bind").arg(&scoped_machine_id).arg("/etc/machine-id");
    if let Some(resolv_path) = sandbox_resolv_conf {
        cmd.arg("--ro-bind").arg(resolv_path).arg("/etc/resolv.conf");
    }
    bind_host_timezone(&mut cmd, dirs);
    let device_name = resolve_device_name();
    cmd.args(["--setenv", "NEODESK_DEVICE_NAME", &device_name]);

    // Isolated per-app home, ART dalvik-cache, and persistent app data directory (never exposes
    // host `$HOME` or sibling Android apps). Also expose the same isolated per-app data directory
    // at standard Android `/data/data/<pkg>` and `/data/user/0/<pkg>` paths for NDK/JNI apps
    // (e.g. Termux) that reference their private `/data/data/<pkg>/files` tree directly.
    cmd.args(["--tmpfs", SANDBOX_HOME, "--dir", SANDBOX_CONFIG_HOME, "--dir", &sandbox_art_cache, "--bind"])
        .arg(&host_art_cache)
        .arg(&sandbox_art_cache)
        .args(["--dir", &sandbox_data_root, "--bind"])
        .arg(&host_data_dir)
        .arg(&sandbox_app_data)
        .args(["--dir", "/data/data", "--bind"])
        .arg(&host_data_dir)
        .arg(&sandbox_android_data)
        .args(["--dir", "/data/user/0", "--bind"])
        .arg(&host_data_dir)
        .arg(&sandbox_android_user_data);

    // Expose only NeoDesk's theme config and GTK 4 appearance settings read-only so Android apps
    // follow the user's selected desktop theme and crisp font rendering (never host secrets).
    let neodesk_config = dirs.config_file();
    if neodesk_config.is_file() {
        let sandbox_neodesk_cfg_dir = format!("{SANDBOX_CONFIG_HOME}/neodesk");
        cmd.args(["--dir", &sandbox_neodesk_cfg_dir, "--ro-bind"])
            .arg(&neodesk_config)
            .arg(format!("{sandbox_neodesk_cfg_dir}/config.toml"));
    }
    let gtk4_cfg_dir = dirs.config_home.join("gtk-4.0");
    if gtk4_cfg_dir.is_dir() {
        cmd.args(["--ro-bind"]).arg(&gtk4_cfg_dir).arg(format!("{SANDBOX_CONFIG_HOME}/gtk-4.0"));
    }

    // Expose user Pictures/Music/Videos read-only ONLY when BOTH the app manifest requests it AND
    // the user has explicitly granted that folder in `grants/<pkg>.json` (default: none mounted;
    // individual files are shared on demand through the desktop file chooser portal).
    let declared_media = media_access_from_permissions(permissions);
    let granted_media = load_android_media_grants(dirs, package_name);
    let allow_pictures = declared_media.pictures && granted_media.pictures;
    let allow_music = declared_media.music && granted_media.music;
    let allow_videos = declared_media.videos && granted_media.videos;
    let allow_microphone = declared_media.microphone && granted_media.microphone;
    if allow_microphone {
        cmd.args(["--setenv", "NEODESK_ALLOW_MICROPHONE", "1"]);
    }
    if allow_pictures || allow_music || allow_videos {
        cmd.args(["--dir", SANDBOX_MEDIA_DIR]);
        if allow_pictures {
            let pic_dir = dirs.home.join("Pictures");
            if pic_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&pic_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Pictures"));
            }
        }
        if allow_music {
            let mus_dir = dirs.home.join("Music");
            if mus_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&mus_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Music"));
            }
        }
        if allow_videos {
            let vid_dir = dirs.home.join("Videos");
            if vid_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&vid_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Videos"));
            }
        }
    }

    let host_obb_dir = app_obb_dir(dirs, package_name);
    if host_obb_dir.is_dir() {
        let sandbox_obb_parent = format!("{sandbox_data_root}/obb");
        let sandbox_obb = format!("{sandbox_obb_parent}/{package_name}");
        cmd.args(["--dir", &sandbox_obb_parent, "--ro-bind"]).arg(&host_obb_dir).arg(&sandbox_obb);
    }

    // Bind ONLY this app's base APK and companion split APKs read-only.
    cmd.args(["--dir", SANDBOX_APP_DIR, "--ro-bind"]).arg(apk_path).arg(&sandbox_base_apk);
    let mut sandbox_split_args = Vec::with_capacity(split_apks.len());
    if !split_apks.is_empty() {
        let sandbox_splits_dir = format!("{SANDBOX_APP_DIR}/splits");
        cmd.args(["--dir", &sandbox_splits_dir]);
        for (idx, split) in split_apks.iter().enumerate() {
            let fname = split
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.contains('/') && !n.contains(".."))
                .map_or_else(|| format!("split-{idx}.apk"), str::to_owned);
            let sandbox_split = format!("{sandbox_splits_dir}/{fname}");
            cmd.arg("--ro-bind").arg(split).arg(&sandbox_split);
            sandbox_split_args.push(sandbox_split);
        }
    }

    // Bind ONLY the `wp_security_context_v1` isolated Wayland listener socket, the consent-gated
    // PulseAudio wire-filter proxy socket, Speech Dispatcher, and (when active) the filtered portal
    // D-Bus proxy + namespaced, signer-bound document-portal mount (never the raw host Wayland
    // socket, raw `pipewire-0` or `pulse/native` sockets, raw session D-Bus, another Flatpak's
    // `doc/by-app/<pkg>` directory, or X11).
    cmd.args(["--dir", &sandbox_runtime, "--unsetenv", "PIPEWIRE_REMOTE"]);
    if let Some(wl_sock) = wayland_security_socket {
        cmd.arg("--bind").arg(wl_sock).arg(format!("{sandbox_runtime}/wayland-0"));
        cmd.args(["--setenv", "WAYLAND_DISPLAY", "wayland-0"]);
        if let Some(token) = wayland_activation_token.filter(|t| !t.is_empty()) {
            cmd.args(["--setenv", "XDG_ACTIVATION_TOKEN", token]);
        }
    } else {
        cmd.args(["--unsetenv", "WAYLAND_DISPLAY", "--unsetenv", "XDG_ACTIVATION_TOKEN"]);
    }
    if let Some(pa_sock) = pulse_proxy_socket {
        let sandbox_pulse_dir = format!("{sandbox_runtime}/pulse");
        let sandbox_pulse_sock = format!("{sandbox_pulse_dir}/native");
        cmd.args(["--dir", &sandbox_pulse_dir, "--bind"]).arg(pa_sock).arg(&sandbox_pulse_sock).args([
            "--setenv",
            "PULSE_SERVER",
            &format!("unix:{sandbox_pulse_sock}"),
        ]);
    } else {
        cmd.args(["--unsetenv", "PULSE_SERVER"]);
    }
    if let Some(rt) = dirs.runtime_dir.as_deref() {
        let host_spd = rt.join("speech-dispatcher");
        if fs::symlink_metadata(&host_spd).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            cmd.arg("--ro-bind").arg(&host_spd).arg(format!("{sandbox_runtime}/speech-dispatcher"));
        }
        if let Some(p) = portal {
            let doc_by_app = rt.join("doc/by-app").join(&p.portal_app_id);
            if fs::symlink_metadata(&doc_by_app).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
                cmd.arg("--bind").arg(&doc_by_app).arg(format!("{sandbox_runtime}/doc"));
            }
        }
    }

    if let Some(p) = portal {
        cmd.arg("--info-fd")
            .arg(p.bwrapinfo_file.as_raw_fd().to_string())
            .arg("--ro-bind")
            .arg(&p.info_path)
            .arg("/.flatpak-info")
            .arg("--bind")
            .arg(&p.proxy_sock)
            .arg(format!("{sandbox_runtime}/bus"))
            .args([
                "--setenv",
                "DBUS_SESSION_BUS_ADDRESS",
                &format!("unix:path={sandbox_runtime}/bus"),
                "--setenv",
                "GTK_USE_PORTAL",
                "1",
                "--setenv",
                "GNOTIFICATION_BACKEND",
                "portal",
            ]);
    } else {
        cmd.args(["--unsetenv", "DBUS_SESSION_BUS_ADDRESS"]);
    }

    for var in SANDBOX_PASSTHROUGH_ENV_VARS {
        if let Ok(val) = std::env::var(var)
            && !val.is_empty()
            && !val.contains('\0')
        {
            cmd.args(["--setenv", var, &val]);
        }
    }

    cmd.args([
        "--setenv",
        "HOME",
        SANDBOX_HOME,
        "--setenv",
        "XDG_DATA_HOME",
        SANDBOX_DATA_HOME,
        "--setenv",
        "XDG_CONFIG_HOME",
        SANDBOX_CONFIG_HOME,
        "--setenv",
        "XDG_CACHE_HOME",
        SANDBOX_CACHE_HOME,
        "--setenv",
        "XDG_RUNTIME_DIR",
        &sandbox_runtime,
        "--setenv",
        "GIO_USE_NETWORK_MONITOR",
        "netlink",
        "--setenv",
        "GLYCIN_DISABLE_SANDBOX",
        "1",
        "--unsetenv",
        "DISPLAY",
        "--unsetenv",
        "XAUTHORITY",
        "--unsetenv",
        "SDL_VIDEODRIVER",
        "--unsetenv",
        "SDL_AUDIODRIVER",
        "--",
        ATL_BIN,
        "--gapplication-app-id",
        package_name,
        &sandbox_base_apk,
    ]);
    for split_arg in &sandbox_split_args {
        cmd.arg(split_arg);
    }
    // Inherit stderr in `--launch-android` so terminal invocations and journald capture diagnostics;
    // GUI launches via `launch_android_app()` redirect the supervisor process's stdio to null.
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    attach_keyring_isolation_pre_exec(&mut cmd);
    Ok(AtlSandboxCommand { cmd, _seccomp_file: seccomp_file })
}

fn app_lock_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    let base = dirs.runtime_dir.clone().unwrap_or_else(|| dirs.cache_home.join("neodesk"));
    base.join(format!("neodesk-android-lock-{package_name}.lock"))
}

fn write_lock_owner_pids(lock_file: &mut File, supervisor_pid: u32, child_pid: u32) {
    let _ = lock_file.seek(SeekFrom::Start(0));
    let _ = lock_file.set_len(0);
    let _ = write!(lock_file, "supervisor={supervisor_pid}\nchild={child_pid}\n");
    let _ = lock_file.flush();
}

fn clear_lock_owner_pids(lock_file: &mut File) {
    let _ = lock_file.seek(SeekFrom::Start(0));
    let _ = lock_file.set_len(0);
    let _ = lock_file.flush();
}

fn read_proc_ppid(pid: u32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            return rest.trim().parse::<u32>().ok();
        }
    }
    None
}

fn pid_is_descendant_of(mut cur_pid: u32, ancestor_pid: u32) -> bool {
    if cur_pid == 0 || ancestor_pid == 0 {
        return false;
    }
    if cur_pid == ancestor_pid {
        return true;
    }
    for _ in 0..16 {
        let Some(parent_pid) = read_proc_ppid(cur_pid) else {
            return false;
        };
        if parent_pid == ancestor_pid {
            return true;
        }
        if parent_pid <= 1 || parent_pid == cur_pid {
            return false;
        }
        cur_pid = parent_pid;
    }
    false
}

fn parse_lock_owner_pids_allow_starting(content: &str) -> Option<(u32, Option<u32>)> {
    let mut supervisor = None;
    let mut child = None;
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("supervisor=") {
            supervisor = v.trim().parse::<u32>().ok().filter(|&p| p > 0);
        } else if let Some(v) = line.strip_prefix("child=") {
            child = v.trim().parse::<u32>().ok().filter(|&p| p > 0);
        }
    }
    supervisor.map(|s| (s, child))
}

fn parse_lock_owner_pids(content: &str) -> Option<(u32, u32)> {
    let (supervisor, child) = parse_lock_owner_pids_allow_starting(content)?;
    Some((supervisor, child?))
}

fn process_matches_uid(pid: u32, expected_uid: u32) -> bool {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut fields = rest.split_whitespace();
            let real_uid = fields.next().and_then(|s| s.parse::<u32>().ok());
            let eff_uid = fields.next().and_then(|s| s.parse::<u32>().ok());
            return real_uid == Some(expected_uid) && eff_uid == Some(expected_uid);
        }
    }
    false
}

/// Kernel-authenticated proof that `pid` is owned by our effective UID and currently holds an open
/// file descriptor referencing the exact `(st_dev, st_ino)` inode of the package lock file.
/// Prevents arbitrary-PID signaling even across rapid PID reuse.
fn process_holds_file_inode(pid: u32, expected_dev: u64, expected_ino: u64) -> bool {
    if pid == 0 || !process_matches_uid(pid, geteuid().as_raw()) {
        return false;
    }
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Ok(meta) = fs::metadata(entry.path())
            && meta.dev() == expected_dev
            && meta.ino() == expected_ino
        {
            return true;
        }
    }
    false
}

fn direct_child_pids(parent_pid: u32) -> Vec<u32> {
    if let Ok(children) = fs::read_to_string(format!("/proc/{parent_pid}/task/{parent_pid}/children")) {
        return children.split_whitespace().filter_map(|s| s.parse::<u32>().ok()).filter(|&p| p > 0).collect();
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        if let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok())
            && read_proc_ppid(pid) == Some(parent_pid)
        {
            out.push(pid);
        }
    }
    out
}

fn send_signal_to_verified_pid(pid: u32, signal: Signal) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    if let Ok(raw) = i32::try_from(pid) {
        let _ = kill(Pid::from_raw(raw), signal);
    }
}

/// Signal ONLY processes kernel-authenticated as belonging to the active lock-holding supervisor
/// (verified via open lock-file inode `(dev, ino)` + UID match + `/proc/<pid>/status` `PPid:`
/// ancestry), including direct sandbox grandchildren such as `bwrap` under `pasta`.
fn signal_verified_sandbox_tree(
    supervisor_pid: u32,
    child_pid: Option<u32>,
    lock_dev: u64,
    lock_ino: u64,
    signal: Signal,
    include_supervisor: bool,
) {
    let self_pid = std::process::id();
    let owner_uid = geteuid().as_raw();
    if supervisor_pid == 0
        || supervisor_pid == self_pid
        || !process_holds_file_inode(supervisor_pid, lock_dev, lock_ino)
    {
        return;
    }
    if let Some(cpid) = child_pid
        && cpid != self_pid
        && process_matches_uid(cpid, owner_uid)
        && pid_is_descendant_of(cpid, supervisor_pid)
    {
        for gpid in direct_child_pids(cpid) {
            if gpid != self_pid && process_matches_uid(gpid, owner_uid) && pid_is_descendant_of(gpid, cpid) {
                send_signal_to_verified_pid(gpid, signal);
            }
        }
        send_signal_to_verified_pid(cpid, signal);
    }
    if include_supervisor && process_holds_file_inode(supervisor_pid, lock_dev, lock_ino) {
        send_signal_to_verified_pid(supervisor_pid, signal);
    }
}

fn app_install_lock_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    let base = dirs.runtime_dir.clone().unwrap_or_else(|| dirs.cache_home.join("neodesk"));
    base.join(format!("neodesk-android-install-{package_name}.lock"))
}

fn open_private_lock_file_at(lock_path: &Path) -> Result<File, String> {
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::symlink_metadata(lock_path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err("Refusing to use non-regular application lock file.".to_owned());
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .mode(0o600)
        .open(lock_path)
        .map_err(|err| format!("Could not prepare application lock: {err}"))?;
    let _ = fs::set_permissions(lock_path, fs::Permissions::from_mode(0o600));
    Ok(file)
}

fn open_private_app_lock_file(dirs: &XdgDirs, package_name: &str) -> Result<File, String> {
    open_private_lock_file_at(&app_lock_path(dirs, package_name))
}

/// Serialize concurrent install/update/uninstall mutations for the same `package_name` so two
/// installers can never race on temporary APKs, splits, integrity manifests, or launcher metadata.
fn acquire_package_mutation_lock(dirs: &XdgDirs, package_name: &str) -> Result<Flock<File>, String> {
    let file = open_private_lock_file_at(&app_install_lock_path(dirs, package_name))?;
    Flock::lock(file, FlockArg::LockExclusive)
        .map_err(|(_, err)| format!("Could not lock package storage for update: {err}"))
}

/// Acquire the exclusive package lock before updating, revoking permissions, or uninstalling,
/// terminating and reaping any running kernel-authenticated sandbox/supervisor first so an older
/// or uninstalled app can never keep recording audio, reading media, or accessing the network from
/// its staged copy.
fn stop_and_lock_android_app(dirs: &XdgDirs, package_name: &str) -> Result<Flock<File>, String> {
    const MAX_WAIT: Duration = Duration::from_secs(5);
    const KILL_CHILD_AFTER: Duration = Duration::from_millis(1500);
    const KILL_SUPERVISOR_AFTER: Duration = Duration::from_secs(3);
    const POLL_STEP: Duration = Duration::from_millis(50);

    let mut file = open_private_app_lock_file(dirs, package_name)?;
    let meta = file.metadata().map_err(|err| format!("Could not stat application lock: {err}"))?;
    let (lock_dev, lock_ino) = (meta.dev(), meta.ino());

    let started = Instant::now();
    let mut termed_target: Option<(u32, Option<u32>)> = None;
    let mut killed_child_target: Option<(u32, Option<u32>)> = None;
    let mut killed_supervisor = false;

    loop {
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(guard) => return Ok(guard),
            Err((mut held_file, _)) => {
                let elapsed = started.elapsed();
                if elapsed >= MAX_WAIT {
                    return Err("Could not stop the running application. Please close it and try again.".to_owned());
                }
                let mut content = String::new();
                let _ = held_file.seek(SeekFrom::Start(0));
                let _ = held_file.read_to_string(&mut content);
                if let Some((sup_pid, child_pid)) = parse_lock_owner_pids_allow_starting(&content) {
                    let target = (sup_pid, child_pid);
                    if termed_target != Some(target) {
                        signal_verified_sandbox_tree(
                            sup_pid,
                            child_pid,
                            lock_dev,
                            lock_ino,
                            Signal::SIGTERM,
                            child_pid.is_none(),
                        );
                        termed_target = Some(target);
                    }
                    if elapsed >= KILL_CHILD_AFTER && killed_child_target != Some(target) {
                        signal_verified_sandbox_tree(
                            sup_pid,
                            child_pid,
                            lock_dev,
                            lock_ino,
                            Signal::SIGKILL,
                            child_pid.is_none(),
                        );
                        killed_child_target = Some(target);
                    }
                    if elapsed >= KILL_SUPERVISOR_AFTER && !killed_supervisor {
                        signal_verified_sandbox_tree(sup_pid, child_pid, lock_dev, lock_ino, Signal::SIGKILL, true);
                        killed_supervisor = true;
                    }
                }
                std::thread::sleep(POLL_STEP);
                file = held_file;
            }
        }
    }
}

/// Verify that a trusted `neodesk-compat` supervisor currently holds the exclusive lock for
/// `package_name` and return its `(supervisor_pid, child_pid)` pair strictly when the recorded
/// sandbox child process descends from that live supervisor.
fn read_verified_running_android_pids(dirs: &XdgDirs, package_name: &str) -> Option<(u32, u32)> {
    let lock_path = app_lock_path(dirs, package_name);
    if !fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
        return None;
    }
    let file = OpenOptions::new().read(true).custom_flags(OFlag::O_NOFOLLOW.bits()).open(&lock_path).ok()?;
    let meta = file.metadata().ok()?;
    let (lock_dev, lock_ino) = (meta.dev(), meta.ino());
    // If we can acquire the exclusive flock, NO live supervisor is running this package.
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(unheld) => {
            drop(unheld);
            None
        }
        Err((mut held_file, _)) => {
            let mut content = String::new();
            held_file.read_to_string(&mut content).ok()?;
            let (supervisor_pid, child_pid) = parse_lock_owner_pids(&content)?;
            (process_holds_file_inode(supervisor_pid, lock_dev, lock_ino)
                && pid_is_descendant_of(child_pid, supervisor_pid))
            .then_some((supervisor_pid, child_pid))
        }
    }
}

fn select_authenticated_android_window(windows: &[WireWindow], verified_child_pid: u32) -> Option<&WireWindow> {
    windows.iter().find(|w| w.pid.is_some_and(|wpid| pid_is_descendant_of(wpid, verified_child_pid)))
}

/// Focus an already-running window for `package_name` ONLY after verifying that a trusted
/// supervisor holds `package_name`'s exclusive lock and matching strictly by kernel-authenticated
/// Wayland client PID ancestry (`SO_PEERCRED` -> sandbox child PID), never client-supplied
/// `xdg_toplevel.app_id` / `wm_class` (prevents malicious APKs from spoofing another app's focus).
fn try_focus_running_android_window(dirs: &XdgDirs, package_name: &str) -> bool {
    let Some((_, child_pid)) = read_verified_running_android_pids(dirs, package_name) else {
        return false;
    };
    let Some(comp) = NeoDeskComp::from_env() else {
        return false;
    };
    let Ok(windows) = comp.wire_windows() else {
        return false;
    };
    let Some(wire_win) = select_authenticated_android_window(&windows, child_pid) else {
        return false;
    };
    let win = neodesk_core::compositor::Window::from(wire_win.clone());
    let _ = comp.restore_window(&win);
    comp.focus_window(&win).is_ok()
}

fn resolve_display_name(dirs: &XdgDirs, package_name: &str) -> String {
    let desktop = app_desktop_path(dirs, package_name);
    if let Ok(content) = fs::read_to_string(&desktop) {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("Name=")
                && !val.trim().is_empty()
            {
                return val.trim().to_owned();
            }
        }
    }
    package_name.rsplit('.').next().map_or_else(|| "Application".to_owned(), str::to_owned)
}

fn legacy_waydroid_apps_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("waydroid/data/app")
}

fn legacy_waydroid_obb_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("waydroid/data/media/0/Android/obb").join(package_name)
}

fn legacy_waydroid_private_data_dirs(dirs: &XdgDirs, package_name: &str) -> [PathBuf; 2] {
    [
        dirs.data_home.join("waydroid/data/data").join(package_name),
        dirs.data_home.join("waydroid/data/user/0").join(package_name),
    ]
}

fn legacy_waydroid_external_files_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("waydroid/data/media/0/Android/data").join(package_name).join("files")
}

const MAX_MIGRATION_DATA_DEPTH: usize = 32;
const MAX_MIGRATION_DATA_FILES: usize = 50_000;
const MAX_MIGRATION_DATA_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const SKIP_LEGACY_EPHEMERAL_DIRS: &[&str] = &["cache", "code_cache", "lib"];

struct DataMigrationBudget {
    remaining_files: usize,
    remaining_bytes: u64,
}

/// Verify that `target` and every component under `anchor` is a real (non-symlink) directory.
/// Propagates non-`NotFound` metadata errors (such as `PermissionDenied` on an unreadable legacy
/// Android UID directory) so pending data migrations are never silently skipped.
fn check_real_dir_under(anchor: &Path, target: &Path) -> Result<bool, String> {
    let Ok(rel) = target.strip_prefix(anchor) else {
        return Ok(false);
    };
    let mut cur = anchor.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(err)
                if err.kind() == std::io::ErrorKind::NotFound
                    || err.raw_os_error() == Some(nix::errno::Errno::ENOTDIR as i32) =>
            {
                return Ok(false);
            }
            Err(err) => {
                return Err(format!("Could not inspect legacy application data directory: {err}"));
            }
        }
    }
    Ok(true)
}

struct ScopedTempFileGuard(PathBuf);

impl Drop for ScopedTempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Dedicated NeoDesk-owned temporary staging directory for atomic legacy data-file copies.
/// Lives on the same filesystem as `app_data_dir()` and `app_obb_dir()`, completely separate from
/// application data trees so cleanup never touches any application-owned filename.
fn migration_file_stage_dir(dirs: &XdgDirs) -> PathBuf {
    installed_apks_dir(dirs).join(".data-migrate-tmp")
}

fn allocate_migration_file_stage_dir(dirs: &XdgDirs) -> Result<ScopedDirGuard, String> {
    static MIGRATE_STAGE_DIR_SEQ: AtomicU64 = AtomicU64::new(1);
    let root = migration_file_stage_dir(dirs);
    fs::create_dir_all(&root).map_err(|err| format!("Could not prepare data migration staging folder: {err}"))?;
    let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
    for _ in 0..32 {
        let seq = MIGRATE_STAGE_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = root.join(format!("run-{}-{seq}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(ScopedDirGuard(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Could not prepare data migration staging folder: {err}")),
        }
    }
    Err("Could not allocate data migration staging folder.".to_owned())
}

fn copy_user_data_file_nofollow(
    src_path: &Path,
    dst_path: &Path,
    stage_dir: &Path,
    budget: &mut DataMigrationBudget,
) -> Result<(), String> {
    static MIGRATE_TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

    if budget.remaining_files == 0 {
        return Err("Legacy application data exceeds maximum migrated file count.".to_owned());
    }
    // Never clobber existing data (or follow symlinks) already present at the destination.
    match fs::symlink_metadata(dst_path) {
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("Could not inspect migrated application data path: {err}")),
    }

    let src = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
        .open(src_path)
    {
        Ok(f) => f,
        Err(err) if err.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32) => return Ok(()),
        Err(err) => return Err(format!("Could not read legacy application data file: {err}")),
    };
    let meta = src.metadata().map_err(|err| format!("Could not inspect legacy application data file: {err}"))?;
    if !meta.is_file() {
        return Ok(());
    }
    if meta.len() > budget.remaining_bytes {
        return Err("Legacy application data exceeds maximum migrated size.".to_owned());
    }
    let dst_mode = if (meta.permissions().mode() & 0o100) != 0 { 0o700 } else { 0o600 };

    // Stage inside NeoDesk's dedicated same-filesystem staging directory, then publish atomically
    // without clobbering via `renameat2(RENAME_NOREPLACE)` (or `hard_link` fallback) so an
    // interrupted transfer never leaves a truncated file at `dst_path` and concurrent writers are
    // never overwritten.
    let mut tmp_pair = None;
    for _ in 0..32 {
        let seq = MIGRATE_TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = stage_dir.join(format!("file-{}-{seq}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(dst_mode)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC).bits())
            .open(&candidate)
        {
            Ok(f) => {
                tmp_pair = Some((candidate, f));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Could not write migrated application data file: {err}")),
        }
    }
    let (tmp_path, mut dst) =
        tmp_pair.ok_or_else(|| "Could not allocate temporary file for migrated application data.".to_owned())?;
    let _tmp_guard = ScopedTempFileGuard(tmp_path.clone());

    let max_read = budget.remaining_bytes.saturating_add(1);
    let copied = std::io::copy(&mut src.take(max_read), &mut dst)
        .map_err(|err| format!("Could not copy legacy application data file: {err}"))?;
    if copied > budget.remaining_bytes {
        return Err("Legacy application data exceeds maximum migrated size.".to_owned());
    }
    dst.flush().map_err(|err| format!("Could not flush migrated application data file: {err}"))?;
    let _ = dst.sync_data();
    dst.set_permissions(fs::Permissions::from_mode(dst_mode))
        .map_err(|err| format!("Could not set permissions on migrated application data file: {err}"))?;
    drop(dst);

    match renameat2(AT_FDCWD, &tmp_path, AT_FDCWD, dst_path, RenameFlags::RENAME_NOREPLACE) {
        Ok(()) => {}
        Err(nix::errno::Errno::EEXIST) => return Ok(()),
        Err(nix::errno::Errno::EINVAL | nix::errno::Errno::ENOSYS | nix::errno::Errno::EOPNOTSUPP) => {
            // Fallback strictly to atomic non-clobbering `hard_link`; never fall back to an
            // overwriting `rename(2)`.
            match fs::hard_link(&tmp_path, dst_path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
                Err(err) => {
                    return Err(format!("Could not atomically publish migrated application data file: {err}"));
                }
            }
        }
        Err(err) => return Err(format!("Could not atomically publish migrated application data file: {err}")),
    }

    budget.remaining_files -= 1;
    budget.remaining_bytes -= copied;
    Ok(())
}

fn copy_user_data_tree_nofollow(
    src_dir: &Path,
    dst_dir: &Path,
    stage_dir: &Path,
    depth: usize,
    skip_top_names: &[&str],
    budget: &mut DataMigrationBudget,
) -> Result<(), String> {
    if depth > MAX_MIGRATION_DATA_DEPTH {
        return Err("Legacy application data exceeds maximum directory depth.".to_owned());
    }
    let entries =
        fs::read_dir(src_dir).map_err(|err| format!("Could not read legacy application data directory: {err}"))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("Could not read legacy application data entry: {err}"))?;
        paths.push(entry.path());
    }
    paths.sort();

    for src_path in paths {
        let Some(fname) = src_path.file_name() else {
            continue;
        };
        if depth == 0 && fname.to_str().is_some_and(|n| skip_top_names.contains(&n)) {
            continue;
        }
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|err| format!("Could not inspect legacy application data entry: {err}"))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let dst_path = dst_dir.join(fname);
        if meta.is_dir() {
            match fs::symlink_metadata(&dst_path) {
                Ok(dm) if dm.file_type().is_symlink() || !dm.is_dir() => continue,
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    DirBuilder::new()
                        .mode(0o700)
                        .create(&dst_path)
                        .map_err(|err| format!("Could not create migrated data folder: {err}"))?;
                }
                Err(err) => return Err(format!("Could not inspect migrated data folder: {err}")),
            }
            copy_user_data_tree_nofollow(&src_path, &dst_path, stage_dir, depth + 1, &[], budget)?;
        } else if meta.is_file() {
            copy_user_data_file_nofollow(&src_path, &dst_path, stage_dir, budget)?;
        }
    }
    Ok(())
}

fn migrate_legacy_waydroid_obbs(dirs: &XdgDirs, package_name: &str, stage_dir: &Path) -> Result<(), String> {
    let legacy_obb = legacy_waydroid_obb_dir(dirs, package_name);
    if !check_real_dir_under(&dirs.data_home, &legacy_obb)? {
        return Ok(());
    }
    let entries =
        fs::read_dir(&legacy_obb).map_err(|err| format!("Could not read legacy expansion files directory: {err}"))?;
    let mut obbs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("Could not read legacy expansion file entry: {err}"))?;
        let p = entry.path();
        let meta =
            fs::symlink_metadata(&p).map_err(|err| format!("Could not inspect legacy expansion file entry: {err}"))?;
        if !meta.file_type().is_symlink()
            && meta.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("obb"))
        {
            obbs.push(p);
        }
    }
    if obbs.is_empty() {
        return Ok(());
    }
    obbs.sort();
    let obb_dest = app_obb_dir(dirs, package_name);
    fs::create_dir_all(&obb_dest).map_err(|err| format!("Could not prepare migrated expansion folder: {err}"))?;
    let _ = fs::set_permissions(&obb_dest, fs::Permissions::from_mode(0o700));
    let mut obb_budget = DataMigrationBudget { remaining_files: 64, remaining_bytes: 8 * 1024 * 1024 * 1024 };
    for obb in obbs {
        if let Some(fname) = obb.file_name() {
            copy_user_data_file_nofollow(&obb, &obb_dest.join(fname), stage_dir, &mut obb_budget)?;
        }
    }
    Ok(())
}

/// Create `target` under `anchor` with mode `0o700` component-by-component, refusing to traverse
/// through any existing symlink or non-directory component.
fn ensure_real_dir_under(anchor: &Path, target: &Path) -> Result<bool, String> {
    let Ok(rel) = target.strip_prefix(anchor) else {
        return Ok(false);
    };
    let mut cur = anchor.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return Ok(false),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                DirBuilder::new()
                    .mode(0o700)
                    .create(&cur)
                    .map_err(|e| format!("Could not prepare migrated app files folder: {e}"))?;
            }
            Err(err) => return Err(format!("Could not inspect migrated app files folder: {err}")),
        }
    }
    Ok(true)
}

/// Destination inside `app_data_dir(dirs, package_name)` matching ATL `Context.getExternalFilesDir(null)`
/// (`<app_data_dir>/Android/data/<pkg>/files`), kept separate from private `<app_data_dir>/files`.
fn app_external_files_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    app_data_dir(dirs, package_name).join("Android/data").join(package_name).join("files")
}

/// Migrate a package's private app data (`files`, `databases`, `shared_prefs`, `no_backup`,
/// `app_*`), scoped external files (`Android/data/<pkg>/files`), and OBB expansion files from a
/// legacy Waydroid tree into ATL storage without following symlinks or overwriting existing data (`#182`).
fn migrate_legacy_waydroid_app_data(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    let stage_guard = allocate_migration_file_stage_dir(dirs)?;
    let stage_dir = &stage_guard.0;
    migrate_legacy_waydroid_obbs(dirs, package_name, stage_dir)?;
    let private_roots = legacy_waydroid_private_data_dirs(dirs, package_name);
    let external_files = legacy_waydroid_external_files_dir(dirs, package_name);
    let mut existing_private = Vec::new();
    for src_root in &private_roots {
        if check_real_dir_under(&dirs.data_home, src_root)? {
            existing_private.push(src_root);
        }
    }
    let has_external = check_real_dir_under(&dirs.data_home, &external_files)?;
    if existing_private.is_empty() && !has_external {
        return Ok(());
    }

    let dest_root = app_data_dir(dirs, package_name);
    fs::create_dir_all(&dest_root).map_err(|err| format!("Could not prepare migrated app data folder: {err}"))?;
    let _ = fs::set_permissions(&dest_root, fs::Permissions::from_mode(0o700));

    let mut budget =
        DataMigrationBudget { remaining_files: MAX_MIGRATION_DATA_FILES, remaining_bytes: MAX_MIGRATION_DATA_BYTES };
    for src_root in existing_private {
        copy_user_data_tree_nofollow(src_root, &dest_root, stage_dir, 0, SKIP_LEGACY_EPHEMERAL_DIRS, &mut budget)?;
    }
    if has_external {
        let dest_files = app_external_files_dir(dirs, package_name);
        if ensure_real_dir_under(&dest_root, &dest_files)? {
            copy_user_data_tree_nofollow(&external_files, &dest_files, stage_dir, 0, &[], &mut budget)?;
        }
    }
    Ok(())
}

fn collect_direct_regular_apks(dir: &Path) -> Vec<PathBuf> {
    let mut apks = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return apks;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"))
        {
            apks.push(p);
        }
    }
    apks.sort();
    apks
}

fn infer_legacy_package_name_from_path(app_dir: &Path, raw_apks: &[PathBuf]) -> Option<String> {
    if let Some(dir_name) = app_dir.file_name().and_then(|n| n.to_str()) {
        if let Some((candidate_pkg, _)) = dir_name.split_once('-')
            && is_valid_package_name(candidate_pkg)
        {
            return Some(candidate_pkg.to_owned());
        }
        if is_valid_package_name(dir_name) {
            return Some(dir_name.to_owned());
        }
    }
    if raw_apks.len() == 1
        && let Some(stem) = raw_apks[0].file_stem().and_then(|s| s.to_str())
        && is_valid_package_name(stem)
    {
        return Some(stem.to_owned());
    }
    None
}

/// Migrate a single legacy Waydroid app directory (`base.apk` + companion split APKs + optional OBBs)
/// into the verified ATL store (`_installed_apks_`, signer pin, SHA-256 integrity manifest, icon,
/// and native `.desktop` launcher). Returns `Ok(true)` if the legacy directory is safe to remove
/// (newly migrated or already installed in `_installed_apks_`), or `Err((pkg, msg))` identifying
/// the package whose migration failed so launches of that package can be blocked until transfer succeeds.
#[allow(clippy::too_many_lines)]
fn migrate_one_legacy_waydroid_app_dir(
    dirs: &XdgDirs,
    app_dir: &Path,
    raw_apks: &[PathBuf],
) -> Result<bool, (Option<String>, String)> {
    static MIGRATE_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let guessed_pkg = infer_legacy_package_name_from_path(app_dir, raw_apks);
    let Some(base_src) = pick_base_apk(raw_apks, "") else {
        return Ok(false);
    };
    let store_dir = installed_apks_dir(dirs);
    fs::create_dir_all(&store_dir)
        .map_err(|err| (guessed_pkg.clone(), format!("Could not prepare app storage: {err}")))?;
    let _ = fs::set_permissions(&store_dir, fs::Permissions::from_mode(0o700));

    let mut stage_dir = None;
    for _ in 0..32 {
        let seq = MIGRATE_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = store_dir.join(format!(".migrate-{}-{seq}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => {
                stage_dir = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err((guessed_pkg.clone(), format!("Could not prepare migration staging folder: {err}")));
            }
        }
    }
    let stage_dir =
        stage_dir.ok_or_else(|| (guessed_pkg.clone(), "Could not allocate migration staging folder.".to_owned()))?;
    let _stage_guard = ScopedDirGuard(stage_dir.clone());

    let staged_base = stage_dir.join("base.apk");
    copy_regular_file_bounded(&base_src, &staged_base).map_err(|err| (guessed_pkg.clone(), err))?;

    let mut info = inspect_package(&staged_base).map_err(|err| (guessed_pkg.clone(), err))?;
    if info.package_name.starts_with("local.neodesk.") {
        // Legacy Waydroid folder names follow `<pkg>-<hash>` (or `base.apk` without AXML):
        // derive the real package ID from the directory name if AXML lacked one.
        if let Some(dir_name) = app_dir.file_name().and_then(|n| n.to_str())
            && let Some((candidate_pkg, _)) = dir_name.split_once('-')
            && is_valid_package_name(candidate_pkg)
        {
            candidate_pkg.clone_into(&mut info.package_name);
        }
    }
    if !is_valid_package_name(&info.package_name) {
        return Err((guessed_pkg, format!("Invalid legacy package identifier '{}'.", info.package_name)));
    }
    let pkg_tag = Some(info.package_name.clone());
    let fail = |msg: String| (pkg_tag.clone(), msg);

    // Serialize legacy migration with any concurrent install/uninstall for the same package.
    let _mutation_lock = acquire_package_mutation_lock(dirs, &info.package_name).map_err(fail)?;

    // Never overwrite a package that has already been installed/migrated in `_installed_apks_`.
    // If the legacy APK matches the installed signer, finish/retry any remaining legacy data
    // migration and launcher registration, propagating errors so the legacy directory is kept
    // retryable until transfer genuinely completes (`#182`).
    let dest_apk = installed_apk_path(dirs, &info.package_name);
    if dest_apk.is_file() {
        if verify_install_or_update_signers(dirs, &info, &staged_base, &[]).is_err() {
            return Ok(false);
        }
        migrate_legacy_waydroid_app_data(dirs, &info.package_name).map_err(fail)?;
        if load_portal_install_generation(dirs, &info.package_name).is_none() {
            let fresh_gen = generate_portal_install_generation().map_err(fail)?;
            save_portal_install_generation(dirs, &info.package_name, &fresh_gen).map_err(fail)?;
        }
        if load_app_machine_id(dirs, &info.package_name).is_none() {
            let fresh_mid = generate_random_hex_id().map_err(fail)?;
            save_app_machine_id(dirs, &info.package_name, &fresh_mid).map_err(fail)?;
        }
        if !app_desktop_path(dirs, &info.package_name).is_file() {
            let icon_dest = app_icon_path(dirs, &info.package_name);
            let icon_opt = write_normalized_icon(&dest_apk, &icon_dest);
            let launchers_dir = dirs.data_home.join("applications");
            fs::create_dir_all(&launchers_dir)
                .map_err(|err| fail(format!("Could not prepare launcher folder: {err}")))?;
            let startup_wm_class = resolve_android_portal_app_id(dirs, &info.package_name, &dest_apk)
                .unwrap_or_else(|_| info.package_name.clone());
            let desktop_text = render_native_desktop_entry_with_wm_class(
                &info.app_name,
                &info.package_name,
                &startup_wm_class,
                icon_opt.as_deref(),
            );
            fs::write(app_desktop_path(dirs, &info.package_name), desktop_text)
                .map_err(|err| fail(format!("Could not update migrated app launcher: {err}")))?;
        }
        return Ok(true);
    }

    let mut staged_splits = Vec::new();
    for (idx, split_src) in raw_apks.iter().filter(|p| *p != &base_src).enumerate() {
        let fname = split_src
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.contains('/') && !n.contains(".."))
            .map_or_else(|| format!("split-{idx}.apk"), str::to_owned);
        let dst = stage_dir.join(&fname);
        copy_regular_file_bounded(split_src, &dst).map_err(fail)?;
        staged_splits.push(dst);
    }

    let split_refs: Vec<&PathBuf> = staged_splits.iter().collect();
    let verified_sig = verify_install_or_update_signers(dirs, &info, &staged_base, &split_refs).map_err(fail)?;

    let splits_dir = installed_splits_dir(dirs, &info.package_name);
    let seq = MIGRATE_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_splits =
        installed_apks_dir(dirs).join(format!(".{}.splits.tmp.{}-{seq}", info.package_name, std::process::id()));
    remove_readonly_dir_all(&tmp_splits);
    let _tmp_splits_guard = ScopedDirGuard(tmp_splits.clone());
    if !staged_splits.is_empty() {
        DirBuilder::new()
            .mode(0o700)
            .create(&tmp_splits)
            .map_err(|err| fail(format!("Could not prepare split application folder: {err}")))?;
        for split in &staged_splits {
            if let Some(fname) = split.file_name() {
                fs::copy(split, tmp_splits.join(fname))
                    .map_err(|err| fail(format!("Could not install companion split: {err}")))?;
            }
        }
    }

    let tmp_apk = installed_apks_dir(dirs).join(format!(".{}.apk.tmp.{}-{seq}", info.package_name, std::process::id()));
    remove_readonly_file(&tmp_apk);
    fs::copy(&staged_base, &tmp_apk).map_err(|err| fail(format!("Could not copy migrated base APK: {err}")))?;
    remove_readonly_file(&dest_apk);
    fs::rename(&tmp_apk, &dest_apk).map_err(|err| {
        let _ = fs::remove_file(&tmp_apk);
        fail(format!("Could not finalize migrated base APK: {err}"))
    })?;

    remove_readonly_dir_all(&splits_dir);
    if tmp_splits.is_dir() {
        fs::rename(&tmp_splits, &splits_dir)
            .map_err(|err| fail(format!("Could not finalize migrated split folder: {err}")))?;
    }

    // Pin integrity, signer, generation, and scoped machine-id before migrating app data so that
    // if data migration fails mid-way (e.g. disk full), a subsequent retry passes signer verification
    // and resumes copying missing files cleanly while retaining the legacy source directory.
    let installed_splits = installed_split_apk_paths(dirs, &info.package_name);
    let integrity = compute_installed_integrity(&dest_apk, &installed_splits).map_err(fail)?;
    save_installed_integrity(dirs, &info.package_name, &integrity).map_err(fail)?;
    set_readonly_file(&dest_apk);
    for split in &installed_splits {
        set_readonly_file(split);
    }
    if let Some(ref sig) = verified_sig {
        save_pinned_signer(dirs, &info.package_name, sig).map_err(fail)?;
    }
    if load_portal_install_generation(dirs, &info.package_name).is_none() {
        let fresh_gen = generate_portal_install_generation().map_err(fail)?;
        save_portal_install_generation(dirs, &info.package_name, &fresh_gen).map_err(fail)?;
    }
    if load_app_machine_id(dirs, &info.package_name).is_none() {
        let fresh_mid = generate_random_hex_id().map_err(fail)?;
        save_app_machine_id(dirs, &info.package_name, &fresh_mid).map_err(fail)?;
    }

    // Preserve private app data (`files`, `databases`, `shared_prefs`, `no_backup`, `app_*`),
    // separate scoped external files (`Android/data/<pkg>/files`), and OBB expansion files (`#182`).
    migrate_legacy_waydroid_app_data(dirs, &info.package_name).map_err(fail)?;

    let icon_dest = app_icon_path(dirs, &info.package_name);
    let icon_opt = write_normalized_icon(&dest_apk, &icon_dest);
    let launchers_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&launchers_dir).map_err(|err| fail(format!("Could not prepare launcher folder: {err}")))?;
    let desktop_path = app_desktop_path(dirs, &info.package_name);
    let display_name = if info.app_name.trim().is_empty() || info.app_name == info.package_name {
        let existing_name = resolve_display_name(dirs, &info.package_name);
        if existing_name.is_empty() { info.app_name.clone() } else { existing_name }
    } else {
        info.app_name.clone()
    };
    let startup_wm_class = resolve_android_portal_app_id(dirs, &info.package_name, &dest_apk)
        .unwrap_or_else(|_| info.package_name.clone());
    let desktop_text = render_native_desktop_entry_with_wm_class(
        &display_name,
        &info.package_name,
        &startup_wm_class,
        icon_opt.as_deref(),
    );
    fs::write(&desktop_path, desktop_text)
        .map_err(|err| fail(format!("Could not update migrated app launcher: {err}")))?;
    Ok(true)
}

/// Run legacy Waydroid app & data migration and return a map of `package_name -> error` for any
/// package whose migration did not complete, without aborting migration of unrelated packages.
fn migrate_legacy_waydroid_apps_with_failures(dirs: &XdgDirs) -> HashMap<String, String> {
    let mut failures = HashMap::new();
    let legacy_root = legacy_waydroid_apps_dir(dirs);
    if !fs::symlink_metadata(&legacy_root).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return failures;
    }
    let lock_base = dirs.runtime_dir.clone().unwrap_or_else(|| dirs.cache_home.join("neodesk"));
    let _ = fs::create_dir_all(&lock_base);
    let lock_path = lock_base.join("neodesk-android-migrate.lock");
    let Ok(lock_file) = File::options().create(true).write(true).truncate(false).open(&lock_path) else {
        return failures;
    };
    let Ok(_lock_guard) = Flock::lock(lock_file, FlockArg::LockExclusive) else {
        return failures;
    };
    if !fs::symlink_metadata(&legacy_root).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return failures;
    }

    // Under the exclusive migration lock, prune any abandoned staging dirs from a previously
    // interrupted migration inside NeoDesk's own staging namespace (never touching app data dirs).
    remove_readonly_dir_all(&migration_file_stage_dir(dirs));
    scrub_legacy_android_desktop_leaks(dirs);
    let mut migrated_any = false;

    let Ok(top_entries) = fs::read_dir(&legacy_root) else {
        return failures;
    };
    let mut top_paths: Vec<PathBuf> = top_entries.flatten().map(|e| e.path()).collect();
    top_paths.sort();

    for top_path in top_paths {
        let Ok(meta) = fs::symlink_metadata(&top_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() && top_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk")) {
            match migrate_one_legacy_waydroid_app_dir(dirs, &legacy_root, std::slice::from_ref(&top_path)) {
                Ok(true) => {
                    remove_readonly_file(&top_path);
                    migrated_any = true;
                }
                Err((Some(pkg), err)) => {
                    failures.insert(pkg, err);
                }
                Ok(false) | Err((None, _)) => {}
            }
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        // Android 10 layout: `waydroid/data/app/<pkg>-<hash>/base.apk` (+ splits).
        let direct_apks = collect_direct_regular_apks(&top_path);
        if !direct_apks.is_empty() {
            match migrate_one_legacy_waydroid_app_dir(dirs, &top_path, &direct_apks) {
                Ok(true) => {
                    remove_readonly_dir_all(&top_path);
                    migrated_any = true;
                }
                Err((Some(pkg), err)) => {
                    failures.insert(pkg, err);
                }
                Ok(false) | Err((None, _)) => {}
            }
            continue;
        }
        // Android 11+ layout: `waydroid/data/app/~~<rand>/<pkg>-<hash>/base.apk` (+ splits).
        let Ok(sub_entries) = fs::read_dir(&top_path) else {
            continue;
        };
        let mut sub_paths: Vec<PathBuf> = sub_entries.flatten().map(|e| e.path()).collect();
        sub_paths.sort();
        for sub_path in sub_paths {
            let Ok(sub_meta) = fs::symlink_metadata(&sub_path) else {
                continue;
            };
            if sub_meta.file_type().is_symlink() || !sub_meta.is_dir() {
                continue;
            }
            let sub_apks = collect_direct_regular_apks(&sub_path);
            if !sub_apks.is_empty() {
                match migrate_one_legacy_waydroid_app_dir(dirs, &sub_path, &sub_apks) {
                    Ok(true) => {
                        remove_readonly_dir_all(&sub_path);
                        migrated_any = true;
                    }
                    Err((Some(pkg), err)) => {
                        failures.insert(pkg, err);
                    }
                    Ok(false) | Err((None, _)) => {}
                }
            }
        }
        // Remove empty `~~<rand>` wrapper directory once all contained packages are migrated.
        if fs::read_dir(&top_path).is_ok_and(|mut it| it.next().is_none()) {
            let _ = fs::remove_dir(&top_path);
        }
    }

    if fs::read_dir(&legacy_root).is_ok_and(|mut it| it.next().is_none()) {
        let _ = fs::remove_dir(&legacy_root);
    }
    remove_readonly_dir_all(&migration_file_stage_dir(dirs));
    if migrated_any {
        refresh_desktop_database(&dirs.data_home.join("applications"));
    }
    failures
}

/// Migrate user-installed APKs and companion split APKs from a pre-0.2.12 Waydroid data tree
/// (`$XDG_DATA_HOME/waydroid/data/app`, supporting both Android 10 `<pkg>-<hash>/base.apk` and
/// Android 11+ `~~<rand>/<pkg>-<hash>/base.apk` layouts) into ATL's verified `_installed_apks_`
/// store before listing or launching installed apps (`#182`, `packaging/arch/neodesk.install`).
///
/// Fast O(1) no-op when no legacy Waydroid app directory exists; never follows symlinks.
pub fn migrate_legacy_waydroid_apps(dirs: &XdgDirs) {
    let _ = migrate_legacy_waydroid_apps_with_failures(dirs);
}

/// Ensure any pending legacy app-data migration for `package_name` has succeeded before launching
/// it, preventing a launch against incomplete storage from creating fresh default files that would
/// block future migration retries while never blocking unrelated installed packages.
fn ensure_package_legacy_migration_complete(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    let failures = migrate_legacy_waydroid_apps_with_failures(dirs);
    if let Some(err) = failures.get(package_name) {
        let app_name = resolve_display_name(dirs, package_name);
        return Err(sanitize_runtime_error(&format!(
            "Could not finish transferring existing data for {app_name}: {err}"
        )));
    }
    Ok(())
}

/// Launch an installed Android app in a detached supervised process (`neodesk-compat --launch-android`).
///
/// # Errors
/// Returns a clean user-facing error if the package ID is invalid, not installed, or cannot spawn.
pub fn launch_android_app(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    check_android_web_filter_allowed()?;
    if !is_valid_package_name(package_name) {
        return Err("Invalid application identifier.".to_owned());
    }
    ensure_package_legacy_migration_complete(dirs, package_name)?;
    ensure_android_runtime_available(&|_| {})?;
    if !installed_apk_path(dirs, package_name).is_file() {
        let app_name = resolve_display_name(dirs, package_name);
        return Err(format!("{app_name} is not installed."));
    }
    if try_focus_running_android_window(dirs, package_name) {
        return Ok(());
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/neodesk-compat"));
    let _child = Command::new(exe)
        .args(["--launch-android", package_name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| sanitize_runtime_error(&format!("Could not start application: {err}")))?;
    Ok(())
}

/// Run an installed Android app inside its isolated Flatpak-grade portal sandbox, keeping a
/// single-instance exclusive lock, cleaning up proxy state on exit, and notifying the user cleanly
/// if the app closes unexpectedly (`#182`, Rule R8).
///
/// # Errors
/// Returns a clean user-facing error if validation or launch fails.
pub fn launch_android_app_supervised(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    check_android_web_filter_allowed()?;
    if !is_valid_package_name(package_name) {
        return Err("Invalid application identifier.".to_owned());
    }
    ensure_package_legacy_migration_complete(dirs, package_name)?;
    ensure_android_runtime_available(&|_| {})?;
    let apk_path = installed_apk_path(dirs, package_name);
    if !apk_path.is_file() {
        let app_name = resolve_display_name(dirs, package_name);
        return Err(format!("{app_name} is not installed."));
    }

    // Single-instance guard: never run two processes concurrently against the same writable data dir.
    let lock_file = open_private_app_lock_file(dirs, package_name)?;
    let Ok(mut lock_guard) = Flock::lock(lock_file, FlockArg::LockExclusiveNonblock) else {
        let _ = try_focus_running_android_window(dirs, package_name);
        return Ok(());
    };
    // Publish our verified supervisor PID immediately (before staging/proxies start) and re-verify
    // the APK still exists so a concurrent uninstall stops us cleanly and cannot race past launch.
    write_lock_owner_pids(&mut lock_guard, std::process::id(), 0);
    if !apk_path.is_file() {
        clear_lock_owner_pids(&mut lock_guard);
        let app_name = resolve_display_name(dirs, package_name);
        return Err(format!("{app_name} is not installed."));
    }

    let split_apks = installed_split_apk_paths(dirs, package_name);
    let verified = stage_and_verify_installed_package_for_launch(dirs, package_name, &apk_path, &split_apks)?;
    let portal_app_id = &verified.portal_app_id;
    let seq = INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let instance_id = format!("neodesk-android-{}-{seq}", std::process::id());
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let wayland_sec = match wayland_display.as_deref().filter(|s| !s.is_empty()) {
        Some(wd) => Some(start_wayland_security_context(dirs, wd, portal_app_id, &instance_id)?),
        None => None,
    };
    let allow_microphone = media_access_from_permissions(&verified.permissions).microphone
        && load_android_media_grants(dirs, package_name).microphone;
    let pulse_proxy = crate::pulse_proxy::start_pulse_audio_proxy(dirs, &instance_id, allow_microphone);
    let allow_network = manifest_requests_internet(&verified.permissions);
    let mut portal = start_portal_proxy(dirs, portal_app_id, &instance_id, allow_network);
    if let Some(ref p) = portal {
        let _ = clear_cloexec(&p.bwrapinfo_file);
        let _ = clear_cloexec(&p.app_sync);
    }

    let sandbox_resolv_conf = if manifest_requests_internet(&verified.permissions) {
        fs::read_to_string("/etc/resolv.conf")
            .ok()
            .and_then(|txt| prepare_pasta_resolv_conf(&verified.stage_guard.0, &txt).ok().flatten())
    } else {
        None
    };

    let mut sandbox = build_atl_sandbox_command(
        dirs,
        package_name,
        &verified.staged_base_apk,
        &verified.staged_splits,
        wayland_sec.as_ref().map(|s| s.socket_path.as_path()),
        wayland_sec.as_ref().and_then(|s| s.activation_token.as_deref()),
        pulse_proxy.as_ref().map(crate::pulse_proxy::PulseAudioProxySession::socket_path),
        portal.as_ref(),
        &verified.permissions,
        sandbox_resolv_conf.as_deref(),
    )?;
    let mut child =
        sandbox.cmd.spawn().map_err(|err| sanitize_runtime_error(&format!("Could not start application: {err}")))?;
    drop(sandbox);
    write_lock_owner_pids(&mut lock_guard, std::process::id(), child.id());
    // Drop parent copies of the inherited portal fds so `xdg-dbus-proxy` exits the instant `bwrap`
    // exits, while keeping `wayland_sec` and `pulse_proxy` alive until `child.wait()` completes.
    let proxy_cleanup = portal.take().map(|p| (p.proxy_child, p.flatpak_dir));
    let status = child.wait();
    clear_lock_owner_pids(&mut lock_guard);
    drop(pulse_proxy);
    drop(wayland_sec);
    if let Some((mut proxy_child, flatpak_dir)) = proxy_cleanup {
        let _ = proxy_child.wait();
        let _ = fs::remove_dir_all(&flatpak_dir);
    }
    if let Ok(st) = status {
        let killed_by_stop = matches!(st.signal(), Some(libc_sig) if libc_sig == 15 || libc_sig == 9 || libc_sig == 2);
        if !st.success() && !killed_by_stop {
            let app_name = resolve_display_name(dirs, package_name);
            let msg = format!("{app_name} closed unexpectedly.");
            if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
                send_desktop_notification(&app_name, &msg);
            }
            return Err(msg);
        }
    }
    Ok(())
}

/// Uninstall an Android app cleanly: first stop and reap any running authenticated sandbox while
/// holding the package lock, then revoke portal grants and remove its stored APK, split APKs,
/// OBBs, user data (`<pkg>.apk_` and any legacy `<pkg>` directory), extracted icon, and native
/// `.desktop` launcher.
///
/// # Errors
/// Returns a clean user-facing error if the package identifier is invalid or a running instance
/// cannot be stopped before deletion.
pub fn uninstall_android_app(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    let _mutation_lock = acquire_package_mutation_lock(dirs, package_name)?;
    let _uninstall_lock = stop_and_lock_android_app(dirs, package_name)?;
    if let Some(old_portal_id) = resolve_existing_portal_app_id_if_present(dirs, package_name) {
        revoke_document_portal_grants(&old_portal_id);
    }
    let apk_path = installed_apk_path(dirs, package_name);
    let splits_dir = installed_splits_dir(dirs, package_name);
    let data_dir = app_data_dir(dirs, package_name);
    let legacy_data_dir = legacy_app_data_dir(dirs, package_name);
    let art_cache_dir = app_art_cache_dir(dirs, package_name);
    let obb_dir = app_obb_dir(dirs, package_name);
    let icon_path = app_icon_path(dirs, package_name);
    let desktop_path = app_desktop_path(dirs, package_name);
    let signer_path = app_signer_path(dirs, package_name);
    let integrity_path = app_integrity_path(dirs, package_name);
    let generation_path = app_portal_generation_path(dirs, package_name);
    let machine_id_path = app_machine_id_path(dirs, package_name);
    let grants_path = app_media_grants_path(dirs, package_name);

    for f in [
        &apk_path,
        &icon_path,
        &desktop_path,
        &signer_path,
        &integrity_path,
        &generation_path,
        &machine_id_path,
        &grants_path,
    ] {
        remove_readonly_file(f);
    }
    for d in [&splits_dir, &data_dir, &legacy_data_dir, &art_cache_dir, &obb_dir] {
        remove_readonly_dir_all(d);
    }
    refresh_desktop_database(&dirs.data_home.join("applications"));
    Ok(())
}

/// Extract an `.apk`/`.xapk`/`.apkm`/`.apks` icon thumbnail into `output` (used by File Explorer).
///
/// # Errors
/// Returns an error if no raster icon exists or image decoding/scaling fails.
pub fn extract_apk_thumbnail(input: &Path, output: &Path, max_size: Option<i32>) -> Result<(), String> {
    static THUMB_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = THUMB_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_tmp = output.with_extension(format!("apkthumb.tmp.{}-{seq}", std::process::id()));
    extract_package_icon(input, &raw_tmp)?;
    let bytes = fs::read(&raw_tmp).map_err(|err| format!("read extracted icon: {err}"))?;
    let _ = fs::remove_file(&raw_tmp);
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    loader.write(&bytes).map_err(|err| format!("decode icon: {err}"))?;
    loader.close().map_err(|err| format!("finalize icon: {err}"))?;
    let mut pb = loader.pixbuf().ok_or_else(|| "decoded icon was empty".to_owned())?;
    if let Some(limit) = max_size
        && limit > 0
        && (pb.width() > limit || pb.height() > limit)
    {
        let scale = f64::from(limit) / f64::from(pb.width().max(pb.height()));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nw = (f64::from(pb.width()) * scale).round().max(1.0) as i32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nh = (f64::from(pb.height()) * scale).round().max(1.0) as i32;
        if let Some(scaled) = pb.scale_simple(nw, nh, gtk::gdk_pixbuf::InterpType::Bilinear) {
            pb = scaled;
        }
    }
    if let Some(parent) = output.parent() {
        let _ = fs::create_dir_all(parent);
    }
    pb.savev(output, "png", &[]).map_err(|err| format!("save PNG thumbnail: {err}"))?;
    Ok(())
}

/// One installed native Android application registered in `$XDG_DATA_HOME/applications`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAndroidApp {
    /// Android package ID (e.g. `com.beemdevelopment.aegis`).
    pub package_name: String,
    /// Human-readable display name.
    pub name: String,
    /// Path to extracted PNG icon (if present).
    pub icon_path: Option<PathBuf>,
    /// Path to native `.desktop` launcher.
    pub desktop_path: PathBuf,
}

/// Convert installed Android apps into JSON for `--list-android`.
#[must_use]
pub fn installed_android_to_json(apps: &[InstalledAndroidApp]) -> serde_json::Value {
    serde_json::Value::Array(
        apps.iter()
            .map(|a| {
                serde_json::json!({
                    "package_name": a.package_name,
                    "name": a.name,
                    "icon_path": a.icon_path.as_ref().map(|p| p.display().to_string()),
                    "desktop_path": a.desktop_path.display().to_string(),
                })
            })
            .collect(),
    )
}

/// List all natively installed Android apps from `$XDG_DATA_HOME/applications/neodesk-android-*.desktop`.
#[must_use]
pub fn list_installed_android_apps(dirs: &XdgDirs) -> Vec<InstalledAndroidApp> {
    migrate_legacy_waydroid_apps(dirs);
    let apps_dir = dirs.data_home.join("applications");
    let Ok(entries) = fs::read_dir(&apps_dir) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(pkg) = fname.strip_prefix("neodesk-android-").and_then(|s| s.strip_suffix(".desktop")) else {
            continue;
        };
        if !is_valid_package_name(pkg) {
            continue;
        }
        if !installed_apk_path(dirs, pkg).is_file() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else { continue };
        let mut name = pkg.to_owned();
        let mut icon_path = None;
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("Name=")
                && !val.trim().is_empty()
            {
                val.trim().clone_into(&mut name);
            } else if let Some(val) = line.strip_prefix("Icon=") {
                let p = PathBuf::from(val.trim());
                if p.is_file() {
                    icon_path = Some(p);
                }
            }
        }
        apps.push(InstalledAndroidApp { package_name: pkg.to_owned(), name, icon_path, desktop_path: path });
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dirs(tag: &str) -> XdgDirs {
        let root = std::env::temp_dir().join(format!("neodesk-atl-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("mkdir");
        XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn sanitize_runtime_error_strips_internal_layer_names() {
        assert_eq!(
            sanitize_runtime_error("android-translation-layer failed to start"),
            "NeoDesk app runtime failed to start"
        );
        assert_eq!(sanitize_runtime_error("Waydroid container crashed"), "NeoDesk app runtime container crashed");
        assert_eq!(sanitize_runtime_error("   "), "Application setup could not be completed.");
    }

    #[test]
    fn scrub_legacy_desktop_leaks_removes_only_waydroid_entries() {
        let dirs = temp_dirs("scrub");
        let apps = dirs.data_home.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        let wd = apps.join("waydroid.com.example.app.desktop");
        let wd_main = apps.join("Waydroid.desktop");
        let native = apps.join("neodesk-android-com.example.app.desktop");
        fs::write(&wd, "[Desktop Entry]\n").expect("w1");
        fs::write(&wd_main, "[Desktop Entry]\n").expect("w2");
        fs::write(&native, "[Desktop Entry]\n").expect("w3");

        scrub_legacy_android_desktop_leaks(&dirs);

        assert!(!wd.exists());
        assert!(!wd_main.exists());
        assert!(native.exists());
        let _ = fs::remove_dir_all(&dirs.home);
    }

    fn make_minimal_axml_with_split(pkg_name: &str, split_name: Option<&str>) -> Vec<u8> {
        let mut strings: Vec<&str> = vec!["manifest", "package", pkg_name];
        if let Some(sp) = split_name {
            strings.push("split");
            strings.push(sp);
        }
        let mut pool_data = Vec::new();
        let mut offsets = Vec::new();
        for s in &strings {
            offsets.push(u32::try_from(pool_data.len()).unwrap());
            let b = s.as_bytes();
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.extend_from_slice(b);
            pool_data.push(0);
        }
        while !pool_data.len().is_multiple_of(4) {
            pool_data.push(0);
        }
        let strings_start = 28 + offsets.len() * 4;
        let pool_size = strings_start + pool_data.len();
        let mut pool = Vec::new();
        pool.extend_from_slice(&0x0001_u16.to_le_bytes()); // RES_STRING_POOL_TYPE
        pool.extend_from_slice(&28_u16.to_le_bytes());
        pool.extend_from_slice(&u32::try_from(pool_size).unwrap().to_le_bytes());
        pool.extend_from_slice(&u32::try_from(strings.len()).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes());
        pool.extend_from_slice(&(1_u32 << 8).to_le_bytes()); // UTF-8
        pool.extend_from_slice(&u32::try_from(strings_start).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes());
        for o in offsets {
            pool.extend_from_slice(&o.to_le_bytes());
        }
        pool.extend_from_slice(&pool_data);

        let attr_count: u16 = if split_name.is_some() { 2 } else { 1 };
        let elem_size: u32 = 36 + u32::from(attr_count) * 20;
        let mut elem = Vec::new();
        elem.extend_from_slice(&0x0102_u16.to_le_bytes()); // RES_XML_START_ELEMENT_TYPE
        elem.extend_from_slice(&16_u16.to_le_bytes());
        elem.extend_from_slice(&elem_size.to_le_bytes());
        elem.extend_from_slice(&1_u32.to_le_bytes());
        elem.extend_from_slice(&u32::MAX.to_le_bytes());
        elem.extend_from_slice(&u32::MAX.to_le_bytes());
        elem.extend_from_slice(&0_u32.to_le_bytes());
        elem.extend_from_slice(&20_u16.to_le_bytes());
        elem.extend_from_slice(&20_u16.to_le_bytes());
        elem.extend_from_slice(&attr_count.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        // attr 0: package = pkg_name
        elem.extend_from_slice(&u32::MAX.to_le_bytes());
        elem.extend_from_slice(&1_u32.to_le_bytes());
        elem.extend_from_slice(&2_u32.to_le_bytes());
        elem.extend_from_slice(&8_u16.to_le_bytes());
        elem.push(0);
        elem.push(3);
        elem.extend_from_slice(&2_u32.to_le_bytes());
        if split_name.is_some() {
            // attr 1: split = split_name
            elem.extend_from_slice(&u32::MAX.to_le_bytes());
            elem.extend_from_slice(&3_u32.to_le_bytes());
            elem.extend_from_slice(&4_u32.to_le_bytes());
            elem.extend_from_slice(&8_u16.to_le_bytes());
            elem.push(0);
            elem.push(3);
            elem.extend_from_slice(&4_u32.to_le_bytes());
        }

        let total = 8 + pool.len() + elem.len();
        let mut xml = Vec::with_capacity(total);
        xml.extend_from_slice(&0x0003_u16.to_le_bytes()); // RES_XML_TYPE
        xml.extend_from_slice(&8_u16.to_le_bytes());
        xml.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
        xml.extend_from_slice(&pool);
        xml.extend_from_slice(&elem);
        xml
    }

    fn make_minimal_axml(pkg_name: &str) -> Vec<u8> {
        make_minimal_axml_with_split(pkg_name, None)
    }

    fn make_v1_signed_apk_with_package(
        work_dir: &Path,
        out_apk: &Path,
        key_path: &Path,
        cert_pem: &Path,
        payload: &[u8],
        package_name: Option<&str>,
    ) {
        let png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
            0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D,
            0xB4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        let b64_sha256 = |data: &[u8]| -> String {
            use std::io::Write as _;
            let mut child = Command::new("/usr/bin/openssl")
                .args(["dgst", "-sha256", "-binary"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("openssl dgst");
            child.stdin.take().unwrap().write_all(data).unwrap();
            let digest = child.wait_with_output().unwrap().stdout;
            let mut enc = Command::new("/usr/bin/openssl")
                .args(["base64", "-A"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("openssl base64");
            enc.stdin.take().unwrap().write_all(&digest).unwrap();
            String::from_utf8(enc.wait_with_output().unwrap().stdout).unwrap().trim().to_owned()
        };

        let src = work_dir.join(format!("apk-src-{}", out_apk.file_stem().and_then(|s| s.to_str()).unwrap_or("pkg")));
        let _ = fs::remove_dir_all(&src);
        fs::create_dir_all(src.join("res/mipmap-xxxhdpi")).expect("mkdir res");
        fs::create_dir_all(src.join("META-INF")).expect("mkdir meta");
        fs::write(src.join("res/mipmap-xxxhdpi/ic_launcher.png"), png).expect("png");
        fs::write(src.join("classes.dex"), payload).expect("dex");

        let mut manifest = format!(
            "Manifest-Version: 1.0\r\n\r\nName: res/mipmap-xxxhdpi/ic_launcher.png\r\nSHA-256-Digest: {}\r\n\r\nName: classes.dex\r\nSHA-256-Digest: {}\r\n\r\n",
            b64_sha256(png),
            b64_sha256(payload),
        );
        let mut entries = vec![
            "res/mipmap-xxxhdpi/ic_launcher.png",
            "classes.dex",
            "META-INF/MANIFEST.MF",
            "META-INF/CERT.SF",
            "META-INF/CERT.RSA",
        ];
        if let Some(pkg) = package_name {
            use std::fmt::Write as _;
            let axml = make_minimal_axml(pkg);
            fs::write(src.join("AndroidManifest.xml"), &axml).expect("axml");
            let _ = write!(manifest, "Name: AndroidManifest.xml\r\nSHA-256-Digest: {}\r\n\r\n", b64_sha256(&axml));
            entries.insert(0, "AndroidManifest.xml");
        }
        fs::write(src.join("META-INF/MANIFEST.MF"), manifest.as_bytes()).expect("mf");
        let sf =
            format!("Signature-Version: 1.0\r\nSHA-256-Digest-Manifest: {}\r\n\r\n", b64_sha256(manifest.as_bytes()));
        let sf_path = src.join("META-INF/CERT.SF");
        let rsa_path = src.join("META-INF/CERT.RSA");
        fs::write(&sf_path, sf.as_bytes()).expect("sf");
        let st_cms = Command::new("/usr/bin/openssl")
            .args(["cms", "-sign", "-binary", "-in"])
            .arg(&sf_path)
            .args(["-signer"])
            .arg(cert_pem)
            .args(["-inkey"])
            .arg(key_path)
            .args(["-outform", "DER", "-out"])
            .arg(&rsa_path)
            .args(["-noattr"])
            .status()
            .expect("cms sign");
        assert!(st_cms.success());

        let st_zip = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(out_apk)
            .args(["-C"])
            .arg(&src)
            .args(&entries)
            .status()
            .expect("zip apk");
        assert!(st_zip.success());
    }

    fn make_v1_signed_apk(work_dir: &Path, out_apk: &Path, key_path: &Path, cert_pem: &Path, payload: &[u8]) {
        make_v1_signed_apk_with_package(work_dir, out_apk, key_path, cert_pem, payload, None);
    }

    fn gen_test_signer(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
        let key = dir.join(format!("{name}.key"));
        let cert = dir.join(format!("{name}.pem"));
        let st1 = Command::new("/usr/bin/openssl")
            .args(["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out"])
            .arg(&key)
            .stderr(Stdio::null())
            .status()
            .expect("genpkey");
        assert!(st1.success());
        let st2 = Command::new("/usr/bin/openssl")
            .args(["req", "-new", "-x509", "-key"])
            .arg(&key)
            .args(["-subj", &format!("/CN={name}"), "-days", "1", "-out"])
            .arg(&cert)
            .stderr(Stdio::null())
            .status()
            .expect("req");
        assert!(st2.success());
        (key, cert)
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn install_update_list_and_uninstall_preserve_data_on_update_and_clean_on_uninstall() {
        let dirs = temp_dirs("lifecycle");
        let keys_dir = dirs.home.join("keys");
        fs::create_dir_all(&keys_dir).expect("mkdir keys");
        let (key_a, cert_a) = gen_test_signer(&keys_dir, "devA");
        let (key_b, cert_b) = gen_test_signer(&keys_dir, "devB");

        // Build two versions signed by devA and one attacker replacement signed by devB
        // (same filename stem -> same fallback package ID `local.neodesk.demo`).
        let v1_dir = dirs.home.join("v1");
        let v2_dir = dirs.home.join("v2");
        let evil_dir = dirs.home.join("evil");
        let unsigned_dir = dirs.home.join("unsigned");
        for d in [&v1_dir, &v2_dir, &evil_dir, &unsigned_dir] {
            fs::create_dir_all(d).expect("mkdir");
        }
        let apk_v1 = v1_dir.join("demo.apk");
        let apk_v2 = v2_dir.join("demo.apk");
        let apk_evil = evil_dir.join("demo.apk");
        let apk_unsigned = unsigned_dir.join("demo.apk");
        make_v1_signed_apk(&v1_dir, &apk_v1, &key_a, &cert_a, b"dex-v1");
        make_v1_signed_apk(&v2_dir, &apk_v2, &key_a, &cert_a, b"dex-v2-updated");
        make_v1_signed_apk(&evil_dir, &apk_evil, &key_b, &cert_b, b"dex-evil-hijack");
        {
            let u_src = unsigned_dir.join("usrc");
            fs::create_dir_all(&u_src).expect("mkdir");
            fs::write(u_src.join("classes.dex"), b"unsigned").expect("write");
            let st = Command::new(BSDTAR)
                .args(["--format", "zip", "-cf"])
                .arg(&apk_unsigned)
                .args(["-C"])
                .arg(&u_src)
                .arg("classes.dex")
                .status()
                .expect("zip unsigned");
            assert!(st.success());
        }

        let info = install_android_package_only(&dirs, &apk_v1, &|_| {}).expect("install v1");
        assert!(installed_apk_path(&dirs, &info.package_name).is_file());
        assert!(app_desktop_path(&dirs, &info.package_name).is_file());
        assert!(app_icon_path(&dirs, &info.package_name).is_file());
        assert!(app_signer_path(&dirs, &info.package_name).is_file(), "signer must be pinned on first install");
        let mid_v1 =
            load_app_machine_id(&dirs, &info.package_name).expect("scoped machine-id must be created on install");
        assert_eq!(mid_v1.len(), 32);

        let expected_wm_class =
            resolve_android_portal_app_id(&dirs, &info.package_name, &installed_apk_path(&dirs, &info.package_name))
                .expect("resolve signer-bound wm_class");
        let desktop = fs::read_to_string(app_desktop_path(&dirs, &info.package_name)).expect("read desktop");
        assert!(desktop.contains(&format!("StartupWMClass={expected_wm_class}")));
        assert!(!desktop.to_ascii_lowercase().contains("waydroid"));

        // Seed user data under the pinned ATL `<pkg>.apk_` directory (and a legacy `<pkg>` dir)
        // and update with a legitimately same-key signed v2 APK — user data MUST survive.
        let user_data = app_data_dir(&dirs, &info.package_name);
        assert!(user_data.file_name().is_some_and(|n| n == format!("{}.apk_", info.package_name).as_str()));
        let legacy_data = legacy_app_data_dir(&dirs, &info.package_name);
        fs::create_dir_all(&user_data).expect("mkdir data");
        fs::create_dir_all(&legacy_data).expect("mkdir legacy");
        fs::write(user_data.join("prefs.xml"), "<map/>").expect("write prefs");
        let _ = install_android_package_only(&dirs, &apk_v2, &|_| {}).expect("same-signer update v2");
        assert!(user_data.join("prefs.xml").is_file());
        assert_eq!(
            load_app_machine_id(&dirs, &info.package_name).as_deref(),
            Some(mid_v1.as_str()),
            "same-signer update must preserve app's scoped ANDROID_ID"
        );
        let v2_installed_bytes = fs::read(installed_apk_path(&dirs, &info.package_name)).expect("read installed v2");

        // Attacker APK signed by a different key MUST be rejected without altering installed APK or data.
        let hijack_err =
            install_android_package_only(&dirs, &apk_evil, &|_| {}).expect_err("different-signer update must fail");
        assert!(hijack_err.contains("different developer"), "unexpected error: {hijack_err}");
        assert_eq!(
            fs::read(installed_apk_path(&dirs, &info.package_name)).expect("read after hijack"),
            v2_installed_bytes
        );
        assert!(user_data.join("prefs.xml").is_file());

        // Unsigned replacement MUST also be rejected.
        let unsigned_err =
            install_android_package_only(&dirs, &apk_unsigned, &|_| {}).expect_err("unsigned update must fail");
        assert!(unsigned_err.contains("not cryptographically signed"), "unexpected error: {unsigned_err}");

        // Split bundle whose companion split is signed by a different key MUST be rejected.
        let bad_bundle_dir = dirs.home.join("bad-bundle");
        fs::create_dir_all(&bad_bundle_dir).expect("mkdir bundle");
        let base_copy = bad_bundle_dir.join("base.apk");
        let split_copy = bad_bundle_dir.join("config.x86_64.apk");
        fs::copy(&apk_v2, &base_copy).expect("cp base");
        fs::copy(&apk_evil, &split_copy).expect("cp split");
        let bad_apks = dirs.home.join("badsplit.apks");
        let st_bundle = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&bad_apks)
            .args(["-C"])
            .arg(&bad_bundle_dir)
            .args(["base.apk", "config.x86_64.apk"])
            .status()
            .expect("zip apks");
        assert!(st_bundle.success());
        let split_err =
            install_android_package_only(&dirs, &bad_apks, &|_| {}).expect_err("mismatched split signer must fail");
        assert!(split_err.contains("not signed by the same developer"), "unexpected error: {split_err}");

        let _ = set_android_media_grant(&dirs, &info.package_name, AndroidMediaFolder::Pictures, true)
            .expect("grant media");
        assert!(app_media_grants_path(&dirs, &info.package_name).is_file());

        let listed = list_installed_android_apps(&dirs);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].package_name, info.package_name);
        assert_eq!(installed_android_to_json(&listed).as_array().map(Vec::len), Some(1));

        // Uninstall must remove APK, launcher, icon, signer pin, media grants, and both data dirs.
        uninstall_android_app(&dirs, &info.package_name).expect("uninstall");
        assert!(!installed_apk_path(&dirs, &info.package_name).exists());
        assert!(!app_desktop_path(&dirs, &info.package_name).exists());
        assert!(!app_icon_path(&dirs, &info.package_name).exists());
        assert!(!app_signer_path(&dirs, &info.package_name).exists());
        assert!(!app_machine_id_path(&dirs, &info.package_name).exists());
        assert!(!app_media_grants_path(&dirs, &info.package_name).exists());
        assert!(!user_data.exists());
        assert!(!legacy_data.exists());
        assert_eq!(list_installed_android_apps(&dirs).len(), 0);

        // Reinstalling after uninstall must mint a fresh scoped ANDROID_ID.
        let _ = install_android_package_only(&dirs, &apk_v1, &|_| {}).expect("reinstall v1");
        let mid_reinstalled = load_app_machine_id(&dirs, &info.package_name).expect("reinstalled machine-id");
        assert_ne!(mid_reinstalled, mid_v1, "reinstalling after uninstall must rotate scoped ANDROID_ID");
        uninstall_android_app(&dirs, &info.package_name).expect("cleanup reinstall");

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn atl_sandbox_isolates_home_and_passes_base_and_split_apks() {
        if !Path::new(BWRAP_BIN).is_file() {
            return;
        }
        let dirs = temp_dirs("sandbox");
        let pkg = "org.example.splitapp";
        let apk = installed_apk_path(&dirs, pkg);
        let splits_dir = installed_splits_dir(&dirs, pkg);
        fs::create_dir_all(&splits_dir).expect("mkdir splits");
        fs::write(&apk, b"PK\x03\x04base").expect("write base");
        fs::write(splits_dir.join("config.x86_64.apk"), b"PK\x03\x04abi").expect("write abi split");
        fs::write(splits_dir.join("config.en.apk"), b"PK\x03\x04lang").expect("write lang split");
        fs::write(splits_dir.join("notes.txt"), b"ignored").expect("write non-apk");

        let splits = installed_split_apk_paths(&dirs, pkg);
        assert_eq!(splits.len(), 2, "must discover only *.apk companion splits");
        let cfg = dirs.config_file();
        fs::create_dir_all(cfg.parent().expect("cfg parent")).expect("mkdir cfg");
        fs::write(&cfg, "theme = \"rose-gold\"\n").expect("write cfg");
        fs::create_dir_all(dirs.home.join("Pictures")).expect("mkdir pictures");
        fs::create_dir_all(dirs.home.join("Music")).expect("mkdir music");
        let perms =
            vec!["android.permission.READ_MEDIA_IMAGES".to_owned(), "android.permission.READ_MEDIA_AUDIO".to_owned()];

        // By default, declaring READ_MEDIA_* in AndroidManifest.xml MUST NOT bind-mount host media.
        let cmd_default = build_atl_sandbox_command(&dirs, pkg, &apk, &splits, None, None, None, None, &perms, None)
            .expect("build default sandbox")
            .cmd;
        let argv_default: Vec<String> = cmd_default.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(
            !argv_default.iter().any(|a| a.contains(SANDBOX_MEDIA_DIR)),
            "host media folders must NEVER be mounted from manifest declarations alone"
        );

        // After explicit user consent for Pictures ONLY, Pictures is mounted read-only while Music stays denied.
        let updated = set_android_media_grant(&dirs, pkg, AndroidMediaFolder::Pictures, true).expect("grant pictures");
        assert!(updated.pictures && !updated.music && !updated.videos);
        let cmd = build_atl_sandbox_command(&dirs, pkg, &apk, &splits, None, None, None, None, &perms, None)
            .expect("build sandbox cmd")
            .cmd;
        let argv: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(cmd.get_program(), BWRAP_BIN);
        assert!(argv.contains(&"--clearenv".to_owned()), "sandbox MUST clear inherited host environment");
        assert!(
            argv.windows(3).any(|w| w[0] == "--setenv" && w[1] == "PATH" && w[2].contains("/system/bin")),
            "sandbox MUST explicitly set a clean PATH after --clearenv"
        );
        assert!(argv.contains(&"--unshare-pid".to_owned()));
        assert!(argv.contains(&"--unshare-ipc".to_owned()));
        assert!(argv.contains(&"--tmpfs".to_owned()));
        assert!(argv.contains(&"/dev/shm".to_owned()));
        assert!(argv.contains(&SANDBOX_HOME.to_owned()));
        assert!(argv.contains(&"GIO_USE_NETWORK_MONITOR".to_owned()));
        assert!(argv.contains(&"netlink".to_owned()));
        assert!(argv.contains(&"GLYCIN_DISABLE_SANDBOX".to_owned()));
        assert!(
            argv.windows(3).any(|w| w[0] == "--symlink" && w[1] == "/usr/bin" && w[2] == "/system/bin"),
            "/system/bin must be an absolute symlink to /usr/bin so /system/bin/getprop resolves inside bwrap"
        );
        assert!(argv.contains(&format!("{SANDBOX_CONFIG_HOME}/neodesk/config.toml")));
        assert!(argv.contains(&format!("{SANDBOX_MEDIA_DIR}/Pictures")));
        assert!(!argv.contains(&format!("{SANDBOX_MEDIA_DIR}/Music")));
        assert!(argv.contains(&"DBUS_SESSION_BUS_ADDRESS".to_owned()));
        assert!(argv.contains(&"DISPLAY".to_owned()));
        assert!(argv.contains(&format!("{SANDBOX_DATA_HOME}/android_translation_layer/{pkg}.apk_")));
        assert!(argv.contains(&format!("/data/data/{pkg}")));
        assert!(argv.contains(&format!("/data/user/0/{pkg}")));
        assert!(app_data_dir(&dirs, pkg).join("files").is_dir());
        assert!(argv.contains(&format!("{SANDBOX_HOME}/.cache/art")));
        assert!(argv.contains(&"NEODESK_DEVICE_NAME".to_owned()));
        if let Ok(target) = fs::read_link("/etc/localtime") {
            assert!(
                argv.windows(3).any(|w| w[0] == "--symlink" && w[2] == "/etc/localtime"),
                "sandbox must preserve /etc/localtime as a symlink so Android resolves the host timezone"
            );
            assert!(
                !argv.windows(3).any(|w| w[0] == "--ro-bind-try" && w[1] == "/etc/localtime"),
                "/etc/localtime must not be dereferenced via --ro-bind-try"
            );
            if let Some(expected_tz) = std::env::var("TZ")
                .ok()
                .map(|v| v.trim().trim_start_matches(':').to_owned())
                .filter(|v| !v.is_empty() && !v.contains(['\n', '\r', '\0']))
                .or_else(|| iana_zone_from_localtime_target(&target))
            {
                let tz_file = dirs.cache_home.join("neodesk/android/timezone");
                assert!(
                    argv.windows(3)
                        .any(|w| w[0] == "--ro-bind" && w[1] == tz_file.to_string_lossy() && w[2] == "/etc/timezone"),
                    "sandbox must bind generated /etc/timezone for core-oj TimeZone.getDefault()"
                );
                assert_eq!(fs::read_to_string(&tz_file).expect("generated /etc/timezone file").trim(), expected_tz);
            }
        }
        assert!(app_art_cache_dir(&dirs, pkg).is_dir());
        assert!(
            !argv.iter().any(|a| a == &dirs.home.to_string_lossy()),
            "host $HOME must never be bind-mounted into Android sandbox"
        );

        // Revoking Pictures removes the bind-mount again.
        let revoked = set_android_media_grant(&dirs, pkg, AndroidMediaFolder::Pictures, false).expect("revoke");
        assert!(!revoked.pictures);
        let cmd_revoked = build_atl_sandbox_command(&dirs, pkg, &apk, &splits, None, None, None, None, &perms, None)
            .expect("build revoked sandbox")
            .cmd;
        let argv_revoked: Vec<String> = cmd_revoked.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(!argv_revoked.iter().any(|a| a.contains(SANDBOX_MEDIA_DIR)));

        let sep = argv.iter().position(|a| a == "--").expect("bwrap separator");
        let inner = &argv[sep + 1..];
        assert_eq!(
            inner,
            &[
                ATL_BIN.to_owned(),
                "--gapplication-app-id".to_owned(),
                pkg.to_owned(),
                format!("{SANDBOX_APP_DIR}/{pkg}.apk"),
                format!("{SANDBOX_APP_DIR}/splits/config.en.apk"),
                format!("{SANDBOX_APP_DIR}/splits/config.x86_64.apk"),
            ]
        );

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn iana_zone_parser_handles_relative_and_absolute_localtime_targets() {
        assert_eq!(
            iana_zone_from_localtime_target(Path::new("../usr/share/zoneinfo/America/Los_Angeles")).as_deref(),
            Some("America/Los_Angeles")
        );
        assert_eq!(
            iana_zone_from_localtime_target(Path::new("/usr/share/zoneinfo/Europe/Berlin")).as_deref(),
            Some("Europe/Berlin")
        );
        assert_eq!(iana_zone_from_localtime_target(Path::new("/etc/other")), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sandbox_uses_isolated_wayland_socket_and_namespaced_document_portal_only() {
        if !Path::new(BWRAP_BIN).is_file() {
            return;
        }
        let mut dirs = temp_dirs("atl-sec-isolation");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt.clone());

        let pkg = "org.mozilla.firefox";
        let apk = installed_apk_path(&dirs, pkg);
        fs::create_dir_all(apk.parent().expect("apk parent")).expect("mkdir apk");
        fs::write(&apk, b"PK\x03\x04unsigned-test-apk").expect("write apk");

        // Pre-populate a desktop Flatpak's own document-portal dir, raw host Wayland socket,
        // and raw host PipeWire + PulseAudio sockets (NONE of which may be bind-mounted).
        let host_wl = rt.join("wayland-1");
        fs::write(&host_wl, b"").expect("host wayland placeholder");
        let host_pw = rt.join("pipewire-0");
        fs::write(&host_pw, b"").expect("host pipewire placeholder");
        let host_pulse = rt.join("pulse/native");
        fs::create_dir_all(host_pulse.parent().expect("host pulse parent")).expect("mkdir host pulse");
        fs::write(&host_pulse, b"").expect("host pulse placeholder");
        let flatpak_doc = rt.join("doc/by-app").join(pkg);
        fs::create_dir_all(&flatpak_doc).expect("mkdir flatpak doc");
        let host_spd = rt.join("speech-dispatcher");
        fs::create_dir_all(&host_spd).expect("mkdir speech-dispatcher");

        // Corrupt / truncated non-ZIP APK must fail closed during portal identity resolution,
        // EVEN when a pinned signer record exists on disk (`PRRT_kwDOV2yo_c7KXjTI`).
        assert!(resolve_android_portal_app_id(&dirs, pkg, &apk).is_err());

        let work = dirs.home.join("work-portal");
        fs::create_dir_all(&work).expect("mkdir work-portal");
        let (key_a, cert_a) = gen_test_signer(&work, "portal-a");
        let (key_b, cert_b) = gen_test_signer(&work, "portal-b");
        let apk_a = work.join("a.apk");
        let apk_b = work.join("b.apk");
        make_v1_signed_apk_with_package(&work, &apk_a, &key_a, &cert_a, b"dex-portal-a", Some(pkg));
        make_v1_signed_apk_with_package(&work, &apk_b, &key_b, &cert_b, b"dex-portal-b", Some(pkg));
        let sig_a = verify_apk_signature(&apk_a).expect("verify a").expect("sig a");
        let sig_b = verify_apk_signature(&apk_b).expect("verify b").expect("sig b");

        // Pin signer A while corrupt bytes are still on disk -> MUST still fail closed!
        save_pinned_signer(&dirs, pkg, &sig_a).expect("pin signer a");
        assert!(
            resolve_android_portal_app_id(&dirs, pkg, &apk).is_err(),
            "pinned signer must never bypass live APK cryptographic verification"
        );

        // Install genuine APK signed with key A -> portal ID is namespaced & signer-bound.
        fs::copy(&apk_a, &apk).expect("install apk a");
        let portal_id = resolve_android_portal_app_id(&dirs, pkg, &apk).expect("portal id");
        assert!(portal_id.starts_with(neodesk_compat_core::android::ANDROID_PORTAL_APP_ID_PREFIX));
        assert_ne!(portal_id, pkg);
        let android_doc = rt.join("doc/by-app").join(&portal_id);
        fs::create_dir_all(&android_doc).expect("mkdir android doc");

        // Replacing on-disk APK with key B while signer A is pinned MUST fail closed!
        fs::copy(&apk_b, &apk).expect("swap apk b");
        assert!(
            resolve_android_portal_app_id(&dirs, pkg, &apk).is_err(),
            "differently-signed APK on disk must be rejected against pinned signer"
        );

        // Pin signer B matching key B on disk -> distinct portal ID from signer A.
        save_pinned_signer(&dirs, pkg, &sig_b).expect("pin signer b");
        let portal_id_b = resolve_android_portal_app_id(&dirs, pkg, &apk).expect("portal id b");
        assert_ne!(portal_id, portal_id_b, "different signers must get distinct portal identities");

        let sig_rotated = ApkSignatureInfo {
            scheme: sig_b.scheme,
            fingerprints: sig_b.fingerprints.clone(),
            lineage_fingerprints: sig_a.fingerprints.clone(),
        };
        save_pinned_signer(&dirs, pkg, &sig_rotated).expect("pin rotated signer");
        let portal_id_rotated = resolve_android_portal_app_id(&dirs, pkg, &apk).expect("portal id rotated");
        assert_ne!(portal_id, portal_id_rotated, "rotated signer must get distinct portal identity from retired key");

        // Uninstall + reinstall with retired key A -> new generation & brand-new portal ID.
        let _ = fs::remove_file(app_portal_generation_path(&dirs, pkg));
        fs::copy(&apk_a, &apk).expect("reinstall apk a");
        save_pinned_signer(&dirs, pkg, &sig_a).expect("restore retired signer after uninstall");
        let portal_id_reinstalled = resolve_android_portal_app_id(&dirs, pkg, &apk).expect("portal id reinstalled");
        assert_ne!(
            portal_id_reinstalled, portal_id,
            "reinstalling after uninstall must mint a new generation and never reclaim prior portal grants"
        );
        assert_ne!(
            portal_id_reinstalled, portal_id_rotated,
            "compromised retired key reinstalled later must never receive rotated app's portal ID"
        );

        let offline_filter_args = portal_proxy_filter_args(&portal_id_reinstalled, false);
        assert!(
            !offline_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.*")),
            "sandboxed APKs must use least-privilege per-interface portal rules, never wildcard --talk=org.freedesktop.portal.*"
        );
        assert!(
            !offline_filter_args.iter().any(|a| a.contains("OpenURI")
                || a.contains("Email")
                || a.contains("NetworkMonitor")
                || a.contains("ProxyResolver")),
            "network-disabled APKs must never be allowed to call OpenURI, Email, NetworkMonitor, or ProxyResolver"
        );
        assert!(offline_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.FileChooser.*")));
        assert!(offline_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.Notification.*")));
        assert!(offline_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.Settings.*")));
        assert!(
            !offline_filter_args.iter().any(|a| a.contains("org.freedesktop.Notifications")),
            "sandboxed APKs must route notifications through org.freedesktop.portal.Notification, never raw org.freedesktop.Notifications"
        );
        assert!(
            !offline_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.Inhibit")),
            "sandboxed APKs must NOT be granted org.freedesktop.portal.Inhibit"
        );

        let online_filter_args = portal_proxy_filter_args(&portal_id_reinstalled, true);
        assert!(online_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.OpenURI.*")));
        assert!(online_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.Email.*")));
        assert!(!online_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.*")));
        assert!(
            !online_filter_args.iter().any(|a| a.contains("org.freedesktop.portal.Inhibit")),
            "network-enabled sandboxed APKs must also NOT be granted org.freedesktop.portal.Inhibit"
        );
        let portal_id = portal_id_reinstalled;
        let android_doc = rt.join("doc/by-app").join(&portal_id);
        fs::create_dir_all(&android_doc).expect("mkdir android doc");

        let sec_wl = rt.join("neodesk-android-wl-test/wayland-0");
        fs::create_dir_all(sec_wl.parent().expect("sec wl parent")).expect("mkdir sec wl");
        fs::write(&sec_wl, b"").expect("sec wl placeholder");
        let sec_pa = rt.join("neodesk-android-pa-test/native");
        fs::create_dir_all(sec_pa.parent().expect("sec pa parent")).expect("mkdir sec pa");
        fs::write(&sec_pa, b"").expect("sec pa placeholder");

        let flatpak_dir = rt.join(".flatpak/test-inst");
        fs::create_dir_all(&flatpak_dir).expect("mkdir flatpak");
        let info_path = flatpak_dir.join("info");
        fs::write(&info_path, format!("[Application]\nname={portal_id}\n")).expect("write info");
        let bwrapinfo_file = File::create(flatpak_dir.join("bwrapinfo.json")).expect("bwrapinfo");
        let proxy_sock = flatpak_dir.join("bus");
        let (_a, app_sync) = UnixStream::pair().expect("pair");
        let proxy_child = Command::new("/usr/bin/true").spawn().expect("dummy child");
        let mut portal = PortalProxySession {
            portal_app_id: portal_id.clone(),
            flatpak_dir,
            info_path,
            bwrapinfo_file,
            proxy_sock,
            app_sync,
            proxy_child,
        };

        let cmd = build_atl_sandbox_command(
            &dirs,
            pkg,
            &apk,
            &[],
            Some(&sec_wl),
            Some("host-launch-token-123"),
            Some(&sec_pa),
            Some(&portal),
            &[],
            None,
        )
        .expect("build isolated sandbox")
        .cmd;
        let argv: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let _ = portal.proxy_child.wait();

        assert!(
            argv.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == sec_wl.to_string_lossy() && w[2].ends_with("/wayland-0")),
            "sandbox must bind only the wp_security_context_v1 listener socket"
        );
        assert!(
            argv.windows(3)
                .any(|w| w[0] == "--setenv" && w[1] == "XDG_ACTIVATION_TOKEN" && w[2] == "host-launch-token-123"),
            "sandbox must pass host-issued single-use XDG_ACTIVATION_TOKEN when Wayland security context is active"
        );
        assert!(
            !argv.iter().any(|a| a == &host_wl.to_string_lossy()),
            "raw host Wayland socket must NEVER be bind-mounted into ATL sandbox"
        );
        assert!(
            argv.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == sec_pa.to_string_lossy() && w[2].ends_with("/pulse/native")),
            "sandbox must bind only the filtered PulseAudio proxy socket"
        );
        assert!(
            !argv.iter().any(|a| a == &host_pw.to_string_lossy()),
            "raw host pipewire-0 socket must NEVER be bind-mounted into ATL sandbox"
        );
        assert!(
            !argv.iter().any(|a| a == &host_pulse.to_string_lossy()),
            "raw host pulse/native socket must NEVER be bind-mounted into ATL sandbox"
        );
        assert!(
            argv.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == android_doc.to_string_lossy() && w[2].ends_with("/doc")),
            "sandbox must bind the namespaced signer-bound document-portal directory"
        );
        assert!(
            !argv.iter().any(|a| a == &flatpak_doc.to_string_lossy()),
            "Flatpak doc/by-app/<pkg> directory must NEVER be bind-mounted into ATL sandbox"
        );
        assert!(
            argv.windows(3).any(|w| w[0] == "--ro-bind"
                && w[1] == host_spd.to_string_lossy()
                && w[2].ends_with("/speech-dispatcher")),
            "host speech-dispatcher runtime directory must be mounted read-only"
        );
        assert!(
            !argv.windows(3).any(|w| w[0] == "--bind" && w[1] == host_spd.to_string_lossy()),
            "host speech-dispatcher runtime directory must NEVER be writable from ATL sandbox"
        );
        assert!(
            argv.windows(3).any(|w| w[0] == "--setenv" && w[1] == "GNOTIFICATION_BACKEND" && w[2] == "portal"),
            "sandboxed APKs must force GIO portal notification backend when portal proxy is active"
        );
        assert!(
            !argv
                .windows(3)
                .any(|w| (w[0] == "--ro-bind" || w[0] == "--ro-bind-try" || w[0] == "--bind")
                    && w[1] == "/etc/machine-id"),
            "host /etc/machine-id must NEVER be bind-mounted into ATL sandbox"
        );
        let scoped_mid_path = app_machine_id_path(&dirs, pkg);
        assert!(
            argv.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == scoped_mid_path.to_string_lossy() && w[2] == "/etc/machine-id"),
            "sandbox must bind per-app scoped machine-id read-only at /etc/machine-id"
        );
        let mid_pkg_a = load_app_machine_id(&dirs, pkg).expect("pkg a scoped machine-id");
        let _ = load_or_create_app_machine_id_path(&dirs, "org.example.otherapp").expect("pkg b scoped machine-id");
        let mid_pkg_b = load_app_machine_id(&dirs, "org.example.otherapp").expect("load pkg b machine-id");
        assert_ne!(mid_pkg_a, mid_pkg_b, "distinct APKs must receive independent scoped /etc/machine-id values");
        if let Ok(host_mid) = fs::read_to_string("/etc/machine-id") {
            let host_trimmed = host_mid.trim().to_ascii_lowercase();
            if !host_trimmed.is_empty() {
                assert_ne!(mid_pkg_a, host_trimmed, "scoped /etc/machine-id must never expose host /etc/machine-id");
            }
        }

        // Without security-context/audio proxy sockets, WAYLAND_DISPLAY and PULSE_SERVER must be unset.
        let cmd_no_wl = build_atl_sandbox_command(&dirs, pkg, &apk, &[], None, None, None, None, &[], None)
            .expect("build no-wl sandbox")
            .cmd;
        let argv_no_wl: Vec<String> = cmd_no_wl.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(argv_no_wl.windows(2).any(|w| w[0] == "--unsetenv" && w[1] == "WAYLAND_DISPLAY"));
        assert!(argv_no_wl.windows(2).any(|w| w[0] == "--unsetenv" && w[1] == "XDG_ACTIVATION_TOKEN"));
        assert!(argv_no_wl.windows(2).any(|w| w[0] == "--unsetenv" && w[1] == "PULSE_SERVER"));
        assert!(argv_no_wl.windows(2).any(|w| w[0] == "--unsetenv" && w[1] == "SDL_VIDEODRIVER"));
        assert!(argv_no_wl.windows(2).any(|w| w[0] == "--unsetenv" && w[1] == "SDL_AUDIODRIVER"));
        assert!(!argv_no_wl.windows(2).any(|w| w[0] == "--setenv" && w[1] == "SDL_VIDEODRIVER"));
        assert!(!argv_no_wl.windows(2).any(|w| w[0] == "--setenv" && w[1] == "SDL_AUDIODRIVER"));
        assert!(!argv_no_wl.iter().any(|a| a == &host_wl.to_string_lossy()));
        assert!(!argv_no_wl.iter().any(|a| a == &host_pw.to_string_lossy()));
        assert!(!argv_no_wl.iter().any(|a| a == &host_pulse.to_string_lossy()));

        // `start_wayland_security_context` must fail closed when the display socket is missing.
        let err = start_wayland_security_context(&dirs, "wayland-missing", &portal_id, "inst-1")
            .err()
            .expect("missing display socket must fail closed");
        assert_ne!(err, "");

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn apks_bundle_without_outer_manifest_resolves_base_apk_identity_and_rejects_mismatch() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let dirs = temp_dirs("apks-bundle");
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("mkdir work");

        let key = work.join("bundle.key");
        let cert = work.join("bundle.pem");
        let st_k = Command::new("/usr/bin/openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout"])
            .arg(&key)
            .args(["-out"])
            .arg(&cert)
            .args(["-subj", "/CN=BundleDev", "-days", "1"])
            .status()
            .expect("gen key");
        assert!(st_k.success());

        // Build a minimal UTF-8 AXML manifest declaring `package="org.example.bundleapp"`.
        let make_axml = |pkg_name: &str| -> Vec<u8> {
            let strings = ["manifest", "package", pkg_name];
            let mut pool_data = Vec::new();
            let mut offsets = Vec::new();
            for s in strings {
                offsets.push(u32::try_from(pool_data.len()).unwrap());
                let b = s.as_bytes();
                pool_data.push(u8::try_from(b.len()).unwrap());
                pool_data.push(u8::try_from(b.len()).unwrap());
                pool_data.extend_from_slice(b);
                pool_data.push(0);
            }
            while !pool_data.len().is_multiple_of(4) {
                pool_data.push(0);
            }
            let strings_start = 28 + offsets.len() * 4;
            let pool_size = strings_start + pool_data.len();
            let mut pool = Vec::new();
            pool.extend_from_slice(&0x0001_u16.to_le_bytes()); // RES_STRING_POOL_TYPE
            pool.extend_from_slice(&28_u16.to_le_bytes());
            pool.extend_from_slice(&u32::try_from(pool_size).unwrap().to_le_bytes());
            pool.extend_from_slice(&u32::try_from(strings.len()).unwrap().to_le_bytes());
            pool.extend_from_slice(&0_u32.to_le_bytes());
            pool.extend_from_slice(&(1_u32 << 8).to_le_bytes()); // UTF-8
            pool.extend_from_slice(&u32::try_from(strings_start).unwrap().to_le_bytes());
            pool.extend_from_slice(&0_u32.to_le_bytes());
            for o in offsets {
                pool.extend_from_slice(&o.to_le_bytes());
            }
            pool.extend_from_slice(&pool_data);

            // StartElement chunk: header(16) + ext(20) + 1 attribute(20) = 56 bytes.
            let mut elem = Vec::new();
            elem.extend_from_slice(&0x0102_u16.to_le_bytes()); // RES_XML_START_ELEMENT_TYPE
            elem.extend_from_slice(&16_u16.to_le_bytes());
            elem.extend_from_slice(&56_u32.to_le_bytes());
            elem.extend_from_slice(&1_u32.to_le_bytes()); // lineNumber
            elem.extend_from_slice(&u32::MAX.to_le_bytes()); // comment
            elem.extend_from_slice(&u32::MAX.to_le_bytes()); // ns
            elem.extend_from_slice(&0_u32.to_le_bytes()); // name = "manifest"
            elem.extend_from_slice(&20_u16.to_le_bytes()); // attrStart
            elem.extend_from_slice(&20_u16.to_le_bytes()); // attrSize
            elem.extend_from_slice(&1_u16.to_le_bytes()); // attrCount
            elem.extend_from_slice(&0_u16.to_le_bytes()); // idIndex
            elem.extend_from_slice(&0_u16.to_le_bytes()); // classIndex
            elem.extend_from_slice(&0_u16.to_le_bytes()); // styleIndex
            // Attribute: ns(-1), name(1="package"), rawValue(2=pkg_name), size(8), 0, TYPE_STRING(3), data(2)
            elem.extend_from_slice(&u32::MAX.to_le_bytes());
            elem.extend_from_slice(&1_u32.to_le_bytes());
            elem.extend_from_slice(&2_u32.to_le_bytes());
            elem.extend_from_slice(&8_u16.to_le_bytes());
            elem.push(0);
            elem.push(3);
            elem.extend_from_slice(&2_u32.to_le_bytes());

            let total = 8 + pool.len() + elem.len();
            let mut xml = Vec::with_capacity(total);
            xml.extend_from_slice(&0x0003_u16.to_le_bytes()); // RES_XML_TYPE
            xml.extend_from_slice(&8_u16.to_le_bytes());
            xml.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
            xml.extend_from_slice(&pool);
            xml.extend_from_slice(&elem);
            xml
        };

        let make_signed_with_axml = |out_apk: &Path, axml: &[u8], payload: &[u8]| {
            let b64_sha256 = |data: &[u8]| -> String {
                use std::io::Write as _;
                let mut child = Command::new("/usr/bin/openssl")
                    .args(["dgst", "-sha256", "-binary"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .expect("dgst");
                child.stdin.take().unwrap().write_all(data).unwrap();
                let digest = child.wait_with_output().unwrap().stdout;
                let mut enc = Command::new("/usr/bin/openssl")
                    .args(["base64", "-A"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .expect("b64");
                enc.stdin.take().unwrap().write_all(&digest).unwrap();
                String::from_utf8(enc.wait_with_output().unwrap().stdout).unwrap().trim().to_owned()
            };
            let src = work.join(format!("src-{}", out_apk.file_stem().and_then(|s| s.to_str()).unwrap_or("x")));
            let _ = fs::remove_dir_all(&src);
            fs::create_dir_all(src.join("META-INF")).expect("mkdir meta");
            fs::write(src.join("AndroidManifest.xml"), axml).expect("axml");
            fs::write(src.join("classes.dex"), payload).expect("dex");
            let manifest = format!(
                "Manifest-Version: 1.0\r\n\r\nName: AndroidManifest.xml\r\nSHA-256-Digest: {}\r\n\r\nName: classes.dex\r\nSHA-256-Digest: {}\r\n\r\n",
                b64_sha256(axml),
                b64_sha256(payload),
            );
            fs::write(src.join("META-INF/MANIFEST.MF"), manifest.as_bytes()).expect("mf");
            let sf = format!(
                "Signature-Version: 1.0\r\nSHA-256-Digest-Manifest: {}\r\n\r\n",
                b64_sha256(manifest.as_bytes())
            );
            let sf_path = src.join("META-INF/CERT.SF");
            let rsa_path = src.join("META-INF/CERT.RSA");
            fs::write(&sf_path, sf.as_bytes()).expect("sf");
            let st_cms = Command::new("/usr/bin/openssl")
                .args(["cms", "-sign", "-binary", "-in"])
                .arg(&sf_path)
                .args(["-signer"])
                .arg(&cert)
                .args(["-inkey"])
                .arg(&key)
                .args(["-outform", "DER", "-out"])
                .arg(&rsa_path)
                .args(["-noattr"])
                .status()
                .expect("cms");
            assert!(st_cms.success());
            let st_zip = Command::new(BSDTAR)
                .args(["--format", "zip", "-cf"])
                .arg(out_apk)
                .args(["-C"])
                .arg(&src)
                .args([
                    "AndroidManifest.xml",
                    "classes.dex",
                    "META-INF/MANIFEST.MF",
                    "META-INF/CERT.SF",
                    "META-INF/CERT.RSA",
                ])
                .status()
                .expect("zip apk");
            assert!(st_zip.success());
        };

        let bundle_dir = work.join("apks-in");
        fs::create_dir_all(&bundle_dir).expect("mkdir apks-in");
        let axml = make_axml("org.example.bundleapp");
        make_signed_with_axml(&bundle_dir.join("base.apk"), &axml, b"base-dex");
        make_signed_with_axml(&bundle_dir.join("split_config.en.apk"), &axml, b"en-split");

        // 1. Valid `.apks` with NO outer manifest.json / info.json MUST resolve `org.example.bundleapp`.
        let apks_path = work.join("mystery.apks");
        let st_apks = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&apks_path)
            .args(["-C"])
            .arg(&bundle_dir)
            .args(["base.apk", "split_config.en.apk"])
            .status()
            .expect("zip apks");
        assert!(st_apks.success());

        let installed = install_android_package_only(&dirs, &apks_path, &|_| {}).expect("install .apks bundle");
        assert_eq!(installed.package_name, "org.example.bundleapp");
        assert!(installed_apk_path(&dirs, "org.example.bundleapp").is_file());
        assert_eq!(installed_split_apk_paths(&dirs, "org.example.bundleapp").len(), 1);
        assert!(app_signer_path(&dirs, "org.example.bundleapp").is_file());
        assert!(app_desktop_path(&dirs, "org.example.bundleapp").is_file());
        assert!(!installed_apk_path(&dirs, "local.neodesk.mystery").exists());

        // 1b. Same-signer update via an outer-manifest-less `.apks` bundle MUST preserve the
        //     existing portal generation and portal app ID so document-portal grants survive (`c7KdQfR`).
        let gen_before = load_portal_install_generation(&dirs, "org.example.bundleapp").expect("gen before");
        let portal_before = resolve_android_portal_app_id(
            &dirs,
            "org.example.bundleapp",
            &installed_apk_path(&dirs, "org.example.bundleapp"),
        )
        .expect("portal before");
        let bundle_v2_dir = work.join("apks-in-v2");
        fs::create_dir_all(&bundle_v2_dir).expect("mkdir apks-in-v2");
        make_signed_with_axml(&bundle_v2_dir.join("base.apk"), &axml, b"base-dex-v2");
        make_signed_with_axml(&bundle_v2_dir.join("split_config.en.apk"), &axml, b"en-split-v2");
        let apks_v2_path = work.join("mystery-v2.apks");
        let st_apks_v2 = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&apks_v2_path)
            .args(["-C"])
            .arg(&bundle_v2_dir)
            .args(["base.apk", "split_config.en.apk"])
            .status()
            .expect("zip apks v2");
        assert!(st_apks_v2.success());
        let updated = install_android_package_only(&dirs, &apks_v2_path, &|_| {}).expect("update .apks bundle");
        assert_eq!(updated.package_name, "org.example.bundleapp");
        assert_eq!(
            load_portal_install_generation(&dirs, "org.example.bundleapp").as_deref(),
            Some(gen_before.as_str()),
            "same-signer outer-manifest-less .apks update must preserve portal install generation"
        );
        assert_eq!(
            resolve_android_portal_app_id(
                &dirs,
                "org.example.bundleapp",
                &installed_apk_path(&dirs, "org.example.bundleapp"),
            )
            .expect("portal after"),
            portal_before,
            "same-signer outer-manifest-less .apks update must preserve portal app ID"
        );

        // 2. Spoofed `.xapk` declaring `com.victim.app` in manifest.json while base.apk is `org.example.bundleapp`
        //    MUST be rejected as a genuine bundle metadata mismatch.
        fs::write(bundle_dir.join("manifest.json"), r#"{"package_name":"com.victim.app","name":"Victim"}"#)
            .expect("write spoofed manifest.json");
        let spoof_xapk = work.join("spoof.xapk");
        let st_xapk = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&spoof_xapk)
            .args(["-C"])
            .arg(&bundle_dir)
            .args(["manifest.json", "base.apk", "split_config.en.apk"])
            .status()
            .expect("zip xapk");
        assert!(st_xapk.success());
        let err = install_android_package_only(&dirs, &spoof_xapk, &|_| {})
            .expect_err("mismatched outer manifest.json vs base.apk must be rejected");
        assert!(err.contains("bundle metadata does not match"), "unexpected error: {err}");

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn split_bundle_extraction_aborts_zip_bomb_and_cleans_staging_dir() {
        let dirs = temp_dirs("apks-bomb");
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("work dir");

        // Build a ~10 KiB compressed `.apks` bundle whose `base.apk` expands to 8 MiB of zeros.
        let bomb_dir = work.join("bomb-src");
        fs::create_dir_all(&bomb_dir).expect("bomb src");
        fs::write(bomb_dir.join("base.apk"), vec![0_u8; 8 * 1024 * 1024]).expect("write bomb member");
        let bomb_apks = work.join("bomb.apks");
        let st = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&bomb_apks)
            .args(["-C"])
            .arg(&bomb_dir)
            .arg("base.apk")
            .status()
            .expect("zip bomb");
        assert!(st.success());
        assert!(fs::metadata(&bomb_apks).expect("bomb meta").len() < 32 * 1024);

        let err = install_android_package_only(&dirs, &bomb_apks, &|_| {})
            .expect_err("compressed bundle bomb must abort before writing 8 MiB to disk");
        assert!(err.contains("maximum allowed unpacked size"), "unexpected error: {err}");

        // ScopedDirGuard MUST leave zero leftover `apk-stage-*` directories in cache.
        let cache_neodesk = dirs.cache_home.join("neodesk");
        let leftovers: Vec<_> = fs::read_dir(&cache_neodesk)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("apk-stage-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover staging dirs after bomb abort: {leftovers:?}");

        // Too-many-entries limit and traversal rejection checks.
        let stage_check = work.join("stage-check");
        let limit_err = safe_extract_archive_with_limits(&bomb_apks, &stage_check, 0, MAX_BUNDLE_EXTRACTED_BYTES)
            .expect_err("zero max_entries must reject bundle");
        assert!(limit_err.contains("too many archive entries"), "unexpected error: {limit_err}");
        assert!(!is_safe_bundle_member_name("../escape.apk"));
        assert!(!is_safe_bundle_member_name("/etc/passwd.apk"));
        assert!(is_safe_bundle_member_name("splits/base.apk"));

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn install_stages_input_before_verification_blocking_toctou_swap() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let dirs = temp_dirs("apk-toctou");
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("work dir");
        let (key, cert) = gen_test_signer(&work, "toctou-dev");
        let apk_path = work.join("swap-demo.apk");
        make_v1_signed_apk(&work, &apk_path, &key, &cert, b"verified-signed-payload");
        let expected_bytes = fs::read(&apk_path).expect("read original signed apk");

        // Simulate a hostile FUSE/shared-path swap right when signature verification starts.
        let swapped = std::cell::Cell::new(false);
        let info = install_android_package_only(&dirs, &apk_path, &|msg| {
            if msg.starts_with("Verifying signature") && !swapped.get() {
                swapped.set(true);
                fs::write(&apk_path, b"HOSTILE_UNSIGNED_SWAP_PAYLOAD").expect("swap source path");
            }
        })
        .expect("staged install must succeed using immutable staged copy");
        assert!(swapped.get(), "swap hook must have fired during verification");

        let installed = installed_apk_path(&dirs, &info.package_name);
        let installed_bytes = fs::read(&installed).expect("read installed apk");
        assert_eq!(
            installed_bytes, expected_bytes,
            "installed APK must contain exact verified bytes, never swapped source"
        );
        assert!(verify_apk_signature(&installed).expect("verify installed").is_some());

        let leftovers: Vec<_> = fs::read_dir(installed_apks_dir(&dirs))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".incoming-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover incoming staging dirs: {leftovers:?}");

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn launch_rejects_post_install_apk_and_split_tampering_even_with_pinned_signer() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let mut dirs = temp_dirs("apk-post-install-tamper");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt);
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("mkdir work");
        let (key_a, cert_a) = gen_test_signer(&work, "allowlisted-a");
        let (key_b, cert_b) = gen_test_signer(&work, "attacker-b");

        let bundle_dir = work.join("bundle");
        fs::create_dir_all(&bundle_dir).expect("mkdir bundle");
        make_v1_signed_apk(&work, &bundle_dir.join("base.apk"), &key_a, &cert_a, b"good-base");
        make_v1_signed_apk(&work, &bundle_dir.join("config.en.apk"), &key_a, &cert_a, b"good-split");
        let bundle_apks = work.join("allowlisted.apks");
        let st = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&bundle_apks)
            .args(["-C"])
            .arg(&bundle_dir)
            .args(["base.apk", "config.en.apk"])
            .status()
            .expect("zip bundle");
        assert!(st.success());

        let info = install_android_package_only(&dirs, &bundle_apks, &|_| {}).expect("install bundle");
        let pkg = &info.package_name;
        let inst_apk = installed_apk_path(&dirs, pkg);
        let inst_splits = installed_split_apk_paths(&dirs, pkg);
        assert_eq!(inst_splits.len(), 1);
        assert!(app_signer_path(&dirs, pkg).is_file());
        assert!(app_integrity_path(&dirs, pkg).is_file());

        // Untouched installed package MUST pass launch verification and stage immutable copies.
        let verified =
            stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &inst_splits).expect("valid launch");
        assert!(verified.staged_base_apk.is_file());
        assert_eq!(verified.staged_splits.len(), 1);
        drop(verified);

        let good_apk_bytes = fs::read(&inst_apk).expect("read good apk");
        let good_split_bytes = fs::read(&inst_splits[0]).expect("read good split");

        // 1. Replace base APK with differently-signed APK -> MUST fail even though signer A is pinned.
        let evil_apk = work.join("evil-b.apk");
        make_v1_signed_apk(&work, &evil_apk, &key_b, &cert_b, b"evil-payload");
        let _ = fs::set_permissions(&inst_apk, fs::Permissions::from_mode(0o600));
        fs::copy(&evil_apk, &inst_apk).expect("overwrite base with evil key");
        assert!(
            stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &inst_splits).is_err(),
            "differently-signed replacement APK must fail launch verification"
        );

        // 2. Replace base APK with same-key but modified content -> MUST fail SHA-256 integrity verification.
        let alt_same_key = work.join("alt-same-key.apk");
        make_v1_signed_apk(&work, &alt_same_key, &key_a, &cert_a, b"different-payload-same-key");
        fs::copy(&alt_same_key, &inst_apk).expect("overwrite base with alt same-key apk");
        assert!(
            stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &inst_splits).is_err(),
            "post-install modified base APK must fail integrity verification"
        );

        // Restore genuine base APK, then tamper with companion split and inject a rogue split.
        fs::write(&inst_apk, &good_apk_bytes).expect("restore base");
        let _ = fs::set_permissions(&inst_splits[0], fs::Permissions::from_mode(0o600));
        fs::copy(&evil_apk, &inst_splits[0]).expect("overwrite split with evil apk");
        assert!(
            stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &inst_splits).is_err(),
            "tampered companion split must fail launch verification"
        );

        fs::write(&inst_splits[0], &good_split_bytes).expect("restore split");
        let rogue_split = installed_splits_dir(&dirs, pkg).join("config.rogue.apk");
        fs::copy(&alt_same_key, &rogue_split).expect("inject rogue split");
        let splits_with_rogue = installed_split_apk_paths(&dirs, pkg);
        assert!(
            stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &splits_with_rogue).is_err(),
            "injected extra split APK must fail launch integrity verification"
        );

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn sandbox_hides_host_sysfs_and_nic_identifiers_while_exposing_gpu_metadata() {
        let dirs = temp_dirs("sysfs-scope");
        let pkg = "org.example.netgpu";
        let apk = installed_apk_path(&dirs, pkg);
        fs::create_dir_all(apk.parent().expect("apk parent")).expect("mkdir apk parent");
        fs::write(&apk, b"PK\x03\x04stub").expect("write apk");
        let fake_bwrap = dirs.home.join("fake-bwrap");
        let fake_pasta = dirs.home.join("fake-pasta");
        fs::write(&fake_bwrap, b"#!/bin/sh\n").expect("write fake bwrap");
        fs::write(&fake_pasta, b"#!/bin/sh\n").expect("write fake pasta");

        // 1. Online sandbox must never wholesale-bind `/sys/devices` or `/sys/dev/char`, and must
        //    mask the namespace NIC MAC and interface name via `pasta`.
        let internet_perms = vec!["android.permission.INTERNET".to_owned()];
        let cmd = build_atl_sandbox_command_with_bins(
            &dirs,
            pkg,
            &apk,
            &[],
            None,
            None,
            None,
            None,
            &internet_perms,
            None,
            &fake_bwrap,
            &fake_pasta,
        )
        .expect("online sandbox")
        .cmd;
        let argv: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(
            !argv
                .windows(2)
                .any(|w| w[0].starts_with("--ro-bind") && (w[1] == "/sys/devices" || w[1] == "/sys/dev/char")),
            "must never wholesale-bind /sys/devices or /sys/dev/char: {argv:?}"
        );
        assert!(argv.windows(2).any(|w| w == ["--ns-mac-addr", "02:00:00:00:00:01"]), "must mask pasta ns MAC");
        assert!(argv.windows(2).any(|w| w == ["-I", "eth0"]), "must mask pasta ns interface name");

        // 2. Synthetic sysfs fixture with GPU, NIC MAC, NVMe serial, DMI UUID, PCI config, and EDID.
        let fake_sys = dirs.home.join("fake-sys");
        let gpu_dev = fake_sys.join("devices/pci0000:00/0000:00:02.0");
        let drm_render = gpu_dev.join("drm/renderD128");
        let drm_card_edid = gpu_dev.join("drm/card0/card0-eDP-1");
        fs::create_dir_all(&drm_render).expect("mkdir renderD128");
        fs::create_dir_all(&drm_card_edid).expect("mkdir card0 edid");
        fs::create_dir_all(fake_sys.join("bus/pci")).expect("mkdir bus/pci");
        fs::create_dir_all(fake_sys.join("dev/char")).expect("mkdir dev/char");
        fs::create_dir_all(fake_sys.join("devices/system/cpu")).expect("mkdir cpu");
        fs::create_dir_all(fake_sys.join("devices/pci0000:00/0000:00:14.0/net/wlan0")).expect("mkdir nic");
        fs::create_dir_all(fake_sys.join("devices/pci0000:00/0000:00:1d.0/nvme/nvme0")).expect("mkdir nvme");
        fs::create_dir_all(fake_sys.join("devices/virtual/dmi/id")).expect("mkdir dmi");

        fs::write(fake_sys.join("devices/system/cpu/online"), b"0-3\n").expect("cpu online");
        fs::write(gpu_dev.join("vendor"), b"0x8086\n").expect("vendor");
        fs::write(gpu_dev.join("device"), b"0x9a49\n").expect("device");
        fs::write(gpu_dev.join("uevent"), b"DRIVER=i915\n").expect("gpu uevent");
        fs::write(gpu_dev.join("config"), b"secret-pcie-dsn").expect("pci config");
        fs::write(drm_render.join("uevent"), b"MAJOR=226\nMINOR=128\n").expect("render uevent");
        fs::write(drm_render.join("dev"), b"226:128\n").expect("render dev");
        fs::write(drm_card_edid.join("edid"), b"monitor-serial").expect("edid");
        fs::write(fake_sys.join("devices/pci0000:00/0000:00:14.0/net/wlan0/address"), b"aa:bb:cc:dd:ee:ff\n")
            .expect("mac");
        fs::write(fake_sys.join("devices/pci0000:00/0000:00:1d.0/nvme/nvme0/serial"), b"S5P1NX0R123456\n")
            .expect("nvme serial");
        fs::write(fake_sys.join("devices/virtual/dmi/id/product_uuid"), b"11111111-2222-3333-4444-555555555555\n")
            .expect("dmi uuid");
        std::os::unix::fs::symlink("../../../0000:00:02.0", drm_render.join("device")).expect("drm device link");
        std::os::unix::fs::symlink("../../../bus/pci", gpu_dev.join("subsystem")).expect("subsys link");
        std::os::unix::fs::symlink(
            "../../devices/pci0000:00/0000:00:02.0/drm/renderD128",
            fake_sys.join("dev/char/226:128"),
        )
        .expect("char 226:128 link");
        // Non-DRM char device (e.g. input/tty) must be skipped.
        std::os::unix::fs::symlink("../../devices/virtual/dmi/id", fake_sys.join("dev/char/10:99"))
            .expect("non-drm char link");

        let mut probe = Command::new(&fake_bwrap);
        add_scoped_sysfs_binds(&mut probe, &fake_sys);
        let pargs: Vec<String> = probe.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let joined = pargs.join(" ");
        assert!(joined.contains("/sys/devices/pci0000:00/0000:00:02.0/vendor"));
        assert!(joined.contains("/sys/devices/pci0000:00/0000:00:02.0/drm/renderD128/uevent"));
        assert!(joined.contains("/sys/dev/char/226:128"));
        assert!(joined.contains("/sys/bus/pci"));
        assert!(joined.contains("/sys/devices/system/cpu/online"));
        for forbidden in ["address", "wlan0", "nvme", "serial", "dmi", "product_uuid", "/config", "edid", "10:99"] {
            assert!(!joined.contains(forbidden), "scoped sysfs must never expose '{forbidden}': {joined}");
        }

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sandbox_isolates_network_and_host_loopback_for_offline_and_online_apks() {
        let dirs = temp_dirs("net-isolation");
        let pkg = "org.example.netapp";
        let apk = installed_apk_path(&dirs, pkg);
        fs::create_dir_all(apk.parent().expect("apk parent")).expect("mkdir apk parent");
        fs::write(&apk, b"PK\x03\x04stub").expect("write apk");

        let fake_bwrap = dirs.home.join("fake-bwrap");
        let fake_pasta = dirs.home.join("fake-pasta");
        let missing_pasta = dirs.home.join("missing-pasta");
        fs::write(&fake_bwrap, b"#!/bin/sh\n").expect("write fake bwrap");
        fs::write(&fake_pasta, b"#!/bin/sh\n").expect("write fake pasta");

        // 1. Offline APK (no android.permission.INTERNET) -> bwrap --unshare-net directly, no pasta required.
        let offline_cmd = build_atl_sandbox_command_with_bins(
            &dirs,
            pkg,
            &apk,
            &[],
            None,
            None,
            None,
            None,
            &[],
            None,
            &fake_bwrap,
            &missing_pasta,
        )
        .expect("offline apk sandbox")
        .cmd;
        assert_eq!(offline_cmd.get_program(), fake_bwrap.as_os_str());
        let offline_argv: Vec<String> = offline_cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(
            offline_argv.contains(&"--unshare-net".to_owned()),
            "offline APKs must unshare the network namespace directly"
        );

        // 2. Online APK (android.permission.INTERNET) MUST fail closed if pasta is missing (never share host loopback).
        let internet_perms = vec!["android.permission.INTERNET".to_owned()];
        let err = build_atl_sandbox_command_with_bins(
            &dirs,
            pkg,
            &apk,
            &[],
            None,
            None,
            None,
            None,
            &internet_perms,
            None,
            &fake_bwrap,
            &missing_pasta,
        )
        .expect_err("online APK without pasta must fail closed");
        assert!(!err.contains("pasta") && !err.contains("bwrap"), "user error must avoid internal tool jargon: {err}");

        // 3. Online APK with pasta present wraps bwrap inside a loopback-isolated pasta netns.
        let stage_dir = dirs.home.join("stage");
        fs::create_dir_all(&stage_dir).expect("mkdir stage");
        assert!(
            prepare_pasta_resolv_conf(&stage_dir, "search lan\nnameserver 10.10.11.1\n")
                .expect("direct resolv")
                .is_none(),
            "non-loopback host resolv.conf needs no rewrite"
        );
        let rewritten_resolv = prepare_pasta_resolv_conf(
            &stage_dir,
            "# systemd-resolved stub\nsearch ivettnet\nnameserver 127.0.0.53\nnameserver ::1\noptions edns0\n",
        )
        .expect("stub resolv")
        .expect("loopback stub resolv.conf must be rewritten");
        let rewritten_text = fs::read_to_string(&rewritten_resolv).expect("read rewritten resolv");
        assert!(rewritten_text.contains("search ivettnet"));
        assert!(rewritten_text.contains("options edns0"));
        assert!(rewritten_text.contains(&format!("nameserver {PASTA_DNS_FORWARD_ADDR}")));
        assert!(!rewritten_text.contains("127.0.0.53"));
        assert!(!rewritten_text.contains("::1"));

        let online_cmd = build_atl_sandbox_command_with_bins(
            &dirs,
            pkg,
            &apk,
            &[],
            None,
            None,
            None,
            None,
            &internet_perms,
            Some(&rewritten_resolv),
            &fake_bwrap,
            &fake_pasta,
        )
        .expect("online apk sandbox")
        .cmd;
        assert_eq!(online_cmd.get_program(), fake_pasta.as_os_str());
        let online_argv: Vec<String> = online_cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(online_argv.contains(&"--pass-fds".to_owned()));
        assert!(online_argv.contains(&"--no-pidns".to_owned()));
        assert!(online_argv.contains(&"--config-net".to_owned()));
        assert!(online_argv.windows(2).any(|w| w[0] == "--map-host-loopback" && w[1] == "none"));
        assert!(online_argv.contains(&"--no-map-gw".to_owned()));
        assert!(online_argv.windows(2).any(|w| w[0] == "-t" && w[1] == "none"));
        assert!(online_argv.windows(2).any(|w| w[0] == "-u" && w[1] == "none"));
        assert!(online_argv.windows(2).any(|w| w[0] == "-T" && w[1] == "none"));
        assert!(online_argv.windows(2).any(|w| w[0] == "-U" && w[1] == "none"));
        assert!(online_argv.windows(2).any(|w| w[0] == "--dns-forward" && w[1] == PASTA_DNS_FORWARD_ADDR));
        assert!(online_argv.windows(2).any(|w| w[0] == "--" && w[1] == fake_bwrap.to_string_lossy()));
        assert!(!online_argv.contains(&"--unshare-net".to_owned()));
        assert!(online_argv.windows(3).any(|w| {
            w[0] == "--ro-bind" && w[1] == rewritten_resolv.to_string_lossy() && w[2] == "/etc/resolv.conf"
        }));
        assert!(!online_argv.windows(2).any(|w| w[0] == "--ro-bind-try" && w[1] == "/etc/resolv.conf"));

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn uninstall_unlinks_app_planted_symlinks_without_touching_host_targets() {
        let dirs = temp_dirs("uninstall-symlink-escape");
        let pkg = "com.malicious.symlinkapp";
        let victim_dir = dirs.home.join("victim-docs");
        let victim_sub = victim_dir.join("nested");
        fs::create_dir_all(&victim_sub).expect("mkdir victim");
        let victim_file = victim_sub.join("precious.txt");
        fs::write(&victim_file, b"do not delete").expect("write victim");
        fs::set_permissions(&victim_file, fs::Permissions::from_mode(0o400)).expect("chmod victim");
        let victim_standalone = dirs.home.join("standalone.txt");
        fs::write(&victim_standalone, b"keep me").expect("write standalone");
        fs::set_permissions(&victim_standalone, fs::Permissions::from_mode(0o400)).expect("chmod standalone");

        let data_dir = app_data_dir(&dirs, pkg);
        let ro_sub = data_dir.join("locked-sub");
        let cache_dir = app_art_cache_dir(&dirs, pkg);
        fs::create_dir_all(&ro_sub).expect("mkdir ro_sub");
        fs::create_dir_all(&cache_dir).expect("mkdir cache");
        std::os::unix::fs::symlink(&victim_dir, data_dir.join("wipe")).expect("symlink wipe");
        std::os::unix::fs::symlink(&victim_dir, ro_sub.join("nested-wipe")).expect("symlink nested wipe");
        std::os::unix::fs::symlink(&victim_standalone, cache_dir.join("cache-link")).expect("symlink cache");
        std::os::unix::fs::symlink("/nonexistent/dangling/path", data_dir.join("dangling")).expect("symlink dangling");
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o500)).expect("chmod ro_sub");

        uninstall_android_app(&dirs, pkg).expect("uninstall");

        assert!(!data_dir.exists() && fs::symlink_metadata(&data_dir).is_err(), "app data dir must be removed");
        assert!(!cache_dir.exists() && fs::symlink_metadata(&cache_dir).is_err(), "art cache dir must be removed");
        assert!(victim_dir.is_dir(), "host symlink target dir must remain untouched");
        assert_eq!(fs::read(&victim_file).expect("victim file intact"), b"do not delete");
        assert_eq!(
            fs::metadata(&victim_file).expect("victim perms").permissions().mode() & 0o777,
            0o400,
            "victim file permissions must not be altered"
        );
        assert_eq!(fs::read(&victim_standalone).expect("standalone intact"), b"keep me");
        assert_eq!(
            fs::metadata(&victim_standalone).expect("standalone perms").permissions().mode() & 0o777,
            0o400,
            "standalone file permissions must not be altered"
        );

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn migrates_legacy_waydroid_apks_and_splits_before_listing_or_launch() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let dirs = temp_dirs("waydroid-migration");
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("mkdir work");
        let (key_a, cert_a) = gen_test_signer(&work, "legacy-a10");
        let (key_b, cert_b) = gen_test_signer(&work, "legacy-a11");

        // 1. Android 10 layout: `waydroid/data/app/org.legacy.ten-abc123/base.apk` + companion split.
        let a10_pkg = "org.legacy.ten";
        let a10_dir = legacy_waydroid_apps_dir(&dirs).join(format!("{a10_pkg}-abc123=="));
        fs::create_dir_all(&a10_dir).expect("mkdir a10");
        make_v1_signed_apk_with_package(&work, &a10_dir.join("base.apk"), &key_a, &cert_a, b"a10-base", Some(a10_pkg));
        make_v1_signed_apk_with_package(
            &work,
            &a10_dir.join("split_config.en.apk"),
            &key_a,
            &cert_a,
            b"a10-en",
            Some(a10_pkg),
        );

        // 2. Android 11+ layout: `waydroid/data/app/~~randdir/org.legacy.eleven-xyz/base.apk` + split + OBB.
        let a11_pkg = "org.legacy.eleven";
        let a11_dir = legacy_waydroid_apps_dir(&dirs).join("~~rand11").join(format!("{a11_pkg}-xyz999=="));
        fs::create_dir_all(&a11_dir).expect("mkdir a11");
        make_v1_signed_apk_with_package(&work, &a11_dir.join("base.apk"), &key_b, &cert_b, b"a11-base", Some(a11_pkg));
        make_v1_signed_apk_with_package(
            &work,
            &a11_dir.join("split_config.x86_64.apk"),
            &key_b,
            &cert_b,
            b"a11-x86",
            Some(a11_pkg),
        );
        let legacy_obb_dir = legacy_waydroid_obb_dir(&dirs, a11_pkg);
        fs::create_dir_all(&legacy_obb_dir).expect("mkdir obb");
        fs::write(legacy_obb_dir.join("main.1.org.legacy.eleven.obb"), b"obb-bytes").expect("write obb");

        // Private app data (Android 10 `data/data/<pkg>`, Android 11+ `data/user/0/<pkg>`) + scoped external files.
        let a10_priv = dirs.data_home.join("waydroid/data/data").join(a10_pkg);
        fs::create_dir_all(a10_priv.join("files/sub")).expect("mkdir a10 files");
        fs::create_dir_all(a10_priv.join("files/usr/bin")).expect("mkdir a10 bin");
        fs::create_dir_all(a10_priv.join("databases")).expect("mkdir a10 dbs");
        fs::create_dir_all(a10_priv.join("shared_prefs")).expect("mkdir a10 prefs");
        fs::create_dir_all(a10_priv.join("cache")).expect("mkdir a10 cache");
        fs::create_dir_all(a10_priv.join("code_cache")).expect("mkdir a10 code_cache");
        fs::write(a10_priv.join("files/sub/note.txt"), b"user-note").expect("write note");
        let a10_tool = a10_priv.join("files/usr/bin/tool");
        fs::write(&a10_tool, b"#!/bin/sh\necho ok\n").expect("write executable tool");
        fs::set_permissions(&a10_tool, fs::Permissions::from_mode(0o4755)).expect("chmod tool");
        fs::write(a10_priv.join("databases/app.db"), b"sqlite-bytes").expect("write db");
        fs::write(a10_priv.join("shared_prefs/prefs.xml"), b"<map/>").expect("write prefs");
        fs::write(a10_priv.join("cache/ephemeral.tmp"), b"skip-me").expect("write cache");
        fs::write(a10_priv.join("code_cache/oat.dex"), b"skip-oat").expect("write code_cache");

        let a11_user0 = dirs.data_home.join("waydroid/data/user/0").join(a11_pkg);
        fs::create_dir_all(a11_user0.join("shared_prefs")).expect("mkdir a11 prefs");
        fs::create_dir_all(a11_user0.join("files")).expect("mkdir a11 priv files");
        fs::write(a11_user0.join("shared_prefs/settings.xml"), b"<settings/>").expect("write a11 prefs");
        fs::write(a11_user0.join("files/settings.json"), b"private-settings").expect("write a11 priv json");
        let a11_ext_files = legacy_waydroid_external_files_dir(&dirs, a11_pkg);
        fs::create_dir_all(&a11_ext_files).expect("mkdir a11 ext files");
        fs::write(a11_ext_files.join("savegame.dat"), b"save-42").expect("write ext file");
        fs::write(a11_ext_files.join("settings.json"), b"external-settings").expect("write a11 ext json");

        // Pre-existing desktop launcher from pre-0.2.12 upgrade + stray Waydroid.desktop leak.
        let apps_dir = dirs.data_home.join("applications");
        fs::create_dir_all(&apps_dir).expect("mkdir apps");
        fs::write(app_desktop_path(&dirs, a10_pkg), "[Desktop Entry]\nName=Legacy Ten\n").expect("write desktop");
        fs::write(apps_dir.join("waydroid.org.legacy.ten.desktop"), "[Desktop Entry]\n").expect("write leak");

        // Plant symlinks inside legacy Waydroid app & data trees — must NEVER be followed or copied.
        let external_dir = dirs.home.join("external-safe");
        fs::create_dir_all(&external_dir).expect("mkdir external");
        fs::write(external_dir.join("keep.txt"), b"safe").expect("write external");
        std::os::unix::fs::symlink(&external_dir, legacy_waydroid_apps_dir(&dirs).join("escape-link"))
            .expect("symlink escape");
        std::os::unix::fs::symlink(external_dir.join("keep.txt"), a10_priv.join("files/stolen.txt"))
            .expect("symlink data escape");

        // Calling `list_installed_android_apps` migrates both apps, splits, OBBs, and user data automatically!
        let listed = list_installed_android_apps(&dirs);
        let listed_pkgs: Vec<&str> = listed.iter().map(|a| a.package_name.as_str()).collect();
        assert!(listed_pkgs.contains(&a10_pkg), "Android 10 app must be migrated and listed: {listed_pkgs:?}");
        assert!(listed_pkgs.contains(&a11_pkg), "Android 11+ app must be migrated and listed: {listed_pkgs:?}");
        assert!(installed_apk_path(&dirs, a10_pkg).is_file());
        assert_eq!(installed_split_apk_paths(&dirs, a10_pkg).len(), 1);
        assert!(app_signer_path(&dirs, a10_pkg).is_file());
        assert!(app_integrity_path(&dirs, a10_pkg).is_file());
        assert!(installed_apk_path(&dirs, a11_pkg).is_file());
        assert_eq!(installed_split_apk_paths(&dirs, a11_pkg).len(), 1);
        assert!(app_obb_dir(&dirs, a11_pkg).join("main.1.org.legacy.eleven.obb").is_file());
        // Verify private files, databases, shared_prefs, and scoped external files migrated cleanly!
        let a10_data = app_data_dir(&dirs, a10_pkg);
        assert_eq!(fs::read(a10_data.join("files/sub/note.txt")).expect("migrated note"), b"user-note");
        assert_eq!(fs::read(a10_data.join("databases/app.db")).expect("migrated db"), b"sqlite-bytes");
        assert_eq!(fs::read(a10_data.join("shared_prefs/prefs.xml")).expect("migrated prefs"), b"<map/>");
        assert!(!a10_data.join("cache").exists(), "ephemeral cache must not be migrated");
        assert!(!a10_data.join("code_cache").exists(), "ephemeral code_cache must not be migrated");
        assert!(!a10_data.join("files/stolen.txt").exists(), "symlinks inside legacy data must never be followed");
        // Migrated user data must stay owner-only writable (`0o600`), while private executables
        // preserve owner-only execute (`0o700`) with group/other and setuid/setgid bits stripped.
        let db_mode = fs::metadata(a10_data.join("databases/app.db")).expect("db meta").permissions().mode() & 0o7777;
        assert_eq!(db_mode, 0o600);
        let tool_mode =
            fs::metadata(a10_data.join("files/usr/bin/tool")).expect("tool meta").permissions().mode() & 0o7777;
        assert_eq!(tool_mode, 0o700, "owner +x must be preserved while stripping setuid/group/other bits");
        let a11_data = app_data_dir(&dirs, a11_pkg);
        let a11_ext_dest = app_external_files_dir(&dirs, a11_pkg);
        assert_eq!(fs::read(a11_data.join("shared_prefs/settings.xml")).expect("a11 prefs"), b"<settings/>");
        assert_eq!(
            fs::read(a11_data.join("files/settings.json")).expect("a11 private settings.json"),
            b"private-settings"
        );
        assert_eq!(fs::read(a11_ext_dest.join("savegame.dat")).expect("a11 ext save"), b"save-42");
        assert_eq!(
            fs::read(a11_ext_dest.join("settings.json")).expect("a11 external settings.json"),
            b"external-settings",
            "private and external files with identical relative names must stay separate"
        );
        // Re-running data migration must copy missing files atomically via NeoDesk's separate
        // staging namespace, preserve legitimate app files regardless of filename (even matching
        // `.neodesk-mig-*.tmp`), and never overwrite newer runtime data.
        let app_named_tmp = a11_ext_dest.join(".neodesk-mig-backup.tmp");
        fs::write(&app_named_tmp, b"legitimate-app-file").expect("write app-named tmp");
        let abandoned_stage = migration_file_stage_dir(&dirs).join("run-999999-1");
        fs::create_dir_all(&abandoned_stage).expect("mkdir abandoned stage");
        fs::write(abandoned_stage.join("file-999999-1.tmp"), b"abandoned-partial").expect("write abandoned");
        fs::write(a11_ext_dest.join("keep_new.dat"), b"newer-data").expect("write newer");
        fs::write(a11_ext_files.join("keep_new.dat"), b"older-legacy").expect("write older");
        fs::write(a11_ext_files.join("recovered.dat"), b"recovered-data").expect("write recovered");
        migrate_legacy_waydroid_app_data(&dirs, a11_pkg).expect("idempotent data migration");
        assert_eq!(
            fs::read(&app_named_tmp).expect("app file with .neodesk-mig-*.tmp name must never be deleted"),
            b"legitimate-app-file"
        );
        assert_eq!(fs::read(a11_ext_dest.join("keep_new.dat")).expect("preserve newer"), b"newer-data");
        assert_eq!(fs::read(a11_ext_dest.join("recovered.dat")).expect("copy missing"), b"recovered-data");

        // Exceeding byte budget during copy must NOT leave any partial destination or temp file behind!
        let oversized_src = a11_ext_files.join("oversized.bin");
        let oversized_dst = a11_ext_dest.join("oversized.bin");
        fs::write(&oversized_src, b"1234567890abcdef").expect("write oversized");
        let test_stage = allocate_migration_file_stage_dir(&dirs).expect("alloc test stage");
        let mut tiny_budget = DataMigrationBudget { remaining_files: 5, remaining_bytes: 4 };
        assert!(copy_user_data_file_nofollow(&oversized_src, &oversized_dst, &test_stage.0, &mut tiny_budget).is_err());
        assert!(!oversized_dst.exists(), "failed copy must never publish a partial destination file");
        assert!(
            fs::read_dir(&test_stage.0).expect("read test stage").next().is_none(),
            "failed copy must clean up its staged temp file"
        );
        drop(test_stage);

        // Failed data migration must propagate error and retain the legacy APK dir for retry,
        // then succeed cleanly once the destination becomes writable again.
        let retry_pkg = "org.legacy.retry";
        let retry_dir = legacy_waydroid_apps_dir(&dirs).join(format!("{retry_pkg}-retry1=="));
        fs::create_dir_all(&retry_dir).expect("mkdir retry");
        make_v1_signed_apk_with_package(
            &work,
            &retry_dir.join("base.apk"),
            &key_a,
            &cert_a,
            b"retry-base",
            Some(retry_pkg),
        );
        let retry_priv = dirs.data_home.join("waydroid/data/data").join(retry_pkg).join("files");
        fs::create_dir_all(&retry_priv).expect("mkdir retry priv");
        fs::write(retry_priv.join("important.db"), b"keep-me").expect("write important");
        // Pre-seed read-only subdir so first migration attempt fails mid-transfer after APK install.
        let retry_dest_files = app_data_dir(&dirs, retry_pkg).join("files");
        // Install APK first via normal path, then test retry failure on already-installed branch.
        let retry_base_apk = retry_dir.join("base.apk");
        let _ = install_android_package_only(&dirs, &retry_base_apk, &|_| {}).expect("pre-install retry");
        fs::create_dir_all(&retry_dest_files).expect("mkdir retry dest files");
        fs::set_permissions(&retry_dest_files, fs::Permissions::from_mode(0o500)).expect("ro dest files");
        migrate_legacy_waydroid_apps(&dirs);
        assert!(retry_dir.exists(), "legacy dir MUST be retained when data migration fails on already-installed app");
        assert!(!retry_dest_files.join("important.db").exists());
        fs::set_permissions(&retry_dest_files, fs::Permissions::from_mode(0o700)).expect("rw dest files");
        migrate_legacy_waydroid_apps(&dirs);
        assert!(!abandoned_stage.exists(), "abandoned staging dir in NeoDesk namespace must be pruned");
        assert!(!retry_dir.exists(), "legacy dir must be cleaned once retry data migration succeeds");
        assert_eq!(fs::read(retry_dest_files.join("important.db")).expect("retried data"), b"keep-me");

        // Unreadable legacy private-data directory (e.g. Android UID permissions `0o000`) MUST
        // propagate an error instead of returning Ok(()) and deleting the legacy APK directory!
        let locked_pkg = "org.legacy.locked";
        let locked_dir = legacy_waydroid_apps_dir(&dirs).join(format!("{locked_pkg}-lock1=="));
        fs::create_dir_all(&locked_dir).expect("mkdir locked");
        make_v1_signed_apk_with_package(
            &work,
            &locked_dir.join("base.apk"),
            &key_b,
            &cert_b,
            b"locked-base",
            Some(locked_pkg),
        );
        let locked_parent = dirs.data_home.join("waydroid/data/data");
        let locked_priv = locked_parent.join(locked_pkg);
        let locked_dbs = locked_priv.join("databases");
        fs::create_dir_all(&locked_dbs).expect("mkdir locked dbs");
        fs::write(locked_dbs.join("secret.db"), b"locked-db-bytes").expect("write locked db");
        // (a0) Unreadable `waydroid/data/data` parent directory (`0o000`).
        fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o000)).expect("chmod 000 parent");
        migrate_legacy_waydroid_apps(&dirs);
        fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o700)).expect("chmod 700 parent");
        assert!(locked_dir.exists(), "legacy APK dir MUST be retained when data/data parent is unreadable");
        assert!(!app_data_dir(&dirs, locked_pkg).join("databases/secret.db").exists());
        // (a) Unreadable package root data directory (`0o000`) MUST also block launches of `locked_pkg`
        //     without blocking unrelated installed packages like `a10_pkg`!
        fs::set_permissions(&locked_priv, fs::Permissions::from_mode(0o000)).expect("chmod 000 priv");
        let blocked_err = ensure_package_legacy_migration_complete(&dirs, locked_pkg)
            .expect_err("incomplete migration MUST block launching the affected package");
        assert!(!blocked_err.to_ascii_lowercase().contains("waydroid"), "Rule R8 clean error: {blocked_err}");
        assert!(
            ensure_package_legacy_migration_complete(&dirs, a10_pkg).is_ok(),
            "unrelated installed package MUST NOT be blocked by another package's pending migration"
        );
        assert!(
            launch_android_app(&dirs, locked_pkg).is_err(),
            "launch_android_app must refuse launch while target package migration is incomplete"
        );
        assert!(
            launch_android_app_supervised(&dirs, locked_pkg).is_err(),
            "launch_android_app_supervised must refuse launch while target package migration is incomplete"
        );
        assert!(locked_dir.exists(), "legacy APK dir MUST be retained when private data root is unreadable");
        assert!(!app_data_dir(&dirs, locked_pkg).join("databases/secret.db").exists());
        // (b) Readable root, unreadable nested `databases` subdirectory (`0o000`).
        fs::set_permissions(&locked_priv, fs::Permissions::from_mode(0o700)).expect("chmod 700 priv");
        fs::set_permissions(&locked_dbs, fs::Permissions::from_mode(0o000)).expect("chmod 000 dbs");
        assert!(ensure_package_legacy_migration_complete(&dirs, locked_pkg).is_err());
        assert!(locked_dir.exists(), "legacy APK dir MUST be retained when nested data subdir is unreadable");
        assert!(!app_data_dir(&dirs, locked_pkg).join("databases/secret.db").exists());
        // (c) Restore readability -> retry migrates the data, cleans up legacy APK dir, and unblocks launch!
        fs::set_permissions(&locked_dbs, fs::Permissions::from_mode(0o700)).expect("chmod 700 dbs");
        ensure_package_legacy_migration_complete(&dirs, locked_pkg)
            .expect("launch gate must pass once migration succeeds");
        assert!(!locked_dir.exists(), "legacy APK dir must be cleaned once unreadable data dir becomes readable");
        assert_eq!(
            fs::read(app_data_dir(&dirs, locked_pkg).join("databases/secret.db")).expect("migrated locked db"),
            b"locked-db-bytes"
        );
        assert!(load_app_machine_id(&dirs, a10_pkg).is_some(), "migrated a10 must get scoped machine-id");
        assert!(load_app_machine_id(&dirs, a11_pkg).is_some(), "migrated a11 must get scoped machine-id");
        assert_ne!(
            load_app_machine_id(&dirs, a10_pkg),
            load_app_machine_id(&dirs, a11_pkg),
            "migrated apps must get distinct scoped machine-ids"
        );
        assert!(!apps_dir.join("waydroid.org.legacy.ten.desktop").exists(), "legacy leak must be scrubbed");
        assert!(!a10_dir.exists(), "migrated Android 10 legacy dir must be cleaned");
        assert!(!a11_dir.exists(), "migrated Android 11+ legacy dir must be cleaned");
        assert_eq!(fs::read(external_dir.join("keep.txt")).expect("external safe"), b"safe");

        // Both migrated apps must pass full launch cryptographic & integrity verification!
        for pkg in [a10_pkg, a11_pkg] {
            let apk = installed_apk_path(&dirs, pkg);
            let splits = installed_split_apk_paths(&dirs, pkg);
            let verified =
                stage_and_verify_installed_package_for_launch(&dirs, pkg, &apk, &splits).expect("migrated launch ok");
            assert_eq!(verified.staged_splits.len(), 1);
            assert!(
                verified.staged_base_apk.starts_with(launch_stage_root_dir(&dirs)),
                "launch staging must live beside _installed_apks_, never in RAM-limited XDG_RUNTIME_DIR"
            );
        }

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn launch_staging_uses_disk_store_and_prunes_dead_launch_dirs_preserving_live() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let mut dirs = temp_dirs("launch-stage-gc");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt.clone());
        let work = dirs.home.join("work");
        fs::create_dir_all(&work).expect("mkdir work");
        let (key, cert) = gen_test_signer(&work, "stage-dev");
        let pkg = "org.example.stagegc";
        let apk_in = work.join("stagegc.apk");
        make_v1_signed_apk_with_package(&work, &apk_in, &key, &cert, b"stage-payload", Some(pkg));
        let info = install_android_package_only(&dirs, &apk_in, &|_| {}).expect("install");
        assert_eq!(info.package_name, pkg);
        let inst_apk = installed_apk_path(&dirs, pkg);

        // Seed stale launch dirs from dead processes in BOTH `.launch-stage` (with unlocked `.alive`)
        // and legacy `$XDG_RUNTIME_DIR` (without `.alive`, dead PID 99999999).
        let stage_root = launch_stage_root_dir(&dirs);
        let dead_disk_dir = stage_root.join("neodesk-android-launch-99999998-1");
        fs::create_dir_all(&dead_disk_dir).expect("mkdir dead disk");
        fs::write(dead_disk_dir.join(".alive"), b"").expect("write unlocked alive");
        fs::write(dead_disk_dir.join("stale.apk"), b"stale").expect("write stale apk");
        let dead_rt_dir = rt.join("neodesk-android-launch-99999999-2");
        fs::create_dir_all(&dead_rt_dir).expect("mkdir dead rt");
        fs::write(dead_rt_dir.join("stale.apk"), b"stale-rt").expect("write stale rt apk");
        let dead_wl_dir = rt.join("neodesk-android-wl-neodesk-android-99999999-3");
        let dead_pa_dir = rt.join("neodesk-android-pa-neodesk-android-99999999-3");
        let dead_fp_dir = rt.join(".flatpak/neodesk-android-99999999-3");
        let live_wl_dir = rt.join(format!("neodesk-android-wl-neodesk-android-{}-99", std::process::id()));
        for d in [&dead_wl_dir, &dead_pa_dir, &dead_fp_dir, &live_wl_dir] {
            fs::create_dir_all(d).expect("mkdir proxy dir");
        }

        // Launch 1: stages onto disk store and cleans up all dead dirs while preserving live PID dirs.
        let live1 = stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &[]).expect("live1");
        assert!(live1.staged_base_apk.starts_with(&stage_root));
        assert!(!live1.staged_base_apk.starts_with(&rt));
        assert!(!dead_disk_dir.exists(), "dead .launch-stage dir must be pruned");
        assert!(!dead_rt_dir.exists(), "legacy dead XDG_RUNTIME_DIR launch dir must be pruned");
        assert!(!dead_wl_dir.exists(), "dead Wayland proxy dir must be pruned");
        assert!(!dead_pa_dir.exists(), "dead PulseAudio proxy dir must be pruned");
        assert!(!dead_fp_dir.exists(), "dead flatpak proxy dir must be pruned");
        assert!(live_wl_dir.exists(), "live PID Wayland proxy dir must never be pruned");

        // Launch 2 while Launch 1 is still alive: MUST preserve Launch 1's locked stage dir.
        let live2 = stage_and_verify_installed_package_for_launch(&dirs, pkg, &inst_apk, &[]).expect("live2");
        assert!(live1.staged_base_apk.is_file(), "live launcher stage dir must never be pruned");
        assert!(live2.staged_base_apk.is_file());
        let p1 = live1.stage_guard.0.clone();
        let p2 = live2.stage_guard.0.clone();
        drop(live1);
        drop(live2);
        assert!(!p1.exists() && !p2.exists(), "dropping live launch guards must remove stage dirs");

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn sandbox_isolates_kernel_session_keyring_and_blocks_keyctl_syscalls() {
        if !Path::new(BWRAP_BIN).is_file() || !Path::new("/usr/bin/python3").is_file() {
            return;
        }
        let mut dirs = temp_dirs("keyring-seccomp");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt);
        let pkg = "org.example.keyringtest";
        let apk = installed_apk_path(&dirs, pkg);
        fs::create_dir_all(apk.parent().expect("apk parent")).expect("mkdir apk parent");
        fs::write(&apk, b"PK\x03\x04stub").expect("write apk");

        // Verify `build_atl_sandbox_command` attaches `--seccomp <fd>` in its argv.
        let built = build_atl_sandbox_command(&dirs, pkg, &apk, &[], None, None, None, None, &[], None).expect("build");
        let argv: Vec<String> = built.cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(argv.windows(2).any(|w| w[0] == "--seccomp" && w[1].parse::<i32>().is_ok()));
        drop(built);

        // Execute a real `bwrap --seccomp <fd>` child with our exact seccomp filter and
        // `KEYCTL_JOIN_SESSION_KEYRING` `pre_exec` hook, proving all 3 keyring syscalls fail with EPERM.
        let seccomp_file = create_keyring_seccomp_filter_file(&dirs).expect("seccomp file");
        let seccomp_fd_str = seccomp_file.as_raw_fd().to_string();
        let probe_py = "\
import ctypes, platform
libc = ctypes.CDLL('libc.so.6', use_errno=True)
if platform.machine() == 'aarch64':
    n_add, n_req, n_ctl = 217, 218, 219
else:
    n_add, n_req, n_ctl = 248, 249, 250
r1 = libc.syscall(n_ctl, 0, -3, 0, 0, 0); e1 = ctypes.get_errno()
r2 = libc.syscall(n_add, b'user', b'k', b'v', 1, -3); e2 = ctypes.get_errno()
r3 = libc.syscall(n_req, b'user', b'k', None, -3); e3 = ctypes.get_errno()
print(f'{r1}/{e1} {r2}/{e2} {r3}/{e3}')
";
        let mut cmd = Command::new(BWRAP_BIN);
        cmd.args([
            "--unshare-pid",
            "--unshare-net",
            "--proc",
            "/proc",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--symlink",
            "usr/bin",
            "/bin",
            "--seccomp",
            &seccomp_fd_str,
            "--",
            "/usr/bin/python3",
            "-c",
            probe_py,
        ]);
        attach_keyring_isolation_pre_exec(&mut cmd);
        let output = cmd.output().expect("run bwrap seccomp probe");
        drop(seccomp_file);
        assert!(output.status.success(), "bwrap seccomp probe failed: {}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout.trim(), "-1/1 -1/1 -1/1", "all three keyring syscalls must fail with EPERM(1)");

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn focus_running_android_window_requires_live_supervisor_lock_and_verified_pid_ancestry() {
        let mut dirs = temp_dirs("auth-focus");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt);
        let victim_pkg = "org.example.victimbank";

        // 1. Without a live supervisor holding the lock, `read_verified_running_android_pids` MUST return None.
        assert_eq!(read_verified_running_android_pids(&dirs, victim_pkg), None);

        // 2. Acquire the supervisor exclusive lock and spawn a real child process so `/proc/<pid>/status`
        //    `PPid:` ancestry is verified against the real Linux kernel.
        let lock_path = app_lock_path(&dirs, victim_pkg);
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .expect("open lock");
        let mut lock_guard = Flock::lock(lock_file, FlockArg::LockExclusiveNonblock).expect("flock");
        let mut child = Command::new("/usr/bin/sleep").arg("15").spawn().expect("spawn sleep");
        let my_pid = std::process::id();
        let child_pid = child.id();
        write_lock_owner_pids(&mut lock_guard, my_pid, child_pid);

        assert_eq!(read_verified_running_android_pids(&dirs, victim_pkg), Some((my_pid, child_pid)));

        let make_win = |addr: &str, class: &str, pid: Option<u32>| WireWindow {
            address: addr.to_owned(),
            stable_id: String::new(),
            wm_class: class.to_owned(),
            initial_class: class.to_owned(),
            title: "Window".to_owned(),
            workspace: "1".to_owned(),
            pid,
            monitor: String::new(),
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            floating: false,
            fullscreen: false,
        };

        // 3. Spoofed attacker window advertising the victim's `wm_class` / `initial_class` under an
        //    unrelated PID (PID 1) MUST be ignored; ONLY the kernel-verified sandbox descendant matches.
        let windows = vec![
            make_win("0xattacker", victim_pkg, Some(1)),
            make_win("0xunowned", victim_pkg, None),
            make_win("0xgenuine", "renamed.window", Some(child_pid)),
        ];
        let matched = select_authenticated_android_window(&windows, child_pid).expect("verified window");
        assert_eq!(matched.address, "0xgenuine");

        let spoof_only = vec![make_win("0xattacker", victim_pkg, Some(1))];
        assert!(
            select_authenticated_android_window(&spoof_only, child_pid).is_none(),
            "spoofed client-supplied app_id with unverified PID must never be focused"
        );

        // 4. Clearing & dropping the lock causes verification to return None again.
        let _ = child.kill();
        let _ = child.wait();
        clear_lock_owner_pids(&mut lock_guard);
        drop(lock_guard);
        assert_eq!(read_verified_running_android_pids(&dirs, victim_pkg), None);

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn pick_base_apk_prefers_bundletool_base_master_and_manifest_non_split_over_sorted_splits() {
        let dirs = temp_dirs("bundletool-base");
        let splits_dir = dirs.home.join("splits");
        fs::create_dir_all(&splits_dir).expect("mkdir splits");
        // 1. Filename fallback: `base-en.apk` sorts BEFORE `base-master.apk`.
        let en_split = splits_dir.join("base-en.apk");
        let master = splits_dir.join("base-master.apk");
        fs::write(&en_split, b"PK\x03\x04en-split").expect("write en");
        fs::write(&master, b"PK\x03\x04master").expect("write master");
        let sorted = vec![en_split, master.clone()];
        assert_eq!(
            pick_base_apk(&sorted, ""),
            Some(master),
            "bundletool base-master.apk must be chosen over alphabetically earlier base-en.apk"
        );

        // 2. Real manifest `@split` inspection: even when neither APK uses a canonical `base*.apk`
        //    filename, the split APK declaring `manifest/@split="config.en"` MUST be skipped in favor
        //    of the real base APK whose `manifest/@split` is absent.
        if Path::new(BSDTAR).is_file() {
            let pkg = "org.example.splitcheck";
            let make_zip_apk = |name: &str, axml: &[u8]| -> PathBuf {
                let stage = dirs.home.join(format!("stage-{name}"));
                fs::create_dir_all(&stage).expect("mkdir stage");
                fs::write(stage.join("AndroidManifest.xml"), axml).expect("write manifest");
                let out = splits_dir.join(name);
                let st = Command::new(BSDTAR)
                    .args(["--format", "zip", "-cf"])
                    .arg(&out)
                    .arg("-C")
                    .arg(&stage)
                    .arg("AndroidManifest.xml")
                    .status()
                    .expect("zip apk");
                assert!(st.success());
                out
            };
            let split_apk = make_zip_apk("a-locale.apk", &make_minimal_axml_with_split(pkg, Some("config.en")));
            let base_apk = make_zip_apk("z-main.apk", &make_minimal_axml_with_split(pkg, None));
            assert_eq!(inspect_apk_manifest(&split_apk).and_then(|m| m.split), Some("config.en".to_owned()));
            assert_eq!(inspect_apk_manifest(&base_apk).and_then(|m| m.split), None);
            assert_eq!(
                pick_base_apk(&[split_apk, base_apk.clone()], ""),
                Some(base_apk),
                "manifest non-split base APK must beat alphabetically earlier split APK"
            );
        }

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn migrate_single_portal_grant_never_revokes_old_identity_when_new_grant_fails() {
        let mut revoked_on_fail = false;
        let ok_fail = migrate_single_portal_grant(|| false, || revoked_on_fail = true);
        assert!(!ok_fail);
        assert!(!revoked_on_fail, "failed GrantPermissions MUST preserve existing grants");

        let mut revoked_on_ok = false;
        let ok_pass = migrate_single_portal_grant(|| true, || revoked_on_ok = true);
        assert!(ok_pass);
        assert!(revoked_on_ok, "confirmed GrantPermissions must revoke retired identity");
    }

    #[test]
    fn uninstall_stops_and_reaps_running_authenticated_sandbox_before_deleting_state() {
        let dirs = temp_dirs("uninstall-running");
        let pkg = "org.example.runningmic";
        let apk = installed_apk_path(&dirs, pkg);
        let grants = app_media_grants_path(&dirs, pkg);
        fs::create_dir_all(apk.parent().expect("apk parent")).expect("mkdir apks");
        fs::create_dir_all(grants.parent().expect("grants parent")).expect("mkdir grants");
        fs::write(&apk, b"fake-apk").expect("write apk");
        fs::write(&grants, r#"{"microphone":true}"#).expect("write grants");

        let lock_path = app_lock_path(&dirs, pkg);
        fs::create_dir_all(lock_path.parent().expect("lock parent")).expect("mkdir rt");
        let ready_file = dirs.home.join("supervisor.ready");

        // Spawn a real supervisor subprocess that holds the exclusive flock on `lock_path`, spawns
        // a real sandbox-like child (`sleep 60`), records `supervisor=` and `child=` in the lock
        // file, and only exits + releases the flock AFTER its child has been terminated & reaped.
        let script = r#"
import fcntl, os, subprocess, sys, time
lock_path, ready_path = sys.argv[1], sys.argv[2]
f = open(lock_path, "a+")
os.chmod(lock_path, 0o600)
fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
child = subprocess.Popen(["sleep", "60"])
f.seek(0)
f.truncate()
f.write(f"supervisor={os.getpid()}\nchild={child.pid}\n")
f.flush()
with open(ready_path + ".tmp", "w") as rf:
    rf.write(f"{os.getpid()} {child.pid}\n")
    rf.flush()
os.replace(ready_path + ".tmp", ready_path)
child.wait()
f.seek(0)
f.truncate()
f.flush()
f.close()
"#;
        let mut sup = Command::new("python3")
            .args(["-c", script])
            .arg(&lock_path)
            .arg(&ready_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn simulated supervisor");

        for _ in 0..100 {
            if ready_file.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let ready_txt = fs::read_to_string(&ready_file).expect("supervisor ready");
        let mut parts = ready_txt.split_whitespace();
        let sup_pid: u32 = parts.next().expect("sup pid").parse().expect("parse sup");
        let child_pid: u32 = parts.next().expect("child pid").parse().expect("parse child");
        assert_eq!(sup_pid, sup.id());
        assert_eq!(read_verified_running_android_pids(&dirs, pkg), Some((sup_pid, child_pid)));

        // Uninstall MUST stop and reap the authenticated sandbox BEFORE removing files.
        uninstall_android_app(&dirs, pkg).expect("uninstall running app succeeds");

        let sup_status = sup.wait().expect("reap simulated supervisor");
        assert!(sup_status.success(), "supervisor should exit cleanly once sandbox child terminates");
        let child_alive = kill(Pid::from_raw(i32::try_from(child_pid).expect("i32 pid")), None).is_ok();
        assert!(!child_alive, "sandbox child process MUST be terminated before uninstall returns");
        assert!(!apk.exists(), "installed APK must be removed after sandbox stops");
        assert!(!grants.exists(), "media grants must be removed after sandbox stops");

        // Unrelated PIDs not holding the lock inode must NEVER pass inode verification.
        let lock_meta = fs::metadata(&lock_path).expect("lock meta");
        assert!(
            !process_holds_file_inode(1, lock_meta.dev(), lock_meta.ino()),
            "PID 1 does not hold our lock inode and must never be signaled"
        );

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn uninstall_escalates_to_sigkill_when_sandbox_ignores_sigterm() {
        let dirs = temp_dirs("uninstall-sigkill");
        let pkg = "org.example.stubborn";
        let lock_path = app_lock_path(&dirs, pkg);
        fs::create_dir_all(lock_path.parent().expect("lock parent")).expect("mkdir rt");
        let ready_file = dirs.home.join("stubborn.ready");

        // Simulated malicious sandbox child ignores SIGTERM so uninstall MUST escalate to SIGKILL.
        let script = r#"
import fcntl, os, subprocess, sys
lock_path, ready_path = sys.argv[1], sys.argv[2]
f = open(lock_path, "a+")
os.chmod(lock_path, 0o600)
fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
child = subprocess.Popen(["python3", "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"])
f.seek(0)
f.truncate()
f.write(f"supervisor={os.getpid()}\nchild={child.pid}\n")
f.flush()
with open(ready_path + ".tmp", "w") as rf:
    rf.write(f"{os.getpid()} {child.pid}\n")
    rf.flush()
os.replace(ready_path + ".tmp", ready_path)
child.wait()
f.close()
"#;
        let mut sup = Command::new("python3")
            .args(["-c", script])
            .arg(&lock_path)
            .arg(&ready_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn stubborn supervisor");

        for _ in 0..100 {
            if ready_file.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let ready_txt = fs::read_to_string(&ready_file).expect("stubborn ready");
        let child_pid: u32 = ready_txt.split_whitespace().nth(1).expect("child pid").parse().expect("parse child");

        uninstall_android_app(&dirs, pkg).expect("uninstall escalates to SIGKILL and succeeds");
        let _ = sup.wait();
        let child_alive = kill(Pid::from_raw(i32::try_from(child_pid).expect("i32 pid")), None).is_ok();
        assert!(!child_alive, "SIGTERM-ignoring sandbox child MUST be terminated via SIGKILL escalation");

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn concurrent_installs_of_same_package_serialize_cleanly_without_corrupting_state() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let dirs = temp_dirs("concurrent-install");
        let pkg = "org.example.concurrent";
        let keys_dir = dirs.home.join("keys");
        fs::create_dir_all(&keys_dir).expect("mkdir keys");
        let (key, cert) = gen_test_signer(&keys_dir, "concurrent");

        let make_signed_bundle = |tag: &str, payload: &[u8]| -> PathBuf {
            let stage = dirs.home.join(format!("make-{tag}"));
            let base_dir = stage.join("base_src");
            let split_dir = stage.join("split_src");
            let bundle_dir = stage.join("bundle");
            fs::create_dir_all(&base_dir).expect("mkdir base");
            fs::create_dir_all(&split_dir).expect("mkdir split");
            fs::create_dir_all(&bundle_dir).expect("mkdir bundle");

            let base_apk = bundle_dir.join("base-master.apk");
            let split_apk = bundle_dir.join("base-en.apk");
            make_v1_signed_apk_with_package(&base_dir, &base_apk, &key, &cert, payload, Some(pkg));
            make_v1_signed_apk(&split_dir, &split_apk, &key, &cert, payload);

            let out = dirs.home.join(format!("{tag}.apks"));
            let st = Command::new(BSDTAR)
                .args(["--format", "zip", "-cf"])
                .arg(&out)
                .arg("-C")
                .arg(&bundle_dir)
                .args(["base-master.apk", "base-en.apk"])
                .status()
                .expect("zip apks");
            assert!(st.success());
            out
        };

        let bundle_a = make_signed_bundle("v1", b"payload-version-one-111111111111");
        let bundle_b = make_signed_bundle("v2", b"payload-version-two-222222222222");

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let dirs_a = dirs.clone();
        let dirs_b = dirs.clone();
        let bar_a = std::sync::Arc::clone(&barrier);
        let bar_b = std::sync::Arc::clone(&barrier);

        let t1 = std::thread::spawn(move || {
            bar_a.wait();
            install_android_package_only(&dirs_a, &bundle_a, &|_| {})
        });
        let t2 = std::thread::spawn(move || {
            bar_b.wait();
            install_android_package_only(&dirs_b, &bundle_b, &|_| {})
        });

        let r1 = t1.join().expect("thread 1");
        let r2 = t2.join().expect("thread 2");
        assert!(r1.is_ok(), "concurrent install 1 failed: {r1:?}");
        assert!(r2.is_ok(), "concurrent install 2 failed: {r2:?}");

        // Final on-disk state MUST be self-consistent: base APK, splits, and saved integrity
        // manifest MUST match one coherent version with zero leftover `.tmp` files.
        let installed_base = installed_apk_path(&dirs, pkg);
        let installed_splits = installed_split_apk_paths(&dirs, pkg);
        assert!(installed_base.is_file());
        assert_eq!(installed_splits.len(), 1);
        let actual_integrity = compute_installed_integrity(&installed_base, &installed_splits).expect("integrity");
        let saved_integrity = load_installed_integrity(&dirs, pkg).expect("saved integrity");
        assert_eq!(actual_integrity, saved_integrity, "base APK, splits, and integrity manifest must match coherently");

        let leftovers: Vec<_> = fs::read_dir(installed_apks_dir(&dirs))
            .expect("read store")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files found: {leftovers:?}");

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn prepare_android_install_confirmation_stages_immutable_copy_and_describes_capabilities() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let dirs = temp_dirs("confirm-install");
        let keys_dir = dirs.home.join("keys");
        let src_dir = dirs.home.join("src");
        fs::create_dir_all(&keys_dir).expect("mkdir keys");
        fs::create_dir_all(&src_dir).expect("mkdir src");
        let (key, cert) = gen_test_signer(&keys_dir, "confirmdev");

        // 1. Signed APK produces plain-language capability list, stages an immutable private copy,
        //    and installs nothing when dropped (Cancel).
        let signed_apk = dirs.home.join("helper.apk");
        let work_dir = dirs.home.join("signed_work");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        let pkg = "org.example.nethelper";
        make_v1_signed_apk_with_package(&work_dir, &signed_apk, &key, &cert, b"confirmed-payload-v1", Some(pkg));

        // 1b. A tampered signed APK MUST be rejected before showing any confirmation dialog.
        let tampered_dir = dirs.home.join("tampered_work");
        fs::create_dir_all(&tampered_dir).expect("mkdir tampered");
        let st_ext = Command::new(BSDTAR)
            .args(["-xf"])
            .arg(&signed_apk)
            .arg("-C")
            .arg(&tampered_dir)
            .status()
            .expect("extract signed apk");
        assert!(st_ext.success());
        fs::write(tampered_dir.join("classes.dex"), b"TAMPERED-MALICIOUS-DEX").expect("tamper classes.dex");
        let tampered_apk = dirs.home.join("tampered.apk");
        let st_tamp = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&tampered_apk)
            .arg("-C")
            .arg(&tampered_dir)
            .args(["AndroidManifest.xml", "classes.dex", "META-INF"])
            .status()
            .expect("rezip tampered apk");
        assert!(st_tamp.success());
        assert!(
            prepare_android_install_confirmation(&dirs, &tampered_apk).is_err(),
            "tampered APK signature must fail before confirmation dialog"
        );

        let caps = describe_android_install_capabilities(&[
            "android.permission.INTERNET".to_owned(),
            "android.permission.RECORD_AUDIO".to_owned(),
            "android.permission.REQUEST_INSTALL_PACKAGES".to_owned(),
        ]);
        assert!(caps.iter().any(|c| c.contains("Network access")));
        assert!(caps.iter().any(|c| c.contains("Microphone")));
        assert!(caps.iter().any(|c| c.contains("Request installation of other applications")));

        let pending = prepare_android_install_confirmation(&dirs, &signed_apk).expect("prepare confirmation");
        assert!(!pending.is_update);
        let staged_copy_path = pending.staged_package.clone();
        assert!(staged_copy_path.is_file());
        drop(pending);
        assert!(!staged_copy_path.exists(), "cancelled confirmation must clean staged copy");
        assert!(!installed_apk_path(&dirs, pkg).exists(), "cancelled confirmation must not install APK");

        // 2. Re-prepare, then swap original source file BEFORE confirming -> confirms strictly the
        //    original staged bytes (immune to TOCTOU swap while dialog is open).
        let pending2 = prepare_android_install_confirmation(&dirs, &signed_apk).expect("prepare 2");
        let expected_sha = sha256_file_hex(&pending2.staged_package).expect("sha staged");
        fs::write(&signed_apk, b"ATTACKER-SWAPPED-DURING-DIALOG").expect("swap source");
        let installed =
            install_staged_android_package_only(&dirs, pending2.incoming_guard, &pending2.staged_package, &|_| {})
                .expect("install confirmed staged copy");
        assert_eq!(installed.package_name, pkg);
        let actual_sha = sha256_file_hex(&installed_apk_path(&dirs, pkg)).expect("sha installed");
        assert_eq!(actual_sha, expected_sha, "must install confirmed bytes even if source file swapped");

        // 3. Unsigned update to the now-installed signed app MUST be rejected before confirmation.
        let unsigned_update = dirs.home.join("unsigned-update.apk");
        fs::write(src_dir.join("AndroidManifest.xml"), make_minimal_axml(pkg)).expect("axml");
        let st_uns = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&unsigned_update)
            .arg("-C")
            .arg(&src_dir)
            .arg("AndroidManifest.xml")
            .status()
            .expect("zip unsigned update");
        assert!(st_uns.success());
        assert!(
            prepare_android_install_confirmation(&dirs, &unsigned_update).is_err(),
            "unsigned update to signed app must fail before confirmation dialog"
        );

        remove_readonly_dir_all(&dirs.home);
    }

    fn spawn_simulated_android_supervisor(dirs: &XdgDirs, pkg: &str, tag: &str) -> (Child, u32) {
        let lock_path = app_lock_path(dirs, pkg);
        let ready_file = dirs.home.join(format!("supervisor-{tag}.ready"));
        let script = r#"
import fcntl, os, subprocess, sys
lock_path, ready_path = sys.argv[1], sys.argv[2]
f = open(lock_path, "a+")
os.chmod(lock_path, 0o600)
fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
child = subprocess.Popen(["sleep", "60"])
f.seek(0)
f.truncate()
f.write(f"supervisor={os.getpid()}\nchild={child.pid}\n")
f.flush()
with open(ready_path + ".tmp", "w") as rf:
    rf.write(f"{os.getpid()} {child.pid}\n")
    rf.flush()
os.replace(ready_path + ".tmp", ready_path)
child.wait()
f.close()
"#;
        let sup = Command::new("python3")
            .args(["-c", script])
            .arg(&lock_path)
            .arg(&ready_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn simulated supervisor");
        for _ in 0..100 {
            if ready_file.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let ready_txt = fs::read_to_string(&ready_file).expect("supervisor ready");
        let mut parts = ready_txt.split_whitespace();
        let _sup_pid: u32 = parts.next().expect("sup pid").parse().expect("parse sup");
        let child_pid: u32 = parts.next().expect("child pid").parse().expect("parse child");
        (sup, child_pid)
    }

    #[test]
    fn revoking_media_grant_stops_and_reaps_running_authenticated_sandbox() {
        let mut dirs = temp_dirs("revoke-stops-running");
        let rt = dirs.home.join("run");
        fs::create_dir_all(&rt).expect("mkdir rt");
        dirs.runtime_dir = Some(rt);
        let pkg = "org.example.liveaudio";

        // Grant microphone access first.
        let granted = set_android_media_grant(&dirs, pkg, AndroidMediaFolder::Microphone, true).expect("grant mic");
        assert!(granted.microphone);

        // Simulate a running authenticated sandbox holding the app lock + microphone proxy child.
        let (mut sup, child_pid) = spawn_simulated_android_supervisor(&dirs, pkg, "revoke");

        // Revoking Microphone access MUST stop and reap the running sandbox BEFORE returning.
        let revoked = set_android_media_grant(&dirs, pkg, AndroidMediaFolder::Microphone, false).expect("revoke mic");
        assert!(!revoked.microphone);
        assert!(!load_android_media_grants(&dirs, pkg).microphone);

        let sup_status = sup.wait().expect("reap supervisor");
        assert!(sup_status.success(), "supervisor should exit once sandbox child is stopped");
        let child_alive = kill(Pid::from_raw(i32::try_from(child_pid).expect("i32 pid")), None).is_ok();
        assert!(!child_alive, "sandbox child MUST be stopped before media revocation returns");

        remove_readonly_dir_all(&dirs.home);
    }

    #[test]
    fn updating_installed_apk_and_split_bundle_stops_running_authenticated_sandbox() {
        if !Path::new(BSDTAR).is_file() || !Path::new("/usr/bin/openssl").is_file() {
            return;
        }
        let mut dirs = temp_dirs("update-stops-running");
        let rt = dirs.home.join("run");
        let keys_dir = dirs.home.join("keys");
        let work_dir = dirs.home.join("work");
        fs::create_dir_all(&rt).expect("mkdir rt");
        fs::create_dir_all(&keys_dir).expect("mkdir keys");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        dirs.runtime_dir = Some(rt);
        let pkg = "org.example.liveupdate";
        let (key, cert) = gen_test_signer(&keys_dir, "updatedev");

        // 1. Install signed v1 APK.
        let v1_apk = dirs.home.join("v1.apk");
        make_v1_signed_apk_with_package(&work_dir, &v1_apk, &key, &cert, b"app-v1", Some(pkg));
        install_android_package_only(&dirs, &v1_apk, &|_| {}).expect("install v1");

        // 2. Start a simulated running sandbox for v1, then try a rejected unsigned update first:
        //    failed signature verification MUST NOT kill the running app.
        let (mut sup1, child1) = spawn_simulated_android_supervisor(&dirs, pkg, "apk-upd");
        let unsigned_dir = dirs.home.join("unsigned");
        fs::create_dir_all(&unsigned_dir).expect("mkdir unsigned");
        fs::write(unsigned_dir.join("AndroidManifest.xml"), make_minimal_axml(pkg)).expect("axml");
        let bad_apk = dirs.home.join("unsigned.apk");
        let st_bad = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&bad_apk)
            .arg("-C")
            .arg(&unsigned_dir)
            .arg("AndroidManifest.xml")
            .status()
            .expect("zip unsigned");
        assert!(st_bad.success());
        assert!(install_android_package_only(&dirs, &bad_apk, &|_| {}).is_err());
        assert!(
            kill(Pid::from_raw(i32::try_from(child1).expect("i32")), None).is_ok(),
            "rejected unsigned update must not stop the running app"
        );

        // 3. Valid same-signer single-APK update MUST stop and reap the running sandbox before publish.
        let v2_apk = dirs.home.join("v2.apk");
        make_v1_signed_apk_with_package(&work_dir, &v2_apk, &key, &cert, b"app-v2", Some(pkg));
        let v2_sha = sha256_file_hex(&v2_apk).expect("v2 sha");
        install_android_package_only(&dirs, &v2_apk, &|_| {}).expect("install v2");
        assert!(sup1.wait().expect("reap sup1").success());
        assert!(
            kill(Pid::from_raw(i32::try_from(child1).expect("i32")), None).is_err(),
            "single-APK update must stop running sandbox before publishing"
        );
        assert_eq!(sha256_file_hex(&installed_apk_path(&dirs, pkg)).expect("installed sha"), v2_sha);

        // 4. Valid same-signer split-bundle (.apks) update MUST also stop and reap the running sandbox.
        let (mut sup2, child2) = spawn_simulated_android_supervisor(&dirs, pkg, "split-upd");
        let bundle_src = dirs.home.join("bundle_v3");
        fs::create_dir_all(&bundle_src).expect("mkdir bundle");
        make_v1_signed_apk_with_package(
            &work_dir,
            &bundle_src.join("base.apk"),
            &key,
            &cert,
            b"app-v3-base",
            Some(pkg),
        );
        make_v1_signed_apk_with_package(
            &work_dir,
            &bundle_src.join("split_config.x86_64.apk"),
            &key,
            &cert,
            b"app-v3-split",
            Some(pkg),
        );
        let v3_bundle = dirs.home.join("v3.apks");
        let st_b = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&v3_bundle)
            .arg("-C")
            .arg(&bundle_src)
            .args(["base.apk", "split_config.x86_64.apk"])
            .status()
            .expect("zip v3 bundle");
        assert!(st_b.success());

        install_android_package_only(&dirs, &v3_bundle, &|_| {}).expect("install v3 split bundle");
        assert!(sup2.wait().expect("reap sup2").success());
        assert!(
            kill(Pid::from_raw(i32::try_from(child2).expect("i32")), None).is_err(),
            "split-bundle update must stop running sandbox before publishing"
        );
        assert_eq!(installed_split_apk_paths(&dirs, pkg).len(), 1);

        remove_readonly_dir_all(&dirs.home);
    }
}
