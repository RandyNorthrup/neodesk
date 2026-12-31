// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Backend catalog, search, details, updates, and install/remove operations for **App Store**.
//!
//! Queries Arch official repositories (`pacman`), Flathub (`flatpak`), and official direct-from-vendor
//! releases (Claude Code, Antigravity CLI, Cursor, Visual Studio Code) without requiring root for
//! discovery or search. Privileged Arch package installs and removals run exclusively through
//! `/usr/lib/neodesk/neodesk-helper` via `pkexec` with validated package names and zero shell execution.

#[path = "vendor.rs"]
pub mod vendor;

#[path = "msstore.rs"]
pub mod msstore;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use neodesk_core::helper::{self, HelperError, StatusRunner, is_protected_package};
use neodesk_core::process;

/// System `pacman` binary.
pub const PACMAN: &str = "/usr/bin/pacman";
/// System `checkupdates` binary (`pacman-contrib`, non-root update check).
pub const CHECKUPDATES: &str = "/usr/bin/checkupdates";
/// Optional `flatpak` binary.
pub const FLATPAK: &str = "/usr/bin/flatpak";
/// Official Flathub repository manifest bootstrapped automatically for user Flatpaks.
pub const FLATHUB_REMOTE_URL: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";
/// Timeout for read-only repository queries.
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum number of live search results displayed at once.
const MAX_SEARCH_RESULTS: usize = 80;
/// Maximum allowed package name length (matches `neodesk-helper`).
const MAX_PACKAGE_LEN: usize = 128;

/// Sidebar browse categories in App Store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Hand-picked popular desktop applications across all categories.
    Featured,
    /// Web browsers and communication apps.
    Internet,
    /// Office suites, notes, PDFs, email, and personal productivity.
    Productivity,
    /// Video players, audio editors, streaming, and media creation.
    Media,
    /// Image editors, vector design, 3D modeling, and digital painting.
    Graphics,
    /// Code editors, terminals, IDEs, and developer tools.
    Development,
    /// Native Linux games, launchers, and emulators.
    Gaming,
    /// System utilities, password managers, disk tools, and monitors.
    Utilities,
    /// Native Microsoft Store catalog & Microsoft Account apps (`H264`).
    MicrosoftStore,
    /// Native Google Play Store launcher, device certification & installed Android apps (`H263`).
    GooglePlay,
    /// All explicitly installed user packages & Flatpak apps.
    Installed,
    /// Pending Arch repository updates.
    Updates,
}

impl Category {
    /// Discover categories shown under `DISCOVER` in the sidebar.
    pub const DISCOVER: [Self; 8] = [
        Self::Featured,
        Self::Internet,
        Self::Productivity,
        Self::Media,
        Self::Graphics,
        Self::Development,
        Self::Gaming,
        Self::Utilities,
    ];

    /// Integrated third-party OS App Stores shown under `APP STORES` in the sidebar (`H263`, `H264`).
    pub const STORES: [Self; 2] = [Self::MicrosoftStore, Self::GooglePlay];

    /// Display label in the sidebar and page header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Featured => "Featured",
            Self::Internet => "Browsers & Chat",
            Self::Productivity => "Productivity",
            Self::Media => "Media & Audio",
            Self::Graphics => "Graphics & Design",
            Self::Development => "Development",
            Self::Gaming => "Gaming",
            Self::Utilities => "Utilities",
            Self::MicrosoftStore => "Microsoft Store",
            Self::GooglePlay => "Google Play Store",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
        }
    }

    /// Adwaita symbolic icon name for the sidebar row.
    #[must_use]
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Featured => "starred-symbolic",
            Self::Internet => "web-browser-symbolic",
            Self::Productivity => "accessories-text-editor-symbolic",
            Self::Media => "audio-x-generic-symbolic",
            Self::Graphics => "applications-graphics-symbolic",
            Self::Development => "utilities-terminal-symbolic",
            Self::Gaming => "applications-games-symbolic",
            Self::Utilities => "applications-utilities-symbolic",
            Self::MicrosoftStore => "org.neodesk.MicrosoftStore",
            Self::GooglePlay => "org.neodesk.GooglePlayStore",
            Self::Installed => "folder-download-symbolic",
            Self::Updates => "software-update-available-symbolic",
        }
    }
}

/// Package source shown as a badge on cards and detail views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageSource {
    /// Official Arch Linux repository (`core`, `extra`, `multilib`, `neodesk`).
    ArchRepo,
    /// Locally built / AUR / foreign Arch package.
    ArchForeign,
    /// Verified Flathub sandboxed Flatpak application.
    Flatpak,
    /// Official direct-from-vendor HTTPS release (SHA-256 / SHA-512 verified, user-space).
    VendorDirect,
    /// Built-in 1-click PC game storefront installer managed via `neodesk-compat`.
    CompatStorefront,
    /// Official Microsoft Store Win32 / MSIX package installed natively via `neodesk-compat` (`H264`).
    MicrosoftStore,
    /// Native Android / Google Play Store application integrated into NeoDesk OS (`H263`).
    AndroidPlay,
    /// Native macOS application bundle installed directly on NeoDesk OS (`#185`).
    MacApp,
}

impl PackageSource {
    /// Short badge text for UI display.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::ArchRepo => "App Store",
            Self::ArchForeign => "Third-party",
            Self::Flatpak => "Flathub",
            Self::VendorDirect => "Official Vendor",
            Self::CompatStorefront => "1-Click Storefront",
            Self::MicrosoftStore => "Microsoft Store",
            Self::AndroidPlay => "Google Play",
            Self::MacApp => "Desktop App",
        }
    }
}

/// Curated verified Flathub application offered seamlessly alongside Arch packages.
#[derive(Debug, Clone, Copy)]
pub struct FlathubApp {
    /// Reverse-DNS Flathub application ID (`com.brave.Browser`).
    pub app_id: &'static str,
    /// Human-friendly display title.
    pub title: &'static str,
    /// Concise one-line tagline shown on cards.
    pub summary: &'static str,
    /// Browse category.
    pub category: Category,
    /// Whether featured on the Discover landing page.
    pub featured: bool,
    /// Symbolic or OEM fallback icon name.
    pub icon: &'static str,
}

/// Curated popular verified Flathub desktop applications not in Arch `extra`.
pub const FLATHUB_APPS: &[FlathubApp] = &[
    FlathubApp {
        app_id: "com.brave.Browser",
        title: "Brave Browser",
        summary: "Fast Chromium-based browser with built-in ad, tracker, and fingerprint shields",
        category: Category::Internet,
        featured: true,
        icon: "web-browser-symbolic",
    },
    FlathubApp {
        app_id: "com.slack.Slack",
        title: "Slack",
        summary: "Team messaging, huddles, and workspace collaboration for modern teams",
        category: Category::Internet,
        featured: false,
        icon: "mail-unread-symbolic",
    },
    FlathubApp {
        app_id: "us.zoom.Zoom",
        title: "Zoom",
        summary: "HD video conferencing, webinars, screen sharing, and team chat",
        category: Category::Internet,
        featured: false,
        icon: "camera-video-symbolic",
    },
    FlathubApp {
        app_id: "com.heroicgameslauncher.hgl",
        title: "Heroic Games Launcher",
        summary: "Open-source launcher for Epic Games, GOG, and Amazon Games",
        category: Category::Gaming,
        featured: true,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "com.usebottles.bottles",
        title: "Bottles",
        summary: "Application environment manager for running Windows apps and games effortlessly",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "net.pcsx2.PCSX2",
        title: "PCSX2",
        summary: "Vulkan-accelerated PlayStation 2 emulator with 4K upscaling and widescreen patches",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "net.rpcs3.RPCS3",
        title: "RPCS3",
        summary: "High-performance Vulkan PlayStation 3 system runtime and library",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "info.cemu.Cemu",
        title: "Cemu",
        summary: "Vulkan-accelerated Wii U runtime with 4K graphic packs and motion controls",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "app.ryujinx.Ryujinx",
        title: "Ryujinx",
        summary: "Vulkan-accelerated Nintendo Switch system runtime with HD upscaling",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    FlathubApp {
        app_id: "com.core447.StreamController",
        title: "StreamController (Elgato Stream Deck)",
        summary: "Native Linux controller for Elgato Stream Deck hardware with plugins, OBS & macro support",
        category: Category::Media,
        featured: true,
        icon: "input-gaming-symbolic",
    },
    FlathubApp {
        app_id: "com.getpostman.Postman",
        title: "Postman",
        summary: "API design, automated testing, and collection collaboration platform",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    FlathubApp {
        app_id: "com.jetbrains.PyCharm-Community",
        title: "PyCharm Community",
        summary: "Intelligent Python IDE from JetBrains with debugger, tests, and refactorings",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
];

/// Curated desktop app metadata enriching raw Arch repository packages.
#[derive(Debug, Clone, Copy)]
pub struct CuratedApp {
    /// Exact Arch repository package name.
    pub package: &'static str,
    /// Human-friendly display title.
    pub title: &'static str,
    /// Concise one-line tagline shown on cards.
    pub summary: &'static str,
    /// Browse category.
    pub category: Category,
    /// Whether this app appears in the Featured showcase.
    pub featured: bool,
    /// Symbolic fallback icon name when no installed icon matches.
    pub icon: &'static str,
}

/// Curated desktop applications across all discover categories.
pub const CURATED_APPS: &[CuratedApp] = &[
    // Browsers & Chat
    CuratedApp {
        package: "google-chrome",
        title: "Google Chrome",
        summary: "Official Google Chrome web browser with Google account sync and wide web compatibility",
        category: Category::Internet,
        featured: true,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "firefox",
        title: "Firefox",
        summary: "Fast, privacy-first web browser from Mozilla",
        category: Category::Internet,
        featured: true,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "chromium",
        title: "Chromium",
        summary: "Open-source web browser built for speed and web apps",
        category: Category::Internet,
        featured: false,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "vivaldi",
        title: "Vivaldi",
        summary: "Power-user web browser with tab stacks, workspaces, and built-in mail",
        category: Category::Internet,
        featured: false,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "torbrowser-launcher",
        title: "Tor Browser",
        summary: "Anonymous web browsing routed over the encrypted Tor network",
        category: Category::Internet,
        featured: false,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "thunderbird",
        title: "Thunderbird",
        summary: "Full-featured desktop email, calendar, and RSS client",
        category: Category::Internet,
        featured: false,
        icon: "mail-unread-symbolic",
    },
    CuratedApp {
        package: "discord",
        title: "Discord",
        summary: "Voice, video, and text communication for communities",
        category: Category::Internet,
        featured: true,
        icon: "web-browser-symbolic",
    },
    CuratedApp {
        package: "signal-desktop",
        title: "Signal",
        summary: "Private end-to-end encrypted messaging and calls",
        category: Category::Internet,
        featured: false,
        icon: "dialog-password-symbolic",
    },
    CuratedApp {
        package: "telegram-desktop",
        title: "Telegram",
        summary: "Fast cloud-synced messaging, channels, and voice calls",
        category: Category::Internet,
        featured: false,
        icon: "mail-unread-symbolic",
    },
    CuratedApp {
        package: "element-desktop",
        title: "Element",
        summary: "End-to-end encrypted Matrix collaboration and team chat client",
        category: Category::Internet,
        featured: false,
        icon: "mail-unread-symbolic",
    },
    // Productivity
    CuratedApp {
        package: "ost-bin",
        title: "OST",
        summary: "Native Linux desktop client for Microsoft Teams: chat, channels, calls, meetings, and calendar",
        category: Category::Productivity,
        featured: true,
        icon: "io.github.RandyNorthrup.ost",
    },
    CuratedApp {
        package: "libreoffice-fresh",
        title: "LibreOffice",
        summary: "Complete office suite: Writer, Calc, Impress, and Draw",
        category: Category::Productivity,
        featured: true,
        icon: "document-edit-symbolic",
    },
    CuratedApp {
        package: "obsidian",
        title: "Obsidian",
        summary: "Local-first Markdown knowledge base and note graph",
        category: Category::Productivity,
        featured: true,
        icon: "accessories-text-editor-symbolic",
    },
    CuratedApp {
        package: "nextcloud-client",
        title: "Nextcloud Desktop",
        summary: "Private cloud file sync client for self-hosted Nextcloud servers",
        category: Category::Productivity,
        featured: false,
        icon: "folder-remote-symbolic",
    },
    CuratedApp {
        package: "xournalpp",
        title: "Xournal++",
        summary: "Handwriting, stylus note-taking, and PDF annotation studio",
        category: Category::Productivity,
        featured: false,
        icon: "document-edit-symbolic",
    },
    CuratedApp {
        package: "calibre",
        title: "Calibre",
        summary: "E-book library manager, reader, and format converter",
        category: Category::Productivity,
        featured: false,
        icon: "accessories-text-editor-symbolic",
    },
    CuratedApp {
        package: "foliate",
        title: "Foliate",
        summary: "Clean GTK e-book reader for EPUB, Mobipocket, and Kindle",
        category: Category::Productivity,
        featured: false,
        icon: "accessories-text-editor-symbolic",
    },
    CuratedApp {
        package: "syncthing",
        title: "Syncthing",
        summary: "Continuous peer-to-peer encrypted folder synchronization",
        category: Category::Productivity,
        featured: false,
        icon: "folder-remote-symbolic",
    },
    // Media & Audio
    CuratedApp {
        package: "vlc",
        title: "VLC Media Player",
        summary: "Universal video and audio player for every codec and stream",
        category: Category::Media,
        featured: true,
        icon: "camera-video-symbolic",
    },
    CuratedApp {
        package: "mpv",
        title: "mpv",
        summary: "Lightweight hardware-accelerated video player",
        category: Category::Media,
        featured: false,
        icon: "camera-video-symbolic",
    },
    CuratedApp {
        package: "spotify-launcher",
        title: "Spotify",
        summary: "Music, podcasts, and curated playlists streaming desktop client",
        category: Category::Media,
        featured: true,
        icon: "audio-x-generic-symbolic",
    },
    CuratedApp {
        package: "strawberry",
        title: "Strawberry",
        summary: "Audiophile local music player and library organizer with Hi-Res playback",
        category: Category::Media,
        featured: false,
        icon: "audio-x-generic-symbolic",
    },
    CuratedApp {
        package: "obs-studio",
        title: "OBS Studio",
        summary: "Screen recording, compositing, and live broadcasting studio",
        category: Category::Media,
        featured: true,
        icon: "camera-video-symbolic",
    },
    CuratedApp {
        package: "audacity",
        title: "Audacity",
        summary: "Multi-track audio recorder, editor, and effects workbench",
        category: Category::Media,
        featured: false,
        icon: "audio-x-generic-symbolic",
    },
    CuratedApp {
        package: "ardour",
        title: "Ardour",
        summary: "Professional digital audio workstation for recording, mixing, and mastering",
        category: Category::Media,
        featured: false,
        icon: "audio-x-generic-symbolic",
    },
    CuratedApp {
        package: "lmms",
        title: "LMMS",
        summary: "Cross-platform beatmaking, synthesis, and electronic music studio",
        category: Category::Media,
        featured: false,
        icon: "audio-x-generic-symbolic",
    },
    CuratedApp {
        package: "kdenlive",
        title: "Kdenlive",
        summary: "Non-linear multi-track video editor with effects and titles",
        category: Category::Media,
        featured: false,
        icon: "camera-video-symbolic",
    },
    CuratedApp {
        package: "shotcut",
        title: "Shotcut",
        summary: "Cross-platform timeline video editor with hardware encoding",
        category: Category::Media,
        featured: false,
        icon: "camera-video-symbolic",
    },
    CuratedApp {
        package: "handbrake",
        title: "HandBrake",
        summary: "Fast open-source video transcoder with device presets",
        category: Category::Media,
        featured: false,
        icon: "camera-video-symbolic",
    },
    // Graphics & Design
    CuratedApp {
        package: "gimp",
        title: "GIMP",
        summary: "Professional raster image editor and photo retouching suite",
        category: Category::Graphics,
        featured: true,
        icon: "applications-graphics-symbolic",
    },
    CuratedApp {
        package: "inkscape",
        title: "Inkscape",
        summary: "Precision SVG vector illustration and UI design editor",
        category: Category::Graphics,
        featured: false,
        icon: "applications-graphics-symbolic",
    },
    CuratedApp {
        package: "blender",
        title: "Blender",
        summary: "3D modeling, sculpting, animation, VFX, and rendering suite",
        category: Category::Graphics,
        featured: true,
        icon: "applications-graphics-symbolic",
    },
    CuratedApp {
        package: "krita",
        title: "Krita",
        summary: "Digital painting studio with brush engines and animation",
        category: Category::Graphics,
        featured: false,
        icon: "applications-graphics-symbolic",
    },
    CuratedApp {
        package: "darktable",
        title: "darktable",
        summary: "Non-destructive RAW photography workflow and virtual lighttable",
        category: Category::Graphics,
        featured: false,
        icon: "applications-graphics-symbolic",
    },
    CuratedApp {
        package: "rawtherapee",
        title: "RawTherapee",
        summary: "High-precision RAW photo developer with advanced color science",
        category: Category::Graphics,
        featured: false,
        icon: "applications-graphics-symbolic",
    },
    // Development
    CuratedApp {
        package: "code",
        title: "Code - OSS",
        summary: "Extensible open-source code editor with integrated terminal",
        category: Category::Development,
        featured: true,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "zed",
        title: "Zed",
        summary: "GPU-accelerated Rust code editor built for high performance",
        category: Category::Development,
        featured: true,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "vim",
        title: "Vim",
        summary: "Classic ubiquitous modal text editor for terminal power users",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "neovim",
        title: "Neovim",
        summary: "Hyperextensible modal text editor with Lua and LSP support",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "helix",
        title: "Helix",
        summary: "Post-modern modal editor with built-in tree-sitter and LSP",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "godot",
        title: "Godot Engine",
        summary: "Open-source 2D and 3D game engine with Vulkan renderer",
        category: Category::Development,
        featured: true,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "ghostty",
        title: "Ghostty",
        summary: "GPU-accelerated native terminal emulator built for speed",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "kitty",
        title: "Kitty",
        summary: "Fast GPU-rendered Wayland terminal emulator with tabs",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "github-cli",
        title: "GitHub CLI",
        summary: "Manage pull requests, issues, releases, and Actions from your terminal",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "docker",
        title: "Docker",
        summary: "Container runtime and CLI for building and running cloud-native workloads",
        category: Category::Development,
        featured: false,
        icon: "utilities-terminal-symbolic",
    },
    CuratedApp {
        package: "openai-codex",
        title: "OpenAI Codex CLI",
        summary: "Terminal coding agent from OpenAI for editing, testing, and shipping code",
        category: Category::Development,
        featured: true,
        icon: "utilities-terminal-symbolic",
    },
    // Gaming
    CuratedApp {
        package: "steam",
        title: "Steam",
        summary: "PC gaming platform with thousands of native and Windows games",
        category: Category::Gaming,
        featured: true,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "prismlauncher",
        title: "Prism Launcher",
        summary: "Custom Minecraft launcher with modpack, instance, and account management",
        category: Category::Gaming,
        featured: true,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "mangohud",
        title: "MangoHud",
        summary: "Vulkan and OpenGL performance HUD for FPS, frame times, and temps",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "goverlay",
        title: "GOverlay",
        summary: "Visual configuration tool for MangoHud and vkBasalt game overlays",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "retroarch",
        title: "RetroArch",
        summary: "Unified libretro frontend for classic consoles, shaders, and netplay",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "dolphin-emu",
        title: "Dolphin Emulator",
        summary: "High-definition GameCube and Wii emulator with Vulkan graphics",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "ppsspp",
        title: "PPSSPP",
        summary: "Fast PlayStation Portable emulator with upscaled Vulkan rendering",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    CuratedApp {
        package: "mgba-qt",
        title: "mGBA",
        summary: "Accurate Game Boy Advance, Game Boy, and GBC emulator",
        category: Category::Gaming,
        featured: false,
        icon: "applications-games-symbolic",
    },
    // Utilities
    CuratedApp {
        package: "bitwarden",
        title: "Bitwarden",
        summary: "Open-source cross-platform password and passkey manager",
        category: Category::Utilities,
        featured: true,
        icon: "dialog-password-symbolic",
    },
    CuratedApp {
        package: "keepassxc",
        title: "KeePassXC",
        summary: "Offline encrypted password database with auto-type",
        category: Category::Utilities,
        featured: false,
        icon: "dialog-password-symbolic",
    },
    CuratedApp {
        package: "tailscale",
        title: "Tailscale",
        summary: "Zero-config WireGuard mesh VPN for secure private networking",
        category: Category::Utilities,
        featured: true,
        icon: "network-vpn-symbolic",
    },
    CuratedApp {
        package: "proton-vpn-gtk-app",
        title: "Proton VPN",
        summary: "High-speed Swiss privacy VPN with Secure Core and kill switch",
        category: Category::Utilities,
        featured: false,
        icon: "network-vpn-symbolic",
    },
    CuratedApp {
        package: "qbittorrent",
        title: "qBittorrent",
        summary: "Fast, ad-free open-source BitTorrent client with search and RSS",
        category: Category::Utilities,
        featured: false,
        icon: "folder-download-symbolic",
    },
    CuratedApp {
        package: "remmina",
        title: "Remmina",
        summary: "Remote desktop client for RDP, VNC, SPICE, and SSH connections",
        category: Category::Utilities,
        featured: false,
        icon: "preferences-desktop-remote-desktop-symbolic",
    },
    CuratedApp {
        package: "virt-manager",
        title: "Virtual Machine Manager",
        summary: "Desktop GUI for managing QEMU/KVM virtual machines with SPICE",
        category: Category::Utilities,
        featured: false,
        icon: "computer-symbolic",
    },
    CuratedApp {
        package: "wireshark-qt",
        title: "Wireshark",
        summary: "Industry-standard network protocol analyzer and packet inspector",
        category: Category::Utilities,
        featured: false,
        icon: "network-wired-symbolic",
    },
    CuratedApp {
        package: "gparted",
        title: "GParted",
        summary: "Graphical disk partition manager and filesystem editor",
        category: Category::Utilities,
        featured: false,
        icon: "applications-utilities-symbolic",
    },
    CuratedApp {
        package: "btop",
        title: "btop++",
        summary: "Interactive terminal resource monitor for CPU, GPU, and disks",
        category: Category::Utilities,
        featured: false,
        icon: "applications-system-symbolic",
    },
];

/// Summary item displayed as a card in App Store browse/search/installed views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Arch package name or Flatpak application ID.
    pub package: String,
    /// Human-friendly display title.
    pub title: String,
    /// Short description shown on the card.
    pub summary: String,
    /// Repository name (`extra`, `core`, `multilib`, `local`, `flatpak`).
    pub repo: String,
    /// Version string.
    pub version: String,
    /// Where the package comes from.
    pub source: PackageSource,
    /// Whether this package is currently installed.
    pub installed: bool,
    /// Whether removing this package is blocked (`PROTECTED`).
    pub system: bool,
    /// Icon name (themed symbolic or desktop icon).
    pub icon: String,
}

/// Full metadata shown on the App Store detail sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageDetail {
    /// Underlying card entry.
    pub entry: AppEntry,
    /// Download size (e.g. `"68.40 MiB"`), when available.
    pub download_size: String,
    /// Installed size (e.g. `"241.15 MiB"`), when available.
    pub installed_size: String,
    /// Upstream project URL.
    pub url: String,
    /// Licenses string.
    pub licenses: String,
    /// Direct runtime dependencies.
    pub depends_on: Vec<String>,
    /// Launchable `.desktop` file ID if installed and found.
    pub desktop_id: Option<String>,
}

/// A pending package update shown in the `Updates` view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpdate {
    /// Package name.
    pub package: String,
    /// Currently installed version.
    pub old_version: String,
    /// Available repository version.
    pub new_version: String,
}

/// Validate an Arch package name (matching `neodesk-helper`'s strict validation rules).
#[must_use]
pub fn valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PACKAGE_LEN
        && !name.starts_with('-')
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-'))
}

/// Validate a reverse-DNS Flathub / Flatpak application ID (e.g. `com.brave.Browser`).
#[must_use]
pub fn valid_flatpak_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && app_id.len() <= MAX_PACKAGE_LEN
        && !app_id.starts_with('-')
        && !app_id.starts_with('.')
        && !app_id.ends_with('.')
        && app_id.contains('.')
        && !app_id.contains("..")
        && app_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Parse `flatpak search --columns=application,name,version,description` output into [`AppEntry`] records.
#[must_use]
pub fn parse_flatpak_search(output: &str, installed_flatpaks: &HashMap<String, String>) -> Vec<AppEntry> {
    let curated_by_id: HashMap<&str, &FlathubApp> = FLATHUB_APPS.iter().map(|c| (c.app_id, c)).collect();
    let mut entries = Vec::new();
    for line in output.lines().filter(|l| !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(&app_id) = cols.first().filter(|id| valid_flatpak_id(id.trim())) else {
            continue;
        };
        let app_id = app_id.trim();
        let curated = curated_by_id.get(app_id).copied();
        let title = cols
            .get(1)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| curated.map(|c| c.title))
            .unwrap_or(app_id);
        let version = cols
            .get(2)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| installed_flatpaks.get(app_id).map(String::as_str))
            .unwrap_or("");
        let summary = cols
            .get(3)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| curated.map(|c| c.summary))
            .unwrap_or("Verified Flathub application");
        let icon = curated.map_or("package-x-generic-symbolic", |c| c.icon);
        entries.push(AppEntry {
            package: app_id.to_owned(),
            title: title.to_owned(),
            summary: summary.to_owned(),
            repo: "flathub".to_owned(),
            version: version.to_owned(),
            source: PackageSource::Flatpak,
            installed: installed_flatpaks.contains_key(app_id),
            system: false,
            icon: icon.to_owned(),
        });
    }
    entries
}

/// Parse `pacman -Ss` two-line output blocks into [`AppEntry`] records.
#[must_use]
pub fn parse_pacman_search(output: &str, installed_set: &HashSet<String>) -> Vec<AppEntry> {
    let curated_by_pkg: HashMap<&str, &CuratedApp> = CURATED_APPS.iter().map(|c| (c.package, c)).collect();
    let lines: Vec<&str> = output.lines().collect();
    let mut entries = Vec::new();
    let mut idx = 0;
    while idx < lines.len() {
        let header = lines[idx];
        if header.starts_with(' ') || header.starts_with('\t') || header.is_empty() {
            idx += 1;
            continue;
        }
        let desc = lines.get(idx + 1).map_or("", |l| l.trim());
        if let Some((repo_pkg, rest)) = header.split_once(' ')
            && let Some((repo, pkg)) = repo_pkg.split_once('/')
        {
            let mut parts = rest.split_whitespace();
            let version = parts.next().unwrap_or("").to_owned();
            let installed = installed_set.contains(pkg) || rest.contains("[installed");
            let curated = curated_by_pkg.get(pkg).copied();
            let title = curated.map_or_else(|| friendly_title(pkg), |c| c.title.to_owned());
            let summary = if desc.is_empty() {
                curated.map_or_else(String::new, |c| c.summary.to_owned())
            } else {
                desc.to_owned()
            };
            let icon = curated.map_or("package-x-generic-symbolic", |c| c.icon).to_owned();
            entries.push(AppEntry {
                package: pkg.to_owned(),
                title,
                summary,
                repo: repo.to_owned(),
                version,
                source: PackageSource::ArchRepo,
                installed,
                system: is_protected_package(pkg),
                icon,
            });
            idx += 2;
            continue;
        }
        idx += 1;
    }
    entries
}

/// Parse `pacman -Si` or `pacman -Qi` key/value text into a map of field name -> value.
#[must_use]
pub fn parse_pacman_info(output: &str) -> BTreeMap<String, String> {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut last_key: Option<String> = None;
    for line in output.lines() {
        if line.trim().is_empty() {
            if !fields.is_empty() {
                break;
            }
            continue;
        }
        if line.starts_with("  ") {
            if let Some(key) = &last_key
                && let Some(val) = fields.get_mut(key)
            {
                val.push(' ');
                val.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_owned();
            fields.insert(key.clone(), v.trim().to_owned());
            last_key = Some(key);
        }
    }
    fields
}

/// Parse `checkupdates` or `pacman -Qu` output (`pkg old -> new`).
#[must_use]
pub fn parse_updates(output: &str) -> Vec<PendingUpdate> {
    output
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                [pkg, old_v, "->", new_v, ..] => Some(PendingUpdate {
                    package: (*pkg).to_owned(),
                    old_version: (*old_v).to_owned(),
                    new_version: (*new_v).to_owned(),
                }),
                _ => None,
            }
        })
        .collect()
}

/// Convert a package slug into a clean title when no curated title exists.
#[must_use]
pub fn friendly_title(package: &str) -> String {
    package
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn run_query(command: &[&str]) -> Result<String, String> {
    let argv: Vec<String> = command.iter().map(|s| (*s).to_owned()).collect();
    process::run(&argv, QUERY_TIMEOUT).map(|out| out.stdout).map_err(|err| err.python_message(&argv, QUERY_TIMEOUT))
}

/// Snapshot of installed packages and available repo packages for fast local filtering.
#[derive(Debug, Clone, Default)]
pub struct RepoIndex {
    /// Installed Arch package name -> version.
    pub installed: HashMap<String, String>,
    /// Foreign (AUR / local) installed Arch package names.
    pub foreign: HashSet<String>,
    /// Available Arch repository package name -> repository name (`core`/`extra`/`multilib`/`neodesk`).
    pub available: HashMap<String, String>,
    /// Installed Flatpak application ID -> version.
    pub flatpak_installed: HashMap<String, String>,
    /// True when `/usr/bin/flatpak` is installed on the host.
    pub has_flatpak: bool,
}

impl RepoIndex {
    /// Load current installed and repository package indices via `pacman` and `flatpak`.
    #[must_use]
    pub fn load() -> Self {
        let mut index = Self { has_flatpak: Path::new(FLATPAK).exists(), ..Self::default() };
        if let Ok(out) = run_query(&[PACMAN, "-Q"]) {
            for line in out.lines() {
                if let Some((pkg, ver)) = line.split_once(' ') {
                    index.installed.insert(pkg.trim().to_owned(), ver.trim().to_owned());
                }
            }
        }
        if let Ok(out) = run_query(&[PACMAN, "-Qqm"]) {
            for line in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                index.foreign.insert(line.to_owned());
            }
        }
        if let Ok(out) = run_query(&[PACMAN, "-Sl"]) {
            for line in out.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(repo), Some(pkg)) = (parts.next(), parts.next()) {
                    index.available.entry(pkg.to_owned()).or_insert_with(|| repo.to_owned());
                }
            }
        }
        if index.has_flatpak
            && let Ok(out) = run_query(&[FLATPAK, "list", "--app", "--columns=application,version"])
        {
            for line in out.lines().filter(|l| !l.trim().is_empty()) {
                let cols: Vec<&str> = line.split('\t').collect();
                if let Some(&app_id) = cols.first().filter(|id| !id.trim().is_empty()) {
                    let version = cols.get(1).map_or("", |s| s.trim());
                    index.flatpak_installed.insert(app_id.trim().to_owned(), version.to_owned());
                }
            }
        }
        index
    }

    /// Build the curated apps list for `category`, merging Arch repos, Flathub, and Official Vendor Direct apps.
    #[must_use]
    pub fn curated_for(&self, category: Category) -> Vec<AppEntry> {
        if category == Category::MicrosoftStore {
            return msstore::featured_entries();
        }
        if category == Category::GooglePlay {
            return msstore::list_installed_play_apps();
        }
        let mut entries: Vec<AppEntry> = CURATED_APPS
            .iter()
            .filter(|app| match category {
                Category::Featured => app.featured,
                other => app.category == other,
            })
            .filter(|app| {
                self.available.is_empty()
                    || self.available.contains_key(app.package)
                    || self.installed.contains_key(app.package)
            })
            .map(|app| {
                let installed = self.installed.contains_key(app.package);
                let version = self.installed.get(app.package).cloned().unwrap_or_default();
                let repo = self.available.get(app.package).cloned().unwrap_or_else(|| "extra".to_owned());
                let source = if self.foreign.contains(app.package) && !self.available.contains_key(app.package) {
                    PackageSource::ArchForeign
                } else {
                    PackageSource::ArchRepo
                };
                AppEntry {
                    package: app.package.to_owned(),
                    title: app.title.to_owned(),
                    summary: app.summary.to_owned(),
                    repo,
                    version,
                    source,
                    installed,
                    system: is_protected_package(app.package),
                    icon: app.icon.to_owned(),
                }
            })
            .collect();

        // Official direct-from-vendor developer tools (Claude Code, Antigravity CLI, Cursor, VS Code).
        for app in vendor::VENDOR_APPS.iter().filter(|app| match category {
            Category::Featured => app.featured,
            other => app.category == other,
        }) {
            entries.push(AppEntry {
                package: app.id.to_owned(),
                title: app.title.to_owned(),
                summary: app.summary.to_owned(),
                repo: "official".to_owned(),
                version: "latest".to_owned(),
                source: PackageSource::VendorDirect,
                installed: vendor::is_installed(app),
                system: false,
                icon: app.icon.to_owned(),
            });
        }

        // Verified Flathub desktop apps (shown when flatpak is installed or in offline test snapshots).
        if self.has_flatpak || self.available.is_empty() {
            for app in FLATHUB_APPS.iter().filter(|app| match category {
                Category::Featured => app.featured,
                other => app.category == other,
            }) {
                let installed = self.flatpak_installed.contains_key(app.app_id);
                let version = self.flatpak_installed.get(app.app_id).cloned().unwrap_or_default();
                entries.push(AppEntry {
                    package: app.app_id.to_owned(),
                    title: app.title.to_owned(),
                    summary: app.summary.to_owned(),
                    repo: "flathub".to_owned(),
                    version,
                    source: PackageSource::Flatpak,
                    installed,
                    system: false,
                    icon: app.icon.to_owned(),
                });
            }
        }

        // Built-in 1-click PC game storefronts (all launchers live in App Store → Gaming; no Games Hub duplication).
        if category == Category::Gaming {
            let dirs = neodesk_core::paths::resolve().ok();
            for script in neodesk_compat_core::installer_script::builtin_storefront_scripts() {
                let installed = dirs.as_ref().is_some_and(|d| {
                    neodesk_compat_core::prefix::load_manifest(&neodesk_compat_core::prefix::prefix_dir(
                        d,
                        &script.game_slug,
                    ))
                    .is_ok()
                });
                entries.push(AppEntry {
                    package: script.game_slug,
                    title: script.name,
                    summary: script.description,
                    repo: "neodesk-games".to_owned(),
                    version: script.version,
                    source: PackageSource::CompatStorefront,
                    installed,
                    system: false,
                    icon: "applications-games-symbolic".to_owned(),
                });
            }
        }

        entries
    }

    /// Explicitly installed user packages (`pacman -Qe`), installed Flatpaks, Official Vendor apps,
    /// Microsoft Store apps, and Google Play apps.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn list_installed(&self) -> Vec<AppEntry> {
        let curated_by_pkg: HashMap<&str, &CuratedApp> = CURATED_APPS.iter().map(|c| (c.package, c)).collect();
        let flathub_by_id: HashMap<&str, &FlathubApp> = FLATHUB_APPS.iter().map(|c| (c.app_id, c)).collect();
        let mut entries = Vec::new();
        if let Ok(out) = run_query(&[PACMAN, "-Qe"]) {
            for line in out.lines() {
                let Some((pkg, ver)) = line.split_once(' ') else { continue };
                let pkg = pkg.trim();
                if is_protected_package(pkg) {
                    continue;
                }
                let curated = curated_by_pkg.get(pkg).copied();
                let is_foreign = self.foreign.contains(pkg);
                let repo = self
                    .available
                    .get(pkg)
                    .cloned()
                    .unwrap_or_else(|| if is_foreign { "local".to_owned() } else { "extra".to_owned() });
                entries.push(AppEntry {
                    package: pkg.to_owned(),
                    title: curated.map_or_else(|| friendly_title(pkg), |c| c.title.to_owned()),
                    summary: curated.map_or_else(|| format!("Installed package ({repo})"), |c| c.summary.to_owned()),
                    repo,
                    version: ver.trim().to_owned(),
                    source: if is_foreign { PackageSource::ArchForeign } else { PackageSource::ArchRepo },
                    installed: true,
                    system: false,
                    icon: curated.map_or("package-x-generic-symbolic", |c| c.icon).to_owned(),
                });
            }
        }
        // Include installed Official Vendor Direct apps (Claude Code, Antigravity CLI, Cursor, VS Code).
        for app in vendor::VENDOR_APPS {
            if vendor::is_installed(app) {
                entries.push(AppEntry {
                    package: app.id.to_owned(),
                    title: app.title.to_owned(),
                    summary: app.summary.to_owned(),
                    repo: "official".to_owned(),
                    version: "latest".to_owned(),
                    source: PackageSource::VendorDirect,
                    installed: true,
                    system: false,
                    icon: app.icon.to_owned(),
                });
            }
        }
        // Include Flatpak apps when flatpak is installed.
        if let Ok(out) = run_query(&[FLATPAK, "list", "--app", "--columns=application,name,version,description"]) {
            for line in out.lines().filter(|l| !l.trim().is_empty()) {
                let cols: Vec<&str> = line.split('\t').collect();
                if let Some(&app_id) = cols.first().filter(|id| !id.is_empty()) {
                    let curated = flathub_by_id.get(app_id).copied();
                    let title = cols.get(1).copied().filter(|s| !s.is_empty()).unwrap_or(app_id);
                    let version = cols.get(2).copied().unwrap_or("");
                    let summary = cols.get(3).copied().unwrap_or("Flatpak application");
                    entries.push(AppEntry {
                        package: app_id.to_owned(),
                        title: title.to_owned(),
                        summary: summary.to_owned(),
                        repo: "flathub".to_owned(),
                        version: version.to_owned(),
                        source: PackageSource::Flatpak,
                        installed: true,
                        system: false,
                        icon: curated.map_or("package-x-generic-symbolic", |c| c.icon).to_owned(),
                    });
                }
            }
        }
        // Include installed 1-click PC Storefronts managed via neodesk-compat.
        if let Ok(dirs) = neodesk_core::paths::resolve() {
            for script in neodesk_compat_core::installer_script::builtin_storefront_scripts() {
                if neodesk_compat_core::prefix::load_manifest(&neodesk_compat_core::prefix::prefix_dir(
                    &dirs,
                    &script.game_slug,
                ))
                .is_ok()
                {
                    entries.push(AppEntry {
                        package: script.game_slug,
                        title: script.name,
                        summary: script.description,
                        repo: "neodesk-games".to_owned(),
                        version: script.version,
                        source: PackageSource::CompatStorefront,
                        installed: true,
                        system: false,
                        icon: "applications-games-symbolic".to_owned(),
                    });
                }
            }
        }
        // Include installed Microsoft Store, Android, and macOS desktop apps.
        entries.extend(msstore::list_installed_msstore());
        entries.extend(msstore::list_installed_play_apps());
        entries.extend(msstore::list_installed_mac_apps());
        // Curated desktop apps and official vendor tools first, then alphabetical.
        entries.sort_by_key(|e| {
            (
                !curated_by_pkg.contains_key(e.package.as_str())
                    && !flathub_by_id.contains_key(e.package.as_str())
                    && e.source != PackageSource::VendorDirect
                    && e.source != PackageSource::CompatStorefront
                    && e.source != PackageSource::MicrosoftStore
                    && e.source != PackageSource::AndroidPlay
                    && e.source != PackageSource::MacApp,
                e.title.to_lowercase(),
            )
        });
        entries
    }
}

/// Live search across Arch repositories (`pacman -Ss`), Flathub (`flatpak search`), and Official Vendor Direct apps.
#[must_use]
pub fn search_packages(query: &str, index: &RepoIndex) -> Vec<AppEntry> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return index.curated_for(Category::Featured);
    }
    let installed_set: HashSet<String> = index.installed.keys().cloned().collect();
    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    let mut argv = vec![PACMAN.to_owned(), "-Ss".to_owned(), "--".to_owned()];
    argv.extend(terms.iter().map(|t| (*t).to_owned()));
    let mut results =
        process::run(&argv, QUERY_TIMEOUT).map_or_default(|out| parse_pacman_search(&out.stdout, &installed_set));

    let needle = trimmed.to_lowercase();
    let mut seen_pkgs: HashSet<String> = results.iter().map(|e| e.package.clone()).collect();

    // Include matching Official Vendor Direct apps (Claude Code, Antigravity CLI, Cursor, VS Code).
    for app in vendor::VENDOR_APPS {
        let hay = format!("{} {} {} {}", app.id, app.title, app.summary, app.bin_name).to_lowercase();
        if hay.contains(&needle) && seen_pkgs.insert(app.id.to_owned()) {
            results.push(AppEntry {
                package: app.id.to_owned(),
                title: app.title.to_owned(),
                summary: app.summary.to_owned(),
                repo: "official".to_owned(),
                version: "latest".to_owned(),
                source: PackageSource::VendorDirect,
                installed: vendor::is_installed(app),
                system: false,
                icon: app.icon.to_owned(),
            });
        }
    }

    // Include matching Flathub apps via `flatpak search` (only when `flatpak` is installed).
    if index.has_flatpak {
        let fp_argv =
            [FLATPAK, "search", "--columns=application,name,version,description", "--", trimmed].map(str::to_owned);
        if let Ok(out) = process::run(&fp_argv, QUERY_TIMEOUT) {
            for entry in parse_flatpak_search(&out.stdout, &index.flatpak_installed) {
                if seen_pkgs.insert(entry.package.clone()) {
                    results.push(entry);
                }
            }
        }
        for app in FLATHUB_APPS {
            let hay = format!("{} {} {}", app.app_id, app.title, app.summary).to_lowercase();
            if hay.contains(&needle) && seen_pkgs.insert(app.app_id.to_owned()) {
                results.push(AppEntry {
                    package: app.app_id.to_owned(),
                    title: app.title.to_owned(),
                    summary: app.summary.to_owned(),
                    repo: "flathub".to_owned(),
                    version: index.flatpak_installed.get(app.app_id).cloned().unwrap_or_default(),
                    source: PackageSource::Flatpak,
                    installed: index.flatpak_installed.contains_key(app.app_id),
                    system: false,
                    icon: app.icon.to_owned(),
                });
            }
        }
    }

    // Include matching 1-click PC Storefronts (Battle.net, Epic, EA, Ubisoft, GOG, Rockstar, Amazon, Star Citizen, HoYoPlay, Wargaming, itch.io).
    let compat_dirs = neodesk_core::paths::resolve().ok();
    for script in neodesk_compat_core::installer_script::builtin_storefront_scripts() {
        let hay = format!("{} {} {}", script.game_slug, script.name, script.description).to_lowercase();
        if hay.contains(&needle) && seen_pkgs.insert(script.game_slug.clone()) {
            let installed = compat_dirs.as_ref().is_some_and(|d| {
                neodesk_compat_core::prefix::load_manifest(&neodesk_compat_core::prefix::prefix_dir(
                    d,
                    &script.game_slug,
                ))
                .is_ok()
            });
            results.push(AppEntry {
                package: script.game_slug,
                title: script.name,
                summary: script.description,
                repo: "neodesk-games".to_owned(),
                version: script.version,
                source: PackageSource::CompatStorefront,
                installed,
                system: false,
                icon: "applications-games-symbolic".to_owned(),
            });
        }
    }

    let curated_set: HashSet<&str> = CURATED_APPS
        .iter()
        .map(|c| c.package)
        .chain(FLATHUB_APPS.iter().map(|c| c.app_id))
        .chain(vendor::VENDOR_APPS.iter().map(|c| c.id))
        .collect();
    // Prioritize exact package/title match, then prefix match, then curated apps, then alphabetical.
    results.sort_by_key(|e| {
        let pkg_lower = e.package.to_lowercase();
        let title_lower = e.title.to_lowercase();
        let exact = pkg_lower == needle || title_lower == needle;
        let prefix = pkg_lower.starts_with(&needle) || title_lower.starts_with(&needle);
        let curated = curated_set.contains(e.package.as_str());
        (!exact, !prefix, !curated, !e.installed, pkg_lower)
    });
    results.truncate(MAX_SEARCH_RESULTS);
    results
}

/// Inspect full package metadata (`pacman -Si`/`-Qi`, Flathub, or Official Vendor) and find a launchable `.desktop` ID.
#[must_use]
pub fn load_detail(entry: &AppEntry) -> PackageDetail {
    let mut detail = PackageDetail {
        entry: entry.clone(),
        download_size: String::new(),
        installed_size: String::new(),
        url: String::new(),
        licenses: String::new(),
        depends_on: Vec::new(),
        desktop_id: None,
    };
    if entry.source == PackageSource::MicrosoftStore {
        detail.url = format!("https://apps.microsoft.com/detail/{}", entry.package);
        "Official Microsoft Store Package (Isolated Native Runtime)".clone_into(&mut detail.licenses);
        if entry.installed {
            detail.desktop_id = Some(msstore::msstore_desktop_id(&entry.package));
        }
        return detail;
    }
    if entry.source == PackageSource::AndroidPlay {
        detail.url = format!("https://play.google.com/store/apps/details?id={}", entry.package);
        "Google Play / Native Mobile App".clone_into(&mut detail.licenses);
        if entry.installed {
            detail.desktop_id = Some(format!("neodesk-android-{}.desktop", entry.package));
        }
        return detail;
    }
    if entry.source == PackageSource::MacApp {
        "Installed Desktop Application".clone_into(&mut detail.licenses);
        if entry.installed {
            detail.desktop_id = Some(neodesk_compat_core::macos::desktop_entry_filename(&entry.package));
        }
        return detail;
    }
    if entry.source == PackageSource::CompatStorefront {
        if let Some(launcher) =
            neodesk_compat_core::recipes::GAME_LAUNCHERS.iter().find(|l| l.id == entry.package.as_str())
        {
            launcher.official_url.clone_into(&mut detail.url);
        }
        "Official Publisher Client (Isolated)".clone_into(&mut detail.licenses);
        if entry.installed {
            detail.desktop_id = Some(format!("neodesk-win-{}.desktop", entry.package));
        }
        return detail;
    }
    if entry.source == PackageSource::VendorDirect {
        if let Some(app) = vendor::find_vendor_app(&entry.package) {
            app.url.clone_into(&mut detail.url);
            app.license.clone_into(&mut detail.licenses);
            if entry.installed {
                detail.desktop_id = app.desktop_id.map(str::to_owned);
            }
        }
        return detail;
    }
    if entry.source == PackageSource::Flatpak {
        detail.url = format!("https://flathub.org/apps/{}", entry.package);
        "Flathub Sandboxed".clone_into(&mut detail.licenses);
        if entry.installed {
            detail.desktop_id = Some(format!("{}.desktop", entry.package));
        }
        return detail;
    }
    let info_out = if entry.installed {
        run_query(&[PACMAN, "-Qi", "--", &entry.package]).or_else(|_| run_query(&[PACMAN, "-Si", "--", &entry.package]))
    } else {
        run_query(&[PACMAN, "-Si", "--", &entry.package])
    };
    if let Ok(text) = info_out {
        let fields = parse_pacman_info(&text);
        if let Some(v) = fields.get("Version").filter(|s| !s.is_empty()) {
            detail.entry.version.clone_from(v);
        }
        if let Some(d) = fields.get("Description").filter(|s| !s.is_empty()) {
            detail.entry.summary.clone_from(d);
        }
        if let Some(r) = fields.get("Repository").filter(|s| !s.is_empty()) {
            detail.entry.repo.clone_from(r);
        }
        detail.download_size = fields.get("Download Size").cloned().unwrap_or_default();
        detail.installed_size = fields.get("Installed Size").cloned().unwrap_or_default();
        detail.url = fields.get("URL").cloned().unwrap_or_default();
        detail.licenses = fields.get("Licenses").cloned().unwrap_or_default();
        if let Some(deps) = fields.get("Depends On")
            && deps != "None"
        {
            detail.depends_on = deps.split_whitespace().map(str::to_owned).collect();
        }
    }
    if entry.installed {
        detail.desktop_id = find_desktop_id(&entry.package);
    }
    detail
}

/// Find the first `.desktop` file owned by `package` under `/usr/share/applications/`.
#[must_use]
pub fn find_desktop_id(package: &str) -> Option<String> {
    if !valid_package_name(package) {
        return None;
    }
    let out = run_query(&[PACMAN, "-Qlq", "--", package]).ok()?;
    out.lines()
        .find(|line| line.starts_with("/usr/share/applications/") && line.ends_with(".desktop"))
        .and_then(|path| path.rsplit('/').next())
        .map(str::to_owned)
}

/// Check pending Arch Linux, `[neodesk]`, and Flatpak updates without requiring root.
#[must_use]
pub fn check_updates() -> Vec<PendingUpdate> {
    let mut updates = Vec::new();
    if let Ok(out) = Command::new(CHECKUPDATES).output() {
        if out.status.success() {
            updates.extend(parse_updates(&String::from_utf8_lossy(&out.stdout)));
        } else if out.status.code() != Some(2)
            && let Ok(pout) = Command::new(PACMAN).arg("-Qu").output()
            && pout.status.success()
        {
            updates.extend(parse_updates(&String::from_utf8_lossy(&pout.stdout)));
        }
    } else if let Ok(out) = Command::new(PACMAN).arg("-Qu").output()
        && out.status.success()
    {
        updates.extend(parse_updates(&String::from_utf8_lossy(&out.stdout)));
    }
    if let Ok(out) = Command::new(FLATPAK).args(["remote-ls", "--updates", "--columns=application,version"]).output()
        && out.status.success()
    {
        for raw in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = raw.split_whitespace();
            let Some(app_id) = parts.next() else { continue };
            let next = parts.next().unwrap_or("latest");
            updates.push(PendingUpdate {
                package: app_id.to_owned(),
                old_version: "Flatpak".to_owned(),
                new_version: next.to_owned(),
            });
        }
    }
    updates
}

/// Install a package safely via `neodesk-helper` (Arch), Flathub (`flatpak --user`), or Official Vendor Direct.
///
/// # Errors
/// Invalid package name/ID, administrator cancelled authentication, or package manager error.
pub fn install_package(entry: &AppEntry, run: StatusRunner<'_>) -> Result<(), String> {
    if entry.source == PackageSource::MicrosoftStore {
        if !msstore::valid_msstore_id(&entry.package) {
            return Err(format!("'{}' is not a valid Microsoft Store Product ID", entry.package));
        }
        let argv = vec!["neodesk-compat".to_owned(), "--install-msstore".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 { Ok(()) } else { Err(format!("{} could not be installed: {}", entry.title, out.trim())) };
    }
    if entry.source == PackageSource::AndroidPlay {
        let argv = vec!["neodesk-compat".to_owned(), "--play-store".to_owned()];
        let (code, out) = run(&argv)?;
        return if code == 0 { Ok(()) } else { Err(format!("Could not open Google Play Store: {}", out.trim())) };
    }
    if entry.source == PackageSource::MacApp {
        return Err(format!("{} is already installed", entry.title));
    }
    if entry.source == PackageSource::CompatStorefront {
        if neodesk_compat_core::installer_script::builtin_script_by_slug(&entry.package).is_none() {
            return Err(format!("'{}' is not a recognized storefront installer", entry.package));
        }
        let argv = vec!["neodesk-compat".to_owned(), "--install-storefront".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 { Ok(()) } else { Err(format!("{} could not be installed: {}", entry.title, out.trim())) };
    }
    if entry.source == PackageSource::VendorDirect {
        return vendor::install_vendor_app(&entry.package);
    }
    if entry.source == PackageSource::Flatpak {
        if !valid_flatpak_id(&entry.package) {
            return Err(format!("'{}' is not a valid Flathub application ID", entry.package));
        }
        let remote_argv =
            [FLATPAK, "remote-add", "--user", "--if-not-exists", "flathub", FLATHUB_REMOTE_URL].map(str::to_owned);
        let (remote_code, remote_out) = run(&remote_argv)?;
        if remote_code != 0 {
            return Err(format!("could not enable Flathub remote: {}", remote_out.trim()));
        }
        let argv = vec![
            FLATPAK.to_owned(),
            "install".to_owned(),
            "--user".to_owned(),
            "--noninteractive".to_owned(),
            "-y".to_owned(),
            "flathub".to_owned(),
            "--".to_owned(),
            entry.package.clone(),
        ];
        let (code, out) = run(&argv)?;
        return if code == 0 { Ok(()) } else { Err(format!("{} could not be installed: {}", entry.title, out.trim())) };
    }
    if !valid_package_name(&entry.package) {
        return Err(format!("'{}' is not a valid package name", entry.package));
    }
    helper::ask(&["install-package", &entry.package], &format!("{} could not be installed", entry.title), run)
        .map_err(|HelperError(msg)| msg)
}

/// Uninstall a package safely via `neodesk-helper` (Arch), Flathub (`flatpak --user`), or Official Vendor Direct.
///
/// # Errors
/// Protected system package, invalid package name/ID, cancelled authentication, or package manager error.
pub fn remove_package(entry: &AppEntry, run: StatusRunner<'_>) -> Result<(), String> {
    if entry.system || is_protected_package(&entry.package) {
        return Err(format!("{} is protected and cannot be uninstalled", entry.title));
    }
    if entry.source == PackageSource::MicrosoftStore {
        if !msstore::valid_msstore_id(&entry.package) {
            return Err(format!("'{}' is not a valid Microsoft Store Product ID", entry.package));
        }
        let argv = vec!["neodesk-compat".to_owned(), "--uninstall-msstore".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 {
            Ok(())
        } else {
            Err(format!("{} could not be uninstalled: {}", entry.title, out.trim()))
        };
    }
    if entry.source == PackageSource::AndroidPlay {
        let argv = vec!["neodesk-compat".to_owned(), "--uninstall-android".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 {
            Ok(())
        } else {
            Err(format!("{} could not be uninstalled: {}", entry.title, out.trim()))
        };
    }
    if entry.source == PackageSource::MacApp {
        let argv = vec!["neodesk-compat".to_owned(), "--uninstall-macos".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 {
            Ok(())
        } else {
            Err(format!("{} could not be uninstalled: {}", entry.title, out.trim()))
        };
    }
    if entry.source == PackageSource::CompatStorefront {
        if neodesk_compat_core::installer_script::builtin_script_by_slug(&entry.package).is_none() {
            return Err(format!("'{}' is not a recognized storefront", entry.package));
        }
        let argv = vec!["neodesk-compat".to_owned(), "--uninstall".to_owned(), entry.package.clone()];
        let (code, out) = run(&argv)?;
        return if code == 0 {
            Ok(())
        } else {
            Err(format!("{} could not be uninstalled: {}", entry.title, out.trim()))
        };
    }
    if entry.source == PackageSource::VendorDirect {
        return vendor::uninstall_vendor_app(&entry.package);
    }
    if entry.source == PackageSource::Flatpak {
        if !valid_flatpak_id(&entry.package) {
            return Err(format!("'{}' is not a valid Flathub application ID", entry.package));
        }
        let argv = vec![
            FLATPAK.to_owned(),
            "uninstall".to_owned(),
            "--user".to_owned(),
            "--noninteractive".to_owned(),
            "-y".to_owned(),
            "--".to_owned(),
            entry.package.clone(),
        ];
        let (code, out) = run(&argv)?;
        return if code == 0 {
            Ok(())
        } else {
            Err(format!("{} could not be uninstalled: {}", entry.title, out.trim()))
        };
    }
    if !valid_package_name(&entry.package) {
        return Err(format!("'{}' is not a valid package name", entry.package));
    }
    helper::ask(&["remove-package", &entry.package], &format!("{} could not be uninstalled", entry.title), run)
        .map_err(|HelperError(msg)| msg)
}

/// Apply all pending NeoDesk OS, security, Arch system, Flatpak, and firmware updates in one click.
///
/// # Errors
/// Polkit approval was cancelled or an underlying package manager failed.
pub fn install_all_updates(run: StatusRunner<'_>) -> Result<String, String> {
    helper::ask(&["system-upgrade"], "System update could not complete", run).map_err(|HelperError(msg)| msg)?;
    if Path::new(FLATPAK).is_file() {
        let argv = [FLATPAK, "update", "-y", "--noninteractive"].map(str::to_owned);
        let (code, out) = run(&argv)?;
        if code != 0 {
            return Err(format!("Flatpak updates failed: {}", out.trim()));
        }
    }
    Ok("All NeoDesk OS, security, and app updates installed cleanly".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_package_names_reject_hostile_inputs() {
        assert!(valid_package_name("firefox"));
        assert!(valid_package_name("libreoffice-fresh"));
        assert!(valid_package_name("g++_1.2@foo"));
        for bad in ["", "-Syu", ".hidden", "Firefox", "foo;rm", "../etc", "a b"] {
            assert!(!valid_package_name(bad), "expected {bad:?} to be rejected");
        }
    }

    #[test]
    fn pacman_search_parser_extracts_repo_version_installed_and_description() {
        let sample = "\
extra/firefox 134.0-1 [installed]
    Fast, Private & Safe Web Browser
extra/firefox-developer-edition 135.0b1-1
    Developer Edition of the popular Firefox web browser
";
        let installed = HashSet::from(["firefox".to_owned()]);
        let items = parse_pacman_search(sample, &installed);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].package, "firefox");
        assert_eq!(items[0].title, "Firefox");
        assert_eq!(items[0].repo, "extra");
        assert_eq!(items[0].version, "134.0-1");
        assert!(items[0].installed);
        assert_eq!(items[0].summary, "Fast, Private & Safe Web Browser");

        assert_eq!(items[1].package, "firefox-developer-edition");
        assert_eq!(items[1].title, "Firefox Developer Edition");
        assert!(!items[1].installed);
    }

    #[test]
    fn pacman_info_and_updates_parsers_handle_multiline_and_standard_fields() {
        let info = "\
Repository      : extra
Name            : vlc
Version         : 3.0.21-5
Description     : Multi-platform MPEG, VCD/DVD, and DivX player
URL             : https://www.videolan.org/vlc/
Licenses        : GPL-2.0-or-later  LGPL-2.1-or-later
Depends On      : a52dec  ffmpeg
                  qt5-base  zlib
Download Size   : 12.40 MiB
Installed Size  : 61.12 MiB
";
        let fields = parse_pacman_info(info);
        assert_eq!(fields.get("Version").map(String::as_str), Some("3.0.21-5"));
        assert_eq!(fields.get("Download Size").map(String::as_str), Some("12.40 MiB"));
        assert_eq!(fields.get("Depends On").map(String::as_str), Some("a52dec  ffmpeg qt5-base  zlib"));

        let updates = parse_updates("firefox 133.0-1 -> 134.0-1\nvlc 3.0.20-1 -> 3.0.21-5\nbad line\n");
        assert_eq!(
            updates,
            vec![
                PendingUpdate {
                    package: "firefox".to_owned(),
                    old_version: "133.0-1".to_owned(),
                    new_version: "134.0-1".to_owned(),
                },
                PendingUpdate {
                    package: "vlc".to_owned(),
                    old_version: "3.0.20-1".to_owned(),
                    new_version: "3.0.21-5".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn install_and_remove_enforce_validation_and_protected_guards() {
        let mut recorded: Vec<Vec<String>> = Vec::new();
        let entry = AppEntry {
            package: "firefox".to_owned(),
            title: "Firefox".to_owned(),
            summary: String::new(),
            repo: "extra".to_owned(),
            version: "134.0".to_owned(),
            source: PackageSource::ArchRepo,
            installed: false,
            system: false,
            icon: "web-browser-symbolic".to_owned(),
        };
        let calls = std::cell::RefCell::new(Vec::new());
        let ok_runner = |argv: &[String]| {
            calls.borrow_mut().push(argv.to_vec());
            Ok((0, String::new()))
        };
        assert_eq!(install_package(&entry, &ok_runner), Ok(()));
        assert_eq!(
            calls.borrow().last().map(Vec::as_slice),
            Some([helper::PKEXEC, helper::HELPER, "install-package", "firefox"].map(str::to_owned).as_slice())
        );

        let protected = AppEntry { package: "systemd".to_owned(), title: "Systemd".to_owned(), system: true, ..entry };
        let err = remove_package(&protected, &ok_runner).unwrap_err();
        assert!(err.contains("protected"), "{err}");

        let hostile = AppEntry { package: "foo;rm".to_owned(), ..protected };
        assert!(install_package(&hostile, &ok_runner).is_err());
        recorded.extend(calls.into_inner());
        assert_eq!(recorded.len(), 1);
    }

    #[test]
    fn curated_catalog_has_unique_valid_packages_across_every_category() {
        let mut seen = HashSet::new();
        let mut cats = HashSet::new();
        for app in CURATED_APPS {
            assert!(valid_package_name(app.package), "invalid package name: {}", app.package);
            assert!(seen.insert(app.package), "duplicate curated package: {}", app.package);
            cats.insert(app.category);
        }
        for app in FLATHUB_APPS {
            assert!(valid_flatpak_id(app.app_id), "invalid flathub id: {}", app.app_id);
            assert!(seen.insert(app.app_id), "duplicate flathub id: {}", app.app_id);
            cats.insert(app.category);
        }
        for app in vendor::VENDOR_APPS {
            assert!(valid_package_name(app.id), "invalid vendor id: {}", app.id);
            assert!(seen.insert(app.id), "duplicate vendor id: {}", app.id);
            cats.insert(app.category);
        }
        assert!(cats.len() >= 7, "every discover category must be populated");
    }

    #[test]
    fn flathub_validation_search_and_bootstrap_install_work_safely() {
        assert!(valid_flatpak_id("com.brave.Browser"));
        assert!(valid_flatpak_id("com.heroicgameslauncher.hgl"));
        for bad in ["", "-y", ".bad", "nodot", "com..evil", "com.evil;rm"] {
            assert!(!valid_flatpak_id(bad), "expected {bad:?} to be rejected");
        }

        let sample = "com.brave.Browser\tBrave Browser\t1.80.1\tFast privacy browser\ninvalid-id\tBad\t1.0\tIgnored\n";
        let installed = HashMap::from([("com.brave.Browser".to_owned(), "1.80.1".to_owned())]);
        let parsed = parse_flatpak_search(sample, &installed);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].package, "com.brave.Browser");
        assert!(parsed[0].installed);
        assert_eq!(parsed[0].source, PackageSource::Flatpak);

        let calls = std::cell::RefCell::new(Vec::new());
        let ok_runner = |argv: &[String]| {
            calls.borrow_mut().push(argv.to_vec());
            Ok((0, String::new()))
        };
        assert_eq!(install_package(&parsed[0], &ok_runner), Ok(()));
        let recorded = calls.borrow();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0][1], "remote-add");
        assert_eq!(recorded[0][5], FLATHUB_REMOTE_URL);
        assert_eq!(recorded[1][1], "install");
        assert_eq!(recorded[1][5], "flathub");
        assert_eq!(recorded[1][7], "com.brave.Browser");
    }
}
