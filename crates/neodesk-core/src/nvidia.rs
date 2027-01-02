// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Authoritative NVIDIA PCI GPU generation classifier & driver-branch selector.
//!
//! NVIDIA's 590/600/620+ driver series (and `nvidia-open` / `nvidia-open-dkms`) require
//! GSP firmware and support Turing (`TU1xx`, GTX 16xx / RTX 20xx) and newer only — dropping
//! Maxwell (`GM1xx`/`GM2xx`, GTX 750/9xx), Pascal (`GP10x`, GTX 10xx including GTX 1080 Ti),
//! and Volta (`GV100`, Titan V).
//!
//! NeoDesk OS hosts prebuilt `nvidia-580xx` packages directly in its `[neodesk]` repository
//! and classifies every NVIDIA PCI display controller using NVIDIA's official
//! `580.196.11` `supported-gpus.json` device-ID table so fresh installs AND hardware GPU swaps
//! (e.g. GTX 1650 -> GTX 1080 Ti or GTX 1080 Ti -> RTX 50xx) select the exact right driver
//! branch out of the box with zero user intervention.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// PCI vendor ID for NVIDIA Corporation.
pub const NVIDIA_VENDOR_ID: u16 = 0x10de;

/// Required kernel + userspace driver family for an NVIDIA GPU (or set of GPUs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NvidiaDriverBranch {
    /// Modern GSP-capable GPUs (Turing GTX 16xx / RTX 20xx, Ampere RTX 30xx, Ada RTX 40xx,
    /// Blackwell RTX 50xx, and newer) using Arch's `nvidia-open-dkms` + `nvidia-utils`.
    OpenModern,
    /// Maxwell (`GM1xx`/`GM2xx`), Pascal (`GP10x`, e.g. GTX 1050/1060/1070/1080/1080 Ti/Titan Xp),
    /// and Volta (`GV100`, Titan V) using NeoDesk's prebuilt `nvidia-580xx-*` proprietary branch.
    /// Note: the 580xx branch also drives Turing/Ampere/Ada/Blackwell simultaneously in mixed-GPU rigs.
    Legacy580,
    /// Pre-Maxwell GPUs (Kepler / Fermi / Tesla, PCI ID `<= 0x12ff`) handled cleanly by open-source
    /// Mesa Nouveau / NVK without installing an incompatible proprietary driver that blacklists `nouveau`.
    NouveauFallback,
}

impl NvidiaDriverBranch {
    /// Stable lowercase identifier for JSON/CLI/journal output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenModern => "nvidia-open",
            Self::Legacy580 => "nvidia-580xx",
            Self::NouveauFallback => "nouveau",
        }
    }

    /// Human-readable label shown in installer & Device Manager summaries.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::OpenModern => "NVIDIA Open Kernel Driver (Turing / RTX 20–50 Series)",
            Self::Legacy580 => "NVIDIA 580xx Proprietary Driver (Maxwell / Pascal GTX 10-Series / Volta)",
            Self::NouveauFallback => "Open-Source Mesa Nouveau Driver (Legacy Pre-Maxwell)",
        }
    }
}

/// One detected NVIDIA PCI display controller (`class 0x03xxxx`, `vendor 0x10de`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedNvidiaGpu {
    /// PCI bus slot name (e.g. `"0000:01:00.0"`).
    pub slot: String,
    /// 16-bit PCI device ID (e.g. `0x1b06` for `GeForce` GTX 1080 Ti).
    pub device_id: u16,
    /// Driver branch required by this specific GPU.
    pub branch: NvidiaDriverBranch,
    /// Currently bound kernel driver name from `/sys/bus/pci/devices/<slot>/driver`, if any.
    pub bound_driver: Option<String>,
}

/// Complete sorted table of all 160 Maxwell, Pascal, and Volta PCI Device IDs supported by
/// NVIDIA `580.196.11` that do **not** support `nvidia-open` (`!features.contains("kernelopen")`).
///
/// Extracted directly from official `NVIDIA-Linux-x86_64-580.196.11/supported-gpus/supported-gpus.json`.
/// Zero overlap with `kernelopen` GPUs (`>= 0x1e02`) or pre-Maxwell legacy GPUs (`<= 0x12ba`).
pub const LEGACY_580_PCI_IDS: [u16; 160] = [
    0x1340, 0x1341, 0x1344, 0x1346, 0x1347, 0x1348, 0x1349, 0x134b, 0x134d, 0x134e, 0x134f, 0x137a, 0x137b, 0x1380,
    0x1381, 0x1382, 0x1390, 0x1391, 0x1392, 0x1393, 0x1398, 0x1399, 0x139a, 0x139b, 0x139c, 0x139d, 0x13b0, 0x13b1,
    0x13b2, 0x13b3, 0x13b4, 0x13b6, 0x13b9, 0x13ba, 0x13bb, 0x13bc, 0x13c0, 0x13c2, 0x13d7, 0x13d8, 0x13d9, 0x13da,
    0x13f0, 0x13f1, 0x13f2, 0x13f3, 0x13f8, 0x13f9, 0x13fa, 0x13fb, 0x1401, 0x1402, 0x1406, 0x1407, 0x1427, 0x1430,
    0x1431, 0x1436, 0x15f0, 0x15f7, 0x15f8, 0x15f9, 0x1617, 0x1618, 0x1619, 0x161a, 0x1667, 0x174d, 0x174e, 0x179c,
    0x17c2, 0x17c8, 0x17f0, 0x17f1, 0x17fd, 0x1b00, 0x1b02, 0x1b06, 0x1b30, 0x1b38, 0x1b80, 0x1b81, 0x1b82, 0x1b83,
    0x1b84, 0x1b87, 0x1ba0, 0x1ba1, 0x1ba2, 0x1bb0, 0x1bb1, 0x1bb3, 0x1bb4, 0x1bb5, 0x1bb6, 0x1bb7, 0x1bb8, 0x1bb9,
    0x1bbb, 0x1bc7, 0x1be0, 0x1be1, 0x1c02, 0x1c03, 0x1c04, 0x1c06, 0x1c07, 0x1c09, 0x1c20, 0x1c21, 0x1c22, 0x1c23,
    0x1c30, 0x1c31, 0x1c60, 0x1c61, 0x1c62, 0x1c81, 0x1c82, 0x1c83, 0x1c8c, 0x1c8d, 0x1c8f, 0x1c90, 0x1c91, 0x1c92,
    0x1c94, 0x1c96, 0x1cb1, 0x1cb2, 0x1cb3, 0x1cb6, 0x1cba, 0x1cbb, 0x1cbc, 0x1cbd, 0x1cfa, 0x1cfb, 0x1d01, 0x1d02,
    0x1d10, 0x1d11, 0x1d12, 0x1d13, 0x1d16, 0x1d33, 0x1d34, 0x1d52, 0x1d81, 0x1db1, 0x1db3, 0x1db4, 0x1db5, 0x1db6,
    0x1db7, 0x1db8, 0x1dba, 0x1df0, 0x1df2, 0x1df6,
];

/// Classify a single NVIDIA PCI device ID into its required NeoDesk driver branch.
#[must_use]
pub fn classify_nvidia_device(device_id: u16) -> NvidiaDriverBranch {
    if LEGACY_580_PCI_IDS.binary_search(&device_id).is_ok() {
        return NvidiaDriverBranch::Legacy580;
    }
    if device_id <= 0x12ff {
        return NvidiaDriverBranch::NouveauFallback;
    }
    if device_id < 0x1e00 {
        // Architectural safety guard: all NVIDIA PCI IDs in 0x1300..0x1dff are Maxwell/Pascal/Volta
        // (Turing starts at 0x1e02); none have GSP firmware for nvidia-open.
        return NvidiaDriverBranch::Legacy580;
    }
    NvidiaDriverBranch::OpenModern
}

fn parse_hex_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")).unwrap_or(trimmed);
    u16::from_str_radix(hex, 16).ok()
}

/// Scan a sysfs PCI directory (normally `/sys/bus/pci/devices`) for all NVIDIA display controllers
/// (`class 0x03xxxx`, `vendor 0x10de`).
#[must_use]
pub fn detect_nvidia_gpus_in(sysfs_pci: &Path) -> Vec<DetectedNvidiaGpu> {
    let Ok(entries) = fs::read_dir(sysfs_pci) else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(class) = fs::read_to_string(p.join("class")) else { continue };
        if !class.trim().starts_with("0x03") {
            continue;
        }
        let Ok(vendor_raw) = fs::read_to_string(p.join("vendor")) else { continue };
        if parse_hex_u16(&vendor_raw) != Some(NVIDIA_VENDOR_ID) {
            continue;
        }
        let Ok(dev_raw) = fs::read_to_string(p.join("device")) else { continue };
        let Some(device_id) = parse_hex_u16(&dev_raw) else { continue };
        let bound_driver = fs::read_link(p.join("driver"))
            .ok()
            .and_then(|target| target.file_name().map(|n| n.to_string_lossy().into_owned()));
        let slot = entry.file_name().to_string_lossy().into_owned();
        gpus.push(DetectedNvidiaGpu { slot, device_id, branch: classify_nvidia_device(device_id), bound_driver });
    }
    gpus.sort_by(|a, b| a.slot.cmp(&b.slot));
    gpus
}

/// Choose the single host-wide NVIDIA driver branch for `gpus`.
///
/// - Returns `None` if no NVIDIA GPU is installed.
/// - If any installed GPU requires [`NvidiaDriverBranch::Legacy580`] (Maxwell/Pascal/Volta),
///   returns `Legacy580` because the 580xx branch supports both Maxwell/Pascal/Volta AND
///   Turing/Ampere/Ada/Blackwell simultaneously in mixed-GPU systems.
/// - Otherwise returns `OpenModern` if any modern GPU is present, else `NouveauFallback`.
#[must_use]
pub fn required_driver_branch(gpus: &[DetectedNvidiaGpu]) -> Option<NvidiaDriverBranch> {
    if gpus.is_empty() {
        return None;
    }
    if gpus.iter().any(|g| g.branch == NvidiaDriverBranch::Legacy580) {
        return Some(NvidiaDriverBranch::Legacy580);
    }
    if gpus.iter().any(|g| g.branch == NvidiaDriverBranch::OpenModern) {
        return Some(NvidiaDriverBranch::OpenModern);
    }
    Some(NvidiaDriverBranch::NouveauFallback)
}

/// Full Arch + `[multilib]` + `[neodesk]` package set required for `branch`.
///
/// When `hybrid_igpu` is `true` (an Intel or AMD display adapter is also present), `nvidia-prime`
/// is included for effortless render offload.
#[must_use]
pub fn driver_packages(branch: NvidiaDriverBranch, hybrid_igpu: bool) -> Vec<&'static str> {
    let mut pkgs: Vec<&'static str> = match branch {
        NvidiaDriverBranch::OpenModern => vec![
            "nvidia-open-dkms",
            "nvidia-utils",
            "lib32-nvidia-utils",
            "opencl-nvidia",
            "lib32-opencl-nvidia",
            "nvidia-settings",
            "libva-nvidia-driver",
            "egl-wayland",
            "egl-wayland2",
            "egl-x11",
        ],
        NvidiaDriverBranch::Legacy580 => vec![
            "nvidia-580xx-dkms",
            "nvidia-580xx-utils",
            "lib32-nvidia-580xx-utils",
            "opencl-nvidia-580xx",
            "lib32-opencl-nvidia-580xx",
            "nvidia-580xx-settings",
            "libva-nvidia-driver",
            "egl-wayland",
            "egl-wayland2",
            "egl-x11",
        ],
        NvidiaDriverBranch::NouveauFallback => {
            vec!["mesa", "lib32-mesa", "vulkan-nouveau", "lib32-vulkan-nouveau"]
        }
    };
    if hybrid_igpu && branch != NvidiaDriverBranch::NouveauFallback {
        pkgs.push("nvidia-prime");
    }
    pkgs
}

/// Packages that conflict with (or must be removed when switching to) `branch`.
#[must_use]
pub const fn conflicting_driver_packages(branch: NvidiaDriverBranch) -> &'static [&'static str] {
    match branch {
        NvidiaDriverBranch::Legacy580 => &[
            "nvidia-open-dkms",
            "nvidia-open",
            "nvidia-open-lts",
            "nvidia-dkms",
            "nvidia",
            "nvidia-lts",
            "nvidia-utils",
            "lib32-nvidia-utils",
            "opencl-nvidia",
            "lib32-opencl-nvidia",
            "nvidia-settings",
            "libxnvctrl",
        ],
        NvidiaDriverBranch::OpenModern => &[
            "nvidia-580xx-dkms",
            "nvidia-580xx-utils",
            "lib32-nvidia-580xx-utils",
            "opencl-nvidia-580xx",
            "lib32-opencl-nvidia-580xx",
            "nvidia-580xx-settings",
            "libxnvctrl-580xx",
        ],
        NvidiaDriverBranch::NouveauFallback => &[
            "nvidia-open-dkms",
            "nvidia-open",
            "nvidia-open-lts",
            "nvidia-dkms",
            "nvidia",
            "nvidia-lts",
            "nvidia-utils",
            "lib32-nvidia-utils",
            "opencl-nvidia",
            "lib32-opencl-nvidia",
            "nvidia-settings",
            "libxnvctrl",
            "nvidia-580xx-dkms",
            "nvidia-580xx-utils",
            "lib32-nvidia-580xx-utils",
            "opencl-nvidia-580xx",
            "lib32-opencl-nvidia-580xx",
            "nvidia-580xx-settings",
            "libxnvctrl-580xx",
        ],
    }
}

/// Every package in `installed` that belongs to one of NVIDIA's own drivers, for a PC that has no card for them.
///
/// Such a driver isn't idle there. The Vulkan and EGL loaders open it at the start of every program, and it looks for its
/// card and connects to the X server. Each app opens about 160 ms later for it (#525).
#[must_use]
pub fn installed_driver_packages(installed: &BTreeSet<String>) -> Vec<&'static str> {
    let mut all = BTreeSet::from_iter(conflicting_driver_packages(NvidiaDriverBranch::NouveauFallback).iter().copied());
    all.extend(driver_packages(NvidiaDriverBranch::OpenModern, true));
    all.extend(driver_packages(NvidiaDriverBranch::Legacy580, true));
    all.retain(|package| installed.contains(*package));
    all.into_iter().collect()
}

/// Determine which proprietary NVIDIA driver branch is currently installed from `pacman -Qq`.
#[must_use]
pub fn installed_branch_from_packages(installed: &BTreeSet<String>) -> Option<NvidiaDriverBranch> {
    if installed.contains("nvidia-580xx-dkms") && installed.contains("nvidia-580xx-utils") {
        return Some(NvidiaDriverBranch::Legacy580);
    }
    if (installed.contains("nvidia-open-dkms")
        || installed.contains("nvidia-open")
        || installed.contains("nvidia-open-lts"))
        && installed.contains("nvidia-utils")
    {
        return Some(NvidiaDriverBranch::OpenModern);
    }
    None
}

/// Whether the installed package set fully satisfies `required` (no driver switch or missing core packages).
#[must_use]
pub fn packages_satisfy_branch(installed: &BTreeSet<String>, required: NvidiaDriverBranch, hybrid_igpu: bool) -> bool {
    match required {
        NvidiaDriverBranch::OpenModern => {
            let has_kernel_mod = installed.contains("nvidia-open-dkms")
                || installed.contains("nvidia-open")
                || installed.contains("nvidia-open-lts");
            has_kernel_mod
                && installed.contains("nvidia-utils")
                && installed.contains("lib32-nvidia-utils")
                && installed.contains("libva-nvidia-driver")
                && (!hybrid_igpu || installed.contains("nvidia-prime"))
        }
        NvidiaDriverBranch::Legacy580 => {
            installed.contains("nvidia-580xx-dkms")
                && installed.contains("nvidia-580xx-utils")
                && installed.contains("lib32-nvidia-580xx-utils")
                && installed.contains("libva-nvidia-driver")
                && (!hybrid_igpu || installed.contains("nvidia-prime"))
        }
        NvidiaDriverBranch::NouveauFallback => installed_branch_from_packages(installed).is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_580_table_is_strictly_sorted_and_unique() {
        for pair in LEGACY_580_PCI_IDS.windows(2) {
            assert!(pair[0] < pair[1], "table not strictly sorted at {:#06x} >= {:#06x}", pair[0], pair[1]);
        }
    }

    #[test]
    fn classifies_pascal_maxwell_volta_turing_ampere_ada_blackwell_and_kepler_accurately() {
        // Pascal (GTX 10-series, including owner's GTX 1080 Ti) -> Legacy580
        assert_eq!(classify_nvidia_device(0x1b06), NvidiaDriverBranch::Legacy580); // GTX 1080 Ti
        assert_eq!(classify_nvidia_device(0x1b80), NvidiaDriverBranch::Legacy580); // GTX 1080
        assert_eq!(classify_nvidia_device(0x1b81), NvidiaDriverBranch::Legacy580); // GTX 1070
        assert_eq!(classify_nvidia_device(0x1c03), NvidiaDriverBranch::Legacy580); // GTX 1060 6GB
        assert_eq!(classify_nvidia_device(0x1c82), NvidiaDriverBranch::Legacy580); // GTX 1050 Ti
        // Maxwell & Volta -> Legacy580
        assert_eq!(classify_nvidia_device(0x17c8), NvidiaDriverBranch::Legacy580); // GTX 980 Ti
        assert_eq!(classify_nvidia_device(0x13c2), NvidiaDriverBranch::Legacy580); // GTX 970
        assert_eq!(classify_nvidia_device(0x1d81), NvidiaDriverBranch::Legacy580); // Titan V
        // Turing / Ampere / Ada / Blackwell / future -> OpenModern
        assert_eq!(classify_nvidia_device(0x1f82), NvidiaDriverBranch::OpenModern); // GTX 1650 (Acer current)
        assert_eq!(classify_nvidia_device(0x1e07), NvidiaDriverBranch::OpenModern); // RTX 2080 Ti
        assert_eq!(classify_nvidia_device(0x2204), NvidiaDriverBranch::OpenModern); // RTX 3090
        assert_eq!(classify_nvidia_device(0x2684), NvidiaDriverBranch::OpenModern); // RTX 4090
        assert_eq!(classify_nvidia_device(0x2b85), NvidiaDriverBranch::OpenModern); // RTX 5090
        assert_eq!(classify_nvidia_device(0x3f00), NvidiaDriverBranch::OpenModern); // future GPU
        // Pre-Maxwell (Kepler / Fermi) -> NouveauFallback
        assert_eq!(classify_nvidia_device(0x1004), NvidiaDriverBranch::NouveauFallback); // GTX 780
        assert_eq!(classify_nvidia_device(0x1180), NvidiaDriverBranch::NouveauFallback); // GTX 680
    }

    #[test]
    fn mixed_pascal_and_turing_system_prefers_legacy_580_for_both_cards() {
        let gpus = vec![
            DetectedNvidiaGpu {
                slot: "0000:01:00.0".to_owned(),
                device_id: 0x1b06,
                branch: NvidiaDriverBranch::Legacy580,
                bound_driver: None,
            },
            DetectedNvidiaGpu {
                slot: "0000:02:00.0".to_owned(),
                device_id: 0x1f82,
                branch: NvidiaDriverBranch::OpenModern,
                bound_driver: None,
            },
        ];
        assert_eq!(required_driver_branch(&gpus), Some(NvidiaDriverBranch::Legacy580));
    }

    #[test]
    fn detects_synthetic_gtx_1080_ti_from_sysfs_and_flags_open_modern_mismatch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let gpu_dir = tmp.path().join("0000:01:00.0");
        fs::create_dir_all(&gpu_dir).expect("mkdir");
        fs::write(gpu_dir.join("class"), "0x030000\n").expect("class");
        fs::write(gpu_dir.join("vendor"), "0x10de\n").expect("vendor");
        fs::write(gpu_dir.join("device"), "0x1b06\n").expect("device");

        // Non-display NVIDIA audio function (0x040300) must be ignored.
        let audio_dir = tmp.path().join("0000:01:00.1");
        fs::create_dir_all(&audio_dir).expect("mkdir");
        fs::write(audio_dir.join("class"), "0x040300\n").expect("class");
        fs::write(audio_dir.join("vendor"), "0x10de\n").expect("vendor");
        fs::write(audio_dir.join("device"), "0x10ef\n").expect("device");

        let gpus = detect_nvidia_gpus_in(tmp.path());
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].device_id, 0x1b06);
        assert_eq!(gpus[0].branch, NvidiaDriverBranch::Legacy580);
        assert_eq!(required_driver_branch(&gpus), Some(NvidiaDriverBranch::Legacy580));

        // Simulate Acer TC-865 state before GPU swap (nvidia-open-dkms 620.x installed for GTX 1650).
        let before_swap: BTreeSet<String> =
            ["nvidia-open-dkms", "nvidia-utils", "lib32-nvidia-utils", "libva-nvidia-driver"]
                .into_iter()
                .map(str::to_owned)
                .collect();
        assert_eq!(installed_branch_from_packages(&before_swap), Some(NvidiaDriverBranch::OpenModern));
        assert!(!packages_satisfy_branch(&before_swap, NvidiaDriverBranch::Legacy580, false));

        // After auto-swap to 580xx: satisfied cleanly.
        let after_swap: BTreeSet<String> =
            driver_packages(NvidiaDriverBranch::Legacy580, false).into_iter().map(str::to_owned).collect();
        assert_eq!(installed_branch_from_packages(&after_swap), Some(NvidiaDriverBranch::Legacy580));
        assert!(packages_satisfy_branch(&after_swap, NvidiaDriverBranch::Legacy580, false));
    }

    #[test]
    fn branch_labels_and_fallback_classification_boundaries_are_consistent() {
        assert_eq!(NvidiaDriverBranch::OpenModern.as_str(), "nvidia-open");
        assert_eq!(NvidiaDriverBranch::Legacy580.as_str(), "nvidia-580xx");
        assert_eq!(NvidiaDriverBranch::NouveauFallback.as_str(), "nouveau");

        assert!(NvidiaDriverBranch::OpenModern.display_name().contains("Open Kernel Driver"));
        assert!(NvidiaDriverBranch::Legacy580.display_name().contains("580xx"));
        assert!(NvidiaDriverBranch::NouveauFallback.display_name().contains("Nouveau"));

        // Boundary IDs around architectural ranges, including uncatalogued Maxwell/Pascal/Volta IDs.
        assert_eq!(classify_nvidia_device(0x12ff), NvidiaDriverBranch::NouveauFallback);
        assert_eq!(classify_nvidia_device(0x1300), NvidiaDriverBranch::Legacy580);
        assert_eq!(classify_nvidia_device(0x1dff), NvidiaDriverBranch::Legacy580);
        assert_eq!(classify_nvidia_device(0x1e00), NvidiaDriverBranch::OpenModern);
    }

    #[test]
    fn detect_nvidia_gpus_handles_missing_dir_non_nvidia_invalid_entries_and_driver_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(detect_nvidia_gpus_in(&tmp.path().join("does-not-exist")), Vec::<DetectedNvidiaGpu>::new());

        // Intel iGPU display controller (non-NVIDIA vendor) must be skipped.
        let intel = tmp.path().join("0000:00:02.0");
        fs::create_dir_all(&intel).expect("mkdir intel");
        fs::write(intel.join("class"), "0x030000\n").expect("class");
        fs::write(intel.join("vendor"), "0x8086\n").expect("vendor");
        fs::write(intel.join("device"), "0x3e92\n").expect("device");

        // Malformed NVIDIA entries (missing vendor, missing device, bad hex) must be ignored cleanly.
        let no_vendor = tmp.path().join("0000:00:03.0");
        fs::create_dir_all(&no_vendor).expect("mkdir no_vendor");
        fs::write(no_vendor.join("class"), "0x030000\n").expect("class");

        let bad_dev = tmp.path().join("0000:00:04.0");
        fs::create_dir_all(&bad_dev).expect("mkdir bad_dev");
        fs::write(bad_dev.join("class"), "0x030200\n").expect("class");
        fs::write(bad_dev.join("vendor"), "0X10DE\n").expect("vendor");
        fs::write(bad_dev.join("device"), "not-hex\n").expect("device");

        // Two valid NVIDIA GPUs out of lexical order with a bound driver symlink on one.
        let gpu_b = tmp.path().join("0000:05:00.0");
        fs::create_dir_all(&gpu_b).expect("mkdir gpu_b");
        fs::write(gpu_b.join("class"), "0x030000\n").expect("class");
        fs::write(gpu_b.join("vendor"), "10de\n").expect("vendor");
        fs::write(gpu_b.join("device"), "0x2684\n").expect("device"); // RTX 4090
        std::os::unix::fs::symlink("../../../bus/pci/drivers/nvidia", gpu_b.join("driver")).expect("symlink");

        let gpu_a = tmp.path().join("0000:01:00.0");
        fs::create_dir_all(&gpu_a).expect("mkdir gpu_a");
        fs::write(gpu_a.join("class"), "0x030000\n").expect("class");
        fs::write(gpu_a.join("vendor"), "0x10de\n").expect("vendor");
        fs::write(gpu_a.join("device"), "0x1180\n").expect("device"); // GTX 680 (Kepler)

        let gpus = detect_nvidia_gpus_in(tmp.path());
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].slot, "0000:01:00.0");
        assert_eq!(gpus[0].branch, NvidiaDriverBranch::NouveauFallback);
        assert_eq!(gpus[0].bound_driver, None);
        assert_eq!(gpus[1].slot, "0000:05:00.0");
        assert_eq!(gpus[1].branch, NvidiaDriverBranch::OpenModern);
        assert_eq!(gpus[1].bound_driver.as_deref(), Some("nvidia"));

        // Branch priority: empty -> None, modern + nouveau -> OpenModern, nouveau-only -> NouveauFallback.
        assert_eq!(required_driver_branch(&[]), None);
        assert_eq!(required_driver_branch(&gpus), Some(NvidiaDriverBranch::OpenModern));
        assert_eq!(required_driver_branch(&gpus[..1]), Some(NvidiaDriverBranch::NouveauFallback));
    }

    #[test]
    fn driver_packages_conflicts_and_satisfaction_cover_all_branches_and_hybrid_offload() {
        let open_std = driver_packages(NvidiaDriverBranch::OpenModern, false);
        assert!(open_std.contains(&"nvidia-open-dkms"));
        assert!(!open_std.contains(&"nvidia-prime"));
        let open_hybrid = driver_packages(NvidiaDriverBranch::OpenModern, true);
        assert!(open_hybrid.contains(&"nvidia-prime"));

        let legacy_hybrid = driver_packages(NvidiaDriverBranch::Legacy580, true);
        assert!(legacy_hybrid.contains(&"nvidia-580xx-dkms"));
        assert!(legacy_hybrid.contains(&"nvidia-prime"));

        let nouveau_std = driver_packages(NvidiaDriverBranch::NouveauFallback, false);
        let nouveau_hybrid = driver_packages(NvidiaDriverBranch::NouveauFallback, true);
        assert_eq!(nouveau_std, vec!["mesa", "lib32-mesa", "vulkan-nouveau", "lib32-vulkan-nouveau"]);
        assert_eq!(nouveau_hybrid, nouveau_std);

        // Conflicting sets must never overlap the target branch's own packages.
        for branch in
            [NvidiaDriverBranch::OpenModern, NvidiaDriverBranch::Legacy580, NvidiaDriverBranch::NouveauFallback]
        {
            let target = driver_packages(branch, true);
            let conflicts = conflicting_driver_packages(branch);
            assert_ne!(conflicts, &[] as &[&str]);
            for pkg in &target {
                assert!(!conflicts.contains(pkg), "{pkg} in both driver_packages and conflicts for {branch:?}");
            }
        }
        assert!(conflicting_driver_packages(NvidiaDriverBranch::Legacy580).contains(&"nvidia-open-dkms"));
        assert!(conflicting_driver_packages(NvidiaDriverBranch::OpenModern).contains(&"nvidia-580xx-dkms"));
        assert!(conflicting_driver_packages(NvidiaDriverBranch::NouveauFallback).contains(&"nvidia-open-dkms"));
        assert!(conflicting_driver_packages(NvidiaDriverBranch::NouveauFallback).contains(&"nvidia-580xx-dkms"));

        let mut installed: BTreeSet<String> = ["mesa", "vulkan-intel", "linux-zen"].map(str::to_owned).into();
        assert_eq!(installed_driver_packages(&installed), [] as [&str; 0]);
        for branch in [NvidiaDriverBranch::OpenModern, NvidiaDriverBranch::Legacy580] {
            let driver = driver_packages(branch, true);
            installed.extend(driver.iter().map(|package| (*package).to_owned()));
            let found = installed_driver_packages(&installed);
            assert!(driver.iter().all(|package| found.contains(package)), "{branch:?}: {found:?}");
            assert!(!found.contains(&"mesa"));
        }

        // Installed branch detection & satisfaction checks across kernel-module variants and hybrid iGPU flag.
        let empty = BTreeSet::new();
        assert_eq!(installed_branch_from_packages(&empty), None);
        assert!(packages_satisfy_branch(&empty, NvidiaDriverBranch::NouveauFallback, false));
        assert!(!packages_satisfy_branch(&empty, NvidiaDriverBranch::OpenModern, false));

        for kmod in ["nvidia-open-dkms", "nvidia-open", "nvidia-open-lts"] {
            let mut pkgs: BTreeSet<String> = [kmod, "nvidia-utils", "lib32-nvidia-utils", "libva-nvidia-driver"]
                .into_iter()
                .map(str::to_owned)
                .collect();
            assert_eq!(installed_branch_from_packages(&pkgs), Some(NvidiaDriverBranch::OpenModern));
            assert!(packages_satisfy_branch(&pkgs, NvidiaDriverBranch::OpenModern, false));
            assert!(!packages_satisfy_branch(&pkgs, NvidiaDriverBranch::OpenModern, true));
            assert!(!packages_satisfy_branch(&pkgs, NvidiaDriverBranch::NouveauFallback, false));

            pkgs.insert("nvidia-prime".to_owned());
            assert!(packages_satisfy_branch(&pkgs, NvidiaDriverBranch::OpenModern, true));
        }

        let mut legacy_pkgs: BTreeSet<String> =
            driver_packages(NvidiaDriverBranch::Legacy580, false).into_iter().map(str::to_owned).collect();
        assert!(!packages_satisfy_branch(&legacy_pkgs, NvidiaDriverBranch::Legacy580, true));
        legacy_pkgs.insert("nvidia-prime".to_owned());
        assert!(packages_satisfy_branch(&legacy_pkgs, NvidiaDriverBranch::Legacy580, true));
        assert!(!packages_satisfy_branch(&legacy_pkgs, NvidiaDriverBranch::NouveauFallback, false));

        // Partial package install (kernel module without userspace utils) must not report installed.
        let partial: BTreeSet<String> = ["nvidia-open-dkms".to_owned()].into_iter().collect();
        assert_eq!(installed_branch_from_packages(&partial), None);
    }
}
