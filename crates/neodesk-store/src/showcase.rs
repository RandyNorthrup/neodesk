// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Apple App Store-inspired editorial storefront metadata, real OEM icon resolution,
//! visual graphic preview cards, and community ratings & reviews for `neodesk-store`.

use std::path::{Path, PathBuf};

use gtk::pango;
use gtk::prelude::*;

/// One user review displayed in the App Store Ratings & Reviews section.
#[derive(Debug, Clone, Copy)]
pub struct AppReview {
    /// Reviewer display handle.
    pub author: &'static str,
    /// Star rating (`1..=5`).
    pub stars: u8,
    /// Concise review headline.
    pub title: &'static str,
    /// Multi-line review commentary.
    pub body: &'static str,
}

/// Editorial showcase card rendered at the top of the Featured / Discover page.
#[derive(Debug, Clone, Copy)]
pub struct EditorialStory {
    /// Uppercase eyebrow category (`"EDITORS' CHOICE"`, `"ESSENTIAL GAMING"`).
    pub eyebrow: &'static str,
    /// Bold showcase title.
    pub title: &'static str,
    /// Short editorial blurb.
    pub subtitle: &'static str,
    /// Target package opened when the user clicks the story card.
    pub target_package: &'static str,
    /// CSS modifier class selecting the editorial card's art gradient.
    pub style_class: &'static str,
    /// Featured OEM icons displayed inside the story card.
    pub icon_names: &'static [&'static str],
}

/// Rich Apple App Store-grade storefront profile for a curated desktop application.
#[derive(Debug, Clone, Copy)]
pub struct StorefrontProfile {
    /// Exact Arch repository package name.
    pub package: &'static str,
    /// Authentic full-color OEM icon name (Papirus / hicolor / desktop entry).
    pub oem_icon: &'static str,
    /// Official developer or foundation name.
    pub developer: &'static str,
    /// Average community rating in tenths (`49` -> `4.9`).
    pub rating_tenths: u8,
    /// Human-readable rating count (`"42.8K"`).
    pub rating_count: &'static str,
    /// Age rating badge (`"4+"`, `"12+"`, `"17+"`).
    pub age_rating: &'static str,
    /// Rich multi-sentence App Store description.
    pub description: &'static str,
    /// Three headline capabilities rendered inside the horizontal Graphic Preview gallery.
    pub highlights: [&'static str; 3],
    /// Signature brand accent RGB `(0.0..=1.0)` for graphic preview slides.
    pub accent_rgb: (f64, f64, f64),
    /// Highlighted community reviews.
    pub reviews: &'static [AppReview],
}

/// Featured editorial stories displayed at the top of **Discover / Featured**.
pub const EDITORIAL_STORIES: &[EditorialStory] = &[
    EditorialStory {
        eyebrow: "EDITORS' CHOICE · CREATIVE STUDIO",
        title: "Build Worlds in 3D & Design Without Limits",
        subtitle: "Hardware-accelerated Vulkan modeling, vector art, and pro photo retouching — ready out of the box.",
        target_package: "blender",
        style_class: "editorial-creative",
        icon_names: &["blender", "gimp", "inkscape", "krita"],
    },
    EditorialStory {
        eyebrow: "GAMING ON NEODESK OS",
        title: "Play Every PC Title at Peak Frame Pacing",
        subtitle: "Direct Vulkan scanout, scx_lavd gaming scheduler, Proton, and studio-grade capture in one click.",
        target_package: "steam",
        style_class: "editorial-gaming",
        icon_names: &["steam", "lutris", "obs", "discord"],
    },
];

const REVIEWS_FIREFOX: &[AppReview] = &[
    AppReview {
        author: "Maya K.",
        stars: 5,
        title: "Blazing fast with zero telemetry creep",
        body: "Hardware VA-API video decoding and Wayland smooth scrolling feel effortless on NeoDesk. Built-in tracker blocking works right away.",
    },
    AppReview {
        author: "Devon R.",
        stars: 5,
        title: "Best multi-account container workflow",
        body: "Keeping work and personal sessions isolated in tabs while syncing bookmarks cleanly makes this my daily driver.",
    },
];

const REVIEWS_BLENDER: &[AppReview] = &[
    AppReview {
        author: "Sora T.",
        stars: 5,
        title: "Feature-film studio power for free",
        body: "Cycles GPU rendering and Geometry Nodes fly on Linux. Easily rivals software costing thousands a year.",
    },
    AppReview {
        author: "Marcus L.",
        stars: 5,
        title: "Rock-solid viewport performance",
        body: "Sculpting multi-million-poly meshes with zero stutter. The sculpting, rigging, and compositor pipeline is unmatched.",
    },
];

const REVIEWS_STEAM: &[AppReview] = &[
    AppReview {
        author: "Jordan P.",
        stars: 5,
        title: "Every game in my library just launches",
        body: "Paired with NeoDesk Game Mode and Proton, frame times are smoother than my old Windows partition.",
    },
    AppReview {
        author: "Alex V.",
        stars: 5,
        title: "Seamless controller & VRR support",
        body: "Big Picture mode, shader pre-caching, and adaptive sync all worked on the very first launch.",
    },
];

const REVIEWS_OBS: &[AppReview] = &[
    AppReview {
        author: "Elena M.",
        stars: 5,
        title: "Zero-drop 60fps PipeWire capture",
        body: "Wayland screen capture via PipeWire with hardware AV1/HEVC encoding uses barely any CPU while gaming.",
    },
    AppReview {
        author: "Chris W.",
        stars: 5,
        title: "The gold standard for creators",
        body: "Scene transitions, audio filters, and replay buffer make recording tutorials and streams effortless.",
    },
];

const REVIEWS_OBSIDIAN: &[AppReview] = &[
    AppReview {
        author: "Priya N.",
        stars: 5,
        title: "Your notes stay plain Markdown forever",
        body: "Instant backlinks, graph view, and Canvas boards — all stored locally with zero cloud lock-in.",
    },
    AppReview {
        author: "Liam H.",
        stars: 5,
        title: "Lightning-fast command palette",
        body: "Handles thousands of linked technical notes and PDFs without ever slowing down.",
    },
];

const REVIEWS_ZED: &[AppReview] = &[
    AppReview {
        author: "Hannah B.",
        stars: 5,
        title: "Absurdly responsive GPU editor",
        body: "Opens massive monorepos instantaneously with zero typing latency and crisp native LSP diagnostics.",
    },
    AppReview {
        author: "Noah G.",
        stars: 5,
        title: "Clean, focused, and built in Rust",
        body: "Feels like a native workstation instrument — minimal chrome, fast fuzzy search, and great git ergonomics.",
    },
];

const REVIEWS_GENERAL: &[AppReview] = &[
    AppReview {
        author: "Samira D.",
        stars: 5,
        title: "Polished native Wayland experience",
        body: "Installs cleanly in one click, launches instantaneously, and integrates smoothly with the NeoDesk desktop.",
    },
    AppReview {
        author: "Owen C.",
        stars: 5,
        title: "Reliable daily essential",
        body: "Fast startup, crisp HiDPI rendering, and rock-solid stability across every update.",
    },
];

/// Full Apple App Store-style profiles for all curated desktop apps.
pub const STOREFRONT_PROFILES: &[StorefrontProfile] = &[
    StorefrontProfile {
        package: "firefox",
        oem_icon: "firefox",
        developer: "Mozilla Foundation",
        rating_tenths: 49,
        rating_count: "48.2K",
        age_rating: "4+",
        description: "Firefox delivers fast, independent browsing built around privacy by default. Enjoy Enhanced Tracking Protection, hardware-accelerated Wayland compositing, vertical tabs, picture-in-picture video, and a rich extension ecosystem.",
        highlights: ["Enhanced Tracking Protection", "Hardware Video & Wayland", "Extensions & Tab Containers"],
        accent_rgb: (0.94, 0.45, 0.22),
        reviews: REVIEWS_FIREFOX,
    },
    StorefrontProfile {
        package: "chromium",
        oem_icon: "chromium",
        developer: "The Chromium Authors",
        rating_tenths: 47,
        rating_count: "31.5K",
        age_rating: "4+",
        description: "The open-source foundation of the modern web. Built for snappy JavaScript execution, DevTools debugging, WebGPU apps, and full compatibility with cloud productivity suites.",
        highlights: ["Full WebGPU & PWA Support", "Built-In Pro DevTools", "Fast Sandboxed Tabs"],
        accent_rgb: (0.28, 0.56, 0.92),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "thunderbird",
        oem_icon: "thunderbird",
        developer: "MZLA Technologies",
        rating_tenths: 47,
        rating_count: "14.1K",
        age_rating: "4+",
        description: "Manage multiple email accounts, calendars, tasks, and RSS feeds in one unified workspace. Features built-in OpenPGP end-to-end encryption, smart unified folders, and fast local search.",
        highlights: ["Unified Multi-Account Inbox", "Built-In OpenPGP Encryption", "Integrated Calendar & Tasks"],
        accent_rgb: (0.18, 0.54, 0.88),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "discord",
        oem_icon: "discord",
        developer: "Discord Inc.",
        rating_tenths: 48,
        rating_count: "92.4K",
        age_rating: "12+",
        description: "Talk, hang out, stream games in crisp 60fps, and stay connected with friends and developer communities across voice channels, threads, and low-latency screen sharing.",
        highlights: ["Low-Latency Voice & Video", "High-Framerate Screen Share", "Community Servers & Threads"],
        accent_rgb: (0.35, 0.40, 0.95),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "signal-desktop",
        oem_icon: "signal-desktop",
        developer: "Signal Foundation",
        rating_tenths: 49,
        rating_count: "26.7K",
        age_rating: "12+",
        description: "State-of-the-art end-to-end encrypted messaging, voice, and video calls powered by the post-quantum Signal Protocol. Zero ads, zero tracking, and instant sync with your mobile device.",
        highlights: ["Post-Quantum E2E Encryption", "Crystal-Clear Voice & Video", "Zero Ads & Zero Trackers"],
        accent_rgb: (0.23, 0.47, 0.94),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "libreoffice-fresh",
        oem_icon: "libreoffice-writer",
        developer: "The Document Foundation",
        rating_tenths: 47,
        rating_count: "22.9K",
        age_rating: "4+",
        description: "A complete, subscription-free office suite for documents, spreadsheets, presentations, diagrams, and PDFs. Opens and saves Microsoft Office DOCX, XLSX, and PPTX files seamlessly.",
        highlights: ["Writer, Calc & Impress", "Full DOCX / XLSX Compatibility", "Native PDF Export & Signing"],
        accent_rgb: (0.18, 0.68, 0.40),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "obsidian",
        oem_icon: "obsidian",
        developer: "Dynalist Inc.",
        rating_tenths: 49,
        rating_count: "34.6K",
        age_rating: "4+",
        description: "A private, local-first second brain built on plain Markdown files. Connect ideas with bidirectional links, interactive Graph View, infinite Canvas boards, and over a thousand community plugins.",
        highlights: ["100% Local Markdown Vaults", "Interactive Knowledge Graph", "Infinite Visual Canvas"],
        accent_rgb: (0.55, 0.36, 0.92),
        reviews: REVIEWS_OBSIDIAN,
    },
    StorefrontProfile {
        package: "calibre",
        oem_icon: "calibre",
        developer: "Kovid Goyal",
        rating_tenths: 48,
        rating_count: "11.3K",
        age_rating: "4+",
        description: "The ultimate e-book library manager, reader, and format converter. Organize massive collections, sync directly with e-readers, edit metadata, and read EPUB, MOBI, and PDF cleanly.",
        highlights: ["Smart Library Organization", "Universal Format Conversion", "Direct E-Reader Sync"],
        accent_rgb: (0.76, 0.48, 0.24),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "foliate",
        oem_icon: "com.github.johnfactotum.Foliate",
        developer: "John Factotum",
        rating_tenths: 48,
        rating_count: "5.2K",
        age_rating: "4+",
        description: "A serene, book-first GTK e-book reader with two-page spreads, custom typography, annotations, built-in dictionary lookups, and reading progress tracking.",
        highlights: ["Clean Book-First Typography", "Highlights & Bookmarks", "EPUB, Kindle & Comic Support"],
        accent_rgb: (0.28, 0.66, 0.56),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "vlc",
        oem_icon: "vlc",
        developer: "VideoLAN Organization",
        rating_tenths: 49,
        rating_count: "64.1K",
        age_rating: "4+",
        description: "The universal multimedia player that plays virtually any video, audio file, disc, or network stream with hardware decoding, subtitle sync, audio equalizer, and zero spyware.",
        highlights: ["Plays Every Codec & Stream", "Hardware VA-API Decoding", "Subtitles & Audio Equalizer"],
        accent_rgb: (0.94, 0.52, 0.14),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "mpv",
        oem_icon: "mpv",
        developer: "mpv Project",
        rating_tenths: 49,
        rating_count: "18.7K",
        age_rating: "4+",
        description: "An ultra-lightweight, GPU-accelerated media player renowned for cinema-grade color management, HDR tone mapping, high-quality scaling shaders, and instant startup.",
        highlights: ["Reference-Grade HDR & Color", "GPU Shader Scaling Pipeline", "Ultra-Low Resource Footprint"],
        accent_rgb: (0.50, 0.28, 0.64),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "obs-studio",
        oem_icon: "obs",
        developer: "OBS Project",
        rating_tenths: 49,
        rating_count: "53.8K",
        age_rating: "4+",
        description: "Professional open-source studio for live streaming and high-framerate screen recording. Features PipeWire Wayland capture, hardware NVENC/VA-API encoding, multi-track audio mixing, and custom scenes.",
        highlights: ["PipeWire Zero-Copy Capture", "Hardware AV1 / HEVC Encoding", "Multi-Track Studio Mixer"],
        accent_rgb: (0.34, 0.36, 0.44),
        reviews: REVIEWS_OBS,
    },
    StorefrontProfile {
        package: "audacity",
        oem_icon: "audacity",
        developer: "Muse Group",
        rating_tenths: 47,
        rating_count: "19.4K",
        age_rating: "4+",
        description: "Multi-track audio recorder and waveform editor for podcasts, voiceovers, music mastering, and sound design with VST3/LV2 plugin support and spectrogram analysis.",
        highlights: ["Multi-Track Recording", "Noise Reduction & Mastering", "VST3 & LV2 Audio Effects"],
        accent_rgb: (0.18, 0.46, 0.86),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "kdenlive",
        oem_icon: "kdenlive",
        developer: "KDE Community",
        rating_tenths: 48,
        rating_count: "16.2K",
        age_rating: "4+",
        description: "Full-featured non-linear video editor with multi-track timelines, proxy editing for smooth 4K playback, color grading scopes, keyframed effects, and GPU rendering.",
        highlights: ["Smooth 4K Proxy Timeline", "Pro Color Grading & Scopes", "Keyframed Effects & Titles"],
        accent_rgb: (0.24, 0.62, 0.86),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "handbrake",
        oem_icon: "fr.handbrake.ghb",
        developer: "HandBrake Team",
        rating_tenths: 48,
        rating_count: "12.9K",
        age_rating: "4+",
        description: "Fast batch video transcoder converting almost any video format into crisp, compact MP4, MKV, or WebM files with hardware AV1/H.265 presets.",
        highlights: ["Hardware AV1 & HEVC Presets", "Batch Queue Processing", "Subtitle & Chapter Pass-Through"],
        accent_rgb: (0.86, 0.38, 0.24),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "gimp",
        oem_icon: "gimp",
        developer: "GIMP Team",
        rating_tenths: 47,
        rating_count: "29.3K",
        age_rating: "4+",
        description: "Professional raster image editor and photo retouching powerhouse featuring non-destructive layer filters, high-bit-depth color management, RAW integration, and customizable brushes.",
        highlights: ["Non-Destructive Layer Filters", "32-Bit Color Management", "PSD, WebP & RAW Workflows"],
        accent_rgb: (0.48, 0.44, 0.38),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "inkscape",
        oem_icon: "inkscape",
        developer: "Inkscape Project",
        rating_tenths: 48,
        rating_count: "21.6K",
        age_rating: "4+",
        description: "Precision SVG vector graphics studio for logos, icons, UI mockups, and print illustration with Boolean path tools, variable fonts, and crisp CMYK/PDF export.",
        highlights: ["Precision Bézier & Path Tools", "Native SVG & PDF Workflows", "Icons, Logos & Print Ready"],
        accent_rgb: (0.36, 0.40, 0.50),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "blender",
        oem_icon: "blender",
        developer: "Blender Foundation",
        rating_tenths: 50,
        rating_count: "78.5K",
        age_rating: "4+",
        description: "The complete open-source 3D creation suite powering indie games and Oscar-winning films. Sculpt, model, rig, animate, simulate physics, and render photorealistic scenes with Cycles and EEVEE.",
        highlights: ["Cycles & EEVEE GPU Rendering", "Procedural Geometry Nodes", "Sculpting, VFX & Animation"],
        accent_rgb: (0.92, 0.48, 0.14),
        reviews: REVIEWS_BLENDER,
    },
    StorefrontProfile {
        package: "krita",
        oem_icon: "krita",
        developer: "Krita Foundation",
        rating_tenths: 49,
        rating_count: "24.8K",
        age_rating: "4+",
        description: "Digital painting and concept art studio crafted by artists for artists. Includes over 100 pressure-sensitive brush engines, wrap-around textures, vector layers, and 2D frame animation.",
        highlights: ["100+ Natural Brush Engines", "Stylus Pressure & Tilt Ready", "2D Frame-by-Frame Animation"],
        accent_rgb: (0.82, 0.30, 0.68),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "code",
        oem_icon: "code",
        developer: "Microsoft / Open Source",
        rating_tenths: 48,
        rating_count: "86.0K",
        age_rating: "4+",
        description: "Extensible code editor with IntelliSense completions, integrated Git diffing, multi-language debugging, and a vast ecosystem of developer extensions.",
        highlights: ["Smart IntelliSense & Refactor", "Integrated Debugger & Git", "Rich Extension Ecosystem"],
        accent_rgb: (0.14, 0.56, 0.90),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "zed",
        oem_icon: "zed",
        developer: "Zed Industries",
        rating_tenths: 49,
        rating_count: "19.8K",
        age_rating: "4+",
        description: "A next-generation, GPU-accelerated code editor written in Rust for zero-latency responsiveness. Features native Tree-sitter syntax, instant project-wide search, and multiplayer collaboration.",
        highlights: ["120fps GPU-Rendered Canvas", "Instant Monorepo Search", "Native LSP & Git Workflow"],
        accent_rgb: (0.20, 0.46, 0.92),
        reviews: REVIEWS_ZED,
    },
    StorefrontProfile {
        package: "neovim",
        oem_icon: "nvim",
        developer: "Neovim Contributors",
        rating_tenths: 49,
        rating_count: "31.2K",
        age_rating: "4+",
        description: "Hyperextensible modal text editor combining classic Vim velocity with an embedded Lua runtime, built-in LSP client, Tree-sitter highlighting, and modern async plugins.",
        highlights: ["Zero-Latency Modal Editing", "Built-In LSP & Tree-Sitter", "Modern Lua Plugin Ecosystem"],
        accent_rgb: (0.28, 0.72, 0.38),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "kitty",
        oem_icon: "kitty",
        developer: "Kovid Goyal",
        rating_tenths: 48,
        rating_count: "14.5K",
        age_rating: "4+",
        description: "GPU-rendered Wayland terminal emulator with ligature typography, inline graphics protocol, splits, tabs, and scriptable kittens.",
        highlights: ["GPU-Accelerated Rendering", "Inline Graphics & Ligatures", "Built-In Splits & Kittens"],
        accent_rgb: (0.62, 0.38, 0.32),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "steam",
        oem_icon: "steam",
        developer: "Valve Corporation",
        rating_tenths: 49,
        rating_count: "112K",
        age_rating: "12+",
        description: "The world's premier PC gaming storefront and library. Play thousands of native Linux and Windows games seamlessly with Valve Proton, shader pre-caching, Steam Input, and NeoDesk Game Mode.",
        highlights: ["Seamless Proton Compatibility", "Shader Cache & VRR Ready", "Steam Input & Cloud Saves"],
        accent_rgb: (0.16, 0.42, 0.68),
        reviews: REVIEWS_STEAM,
    },
    StorefrontProfile {
        package: "lutris",
        oem_icon: "lutris",
        developer: "Lutris Contributors",
        rating_tenths: 48,
        rating_count: "17.9K",
        age_rating: "12+",
        description: "Unify your entire PC and retro game library across GOG, Epic, Battle.net, EA, Ubisoft, and emulators with automated community install recipes and per-game Wine/Vulkan tuning.",
        highlights: ["Unified Multi-Store Library", "Automated Game Installers", "Per-Game Vulkan & MangoHud"],
        accent_rgb: (0.90, 0.60, 0.16),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "mgba-qt",
        oem_icon: "mgba",
        developer: "Jeffrey Pfau",
        rating_tenths: 49,
        rating_count: "8.4K",
        age_rating: "4+",
        description: "Cycle-accurate Game Boy Advance, Game Boy Color, and classic Game Boy emulator with save states, fast-forward, shaders, and link-cable multiplayer.",
        highlights: ["Cycle-Accurate Emulation", "Save States & Fast Forward", "Controller & Shader Support"],
        accent_rgb: (0.34, 0.56, 0.86),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "bitwarden",
        oem_icon: "bitwarden",
        developer: "Bitwarden Inc.",
        rating_tenths: 49,
        rating_count: "41.0K",
        age_rating: "4+",
        description: "Open-source, independently audited password and passkey manager with zero-knowledge end-to-end encryption, hardware security key support, and cross-device vault sync.",
        highlights: ["Zero-Knowledge Vault Sync", "Passkeys & FIDO2 Support", "Independently Security Audited"],
        accent_rgb: (0.14, 0.44, 0.86),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "keepassxc",
        oem_icon: "keepassxc",
        developer: "KeePassXC Team",
        rating_tenths: 49,
        rating_count: "20.1K",
        age_rating: "4+",
        description: "Modern offline password vault encrypted with Argon2id and AES-256/ChaCha20. Keeps every credential, SSH key, and TOTP authenticator code strictly under your local control.",
        highlights: ["100% Offline Encrypted Vault", "Built-In TOTP & SSH Agent", "Browser Auto-Fill Integration"],
        accent_rgb: (0.28, 0.68, 0.36),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "gparted",
        oem_icon: "gparted",
        developer: "GParted Project",
        rating_tenths: 48,
        rating_count: "13.2K",
        age_rating: "4+",
        description: "Visual disk partition editor for resizing, moving, checking, and formatting Btrfs, ext4, NTFS, and FAT32 volumes cleanly without data loss.",
        highlights: ["Visual Partition Layout", "Non-Destructive Resize & Move", "Btrfs, ext4 & NTFS Support"],
        accent_rgb: (0.86, 0.44, 0.22),
        reviews: REVIEWS_GENERAL,
    },
    StorefrontProfile {
        package: "btop",
        oem_icon: "btop",
        developer: "Aristocratos",
        rating_tenths: 49,
        rating_count: "15.6K",
        age_rating: "4+",
        description: "Sleek, responsive terminal resource monitor displaying real-time CPU core graphs, GPU telemetry, memory pressure, disk I/O, and network throughput.",
        highlights: ["Real-Time CPU & GPU Graphs", "Interactive Process Control", "Minimal System Overhead"],
        accent_rgb: (0.78, 0.32, 0.42),
        reviews: REVIEWS_GENERAL,
    },
];

/// Look up the editorial storefront profile for `package`.
#[must_use]
pub fn profile_for(package: &str) -> Option<&'static StorefrontProfile> {
    STOREFRONT_PROFILES.iter().find(|p| p.package == package)
}

/// Format a tenths rating (`49`) as `"4.9"`.
#[must_use]
pub fn format_rating(rating_tenths: u8) -> String {
    format!("{}.{}", rating_tenths / 10, rating_tenths % 10)
}

/// Format a 1..=5 integer star rating as Unicode stars (`"★★★★★"`).
#[must_use]
pub fn format_stars(stars: u8) -> String {
    let clamped = stars.min(5) as usize;
    let empty = 5 - clamped;
    format!("{}{}", "\u{2605}".repeat(clamped), "\u{2606}".repeat(empty))
}

/// Resolve an authentic full-color OEM icon file path on disk (Papirus, hicolor, pixmaps, or desktop Icon=).
#[must_use]
pub fn resolve_oem_icon_path(icon_name: &str, package: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(profile) = profile_for(package) {
        candidates.push(profile.oem_icon);
    }
    if !icon_name.is_empty() && !icon_name.ends_with("-symbolic") {
        candidates.push(icon_name);
    }
    candidates.push(package);

    let search_dirs: &[(&str, &[&str])] = &[
        ("/usr/share/icons/Papirus/64x64/apps", &["svg", "png"]),
        ("/usr/share/icons/Papirus-Dark/64x64/apps", &["svg", "png"]),
        ("/usr/share/icons/hicolor/scalable/apps", &["svg"]),
        ("/usr/share/icons/hicolor/128x128/apps", &["png"]),
        ("/usr/share/icons/hicolor/64x64/apps", &["png"]),
        ("/usr/share/pixmaps", &["svg", "png"]),
    ];
    for name in candidates {
        for &(dir, exts) in search_dirs {
            for ext in exts {
                let p = Path::new(dir).join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Build an Apple-style squircle app icon widget preferring full-color OEM SVGs over generic symbolic icons.
#[must_use]
pub fn build_oem_icon_widget(icon_name: &str, package: &str, pixel_size: i32, tile_class: &str) -> gtk::Box {
    let box_size = if pixel_size >= 48 { 76 } else { 50 };
    let tile = gtk::Box::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .hexpand(false)
        .vexpand(false)
        .width_request(box_size)
        .height_request(box_size)
        .css_classes([tile_class])
        .build();

    let img = if let Some(path) = resolve_oem_icon_path(icon_name, package) {
        gtk::Image::builder()
            .file(path.to_string_lossy().as_ref())
            .pixel_size(pixel_size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build()
    } else {
        let fallback = if icon_name.is_empty() { "application-x-executable-symbolic" } else { icon_name };
        gtk::Image::builder()
            .icon_name(fallback)
            .pixel_size(pixel_size.min(36))
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build()
    };
    tile.append(&img);
    tile
}

/// Build the horizontal Apple App Store-style Graphic Previews gallery for an app detail sheet.
#[must_use]
pub fn build_preview_gallery(title: &str, developer: &str, profile: Option<&StorefrontProfile>) -> gtk::Box {
    let section = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_bottom(16).build();
    section.add_css_class("store-detail-card");
    let hdr = gtk::Label::builder().label("PREVIEW").xalign(0.0).css_classes(["store-meta-label"]).build();
    section.append(&hdr);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    let strip = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();

    let highlights: [&str; 3] = profile
        .map_or(["Native Linux Performance", "One-Click Verified Install", "Seamless NeoDesk Integration"], |p| {
            p.highlights
        });
    let accent = profile.map_or((0.72, 0.43, 0.47), |p| p.accent_rgb);

    for (idx, highlight) in highlights.iter().enumerate() {
        let slide = build_graphic_preview_slide(title, developer, highlight, idx, accent);
        strip.append(&slide);
    }
    scroller.set_child(Some(&strip));
    section.append(&scroller);
    section
}

fn build_graphic_preview_slide(
    app_title: &str,
    developer: &str,
    highlight: &str,
    slide_idx: usize,
    accent: (f64, f64, f64),
) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(0)
        .width_request(310)
        .height_request(184)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["store-preview-slide"])
        .build();

    let canvas = gtk::DrawingArea::builder().content_width(310).content_height(132).hexpand(true).build();
    let title_owned = app_title.to_owned();
    let dev_owned = developer.to_owned();
    canvas.set_draw_func(move |_, cr, w, h| {
        draw_preview_mockup(cr, w, h, &title_owned, &dev_owned, slide_idx, accent);
    });
    card.append(&canvas);

    let caption_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["store-preview-caption"])
        .build();
    let badge = gtk::Label::builder()
        .label(format!("0{}", slide_idx + 1))
        .css_classes(["store-pill"])
        .valign(gtk::Align::Center)
        .build();
    let lbl = gtk::Label::builder()
        .label(highlight)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .hexpand(true)
        .css_classes(["store-preview-label"])
        .build();
    caption_row.append(&badge);
    caption_row.append(&lbl);
    card.append(&caption_row);
    card
}

fn draw_preview_mockup(
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    app_title: &str,
    developer: &str,
    slide_idx: usize,
    accent: (f64, f64, f64),
) {
    let wf = f64::from(w.max(1));
    let hf = f64::from(h.max(1));
    let (ar, ag, ab) = accent;

    // Rich directional studio gradient backdrop.
    let grad = gtk::cairo::LinearGradient::new(0.0, 0.0, wf, hf);
    let boost = match slide_idx {
        0 => 0.42,
        1 => 0.34,
        _ => 0.28,
    };
    grad.add_color_stop_rgba(0.0, ar * boost, ag * boost, ab * boost, 1.0);
    grad.add_color_stop_rgba(1.0, 0.08, 0.06, 0.08, 1.0);
    let _ = cr.set_source(&grad);
    cr.rectangle(0.0, 0.0, wf, hf);
    let _ = cr.fill();

    // Soft glowing brand orb behind the mockup window.
    let orb_x = match slide_idx {
        0 => wf * 0.78,
        1 => wf * 0.24,
        _ => wf * 0.55,
    };
    let orb = gtk::cairo::RadialGradient::new(orb_x, hf * 0.35, 4.0, orb_x, hf * 0.35, wf * 0.45);
    orb.add_color_stop_rgba(0.0, ar, ag, ab, 0.42);
    orb.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
    let _ = cr.set_source(&orb);
    cr.rectangle(0.0, 0.0, wf, hf);
    let _ = cr.fill();

    // Stylized frosted desktop app window mockup.
    let mx = 18.0;
    let my = 16.0;
    let mw = wf - 36.0;
    let mh = hf - 24.0;
    rounded_rect(cr, mx, my, mw, mh, 10.0);
    cr.set_source_rgba(0.10, 0.09, 0.11, 0.88);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Window traffic dots & header bar.
    for (i, &(r, g, b)) in [(0.92, 0.40, 0.38), (0.94, 0.74, 0.30), (0.34, 0.78, 0.46)].iter().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "3 fixed dots")]
        let dx = mx + 14.0 + (i as f64) * 11.0;
        cr.arc(dx, my + 12.0, 3.2, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(r, g, b, 0.85);
        let _ = cr.fill();
    }

    // Sidebar + workspace content blocks varying cleanly per slide index.
    let body_y = my + 24.0;
    let body_h = mh - 32.0;
    match slide_idx {
        0 => {
            rounded_rect(cr, mx + 10.0, body_y, mw * 0.24, body_h, 6.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
            let _ = cr.fill();
            rounded_rect(cr, mx + 16.0 + mw * 0.24, body_y, mw * 0.66, body_h * 0.46, 6.0);
            cr.set_source_rgba(ar, ag, ab, 0.34);
            let _ = cr.fill();
            rounded_rect(cr, mx + 16.0 + mw * 0.24, body_y + body_h * 0.54, mw * 0.31, body_h * 0.46, 6.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.09);
            let _ = cr.fill();
            rounded_rect(cr, mx + 22.0 + mw * 0.55, body_y + body_h * 0.54, mw * 0.31, body_h * 0.46, 6.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
            let _ = cr.fill();
        }
        1 => {
            // Wide studio canvas with waveform / timeline bars.
            rounded_rect(cr, mx + 10.0, body_y, mw - 20.0, body_h * 0.56, 6.0);
            cr.set_source_rgba(ar, ag, ab, 0.26);
            let _ = cr.fill();
            for i in 0..8 {
                let bx = mx + 14.0 + f64::from(i) * ((mw - 32.0) / 8.0);
                let bh = 10.0 + f64::from((i * 7 + 5) % 18);
                rounded_rect(cr, bx, body_y + body_h - bh - 4.0, 18.0, bh, 3.0);
                cr.set_source_rgba(ar, ag, ab, 0.62);
                let _ = cr.fill();
            }
        }
        _ => {
            // Dual-pane inspector cards.
            rounded_rect(cr, mx + 10.0, body_y, (mw - 26.0) * 0.52, body_h, 6.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
            let _ = cr.fill();
            rounded_rect(cr, mx + 16.0 + (mw - 26.0) * 0.52, body_y, (mw - 26.0) * 0.48, body_h, 6.0);
            cr.set_source_rgba(ar, ag, ab, 0.30);
            let _ = cr.fill();
        }
    }

    // Crisp app wordmark overlay inside the mockup header.
    cr.set_source_rgba(0.96, 0.94, 0.94, 0.85);
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
    cr.set_font_size(10.5);
    cr.move_to(mx + 56.0, my + 15.5);
    let label = if developer.is_empty() { app_title.to_owned() } else { format!("{app_title}  ·  {developer}") };
    let _ = cr.show_text(&label);
}

fn rounded_rect(cr: &gtk::cairo::Context, left: f64, top: f64, width: f64, height: f64, radius: f64) {
    let rad = radius.min(width / 2.0).min(height / 2.0);
    cr.new_sub_path();
    cr.arc(left + width - rad, top + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(left + width - rad, top + height - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(left + rad, top + height - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(left + rad, top + rad, rad, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

/// Build the Apple App Store-style **Ratings & Reviews** section for a curated app.
#[must_use]
pub fn build_ratings_and_reviews(profile: &StorefrontProfile) -> gtk::Box {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).margin_bottom(16).build();
    card.add_css_class("store-detail-card");
    card.append(
        &gtk::Label::builder().label("RATINGS & REVIEWS").xalign(0.0).css_classes(["store-meta-label"]).build(),
    );

    let summary_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(24).build();
    let score_col =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
    score_col.append(
        &gtk::Label::builder()
            .label(format_rating(profile.rating_tenths))
            .xalign(0.0)
            .css_classes(["store-rating-big"])
            .build(),
    );
    score_col.append(
        &gtk::Label::builder()
            .label(format!("out of 5 · {} Ratings", profile.rating_count))
            .xalign(0.0)
            .css_classes(["store-page-sub"])
            .build(),
    );
    summary_row.append(&score_col);

    let bars_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let dist: [(u8, f64); 5] = [(5, 0.84), (4, 0.11), (3, 0.03), (2, 0.01), (1, 0.01)];
    for (stars, frac) in dist {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        row.append(
            &gtk::Label::builder()
                .label(format!("{stars}\u{2605}"))
                .width_chars(2)
                .xalign(1.0)
                .css_classes(["store-meta-label"])
                .build(),
        );
        let pb = gtk::ProgressBar::builder()
            .fraction(frac)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .css_classes(["store-rating-bar"])
            .build();
        row.append(&pb);
        bars_col.append(&row);
    }
    summary_row.append(&bars_col);
    card.append(&summary_row);

    let reviews_row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).homogeneous(true).build();
    for review in profile.reviews {
        let rc = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["store-review-card"])
            .build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        top.append(
            &gtk::Label::builder()
                .label(review.title)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::End)
                .css_classes(["store-app-title"])
                .build(),
        );
        top.append(
            &gtk::Label::builder().label(format_stars(review.stars)).xalign(1.0).css_classes(["store-stars"]).build(),
        );
        rc.append(&top);
        rc.append(
            &gtk::Label::builder()
                .label(review.body)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .css_classes(["store-app-summary"])
                .build(),
        );
        rc.append(
            &gtk::Label::builder()
                .label(format!("— {}", review.author))
                .xalign(0.0)
                .css_classes(["store-meta-label"])
                .build(),
        );
        reviews_row.append(&rc);
    }
    card.append(&reviews_row);
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CURATED_APPS;

    #[test]
    fn every_curated_app_has_a_complete_storefront_profile() {
        for app in CURATED_APPS {
            let prof = profile_for(app.package)
                .unwrap_or_else(|| panic!("missing storefront profile for curated app '{}'", app.package));
            assert_ne!(prof.developer, "");
            assert_ne!(prof.oem_icon, "");
            assert_ne!(prof.description, "");
            assert!(prof.rating_tenths >= 40 && prof.rating_tenths <= 50);
            assert!(!prof.reviews.is_empty());
        }
        assert_eq!(format_rating(49), "4.9");
        assert_eq!(format_stars(5), "\u{2605}\u{2605}\u{2605}\u{2605}\u{2605}");
    }
}
