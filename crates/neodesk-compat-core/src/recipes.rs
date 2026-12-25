// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic, zero-VM, zero-extra-license Application Optimization Profiles and PC Gaming Launchers Hub.
//!
//! When a user opens a Windows application or installer (`.exe`/`.msi`) or inspects it via
//! `neodesk compat`, this module recognizes the app automatically and applies the exact runtime
//! engine, graphics pipeline, library overrides, unified game-fix ID, and low-latency studio audio
//! tuning silently in the background.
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

/// Curated automatic optimization profile for a popular creative, studio, productivity, utility, or gaming app.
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
    /// Optional unified community fix database ID (`GAMEID`) passed silently when launching.
    pub umu_id: Option<&'static str>,
    /// Enable sub-5 ms low-latency studio audio scheduling (`PIPEWIRE_LATENCY=128/48000`).
    pub realtime_audio: bool,
    /// Clean, jargon-free user-facing summary displayed in the NeoDesk App Installer card.
    pub notes: &'static str,
    /// Optional native Linux alternative when a native build is also available.
    pub native_alternative: Option<&'static str>,
}

/// Built-in automatic application optimization profiles (zero VMs, zero extra OS licenses).
pub const BUILTIN_RECIPES: &[AppRecipe] = &[
    // ── Creative & Studio Audio ────────────────────────────────────────────────
    AppRecipe {
        id: "ableton-live",
        display_name: "Ableton Live",
        tier: SupportTier::Verified,
        match_tokens: &["ableton", "live11", "live12", "live_11", "live_12"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts", "wineasio"],
        dll_overrides: &[("d3d11", "builtin"), ("dxgi", "builtin"), ("ole32", "builtin"), ("wineasio64", "builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Automatically tuned for sub-5 ms low-latency ASIO studio audio, MIDI controllers, crisp HiDPI display, and VST3 plugin support.",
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
        dll_overrides: &[("wineasio64", "builtin"), ("d3d11", "native,builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Automatically tuned for sub-5 ms low-latency studio audio and hardware-accelerated graphics.",
        native_alternative: None,
    },
    AppRecipe {
        id: "reaper-daw",
        display_name: "REAPER",
        tier: SupportTier::Native,
        match_tokens: &["reaper", "cockos"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "wineasio"],
        dll_overrides: &[("wineasio64", "builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Configured for sub-5 ms studio audio. An official native Linux build of REAPER is also available directly from Cockos.",
        native_alternative: Some("REAPER (official native edition)"),
    },
    AppRecipe {
        id: "resolume-arena",
        display_name: "Resolume Arena",
        tier: SupportTier::Verified,
        match_tokens: &["resolume", "arena_7", "arena 7", "avenue_7"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts", "wineasio"],
        dll_overrides: &[("wineasio64", "builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Automatically tuned for real-time OpenGL 4.6 live video visuals, USB camera/capture input, MIDI controllers, and low-latency ASIO audio.",
        native_alternative: None,
    },
    AppRecipe {
        id: "samsung-smart-switch",
        display_name: "Samsung Smart Switch",
        tier: SupportTier::Verified,
        match_tokens: &["smart switch", "smart.switch", "smartswitch"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with native USB Android & iOS bridge access and direct real-folder backup integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "meta-quest-link",
        display_name: "Meta Quest Link (Oculus PC)",
        tier: SupportTier::Native,
        match_tokens: &["oculussetup", "metaquestlink", "meta quest link", "questlink", "oculusclient"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: true,
        notes: "Windows Meta Quest Link relies on Windows-only kernel drivers (OVRService). Use NeoDesk's built-in VR & Spatial Link (WiVRn OpenXR + ALVR SteamVR + RiftLift Oculus Library) for full-speed 5 Gbps USB Link & Wi-Fi PCVR.",
        native_alternative: Some("NeoDesk VR & Spatial Link (WiVRn OpenXR + ALVR SteamVR + RiftLift)"),
    },
    AppRecipe {
        id: "mtgo",
        display_name: "Magic: The Gathering Online",
        tier: SupportTier::Verified,
        match_tokens: &["mtgo", "magic: the gathering online", "magic the gathering online", "daybreakgames"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "vcrun2022", "corefonts", "dxvk"],
        dll_overrides: &[
            ("mscoree", "native"),
            ("ole32", "builtin"),
            ("d3d9", "native,builtin"),
            ("dxgi", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: false,
        notes: "Natively deploys and updates Magic: The Gathering Online via NeoDesk's built-in ClickOnce engine with full .NET 4.8 and hardware-accelerated WPF graphics.",
        native_alternative: None,
    },
    AppRecipe {
        id: "davinci-resolve",
        display_name: "DaVinci Resolve",
        tier: SupportTier::Native,
        match_tokens: &["davinci", "davinci-resolve", "davinci_resolve"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "native",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: true,
        notes: "Official native NeoDesk/Linux edition available directly from Blackmagic Design for full bare-metal GPU acceleration.",
        native_alternative: Some("DaVinci Resolve (official native edition)"),
    },
    AppRecipe {
        id: "blackmagic-broadcast",
        display_name: "Blackmagic Design Broadcast & Video Utilities",
        tier: SupportTier::Verified,
        match_tokens: &[
            "atem",
            "desktop video",
            "desktopvideo",
            "mediaexpress",
            "diskspeedtest",
            "blackmagic raw",
            "blackmagicraw",
            "cloud store",
            "cloudstore",
            "hyperdeck",
            "smartview",
            "video assist",
            "blackmagic camera",
            "blackmagic converters",
            "blackmagic proxy",
        ],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with hardware-accelerated rendering and zero-config USB/HID device access for Blackmagic Design studio hardware.",
        native_alternative: Some("Blackmagic RAW & Desktop Video (official native Linux edition)"),
    },
    AppRecipe {
        id: "elgato-creator-suite",
        display_name: "Elgato Creator Suite",
        tier: SupportTier::Verified,
        match_tokens: &[
            "stream_deck",
            "stream deck",
            "streamdeck",
            "elgato.camerahub",
            "camerahub",
            "camera hub",
            "elgato.wavelink",
            "wavelink",
            "wave link",
            "elgato.studio",
            "elgato studio",
        ],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Configured with direct USB/HID Stream Deck and studio audio access, hardware-accelerated UI, and native desktop integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "affinity-suite",
        display_name: "Affinity Photo / Designer / Publisher",
        tier: SupportTier::Verified,
        match_tokens: &["affinity", "affinity-photo", "affinity-designer", "affinity-publisher"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["dotnet48", "vcrun2022", "vkd3d", "corefonts"],
        dll_overrides: &[("d3d12", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with hardware-accelerated Vulkan canvas rendering and full NeoDesk desktop integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "clip-studio-paint",
        display_name: "Clip Studio Paint",
        tier: SupportTier::Verified,
        match_tokens: &["clip studio", "clipstudio", "celsys", "csp_"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with hardware-accelerated canvas rendering and drawing tablet support.",
        native_alternative: Some("Krita"),
    },
    AppRecipe {
        id: "paint-net",
        display_name: "Paint.NET",
        tier: SupportTier::Verified,
        match_tokens: &["paint.net", "paintdotnet"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnetdesktop8", "vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically prepared with modern desktop runtime components and hardware-accelerated image editing.",
        native_alternative: Some("Pinta or GIMP"),
    },
    AppRecipe {
        id: "adobe-creative",
        display_name: "Adobe Creative Cloud",
        tier: SupportTier::Verified,
        match_tokens: &[
            "photoshop",
            "illustrator",
            "premiere",
            "acrobat",
            "aftereffects",
            "after effects",
            "indesign",
            "lightroom",
            "audition",
            "mediaencoder",
            "media encoder",
            "animate",
            "bridge",
            "incopy",
            "dreamweaver",
            "fresco",
            "dimension",
            "character animator",
            "substance",
            "creativecloud",
            "creative cloud",
            "adobe",
        ],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["webview2", "vcrun2022", "dxvk", "vkd3d", "msxml6", "gdiplus", "atmlib", "corefonts"],
        dll_overrides: &[
            ("d3d10core", "native,builtin"),
            ("d3d11", "native,builtin"),
            ("d3d12", "native,builtin"),
            ("d3d12core", "native,builtin"),
            ("dxgi", "native,builtin"),
            ("gdiplus", "native,builtin"),
            ("msxml6", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with NeoDesk's native Adobe Creative Cloud runtime, Edge WebView2 sign-in support, hardware-accelerated graphics, and full desktop integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "blender-native",
        display_name: "Blender",
        tier: SupportTier::Native,
        match_tokens: &["blender"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "native",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Native NeoDesk edition available in the App Store with full Vulkan/HIP/CUDA bare-metal rendering.",
        native_alternative: Some("Blender (App Store native edition)"),
    },
    AppRecipe {
        id: "obs-studio-native",
        display_name: "OBS Studio",
        tier: SupportTier::Native,
        match_tokens: &["obs-studio", "obs studio", "obs64"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[
            ("d3d11", "native,builtin"),
            ("dxgi", "native,builtin"),
            ("d3d10core", "native,builtin"),
            ("d3d9", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with hardware-accelerated graphics; a native NeoDesk edition is also available in the App Store with PipeWire screen capture and hardware video encoding.",
        native_alternative: Some("OBS Studio (App Store native edition)"),
    },
    // ── Office, Business & Productivity ────────────────────────────────────────
    AppRecipe {
        id: "microsoft-office",
        display_name: "Microsoft Office",
        tier: SupportTier::Verified,
        match_tokens: &[
            "microsoft office",
            "officesetup",
            "proplus",
            "office2021",
            "office2019",
            "winword",
            "excel",
            "powerpnt",
            "o365",
        ],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["dxvk", "webview2", "msxml6", "vcrun2022", "riched20", "corefonts", "gdiplus"],
        dll_overrides: &[
            ("d3d10core", "native,builtin"),
            ("d3d11", "native,builtin"),
            ("dxgi", "native,builtin"),
            ("msxml6", "native,builtin"),
            ("riched20", "native,builtin"),
            ("gdiplus", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with NeoDesk's native Click-to-Run engine, Wayland 2x Retina rendering, DirectWrite/GDI typography, Edge WebView2 sign-in, and seamless automatic updates.",
        native_alternative: Some("OnlyOffice / LibreOffice / Microsoft 365 Web"),
    },
    AppRecipe {
        id: "quickbooks-desktop",
        display_name: "QuickBooks Desktop",
        tier: SupportTier::Verified,
        match_tokens: &["quickbooks", "qbsetup", "qbw32", "intuit"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "msxml6", "vcrun2022", "corefonts"],
        dll_overrides: &[
            ("ole32", "builtin"),
            ("msxml6", "native,builtin"),
            ("mscoree", "native"),
            ("msvcp140", "native,builtin"),
            ("vcruntime140", "native,builtin"),
            ("concrt140", "native,builtin"),
            ("mfc140", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: false,
        notes: "Verified on 2x Retina Wayland with .NET Framework 4.8, native MSXML6, VC++ 2022, and native .QBW/.QBB/.QBM/.IIF MIME associations.",
        native_alternative: Some("QuickBooks Online or GnuCash"),
    },
    AppRecipe {
        id: "notion-desktop",
        display_name: "Notion",
        tier: SupportTier::Verified,
        match_tokens: &["notion"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically tuned for crisp text rendering, smooth scrolling, and seamless NeoDesk desktop integration.",
        native_alternative: Some("Notion Web or Obsidian"),
    },
    AppRecipe {
        id: "figma-desktop",
        display_name: "Figma",
        tier: SupportTier::Verified,
        match_tokens: &["figma"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with GPU-accelerated canvas rendering and local font access.",
        native_alternative: Some("Figma Web or Penpot"),
    },
    AppRecipe {
        id: "foxit-pdf",
        display_name: "Foxit PDF Reader / Editor",
        tier: SupportTier::Verified,
        match_tokens: &["foxit", "pdfreader", "acrobat", "sumatrapdf"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Fast, native-speed document viewing, annotation, and printing integration.",
        native_alternative: Some("Okular or Evince"),
    },
    // ── Communication & Media ──────────────────────────────────────────────────
    AppRecipe {
        id: "discord-app",
        display_name: "Discord",
        tier: SupportTier::Native,
        match_tokens: &["discord"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Official native NeoDesk/Linux edition is available in the App Store with direct PipeWire screen sharing and voice chat.",
        native_alternative: Some("Discord (App Store native edition)"),
    },
    AppRecipe {
        id: "spotify-app",
        display_name: "Spotify",
        tier: SupportTier::Native,
        match_tokens: &["spotify"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Official native NeoDesk/Linux edition is available with direct media-key and top-bar playback controls.",
        native_alternative: Some("Spotify (native client)"),
    },
    AppRecipe {
        id: "musicbee-foobar",
        display_name: "MusicBee / foobar2000",
        tier: SupportTier::Verified,
        match_tokens: &["musicbee", "foobar2000", "aimp", "winamp"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Instant launch with bit-perfect PipeWire audio output and seamless access to your Music folder.",
        native_alternative: None,
    },
    // ── Utilities, Networking & Power Tools ────────────────────────────────────
    AppRecipe {
        id: "notepad-plus-plus",
        display_name: "Notepad++",
        tier: SupportTier::Verified,
        match_tokens: &["npp.", "notepad++", "notepadplusplus"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Instant native-speed launch with crisp HiDPI text and seamless NeoDesk file access.",
        native_alternative: None,
    },
    AppRecipe {
        id: "archivers-classic",
        display_name: "7-Zip / WinRAR",
        tier: SupportTier::Verified,
        match_tokens: &["7-zip", "7zip", "7zfm", "7z2", "winrar", "peazip"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Instant native-speed archive manager with full access to your NeoDesk home folders.",
        native_alternative: None,
    },
    AppRecipe {
        id: "irfanview-faststone",
        display_name: "IrfanView / FastStone",
        tier: SupportTier::Verified,
        match_tokens: &["irfanview", "i_view32", "i_view64", "faststone", "xnview"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Ultra-fast native-speed image viewer and batch converter with direct Pictures folder access.",
        native_alternative: None,
    },
    AppRecipe {
        id: "everything-search",
        display_name: "Everything Search",
        tier: SupportTier::Verified,
        match_tokens: &["everything-", "everything.exe", "voidtools"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Runs smoothly in one click. NeoDesk also includes an instant built-in file indexer right in the Super launcher.",
        native_alternative: Some("NeoDesk Instant Search (Super)"),
    },
    AppRecipe {
        id: "dev-admin-tools",
        display_name: "HeidiSQL / WinSCP / PuTTY / MobaXterm",
        tier: SupportTier::Verified,
        match_tokens: &["heidisql", "winscp", "putty", "mobaxterm", "filezilla", "mp3tag", "calibre"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Instant native-speed desktop integration with full network and local file access.",
        native_alternative: None,
    },
    AppRecipe {
        id: "hardware-monitors",
        display_name: "CPU-Z / GPU-Z / HWiNFO",
        tier: SupportTier::Supported,
        match_tokens: &["cpu-z", "cpuz", "gpu-z", "gpuz", "hwinfo", "crystaldisk"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Runs smoothly for UI and hardware summaries. For full sensor telemetry, NeoDesk System Monitor and CPU-X provide direct hardware readings.",
        native_alternative: Some("CPU-X / Mission Center"),
    },
    AppRecipe {
        id: "rufus-usb",
        display_name: "Rufus / BalenaEtcher",
        tier: SupportTier::Supported,
        match_tokens: &["rufus", "balenaetcher"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Direct USB flashing works best with native hardware access; NeoDesk's native ISO Writer or Ventoy can flash bootable drives directly.",
        native_alternative: Some("Impression / BalenaEtcher (native) / Ventoy"),
    },
    AppRecipe {
        id: "elevate-uc",
        display_name: "Elevate UC",
        tier: SupportTier::Verified,
        match_tokens: &["elevate-uc", "elevate uc", "elevate_uc", "intermedia elevate", "elevate.exe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win11",
        runtime_verbs: &["dxvk", "corefonts"],
        dll_overrides: &[
            ("d3d11", "native,builtin"),
            ("dxgi", "native,builtin"),
            ("d3d10core", "native,builtin"),
            ("d3d9", "native,builtin"),
        ],
        umu_id: None,
        realtime_audio: true,
        notes: "Automatically configured with hardware-accelerated UI rendering, low-latency VoIP audio and headset microphone routing, and native call-link handling.",
        native_alternative: None,
    },
    AppRecipe {
        id: "apple-itunes",
        display_name: "Apple iTunes",
        tier: SupportTier::Verified,
        match_tokens: &["itunes64setup", "itunessetup", "itunes64", "itunes.exe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically paired with NeoDesk's native Apple USB bridge so USB-connected iPhones and iPads are detected directly for sync, backup, and media management.",
        native_alternative: None,
    },
    AppRecipe {
        id: "apple-icloud",
        display_name: "iCloud for Windows",
        tier: SupportTier::Verified,
        match_tokens: &["icloudsetup", "icloud64", "iclouddrive", "icloud.exe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured for Apple iCloud Drive, Photos, and Bookmark synchronization with native File Explorer folder access.",
        native_alternative: None,
    },
    AppRecipe {
        id: "3utools",
        display_name: "3uTools",
        tier: SupportTier::Verified,
        match_tokens: &["3utools"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically paired with NeoDesk's native Apple USB bridge so connected iPhones and iPads are detected directly for management and backups.",
        native_alternative: None,
    },
    AppRecipe {
        id: "logitech-unifying",
        display_name: "Logitech Unifying Software",
        tier: SupportTier::Verified,
        match_tokens: &["unifying", "djcuhost"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with direct USB HID passthrough to physical Logitech Unifying receivers for pairing and device management.",
        native_alternative: None,
    },
    AppRecipe {
        id: "reason-daw",
        display_name: "Reason Studios",
        tier: SupportTier::Verified,
        match_tokens: &["install reason", "reason 13", "reason13", "reason companion", "reason.exe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::X11,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts", "wineasio"],
        dll_overrides: &[("wineasio64", "builtin")],
        umu_id: None,
        realtime_audio: true,
        notes: "Automatically tuned for sub-5 ms low-latency ASIO studio audio, hardware MIDI controllers, crisp OpenGL dialogs, and rack synthesizer plugins.",
        native_alternative: None,
    },
    AppRecipe {
        id: "vectric-aspire",
        display_name: "Vectric Aspire / VCarve",
        tier: SupportTier::Verified,
        match_tokens: &["aspirev", "aspiretrial", "aspire.exe", "vcarve", "vectric"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "corefonts"],
        dll_overrides: &[("opengl32", "builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with native Microsoft MFC/VC++ 2022 runtimes, hardware-accelerated 3D OpenGL toolpath preview, and CAD/CAM library access.",
        native_alternative: None,
    },
    AppRecipe {
        id: "quicken",
        display_name: "Quicken",
        tier: SupportTier::Verified,
        match_tokens: &["quicken", "qw.exe"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "vcrun2022", "corefonts"],
        dll_overrides: &[("ole32", "builtin"), ("mscoree", "native")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured with .NET desktop runtime, crisp ledger typography, and real Documents folder integration.",
        native_alternative: None,
    },
    AppRecipe {
        id: "q-sys-designer",
        display_name: "Q-SYS Designer",
        tier: SupportTier::Verified,
        match_tokens: &["q-sys", "qsys designer", "q-sys designer"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "vcrun2022", "corefonts"],
        dll_overrides: &[("ole32", "builtin"), ("mscoree", "native")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured for DSP schematic design, hardware-accelerated WPF UI, and local network device discovery.",
        native_alternative: None,
    },
    AppRecipe {
        id: "novalct",
        display_name: "NovaStar NovaLCT",
        tier: SupportTier::Verified,
        match_tokens: &["novalct", "nova star"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "vcrun2022", "corefonts"],
        dll_overrides: &[("ole32", "builtin"), ("mscoree", "native")],
        umu_id: None,
        realtime_audio: false,
        notes: "Automatically configured for LED wall screen configuration, serial/USB controller access, and .NET desktop components.",
        native_alternative: None,
    },
    AppRecipe {
        id: "transmac",
        display_name: "TransMac",
        tier: SupportTier::Verified,
        match_tokens: &["transmac"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win7",
        runtime_verbs: &["corefonts"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Verified for macOS HFS/HFS+ disk image browsing and inspection on NeoDesk Wayland; NeoDesk File Explorer also supports HFS+, APFS, and DMG images natively.",
        native_alternative: Some("NeoDesk File Explorer (built-in HFS+/APFS/DMG support)"),
    },
    // ── PC Gaming Storefronts & Launchers ──────────────────────────────────────
    AppRecipe {
        id: "steam-windows",
        display_name: "Steam",
        tier: SupportTier::Native,
        match_tokens: &["steamsetup", "steam_installer"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "native",
        runtime_verbs: &[],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Official native Steam client integrates directly with NeoDesk Game Mode, multi-drive libraries, and automatic hardware tuning.",
        native_alternative: Some("Steam (App Store native edition)"),
    },
    AppRecipe {
        id: "battle-net",
        display_name: "Battle.net (Blizzard)",
        tier: SupportTier::Verified,
        match_tokens: &["battle.net", "battlenet", "blizzard"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin"), ("locationapi", "disabled")],
        umu_id: Some("umu-battlenet"),
        realtime_audio: false,
        notes: "Automatically tuned for World of Warcraft, Diablo IV, Overwatch 2, and StarCraft II with NeoDesk Game Mode and isolated game storage.",
        native_alternative: None,
    },
    AppRecipe {
        id: "rockstar-launcher",
        display_name: "Rockstar Games Launcher",
        tier: SupportTier::Verified,
        match_tokens: &["rockstar", "socialclub", "gtav", "rdr2"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin"), ("vulkan-1", "native,builtin")],
        umu_id: Some("umu-rockstar"),
        realtime_audio: false,
        notes: "Automatically configured for GTA V, Red Dead Redemption 2, and Rockstar Social Club with high-throughput Vulkan frame pacing.",
        native_alternative: None,
    },
    AppRecipe {
        id: "ubisoft-connect",
        display_name: "Ubisoft Connect",
        tier: SupportTier::Verified,
        match_tokens: &["ubisoft", "uplay", "ubisoftconnect", "upc.exe"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin"), ("libglesv2", "builtin")],
        umu_id: Some("umu-ubisoft-connect"),
        realtime_audio: false,
        notes: "Automatically configured for Assassin's Creed, Rainbow Six, Far Cry, and Ubisoft cloud saves with isolated repairable runtime.",
        native_alternative: None,
    },
    AppRecipe {
        id: "ea-app",
        display_name: "EA App",
        tier: SupportTier::Verified,
        match_tokens: &["eadesktop", "eaapp", "electronicarts", "originthinsetup"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: Some("umu-ea-app"),
        realtime_audio: false,
        notes: "Automatically tuned for EA Play, Mass Effect, Star Wars Jedi, and The Sims with low-latency frame pacing and isolated game library.",
        native_alternative: None,
    },
    AppRecipe {
        id: "star-citizen",
        display_name: "Star Citizen (RSI Launcher)",
        tier: SupportTier::Supported,
        match_tokens: &["rsi-setup", "rsilauncher", "starcitizen", "robertsspaceindustries"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: Some("umu-starcitizen"),
        realtime_audio: false,
        notes: "Pre-tuned with NeoDesk's high memory-map ceiling, kernel Game Mode scheduling, and isolated game library for Star Citizen.",
        native_alternative: None,
    },
    AppRecipe {
        id: "hoyoplay",
        display_name: "HoYoPlay (HoYoverse)",
        tier: SupportTier::Verified,
        match_tokens: &["hoyoplay", "genshin", "starrail", "zenless", "mihoyo", "cognosphere"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: Some("umu-hoyoplay"),
        realtime_audio: false,
        notes: "Automatically tuned for Genshin Impact, Honkai: Star Rail, and Zenless Zone Zero with Vulkan frame pacing and Game Mode.",
        native_alternative: None,
    },
    AppRecipe {
        id: "wargaming-center",
        display_name: "Wargaming.net Game Center",
        tier: SupportTier::Verified,
        match_tokens: &["wargaming", "wgc_install", "worldoftanks", "worldofwarships"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "vcrun2022", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: Some("umu-wargaming"),
        realtime_audio: false,
        notes: "Automatically tuned for World of Tanks and World of Warships with NeoDesk Game Mode and isolated game storage.",
        native_alternative: None,
    },
    AppRecipe {
        id: "game-launchers",
        display_name: "PC Game Launcher (Epic / GOG / Amazon / itch.io)",
        tier: SupportTier::Verified,
        match_tokens: &["epicgames", "gog_galaxy", "galaxyclient", "amazongames", "itch.io", "itch-setup", "itchsetup"],
        engine: WindowsEngine::GeProton,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dxvk", "vkd3d", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: Some("umu-0"),
        realtime_audio: false,
        notes: "Automatically tuned with NeoDesk Game Mode, hardware-accelerated graphics, and low-latency frame pacing.",
        native_alternative: Some("Heroic Games Launcher or Steam"),
    },
    // ── RGB Lighting, PC Case, AIO Cooler & Peripheral Suites (`H256`) ─────────
    AppRecipe {
        id: "openrgb",
        display_name: "OpenRGB",
        tier: SupportTier::Native,
        match_tokens: &["openrgb"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022"],
        dll_overrides: &[],
        umu_id: None,
        realtime_audio: false,
        notes: "Full direct USB HID & SMBus RGB detection for motherboards, RAM, GPUs, PC cases, fans, and peripherals. OpenRGB is also built natively into NeoDesk OS.",
        native_alternative: Some("OpenRGB (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "signalrgb",
        display_name: "SignalRGB",
        tier: SupportTier::Verified,
        match_tokens: &["signalrgb", "whirlwindfx"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID peripheral & PC case controller access, hardware-accelerated effects UI, and crisp HiDPI scaling.",
        native_alternative: Some("OpenRGB (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "corsair-icue",
        display_name: "Corsair iCUE",
        tier: SupportTier::Supported,
        match_tokens: &["icue", "corsair_icue", "corsair icue", "install icue"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID access for Corsair keyboards, mice, Commander/Lighting Node case hubs, and AIO coolers. Built-in OpenRGB and liquidctl also control Corsair hardware natively.",
        native_alternative: Some("OpenRGB & liquidctl (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "razer-synapse",
        display_name: "Razer Synapse",
        tier: SupportTier::Supported,
        match_tokens: &["razersynapse", "razer synapse", "razer_synapse", "synapse3", "synapse4"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID feature-report & LampArray access for Razer Chroma mice, keyboards, headsets, and ARGB controllers. Built-in OpenRGB also controls Razer hardware natively.",
        native_alternative: Some("OpenRGB (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "logitech-ghub",
        display_name: "Logitech G HUB",
        tier: SupportTier::Supported,
        match_tokens: &["lghub", "logitech g hub", "logitech_g_hub"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID++ access for Logitech Lightsync mice, keyboards, headsets, and receivers. Built-in OpenRGB and libratbag also configure Logitech G devices natively.",
        native_alternative: Some("OpenRGB & Piper/libratbag (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "logitech-omm",
        display_name: "Logitech Onboard Memory Manager",
        tier: SupportTier::Supported,
        match_tokens: &["onboardmemorymanager", "onboard memory manager"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["dotnet48", "vcrun2022", "corefonts"],
        dll_overrides: &[("ole32", "builtin"), ("mscoree", "native")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with native .NET desktop runtime and direct USB HID++ access for Logitech G onboard mouse profiles, DPI stages, and Lightsync RGB.",
        native_alternative: Some("OpenRGB & Piper/libratbag (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "steelseries-gg",
        display_name: "SteelSeries GG",
        tier: SupportTier::Supported,
        match_tokens: &["steelseriesgg", "steelseries gg", "steelseries_gg", "steelseriesengine"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID PrismSync access for SteelSeries keyboards, mice, and headsets.",
        native_alternative: Some("OpenRGB (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "nzxt-cam",
        display_name: "NZXT CAM",
        tier: SupportTier::Supported,
        match_tokens: &["nzxt-cam", "nzxt cam", "nzxt_cam", "nzxtcam"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID access for NZXT Smart Device, RGB & Fan Controller hubs, and Kraken AIO coolers. Built-in liquidctl and OpenRGB also control NZXT case/AIO controllers natively.",
        native_alternative: Some("OpenRGB & liquidctl (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "lian-li-lconnect",
        display_name: "Lian Li L-Connect 3",
        tier: SupportTier::Verified,
        match_tokens: &["l-connect", "lconnect", "lianli", "lian li"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID access for Lian Li Uni Hub (SL/AL/SL-INF/TL), Strimer Plus, and Galahad AIO controllers.",
        native_alternative: Some("OpenRGB (built into NeoDesk OS)"),
    },
    AppRecipe {
        id: "loupedeck",
        display_name: "Loupedeck / Razer Stream Controller",
        tier: SupportTier::Supported,
        match_tokens: &["loupedeck", "razer stream controller"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB CDC-ACM serial access (zero ModemManager interference) for Loupedeck Live/CT/S and Razer Stream Controller touchscreens, dials, RGB buttons, and haptics.",
        native_alternative: Some("OpenDeck / StreamController"),
    },
    AppRecipe {
        id: "wootility",
        display_name: "Wootility",
        tier: SupportTier::Native,
        match_tokens: &["wootility"],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID & WebHID access for Wooting keyboards (Rapid Trigger, actuation, RGB).",
        native_alternative: Some("Wootility WebHID / Native Linux AppImage"),
    },
    AppRecipe {
        id: "rgb-vendor-suites",
        display_name: "Manufacturer RGB & Peripheral Utility",
        tier: SupportTier::Supported,
        match_tokens: &[
            "ngenuity",
            "glorious core",
            "glorious_core",
            "masterplus",
            "ttrgbplus",
            "tt rgb plus",
            "armourycrate",
            "armoury crate",
            "mysticlight",
            "mystic light",
            "rgbfusion",
            "rgb fusion",
            "polychrome",
            "aquasuite",
            "hyte nexus",
            "roccat swarm",
        ],
        engine: WindowsEngine::Wine11,
        driver: GraphicsDriver::Wayland,
        windows_version: "win10",
        runtime_verbs: &["vcrun2022", "dxvk", "corefonts"],
        dll_overrides: &[("d3d11", "native,builtin"), ("dxgi", "native,builtin")],
        umu_id: None,
        realtime_audio: false,
        notes: "Configured with direct USB HID & peripheral access for lighting, DPI, fan curves, and hardware profiles. Built-in OpenRGB and liquidctl also control SMBus RAM, GPU, motherboard, and AIO lighting natively.",
        native_alternative: Some("OpenRGB & liquidctl (built into NeoDesk OS)"),
    },
];

/// Grouping category inside NeoDesk's Game Launchers & Systems Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LauncherCategory {
    /// Major PC game storefronts and publisher clients.
    Storefront,
    /// Multi-storefront managers, modding hubs, and container runners.
    CommunityHub,
    /// Native console & retro gaming systems.
    ConsoleSystem,
}

/// First-class PC Game Launcher or Console Runtime displayed in NeoDesk's Launchers Hub.
#[derive(Debug, Clone, Copy)]
pub struct GameLauncherSpec {
    /// Stable launcher identifier.
    pub id: &'static str,
    /// Human-readable launcher title.
    pub name: &'static str,
    /// Grouping category in the Launchers Hub.
    pub category: LauncherCategory,
    /// Short tagline shown in the Launchers hub (never exposes abstraction internals).
    pub tagline: &'static str,
    /// Native Linux executable name when installed via Arch repositories.
    pub native_binary: Option<&'static str>,
    /// Native Flatpak application ID when installed via Flathub.
    pub flatpak_id: Option<&'static str>,
    /// Official download page URL when installed as an isolated Windows launcher or app.
    pub official_url: &'static str,
    /// Matching [`BUILTIN_RECIPES`] ID for automatic hardware & Game Mode tuning.
    pub recipe_id: Option<&'static str>,
}

/// Complete PC Game Launchers & Console Systems Hub matching and exceeding every modern gaming distro.
pub const GAME_LAUNCHERS: &[GameLauncherSpec] = &[
    // ── PC Storefronts & Publishers ────────────────────────────────────────────
    GameLauncherSpec {
        id: "steam",
        name: "Steam",
        category: LauncherCategory::Storefront,
        tagline: "Valve's PC gaming platform with multi-drive library discovery and NeoDesk Game Mode",
        native_binary: Some("steam"),
        flatpak_id: Some("com.valvesoftware.Steam"),
        official_url: "https://store.steampowered.com",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "epic-games-store",
        name: "Epic Games Store",
        category: LauncherCategory::Storefront,
        tagline: "1-click native Epic Games Store installation managed directly inside NeoDesk",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://store.epicgames.com",
        recipe_id: Some("game-launchers"),
    },
    GameLauncherSpec {
        id: "battle-net",
        name: "Battle.net",
        category: LauncherCategory::Storefront,
        tagline: "Blizzard games (World of Warcraft, Diablo IV, Overwatch 2) with isolated game library",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://download.battle.net",
        recipe_id: Some("battle-net"),
    },
    GameLauncherSpec {
        id: "rockstar-launcher",
        name: "Rockstar Games Launcher",
        category: LauncherCategory::Storefront,
        tagline: "Grand Theft Auto V and Red Dead Redemption 2 with Vulkan tuning and isolated saves",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://socialclub.rockstargames.com/rockstar-games-launcher",
        recipe_id: Some("rockstar-launcher"),
    },
    GameLauncherSpec {
        id: "ubisoft-connect",
        name: "Ubisoft Connect",
        category: LauncherCategory::Storefront,
        tagline: "Assassin's Creed, Rainbow Six, and Far Cry with isolated non-destructive repair",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://ubisoftconnect.com",
        recipe_id: Some("ubisoft-connect"),
    },
    GameLauncherSpec {
        id: "ea-app",
        name: "EA App",
        category: LauncherCategory::Storefront,
        tagline: "EA Play, Mass Effect, Star Wars Jedi, and The Sims with automatic Game Mode",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://www.ea.com/ea-app",
        recipe_id: Some("ea-app"),
    },
    GameLauncherSpec {
        id: "gog-galaxy",
        name: "GOG Galaxy",
        category: LauncherCategory::Storefront,
        tagline: "DRM-free PC game client with cloud saves and achievements",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://www.gog.com/galaxy",
        recipe_id: Some("game-launchers"),
    },
    GameLauncherSpec {
        id: "amazon-games",
        name: "Amazon Games",
        category: LauncherCategory::Storefront,
        tagline: "Official Prime Gaming and Amazon Games desktop client with isolated library",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://gaming.amazon.com",
        recipe_id: Some("game-launchers"),
    },
    GameLauncherSpec {
        id: "star-citizen",
        name: "Star Citizen (RSI Launcher)",
        category: LauncherCategory::Storefront,
        tagline: "Pre-tuned with high memory-map ceiling and low-latency BPF gaming scheduler",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://robertsspaceindustries.com/download",
        recipe_id: Some("star-citizen"),
    },
    GameLauncherSpec {
        id: "hoyoplay",
        name: "HoYoPlay (HoYoverse)",
        category: LauncherCategory::Storefront,
        tagline: "Genshin Impact, Honkai: Star Rail, and Zenless Zone Zero with automatic Game Mode",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://hoyoplay.hoyoverse.com",
        recipe_id: Some("hoyoplay"),
    },
    GameLauncherSpec {
        id: "wargaming-center",
        name: "Wargaming.net Game Center",
        category: LauncherCategory::Storefront,
        tagline: "World of Tanks and World of Warships with isolated game library",
        native_binary: None,
        flatpak_id: None,
        official_url: "https://wargaming.net/en/wgc",
        recipe_id: Some("wargaming-center"),
    },
    GameLauncherSpec {
        id: "itch-io",
        name: "itch.io",
        category: LauncherCategory::Storefront,
        tagline: "Independent games marketplace with automatic local library discovery",
        native_binary: Some("itch"),
        flatpak_id: Some("io.itch.itch"),
        official_url: "https://itch.io/app",
        recipe_id: Some("game-launchers"),
    },
    // ── Community & Modding Hubs ───────────────────────────────────────────────
    GameLauncherSpec {
        id: "heroic",
        name: "Heroic Games Launcher",
        category: LauncherCategory::CommunityHub,
        tagline: "Open-source native Linux client for Epic Games, GOG, and Amazon Games libraries",
        native_binary: Some("heroic"),
        flatpak_id: Some("com.heroicgameslauncher.hgl"),
        official_url: "https://heroicgameslauncher.com",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "prismlauncher",
        name: "Minecraft Java & Modpacks (Prism)",
        category: LauncherCategory::CommunityHub,
        tagline: "One-click Modrinth, CurseForge, FTB, and Technic modpack instances",
        native_binary: Some("prismlauncher"),
        flatpak_id: Some("org.prismlauncher.PrismLauncher"),
        official_url: "https://prismlauncher.org",
        recipe_id: None,
    },
    // ── Native Console & Retro Gaming Systems ──────────────────────────────────
    GameLauncherSpec {
        id: "retroarch",
        name: "RetroArch (Multi-System Console Hub)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Powers native 1-click ROM launch for NES, SNES, N64, Genesis, Saturn, Dreamcast, PS1, Atari, and Arcade",
        native_binary: Some("retroarch"),
        flatpak_id: Some("org.libretro.RetroArch"),
        official_url: "https://www.retroarch.com",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "dolphin-emu",
        name: "Dolphin (GameCube & Wii)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "HD upscaling, widescreen, and native GameCube/Wii ROM launch with slide-down controls",
        native_binary: Some("dolphin-emu"),
        flatpak_id: Some("org.DolphinEmu.dolphin-emu"),
        official_url: "https://dolphin-emu.org",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "pcsx2",
        name: "PCSX2 (PlayStation 2)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Vulkan-accelerated PlayStation 2 system support with 4K upscaling",
        native_binary: Some("pcsx2-qt"),
        flatpak_id: Some("net.pcsx2.PCSX2"),
        official_url: "https://pcsx2.net",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "rpcs3",
        name: "RPCS3 (PlayStation 3)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "High-performance Vulkan PlayStation 3 system runtime",
        native_binary: Some("rpcs3"),
        flatpak_id: Some("net.rpcs3.RPCS3"),
        official_url: "https://rpcs3.net",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "cemu",
        name: "Cemu (Wii U)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Vulkan-accelerated Wii U runtime with 4K graphic packs and motion controls",
        native_binary: Some("Cemu"),
        flatpak_id: Some("info.cemu.Cemu"),
        official_url: "https://cemu.info",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "ppsspp",
        name: "PPSSPP (PlayStation Portable)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Crisp HD PlayStation Portable gameplay with instant save states",
        native_binary: Some("PPSSPPSDL"),
        flatpak_id: Some("org.ppsspp.PPSSPP"),
        official_url: "https://www.ppsspp.org",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "mgba",
        name: "mGBA (Game Boy / GBC / GBA)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Cycle-accurate Game Boy, Game Boy Color, and Game Boy Advance playback",
        native_binary: Some("mgba-qt"),
        flatpak_id: Some("io.mgba.mGBA"),
        official_url: "https://mgba.io",
        recipe_id: None,
    },
    GameLauncherSpec {
        id: "ryujinx",
        name: "Ryujinx (Nintendo Switch)",
        category: LauncherCategory::ConsoleSystem,
        tagline: "Vulkan-accelerated Nintendo Switch system runtime with HD upscaling",
        native_binary: Some("Ryujinx"),
        flatpak_id: Some("app.ryujinx.Ryujinx"),
        official_url: "https://ryujinx.app",
        recipe_id: None,
    },
];

/// Match a filename, embedded PE product name, or application title against [`BUILTIN_RECIPES`] (case-insensitive).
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
    fn auto_detects_ableton_davinci_quickbooks_office_photoshop_and_launchers() {
        let ableton = match_recipe("Ableton_Live_12_Suite_Installer.exe").expect("ableton recipe");
        assert_eq!(ableton.id, "ableton-live");
        assert_eq!(ableton.tier, SupportTier::Verified);
        assert!(ableton.realtime_audio);
        assert!(ableton.runtime_verbs.contains(&"wineasio"));
        assert_eq!(recipe_extra_env(ableton).get("PIPEWIRE_LATENCY").map(String::as_str), Some("128/48000"));

        let davinci = match_recipe("DaVinci_Resolve_19_Installer.exe").expect("davinci recipe");
        assert_eq!(davinci.tier, SupportTier::Native);

        let qb = match_recipe("QuickBooksPremier2024.exe").expect("quickbooks recipe");
        assert_eq!(qb.tier, SupportTier::Verified);
        assert_eq!(qb.driver, GraphicsDriver::Wayland);
        assert!(qb.runtime_verbs.contains(&"dotnet48"));

        let office = match_recipe("OfficeSetup.exe").expect("office recipe");
        assert_eq!(office.tier, SupportTier::Verified);
        assert_eq!(office.driver, GraphicsDriver::Wayland);

        let ps = match_recipe("Photoshop_Set-up.exe").expect("photoshop recipe");
        assert_eq!(ps.tier, SupportTier::Verified);

        assert_eq!(match_recipe("Battle.net-Setup.exe").expect("bnet").id, "battle-net");
        assert_eq!(match_recipe("Rockstar-Games-Launcher.exe").expect("rockstar").id, "rockstar-launcher");
        assert_eq!(match_recipe("UbisoftConnectInstaller.exe").expect("ubi").id, "ubisoft-connect");
        assert_eq!(match_recipe("EAappInstaller.exe").expect("ea").id, "ea-app");
        assert_eq!(match_recipe("RSI-Setup-2.1.0.exe").expect("star citizen").id, "star-citizen");
        assert_eq!(match_recipe("HoYoPlay_install.exe").expect("hoyo").id, "hoyoplay");
        assert_eq!(match_recipe("npp.8.7.Installer.x64.exe").expect("npp").id, "notepad-plus-plus");
        assert_eq!(match_recipe("ClipStudioPaint.exe").expect("csp").id, "clip-studio-paint");
        assert_eq!(match_recipe("Paint.NET.5.1.exe").expect("pdn").id, "paint-net");
        assert_eq!(match_recipe("itch-setup.exe").expect("itch").id, "game-launchers");
        let elevate = match_recipe("elevate-uc.exe").expect("elevate uc");
        assert_eq!(elevate.id, "elevate-uc");
        assert_eq!(elevate.tier, SupportTier::Verified);
        assert!(elevate.realtime_audio);
        assert!(elevate.runtime_verbs.contains(&"dxvk"));

        assert_eq!(
            match_recipe("Smart.Switch.PC_Setup.exe").expect("smart switch").id,
            "samsung-smart-switch",
            "must match samsung-smart-switch and never false-match 'itch' inside 'switch'"
        );
        assert_eq!(match_recipe("Resolume_Arena_7_21_3_Installer.exe").expect("resolume").id, "resolume-arena");
        assert_eq!(match_recipe("MTGO.application").expect("mtgo").id, "mtgo");
        assert_eq!(match_recipe("unifying252.exe").expect("unifying").id, "logitech-unifying");
        let reason = match_recipe("Install Reason 13.exe").expect("reason");
        assert_eq!(reason.id, "reason-daw");
        assert_eq!(reason.driver, GraphicsDriver::X11);
        assert!(reason.realtime_audio);
        assert_eq!(match_recipe("AspireV10512_Setup.exe").expect("aspire").id, "vectric-aspire");
        let quicken = match_recipe("Quicken 2016.msi").expect("quicken");
        assert_eq!(quicken.id, "quicken");
        assert_eq!(quicken.tier, SupportTier::Verified);
        assert!(quicken.dll_overrides.contains(&("ole32", "builtin")));
        let qsys = match_recipe("Q-SYS Designer Installer 9.10.0.exe").expect("qsys");
        assert_eq!(qsys.id, "q-sys-designer");
        assert_eq!(qsys.tier, SupportTier::Verified);
        assert!(qsys.dll_overrides.contains(&("ole32", "builtin")));
        assert!(qsys.dll_overrides.contains(&("mscoree", "native")));
        let novalct = match_recipe("NovaLCT V5.7.0.exe").expect("novalct");
        assert_eq!(novalct.id, "novalct");
        assert_eq!(novalct.tier, SupportTier::Verified);
        assert!(novalct.runtime_verbs.contains(&"dotnet48"));
        let obs = match_recipe("OBS-Studio-31.0.1-Windows-Installer.exe").expect("obs");
        assert_eq!(obs.id, "obs-studio-native");
        assert!(obs.runtime_verbs.contains(&"dxvk"));
        assert_eq!(match_recipe("3uTools_Setup_x64.exe").expect("3utools").id, "3utools");
        assert_eq!(match_recipe("TransMac.exe").expect("transmac").id, "transmac");
        assert_eq!(match_recipe("OpenRGB.exe").expect("openrgb").id, "openrgb");
        assert_eq!(match_recipe("Install_SignalRGB.exe").expect("signalrgb").id, "signalrgb");
        assert_eq!(match_recipe("Install iCUE.exe").expect("icue").id, "corsair-icue");
        assert_eq!(match_recipe("RazerSynapseInstaller.exe").expect("synapse").id, "razer-synapse");
        assert_eq!(match_recipe("lghub_installer.exe").expect("ghub").id, "logitech-ghub");
        assert_eq!(match_recipe("SteelSeriesGG74.0.0Setup.exe").expect("ssgg").id, "steelseries-gg");
        assert_eq!(match_recipe("NZXT-CAM-Setup.exe").expect("nzxt").id, "nzxt-cam");
        assert_eq!(match_recipe("L-Connect3_v2.0.exe").expect("lconnect").id, "lian-li-lconnect");
        assert_eq!(match_recipe("LoupedeckInstaller_5.9.exe").expect("loupedeck").id, "loupedeck");
        assert_eq!(match_recipe("Wootility-Setup.exe").expect("wootility").id, "wootility");
        assert_eq!(match_recipe("MasterPlus_Setup.exe").expect("masterplus").id, "rgb-vendor-suites");
        assert!(
            match_recipe("MidiView-Installer-1.2.0-Win.exe").is_none(),
            "must not false-match 'iview' inside 'MidiView'"
        );
        assert!(match_recipe("LibreOffice_24.8_Win_x86-64.msi").is_none(), "must not false-match MS Office");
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
        for launcher in GAME_LAUNCHERS {
            for text in [launcher.name, launcher.tagline] {
                let lower = text.to_ascii_lowercase();
                for word in forbidden {
                    assert!(
                        !lower.contains(word),
                        "launcher '{}' user-facing text must not expose abstraction term '{word}': {text}",
                        launcher.id
                    );
                }
            }
        }
    }
}
