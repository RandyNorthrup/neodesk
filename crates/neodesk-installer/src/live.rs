// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Bare-metal live-ISO disk partitioning, CNSA 2.0 LUKS2 encryption, Btrfs subvolume creation,
//! offline `SquashFS` extraction, unified Limine UEFI+Legacy BIOS installation, and `[multilib]`
//! configuration.
//!
//! Hard-guarded by [`verify_live_iso_environment`] so non-demo writes are refused immediately
//! unless running as `root` inside an actual NeoDesk OS live ISO (`/run/archiso/bootmnt`).

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_pam::pin::{self, DEFAULT_ITERATIONS, PinKind, PinMeta};

use neodesk_core::compositor::hyprland_settings::STATE_FILE as HYPRLAND_SETTINGS_FILE;
use neodesk_core::nvidia::{
    NvidiaDriverBranch, conflicting_driver_packages, detect_nvidia_gpus_in, installed_driver_packages,
    required_driver_branch,
};
use neodesk_core::paths::APP_NAME as NEODESK_APP_NAME;
use serde_json::{Map, Value};

use crate::crypto::{
    DESKTOP_RECOVERY_FILENAME, RecoveryKey, luks2_add_recovery_key_argv, luks2_format_argv,
    render_recovery_key_document, write_recovery_key_file,
};
use crate::disk::{
    BTRFS_MOUNT_OPTS, ESP_SIZE_MIB, FreeSpaceSide, InstallTarget, PartitionPlan, ResizablePartition, ResizeMoveOp,
    TargetKind, format_bytes, parse_lsblk_targets, parse_resizable_partitions, render_fstab,
    render_installed_limine_conf,
};
use crate::hardware::{GpuVendor, detect_gpus_in, gpu_driver_packages_with_nvidia};

/// Marker directory present when booted from a NeoDesk OS / Arch live ISO without `copytoram`.
pub const LIVE_ISO_MARKER: &str = "/run/archiso/bootmnt";
/// All valid live-ISO runtime directories across USB, `copytoram`, NBD PXE, and HTTP PXE boots.
pub const LIVE_ISO_MARKERS: &[&str] =
    &["/run/archiso/bootmnt", "/run/archiso/copytoram", "/run/archiso/httpspace", "/run/archiso/airootfs"];
/// Marker file placed inside the `< 2.0 GiB` Direct Online ISO so target installs automatically
/// download the remaining full-OS packages (dual kernel, `[multilib]` gaming stack, emulators).
pub const ONLINE_ISO_MARKER: &str = "/etc/neodesk-online-iso";
/// Directory inside the `< 2.0 GiB` Direct Online ISO holding the full `neodesk` Arch package
/// so target installs cleanly upgrade `neodesk-live` -> `neodesk` without needing an external repo.
pub const ONLINE_OFFLINE_PKG_DIR: &str = "usr/share/neodesk/offline-pkg";
/// Full-OS packages intentionally omitted from the `< 2.0 GiB` Direct Online Live ISO so the live
/// download stays fast and under GitHub's 2.0 GiB asset limit, then installed automatically onto
/// the target disk during online installation (yielding the exact same OS as the Full Offline ISO).
pub const ONLINE_COMPLETION_PACKAGES: &[&str] = &[
    // Full `neodesk` desktop/media/gaming/console runtime dependencies omitted from `neodesk-live`
    "cabextract",
    "7zip",
    "unzip",
    "innoextract",
    "scx-scheds",
    "gamemode",
    "gamescope",
    "mangohud",
    "cage",
    "qt5-wayland",
    "qt6-wayland",
    "wf-recorder",
    "ffmpeg",
    "ffmpegthumbnailer",
    "gstreamer",
    "gst-plugins-base",
    "gst-plugins-good",
    "gst-plugins-bad",
    "gst-plugins-ugly",
    "gst-libav",
    "gst-plugin-va",
    "gst-plugin-pipewire",
    "libva-utils",
    "libheif",
    "libavif",
    "libjxl",
    "dav1d",
    "x264",
    "x265",
    "libdvdcss",
    "papirus-icon-theme",
    "neodesk-keyring",
    "orca",
    "speech-dispatcher",
    "retroarch",
    "libretro-core-info",
    "libretro-shaders-slang",
    "libretro-mesen",
    "libretro-nestopia",
    "libretro-bsnes",
    "libretro-snes9x",
    "libretro-mgba",
    "libretro-gambatte",
    "libretro-mupen64plus-next",
    "libretro-genesis-plus-gx",
    "libretro-picodrive",
    "libretro-beetle-psx-hw",
    "libretro-beetle-pce-fast",
    "libretro-melonds",
    "libretro-flycast",
    "libretro-ppsspp",
    "libretro-dolphin",
    "libretro-kronos",
    "libretro-mame",
    "libretro-scummvm",
    "wine-neodesk",
    "powershell-neodesk",
    "plangothic-fonts-neodesk",
    "app-fonts-neodesk",
    "wine-mono",
    "wine-gecko",
    "winetricks",
    "ttf-carlito",
    "ttf-caladea",
    "ttf-liberation",
    "noto-fonts",
    "noto-fonts-cjk",
    "ttf-cascadia-code",
    "exfatprogs",
    "xfsprogs",
    "f2fs-tools",
    "cups",
    "cups-browsed",
    "avahi",
    "nss-mdns",
    "sane",
    "sane-airscan",
    "gvfs",
    "gvfs-mtp",
    "gvfs-gphoto2",
    "gvfs-afc",
    "gvfs-smb",
    "gvfs-dnssd",
    "usbmuxd",
    "libimobiledevice",
    "ifuse",
    "android-udev",
    "android-tools",
    "waydroid",
    "python-pyclip",
    "bolt",
    "fwupd",
    "usb_modeswitch",
    "modemmanager",
    "libmbim",
    "libqmi",
    "libfido2",
    "pcsclite",
    "ccid",
    "libwacom",
    "v4l-utils",
    "libgphoto2",
    "gphoto2",
    "ddcutil",
    "openrgb",
    "liquidctl",
    "libratbag",
    "dkms",
    "usbutils",
    "dfu-util",
    "evdi-dkms",
    "displaylink",
    "iw",
    "ethtool",
    "wireless-regdb",
    "wireguard-tools",
    "networkmanager-openvpn",
    "networkmanager-openconnect",
    "networkmanager-strongswan",
    "networkmanager-l2tp",
    "strongswan",
    "networkmanager-vpnc",
    "networkmanager-pptp",
    "dnsmasq",
    "samba",
    "llama-cpp",
    "ggml-vulkan",
    "distcc",
    "sccache",
    "nvme-cli",
    "moonlight-qt",
    "bluez-obex",
    "libldac",
    "libfreeaptx",
    "btrfs-progs",
    "rsync",
    "udisks2",
    "acl",
    "nftables",
    "alsa-utils",
    "hwdata",
    "openxr",
    "pacman-contrib",
    "pciutils",
    "pipewire-alsa",
    "rclone",
    "smartmontools",
    "udftools",
    "unixodbc",
    "vulkan-tools",
    "xcb-util-cursor",
    // Full-ISO dual-kernel (+ DKMS headers), multilib gaming, and standalone emulator suite
    "linux-zen-headers",
    "linux-lts",
    "linux-lts-headers",
    "firewalld",
    "sof-firmware",
    "alsa-firmware",
    "alsa-ucm-conf",
    "rtkit",
    "chromium",
    "pipewire-jack",
    "zram-generator",
    "lib32-mesa",
    "ocl-icd",
    "lib32-ocl-icd",
    "opencl-mesa-neodesk",
    "lib32-opencl-mesa",
    "lib32-vulkan-icd-loader",
    "lib32-gnutls",
    "lib32-libpulse",
    "lib32-pipewire",
    "steam",
    "umu-launcher",
    "dolphin-emu",
    "ppsspp",
    "mgba-qt",
    "desmume",
    "mame",
    "scummvm",
    "dosbox",
];
/// Offline prebuilt root image packed onto the NeoDesk OS ISO (standard non-copytoram path).
pub const OFFLINE_ROOT_IMAGE: &str = "/run/archiso/bootmnt/arch/x86_64/airootfs.sfs";
/// Candidate locations for `airootfs.sfs` across USB, `copytoram=y`, NBD PXE, and HTTP PXE boots.
pub const OFFLINE_ROOT_IMAGE_CANDIDATES: &[&str] = &[
    "/run/archiso/bootmnt/arch/x86_64/airootfs.sfs",
    "/run/archiso/copytoram/airootfs.sfs",
    "/run/archiso/httpspace/arch/x86_64/airootfs.sfs",
];
/// Hidden technical installer log (never displayed to the user unless an error occurs).
pub const INSTALLER_LOG_PATH: &str = "/var/log/neodesk-installer.log";
/// Target mount root during bare-metal installation.
pub const TARGET_MOUNT: &str = "/mnt";

/// Refuse bare-metal disk writes unless running as root inside a live ISO environment.
///
/// # Errors
/// Returns an explicit refusal message if invoked on a developer host or without root privileges.
pub fn verify_live_iso_environment(live_marker: &Path, is_root: bool) -> Result<(), String> {
    verify_live_iso_environment_any(&[live_marker], is_root)
}

/// Refuse bare-metal disk writes unless running as root inside a live ISO environment
/// (matching any of `live_markers`, supporting USB, `copytoram`, NBD PXE, and HTTP PXE boots).
///
/// # Errors
/// Returns an explicit refusal message if invoked on a developer host or without root privileges.
pub fn verify_live_iso_environment_any(live_markers: &[&Path], is_root: bool) -> Result<(), String> {
    if !live_markers.iter().any(|p| p.exists()) {
        let joined = live_markers.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "refused bare-metal install outside live ISO ({joined} not present); use --demo to preview safely"
        ));
    }
    if !is_root {
        return Err("refused bare-metal install without root privileges".to_owned());
    }
    Ok(())
}

/// Locate the live `airootfs.sfs` image across standard USB, `copytoram`, NBD PXE, and HTTP PXE mounts.
///
/// # Errors
/// Returns an error if none of the candidate `SquashFS` image paths exist.
pub fn resolve_offline_root_image(candidates: &[&Path]) -> Result<PathBuf, String> {
    for candidate in candidates {
        if candidate.is_file() {
            return Ok((*candidate).to_path_buf());
        }
    }
    let joined = candidates.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    Err(format!("offline root image not found (checked {joined})"))
}

/// Compute the Linux partition device path for `part_num` on `disk` (`nvme0n1` -> `nvme0n1p1`, `sda` -> `sda1`).
#[must_use]
pub fn partition_path_for(disk: &str, part_num: u8) -> String {
    let ends_digit = disk.as_bytes().last().is_some_and(u8::is_ascii_digit);
    if ends_digit { format!("{disk}p{part_num}") } else { format!("{disk}{part_num}") }
}

/// Render a deterministic GPT `sfdisk` script creating a `1 GiB` EFI System Partition + Btrfs root.
#[must_use]
pub fn render_sfdisk_gpt_script(esp_mib: u64) -> String {
    format!(
        "label: gpt\n\
         size={esp_mib}M, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=\"EFI System\"\n\
         type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name=\"NeoDesk OS\"\n"
    )
}

/// Official NeoDesk OS Cloudflare Workers + R2 edge update repository mirrorlist content.
pub const DEFAULT_NEODESK_MIRRORLIST: &str = "\
# NeoDesk OS Signed Binary Repository Mirrorlist (Cloudflare Workers + R2, $0 egress).
# Managed automatically by NeoDesk OS Settings -> System updates.
Server = https://neodesk-updates.objectipy.workers.dev/stable/$arch
";

/// Geo-routed HTTPS Arch Linux mirrorlist written when the unpacked ISO's `/etc/pacman.d/mirrorlist`
/// contains only commented-out mirrors (stock `pacman-mirrorlist` default).
pub const DEFAULT_ARCH_MIRRORLIST: &str = "\
# NeoDesk OS Geo-Routed Arch Linux Mirrorlist (Fastly Global CDN + Tier-1 HTTPS mirrors)
Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch
Server = https://mirrors.kernel.org/archlinux/$repo/os/$arch
Server = https://mirror.rackspace.com/archlinux/$repo/os/$arch
Server = https://mirror.leaseweb.net/archlinux/$repo/os/$arch
";

/// Ensure `<root>/etc/pacman.d/mirrorlist` contains at least one active (uncommented) `Server =`
/// entry so optional installer bundles, App Store, and 1-click System Updates can sync Arch repos
/// immediately on first install without requiring manual mirror configuration.
///
/// # Errors
/// Returns an error if `/etc/pacman.d` cannot be created or `mirrorlist` cannot be written.
pub fn ensure_target_arch_mirrorlist(root: &Path) -> Result<bool, String> {
    let mirror_dir = root.join("etc/pacman.d");
    fs::create_dir_all(&mirror_dir).map_err(|err| format!("mkdir {}: {err}", mirror_dir.display()))?;
    let mirrorlist_path = mirror_dir.join("mirrorlist");
    let existing = fs::read_to_string(&mirrorlist_path).unwrap_or_default();
    let has_active_server = existing.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with('#') && trimmed.starts_with("Server") && trimmed.contains('=')
    });
    if has_active_server {
        return Ok(false);
    }
    let updated = if existing.is_empty() {
        DEFAULT_ARCH_MIRRORLIST.to_owned()
    } else {
        format!("{DEFAULT_ARCH_MIRRORLIST}\n{existing}")
    };
    fs::write(&mirrorlist_path, updated).map_err(|err| format!("write {}: {err}", mirrorlist_path.display()))?;
    Ok(true)
}

/// Enable `[multilib]` (mandatory for Steam & 32-bit Vulkan/Proton), `[neodesk]` (NeoDesk OS
/// Cloudflare Workers + R2 update channel), and `ParallelDownloads = 10` in an Arch
/// `/etc/pacman.conf` file without duplicating existing sections.
#[must_use]
pub fn enable_multilib_and_parallel_downloads(pacman_conf: &str) -> String {
    let mut out = Vec::new();
    let mut saw_parallel = false;
    let mut saw_multilib = false;
    let mut saw_neodesk = false;
    let mut in_neodesk = false;
    let mut in_commented_multilib = false;

    for line in pacman_conf.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#')
            && trimmed != "#[multilib]"
            && !trimmed.starts_with("#ParallelDownloads")
            && !trimmed.starts_with("#Include")
        {
            out.push(line.to_owned());
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_neodesk = trimmed == "[neodesk]";
        }
        if trimmed.starts_with("#ParallelDownloads") || trimmed.starts_with("ParallelDownloads") {
            out.push("ParallelDownloads = 10".to_owned());
            saw_parallel = true;
            continue;
        }
        if trimmed == "[neodesk]" {
            saw_neodesk = true;
            out.push(line.to_owned());
            continue;
        }
        if in_neodesk && trimmed == "SigLevel = Optional TrustAll" {
            out.push("SigLevel = Required DatabaseRequired".to_owned());
            continue;
        }
        if trimmed == "[multilib]" {
            saw_multilib = true;
            in_commented_multilib = false;
            out.push(line.to_owned());
            continue;
        }
        if trimmed == "#[multilib]" {
            saw_multilib = true;
            in_commented_multilib = true;
            out.push("[multilib]".to_owned());
            continue;
        }
        if in_commented_multilib && trimmed.starts_with("#Include") {
            out.push(trimmed.trim_start_matches('#').to_owned());
            in_commented_multilib = false;
            continue;
        }
        in_commented_multilib = false;
        out.push(line.to_owned());
    }

    if !saw_parallel {
        out.push("ParallelDownloads = 10".to_owned());
    }
    if !saw_multilib {
        out.push("[multilib]".to_owned());
        out.push("Include = /etc/pacman.d/mirrorlist".to_owned());
    }
    if !saw_neodesk {
        out.push(String::new());
        out.push("# NeoDesk OS official package & runtime updates".to_owned());
        out.push("[neodesk]".to_owned());
        out.push("SigLevel = Required DatabaseRequired".to_owned());
        out.push("Include = /etc/pacman.d/neodesk-mirrorlist".to_owned());
    }
    out.join("\n") + "\n"
}

/// Detect active GPU KMS kernel modules from `/sys/class/drm` so Plymouth opens DRM graphics
/// immediately at early boot without racing GPU module loading.
#[must_use]
pub fn detect_early_kms_modules() -> Vec<&'static str> {
    const ALLOWED: [&str; 6] = ["i915", "xe", "amdgpu", "radeon", "nouveau", "virtio_gpu"];
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("card") {
            continue;
        }
        let Ok(target) = fs::canonicalize(entry.path().join("device/driver")) else {
            continue;
        };
        if let Some(driver) = target.file_name().and_then(|n| n.to_str())
            && let Some(&known) = ALLOWED.iter().find(|&&m| m == driver)
            && !found.contains(&known)
        {
            found.push(known);
        }
    }
    found
}

/// Render `/etc/mkinitcpio.conf.d/99-neodesk.conf` so Sand Plymouth + LUKS2 + Btrfs + ultra-fast LZ4 `NVMe`
/// decompression boot cleanly in minimal time.
#[must_use]
pub const fn render_mkinitcpio_neodesk_conf() -> &'static str {
    "# Generated by NeoDesk OS Installer\n\
     MODULES+=(btrfs)\n\
     COMPRESSION=\"lz4\"\n\
     COMPRESSION_OPTIONS=(-1)\n\
     HOOKS=(base systemd autodetect microcode modconf kms keyboard sd-vconsole plymouth block sd-encrypt filesystems fsck)\n"
}

/// Copy every installed kernel image from `<root>/usr/lib/modules/<kver>/vmlinuz` to
/// `<root>/boot/vmlinuz-<pkgbase>` (matching Arch's `90-mkinitcpio-install.hook`) and ensure its
/// `/etc/mkinitcpio.d/<pkgbase>.preset` exists before running `mkinitcpio -P`.
///
/// `ArchISO` intentionally strips `/boot/vmlinuz-*` out of `airootfs.sfs`, so staging kernels from
/// `/usr/lib/modules/*/vmlinuz` is mandatory before generating target initramfs images.
///
/// # Errors
/// Returns an error if `/usr/lib/modules` cannot be read, no valid kernel images exist, or staging fails.
pub fn stage_target_kernels(root: &Path) -> Result<Vec<String>, String> {
    let modules_dir = root.join("usr/lib/modules");
    let entries = fs::read_dir(&modules_dir).map_err(|err| format!("read {}: {err}", modules_dir.display()))?;
    let boot_dir = root.join("boot");
    fs::create_dir_all(&boot_dir).map_err(|err| format!("mkdir {}: {err}", boot_dir.display()))?;
    let preset_dir = root.join("etc/mkinitcpio.d");
    fs::create_dir_all(&preset_dir).map_err(|err| format!("mkdir {}: {err}", preset_dir.display()))?;
    let preset_template = fs::read_to_string(root.join("usr/share/mkinitcpio/hook.preset")).ok();

    let mut staged = BTreeSet::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let vmlinuz = dir.join("vmlinuz");
        let pkgbase_path = dir.join("pkgbase");
        if !vmlinuz.is_file() || !pkgbase_path.is_file() {
            continue;
        }
        let pkgbase = fs::read_to_string(&pkgbase_path)
            .map_err(|err| format!("read {}: {err}", pkgbase_path.display()))?
            .trim()
            .to_owned();
        if pkgbase.is_empty()
            || !pkgbase.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || pkgbase.contains("..")
        {
            return Err(format!("invalid kernel pkgbase '{pkgbase}' in {}", pkgbase_path.display()));
        }
        let dest = boot_dir.join(format!("vmlinuz-{pkgbase}"));
        fs::copy(&vmlinuz, &dest)
            .map_err(|err| format!("stage kernel {} -> {}: {err}", vmlinuz.display(), dest.display()))?;
        let preset_path = preset_dir.join(format!("{pkgbase}.preset"));
        if !preset_path.is_file() {
            let content = preset_template.as_deref().map_or_else(
                || {
                    format!(
                        "# mkinitcpio preset file for the '{pkgbase}' package\n\
                         ALL_kver=\"/boot/vmlinuz-{pkgbase}\"\n\
                         PRESETS=('default')\n\
                         default_image=\"/boot/initramfs-{pkgbase}.img\"\n"
                    )
                },
                |tpl| tpl.replace("%PKGBASE%", &pkgbase),
            );
            fs::write(&preset_path, content).map_err(|err| format!("write {}: {err}", preset_path.display()))?;
        }
        staged.insert(pkgbase);
    }

    if staged.is_empty() {
        return Err(format!("no Linux kernels found under {}/*/vmlinuz", modules_dir.display()));
    }
    Ok(staged.into_iter().collect())
}

/// Verify that the target ESP contains non-empty Limine bootloader binaries, `limine.conf`,
/// staged Linux kernel image(s), and generated `initramfs-*.img` archive(s) before declaring success.
///
/// # Errors
/// Returns an explicit error listing any missing or empty boot file so the installer never leaves
/// an unbootable drive behind.
pub fn verify_target_boot_artifacts(root: &Path, staged_kernels: &[String]) -> Result<(), String> {
    verify_target_boot_artifacts_for_mode(root, staged_kernels, true)
}

/// Boot-mode-aware verification of target bootloader files (`is_uefi = false` additionally
/// requires `boot/limine/limine-bios.sys` so Legacy BIOS installs never finish unbootable).
///
/// # Errors
/// Returns an explicit error listing any missing or empty required boot file.
pub fn verify_target_boot_artifacts_for_mode(
    root: &Path,
    staged_kernels: &[String],
    is_uefi: bool,
) -> Result<(), String> {
    if staged_kernels.is_empty() {
        return Err("no staged kernels to verify on target /boot".to_owned());
    }
    let mut required = vec![
        root.join("boot/limine/limine.conf"),
        root.join("boot/EFI/BOOT/BOOTX64.EFI"),
        root.join("boot/EFI/neodesk/BOOTX64.EFI"),
    ];
    if !is_uefi {
        required.push(root.join("boot/limine/limine-bios.sys"));
    }
    for pkgbase in staged_kernels {
        required.push(root.join(format!("boot/vmlinuz-{pkgbase}")));
        required.push(root.join(format!("boot/initramfs-{pkgbase}.img")));
    }
    if !staged_kernels.iter().any(|k| k == "linux-zen") {
        required.push(root.join("boot/vmlinuz-linux-zen"));
        required.push(root.join("boot/initramfs-linux-zen.img"));
    }
    for path in required {
        let meta =
            fs::metadata(&path).map_err(|err| format!("missing required boot file {}: {err}", path.display()))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(format!("required boot file {} is empty or not a regular file", path.display()));
        }
    }
    Ok(())
}

/// Parse `efibootmgr` output and return 4-hex-digit boot entry numbers labeled `"NeoDesk OS"`.
#[must_use]
pub fn parse_neodesk_efi_bootnums(efibootmgr_stdout: &str) -> Vec<String> {
    let mut nums = Vec::new();
    for line in efibootmgr_stdout.lines() {
        let Some(rest) = line.strip_prefix("Boot") else { continue };
        let Some(code) = rest.get(0..4) else { continue };
        if !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let after_code = rest[4..].trim_start_matches('*').trim_start();
        let label = after_code.split('\t').next().unwrap_or(after_code).trim();
        if label.eq_ignore_ascii_case("NeoDesk OS") {
            nums.push(code.to_owned());
        }
    }
    nums
}

fn log_line(msg: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(INSTALLER_LOG_PATH) {
        let _ = writeln!(f, "{msg}");
    }
}

fn run_logged(program: &str, args: &[&str], stdin_bytes: Option<&[u8]>) -> Result<String, String> {
    log_line(&format!("$ {program} {}", args.join(" ")));
    let mut cmd = Command::new(program);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|err| format!("spawn {program}: {err}"))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin_bytes, child.stdin.take()) {
        pipe.write_all(bytes).map_err(|err| format!("write stdin {program}: {err}"))?;
    }
    let output = child.wait_with_output().map_err(|err| format!("wait {program}: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !stderr.trim().is_empty() {
        log_line(&stderr);
    }
    if !output.status.success() {
        return Err(format!("{program} exited with {}: {}", output.status, stderr.trim()));
    }
    Ok(stdout)
}

fn blkid_uuid(device: &str) -> Result<String, String> {
    let out = run_logged("/usr/bin/blkid", &["-s", "UUID", "-o", "value", device], None)?;
    let uuid = out.trim().to_owned();
    if uuid.is_empty() {
        return Err(format!("could not read UUID of {device}"));
    }
    Ok(uuid)
}

/// Prepared partition device paths and UUIDs produced by [`prepare_target_filesystems`].
#[derive(Debug, Clone)]
pub struct MountedTarget {
    /// EFI System Partition path (`/dev/nvme0n1p1`).
    pub esp_dev: String,
    /// Btrfs root block device (`/dev/mapper/neodesk_root` or `/dev/nvme0n1p2`).
    pub root_dev: String,
    /// Underlying LUKS2 partition UUID when encrypted.
    pub luks_uuid: Option<String>,
    /// Btrfs filesystem UUID.
    pub root_uuid: String,
    /// EFI System Partition UUID.
    pub esp_uuid: String,
}

/// Extract the numeric partition index from a Linux device path (`/dev/nvme0n1p2` -> `2`, `/dev/sda3` -> `3`).
#[must_use]
pub fn parse_partition_number(part_path: &str) -> Option<u32> {
    let digits_start = part_path.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    let tail = &part_path[digits_start..];
    if tail.is_empty() { None } else { tail.parse::<u32>().ok().filter(|&n| n > 0) }
}

/// Build the exact ordered filesystem check & shrink commands for NTFS or ext2/3/4 partitions.
///
/// Btrfs requires an online mounted resize and is handled directly by `apply_resize_and_move`.
///
/// # Errors
/// Returns an error if `fstype` is unsupported or `new_kept_bytes` is smaller than `1 MiB`.
pub fn filesystem_shrink_steps(part_path: &str, fstype: &str, new_kept_bytes: u64) -> Result<Vec<Vec<String>>, String> {
    const ONE_MIB: u64 = 1024 * 1024;
    if new_kept_bytes < ONE_MIB {
        return Err("refused resize smaller than 1 MiB".to_owned());
    }
    let mib = new_kept_bytes / ONE_MIB;
    let floored_bytes = mib.saturating_mul(ONE_MIB);
    match fstype.to_ascii_lowercase().as_str() {
        "ntfs" => {
            // Floor NTFS target to exact whole-MiB partition boundary so the NTFS volume can never
            // exceed the rounded-down GPT partition size (`H8`).
            let bytes_str = floored_bytes.to_string();
            Ok(vec![
                vec![
                    "/usr/bin/ntfsresize".to_owned(),
                    "--no-action".to_owned(),
                    "--force".to_owned(),
                    "--size".to_owned(),
                    bytes_str.clone(),
                    part_path.to_owned(),
                ],
                vec![
                    "/usr/bin/ntfsresize".to_owned(),
                    "--force".to_owned(),
                    "--size".to_owned(),
                    bytes_str,
                    part_path.to_owned(),
                ],
            ])
        }
        "ext4" | "ext3" | "ext2" => Ok(vec![
            vec!["/usr/bin/e2fsck".to_owned(), "-f".to_owned(), "-p".to_owned(), part_path.to_owned()],
            vec!["/usr/bin/resize2fs".to_owned(), part_path.to_owned(), format!("{mib}M")],
        ]),
        other => Err(format!("unsupported offline shrink filesystem '{other}'")),
    }
}

fn read_partition_start_and_end_mib(disk: &str, part_num: u32) -> Result<(u64, u64), String> {
    let out = run_logged("/usr/bin/parted", &["--machine", "--script", disk, "unit", "MiB", "print"], None)?;
    let prefix = format!("{part_num}:");
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            let cols: Vec<&str> = rest.split(':').collect();
            if cols.len() >= 2 {
                let start = cols[0].trim_end_matches("MiB").parse::<f64>().ok().map(|v| v.max(0.0));
                let end = cols[1].trim_end_matches("MiB").parse::<f64>().ok().map(|v| v.max(0.0));
                if let (Some(s), Some(e)) = (start, end) {
                    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "parted MiB bounds")]
                    return Ok((s.floor() as u64, e.ceil() as u64));
                }
            }
        }
    }
    Err(format!("could not read partition #{part_num} bounds on {disk}"))
}

fn next_partition_number(disk: &str) -> Result<u8, String> {
    let out = run_logged("/usr/bin/parted", &["--machine", "--script", disk, "print"], None)?;
    let mut max_num: u8 = 0;
    for line in out.lines() {
        if let Some(first) = line.split(':').next()
            && let Ok(n) = first.parse::<u8>()
        {
            max_num = max_num.max(n);
        }
    }
    max_num.checked_add(1).ok_or_else(|| format!("partition table full on {disk}"))
}

/// Non-destructively shrink (and optionally shift right) `op.source_partition`, then create and return
/// the device path of the new NeoDesk OS partition in the freed unallocated region.
fn apply_resize_and_move(
    parent_disk: &str,
    op: &ResizeMoveOp,
    emit: &mut dyn FnMut(f64, &str),
) -> Result<String, String> {
    const ONE_MIB: u64 = 1024 * 1024;
    let part_num = parse_partition_number(&op.source_partition)
        .ok_or_else(|| format!("invalid partition device path '{}'", op.source_partition))?;
    let (orig_start_mib, orig_end_mib) = read_partition_start_and_end_mib(parent_disk, part_num)?;
    let kept_mib = op.new_kept_bytes / ONE_MIB;
    let freed_mib = op.freed_for_neodesk_bytes / ONE_MIB;
    let new_end_mib = orig_start_mib.saturating_add(kept_mib);

    emit(
        0.10,
        &format!(
            "Checking & shrinking {} from {} to {} without deleting files…",
            op.source_partition,
            format_bytes(op.original_bytes),
            format_bytes(op.new_kept_bytes)
        ),
    );
    let _ = run_logged("/usr/bin/umount", &[&op.source_partition], None);

    if op.fstype.eq_ignore_ascii_case("btrfs") {
        let tmp_mnt = Path::new("/mnt/neodesk-resize");
        fs::create_dir_all(tmp_mnt).map_err(|err| format!("mkdir resize mount: {err}"))?;
        run_logged("/usr/bin/mount", &[&op.source_partition, "/mnt/neodesk-resize"], None)?;
        let resize_res = run_logged(
            "/usr/bin/btrfs",
            &["filesystem", "resize", &format!("{kept_mib}M"), "/mnt/neodesk-resize"],
            None,
        );
        let _ = run_logged("/usr/bin/umount", &["/mnt/neodesk-resize"], None);
        resize_res?;
    } else {
        for step in filesystem_shrink_steps(&op.source_partition, &op.fstype, op.new_kept_bytes)? {
            let refs: Vec<&str> = step[1..].iter().map(String::as_str).collect();
            run_logged(&step[0], &refs, None)?;
        }
    }

    emit(0.16, "Updating GPT partition table boundary safely…");
    let part_num_str = part_num.to_string();
    let new_end_arg = format!("{new_end_mib}MiB");
    run_logged(
        "/usr/bin/parted",
        &["---pretend-input-tty", parent_disk, "resizepart", &part_num_str, &new_end_arg, "Yes"],
        None,
    )?;

    let (neodesk_start_mib, neodesk_end_mib) = if op.free_space_side == FreeSpaceSide::Before {
        emit(
            0.19,
            &format!(
                "Moving {} right by {} non-destructively (with crash-safe backup log)…",
                op.source_partition,
                format_bytes(op.freed_for_neodesk_bytes)
            ),
        );
        let move_script = format!("+{freed_mib}M\n");
        run_logged(
            "/usr/bin/sfdisk",
            &[
                "--move-data",
                parent_disk,
                "-N",
                &part_num_str,
                "--move-use-fsync",
                "--backup-file",
                "/var/log/neodesk-move.bak",
            ],
            Some(move_script.as_bytes()),
        )?;
        (orig_start_mib, orig_start_mib.saturating_add(freed_mib))
    } else {
        (new_end_mib.saturating_add(1), orig_end_mib)
    };

    emit(0.22, &format!("Creating new {} NeoDesk OS partition…", format_bytes(op.freed_for_neodesk_bytes)));
    let new_part_num = next_partition_number(parent_disk)?;
    let start_arg = format!("{neodesk_start_mib}MiB");
    let end_arg = format!("{neodesk_end_mib}MiB");
    run_logged(
        "/usr/bin/parted",
        &["--script", parent_disk, "mkpart", "NeoDeskOS", "btrfs", &start_arg, &end_arg],
        None,
    )?;
    let _ = run_logged("/usr/bin/partprobe", &[parent_disk], None);
    let _ = run_logged("/usr/bin/udevadm", &["settle"], None);
    Ok(partition_path_for(parent_disk, new_part_num))
}

/// Partition, optionally encrypt with CNSA 2.0 LUKS2 + Recovery Key, create Btrfs subvolumes,
/// mount under `/mnt`, and unpack the offline NeoDesk OS root image.
///
/// # Errors
/// Returns a descriptive error if the live-ISO guard trips or any disk/extraction step fails.
pub fn prepare_and_unpack_base(
    plan: &PartitionPlan,
    user_password: &str,
    recovery_key: Option<&RecoveryKey>,
    emit: &mut dyn FnMut(f64, &str),
) -> Result<MountedTarget, String> {
    let is_root = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(str::to_owned))
        .is_some_and(|line| line.split_whitespace().nth(1) == Some("0"));
    let live_markers: Vec<&Path> = LIVE_ISO_MARKERS.iter().map(Path::new).collect();
    verify_live_iso_environment_any(&live_markers, is_root)?;
    let root_candidates: Vec<&Path> = OFFLINE_ROOT_IMAGE_CANDIDATES.iter().map(Path::new).collect();
    let root_image = resolve_offline_root_image(&root_candidates)?;
    let root_image_str = root_image.to_string_lossy().into_owned();
    log_line(&format!("Using live root image: {root_image_str}"));

    emit(0.12, "Partitioning target drive cleanly in the background…");
    // Clean up any leftover mount or LUKS mapping from an earlier aborted/retried attempt (`#107`).
    let _ = run_logged("/usr/bin/umount", &["-R", TARGET_MOUNT], None);
    if Path::new("/dev/mapper/neodesk_root").exists() {
        let _ = run_logged("/usr/bin/cryptsetup", &["close", "neodesk_root"], None);
    }
    let (esp_dev, raw_root_dev) = match plan.kind {
        TargetKind::WholeDisk => {
            let script = render_sfdisk_gpt_script(ESP_SIZE_MIB);
            run_logged("/usr/bin/sfdisk", &["--wipe", "always", &plan.parent_disk], Some(script.as_bytes()))?;
            let _ = run_logged("/usr/bin/partprobe", &[&plan.parent_disk], None);
            let _ = run_logged("/usr/bin/udevadm", &["settle"], None);
            let esp = partition_path_for(&plan.parent_disk, 1);
            let root = partition_path_for(&plan.parent_disk, 2);
            run_logged("/usr/bin/mkfs.fat", &["-F", "32", "-n", "NEODESK_EFI", &esp], None)?;
            (esp, root)
        }
        TargetKind::ReplacePartition => {
            let esp = plan.reuse_esp.clone().ok_or_else(|| "missing EFI System Partition".to_owned())?;
            (esp, plan.target_path.clone())
        }
        TargetKind::ResizeAndInstall => {
            let esp = plan.reuse_esp.clone().ok_or_else(|| "missing EFI System Partition".to_owned())?;
            let op = plan.resize_move.as_ref().ok_or_else(|| "missing resize/move operation details".to_owned())?;
            let new_root = apply_resize_and_move(&plan.parent_disk, op, emit)?;
            (esp, new_root)
        }
    };

    let (root_dev, luks_uuid) = if plan.encrypt_luks2 {
        emit(0.26, "Encrypting drive (CNSA 2.0 LUKS2 AES-256-XTS) & enrolling 256-bit Recovery Key…");
        let fmt_argv = luks2_format_argv(Path::new(&raw_root_dev));
        let fmt_refs: Vec<&str> = fmt_argv[1..].iter().map(String::as_str).collect();
        run_logged(&fmt_argv[0], &fmt_refs, Some(user_password.as_bytes()))?;

        if let Some(rk) = recovery_key {
            let tmp_pass = PathBuf::from("/run/neodesk-luks-pass.tmp");
            let tmp_rk = PathBuf::from("/run/neodesk-luks-rk.tmp");
            write_recovery_key_file(&tmp_pass, user_password)?;
            write_recovery_key_file(&tmp_rk, rk.as_str())?;
            let add_argv = luks2_add_recovery_key_argv(Path::new(&raw_root_dev), &tmp_pass, &tmp_rk);
            let add_refs: Vec<&str> = add_argv[1..].iter().map(String::as_str).collect();
            let enroll_outcome = run_logged(&add_argv[0], &add_refs, None);
            let _ = fs::remove_file(&tmp_pass);
            let _ = fs::remove_file(&tmp_rk);
            enroll_outcome?;
        }

        run_logged("/usr/bin/cryptsetup", &["open", &raw_root_dev, "neodesk_root"], Some(user_password.as_bytes()))?;
        ("/dev/mapper/neodesk_root".to_owned(), Some(blkid_uuid(&raw_root_dev)?))
    } else {
        (raw_root_dev, None)
    };

    emit(0.38, "Creating Btrfs subvolumes (@, @home, @var-log, @snapshots)…");
    run_logged("/usr/bin/mkfs.btrfs", &["-f", "-L", "NeoDeskOS", &root_dev], None)?;
    run_logged("/usr/bin/mount", &[&root_dev, TARGET_MOUNT], None)?;
    for subvol in &plan.subvolumes {
        let p = format!("{TARGET_MOUNT}/{subvol}");
        run_logged("/usr/bin/btrfs", &["subvolume", "create", &p], None)?;
    }
    run_logged("/usr/bin/umount", &[TARGET_MOUNT], None)?;

    let root_opts = format!("subvol=@,{BTRFS_MOUNT_OPTS}");
    run_logged("/usr/bin/mount", &["-o", &root_opts, &root_dev, TARGET_MOUNT], None)?;
    for (subvol, mountpoint) in [("@home", "/home"), ("@var-log", "/var/log"), ("@snapshots", "/.snapshots")] {
        let target_dir = format!("{TARGET_MOUNT}{mountpoint}");
        fs::create_dir_all(&target_dir).map_err(|err| format!("mkdir {target_dir}: {err}"))?;
        let opts = format!("subvol={subvol},{BTRFS_MOUNT_OPTS}");
        run_logged("/usr/bin/mount", &["-o", &opts, &root_dev, &target_dir], None)?;
    }
    let boot_dir = format!("{TARGET_MOUNT}/boot");
    fs::create_dir_all(&boot_dir).map_err(|err| format!("mkdir {boot_dir}: {err}"))?;
    run_logged("/usr/bin/mount", &[&esp_dev, &boot_dir], None)?;

    emit(0.55, "Unpacking NeoDesk OS system image at full drive speed…");
    run_logged("/usr/bin/unsquashfs", &["-f", "-d", TARGET_MOUNT, &root_image_str], None)?;

    Ok(MountedTarget {
        esp_uuid: blkid_uuid(&esp_dev)?,
        root_uuid: blkid_uuid(&root_dev)?,
        esp_dev,
        root_dev,
        luks_uuid,
    })
}

/// Reserved username for the optional passwordless, non-privileged Guest account.
pub const GUEST_USERNAME: &str = "guest";

/// Supplementary groups granted to the sandboxed Guest account (`H7`: omit `input`/`audio`/`video`;
/// `logind` `uaccess` dynamically grants active-seat media/input access only while logged in).
pub const GUEST_GROUPS: &str = "seat";

/// Systemd service that cleanly wipes and recreates `/home/guest` (including dotfiles) on boot (`M1`).
pub const GUEST_RESET_SERVICE: &str = "neodesk-guest-reset.service";

const LSBLK_COLUMNS: &str =
    "NAME,PATH,SIZE,TYPE,MODEL,TRAN,FSTYPE,FSUSED,MOUNTPOINT,MOUNTPOINTS,LABEL,PARTLABEL,PARTTYPE";

fn run_lsblk_json() -> Result<String, String> {
    let output = Command::new("/usr/bin/lsblk")
        .args(["--json", "--bytes", "--output", LSBLK_COLUMNS])
        .output()
        .map_err(|err| format!("run lsblk: {err}"))?;
    if !output.status.success() {
        return Err(format!("lsblk failed with status {}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|err| format!("lsblk UTF-8: {err}"))
}

/// Discover all safe installation targets (whole disks and usable partitions) from the live `lsblk` table.
///
/// # Errors
/// Returns an error if `lsblk` fails or emits invalid JSON.
pub fn discover_install_targets() -> Result<Vec<InstallTarget>, String> {
    let text = run_lsblk_json()?;
    parse_lsblk_targets(&text)
}

/// Discover existing partitions eligible for non-destructive shrink/move from the live `lsblk` table.
///
/// # Errors
/// Returns an error if `lsblk` fails or emits invalid JSON.
pub fn discover_resizable_partitions() -> Result<Vec<ResizablePartition>, String> {
    let text = run_lsblk_json()?;
    parse_resizable_partitions(&text)
}

/// Clean up any leftover failed-install mount under `/mnt` (strictly when running as root inside a
/// live ISO), settle udev, and re-scan the live partition table (`H11`).
///
/// # Errors
/// Returns an error if `lsblk` fails or emits invalid JSON.
pub fn rescan_live_storage() -> Result<(Vec<InstallTarget>, Vec<ResizablePartition>), String> {
    let is_root = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(str::to_owned))
        .is_some_and(|line| line.split_whitespace().nth(1) == Some("0"));
    let live_markers: Vec<&Path> = LIVE_ISO_MARKERS.iter().map(Path::new).collect();
    if verify_live_iso_environment_any(&live_markers, is_root).is_ok() {
        let _ = run_logged("/usr/bin/umount", &["-R", TARGET_MOUNT], None);
        if Path::new("/dev/mapper/neodesk_root").exists() {
            let _ = run_logged("/usr/bin/cryptsetup", &["close", "neodesk_root"], None);
        }
        let _ = run_logged("/usr/bin/udevadm", &["settle"], None);
    }
    let text = run_lsblk_json()?;
    Ok((parse_lsblk_targets(&text)?, parse_resizable_partitions(&text)?))
}

/// Selectable keyboard layout mapping a human display label to its `XKB` layout and Linux virtual
/// console keymap (`#111`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardLayout {
    /// Human-readable layout label shown in the installer dropdown.
    pub label: &'static str,
    /// `XKB` layout code persisted to `neodesk-comp` (`hyprland-settings.json`) and `/etc/vconsole.conf`.
    pub xkb_layout: &'static str,
    /// Linux virtual console keymap written as `KEYMAP=` in `/etc/vconsole.conf`.
    pub vconsole_keymap: &'static str,
}

const KEYBOARD_LAYOUTS: &[KeyboardLayout] = &[
    KeyboardLayout { label: "English (US)", xkb_layout: "us", vconsole_keymap: "us" },
    KeyboardLayout { label: "English (UK)", xkb_layout: "gb", vconsole_keymap: "uk" },
    KeyboardLayout { label: "German (DE)", xkb_layout: "de", vconsole_keymap: "de-latin1" },
    KeyboardLayout { label: "French (FR)", xkb_layout: "fr", vconsole_keymap: "fr-latin9" },
    KeyboardLayout { label: "Spanish (ES)", xkb_layout: "es", vconsole_keymap: "es" },
    KeyboardLayout { label: "Spanish (Latin America)", xkb_layout: "latam", vconsole_keymap: "la-latin1" },
    KeyboardLayout { label: "Italian (IT)", xkb_layout: "it", vconsole_keymap: "it" },
    KeyboardLayout { label: "Portuguese (PT)", xkb_layout: "pt", vconsole_keymap: "pt-latin1" },
    KeyboardLayout { label: "Portuguese (Brazil)", xkb_layout: "br", vconsole_keymap: "br-abnt2" },
    KeyboardLayout { label: "Canadian French (CA)", xkb_layout: "ca", vconsole_keymap: "cf" },
    KeyboardLayout { label: "Dutch (NL)", xkb_layout: "nl", vconsole_keymap: "nl" },
    KeyboardLayout { label: "Belgian (BE)", xkb_layout: "be", vconsole_keymap: "be-latin1" },
    KeyboardLayout { label: "Swiss German (CH)", xkb_layout: "ch", vconsole_keymap: "sg-latin1" },
    KeyboardLayout { label: "Swedish (SE)", xkb_layout: "se", vconsole_keymap: "sv-latin1" },
    KeyboardLayout { label: "Norwegian (NO)", xkb_layout: "no", vconsole_keymap: "no-latin1" },
    KeyboardLayout { label: "Danish (DK)", xkb_layout: "dk", vconsole_keymap: "dk-latin1" },
    KeyboardLayout { label: "Finnish (FI)", xkb_layout: "fi", vconsole_keymap: "fi" },
    KeyboardLayout { label: "Polish (PL)", xkb_layout: "pl", vconsole_keymap: "pl" },
    KeyboardLayout { label: "Czech (CZ)", xkb_layout: "cz", vconsole_keymap: "cz-lat2" },
    KeyboardLayout { label: "Turkish (TR)", xkb_layout: "tr", vconsole_keymap: "trq" },
    KeyboardLayout { label: "Greek (GR)", xkb_layout: "gr", vconsole_keymap: "gr" },
    KeyboardLayout { label: "Russian (RU)", xkb_layout: "ru", vconsole_keymap: "ru" },
    KeyboardLayout { label: "Ukrainian (UA)", xkb_layout: "ua", vconsole_keymap: "ua" },
    KeyboardLayout { label: "Japanese (JP)", xkb_layout: "jp", vconsole_keymap: "jp106" },
    KeyboardLayout { label: "Korean (KR)", xkb_layout: "kr", vconsole_keymap: "us" },
    KeyboardLayout { label: "Arabic (ARA)", xkb_layout: "ara", vconsole_keymap: "us" },
    KeyboardLayout { label: "Hebrew (IL)", xkb_layout: "il", vconsole_keymap: "il" },
];

/// Return all curated international keyboard layouts supported by the NeoDesk OS installer (`#111`).
#[must_use]
pub const fn keyboard_layouts() -> &'static [KeyboardLayout] {
    KEYBOARD_LAYOUTS
}

/// Curated fallback `IANA` time zones used when `/usr/share/zoneinfo` is unavailable (e.g. minimal tests).
pub const FALLBACK_TIMEZONES: &[&str] = &[
    "UTC",
    "America/Los_Angeles",
    "America/Denver",
    "America/Chicago",
    "America/New_York",
    "Europe/London",
    "Europe/Berlin",
    "Europe/Paris",
    "Asia/Tokyo",
    "Australia/Sydney",
];

const IANA_AREAS: &[&str] =
    &["Africa", "America", "Antarctica", "Arctic", "Asia", "Atlantic", "Australia", "Europe", "Indian", "Pacific"];

/// Time zone and keyboard layout selected during installation (`#111`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionConfig {
    /// Validated `IANA` time zone name (e.g. `"America/Los_Angeles"`, `"UTC"`).
    pub timezone: String,
    /// Validated `XKB` keyboard layout code (e.g. `"us"`, `"de"`).
    pub kb_layout: String,
    /// Validated Linux virtual console keymap (e.g. `"us"`, `"de-latin1"`).
    pub vconsole_keymap: String,
}

impl Default for RegionConfig {
    fn default() -> Self {
        Self { timezone: "UTC".to_owned(), kb_layout: "us".to_owned(), vconsole_keymap: "us".to_owned() }
    }
}

/// Validate an `IANA` time zone name strictly (non-empty, ASCII alphanumeric plus `/`, `_`, `-`, `+`,
/// no `..`, no leading/trailing `/`, and no `.` or `-`-prefixed path components).
#[must_use]
pub fn is_valid_timezone(tz: &str) -> bool {
    if tz.is_empty() || tz.len() > 128 || tz.starts_with('/') || tz.ends_with('/') || tz.contains("..") {
        return false;
    }
    if !tz.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+')) {
        return false;
    }
    tz.split('/').all(|seg| !seg.is_empty() && !seg.starts_with('.') && !seg.starts_with('-'))
}

/// Validate an `XKB` keyboard layout code (e.g. `"us"`, `"de"`, `"latam"`, `"ara"`).
#[must_use]
pub fn is_valid_xkb_layout(layout: &str) -> bool {
    let mut bytes = layout.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    layout.len() <= 32
        && first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b','))
}

/// Validate a Linux virtual console keymap name (e.g. `"us"`, `"de-latin1"`, `"br-abnt2"`).
#[must_use]
pub fn is_valid_vconsole_keymap(keymap: &str) -> bool {
    let mut bytes = keymap.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    keymap.len() <= 64
        && !keymap.contains("..")
        && first.is_ascii_alphanumeric()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn collect_zone_entries(dir: &Path, prefix: &str, depth: u8, out: &mut BTreeSet<String>) {
    if depth > 2 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        let rel = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_zone_entries(&path, &rel, depth + 1, out);
        } else if path.is_file() && is_valid_timezone(&rel) {
            out.insert(rel);
        }
    }
}

/// Discover all valid `Area/Location` `IANA` time zones under `zoneinfo_dir`, falling back to
/// [`FALLBACK_TIMEZONES`] when the directory is missing or empty.
#[must_use]
pub fn discover_timezones_in(zoneinfo_dir: &Path) -> Vec<String> {
    let mut found = BTreeSet::new();
    if zoneinfo_dir.join("UTC").is_file() {
        found.insert("UTC".to_owned());
    }
    for area in IANA_AREAS {
        let area_dir = zoneinfo_dir.join(area);
        if area_dir.is_dir() {
            collect_zone_entries(&area_dir, area, 1, &mut found);
        }
    }
    if found.is_empty() {
        return FALLBACK_TIMEZONES.iter().map(|&z| z.to_owned()).collect();
    }
    found.into_iter().collect()
}

/// Discover all valid `Area/Location` `IANA` time zones from `/usr/share/zoneinfo`.
#[must_use]
pub fn discover_timezones() -> Vec<String> {
    discover_timezones_in(Path::new("/usr/share/zoneinfo"))
}

/// Resolve the current `IANA` time zone from a `/etc/localtime` symlink path, falling back to `"UTC"`.
#[must_use]
pub fn detect_host_timezone_from(localtime_path: &Path) -> String {
    let target = fs::read_link(localtime_path).or_else(|_| fs::canonicalize(localtime_path));
    let Ok(path) = target else {
        return "UTC".to_owned();
    };
    let text = path.to_string_lossy();
    if let Some((_, tail)) = text.rsplit_once("zoneinfo/") {
        let clean = tail.strip_prefix("posix/").or_else(|| tail.strip_prefix("right/")).unwrap_or(tail);
        if is_valid_timezone(clean) {
            return clean.to_owned();
        }
    }
    "UTC".to_owned()
}

/// Resolve the host's current time zone from `/etc/localtime`, falling back to `"UTC"`.
#[must_use]
pub fn detect_host_timezone() -> String {
    detect_host_timezone_from(Path::new("/etc/localtime"))
}

/// Merge `config.input.kb_layout` into a `hyprland-settings.json` state file read by `neodesk-comp`
/// (`$XDG_STATE_HOME/neodesk/hyprland-settings.json`), preserving all existing JSON keys (`#111`).
///
/// # Errors
/// Returns an error if `kb_layout` is invalid or the JSON file cannot be created or written.
pub fn write_hyprland_kb_layout(path: &Path, kb_layout: &str) -> Result<(), String> {
    if !is_valid_xkb_layout(kb_layout) {
        return Err(format!("invalid XKB keyboard layout '{kb_layout}'"));
    }
    let mut root = fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));
    let Value::Object(root_map) = &mut root else {
        return Err("unexpected non-object JSON root".to_owned());
    };
    let cfg_val = root_map.entry("config".to_owned()).or_insert_with(|| Value::Object(Map::new()));
    if !cfg_val.is_object() {
        *cfg_val = Value::Object(Map::new());
    }
    if let Value::Object(cfg_map) = cfg_val {
        let input_val = cfg_map.entry("input".to_owned()).or_insert_with(|| Value::Object(Map::new()));
        if !input_val.is_object() {
            *input_val = Value::Object(Map::new());
        }
        if let Value::Object(input_map) = input_val {
            input_map.insert("kb_layout".to_owned(), Value::String(kb_layout.to_owned()));
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("mkdir {}: {err}", parent.display()))?;
    }
    let rendered =
        serde_json::to_string_pretty(&root).map_err(|err| format!("serialize {}: {err}", path.display()))? + "\n";
    fs::write(path, rendered).map_err(|err| format!("write {}: {err}", path.display()))
}

/// Write `kb_layout` into `<home>/.local/state/neodesk/hyprland-settings.json` (`$XDG_STATE_HOME`)
/// so `neodesk-comp` and NeoDesk Settings load the chosen keyboard layout automatically (`#111`).
///
/// # Errors
/// Returns an error if `kb_layout` is invalid or the file cannot be written.
pub fn write_user_keyboard_layout(home: &Path, kb_layout: &str) -> Result<(), String> {
    let settings_path = home.join(".local/state").join(NEODESK_APP_NAME).join(HYPRLAND_SETTINGS_FILE);
    write_hyprland_kb_layout(&settings_path, kb_layout)
}

/// Persist the selected time zone and keyboard layout into the installed target root (`#111`):
/// - Symlinks `<root>/etc/localtime -> /usr/share/zoneinfo/<timezone>` (removing any stale link first).
/// - Writes `KEYMAP=<vconsole_keymap>` and `XKBLAYOUT=<kb_layout>` to `<root>/etc/vconsole.conf`.
/// - Writes `<root>/etc/X11/xorg.conf.d/00-keyboard.conf` and `<root>/etc/environment.d/90-neodesk-keyboard.conf`.
/// - Persists `config.input.kb_layout` into `<root>/etc/skel/.local/state/neodesk/hyprland-settings.json`.
///
/// # Errors
/// Returns an error if any input fails strict validation, the target zoneinfo file is missing or escapes
/// `/usr/share/zoneinfo`, or any file write/symlink fails.
pub fn configure_target_region_and_keyboard(root: &Path, region: &RegionConfig) -> Result<(), String> {
    if !is_valid_timezone(&region.timezone) {
        return Err(format!("invalid time zone '{}'", region.timezone));
    }
    if !is_valid_xkb_layout(&region.kb_layout) {
        return Err(format!("invalid XKB keyboard layout '{}'", region.kb_layout));
    }
    if !is_valid_vconsole_keymap(&region.vconsole_keymap) {
        return Err(format!("invalid virtual console keymap '{}'", region.vconsole_keymap));
    }

    let zoneinfo_root = root.join("usr/share/zoneinfo");
    let target_tz = zoneinfo_root.join(&region.timezone);
    if !target_tz.is_file() {
        return Err(format!("time zone '{}' not found under {}", region.timezone, zoneinfo_root.display()));
    }
    if let (Ok(canon_root), Ok(canon_tz)) = (fs::canonicalize(&zoneinfo_root), fs::canonicalize(&target_tz))
        && !canon_tz.starts_with(&canon_root)
    {
        return Err(format!("time zone '{}' escapes {}", region.timezone, zoneinfo_root.display()));
    }

    let etc_dir = root.join("etc");
    fs::create_dir_all(&etc_dir).map_err(|err| format!("mkdir {}: {err}", etc_dir.display()))?;
    let localtime = etc_dir.join("localtime");
    if localtime.exists() || localtime.is_symlink() {
        fs::remove_file(&localtime).map_err(|err| format!("remove stale {}: {err}", localtime.display()))?;
    }
    std::os::unix::fs::symlink(format!("/usr/share/zoneinfo/{}", region.timezone), &localtime)
        .map_err(|err| format!("symlink {}: {err}", localtime.display()))?;

    let vconsole = format!("KEYMAP={}\nXKBLAYOUT={}\n", region.vconsole_keymap, region.kb_layout);
    fs::write(etc_dir.join("vconsole.conf"), vconsole).map_err(|err| format!("write vconsole.conf: {err}"))?;

    let xorg_dir = etc_dir.join("X11/xorg.conf.d");
    fs::create_dir_all(&xorg_dir).map_err(|err| format!("mkdir {}: {err}", xorg_dir.display()))?;
    let xorg_kbd = format!(
        "# Generated by NeoDesk OS Installer\n\
         Section \"InputClass\"\n\
         \tIdentifier \"system-keyboard\"\n\
         \tMatchIsKeyboard \"on\"\n\
         \tOption \"XkbLayout\" \"{}\"\n\
         EndSection\n",
        region.kb_layout
    );
    fs::write(xorg_dir.join("00-keyboard.conf"), xorg_kbd).map_err(|err| format!("write 00-keyboard.conf: {err}"))?;

    let env_dir = etc_dir.join("environment.d");
    fs::create_dir_all(&env_dir).map_err(|err| format!("mkdir {}: {err}", env_dir.display()))?;
    fs::write(env_dir.join("90-neodesk-keyboard.conf"), format!("XKB_DEFAULT_LAYOUT={}\n", region.kb_layout))
        .map_err(|err| format!("write 90-neodesk-keyboard.conf: {err}"))?;

    write_user_keyboard_layout(&root.join("etc/skel"), &region.kb_layout)?;
    Ok(())
}

/// Additional user account created alongside the primary administrator during installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraUser {
    /// Validated lowercase POSIX username.
    pub username: String,
    /// Display name written into GECOS.
    pub full_name: String,
    /// Account password piped strictly over stdin to `chpasswd`.
    pub password: String,
    /// Whether to grant administrator (`wheel` / `sudo`) privileges.
    pub is_admin: bool,
}

/// Return the supplementary group list for an installed user (`wheel` granted only to administrators;
/// standard users omit `input`/`audio`/`video` so `logind` `uaccess` dynamically grants active-seat
/// device access without permitting background keylogging or raw audio capture, `H7`).
#[must_use]
pub const fn user_groups(is_admin: bool) -> &'static str {
    if is_admin { "wheel,video,input,audio,seat,storage,network,lp,uucp" } else { "seat,network,lp" }
}

/// Remove any legacy `/etc/tmpfiles.d/neodesk-guest.conf` (which skipped dotfiles via `R! /home/guest/*`, `M1`).
///
/// # Errors
/// Returns an error if the stale file exists and cannot be removed.
pub fn remove_stale_guest_tmpfiles(root: &Path) -> Result<(), String> {
    let stale = root.join("etc/tmpfiles.d/neodesk-guest.conf");
    if stale.exists() || stale.is_symlink() {
        fs::remove_file(&stale).map_err(|err| format!("remove stale {}: {err}", stale.display()))?;
    }
    Ok(())
}

/// Optional login/unlock PIN configured during installer setup (`H282`).
#[derive(Clone, PartialEq, Eq)]
pub struct PinSetup {
    /// PIN format (`Pin4`, `Pin6`, or `Alphanumeric`).
    pub kind: PinKind,
    /// Cleartext PIN hashed via PBKDF2-HMAC-SHA256 into `/etc/neodesk/pins/<user>.toml`.
    pub pin: String,
}

impl fmt::Debug for PinSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinSetup").field("kind", &self.kind).field("pin", &"[REDACTED]").finish()
    }
}

/// Write salted PBKDF2-HMAC-SHA256 PIN record (`0600` -> `0640`) and public `.meta` (`0644`)
/// inside `<root>/etc/neodesk/pins/` for `username` (`H282`).
///
/// # Errors
/// Returns a human-readable error if the username or PIN is invalid or writing fails.
pub fn write_target_pin_files(
    root: &Path,
    username: &str,
    setup: &PinSetup,
    iterations: u32,
) -> Result<PathBuf, String> {
    if !pin::is_valid_username(username) {
        return Err(format!("invalid username for PIN setup: {username:?}"));
    }
    let record = pin::create_record(setup.kind, &setup.pin, iterations)?;
    let pins_dir = root.join("etc/neodesk/pins");
    fs::create_dir_all(&pins_dir).map_err(|err| format!("mkdir etc/neodesk/pins: {err}"))?;
    fs::set_permissions(&pins_dir, fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("chmod etc/neodesk/pins: {err}"))?;
    let rec_path = pin::record_path(&pins_dir, username).ok_or_else(|| "invalid PIN record path".to_owned())?;
    let meta_path = pin::meta_path(&pins_dir, username).ok_or_else(|| "invalid PIN meta path".to_owned())?;

    let rec_fd = rustix::fs::open(
        &rec_path,
        rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::TRUNC
            | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .map_err(|err| format!("create PIN record {}: {err}", rec_path.display()))?;
    let mut rec_file = fs::File::from(rec_fd);
    rec_file
        .write_all(pin::render_record(&record).as_bytes())
        .map_err(|err| format!("write PIN record {}: {err}", rec_path.display()))?;
    rec_file.sync_all().map_err(|err| format!("sync PIN record {}: {err}", rec_path.display()))?;
    drop(rec_file);
    fs::set_permissions(&rec_path, fs::Permissions::from_mode(0o640))
        .map_err(|err| format!("chmod PIN record {}: {err}", rec_path.display()))?;
    fs::write(&meta_path, pin::render_meta(PinMeta { enabled: true, kind: setup.kind }))
        .map_err(|err| format!("write PIN metadata {}: {err}", meta_path.display()))?;
    fs::set_permissions(&meta_path, fs::Permissions::from_mode(0o644))
        .map_err(|err| format!("chmod PIN metadata {}: {err}", meta_path.display()))?;
    Ok(rec_path)
}

/// New user account credentials passed cleanly into [`finalize_live_target`] (never logged or put in argv).
#[derive(Debug, Clone)]
pub struct AccountSpec<'a> {
    /// Validated lowercase POSIX username for the primary administrator.
    pub username: &'a str,
    /// Display name written into GECOS.
    pub full_name: &'a str,
    /// Account password piped strictly over stdin to `chpasswd`.
    pub password: &'a str,
    /// Friendly disk label for the Recovery Key document.
    pub device_label: &'a str,
    /// Optional additional standard or administrator accounts created during setup.
    pub extra_users: &'a [ExtraUser],
    /// Whether to enable the sandboxed, non-admin Guest account.
    pub enable_guest: bool,
    /// Optional login/unlock PIN for the primary administrator account (`H282`).
    pub primary_pin: Option<&'a PinSetup>,
    /// Optional PIN protecting the Guest account from unwanted entry (`H282`).
    pub guest_pin: Option<&'a PinSetup>,
    /// Selected time zone and keyboard layout (`#111`).
    pub region: &'a RegionConfig,
}

/// Strip live-ISO-only artifacts from the installed target root and write installed greeter,
/// sudoers, hostname, and console settings so the freshly installed OS boots cleanly into NeoDesk.
///
/// # Errors
/// Returns a human-readable error on filesystem I/O failure.
pub fn cleanup_live_artifacts_for_target(root: &Path) -> Result<(), String> {
    for live_only in [
        "etc/mkinitcpio.conf.d/archiso.conf",
        "etc/sudoers.d/10-neodesk-live",
        "etc/neodesk-online-iso",
        "etc/systemd/system/multi-user.target.wants/neodesk-pxe-monitor.service",
        "etc/systemd/system/neodesk-pxe-monitor.service",
        "usr/local/bin/neodesk-pxe-monitor",
    ] {
        let p = root.join(live_only);
        if p.exists() || p.is_symlink() {
            fs::remove_file(&p).map_err(|err| format!("remove live artifact {}: {err}", p.display()))?;
        }
    }
    // Mask systemd-networkd-wait-online on installed systems too (NetworkManager owns links).
    let sys_dir = root.join("etc/systemd/system");
    fs::create_dir_all(&sys_dir).map_err(|err| format!("mkdir etc/systemd/system: {err}"))?;
    let wait_online = sys_dir.join("systemd-networkd-wait-online.service");
    if !wait_online.exists() && !wait_online.is_symlink() {
        std::os::unix::fs::symlink("/dev/null", &wait_online)
            .map_err(|err| format!("mask systemd-networkd-wait-online: {err}"))?;
    }
    let installed_greeter = root.join("usr/share/neodesk/greetd.toml");
    if installed_greeter.is_file() {
        let greetd_dir = root.join("etc/greetd");
        fs::create_dir_all(&greetd_dir).map_err(|err| format!("mkdir etc/greetd: {err}"))?;
        fs::copy(&installed_greeter, greetd_dir.join("config.toml"))
            .map_err(|err| format!("install greetd config: {err}"))?;
    }
    let greeter_tpl = root.join("usr/share/neodesk/greeter.toml");
    let greeter_dest = root.join("etc/neodesk/greeter.toml");
    if greeter_tpl.is_file() && !greeter_dest.exists() {
        let neodesk_etc = root.join("etc/neodesk");
        fs::create_dir_all(&neodesk_etc).map_err(|err| format!("mkdir etc/neodesk: {err}"))?;
        fs::copy(&greeter_tpl, &greeter_dest).map_err(|err| format!("install etc/neodesk/greeter.toml: {err}"))?;
    }
    // Install greetd silent handoff drop-ins (holds Plymouth splash seamlessly until neodesk-greeter draws, zero VT text).
    let greetd_dropin_src = root.join("usr/lib/systemd/system/greetd.service.d/10-neodesk-silent.conf");
    if !greetd_dropin_src.is_file() {
        let dropin_dir = root.join("etc/systemd/system/greetd.service.d");
        fs::create_dir_all(&dropin_dir).map_err(|err| format!("mkdir greetd.service.d: {err}"))?;
        fs::write(
            dropin_dir.join("10-neodesk-silent.conf"),
            "[Unit]\n\
             Conflicts=getty@tty1.service plymouth-quit.service\n\
             After=systemd-user-sessions.service plymouth-start.service\n\
             OnFailure=plymouth-quit.service\n\
             \n\
             [Service]\n\
             Type=simple\n\
             TTYPath=/dev/tty1\n\
             StandardInput=tty\n\
             StandardOutput=null\n\
             StandardError=null\n\
             TTYReset=no\n\
             TTYVHangup=yes\n\
             TTYVTDisallocate=no\n\
             ExecStartPre=-/usr/bin/plymouth quit --retain-splash\n",
        )
        .map_err(|err| format!("write 10-neodesk-silent.conf: {err}"))?;
    }
    let pqw_dropin_src = root.join("usr/lib/systemd/system/plymouth-quit-wait.service.d/10-neodesk-greetd.conf");
    if !pqw_dropin_src.is_file() {
        let pqw_dir = root.join("etc/systemd/system/plymouth-quit-wait.service.d");
        fs::create_dir_all(&pqw_dir).map_err(|err| format!("mkdir plymouth-quit-wait.service.d: {err}"))?;
        fs::write(
            pqw_dir.join("10-neodesk-greetd.conf"),
            "[Unit]\n\
             ConditionPathExists=!/etc/greetd/config.toml\n",
        )
        .map_err(|err| format!("write 10-neodesk-greetd.conf: {err}"))?;
    }
    // Configure PAM for greetd, neodesk-lock, neodesk-passwd-check, passwd, and sudo with
    // automatic machine-sealed keyring/wallet unlock across password, Touch ID, and PIN.
    install_target_pam_configs(root)?;
    let plymouth_src = root.join("usr/share/neodesk/os/plymouthd.conf");
    if plymouth_src.is_file() {
        let plymouth_dir = root.join("etc/plymouth");
        fs::create_dir_all(&plymouth_dir).map_err(|err| format!("mkdir etc/plymouth: {err}"))?;
        fs::copy(&plymouth_src, plymouth_dir.join("plymouthd.conf"))
            .map_err(|err| format!("install etc/plymouth/plymouthd.conf: {err}"))?;
    }
    let sudoers_dir = root.join("etc/sudoers.d");
    fs::create_dir_all(&sudoers_dir).map_err(|err| format!("mkdir etc/sudoers.d: {err}"))?;
    let wheel_rule = sudoers_dir.join("10-wheel");
    fs::write(&wheel_rule, "%wheel ALL=(ALL:ALL) ALL\n").map_err(|err| format!("write 10-wheel: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&wheel_rule, fs::Permissions::from_mode(0o440))
            .map_err(|err| format!("chmod 10-wheel: {err}"))?;
    }
    fs::write(root.join("etc/hostname"), "neodesk\n").map_err(|err| format!("write hostname: {err}"))?;
    configure_target_locale_files(root)?;
    Ok(())
}

/// Enable `en_US.UTF-8 UTF-8` in `<root>/etc/locale.gen` and write `LANG=en_US.UTF-8` to
/// `<root>/etc/locale.conf` so `locale-gen` produces a working UTF-8 system locale on first boot.
///
/// # Errors
/// Returns an error if `/etc/locale.conf` or `/etc/locale.gen` cannot be written.
pub fn configure_target_locale_files(root: &Path) -> Result<(), String> {
    let etc_dir = root.join("etc");
    fs::create_dir_all(&etc_dir).map_err(|err| format!("mkdir etc: {err}"))?;
    fs::write(etc_dir.join("locale.conf"), "LANG=en_US.UTF-8\n")
        .map_err(|err| format!("write etc/locale.conf: {err}"))?;
    let locale_gen = etc_dir.join("locale.gen");
    let existing = fs::read_to_string(&locale_gen).unwrap_or_default();
    let has_active_en_us = existing.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('#') && trimmed.starts_with("en_US.UTF-8")
    });
    if !has_active_en_us {
        let mut out = String::with_capacity(existing.len() + 32);
        let mut uncommented = false;
        for line in existing.lines() {
            let trimmed = line.trim();
            if !uncommented && (trimmed == "#en_US.UTF-8 UTF-8" || trimmed == "# en_US.UTF-8 UTF-8") {
                out.push_str("en_US.UTF-8 UTF-8\n");
                uncommented = true;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !uncommented {
            out.push_str("en_US.UTF-8 UTF-8\n");
        }
        fs::write(&locale_gen, out).map_err(|err| format!("write etc/locale.gen: {err}"))?;
    }
    Ok(())
}

/// Install target `greetd` PAM configuration and wire `neodesk-passwd-check`, `passwd`, and `sudo`
/// so `login.keyring`, `KWallet`, and `/var/lib/neodesk/keyring-seal/<user>.cred` stay synchronized automatically.
fn install_target_pam_configs(root: &Path) -> Result<(), String> {
    let pam_dir = root.join("etc/pam.d");
    fs::create_dir_all(&pam_dir).map_err(|err| format!("mkdir etc/pam.d: {err}"))?;
    let pam_greetd_src = root.join("usr/share/neodesk/pam-greetd");
    if pam_greetd_src.is_file() {
        fs::copy(&pam_greetd_src, pam_dir.join("greetd")).map_err(|err| format!("install etc/pam.d/greetd: {err}"))?;
    } else {
        fs::write(
            pam_dir.join("greetd"),
            "#%PAM-1.0\n\
             auth        requisite                                       pam_nologin.so\n\
             auth        required                                        pam_faillock.so preauth\n\
             auth        [success=4 default=ignore]                      pam_neodesk_pin.so\n\
             auth        [success=2 new_authtok_reqd=2 default=ignore]   pam_unix.so try_first_pass likeauth nullok\n\
             -auth       [success=2 default=ignore]                      pam_fprintd.so timeout=5 max-tries=1\n\
             auth        [default=die]                                   pam_faillock.so authfail\n\
             -auth       [success=1 default=1]                           pam_neodesk_pin.so keyring_save\n\
             -auth       optional                                        pam_neodesk_pin.so keyring_load\n\
             auth        required                                        pam_faillock.so authsucc\n\
             auth        required                                        pam_env.so\n\
             auth        [success=2 default=ignore]                      pam_succeed_if.so quiet uid < 1000\n\
             -auth       optional                                        pam_gnome_keyring.so\n\
             -auth       optional                                        pam_kwallet5.so\n\
             account     include                                         system-local-login\n\
             password    include                                         system-local-login\n\
             -password   optional                                        pam_gnome_keyring.so use_authtok\n\
             -password   optional                                        pam_kwallet5.so use_authtok\n\
             -password   optional                                        pam_neodesk_pin.so keyring_save\n\
             session     optional                                        pam_loginuid.so\n\
             session     optional                                        pam_keyinit.so force revoke\n\
             session     required                                        pam_limits.so\n\
             session     required                                        pam_unix.so\n\
             session     optional                                        pam_umask.so\n\
             -session    optional                                        pam_systemd.so\n\
             session     required                                        pam_env.so\n\
             session     [success=2 default=ignore]                      pam_succeed_if.so quiet uid < 1000\n\
             -session    optional                                        pam_gnome_keyring.so auto_start\n\
             -session    optional                                        pam_kwallet5.so auto_start\n",
        )
        .map_err(|err| format!("write etc/pam.d/greetd: {err}"))?;
    }
    ensure_keyring_pam_wiring(&pam_dir)
}

/// Ensure `/etc/pam.d/neodesk-passwd-check`, `/etc/pam.d/passwd`, and `/etc/pam.d/sudo` inside `pam_dir`
/// keep `login.keyring`, `KWallet`, and `/var/lib/neodesk/keyring-seal/<user>.cred` synchronized automatically.
fn ensure_keyring_pam_wiring(pam_dir: &Path) -> Result<(), String> {
    let check_path = pam_dir.join("neodesk-passwd-check");
    if !check_path.is_file() {
        fs::write(
            &check_path,
            "#%PAM-1.0\n\
             auth        required                                        pam_unix.so nullok\n\
             account     required                                        pam_unix.so\n",
        )
        .map_err(|err| format!("write etc/pam.d/neodesk-passwd-check: {err}"))?;
    }

    let passwd_path = pam_dir.join("passwd");
    if passwd_path.is_file() {
        let mut content = fs::read_to_string(&passwd_path).map_err(|err| format!("read etc/pam.d/passwd: {err}"))?;
        let mut changed = false;
        if !content.ends_with('\n') {
            content.push('\n');
        }
        for line in [
            "-password   optional    pam_gnome_keyring.so use_authtok",
            "-password   optional    pam_kwallet5.so use_authtok",
            "-password   optional    pam_neodesk_pin.so keyring_save",
        ] {
            let needle = line.split_whitespace().nth(2).unwrap_or(line);
            if !content.contains(needle) {
                content.push_str(line);
                content.push('\n');
                changed = true;
            }
        }
        if changed {
            fs::write(&passwd_path, content).map_err(|err| format!("write etc/pam.d/passwd: {err}"))?;
        }
    }

    let sudo_path = pam_dir.join("sudo");
    if sudo_path.is_file() {
        let content = fs::read_to_string(&sudo_path).map_err(|err| format!("read etc/pam.d/sudo: {err}"))?;
        if !content.contains("pam_neodesk_pin.so") {
            let mut out = String::with_capacity(content.len() + 64);
            let mut inserted = false;
            for line in content.lines() {
                out.push_str(line);
                out.push('\n');
                if !inserted && line.trim_start().starts_with("auth") && line.contains("system-auth") {
                    out.push_str("-auth\t\toptional\tpam_neodesk_pin.so keyring_save\n");
                    inserted = true;
                }
            }
            if inserted {
                fs::write(&sudo_path, out).map_err(|err| format!("write etc/pam.d/sudo: {err}"))?;
            }
        }
    }
    Ok(())
}

fn seal_target_user_keyring(root: &Path, username: &str, password: &str) {
    if password.is_empty() || username.is_empty() {
        return;
    }
    let seal_dir = root.join("var/lib/neodesk/keyring-seal");
    if fs::create_dir_all(&seal_dir).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&seal_dir, fs::Permissions::from_mode(0o700));
    }
    let cred_in_chroot = format!("/var/lib/neodesk/keyring-seal/{username}.cred");
    let cred_name = format!("--name=neodesk-keyring-{username}");
    // Best-effort host-key sealing inside the installed root so first-boot Touch ID / PIN
    // logins unlock login.keyring with zero prompts before the user ever types their password again.
    let _ = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemd-creds", "setup"], None);
    let _ = run_logged(
        "/usr/bin/arch-chroot",
        &[TARGET_MOUNT, "/usr/bin/systemd-creds", "encrypt", "--with-key=host", &cred_name, "-", &cred_in_chroot],
        Some(password.as_bytes()),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cred_host = seal_dir.join(format!("{username}.cred"));
        if cred_host.is_file() {
            let _ = fs::set_permissions(&cred_host, fs::Permissions::from_mode(0o600));
        }
    }
}

fn provision_user_standard_folders(root: &Path, username: &str) {
    let target_home = root.join("home").join(username);
    neodesk_core::paths::ensure_standard_user_dirs(&target_home);
    let owner = format!("{username}:{username}");
    let chroot_home = format!("/home/{username}");
    let _ = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chown", "-R", &owner, &chroot_home], None);
}

fn provision_target_users(root: &Path, account: &AccountSpec<'_>) -> Result<(), String> {
    neodesk_core::paths::ensure_standard_user_dirs(&root.join("etc/skel"));
    run_logged(
        "/usr/bin/arch-chroot",
        &[TARGET_MOUNT, "/usr/bin/useradd", "-m", "-G", user_groups(true), "-c", account.full_name, account.username],
        None,
    )?;
    write_user_keyboard_layout(&root.join("home").join(account.username), &account.region.kb_layout)?;
    provision_user_standard_folders(root, account.username);
    let chpasswd_input = format!("{}:{}\n", account.username, account.password);
    run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chpasswd"], Some(chpasswd_input.as_bytes()))?;
    seal_target_user_keyring(root, account.username, account.password);
    if let Some(pin_setup) = account.primary_pin {
        write_target_pin_files(root, account.username, pin_setup, DEFAULT_ITERATIONS)?;
        let owner_group = format!("root:{}", account.username);
        let target_rec = format!("/etc/neodesk/pins/{}.toml", account.username);
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chown", &owner_group, "--", &target_rec], None)?;
    }

    for extra in account.extra_users {
        run_logged(
            "/usr/bin/arch-chroot",
            &[
                TARGET_MOUNT,
                "/usr/bin/useradd",
                "-m",
                "-G",
                user_groups(extra.is_admin),
                "-c",
                &extra.full_name,
                &extra.username,
            ],
            None,
        )?;
        write_user_keyboard_layout(&root.join("home").join(&extra.username), &account.region.kb_layout)?;
        provision_user_standard_folders(root, &extra.username);
        let extra_pass = format!("{}:{}\n", extra.username, extra.password);
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chpasswd"], Some(extra_pass.as_bytes()))?;
        seal_target_user_keyring(root, &extra.username, &extra.password);
    }

    if account.enable_guest {
        run_logged(
            "/usr/bin/arch-chroot",
            &[TARGET_MOUNT, "/usr/bin/useradd", "-m", "-G", GUEST_GROUPS, "-c", "Guest", GUEST_USERNAME],
            None,
        )?;
        write_user_keyboard_layout(&root.join("home").join(GUEST_USERNAME), &account.region.kb_layout)?;
        provision_user_standard_folders(root, GUEST_USERNAME);
        if let Some(guest_pin) = account.guest_pin {
            // Lock Unix password so empty-password login is blocked by PAM and only the Guest PIN succeeds (`H282`).
            run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/passwd", "-l", GUEST_USERNAME], None)?;
            write_target_pin_files(root, GUEST_USERNAME, guest_pin, DEFAULT_ITERATIONS)?;
            let owner_group = format!("root:{GUEST_USERNAME}");
            let target_rec = format!("/etc/neodesk/pins/{GUEST_USERNAME}.toml");
            run_logged(
                "/usr/bin/arch-chroot",
                &[TARGET_MOUNT, "/usr/bin/chown", &owner_group, "--", &target_rec],
                None,
            )?;
        } else {
            run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/passwd", "-d", GUEST_USERNAME], None)?;
        }
        remove_stale_guest_tmpfiles(root)?;
    }
    Ok(())
}

/// Prefix denoting a verified Flathub Flatpak application ID inside optional installer selections
/// (e.g. `"flatpak:com.google.Chrome"`).
pub const FLATPAK_PKG_PREFIX: &str = "flatpak:";

/// Partition `extra_packages` into `(pacman_packages, flatpak_app_ids)` cleanly so Flathub apps
/// such as Google Chrome (`flatpak:com.google.Chrome`) are never passed to `pacman`.
#[must_use]
pub fn split_target_packages<'a>(extra_packages: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut pacman = BTreeSet::new();
    let mut flatpak = BTreeSet::new();
    for &entry in extra_packages {
        if let Some(app_id) = entry.strip_prefix(FLATPAK_PKG_PREFIX) {
            if !app_id.is_empty() {
                flatpak.insert(app_id);
            }
        } else if !entry.is_empty() {
            pacman.insert(entry);
        }
    }
    (pacman.into_iter().collect(), flatpak.into_iter().collect())
}

/// Resolve the deduplicated list of Arch packages to install into the target OS root
/// (hardware GPU drivers, online-ISO full-OS completion packages when booted from the
/// `< 2.0 GiB` Direct Online ISO, plus user-selected optional software bundles).
#[must_use]
pub fn target_install_packages<'a>(
    gpus: &[GpuVendor],
    is_online_iso: bool,
    extra_packages: &[&'a str],
) -> Vec<&'a str> {
    let nvidia_branch = gpus.contains(&GpuVendor::Nvidia).then_some(NvidiaDriverBranch::OpenModern);
    target_install_packages_with_nvidia(gpus, nvidia_branch, is_online_iso, extra_packages)
}

/// Generation-aware variant of [`target_install_packages`] selecting `nvidia-580xx-*` for
/// Maxwell/Pascal/Volta (e.g. GTX 1080 Ti), `nvidia-open-dkms` for Turing+, or Mesa Nouveau
/// for pre-Maxwell GPUs.
#[must_use]
pub fn target_install_packages_with_nvidia<'a>(
    gpus: &[GpuVendor],
    nvidia_branch: Option<NvidiaDriverBranch>,
    is_online_iso: bool,
    extra_packages: &[&'a str],
) -> Vec<&'a str> {
    let (pacman_extra, _) = split_target_packages(extra_packages);
    let mut pkgs: BTreeSet<&'a str> = gpu_driver_packages_with_nvidia(gpus, nvidia_branch).into_iter().collect();
    if is_online_iso {
        pkgs.extend(ONLINE_COMPLETION_PACKAGES.iter().copied());
    }
    if matches!(nvidia_branch, Some(NvidiaDriverBranch::OpenModern | NvidiaDriverBranch::Legacy580)) {
        // Ensure matching kernel headers are installed so DKMS always builds `nvidia.ko` cleanly (`H3`).
        pkgs.insert("linux-zen-headers");
        pkgs.insert("linux-lts-headers");
    }
    pkgs.extend(pacman_extra);
    pkgs.into_iter().collect()
}

/// Finalize account, CNSA 2.0 `0600` Desktop Recovery Key, `[multilib]` + GPU drivers + parallel
/// optional app bundles, unified Limine UEFI+Legacy BIOS bootloader, and cleanly unmount `/mnt`.
///
/// # Errors
/// Returns an error if finalization or bootloader installation fails.
pub fn finalize_live_target(
    plan: &PartitionPlan,
    mounted: &MountedTarget,
    account: &AccountSpec<'_>,
    recovery_key: Option<&RecoveryKey>,
    extra_packages: &[&str],
    emit: &mut dyn FnMut(f64, &str),
) -> Result<(), String> {
    let root = Path::new(TARGET_MOUNT);
    emit(0.76, "Writing fstab, [multilib], and CNSA 2.0 Post-Quantum boot configuration…");
    fs::write(root.join("etc/fstab"), render_fstab(&mounted.esp_uuid, &mounted.root_uuid))
        .map_err(|err| format!("write fstab: {err}"))?;
    let pacman_path = root.join("etc/pacman.conf");
    if let Ok(raw) = fs::read_to_string(&pacman_path) {
        fs::write(&pacman_path, enable_multilib_and_parallel_downloads(&raw))
            .map_err(|err| format!("write pacman.conf: {err}"))?;
    }
    let mirror_dir = root.join("etc/pacman.d");
    let _ = fs::create_dir_all(&mirror_dir);
    let neodesk_mirror = mirror_dir.join("neodesk-mirrorlist");
    if !neodesk_mirror.exists() {
        fs::write(&neodesk_mirror, DEFAULT_NEODESK_MIRRORLIST)
            .map_err(|err| format!("write neodesk-mirrorlist: {err}"))?;
    }
    if ensure_target_arch_mirrorlist(root)? {
        log_line("Populated /mnt/etc/pacman.d/mirrorlist with geo-routed HTTPS Arch mirrors.");
    }
    let mkinit_dir = root.join("etc/mkinitcpio.conf.d");
    fs::create_dir_all(&mkinit_dir).map_err(|err| format!("mkdir mkinitcpio.conf.d: {err}"))?;
    let kms_mods = detect_early_kms_modules();
    if !kms_mods.is_empty() {
        let kms_conf = format!(
            "# Generated by NeoDesk OS Installer (early KMS preload for graphical Plymouth)\nMODULES+=({})\n",
            kms_mods.join(" ")
        );
        fs::write(mkinit_dir.join("98-neodesk-kms.conf"), kms_conf)
            .map_err(|err| format!("write mkinitcpio kms conf: {err}"))?;
    }
    fs::write(mkinit_dir.join("99-neodesk.conf"), render_mkinitcpio_neodesk_conf())
        .map_err(|err| format!("write mkinitcpio conf: {err}"))?;
    cleanup_live_artifacts_for_target(root)?;
    configure_target_region_and_keyboard(root, account.region)?;
    initialize_target_machine_and_services(root)?;

    emit(0.84, "Creating user accounts and saving Recovery Key safely…");
    provision_target_users(root, account)?;

    if let Some(rk) = recovery_key {
        let desktop_file = root.join("home").join(account.username).join("Desktop").join(DESKTOP_RECOVERY_FILENAME);
        let doc = render_recovery_key_document(rk, account.username, account.device_label);
        write_recovery_key_file(&desktop_file, &doc)?;
        let owner = format!("{}:{}", account.username, account.username);
        let desktop_dir = format!("/home/{}/Desktop", account.username);
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chown", "-R", &owner, &desktop_dir], None)?;
    }

    let is_online_iso = Path::new(ONLINE_ISO_MARKER).exists();
    let pci_root = Path::new("/sys/bus/pci/devices");
    let gpus = detect_gpus_in(pci_root);
    let nvidia_gpus = detect_nvidia_gpus_in(pci_root);
    let nvidia_branch = required_driver_branch(&nvidia_gpus);
    let has_proprietary_nvidia =
        matches!(nvidia_branch, Some(NvidiaDriverBranch::OpenModern | NvidiaDriverBranch::Legacy580));
    let (_, flatpak_apps) = split_target_packages(extra_packages);
    install_missing_target_packages(root, &gpus, nvidia_branch, is_online_iso, extra_packages, emit)?;
    enable_target_services(root, account.enable_guest)?;
    let nvidia_module_ready = configure_target_nvidia_support(root, nvidia_branch);

    finalize_target_services_and_caches(root, &flatpak_apps, emit)?;
    configure_target_browser_selection(root, account, extra_packages);

    emit(0.93, "Staging Linux kernels & building fast boot image (mkinitcpio)…");
    let staged_kernels = stage_target_kernels(root)?;
    log_line(&format!("Staged kernels into /mnt/boot: {}", staged_kernels.join(", ")));
    run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/mkinitcpio", "-P"], None)?;

    emit(0.96, "Installing silent unified UEFI + Legacy BIOS bootloader (Limine)…");
    let is_uefi = Path::new("/sys/firmware/efi/efivars").is_dir();
    install_target_limine_bootloader(root, plan, mounted, has_proprietary_nvidia && nvidia_module_ready)?;
    verify_target_boot_artifacts_for_mode(root, &staged_kernels, is_uefi)?;
    if !root.join("usr/bin/neodesk-greeter").is_file() {
        return Err("target desktop verification failed: /usr/bin/neodesk-greeter is missing".to_owned());
    }

    let _ = run_logged("/usr/bin/sync", &[], None);
    let _ = run_logged("/usr/bin/umount", &["-R", TARGET_MOUNT], None);
    Ok(())
}

fn initialize_target_machine_and_services(root: &Path) -> Result<(), String> {
    let machine_id_path = root.join("etc/machine-id");
    let needs_machine_id = fs::read_to_string(&machine_id_path).map_or(true, |raw| {
        let trimmed = raw.trim();
        trimmed.is_empty() || trimmed == "uninitialized"
    });
    if needs_machine_id {
        let _ = fs::remove_file(&machine_id_path);
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemd-machine-id-setup"], None)
            .map_err(|err| format!("initialize /etc/machine-id: {err}"))?;
    }
    run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/locale-gen"], None)
        .map_err(|err| format!("generate target locales (locale-gen): {err}"))?;
    if root.join("home/live").exists()
        && let Err(err) = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/userdel", "-r", "live"], None)
    {
        log_line(&format!("note: could not remove live ISO user (may already be absent): {err}"));
    }
    run_logged(
        "/usr/bin/arch-chroot",
        &[TARGET_MOUNT, "/usr/bin/usermod", "-aG", "video,input,seat,render", "greeter"],
        None,
    )
    .map_err(|err| format!("configure greeter GPU/input groups: {err}"))?;
    let nss_path = root.join("etc/nsswitch.conf");
    if nss_path.is_file() {
        let nss = fs::read_to_string(&nss_path).map_err(|err| format!("read {}: {err}", nss_path.display()))?;
        let updated = ensure_nsswitch_mdns(&nss);
        if updated != nss {
            fs::write(&nss_path, updated).map_err(|err| format!("write {}: {err}", nss_path.display()))?;
        }
    }
    Ok(())
}

/// Return the mandatory target `systemd` units to enable inside `/mnt` (`neodesk-guest-reset.service`
/// is included strictly when `enable_guest` is true, `M1`).
#[must_use]
pub fn mandatory_target_services(enable_guest: bool) -> Vec<&'static str> {
    let mut units = vec!["greetd.service", "NetworkManager.service", "firewalld.service", "systemd-timesyncd.service"];
    if enable_guest {
        units.push(GUEST_RESET_SERVICE);
    }
    units
}

/// Enable target `systemd` units AFTER all packages (including online-ISO completion packages and
/// `neodesk`) are installed, enabling each unit individually so one optional missing unit never
/// aborts the rest, treating `greetd.service` and `firewalld.service` as mandatory (`H2`), and
/// enabling `neodesk-guest-reset.service` only when Guest is enabled (`M1`).
fn enable_target_services(root: &Path, enable_guest: bool) -> Result<(), String> {
    const OPTIONAL_UNITS: &[&str] = &[
        "bluetooth.service",
        "avahi-daemon.socket",
        "cups.socket",
        "cups-browsed.service",
        "pcscd.socket",
        "ModemManager.service",
        "bolt.service",
        "power-profiles-daemon.service",
        "scx_lavd.service",
        "neodesk-gpu-driver.service",
        "neodesk-restrictions.service",
        "neodesk-restrictions-time.timer",
        "seatd.service",
        "displaylink.service",
    ];
    if enable_guest {
        remove_stale_guest_tmpfiles(root)?;
    }
    for unit in mandatory_target_services(enable_guest) {
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemctl", "enable", unit], None)
            .map_err(|err| format!("failed to enable mandatory service {unit}: {err}"))?;
    }
    for unit in OPTIONAL_UNITS {
        if root.join("usr/lib/systemd/system").join(unit).is_file() {
            let _ = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemctl", "enable", unit], None);
        }
    }
    Ok(())
}

/// Ensure `/etc/nsswitch.conf` resolves `.local` mDNS devices (`AirPrint`, `Mopria`, `NAS`, `AirPlay`) via `mdns_minimal`.
#[must_use]
pub fn ensure_nsswitch_mdns(text: &str) -> String {
    if text.contains("mdns_minimal") {
        return text.to_owned();
    }
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("hosts:") {
            if let Some(pos) = line.find("resolve") {
                let mut patched = String::with_capacity(line.len() + 32);
                patched.push_str(&line[..pos]);
                patched.push_str("mdns_minimal [NOTFOUND=return] ");
                patched.push_str(&line[pos..]);
                lines.push(patched);
            } else if let Some(pos) = line.find("dns") {
                let mut patched = String::with_capacity(line.len() + 32);
                patched.push_str(&line[..pos]);
                patched.push_str("mdns_minimal [NOTFOUND=return] ");
                patched.push_str(&line[pos..]);
                lines.push(patched);
            } else {
                lines.push(format!("{line} mdns_minimal [NOTFOUND=return]"));
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    lines.join("\n") + "\n"
}

/// Compute the ordered `pacman-key` commands needed inside target `/mnt` (`#107`).
///
/// `neodesk-keyring`'s `post_install` creates `etc/pacman.d/gnupg/pubring.gpg` containing ONLY
/// NeoDesk's signing key while building the ISO, so gating `--populate archlinux` behind
/// `!pubring.gpg` left target installs with `"unknown trust"` on every Arch package. Always run
/// `--populate archlinux` and `--populate neodesk` whenever their keyring files are present,
/// keeping only `--init` conditional on an absent `pubring.gpg`.
#[must_use]
pub fn target_keyring_commands(root: &Path) -> Vec<Vec<String>> {
    let mut cmds = Vec::new();
    if !root.join("etc/pacman.d/gnupg/pubring.gpg").is_file() {
        cmds.push(vec!["/usr/bin/pacman-key".to_owned(), "--init".to_owned()]);
    }
    if root.join("usr/share/pacman/keyrings/archlinux.gpg").is_file() {
        cmds.push(vec!["/usr/bin/pacman-key".to_owned(), "--populate".to_owned(), "archlinux".to_owned()]);
    }
    if root.join("usr/share/pacman/keyrings/neodesk.gpg").is_file() {
        cmds.push(vec!["/usr/bin/pacman-key".to_owned(), "--populate".to_owned(), "neodesk".to_owned()]);
    }
    cmds
}

/// Build the `arch-chroot` argument vector that replaces `neodesk-live` with the staged full
/// `neodesk` package inside `/mnt` using the target's configured Arch mirrorlist (`#109`).
#[must_use]
pub fn offline_package_install_argv(pkg_filename: &str) -> Vec<String> {
    vec![
        TARGET_MOUNT.to_owned(),
        "/usr/bin/pacman".to_owned(),
        "-U".to_owned(),
        "--noconfirm".to_owned(),
        "--ask".to_owned(),
        "4".to_owned(),
        format!("/{ONLINE_OFFLINE_PKG_DIR}/{pkg_filename}"),
    ]
}

fn initialize_target_pacman_keyring(root: &Path) -> Result<(), String> {
    for cmd in target_keyring_commands(root) {
        let mut argv = vec![TARGET_MOUNT];
        argv.extend(cmd.iter().map(String::as_str));
        run_logged("/usr/bin/arch-chroot", &argv, None)
            .map_err(|err| format!("configure target pacman keyring ({}): {err}", cmd.join(" ")))?;
    }
    Ok(())
}

/// The `pacman` arguments that take the NVIDIA drivers off the new system which this PC has no use for. The ISO brings
/// them for everybody, and they were copied along.
///
/// A card that is added later gets its driver at the next start, from `neodesk-helper gpu-sync`.
fn unneeded_driver_removal_argv(
    nvidia_branch: Option<NvidiaDriverBranch>,
    installed: &BTreeSet<String>,
) -> Option<Vec<&'static str>> {
    let (remove, packages) = match nvidia_branch {
        // Everything that only these drivers needed goes along.
        None => ("-Rns", installed_driver_packages(installed)),
        // Cards older than Maxwell run on Nouveau, which must never be blacklisted on the installed system.
        Some(NvidiaDriverBranch::NouveauFallback) => (
            "-Rdd",
            conflicting_driver_packages(NvidiaDriverBranch::NouveauFallback)
                .iter()
                .copied()
                .filter(|package| installed.contains(*package))
                .collect(),
        ),
        Some(NvidiaDriverBranch::OpenModern | NvidiaDriverBranch::Legacy580) => return None,
    };
    (!packages.is_empty()).then(|| {
        let mut argv = vec![TARGET_MOUNT, "/usr/bin/pacman", remove, "--noconfirm", "--"];
        argv.extend(packages);
        argv
    })
}

fn install_missing_target_packages(
    root: &Path,
    gpus: &[GpuVendor],
    nvidia_branch: Option<NvidiaDriverBranch>,
    is_online_iso: bool,
    extra_packages: &[&str],
    emit: &mut dyn FnMut(f64, &str),
) -> Result<(), String> {
    initialize_target_pacman_keyring(root)?;
    let pkgs = target_install_packages_with_nvidia(gpus, nvidia_branch, is_online_iso, extra_packages);
    let installed: BTreeSet<String> =
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/pacman", "-Qq"], None)
            .map_or_default(|out| out.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect());

    if let Some(argv) = unneeded_driver_removal_argv(nvidia_branch, &installed)
        && let Err(err) = run_logged("/usr/bin/arch-chroot", &argv, None)
    {
        log_line(&format!("The NVIDIA drivers that this PC doesn't need stay installed: {err}"));
    }

    if !pkgs.is_empty() {
        let missing: Vec<&str> = pkgs.into_iter().filter(|p| !installed.contains(*p)).collect();
        if missing.is_empty() {
            log_line("All hardware & requested packages are already installed offline; skipping pacman network sync.");
        } else {
            emit(0.90, &format!("Installing {} hardware & optional packages in parallel…", missing.len()));
            // `--ask 4` automatically confirms replacing conflicting nvidia-open-* <-> nvidia-580xx-*.
            let mut argv = vec![TARGET_MOUNT, "/usr/bin/pacman", "-Syu", "--noconfirm", "--ask", "4", "--needed", "--"];
            argv.extend(missing);
            let sync_res = run_logged("/usr/bin/arch-chroot", &argv, None);
            if is_online_iso {
                sync_res.map_err(|err| format!("online OS package installation failed: {err}"))?;
            } else if let Err(err) = sync_res {
                log_line(&format!("Offline/optional package sync skipped or partial: {err}"));
            }
        }
    }
    if is_online_iso {
        let pkg_dir = root.join(ONLINE_OFFLINE_PKG_DIR);
        let full_pkg = fs::read_dir(&pkg_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".pkg.tar.zst")));
        if let Some(full_pkg) = full_pkg
            && let Some(pkg_name) = full_pkg.file_name().and_then(|n| n.to_str())
        {
            // Replace `neodesk-live` with full `neodesk` atomically inside `arch-chroot /mnt` so
            // pacman uses the target's configured Arch mirrors and keyring (`H1`, `#109`).
            let argv_owned = offline_package_install_argv(pkg_name);
            let argv_refs: Vec<&str> = argv_owned.iter().map(String::as_str).collect();
            run_logged("/usr/bin/arch-chroot", &argv_refs, None)
                .map_err(|err| format!("failed to install full NeoDesk desktop package: {err}"))?;
        } else {
            run_logged(
                "/usr/bin/arch-chroot",
                &[TARGET_MOUNT, "/usr/bin/pacman", "-S", "--noconfirm", "--ask", "4", "neodesk"],
                None,
            )
            .map_err(|err| format!("failed to install NeoDesk desktop package from [neodesk]: {err}"))?;
        }
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/pacman", "-Q", "neodesk"], None)
            .map_err(|err| format!("post-install check failed: neodesk package missing ({err})"))?;
        // NeoDesk's fixed builds of Arch packages, where they are newer. A later system update does the same.
        let own_builds = [TARGET_MOUNT, "/usr/lib/neodesk/neodesk-helper", "own-builds"];
        if let Err(err) = run_logged("/usr/bin/arch-chroot", &own_builds, None) {
            log_line(&format!("NeoDesk's own builds of system packages come with the next update: {err}"));
        }
        let _ = fs::remove_dir_all(&pkg_dir);
    }
    Ok(())
}

/// Check whether EVERY installed kernel under `<root>/usr/lib/modules` has a built `nvidia.ko*` module
/// AND the expected NVIDIA DKMS branch package (`nvidia-580xx-dkms` or `nvidia-open-dkms`) is installed (`F`).
fn target_has_matching_nvidia_modules(root: &Path, branch: NvidiaDriverBranch) -> bool {
    let expected_pkg = match branch {
        NvidiaDriverBranch::Legacy580 => "nvidia-580xx-dkms",
        NvidiaDriverBranch::OpenModern => "nvidia-open-dkms",
        NvidiaDriverBranch::NouveauFallback => return false,
    };
    let pkg_ok =
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/pacman", "-Q", expected_pkg], None).is_ok();
    if !pkg_ok {
        return false;
    }
    let Ok(kernels) = fs::read_dir(root.join("usr/lib/modules")) else {
        return false;
    };
    let mut saw_kernel = false;
    for k in kernels.flatten() {
        if !k.path().join("vmlinuz").is_file() {
            continue;
        }
        saw_kernel = true;
        let has_mod = ["extramodules", "updates/dkms", "kernel/drivers/video"].iter().any(|sub| {
            fs::read_dir(k.path().join(sub))
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("nvidia.ko"))
        });
        if !has_mod {
            return false;
        }
    }
    saw_kernel
}

fn configure_target_nvidia_support(root: &Path, nvidia_branch: Option<NvidiaDriverBranch>) -> bool {
    let mkinit_dir = root.join("etc/mkinitcpio.conf.d");
    let mkinit_nv = mkinit_dir.join("98-neodesk-nvidia.conf");
    if let Some(branch @ (NvidiaDriverBranch::OpenModern | NvidiaDriverBranch::Legacy580)) = nvidia_branch {
        if target_has_matching_nvidia_modules(root, branch) {
            if let Err(err) = fs::create_dir_all(&mkinit_dir) {
                log_line(&format!("warning: mkdir {}: {err}", mkinit_dir.display()));
            } else if let Err(err) = fs::write(
                &mkinit_nv,
                "# NeoDesk OS early KMS preload for NVIDIA Wayland & silent Plymouth splash\n\
                 MODULES+=(nvidia nvidia_modeset nvidia_uvm nvidia_drm)\n",
            ) {
                log_line(&format!("warning: write {}: {err}", mkinit_nv.display()));
            }
            for unit in ["nvidia-suspend.service", "nvidia-hibernate.service", "nvidia-resume.service"] {
                if root.join("usr/lib/systemd/system").join(unit).is_file() {
                    let _ =
                        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemctl", "enable", unit], None);
                }
            }
            return true;
        }
        // Offline Pascal/Maxwell/Volta fallback: if the 580xx swap could not complete offline, remove
        // the incompatible ISO-bundled `nvidia-open` stack so `nouveau` isn't blacklisted on boot (`F`).
        if branch == NvidiaDriverBranch::Legacy580 {
            let installed: BTreeSet<String> =
                run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/pacman", "-Qq"], None)
                    .map_or_default(|out| out.lines().map(|l| l.trim().to_owned()).collect());
            let stale: Vec<&str> = conflicting_driver_packages(NvidiaDriverBranch::Legacy580)
                .iter()
                .copied()
                .filter(|p| installed.contains(*p))
                .collect();
            if !stale.is_empty() {
                let mut rm = vec![TARGET_MOUNT, "/usr/bin/pacman", "-Rdd", "--noconfirm", "--"];
                rm.extend(stale);
                let _ = run_logged("/usr/bin/arch-chroot", &rm, None);
            }
        }
    }
    let _ = fs::remove_file(&mkinit_nv);
    false
}

fn install_target_limine_bootloader(
    root: &Path,
    plan: &PartitionPlan,
    mounted: &MountedTarget,
    has_nvidia: bool,
) -> Result<(), String> {
    let limine_conf = render_installed_limine_conf(&mounted.root_uuid, mounted.luks_uuid.as_deref(), has_nvidia);
    let limine_dir = root.join("boot/limine");
    fs::create_dir_all(&limine_dir).map_err(|err| format!("mkdir /boot/limine: {err}"))?;
    fs::write(limine_dir.join("limine.conf"), limine_conf).map_err(|err| format!("write limine.conf: {err}"))?;
    let efi_boot = root.join("boot/EFI/BOOT");
    let efi_neodesk = root.join("boot/EFI/neodesk");
    fs::create_dir_all(&efi_boot).map_err(|err| format!("mkdir EFI/BOOT: {err}"))?;
    fs::create_dir_all(&efi_neodesk).map_err(|err| format!("mkdir EFI/neodesk: {err}"))?;
    let limine_efi = Path::new("/usr/share/limine/BOOTX64.EFI");
    if !limine_efi.is_file() {
        return Err(format!("missing Limine UEFI binary {}", limine_efi.display()));
    }
    fs::copy(limine_efi, efi_boot.join("BOOTX64.EFI")).map_err(|err| format!("install EFI/BOOT/BOOTX64.EFI: {err}"))?;
    fs::copy(limine_efi, efi_neodesk.join("BOOTX64.EFI"))
        .map_err(|err| format!("install EFI/neodesk/BOOTX64.EFI: {err}"))?;

    if Path::new("/sys/firmware/efi/efivars").is_dir() && Path::new("/usr/bin/efibootmgr").is_file() {
        if let Ok(existing) = run_logged("/usr/bin/efibootmgr", &[], None) {
            for bootnum in parse_neodesk_efi_bootnums(&existing) {
                let _ = run_logged("/usr/bin/efibootmgr", &["-b", &bootnum, "-B"], None);
            }
        }
        if let Some(esp_part_num) = parse_partition_number(&mounted.esp_dev) {
            let part_str = esp_part_num.to_string();
            let _ = run_logged(
                "/usr/bin/efibootmgr",
                &[
                    "--create",
                    "--disk",
                    &plan.parent_disk,
                    "--part",
                    &part_str,
                    "--label",
                    "NeoDesk OS",
                    "--loader",
                    r"\EFI\neodesk\BOOTX64.EFI",
                ],
                None,
            );
        }
    }

    if !Path::new("/sys/firmware/efi/efivars").is_dir() {
        let bios_sys = Path::new("/usr/share/limine/limine-bios.sys");
        if !bios_sys.is_file() {
            return Err(format!("Legacy BIOS install requires {} (not found on live image)", bios_sys.display()));
        }
        fs::copy(bios_sys, limine_dir.join("limine-bios.sys"))
            .map_err(|err| format!("install limine-bios.sys: {err}"))?;
        run_logged("/usr/bin/limine", &["bios-install", &plan.parent_disk], None)
            .map_err(|err| format!("install Limine Legacy BIOS boot sector on {}: {err}", plan.parent_disk))?;
    }
    Ok(())
}

fn configure_target_bluetooth(root: &Path) {
    let conf_path = root.join("etc/bluetooth/main.conf");
    let Ok(existing) = fs::read_to_string(&conf_path) else {
        return;
    };
    let mut out = String::with_capacity(existing.len() + 64);
    for line in existing.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#AutoEnable=") || trimmed.starts_with("AutoEnable=") {
            out.push_str("AutoEnable=true\n");
        } else if trimmed.starts_with("#FastConnectable") || trimmed.starts_with("FastConnectable") {
            out.push_str("FastConnectable = true\n");
        } else if trimmed.starts_with("#Experimental") || trimmed.starts_with("Experimental") {
            out.push_str("Experimental = true\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if let Err(err) = fs::write(&conf_path, out) {
        log_line(&format!("warning: write {}: {err}", conf_path.display()));
    }
}

fn finalize_target_services_and_caches(
    root: &Path,
    flatpak_apps: &[&str],
    emit: &mut dyn FnMut(f64, &str),
) -> Result<(), String> {
    const MANDATORY_USER_UNITS: &[&str] = &[
        "neodesk-warm.service",
        "neodesk-bar.service",
        "neodesk-indexer.service",
        "neodesk-explorer.service",
        "gnome-keyring-daemon.socket",
        "pipewire.socket",
        "pipewire-pulse.socket",
        "wireplumber.service",
    ];
    const OPTIONAL_USER_UNITS: &[&str] = &[
        "neodesk-office-update.timer",
        "neodesk-adobe-update.timer",
        "neodesk-onedrive.timer",
        "neodesk-usbmux-bridge.service",
        "neodesk-ble-bridge.service",
        "neodesk-android-sync.service",
        "neodesk-vr-bridge.service",
        "neodesk-headless-audio.service",
        "neodesk-update-check.timer",
    ];
    install_target_pam_configs(root)?;
    configure_target_bluetooth(root);
    for unit in MANDATORY_USER_UNITS {
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/systemctl", "--global", "enable", unit], None)
            .map_err(|err| format!("enable mandatory user service {unit}: {err}"))?;
    }
    for unit in OPTIONAL_USER_UNITS {
        if root.join("usr/lib/systemd/user").join(unit).is_file()
            && let Err(err) = run_logged(
                "/usr/bin/arch-chroot",
                &[TARGET_MOUNT, "/usr/bin/systemctl", "--global", "enable", unit],
                None,
            )
        {
            log_line(&format!("warning: could not enable optional user service {unit}: {err}"));
        }
    }
    let user_dirs_src = root.join("usr/share/neodesk/os/user-dirs.defaults");
    if user_dirs_src.is_file() {
        fs::copy(&user_dirs_src, root.join("etc/xdg/user-dirs.defaults"))
            .map_err(|err| format!("install /etc/xdg/user-dirs.defaults: {err}"))?;
    }
    if let Err(err) = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/fc-cache", "-f"], None) {
        log_line(&format!("warning: fc-cache refresh failed: {err}"));
    }
    if let Err(err) = run_logged(
        "/usr/bin/arch-chroot",
        &[
            TARGET_MOUNT,
            "/usr/bin/flatpak",
            "remote-add",
            "--if-not-exists",
            "flathub",
            "https://flathub.org/repo/flathub.flatpakrepo",
        ],
        None,
    ) {
        log_line(&format!("warning: configure flathub remote failed (offline?): {err}"));
    }
    if !flatpak_apps.is_empty() {
        emit(0.92, &format!("Installing {} Flathub app(s)…", flatpak_apps.len()));
        let mut argv =
            vec![TARGET_MOUNT, "/usr/bin/flatpak", "install", "--system", "-y", "--noninteractive", "flathub"];
        argv.extend(flatpak_apps.iter().copied());
        if let Err(err) = run_logged("/usr/bin/arch-chroot", &argv, None) {
            log_line(&format!(
                "Chroot flatpak install deferred to first boot ({err}); scheduling neodesk-firstboot-flatpak.service."
            ));
            if let Err(sched_err) = schedule_firstboot_flatpak_install(root, flatpak_apps) {
                log_line(&format!("warning: could not schedule first-boot Flathub installs: {sched_err}"));
            }
        }
    }
    let _ = run_logged(
        "/usr/bin/arch-chroot",
        &[TARGET_MOUNT, "/usr/bin/update-desktop-database", "/usr/share/applications"],
        None,
    );
    let _ =
        run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/update-mime-database", "/usr/share/mime"], None);
    let _ = run_logged(
        "/usr/bin/arch-chroot",
        &[TARGET_MOUNT, "/usr/bin/gtk-update-icon-cache", "-q", "-t", "-f", "/usr/share/icons/hicolor"],
        None,
    );
    Ok(())
}

/// Curated installer browser packages mapped in default priority order to their desktop IDs.
const INSTALLER_BROWSER_DESKTOPS: &[(&str, &str)] = &[
    ("google-chrome", "google-chrome.desktop"),
    ("flatpak:com.google.Chrome", "com.google.Chrome.desktop"),
    ("firefox", "firefox.desktop"),
    ("vivaldi", "vivaldi-stable.desktop"),
    ("chromium", "chromium.desktop"),
];

/// Web MIME/scheme handlers updated in `mimeapps.list` when the user chooses a browser.
const BROWSER_MIME_KEYS: &[&str] = &[
    "text/html",
    "application/xhtml+xml",
    "x-scheme-handler/http",
    "x-scheme-handler/https",
    "x-scheme-handler/about",
    "x-scheme-handler/unknown",
];

/// Determine which installed browser `.desktop` file should become the system default
/// based on the user's installer selections (`extra_packages`) and the desktop files
/// actually present in the target root (`installed_desktops`).
#[must_use]
pub fn chosen_browser_desktop(extra_packages: &[&str], installed_desktops: &BTreeSet<String>) -> Option<&'static str> {
    for &(pkg, desktop_id) in INSTALLER_BROWSER_DESKTOPS {
        if extra_packages.contains(&pkg) && installed_desktops.contains(desktop_id) {
            return Some(desktop_id);
        }
    }
    None
}

/// Whether pre-installed `chromium` should be removed from the target OS because the user
/// explicitly chose a different browser (e.g. Google Chrome, Firefox, Vivaldi) without
/// also selecting Chromium, and that chosen browser installed cleanly.
#[must_use]
pub fn should_remove_preinstalled_chromium(extra_packages: &[&str], chosen_desktop: Option<&str>) -> bool {
    matches!(chosen_desktop, Some(desktop) if desktop != "chromium.desktop") && !extra_packages.contains(&"chromium")
}

/// Rewrite web handler entries under `[Default Applications]` in `mimeapps.list` to `desktop_id`,
/// preserving all non-browser defaults (File Explorer, PDF, images, media, text editor).
#[must_use]
pub fn rewrite_mimeapps_default_browser(content: &str, desktop_id: &str) -> String {
    let mut out = Vec::new();
    let mut in_defaults = false;
    let mut seen_defaults = false;
    let mut seen_keys: BTreeSet<&str> = BTreeSet::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_defaults {
                for &key in BROWSER_MIME_KEYS {
                    if !seen_keys.contains(key) {
                        out.push(format!("{key}={desktop_id}"));
                    }
                }
            }
            in_defaults = trimmed == "[Default Applications]";
            if in_defaults {
                seen_defaults = true;
            }
            out.push(line.to_owned());
            continue;
        }
        if in_defaults && let Some((k, _)) = line.split_once('=') {
            let key = k.trim();
            if let Some(&canonical) = BROWSER_MIME_KEYS.iter().find(|&&candidate| candidate == key) {
                seen_keys.insert(canonical);
                out.push(format!("{canonical}={desktop_id}"));
                continue;
            }
        }
        out.push(line.to_owned());
    }

    if !seen_defaults {
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push("[Default Applications]".to_owned());
    }
    if !seen_defaults || in_defaults {
        for &key in BROWSER_MIME_KEYS {
            if !seen_keys.contains(key) {
                out.push(format!("{key}={desktop_id}"));
            }
        }
    }

    out.join("\n") + "\n"
}

fn collect_installed_desktop_ids(root: &Path) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for rel in ["usr/share/applications", "var/lib/flatpak/exports/share/applications"] {
        if let Ok(entries) = fs::read_dir(root.join(rel)) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.ends_with(".desktop")
                {
                    ids.insert(name.to_owned());
                }
            }
        }
    }
    ids
}

fn update_target_mimeapps_browser(path: &Path, desktop_id: &str) {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = rewrite_mimeapps_default_browser(&existing, desktop_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, updated);
}

fn configure_target_browser_selection(root: &Path, account: &AccountSpec<'_>, extra_packages: &[&str]) {
    let installed_desktops = collect_installed_desktop_ids(root);
    let Some(chosen_desktop) = chosen_browser_desktop(extra_packages, &installed_desktops) else {
        return;
    };

    log_line(&format!("Setting default web browser to {chosen_desktop}."));
    update_target_mimeapps_browser(&root.join("etc/skel/.config/mimeapps.list"), chosen_desktop);

    let mut users: Vec<&str> = vec![account.username];
    for extra in account.extra_users {
        users.push(&extra.username);
    }
    if account.enable_guest {
        users.push(GUEST_USERNAME);
    }
    for username in users {
        let mime_path = root.join("home").join(username).join(".config/mimeapps.list");
        update_target_mimeapps_browser(&mime_path, chosen_desktop);
        let owner = format!("{username}:{username}");
        let chroot_mime = format!("/home/{username}/.config/mimeapps.list");
        let _ = run_logged("/usr/bin/arch-chroot", &[TARGET_MOUNT, "/usr/bin/chown", &owner, &chroot_mime], None);
    }

    if should_remove_preinstalled_chromium(extra_packages, Some(chosen_desktop)) {
        log_line(&format!("Removing pre-installed chromium because user selected {chosen_desktop}."));
        if run_logged(
            "/usr/bin/arch-chroot",
            &[TARGET_MOUNT, "/usr/bin/pacman", "-Rns", "--noconfirm", "chromium"],
            None,
        )
        .is_err()
        {
            let _ = run_logged(
                "/usr/bin/arch-chroot",
                &[TARGET_MOUNT, "/usr/bin/pacman", "-R", "--noconfirm", "chromium"],
                None,
            );
        }
        let _ = run_logged(
            "/usr/bin/arch-chroot",
            &[TARGET_MOUNT, "/usr/bin/update-desktop-database", "/usr/share/applications"],
            None,
        );
    }
}

fn schedule_firstboot_flatpak_install(root: &Path, flatpak_apps: &[&str]) -> Result<(), String> {
    if flatpak_apps.is_empty() {
        return Ok(());
    }
    let apps = flatpak_apps.join(" ");
    let unit = format!(
        "\
[Unit]
Description=Complete NeoDesk OS First-Boot Flathub App Installs
After=network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=/usr/bin/flatpak install --system -y --noninteractive flathub {apps}
ExecStartPost=/usr/bin/systemctl disable neodesk-firstboot-flatpak.service

[Install]
WantedBy=multi-user.target
"
    );
    let unit_dir = root.join("etc/systemd/system");
    let wants_dir = unit_dir.join("multi-user.target.wants");
    fs::create_dir_all(&wants_dir).map_err(|err| format!("mkdir {}: {err}", wants_dir.display()))?;
    fs::write(unit_dir.join("neodesk-firstboot-flatpak.service"), unit)
        .map_err(|err| format!("write neodesk-firstboot-flatpak.service: {err}"))?;
    let link = wants_dir.join("neodesk-firstboot-flatpak.service");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink("/etc/systemd/system/neodesk-firstboot-flatpak.service", &link)
        .map_err(|err| format!("symlink neodesk-firstboot-flatpak.service: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_iso_guard_refuses_host_machine_and_non_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("no-archiso");
        let err = verify_live_iso_environment(&missing, true).expect_err("must refuse outside live ISO");
        assert!(err.contains("refused bare-metal install outside live ISO"));

        let present = tmp.path().join("bootmnt");
        fs::create_dir_all(&present).expect("mkdir");
        let err_nonroot = verify_live_iso_environment(&present, false).expect_err("must refuse non-root");
        assert!(err_nonroot.contains("without root privileges"));

        verify_live_iso_environment(&present, true).expect("allows root inside live ISO");

        let copytoram = tmp.path().join("copytoram");
        fs::create_dir_all(&copytoram).expect("mkdir copytoram");
        let sfs = copytoram.join("airootfs.sfs");
        fs::write(&sfs, b"squashfs-stub").expect("write sfs");
        verify_live_iso_environment_any(&[&missing, &copytoram], true).expect("allows copytoram/PXE live ISO");
        let resolved = resolve_offline_root_image(&[&missing.join("airootfs.sfs"), &sfs]).expect("resolve sfs");
        assert_eq!(resolved, sfs);
    }

    #[test]
    fn partition_paths_and_sfdisk_script_handle_nvme_and_sata() {
        assert_eq!(partition_path_for("/dev/nvme0n1", 1), "/dev/nvme0n1p1");
        assert_eq!(partition_path_for("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
        assert_eq!(partition_path_for("/dev/sda", 1), "/dev/sda1");
        let script = render_sfdisk_gpt_script(1024);
        assert!(script.contains("label: gpt"));
        assert!(script.contains("size=1024M"));
        assert!(script.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"));
    }

    #[test]
    fn enables_multilib_and_parallel_downloads_idempotently() {
        let sample = "[options]\n#ParallelDownloads = 5\n#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n";
        let updated = enable_multilib_and_parallel_downloads(sample);
        assert!(updated.contains("ParallelDownloads = 10"));
        assert!(updated.contains("\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n"));
        assert!(updated.contains("\n[neodesk]\nSigLevel = Required DatabaseRequired\n"));
        let again = enable_multilib_and_parallel_downloads(&updated);
        assert_eq!(again.matches("[multilib]").count(), 1);
        assert_eq!(again.matches("[neodesk]").count(), 1);

        // Legacy unsigned `[neodesk]` blocks are automatically upgraded to strict GPG signing.
        let legacy = "[options]\n[neodesk]\nSigLevel = Optional TrustAll\nInclude = /etc/pacman.d/neodesk-mirrorlist\n";
        let upgraded = enable_multilib_and_parallel_downloads(legacy);
        assert!(upgraded.contains("[neodesk]\nSigLevel = Required DatabaseRequired\n"));
        assert!(!upgraded.contains("Optional TrustAll"));
    }

    #[test]
    fn cleanup_live_artifacts_strips_live_sudoers_and_installs_greeter() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        fs::create_dir_all(root.join("etc/mkinitcpio.conf.d")).expect("mkdir");
        fs::create_dir_all(root.join("etc/sudoers.d")).expect("mkdir");
        fs::create_dir_all(root.join("etc/greetd")).expect("mkdir");
        fs::create_dir_all(root.join("etc/pam.d")).expect("mkdir");
        fs::create_dir_all(root.join("usr/share/neodesk")).expect("mkdir");
        fs::write(root.join("etc/pam.d/passwd"), "#%PAM-1.0\npassword include system-auth\n").expect("passwd pam");
        fs::write(
            root.join("etc/pam.d/sudo"),
            "#%PAM-1.0\nauth\t\tinclude\t\tsystem-auth\naccount\t\tinclude\t\tsystem-auth\n",
        )
        .expect("sudo pam");
        fs::write(root.join("etc/mkinitcpio.conf.d/archiso.conf"), "HOOKS=(archiso)\n").expect("write");
        fs::write(root.join("etc/sudoers.d/10-neodesk-live"), "live ALL=(ALL) NOPASSWD: ALL\n").expect("write");
        fs::write(root.join("etc/neodesk-online-iso"), "").expect("write");
        fs::write(root.join("etc/greetd/config.toml"), "command = \"neodesk-installer\"\n").expect("write");
        fs::write(root.join("usr/share/neodesk/greetd.toml"), "command = \"cage -s -- neodesk-greeter\"\n")
            .expect("write");

        cleanup_live_artifacts_for_target(root).expect("cleanup");
        assert!(!root.join("etc/mkinitcpio.conf.d/archiso.conf").exists());
        assert!(!root.join("etc/sudoers.d/10-neodesk-live").exists());
        assert!(!root.join("etc/neodesk-online-iso").exists());
        assert!(fs::read_to_string(root.join("etc/greetd/config.toml")).expect("greetd").contains("neodesk-greeter"));
        let pam = fs::read_to_string(root.join("etc/pam.d/greetd")).expect("pam greetd");
        assert!(pam.contains("pam_gnome_keyring.so"));
        assert!(pam.contains("pam_gnome_keyring.so auto_start"));
        assert!(pam.contains("pam_neodesk_pin.so keyring_save"));
        assert!(pam.contains("pam_neodesk_pin.so keyring_load"));
        assert!(root.join("etc/pam.d/neodesk-passwd-check").is_file());
        let passwd_pam = fs::read_to_string(root.join("etc/pam.d/passwd")).expect("passwd pam");
        assert!(passwd_pam.contains("pam_gnome_keyring.so use_authtok"));
        assert!(passwd_pam.contains("pam_neodesk_pin.so keyring_save"));
        let sudo_pam = fs::read_to_string(root.join("etc/pam.d/sudo")).expect("sudo pam");
        assert!(sudo_pam.contains("pam_neodesk_pin.so keyring_save"));
        assert!(fs::read_to_string(root.join("etc/sudoers.d/10-wheel")).expect("wheel").contains("%wheel"));
        assert_eq!(fs::read_to_string(root.join("etc/hostname")).expect("hostname"), "neodesk\n");
    }

    #[test]
    fn user_groups_and_guest_cleanup_isolate_non_admin_and_guest_accounts() {
        let admin: Vec<&str> = user_groups(true).split(',').collect();
        assert!(admin.contains(&"wheel"));
        assert!(admin.contains(&"seat"));
        assert!(admin.contains(&"network"));
        assert!(admin.contains(&"lp"));
        assert!(admin.contains(&"uucp"));

        let standard: Vec<&str> = user_groups(false).split(',').collect();
        assert!(standard.contains(&"seat"));
        assert!(standard.contains(&"network"));
        assert!(standard.contains(&"lp"));
        assert!(!standard.contains(&"wheel"), "standard user must never get wheel");
        assert!(!standard.contains(&"input"), "standard user must omit input (H7)");
        assert!(!standard.contains(&"audio"), "standard user must omit audio (H7)");
        assert!(!standard.contains(&"video"), "standard user must omit video (H7)");

        assert_eq!(GUEST_GROUPS, "seat", "guest must only be in seat (H7)");
        assert!(mandatory_target_services(false).contains(&"systemd-timesyncd.service"));
        assert!(!mandatory_target_services(false).contains(&GUEST_RESET_SERVICE));
        assert!(mandatory_target_services(true).contains(&GUEST_RESET_SERVICE));

        let tmp = tempfile::tempdir().expect("tempdir");
        let stale = tmp.path().join("etc/tmpfiles.d/neodesk-guest.conf");
        fs::create_dir_all(stale.parent().expect("parent")).expect("mkdir tmpfiles.d");
        fs::write(&stale, "R! /home/guest/* - - - -\n").expect("write stale tmpfiles");
        remove_stale_guest_tmpfiles(tmp.path()).expect("remove stale tmpfiles");
        assert!(!stale.exists(), "stale neodesk-guest.conf must be removed (M1)");
        remove_stale_guest_tmpfiles(tmp.path()).expect("idempotent when absent");
    }

    #[test]
    fn configure_target_region_and_keyboard_sets_localtime_vconsole_and_hyprland_settings() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let tz_file = root.join("usr/share/zoneinfo/America/Los_Angeles");
        fs::create_dir_all(tz_file.parent().expect("parent")).expect("mkdir zoneinfo");
        fs::write(&tz_file, b"TZif2-stub").expect("write tz stub");
        fs::create_dir_all(root.join("etc")).expect("mkdir etc");
        std::os::unix::fs::symlink("/usr/share/zoneinfo/UTC", root.join("etc/localtime")).expect("stale link");

        // Pre-seed skel hyprland-settings.json to verify existing keys are preserved cleanly.
        let skel_settings = root.join("etc/skel/.local/state/neodesk/hyprland-settings.json");
        fs::create_dir_all(skel_settings.parent().expect("parent")).expect("mkdir skel state");
        fs::write(&skel_settings, r#"{"config":{"input":{"smooth_scroll":false}},"gestures":[]}"#).expect("seed json");

        let region = RegionConfig {
            timezone: "America/Los_Angeles".to_owned(),
            kb_layout: "de".to_owned(),
            vconsole_keymap: "de-latin1".to_owned(),
        };
        configure_target_region_and_keyboard(root, &region).expect("configure region & keyboard");

        assert_eq!(
            fs::read_link(root.join("etc/localtime")).expect("read localtime symlink"),
            Path::new("/usr/share/zoneinfo/America/Los_Angeles")
        );
        let vconsole = fs::read_to_string(root.join("etc/vconsole.conf")).expect("read vconsole.conf");
        assert!(vconsole.contains("KEYMAP=de-latin1\n"), "vconsole missing KEYMAP: {vconsole}");
        assert!(vconsole.contains("XKBLAYOUT=de\n"), "vconsole missing XKBLAYOUT: {vconsole}");
        let xorg_kbd = fs::read_to_string(root.join("etc/X11/xorg.conf.d/00-keyboard.conf")).expect("read xorg kbd");
        assert!(xorg_kbd.contains("Option \"XkbLayout\" \"de\""));
        let env_kbd =
            fs::read_to_string(root.join("etc/environment.d/90-neodesk-keyboard.conf")).expect("read env kbd");
        assert_eq!(env_kbd, "XKB_DEFAULT_LAYOUT=de\n");

        let skel_raw = fs::read_to_string(&skel_settings).expect("read skel hyprland-settings.json");
        let parsed: Value = serde_json::from_str(&skel_raw).expect("parse skel json");
        assert_eq!(parsed["config"]["input"]["kb_layout"], Value::String("de".to_owned()));
        assert_eq!(parsed["config"]["input"]["smooth_scroll"], Value::Bool(false));
        let hypr = neodesk_core::compositor::hyprland_settings::HyprSettings::from_json(&skel_raw)
            .expect("neodesk-comp/Settings HyprSettings must parse written file");
        assert_eq!(hypr.config["input"]["kb_layout"], Value::String("de".to_owned()));

        // Path traversal & malformed time zones must be strictly refused.
        for bad_tz in ["../../etc/passwd", "../UTC", "/America/Los_Angeles", "America/Los_Angeles/", "UTC\nfoo", ""] {
            assert!(!is_valid_timezone(bad_tz), "expected invalid tz: {bad_tz:?}");
            let bad = RegionConfig { timezone: bad_tz.to_owned(), ..region.clone() };
            assert!(configure_target_region_and_keyboard(root, &bad).is_err());
        }
        let missing_tz = RegionConfig { timezone: "Mars/Olympus".to_owned(), ..region };
        assert!(configure_target_region_and_keyboard(root, &missing_tz).is_err());

        // Host timezone detection, zoneinfo discovery, and curated keyboard layouts table.
        assert_eq!(detect_host_timezone_from(&root.join("etc/localtime")), "America/Los_Angeles");
        assert_eq!(detect_host_timezone_from(&root.join("etc/no-such-localtime")), "UTC");
        let discovered = discover_timezones_in(&root.join("usr/share/zoneinfo"));
        assert_eq!(discovered, vec!["America/Los_Angeles".to_owned()]);
        let fallback = discover_timezones_in(&root.join("missing/zoneinfo"));
        assert!(fallback.contains(&"UTC".to_owned()));
        assert!(fallback.contains(&"America/Los_Angeles".to_owned()));

        let layouts = keyboard_layouts();
        assert_eq!(layouts.len(), 27);
        assert!(layouts.iter().any(|l| l.xkb_layout == "de" && l.vconsole_keymap == "de-latin1"));
        assert!(layouts.iter().any(|l| l.xkb_layout == "jp" && l.vconsole_keymap == "jp106"));
        for layout in layouts {
            assert_ne!(layout.label, "");
            assert!(is_valid_xkb_layout(layout.xkb_layout), "invalid xkb: {}", layout.xkb_layout);
            assert!(is_valid_vconsole_keymap(layout.vconsole_keymap), "invalid keymap: {}", layout.vconsole_keymap);
        }
    }

    #[test]
    fn target_pin_files_hash_and_verify_for_primary_and_guest_accounts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let primary = PinSetup { kind: PinKind::Pin4, pin: "4829".to_owned() };
        let guest = PinSetup { kind: PinKind::Pin6, pin: "192837".to_owned() };
        assert!(!format!("{primary:?}").contains("4829"), "PinSetup Debug must redact secret PIN");

        let p_rec = write_target_pin_files(tmp.path(), "alex", &primary, 1_000).expect("primary pin");
        let g_rec = write_target_pin_files(tmp.path(), GUEST_USERNAME, &guest, 1_000).expect("guest pin");

        let pins_dir = tmp.path().join("etc/neodesk/pins");
        assert_eq!(fs::metadata(&p_rec).expect("meta").permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::metadata(&g_rec).expect("meta").permissions().mode() & 0o777, 0o640);
        assert_eq!(pin::read_pin_meta(&pins_dir, "alex"), Some(PinMeta { enabled: true, kind: PinKind::Pin4 }));
        assert_eq!(pin::read_pin_meta(&pins_dir, GUEST_USERNAME), Some(PinMeta { enabled: true, kind: PinKind::Pin6 }));
        assert_eq!(pin::verify_user_pin(&pins_dir, "alex", "4829", 100), pin::PinVerifyOutcome::Matched);
        assert!(matches!(pin::verify_user_pin(&pins_dir, "alex", "0000", 100), pin::PinVerifyOutcome::Mismatch { .. }));
        assert_eq!(pin::verify_user_pin(&pins_dir, GUEST_USERNAME, "192837", 100), pin::PinVerifyOutcome::Matched);
        assert!(matches!(
            pin::verify_user_pin(&pins_dir, GUEST_USERNAME, "", 100),
            pin::PinVerifyOutcome::Mismatch { .. }
        ));
    }

    #[test]
    fn target_keyring_commands_always_populates_archlinux_even_when_neodesk_pubring_exists() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let kr_dir = tmp.path().join("usr/share/pacman/keyrings");
        let gnupg_dir = tmp.path().join("etc/pacman.d/gnupg");
        fs::create_dir_all(&kr_dir).expect("mkdir keyrings");
        fs::write(kr_dir.join("archlinux.gpg"), b"arch").expect("arch gpg");
        fs::write(kr_dir.join("neodesk.gpg"), b"neodesk").expect("neodesk gpg");

        // Fresh target without pubring.gpg runs --init, --populate archlinux, and --populate neodesk.
        let fresh = target_keyring_commands(tmp.path());
        assert_eq!(
            fresh,
            vec![
                vec!["/usr/bin/pacman-key", "--init"],
                vec!["/usr/bin/pacman-key", "--populate", "archlinux"],
                vec!["/usr/bin/pacman-key", "--populate", "neodesk"],
            ]
        );

        // ISO target where neodesk-keyring already created pubring.gpg MUST still populate archlinux (`#107`).
        fs::create_dir_all(&gnupg_dir).expect("mkdir gnupg");
        fs::write(gnupg_dir.join("pubring.gpg"), b"neodesk-only-keyring").expect("pubring");
        let existing = target_keyring_commands(tmp.path());
        assert_eq!(
            existing,
            vec![
                vec!["/usr/bin/pacman-key", "--populate", "archlinux"],
                vec!["/usr/bin/pacman-key", "--populate", "neodesk"],
            ]
        );
    }

    #[test]
    fn offline_package_install_uses_arch_chroot_and_target_path() {
        let argv = offline_package_install_argv("neodesk-0.2.11-1-x86_64.pkg.tar.zst");
        assert_eq!(
            argv,
            vec![
                TARGET_MOUNT,
                "/usr/bin/pacman",
                "-U",
                "--noconfirm",
                "--ask",
                "4",
                "/usr/share/neodesk/offline-pkg/neodesk-0.2.11-1-x86_64.pkg.tar.zst",
            ]
        );
    }

    fn parse_pkgbuild_array(text: &str, name: &str) -> Vec<String> {
        let needle = format!("{name}=(");
        let Some(start) = text.find(&needle) else { return Vec::new() };
        let body = &text[start + needle.len()..];
        let Some(end) = body.find(')') else { return Vec::new() };
        let slice = &body[..end];
        let mut items = Vec::new();
        let mut chars = slice.chars();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                let mut tok = String::new();
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    tok.push(inner);
                }
                let base = tok.split(&['<', '>', '='][..]).next().unwrap_or(&tok).trim();
                if !base.is_empty() {
                    items.push(base.to_owned());
                }
            }
        }
        items
    }

    #[test]
    fn online_completion_packages_cover_every_pkgbuild_dependency() {
        let repo_root = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
        let pk_path = repo_root.join("packaging/arch/PKGBUILD");
        let live_pk_path = repo_root.join("packaging/repo/neodesk-live/PKGBUILD");
        let online_iso_path = repo_root.join("packaging/iso/packages.online.x86_64");
        if !pk_path.is_file() || !live_pk_path.is_file() || !online_iso_path.is_file() {
            return;
        }
        let pk_text = fs::read_to_string(&pk_path).expect("read PKGBUILD");
        let live_pk_text = fs::read_to_string(&live_pk_path).expect("read neodesk-live PKGBUILD");
        let online_iso_text = fs::read_to_string(&online_iso_path).expect("read packages.online.x86_64");

        let mut covered: BTreeSet<String> = ONLINE_COMPLETION_PACKAGES.iter().map(|s| (*s).to_owned()).collect();
        covered.extend(parse_pkgbuild_array(&live_pk_text, "depends"));
        for line in online_iso_text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                covered.insert(trimmed.to_owned());
            }
        }
        // `wine-neodesk` provides `wine`, and `opencl-mesa-neodesk` provides `opencl-mesa`.
        if covered.contains("wine-neodesk") {
            covered.insert("wine".to_owned());
        }
        if covered.contains("opencl-mesa-neodesk") {
            covered.insert("opencl-mesa".to_owned());
        }

        let mut required: BTreeSet<String> = parse_pkgbuild_array(&pk_text, "depends").into_iter().collect();
        required.extend(parse_pkgbuild_array(&pk_text, "depends_x86_64"));
        let missing: Vec<&String> = required.iter().filter(|dep| !covered.contains(*dep)).collect();
        assert!(
            missing.is_empty(),
            "ONLINE_COMPLETION_PACKAGES drifted from packaging/arch/PKGBUILD depends (#109): missing {missing:?}"
        );
    }

    #[test]
    fn non_destructive_shrink_steps_verify_before_shrinking_ntfs_and_ext4() {
        assert_eq!(parse_partition_number("/dev/nvme0n1p2"), Some(2));
        assert_eq!(parse_partition_number("/dev/sda12"), Some(12));
        assert_eq!(parse_partition_number("/dev/sda"), None);

        let ntfs_steps = filesystem_shrink_steps("/dev/nvme0n1p2", "ntfs", 680 * 1024 * 1024 * 1024).expect("ntfs");
        assert_eq!(ntfs_steps.len(), 2);
        assert!(ntfs_steps[0].contains(&"--no-action".to_owned()));
        assert!(!ntfs_steps[1].contains(&"--no-action".to_owned()));

        let ext4_steps = filesystem_shrink_steps("/dev/nvme0n1p3", "ext4", 128 * 1024 * 1024 * 1024).expect("ext4");
        assert_eq!(ext4_steps.len(), 2);
        assert_eq!(ext4_steps[0][0], "/usr/bin/e2fsck");
        assert_eq!(ext4_steps[1][0], "/usr/bin/resize2fs");

        assert!(filesystem_shrink_steps("/dev/nvme0n1p4", "xfs", 100 * 1024 * 1024 * 1024).is_err());
    }

    #[test]
    fn a_pc_without_an_nvidia_card_keeps_none_of_its_drivers() {
        let list = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/iso/packages.x86_64");
        let list = fs::read_to_string(list).expect("read packages.x86_64");
        let on_the_iso: BTreeSet<String> = list
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect();
        let nvidia: Vec<&str> = on_the_iso.iter().map(String::as_str).filter(|name| name.contains("nvidia")).collect();
        assert!(nvidia.contains(&"nvidia-utils"), "{nvidia:?}");

        let argv = unneeded_driver_removal_argv(None, &on_the_iso).expect("the ISO brings the drivers");
        assert_eq!(argv[..5], [TARGET_MOUNT, "/usr/bin/pacman", "-Rns", "--noconfirm", "--"]);
        assert_eq!(argv[5..], nvidia, "all of them, and nothing else");
        assert_eq!(unneeded_driver_removal_argv(None, &BTreeSet::from(["mesa".to_owned()])), None);

        let old_card = unneeded_driver_removal_argv(Some(NvidiaDriverBranch::NouveauFallback), &on_the_iso);
        assert!(old_card.is_some_and(|argv| argv[2] == "-Rdd" && argv.contains(&"nvidia-utils")));
        for branch in [NvidiaDriverBranch::OpenModern, NvidiaDriverBranch::Legacy580] {
            assert_eq!(unneeded_driver_removal_argv(Some(branch), &on_the_iso), None, "{branch:?}");
        }
    }

    #[test]
    fn online_iso_completion_packages_are_added_only_for_online_iso() {
        let offline = target_install_packages(&[GpuVendor::Intel], false, &["firefox"]);
        assert!(offline.contains(&"vulkan-intel"));
        assert!(offline.contains(&"firefox"));
        assert!(!offline.contains(&"steam"));
        assert!(!offline.contains(&"linux-lts"));

        let online = target_install_packages(&[GpuVendor::Intel], true, &["firefox", "steam"]);
        assert!(online.contains(&"linux-lts"));
        assert!(online.contains(&"wine-neodesk"));
        assert!(online.contains(&"opencl-mesa-neodesk"));
        assert!(online.contains(&"ocl-icd"));
        assert!(online.contains(&"retroarch"));
        assert!(online.contains(&"scx-scheds"));
        assert!(online.contains(&"steam"));
        assert!(online.contains(&"umu-launcher"));
        assert!(online.contains(&"dolphin-emu"));
        assert!(online.contains(&"firefox"));
        assert_eq!(online.iter().filter(|&&p| p == "steam").count(), 1);
    }

    #[test]
    fn configures_nsswitch_mdns_idempotently() {
        let orig = "passwd: files systemd\nhosts: mymachines resolve [!UNAVAIL=return] files myhostname dns\n";
        let patched = ensure_nsswitch_mdns(orig);
        assert!(patched.contains("hosts: mymachines mdns_minimal [NOTFOUND=return] resolve"));
        assert_eq!(ensure_nsswitch_mdns(&patched), patched);
    }

    #[test]
    fn stages_kernels_from_usr_lib_modules_and_verifies_boot_artifacts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let zen_mod = root.join("usr/lib/modules/7.3.8-zen1-1-zen");
        let lts_mod = root.join("usr/lib/modules/6.18.68-1-lts");
        fs::create_dir_all(&zen_mod).expect("mkdir zen");
        fs::create_dir_all(&lts_mod).expect("mkdir lts");
        fs::write(zen_mod.join("pkgbase"), "linux-zen\n").expect("write pkgbase zen");
        fs::write(zen_mod.join("vmlinuz"), b"FAKE-ZEN-KERNEL").expect("write vmlinuz zen");
        fs::write(lts_mod.join("pkgbase"), "linux-lts\n").expect("write pkgbase lts");
        fs::write(lts_mod.join("vmlinuz"), b"FAKE-LTS-KERNEL").expect("write vmlinuz lts");

        let staged = stage_target_kernels(root).expect("stage kernels");
        assert_eq!(staged, vec!["linux-lts".to_owned(), "linux-zen".to_owned()]);
        assert_eq!(fs::read(root.join("boot/vmlinuz-linux-zen")).expect("read zen"), b"FAKE-ZEN-KERNEL");
        assert_eq!(fs::read(root.join("boot/vmlinuz-linux-lts")).expect("read lts"), b"FAKE-LTS-KERNEL");
        assert!(root.join("etc/mkinitcpio.d/linux-zen.preset").is_file());
        assert!(root.join("etc/mkinitcpio.d/linux-lts.preset").is_file());

        // Must fail loudly when initramfs or Limine artifacts are missing.
        assert!(verify_target_boot_artifacts(root, &staged).is_err());

        fs::create_dir_all(root.join("boot/limine")).expect("mkdir limine");
        fs::create_dir_all(root.join("boot/EFI/BOOT")).expect("mkdir efi boot");
        fs::create_dir_all(root.join("boot/EFI/neodesk")).expect("mkdir efi neodesk");
        fs::write(root.join("boot/limine/limine.conf"), "timeout: 0\n").expect("limine.conf");
        fs::write(root.join("boot/EFI/BOOT/BOOTX64.EFI"), b"MZ-EFI").expect("bootx64");
        fs::write(root.join("boot/EFI/neodesk/BOOTX64.EFI"), b"MZ-EFI").expect("neodesk efi");
        fs::write(root.join("boot/initramfs-linux-zen.img"), b"LZ4-ZEN").expect("initramfs zen");
        fs::write(root.join("boot/initramfs-linux-lts.img"), b"LZ4-LTS").expect("initramfs lts");

        verify_target_boot_artifacts(root, &staged).expect("all boot artifacts verified");
        // Legacy BIOS mode MUST require limine-bios.sys so an incomplete BIOS install never reports success.
        assert!(verify_target_boot_artifacts_for_mode(root, &staged, false).is_err());
        fs::write(root.join("boot/limine/limine-bios.sys"), b"LIMINE-BIOS").expect("limine-bios.sys");
        verify_target_boot_artifacts_for_mode(root, &staged, false).expect("legacy BIOS artifacts verified");
        assert!(render_mkinitcpio_neodesk_conf().contains("MODULES+=(btrfs)"));
    }

    #[test]
    fn parses_existing_neodesk_efibootmgr_entries_only() {
        let sample = "\
BootCurrent: 0002
BootOrder: 0003,0001,0002
Boot0001* Windows Boot Manager\tHD(1,GPT,...)/File(\\EFI\\Microsoft\\Boot\\bootmgfw.efi)
Boot0002* UEFI PXEv4
Boot0003* NeoDesk OS\tHD(1,GPT,...)/File(\\EFI\\neodesk\\BOOTX64.EFI)
Boot000A  NeoDesk OS\tHD(1,GPT,...)/File(\\EFI\\BOOT\\BOOTX64.EFI)
";
        assert_eq!(parse_neodesk_efi_bootnums(sample), vec!["0003".to_owned(), "000A".to_owned()]);
    }

    #[test]
    fn populates_arch_mirrorlist_only_when_no_active_server_exists() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        fs::create_dir_all(root.join("etc/pacman.d")).expect("mkdir");
        fs::write(
            root.join("etc/pacman.d/mirrorlist"),
            "## Stock Arch mirrorlist\n#Server = https://example.org/$repo/os/$arch\n",
        )
        .expect("write commented");

        assert!(ensure_target_arch_mirrorlist(root).expect("populate"));
        let content = fs::read_to_string(root.join("etc/pacman.d/mirrorlist")).expect("read");
        assert!(content.contains("Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch"));
        assert!(content.contains("#Server = https://example.org/$repo/os/$arch"));

        // Second call is idempotent because an active Server line is now present.
        assert!(!ensure_target_arch_mirrorlist(root).expect("idempotent"));
    }

    #[test]
    fn splits_pacman_and_flatpak_selected_packages() {
        let (pacman, flatpak) = split_target_packages(&["google-chrome", "flatpak:com.brave.Browser", "firefox"]);
        assert_eq!(pacman, vec!["firefox", "google-chrome"]);
        assert_eq!(flatpak, vec!["com.brave.Browser"]);
        let resolved = target_install_packages(&[], false, &["google-chrome", "flatpak:com.brave.Browser"]);
        assert!(resolved.contains(&"google-chrome"));
        assert!(!resolved.iter().any(|p| p.contains("flatpak:") || p.contains("com.brave.Browser")));
    }

    #[test]
    fn browser_selection_sets_chrome_default_and_removes_unwanted_chromium() {
        let installed = BTreeSet::from(["google-chrome.desktop".to_owned(), "chromium.desktop".to_owned()]);
        let chosen = chosen_browser_desktop(&["google-chrome"], &installed);
        assert_eq!(chosen, Some("google-chrome.desktop"));
        assert!(should_remove_preinstalled_chromium(&["google-chrome"], chosen));

        // If user explicitly checked both Chrome and Chromium, keep Chromium installed.
        assert!(!should_remove_preinstalled_chromium(&["google-chrome", "chromium"], chosen));

        // If Chrome failed to install (desktop file absent), never remove Chromium.
        let only_chromium = BTreeSet::from(["chromium.desktop".to_owned()]);
        let fallback = chosen_browser_desktop(&["google-chrome"], &only_chromium);
        assert_eq!(fallback, None);
        assert!(!should_remove_preinstalled_chromium(&["google-chrome"], fallback));

        let before = "\
[Default Applications]
inode/directory=org.neodesk.FileExplorer.desktop
text/html=chromium.desktop
application/xhtml+xml=chromium.desktop
x-scheme-handler/http=chromium.desktop
x-scheme-handler/https=chromium.desktop
x-scheme-handler/about=chromium.desktop
x-scheme-handler/unknown=chromium.desktop
application/pdf=org.neodesk.DocumentViewer.desktop
";
        let after = rewrite_mimeapps_default_browser(before, "google-chrome.desktop");
        assert!(after.contains("inode/directory=org.neodesk.FileExplorer.desktop"));
        assert!(after.contains("text/html=google-chrome.desktop"));
        assert!(after.contains("x-scheme-handler/https=google-chrome.desktop"));
        assert!(after.contains("application/pdf=org.neodesk.DocumentViewer.desktop"));
        assert!(!after.contains("chromium.desktop"));
    }
}
