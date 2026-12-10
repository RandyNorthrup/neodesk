// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic PCI GPU driver selection (including `[multilib]` `lib32-` gaming packages)
//! and curated optional app bundles installed in parallel while the base OS unpacks.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Detected discrete or integrated GPU vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuVendor {
    /// AMD Radeon (`0x1002`).
    Amd,
    /// Intel Arc / Iris / UHD (`0x8086`).
    Intel,
    /// NVIDIA `GeForce` / RTX (`0x10de`).
    Nvidia,
}

/// Scan Linux sysfs PCI devices (`/sys/bus/pci/devices`) for display controllers (class `0x03xxxx`).
#[must_use]
pub fn detect_gpus_in(sysfs_pci: &Path) -> Vec<GpuVendor> {
    let mut found = BTreeSet::new();
    let Ok(entries) = fs::read_dir(sysfs_pci) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(class) = fs::read_to_string(p.join("class")) else { continue };
        if !class.trim().starts_with("0x03") {
            continue;
        }
        let Ok(vendor) = fs::read_to_string(p.join("vendor")) else { continue };
        match vendor.trim().to_ascii_lowercase().as_str() {
            "0x1002" => {
                found.insert(GpuVendor::Amd);
            }
            "0x8086" => {
                found.insert(GpuVendor::Intel);
            }
            "0x10de" => {
                found.insert(GpuVendor::Nvidia);
            }
            _ => {}
        }
    }
    found.into_iter().collect()
}

/// Return the optimal Arch + `[multilib]` Vulkan/Wayland gaming driver packages for `vendors`.
#[must_use]
pub fn gpu_driver_packages(vendors: &[GpuVendor]) -> Vec<&'static str> {
    let mut pkgs = BTreeSet::from(["mesa", "lib32-mesa", "vulkan-icd-loader", "lib32-vulkan-icd-loader"]);
    for vendor in vendors {
        match vendor {
            GpuVendor::Amd => {
                pkgs.extend(["vulkan-radeon", "lib32-vulkan-radeon", "libva-mesa-driver", "mesa-vdpau"]);
            }
            GpuVendor::Intel => {
                pkgs.extend(["vulkan-intel", "lib32-vulkan-intel", "intel-media-driver"]);
            }
            GpuVendor::Nvidia => {
                pkgs.extend(["nvidia-open-dkms", "nvidia-utils", "lib32-nvidia-utils", "nvidia-settings"]);
            }
        }
    }
    pkgs.into_iter().collect()
}

/// One individually selectable optional application inside a curated category.
#[derive(Debug, Clone, Copy)]
pub struct AppOption {
    /// Official Arch package name installed into the target OS.
    pub package: &'static str,
    /// Human-readable label shown next to the checkbox.
    pub label: &'static str,
}

/// One optional curated software category offered in parallel during OS installation.
#[derive(Debug, Clone, Copy)]
pub struct AppBundle {
    /// Stable bundle identifier.
    pub id: &'static str,
    /// Human-readable title shown in the Sand installer dropdown header.
    pub title: &'static str,
    /// Concise one-line description.
    pub summary: &'static str,
    /// Official Arch packages installed in parallel when the entire bundle is selected.
    pub packages: &'static [&'static str],
    /// Individually selectable applications inside this category dropdown.
    pub apps: &'static [AppOption],
}

/// Curated optional categories selectable while the base OS installs in the background.
pub const CURATED_BUNDLES: &[AppBundle] = &[
    AppBundle {
        id: "gaming",
        title: "PC Gaming Suite",
        summary: "Steam, Lutris, Discord, and OBS Studio (pre-tuned for NeoDesk Game Mode)",
        packages: &["steam", "lutris", "discord", "obs-studio"],
        apps: &[
            AppOption { package: "steam", label: "Steam" },
            AppOption { package: "lutris", label: "Lutris" },
            AppOption { package: "discord", label: "Discord" },
            AppOption { package: "obs-studio", label: "OBS Studio" },
        ],
    },
    AppBundle {
        id: "productivity",
        title: "Productivity & Office",
        summary: "LibreOffice, OST (Microsoft Teams), Thunderbird Mail, and Bitwarden",
        packages: &["libreoffice-fresh", "ost-bin", "thunderbird", "bitwarden"],
        apps: &[
            AppOption { package: "libreoffice-fresh", label: "LibreOffice Suite" },
            AppOption { package: "ost-bin", label: "OST (Microsoft Teams)" },
            AppOption { package: "thunderbird", label: "Thunderbird Mail" },
            AppOption { package: "bitwarden", label: "Bitwarden" },
        ],
    },
    AppBundle {
        id: "creative",
        title: "Creative Studio",
        summary: "GIMP, Inkscape, Kdenlive video editor, Audacity, and Blender",
        packages: &["gimp", "inkscape", "kdenlive", "audacity", "blender"],
        apps: &[
            AppOption { package: "gimp", label: "GIMP" },
            AppOption { package: "inkscape", label: "Inkscape" },
            AppOption { package: "kdenlive", label: "Kdenlive" },
            AppOption { package: "audacity", label: "Audacity" },
            AppOption { package: "blender", label: "Blender" },
        ],
    },
    AppBundle {
        id: "devtools",
        title: "Developer Tools",
        summary: "Git, base-devel, Rustup, Python, Node.js, Docker, Zed editor, and Xbox CLI",
        packages: &["git", "base-devel", "rustup", "python", "nodejs", "npm", "docker", "zed", "xbox-cli"],
        apps: &[
            AppOption { package: "git", label: "Git" },
            AppOption { package: "base-devel", label: "C/C++ Build Tools" },
            AppOption { package: "rustup", label: "Rust (rustup)" },
            AppOption { package: "python", label: "Python" },
            AppOption { package: "nodejs", label: "Node.js" },
            AppOption { package: "npm", label: "npm" },
            AppOption { package: "docker", label: "Docker" },
            AppOption { package: "zed", label: "Zed Editor" },
            AppOption { package: "xbox-cli", label: "Xbox CLI" },
        ],
    },
    AppBundle {
        id: "browsers",
        title: "Web Browsers",
        summary: "Firefox and Chromium pre-installed and ready on first boot",
        packages: &["firefox", "chromium"],
        apps: &[
            AppOption { package: "firefox", label: "Firefox" },
            AppOption { package: "chromium", label: "Chromium" },
        ],
    },
];

/// Resolve a deduplicated, sorted list of packages from selected bundle IDs.
#[must_use]
pub fn collect_bundle_packages(selected_ids: &[String]) -> Vec<&'static str> {
    let mut pkgs = BTreeSet::new();
    for bundle in CURATED_BUNDLES {
        if selected_ids.iter().any(|id| id == bundle.id) {
            pkgs.extend(bundle.packages.iter().copied());
        }
    }
    pkgs.into_iter().collect()
}

/// Resolve a deduplicated, sorted allowlist of curated packages from individual package names.
#[must_use]
pub fn collect_selected_packages(selected: &BTreeSet<String>) -> Vec<&'static str> {
    let mut pkgs = BTreeSet::new();
    for bundle in CURATED_BUNDLES {
        for app in bundle.apps {
            if selected.contains(app.package) {
                pkgs.insert(app.package);
            }
        }
    }
    pkgs.into_iter().collect()
}

/// Look up the curated packages belonging to `bundle_id`.
#[must_use]
pub fn packages_for_bundle(bundle_id: &str) -> &'static [&'static str] {
    CURATED_BUNDLES.iter().find(|b| b.id == bundle_id).map_or(&[], |b| b.packages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_full_multilib_vulkan_drivers_for_hybrid_amd_nvidia() {
        let pkgs = gpu_driver_packages(&[GpuVendor::Amd, GpuVendor::Nvidia]);
        for expected in [
            "vulkan-radeon",
            "lib32-vulkan-radeon",
            "nvidia-open-dkms",
            "nvidia-utils",
            "lib32-nvidia-utils",
            "lib32-vulkan-icd-loader",
        ] {
            assert!(pkgs.contains(&expected), "missing driver package {expected}");
        }
    }

    #[test]
    fn collects_and_deduplicates_optional_bundle_packages() {
        let pkgs = collect_bundle_packages(&["gaming".to_owned(), "devtools".to_owned(), "gaming".to_owned()]);
        assert!(pkgs.contains(&"steam"));
        assert!(pkgs.contains(&"docker"));
        assert!(pkgs.contains(&"rustup"));
        assert!(!pkgs.contains(&"blender"));
    }

    #[test]
    fn collects_individual_curated_packages_and_ignores_unknown_entries() {
        let picked = BTreeSet::from([
            "steam".to_owned(),
            "ost-bin".to_owned(),
            "xbox-cli".to_owned(),
            "zed".to_owned(),
            "not-a-curated-pkg".to_owned(),
        ]);
        let pkgs = collect_selected_packages(&picked);
        assert_eq!(pkgs, vec!["ost-bin", "steam", "xbox-cli", "zed"]);
        assert!(packages_for_bundle("productivity").contains(&"ost-bin"));
        assert!(packages_for_bundle("devtools").contains(&"xbox-cli"));
        for bundle in CURATED_BUNDLES {
            assert_eq!(
                bundle.apps.len(),
                bundle.packages.len(),
                "bundle {} apps and packages must stay in sync",
                bundle.id
            );
        }
    }
}
