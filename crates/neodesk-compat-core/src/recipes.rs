// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic, zero-VM, zero-extra-license Application Optimization Profiles.
//!
//! When a user opens an installer (`.exe`/`.msi`) or inspects it via `neodesk compat`, this module
//! recognizes the app automatically and applies the exact runtime engine, graphics pipeline,
//! library overrides, and low-latency studio audio tuning silently in the background.
//!
//! All user-facing copy intentionally hides internal abstraction details so the desktop feels
//! 100% cohesive and native.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::prefix::{GraphicsDriver, WindowsEngine};

/// Clean, user-facing integration classification shown in `neodesk-compat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SupportTier {
    /// Official native Linux application with bare-metal hardware acceleration.
    Native,
    /// Verified seamless automatic NeoDesk Runtime integration.
    Verified,
    /// Automatically configured by NeoDesk Runtime, with an optional native alternative noted.
    Supported,
}

/// Curated automatic optimization profile for a popular creative, studio, productivity, or gaming app.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct AppRecipe {
    /// Stable profile slug (`"ableton-live"`, `"davinci-resolve"`, ...).
    pub id: &'static str,
    /// Human-readable application name.
    pub display_name: &'static str,
    /// User-facing integration classification.
    pub tier: SupportTier,
    /// Substrings matched case-insensitively against installer filenames and binary metadata.
    pub match_tokens: &'static [&'static str],
    /// Internal runtime engine (never exposed verbatim to end users).
    pub engine: WindowsEngine,
    /// Internal display pipeline (`Wayland` direct render or `X11` legacy fallback).
    pub driver: GraphicsDriver,
    /// Internal OS environment target (`"win10"`, `"win11"`, or `"native"`).
    pub windows_version: &'static str,
    /// Background runtime components configured silently during installation.
    pub runtime_verbs: &'static [&'static str],
    /// Internal library overrides persisted silently into the app manifest.
    pub dll_overrides: &'static [(&'static str, &'static str)],
    /// Enable sub-5 ms low-latency studio audio scheduling (`PIPEWIRE_LATENCY=128/48000`).
    pub realtime_audio: bool,
    /// Clean, jargon-free user-facing summary displayed in the NeoDesk App Installer card.
    pub notes: &'static str,
    /// Optional native Linux alternative when cloud account DRM restricts newer builds.
    pub native_alternative: Option<&'static str>,
}

/// Built-in automatic application optimization profiles (zero VMs, zero extra OS licenses).
pub const BUILTIN_RECIPES: &[AppRecipe] = &[
    AppRecipe {
        id: "ableton-live",
        display_name: "Ableton Live",
        tier: SupportTier::Verified,
        match_tokens: &["ableton", "live11", "live12", "live_11", "live_12"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts", "wineasio"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin"), ("wineasio64", "native")],
        realtime_audio: true,
        notes: "Automatically tuned for sub-5 ms low-latency studio audio, real-time audio scheduling, hardware-accelerated UI, and VST3 plugin support.",
        native_alternative: Some("Bitwig Studio or Reaper"),
    },
    AppRecipe {
        id: "fl-studio",
        display_name: "FL Studio",
        tier: SupportTier::Verified,
        match_tokens: &["flstudio", "fl_studio", "fl studio", "image-line"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts", "wineasio"],
        dll_overrides: &[("wineasio64", "native"), ("d3d11", "native,builtin")],
        realtime_audio: true,
        notes: "Automatically tuned for sub-5 ms low-latency studio audio and hardware-accelerated graphics.",
        native_alternative: None,
    },
    AppRecipe {
        id: "davinci-resolve",
        display_name: "DaVinci Resolve",
        tier: SupportTier::Native,
        match_tokens: &["davinci", "resolve"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "native",
        runtime_verbs: &[],
        dll_overrides: &[],
        realtime_audio: true,
        notes: "Official native NeoDesk/Linux edition available directly from Blackmagic Design for full bare-metal GPU acceleration.",
        native_alternative: Some("DaVinci Resolve (official native edition)"),
    },
    AppRecipe {
        id: "affinity-suite",
        display_name: "Affinity Photo / Designer / Publisher",
        tier: SupportTier::Verified,
        match_tokens: &["affinity", "photo2", "designer2", "publisher2"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["dotnet48", "vcrun2022", "vkd3d", "corefonts"],
        dll_overrides: &[("d3d12", "native,builtin"), ("dxgi", "native,builtin")],
        realtime_audio: false,
        notes: "Automatically configured with hardware-accelerated Vulkan canvas rendering and full NeoDesk desktop integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "microsoft-office",
        display_name: "Microsoft Office",
        tier: SupportTier::Supported,
        match_tokens: &["office", "winword", "excel", "powerpnt", "officesetup", "o365"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["msxml6", "vcrun2022", "riched20", "corefonts", "gdiplus"],
        dll_overrides: &[("msxml6", "native,builtin"), ("riched20", "native,builtin"), ("gdiplus", "native,builtin")],
        realtime_audio: false,
        notes: "Automatically configured for Office 2016/2019/2021 desktop suites with full font and document support. Microsoft 365 Web and OnlyOffice are also ready out of the box.",
        native_alternative: Some("OnlyOffice / LibreOffice / Microsoft 365 Web"),
    },
    AppRecipe {
        id: "quickbooks-desktop",
        display_name: "QuickBooks Desktop",
        tier: SupportTier::Supported,
        match_tokens: &["quickbooks", "qbsetup", "qbw32", "intuit"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "msxml6", "vcrun2022", "corefonts"],
        dll_overrides: &[("msxml6", "native,builtin"), ("mscoree", "native")],
        realtime_audio: false,
        notes: "Automatically configured for standalone QuickBooks Desktop with local company files. QuickBooks Online and GnuCash are also supported.",
        native_alternative: Some("QuickBooks Online or GnuCash"),
    },
    AppRecipe {
        id: "adobe-creative",
        display_name: "Adobe Photoshop / Lightroom",
        tier: SupportTier::Supported,
        match_tokens: &["photoshop", "lightroom", "creativecloud", "adobe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "atmlib", "corefonts", "gdiplus"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin"), ("gdiplus", "native,builtin")],
        realtime_audio: false,
        notes: "Automatically tuned with hardware-accelerated graphics for offline creative builds. Affinity Photo, Darktable, and DaVinci Resolve are also ready for full creative workflows.",
        native_alternative: Some("Affinity Photo, Darktable, or DaVinci Resolve"),
    },
    AppRecipe {
        id: "game-launchers",
        display_name: "PC Game Launcher (Battle.net / Epic / EA / GOG)",
        tier: SupportTier::Verified,
        match_tokens: &["battle.net", "battlenet", "epicgames", "gog_galaxy", "eadesktop", "ubisoft"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        realtime_audio: false,
        notes: "Automatically tuned with NeoDesk Game Mode, hardware-accelerated graphics, and low-latency frame pacing.",
        native_alternative: Some("Heroic Games Launcher or Steam"),
    },
    AppRecipe {
        id: "utilities-classic",
        display_name: "Desktop Utility (Notepad++ / 7-Zip / Foobar2000)",
        tier: SupportTier::Verified,
        match_tokens: &["npp.", "notepad++", "7z", "foobar2000"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        realtime_audio: false,
        notes: "Instant native-speed launch with seamless NeoDesk desktop integration.",
        native_alternative: None,
    },
];

/// Match a filename or application title against [`BUILTIN_RECIPES`] (case-insensitive).
#[must_use]
pub fn match_recipe(name_or_filename: &str) -> Option<&'static AppRecipe> {
    let lower = name_or_filename.to_ascii_lowercase();
    BUILTIN_RECIPES.iter().find(|r| r.match_tokens.iter().any(|tok| lower.contains(tok)))
}

/// Convert a profile's internal library overrides into the owned map stored inside `manifest.toml`.
#[must_use]
pub fn recipe_dll_overrides(recipe: &AppRecipe) -> BTreeMap<String, String> {
    recipe.dll_overrides.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// Build extra runtime environment variables required by `recipe` (e.g. sub-5 ms studio audio).
#[must_use]
pub fn recipe_extra_env(recipe: &AppRecipe) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if recipe.realtime_audio {
        env.insert("PIPEWIRE_LATENCY".to_owned(), "128/48000".to_owned());
        env.insert("WINEASIO_NUMBER_INPUTS".to_owned(), "4".to_owned());
        env.insert("WINEASIO_NUMBER_OUTPUTS".to_owned(), "4".to_owned());
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_detects_ableton_davinci_quickbooks_office_and_photoshop() {
        let ableton = match_recipe("Ableton_Live_12_Suite_Installer.exe").expect("ableton recipe");
        assert_eq!(ableton.id, "ableton-live");
        assert_eq!(ableton.tier, SupportTier::Verified);
        assert!(ableton.realtime_audio);
        assert!(ableton.runtime_verbs.contains(&"wineasio"));
        assert_eq!(recipe_extra_env(ableton).get("PIPEWIRE_LATENCY").map(String::as_str), Some("128/48000"));

        let davinci = match_recipe("DaVinci_Resolve_19_Installer.exe").expect("davinci recipe");
        assert_eq!(davinci.tier, SupportTier::Native);

        let qb = match_recipe("QuickBooksPremier2024.exe").expect("quickbooks recipe");
        assert_eq!(qb.tier, SupportTier::Supported);
        assert!(qb.runtime_verbs.contains(&"dotnet48"));

        let office = match_recipe("OfficeSetup.exe").expect("office recipe");
        assert_eq!(office.tier, SupportTier::Supported);

        let ps = match_recipe("Photoshop_Set-up.exe").expect("photoshop recipe");
        assert_eq!(ps.tier, SupportTier::Supported);

        assert!(match_recipe("RandomCustomTool.exe").is_none());
    }

    #[test]
    fn user_facing_recipe_copy_never_exposes_abstraction_internals() {
        let forbidden = ["wine", "proton", "dxvk", "vkd3d", "prefix", "umu-run", "winetricks", "wineasio", "ntsync"];
        for recipe in BUILTIN_RECIPES {
            for text in [recipe.display_name, recipe.notes, recipe.native_alternative.unwrap_or("")] {
                let lower = text.to_ascii_lowercase();
                for word in forbidden {
                    assert!(
                        !lower.contains(word),
                        "recipe '{}' user-facing text must not expose abstraction term '{word}': {text}",
                        recipe.id
                    );
                }
            }
        }
    }
}
