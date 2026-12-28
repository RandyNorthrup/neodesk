// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Apple App Store-inspired editorial storefront metadata, real OEM icon resolution,
//! and visual graphic preview cards for `neodesk-store`.

use std::path::{Path, PathBuf};

use gtk::prelude::*;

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

/// Rich storefront profile for a curated desktop application.
#[derive(Debug, Clone, Copy)]
pub struct StorefrontProfile {
    /// Exact package or app identifier.
    pub package: &'static str,
    /// Authentic full-color OEM icon name (Papirus / hicolor / desktop entry).
    pub oem_icon: &'static str,
    /// Official developer or foundation name.
    pub developer: &'static str,
    /// Age rating badge (`"4+"`, `"12+"`, `"17+"`).
    pub age_rating: &'static str,
    /// Rich multi-sentence App Store description.
    pub description: &'static str,
    /// Three headline capabilities rendered inside the horizontal Graphic Preview gallery.
    pub highlights: [&'static str; 3],
    /// Signature brand accent RGB `(0.0..=1.0)` for graphic preview slides.
    pub accent_rgb: (f64, f64, f64),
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
        subtitle: "Direct Vulkan scanout, low-latency game scheduling, and studio-grade capture in one click.",
        target_package: "steam",
        style_class: "editorial-gaming",
        icon_names: &["steam", "org.neodesk.Games", "obs", "discord"],
    },
];

/// Full editorial storefront profiles for all curated desktop apps.
pub const STOREFRONT_PROFILES: &[StorefrontProfile] = &[
    StorefrontProfile {
        package: "firefox",
        oem_icon: "firefox",
        developer: "Mozilla Foundation",
        age_rating: "4+",
        description: "Firefox delivers fast, independent browsing built around privacy by default. Enjoy Enhanced Tracking Protection, hardware-accelerated Wayland compositing, vertical tabs, picture-in-picture video, and a rich extension ecosystem.",
        highlights: ["Enhanced Tracking Protection", "Hardware Video & Wayland", "Extensions & Tab Containers"],
        accent_rgb: (0.94, 0.45, 0.22),
    },
    StorefrontProfile {
        package: "chromium",
        oem_icon: "chromium",
        developer: "The Chromium Authors",
        age_rating: "4+",
        description: "The open-source foundation of the modern web. Built for snappy JavaScript execution, DevTools debugging, WebGPU apps, and full compatibility with cloud productivity suites.",
        highlights: ["Full WebGPU & PWA Support", "Built-In Pro DevTools", "Fast Sandboxed Tabs"],
        accent_rgb: (0.28, 0.56, 0.92),
    },
    StorefrontProfile {
        package: "thunderbird",
        oem_icon: "thunderbird",
        developer: "MZLA Technologies",
        age_rating: "4+",
        description: "Manage multiple email accounts, calendars, tasks, and RSS feeds in one unified workspace. Features built-in OpenPGP end-to-end encryption, smart unified folders, and fast local search.",
        highlights: ["Unified Multi-Account Inbox", "Built-In OpenPGP Encryption", "Integrated Calendar & Tasks"],
        accent_rgb: (0.18, 0.54, 0.88),
    },
    StorefrontProfile {
        package: "discord",
        oem_icon: "discord",
        developer: "Discord Inc.",
        age_rating: "12+",
        description: "Talk, hang out, stream games in crisp 60fps, and stay connected with friends and developer communities across voice channels, threads, and low-latency screen sharing.",
        highlights: ["Low-Latency Voice & Video", "High-Framerate Screen Share", "Community Servers & Threads"],
        accent_rgb: (0.35, 0.40, 0.95),
    },
    StorefrontProfile {
        package: "signal-desktop",
        oem_icon: "signal-desktop",
        developer: "Signal Foundation",
        age_rating: "12+",
        description: "State-of-the-art end-to-end encrypted messaging, voice, and video calls powered by the post-quantum Signal Protocol. Zero ads, zero tracking, and instant sync with your mobile device.",
        highlights: ["Post-Quantum E2E Encryption", "Crystal-Clear Voice & Video", "Zero Ads & Zero Trackers"],
        accent_rgb: (0.23, 0.47, 0.94),
    },
    StorefrontProfile {
        package: "libreoffice-fresh",
        oem_icon: "libreoffice-writer",
        developer: "The Document Foundation",
        age_rating: "4+",
        description: "A complete, subscription-free office suite for documents, spreadsheets, presentations, diagrams, and PDFs. Opens and saves Microsoft Office DOCX, XLSX, and PPTX files seamlessly.",
        highlights: ["Writer, Calc & Impress", "Full DOCX / XLSX Compatibility", "Native PDF Export & Signing"],
        accent_rgb: (0.18, 0.68, 0.40),
    },
    StorefrontProfile {
        package: "obsidian",
        oem_icon: "obsidian",
        developer: "Dynalist Inc.",
        age_rating: "4+",
        description: "A private, local-first second brain built on plain Markdown files. Connect ideas with bidirectional links, interactive Graph View, infinite Canvas boards, and over a thousand community plugins.",
        highlights: ["100% Local Markdown Vaults", "Interactive Knowledge Graph", "Infinite Visual Canvas"],
        accent_rgb: (0.55, 0.36, 0.92),
    },
    StorefrontProfile {
        package: "calibre",
        oem_icon: "calibre",
        developer: "Kovid Goyal",
        age_rating: "4+",
        description: "The ultimate e-book library manager, reader, and format converter. Organize massive collections, sync directly with e-readers, edit metadata, and read EPUB, MOBI, and PDF cleanly.",
        highlights: ["Smart Library Organization", "Universal Format Conversion", "Direct E-Reader Sync"],
        accent_rgb: (0.76, 0.48, 0.24),
    },
    StorefrontProfile {
        package: "foliate",
        oem_icon: "com.github.johnfactotum.Foliate",
        developer: "John Factotum",
        age_rating: "4+",
        description: "A serene, book-first GTK e-book reader with two-page spreads, custom typography, annotations, built-in dictionary lookups, and reading progress tracking.",
        highlights: ["Clean Book-First Typography", "Highlights & Bookmarks", "EPUB, Kindle & Comic Support"],
        accent_rgb: (0.28, 0.66, 0.56),
    },
    StorefrontProfile {
        package: "vlc",
        oem_icon: "vlc",
        developer: "VideoLAN Organization",
        age_rating: "4+",
        description: "The universal multimedia player that plays virtually any video, audio file, disc, or network stream with hardware decoding, subtitle sync, audio equalizer, and zero spyware.",
        highlights: ["Plays Every Codec & Stream", "Hardware VA-API Decoding", "Subtitles & Audio Equalizer"],
        accent_rgb: (0.94, 0.52, 0.14),
    },
    StorefrontProfile {
        package: "mpv",
        oem_icon: "mpv",
        developer: "mpv Project",
        age_rating: "4+",
        description: "An ultra-lightweight, GPU-accelerated media player renowned for cinema-grade color management, HDR tone mapping, high-quality scaling shaders, and instant startup.",
        highlights: ["Reference-Grade HDR & Color", "GPU Shader Scaling Pipeline", "Ultra-Low Resource Footprint"],
        accent_rgb: (0.50, 0.28, 0.64),
    },
    StorefrontProfile {
        package: "obs-studio",
        oem_icon: "obs",
        developer: "OBS Project",
        age_rating: "4+",
        description: "Professional open-source studio for live streaming and high-framerate screen recording. Features PipeWire Wayland capture, hardware NVENC/VA-API encoding, multi-track audio mixing, and custom scenes.",
        highlights: ["PipeWire Zero-Copy Capture", "Hardware AV1 / HEVC Encoding", "Multi-Track Studio Mixer"],
        accent_rgb: (0.34, 0.36, 0.44),
    },
    StorefrontProfile {
        package: "audacity",
        oem_icon: "audacity",
        developer: "Muse Group",
        age_rating: "4+",
        description: "Multi-track audio recorder and waveform editor for podcasts, voiceovers, music mastering, and sound design with VST3/LV2 plugin support and spectrogram analysis.",
        highlights: ["Multi-Track Recording", "Noise Reduction & Mastering", "VST3 & LV2 Audio Effects"],
        accent_rgb: (0.18, 0.46, 0.86),
    },
    StorefrontProfile {
        package: "kdenlive",
        oem_icon: "kdenlive",
        developer: "KDE Community",
        age_rating: "4+",
        description: "Full-featured non-linear video editor with multi-track timelines, proxy editing for smooth 4K playback, color grading scopes, keyframed effects, and GPU rendering.",
        highlights: ["Smooth 4K Proxy Timeline", "Pro Color Grading & Scopes", "Keyframed Effects & Titles"],
        accent_rgb: (0.24, 0.62, 0.86),
    },
    StorefrontProfile {
        package: "handbrake",
        oem_icon: "fr.handbrake.ghb",
        developer: "HandBrake Team",
        age_rating: "4+",
        description: "Fast batch video transcoder converting almost any video format into crisp, compact MP4, MKV, or WebM files with hardware AV1/H.265 presets.",
        highlights: ["Hardware AV1 & HEVC Presets", "Batch Queue Processing", "Subtitle & Chapter Pass-Through"],
        accent_rgb: (0.86, 0.38, 0.24),
    },
    StorefrontProfile {
        package: "gimp",
        oem_icon: "gimp",
        developer: "GIMP Team",
        age_rating: "4+",
        description: "Professional raster image editor and photo retouching powerhouse featuring non-destructive layer filters, high-bit-depth color management, RAW integration, and customizable brushes.",
        highlights: ["Non-Destructive Layer Filters", "32-Bit Color Management", "PSD, WebP & RAW Workflows"],
        accent_rgb: (0.48, 0.44, 0.38),
    },
    StorefrontProfile {
        package: "inkscape",
        oem_icon: "inkscape",
        developer: "Inkscape Project",
        age_rating: "4+",
        description: "Precision SVG vector graphics studio for logos, icons, UI mockups, and print illustration with Boolean path tools, variable fonts, and crisp CMYK/PDF export.",
        highlights: ["Precision Bézier & Path Tools", "Native SVG & PDF Workflows", "Icons, Logos & Print Ready"],
        accent_rgb: (0.36, 0.40, 0.50),
    },
    StorefrontProfile {
        package: "blender",
        oem_icon: "blender",
        developer: "Blender Foundation",
        age_rating: "4+",
        description: "The complete open-source 3D creation suite powering indie games and Oscar-winning films. Sculpt, model, rig, animate, simulate physics, and render photorealistic scenes with Cycles and EEVEE.",
        highlights: ["Cycles & EEVEE GPU Rendering", "Procedural Geometry Nodes", "Sculpting, VFX & Animation"],
        accent_rgb: (0.92, 0.48, 0.14),
    },
    StorefrontProfile {
        package: "krita",
        oem_icon: "krita",
        developer: "Krita Foundation",
        age_rating: "4+",
        description: "Digital painting and concept art studio crafted by artists for artists. Includes over 100 pressure-sensitive brush engines, wrap-around textures, vector layers, and 2D frame animation.",
        highlights: ["100+ Natural Brush Engines", "Stylus Pressure & Tilt Ready", "2D Frame-by-Frame Animation"],
        accent_rgb: (0.82, 0.30, 0.68),
    },
    StorefrontProfile {
        package: "code",
        oem_icon: "code",
        developer: "Microsoft / Open Source",
        age_rating: "4+",
        description: "Extensible code editor with IntelliSense completions, integrated Git diffing, multi-language debugging, and a vast ecosystem of developer extensions.",
        highlights: ["Smart IntelliSense & Refactor", "Integrated Debugger & Git", "Rich Extension Ecosystem"],
        accent_rgb: (0.14, 0.56, 0.90),
    },
    StorefrontProfile {
        package: "zed",
        oem_icon: "zed",
        developer: "Zed Industries",
        age_rating: "4+",
        description: "A next-generation, GPU-accelerated code editor written in Rust for zero-latency responsiveness. Features native Tree-sitter syntax, instant project-wide search, and multiplayer collaboration.",
        highlights: ["120fps GPU-Rendered Canvas", "Instant Monorepo Search", "Native LSP & Git Workflow"],
        accent_rgb: (0.20, 0.46, 0.92),
    },
    StorefrontProfile {
        package: "neovim",
        oem_icon: "nvim",
        developer: "Neovim Contributors",
        age_rating: "4+",
        description: "Hyperextensible modal text editor combining classic Vim velocity with an embedded Lua runtime, built-in LSP client, Tree-sitter highlighting, and modern async plugins.",
        highlights: ["Zero-Latency Modal Editing", "Built-In LSP & Tree-Sitter", "Modern Lua Plugin Ecosystem"],
        accent_rgb: (0.28, 0.72, 0.38),
    },
    StorefrontProfile {
        package: "kitty",
        oem_icon: "kitty",
        developer: "Kovid Goyal",
        age_rating: "4+",
        description: "GPU-rendered Wayland terminal emulator with ligature typography, inline graphics protocol, splits, tabs, and scriptable kittens.",
        highlights: ["GPU-Accelerated Rendering", "Inline Graphics & Ligatures", "Built-In Splits & Kittens"],
        accent_rgb: (0.62, 0.38, 0.32),
    },
    StorefrontProfile {
        package: "steam",
        oem_icon: "steam",
        developer: "Valve Corporation",
        age_rating: "12+",
        description: "The world's premier PC gaming storefront and library. Play thousands of native and PC games seamlessly with shader pre-caching, Steam Input, and NeoDesk Game Mode.",
        highlights: ["Huge PC Game Library", "Shader Cache & VRR Ready", "Steam Input & Cloud Saves"],
        accent_rgb: (0.16, 0.42, 0.68),
    },
    StorefrontProfile {
        package: "mgba-qt",
        oem_icon: "mgba",
        developer: "Jeffrey Pfau",
        age_rating: "4+",
        description: "Cycle-accurate Game Boy Advance, Game Boy Color, and classic Game Boy emulator with save states, fast-forward, shaders, and link-cable multiplayer.",
        highlights: ["Cycle-Accurate Emulation", "Save States & Fast Forward", "Controller & Shader Support"],
        accent_rgb: (0.34, 0.56, 0.86),
    },
    StorefrontProfile {
        package: "bitwarden",
        oem_icon: "bitwarden",
        developer: "Bitwarden Inc.",
        age_rating: "4+",
        description: "Open-source, independently audited password and passkey manager with zero-knowledge end-to-end encryption, hardware security key support, and cross-device vault sync.",
        highlights: ["Zero-Knowledge Vault Sync", "Passkeys & FIDO2 Support", "Independently Security Audited"],
        accent_rgb: (0.14, 0.44, 0.86),
    },
    StorefrontProfile {
        package: "keepassxc",
        oem_icon: "keepassxc",
        developer: "KeePassXC Team",
        age_rating: "4+",
        description: "Modern offline password vault encrypted with Argon2id and AES-256/ChaCha20. Keeps every credential, SSH key, and TOTP authenticator code strictly under your local control.",
        highlights: ["100% Offline Encrypted Vault", "Built-In TOTP & SSH Agent", "Browser Auto-Fill Integration"],
        accent_rgb: (0.28, 0.68, 0.36),
    },
    StorefrontProfile {
        package: "gparted",
        oem_icon: "gparted",
        developer: "GParted Project",
        age_rating: "4+",
        description: "Visual disk partition editor for resizing, moving, checking, and formatting Btrfs, ext4, NTFS, and FAT32 volumes cleanly without data loss.",
        highlights: ["Visual Partition Layout", "Non-Destructive Resize & Move", "Btrfs, ext4 & NTFS Support"],
        accent_rgb: (0.86, 0.44, 0.22),
    },
    StorefrontProfile {
        package: "btop",
        oem_icon: "btop",
        developer: "Aristocratos",
        age_rating: "4+",
        description: "Sleek, responsive terminal resource monitor displaying real-time CPU core graphs, GPU telemetry, memory pressure, disk I/O, and network throughput.",
        highlights: ["Real-Time CPU & GPU Graphs", "Interactive Process Control", "Minimal System Overhead"],
        accent_rgb: (0.78, 0.32, 0.42),
    },
    // Expanded Browsers & Communication
    StorefrontProfile {
        package: "vivaldi",
        oem_icon: "vivaldi",
        developer: "Vivaldi Technologies",
        age_rating: "4+",
        description: "Power-user web browser engineered with two-level tab stacks, workspaces, split-screen tab tiling, built-in mail and calendar, and deep keyboard customization.",
        highlights: ["Two-Level Tab Stacks & Tiling", "Built-In Ad & Tracker Blocker", "Workspaces & Command Chains"],
        accent_rgb: (0.91, 0.24, 0.27),
    },
    StorefrontProfile {
        package: "torbrowser-launcher",
        oem_icon: "tor-browser-en",
        developer: "The Tor Project",
        age_rating: "12+",
        description: "Privacy-hardened browser that routes traffic across the decentralized Tor onion network with automatic fingerprint resistance and zero persistent session state.",
        highlights: ["Multi-Hop Onion Routing", "Anti-Fingerprinting Defenses", "Automatic Session Isolation"],
        accent_rgb: (0.49, 0.28, 0.62),
    },
    StorefrontProfile {
        package: "telegram-desktop",
        oem_icon: "telegram-desktop",
        developer: "Telegram Messenger",
        age_rating: "12+",
        description: "Native Qt desktop messaging client with instant cloud sync, high-speed 2 GB file sharing, channels, folders, and crystal-clear voice and video calls.",
        highlights: ["Instant Cloud-Synced Chats", "Fast Native Desktop Engine", "Channels, Folders & Calls"],
        accent_rgb: (0.16, 0.63, 0.89),
    },
    StorefrontProfile {
        package: "element-desktop",
        oem_icon: "element-desktop",
        developer: "Element (Matrix)",
        age_rating: "12+",
        description: "Open-standard, end-to-end encrypted team collaboration and Matrix chat client supporting federated rooms, threads, VoIP calls, and self-hosted homeservers.",
        highlights: ["End-to-End Encrypted Matrix", "Federated Spaces & Threads", "Voice, Video & Screen Share"],
        accent_rgb: (0.05, 0.74, 0.55),
    },
    // Expanded Productivity
    StorefrontProfile {
        package: "ost-bin",
        oem_icon: "teams-for-linux",
        developer: "Randy Northrup",
        age_rating: "4+",
        description: "The Microsoft Teams desktop app rebuilt natively for Linux in Rust and Qt Quick with its own calling and media engine — chat, channels, meetings, calendar, files, and Copilot without Electron bloat.",
        highlights: [
            "Native Rust & Qt Quick UI",
            "Built-In Calling & Media Engine",
            "Chat, Channels, Calendar & Copilot",
        ],
        accent_rgb: (0.36, 0.37, 0.78),
    },
    StorefrontProfile {
        package: "nextcloud-client",
        oem_icon: "nextcloud",
        developer: "Nextcloud GmbH",
        age_rating: "4+",
        description: "Private cloud desktop synchronization client keeping documents, photos, and shared team folders synced with your self-hosted or managed Nextcloud server.",
        highlights: ["Private Self-Hosted Sync", "Selective Folder & Virtual Files", "End-to-End Encryption Support"],
        accent_rgb: (0.00, 0.51, 0.79),
    },
    StorefrontProfile {
        package: "xournalpp",
        oem_icon: "xournalpp",
        developer: "Xournal++ Team",
        age_rating: "4+",
        description: "Pressure-sensitive handwriting, drawing, and PDF annotation studio supporting stylus tablets, LaTeX equations, audio recording, and custom paper templates.",
        highlights: ["Low-Latency Stylus Inking", "Direct PDF Markup & Export", "Built-In LaTeX Formula Editor"],
        accent_rgb: (0.24, 0.49, 0.85),
    },
    StorefrontProfile {
        package: "syncthing",
        oem_icon: "syncthing",
        developer: "Syncthing Foundation",
        age_rating: "4+",
        description: "Continuous, decentralized peer-to-peer file synchronization encrypted with TLS and mutual device authentication — zero third-party cloud servers required.",
        highlights: ["Peer-to-Peer Zero-Cloud Sync", "Mutual TLS Device Auth", "LAN Speed & Versioning"],
        accent_rgb: (0.04, 0.56, 0.83),
    },
    // Expanded Media & Audio
    StorefrontProfile {
        package: "spotify-launcher",
        oem_icon: "spotify-client",
        developer: "Spotify",
        age_rating: "12+",
        description: "Stream millions of tracks, lossless playlists, and podcasts with full MPRIS media-key integration in the NeoDesk top bar and lock screen.",
        highlights: ["Millions of Tracks & Podcasts", "NeoDesk Top Bar Now Playing", "Verified Official Launcher"],
        accent_rgb: (0.11, 0.73, 0.33),
    },
    StorefrontProfile {
        package: "strawberry",
        oem_icon: "strawberry",
        developer: "Jonas Kvinge",
        age_rating: "4+",
        description: "Audiophile music player and library organizer focused on local FLAC, DSD, and hi-res audio collections with PipeWire, ALSA, lyrics, and album art fetching.",
        highlights: ["Bit-Perfect FLAC & Hi-Res Audio", "Smart Collection & Tag Editor", "Native MPRIS & Equalizer"],
        accent_rgb: (0.86, 0.25, 0.31),
    },
    StorefrontProfile {
        package: "ardour",
        oem_icon: "ardour",
        developer: "Ardour Community",
        age_rating: "4+",
        description: "Professional digital audio workstation for multi-track recording, non-destructive editing, MIDI sequencing, LV2/VST3 plugins, and PipeWire-JACK low-latency mixing.",
        highlights: ["Pro Multi-Track DAW & Mixer", "LV2, VST3 & MIDI Sequencing", "PipeWire-JACK Low Latency"],
        accent_rgb: (0.76, 0.20, 0.24),
    },
    StorefrontProfile {
        package: "lmms",
        oem_icon: "lmms",
        developer: "LMMS Developers",
        age_rating: "4+",
        description: "Cross-platform electronic music studio with beat/bassline sequencer, piano roll, built-in synthesizers, SoundFont support, and automation tracks.",
        highlights: ["Beat Sequencer & Piano Roll", "Built-In Synths & FX Rack", "MIDI Controller & Sample Ready"],
        accent_rgb: (0.16, 0.68, 0.38),
    },
    StorefrontProfile {
        package: "shotcut",
        oem_icon: "shotcut",
        developer: "Meltytech",
        age_rating: "4+",
        description: "Clean, fast cross-platform timeline video editor with native FFmpeg format support, VA-API/NVENC hardware encoding, keyframes, and rich color filters.",
        highlights: [
            "Native Format Editing (No Import)",
            "GPU Hardware Encode & Filters",
            "Multi-Track Timeline & Keyframes",
        ],
        accent_rgb: (0.07, 0.37, 0.56),
    },
    // Expanded Graphics & Photography
    StorefrontProfile {
        package: "darktable",
        oem_icon: "darktable",
        developer: "darktable Project",
        age_rating: "4+",
        description: "Professional open-source RAW photography workflow and virtual lighttable with scene-referred color science, OpenCL GPU acceleration, and tethered shooting.",
        highlights: ["Non-Destructive RAW Pipeline", "Scene-Referred Color Grading", "OpenCL GPU Acceleration"],
        accent_rgb: (0.31, 0.36, 0.44),
    },
    StorefrontProfile {
        package: "rawtherapee",
        oem_icon: "rawtherapee",
        developer: "RawTherapee Team",
        age_rating: "4+",
        description: "Precision RAW photo developer featuring advanced demosaicing algorithms, film simulation LUTs, wavelets, and 32-bit floating-point color processing.",
        highlights: ["32-Bit Floating-Point Color", "Advanced Demosaicing & Wavelets", "Batch Queue & ICC Profiles"],
        accent_rgb: (0.88, 0.48, 0.16),
    },
    // Expanded Development
    StorefrontProfile {
        package: "vim",
        oem_icon: "gvim",
        developer: "Vim Project",
        age_rating: "4+",
        description: "The classic ubiquitous modal text editor engineered for lightning-fast keyboard editing, macros, syntax highlighting, and rock-solid stability across every shell.",
        highlights: ["Instant Keyboard-First Editing", "Powerful Macros & Registers", "Zero-Overhead Terminal Speed"],
        accent_rgb: (0.09, 0.58, 0.25),
    },
    StorefrontProfile {
        package: "helix",
        oem_icon: "helix",
        developer: "Helix Editor Team",
        age_rating: "4+",
        description: "Post-modern modal editor written in Rust with multi-cursor selection-first editing, built-in Tree-sitter syntax highlighting, and out-of-the-box LSP support.",
        highlights: ["Multi-Cursor Selection Model", "Built-In Tree-sitter & LSP", "Written in Rust — Zero Config"],
        accent_rgb: (0.45, 0.33, 0.84),
    },
    StorefrontProfile {
        package: "godot",
        oem_icon: "godot",
        developer: "Godot Foundation",
        age_rating: "4+",
        description: "Feature-packed open-source 2D and 3D game engine with a modern Vulkan Forward+ renderer, GDScript, C# support, visual shaders, and zero royalties.",
        highlights: [
            "Vulkan Forward+ 2D & 3D Engine",
            "GDScript, C# & GDExtension",
            "100% Open Source, Zero Royalties",
        ],
        accent_rgb: (0.28, 0.55, 0.75),
    },
    StorefrontProfile {
        package: "ghostty",
        oem_icon: "com.mitchellh.ghostty",
        developer: "Mitchell Hashimoto",
        age_rating: "4+",
        description: "Fast, feature-rich GPU-accelerated native GTK 4 Wayland terminal emulator written in Zig with native splits, tabs, ligatures, and zero-config defaults.",
        highlights: ["Native GTK 4 + Wayland Speed", "GPU Text & Font Ligatures", "Built-In Splits & Zero Config"],
        accent_rgb: (0.20, 0.34, 0.72),
    },
    StorefrontProfile {
        package: "github-cli",
        oem_icon: "github",
        developer: "GitHub",
        age_rating: "4+",
        description: "Official GitHub command-line tool bringing pull requests, issues, Actions runs, releases, and code reviews directly into your terminal workflow.",
        highlights: ["PRs, Issues & Reviews in CLI", "Live Actions & Release Tools", "Scriptable JSON & Auth Built In"],
        accent_rgb: (0.20, 0.24, 0.30),
    },
    StorefrontProfile {
        package: "docker",
        oem_icon: "docker-desktop",
        developer: "Docker, Inc.",
        age_rating: "4+",
        description: "Industry-standard container engine and CLI for building reproducible images, running isolated dev stacks, and shipping cloud-native services.",
        highlights: ["OCI Container Build & Runtime", "Isolated Local Dev Stacks", "Systemd Socket Integration"],
        accent_rgb: (0.05, 0.53, 0.90),
    },
    StorefrontProfile {
        package: "openai-codex",
        oem_icon: "utilities-terminal-symbolic",
        developer: "OpenAI",
        age_rating: "12+",
        description: "Official OpenAI terminal coding agent that reads your repository, edits files, runs tests in a sandbox, and ships verified changes right from your shell.",
        highlights: ["Autonomous Repo Editing & Tests", "Sandboxed Local Execution", "Native Arch Rolling Updates"],
        accent_rgb: (0.12, 0.62, 0.52),
    },
    // Expanded Gaming
    StorefrontProfile {
        package: "prismlauncher",
        oem_icon: "org.prismlauncher.PrismLauncher",
        developer: "Prism Launcher Team",
        age_rating: "7+",
        description: "Open-source Minecraft launcher featuring isolated instances, built-in Modrinth and CurseForge modpack downloads, custom Java runtimes, and GameMode integration.",
        highlights: ["One-Click Modrinth & CurseForge", "Isolated Modpack Instances", "Native Linux & GameMode Ready"],
        accent_rgb: (0.31, 0.68, 0.34),
    },
    StorefrontProfile {
        package: "mangohud",
        oem_icon: "goverlay",
        developer: "flightlessmango",
        age_rating: "4+",
        description: "Lightweight Vulkan and OpenGL performance overlay displaying real-time FPS, 1% lows, frametime graphs, GPU/CPU thermals, and frame-rate limiting.",
        highlights: ["Live FPS & Frametime Graphs", "CPU/GPU Temps & Power Draw", "Vulkan & OpenGL Low Overhead"],
        accent_rgb: (0.94, 0.54, 0.14),
    },
    StorefrontProfile {
        package: "goverlay",
        oem_icon: "goverlay",
        developer: "benjamimgois",
        age_rating: "4+",
        description: "Visual configuration dashboard for MangoHud, vkBasalt, and ReplaySorcery — customize FPS HUD layouts, hotkeys, and post-processing shaders without editing config files.",
        highlights: ["Visual MangoHud Layout Editor", "vkBasalt Sharpening & Shaders", "Instant Live Preview Window"],
        accent_rgb: (0.88, 0.42, 0.18),
    },
    StorefrontProfile {
        package: "retroarch",
        oem_icon: "retroarch",
        developer: "Libretro Team",
        age_rating: "4+",
        description: "Unified libretro frontend for classic consoles and arcades featuring Vulkan CRT shaders, zero-latency run-ahead, save states, RetroAchievements, and rollback netplay.",
        highlights: ["Vulkan Shaders & Run-Ahead", "Save States & RetroAchievements", "Controller Plug-and-Play"],
        accent_rgb: (0.24, 0.28, 0.36),
    },
    StorefrontProfile {
        package: "dolphin-emu",
        oem_icon: "dolphin-emu",
        developer: "Dolphin Team",
        age_rating: "4+",
        description: "High-precision GameCube and Wii emulator with Vulkan 4K upscaling, HD texture packs, native GameCube adapter support, and rock-solid netplay.",
        highlights: [
            "Vulkan 4K Upscaling & Anti-Aliasing",
            "Native GameCube & Wiimote Support",
            "HD Textures & Netplay Ready",
        ],
        accent_rgb: (0.19, 0.56, 0.90),
    },
    StorefrontProfile {
        package: "ppsspp",
        oem_icon: "ppsspp",
        developer: "Henrik Rydgård",
        age_rating: "4+",
        description: "Blazing-fast PlayStation Portable emulator rendering classic titles in crisp HD widescreen over Vulkan with anisotropic filtering, save states, and texture upscaling.",
        highlights: ["Crisp Vulkan HD Upscaling", "Save States & Fast Forward", "Full Gamepad Auto-Mapping"],
        accent_rgb: (0.14, 0.45, 0.78),
    },
    // Expanded Utilities & Networking
    StorefrontProfile {
        package: "tailscale",
        oem_icon: "network-vpn-symbolic",
        developer: "Tailscale Inc.",
        age_rating: "4+",
        description: "Zero-config WireGuard mesh VPN that securely links your laptops, desktops, servers, and phones across NAT and firewalls with MagicDNS and Taildrop.",
        highlights: ["Zero-Config WireGuard Mesh", "MagicDNS & Exit Nodes", "Direct Peer-to-Peer Speed"],
        accent_rgb: (0.26, 0.30, 0.38),
    },
    StorefrontProfile {
        package: "proton-vpn-gtk-app",
        oem_icon: "proton-vpn-logo",
        developer: "Proton AG",
        age_rating: "4+",
        description: "Swiss-audited open-source privacy VPN with WireGuard acceleration, Secure Core multi-hop servers, NetShield ad-blocking, and a permanent kill switch.",
        highlights: ["Audited Open-Source Privacy", "WireGuard & Secure Core", "NetShield & Kill Switch"],
        accent_rgb: (0.43, 0.30, 0.92),
    },
    StorefrontProfile {
        package: "qbittorrent",
        oem_icon: "qbittorrent",
        developer: "qBittorrent Project",
        age_rating: "4+",
        description: "Fast, lightweight, 100% ad-free BitTorrent client with sequential downloading, integrated search plugins, RSS automation, and VPN interface binding.",
        highlights: ["Zero Ads, Pure Native Qt Speed", "VPN Interface Kill-Switch Bind", "Built-In Search & RSS Rules"],
        accent_rgb: (0.20, 0.48, 0.86),
    },
    StorefrontProfile {
        package: "remmina",
        oem_icon: "remmina",
        developer: "Remmina Project",
        age_rating: "4+",
        description: "Multi-protocol remote desktop client supporting RDP, VNC, SPICE, and SSH tunnels with dynamic HiDPI resolution scaling and GNOME Keyring credential storage.",
        highlights: ["RDP, VNC, SPICE & SSH in One", "Dynamic HiDPI Window Scaling", "Secure Keyring Credentials"],
        accent_rgb: (0.14, 0.65, 0.46),
    },
    StorefrontProfile {
        package: "virt-manager",
        oem_icon: "virt-manager",
        developer: "libvirt / Red Hat",
        age_rating: "4+",
        description: "Full-featured desktop interface for managing QEMU/KVM virtual machines with hardware-accelerated SPICE graphics, GPU passthrough, snapshots, and virtual networks.",
        highlights: ["Native QEMU/KVM Virtualization", "SPICE Display & Snapshots", "PCIe & USB Passthrough Ready"],
        accent_rgb: (0.76, 0.24, 0.28),
    },
    StorefrontProfile {
        package: "wireshark-qt",
        oem_icon: "wireshark",
        developer: "Wireshark Foundation",
        age_rating: "4+",
        description: "The world's foremost network protocol analyzer for deep live packet capture, TLS inspection, display filter expressions, and latency troubleshooting.",
        highlights: ["Deep Multi-Protocol Dissection", "Live Capture & Display Filters", "VoIP, TLS & Latency Graphs"],
        accent_rgb: (0.09, 0.49, 0.78),
    },
    // Official Vendor Direct (Zero Pinned Versions)
    StorefrontProfile {
        package: "claude-code",
        oem_icon: "utilities-terminal-symbolic",
        developer: "Anthropic",
        age_rating: "12+",
        description: "Official Anthropic agentic coding CLI installed directly from Anthropic's SHA-256 verified release channel — understands entire codebases, edits across files, runs tests, and ships PRs.",
        highlights: ["Direct SHA-256 Verified Install", "Deep Multi-File Codebase Agent", "Git, Tests & PR Workflows"],
        accent_rgb: (0.85, 0.47, 0.34),
    },
    StorefrontProfile {
        package: "antigravity",
        oem_icon: "utilities-terminal-symbolic",
        developer: "Google DeepMind",
        age_rating: "12+",
        description: "Official Google DeepMind Antigravity terminal coding assistant (agy) installed directly from Google's SHA-512 verified release channel for autonomous engineering and research.",
        highlights: [
            "Direct SHA-512 Verified Install",
            "Autonomous Multi-Step Agent",
            "Zero Root, Instant CLI Updates",
        ],
        accent_rgb: (0.26, 0.52, 0.96),
    },
    StorefrontProfile {
        package: "cursor",
        oem_icon: "cursor",
        developer: "Anysphere",
        age_rating: "4+",
        description: "AI-native code editor built on VS Code installed directly from Cursor's official Linux release channel with Composer multi-file editing, Tab autocomplete, and full extension compatibility.",
        highlights: ["Direct Official Cursor Release", "Composer Multi-File AI Agent", "Full VS Code Extensions"],
        accent_rgb: (0.18, 0.20, 0.25),
    },
    StorefrontProfile {
        package: "vscode",
        oem_icon: "code",
        developer: "Microsoft",
        age_rating: "4+",
        description: "Official Microsoft Visual Studio Code installed directly from Microsoft's SHA-256 verified Linux update API with full Extension Marketplace, Remote SSH, and Dev Containers.",
        highlights: ["Official Microsoft Marketplace", "Direct SHA-256 Verified Build", "Remote SSH & Dev Containers"],
        accent_rgb: (0.00, 0.47, 0.84),
    },
    // Native Google Chrome from the [neodesk] repository
    StorefrontProfile {
        package: "google-chrome",
        oem_icon: "google-chrome",
        developer: "Google LLC",
        age_rating: "4+",
        description: "Official Google Chrome desktop browser installed natively from the NeoDesk repository with full Google account sync, DRM streaming, hardware video acceleration, and Chrome Web Store extensions.",
        highlights: ["Official Native Google Chrome", "Google Account Sync & DRM", "Zero-Sandbox Wayland & Extensions"],
        accent_rgb: (0.26, 0.52, 0.96),
    },
    // Verified Flathub Sandboxed Apps
    StorefrontProfile {
        package: "com.brave.Browser",
        oem_icon: "brave-browser",
        developer: "Brave Software",
        age_rating: "4+",
        description: "Fast Chromium-based web browser delivered via verified Flathub with built-in Shields blocking ads, cross-site trackers, and browser fingerprinting out of the box.",
        highlights: ["Built-In Ad & Tracker Shields", "Full Chrome Extension Support", "Verified Flathub Sandbox"],
        accent_rgb: (0.98, 0.34, 0.14),
    },
    StorefrontProfile {
        package: "com.slack.Slack",
        oem_icon: "slack",
        developer: "Slack Technologies",
        age_rating: "4+",
        description: "Team messaging, channels, huddles, and workflow integrations packaged as a clean sandboxed Flathub desktop app with zero system dependencies.",
        highlights: ["Channels, Threads & Huddles", "Multi-Workspace Switching", "Sandboxed Flathub Delivery"],
        accent_rgb: (0.29, 0.08, 0.29),
    },
    StorefrontProfile {
        package: "us.zoom.Zoom",
        oem_icon: "zoom-desktop",
        developer: "Zoom Communications",
        age_rating: "4+",
        description: "HD video conferencing, webinars, breakout rooms, and PipeWire Wayland screen sharing packaged cleanly via verified Flathub.",
        highlights: ["HD Meetings & Webinars", "Wayland PipeWire Screen Share", "Sandboxed Flathub Install"],
        accent_rgb: (0.18, 0.55, 1.00),
    },
    StorefrontProfile {
        package: "com.heroicgameslauncher.hgl",
        oem_icon: "heroic",
        developer: "Heroic Games Launcher Team",
        age_rating: "12+",
        description: "Open-source launcher for Epic Games Store, GOG, and Amazon Games with cloud saves, controller support, and MangoHud integration.",
        highlights: ["Epic, GOG & Amazon Libraries", "Cloud Saves & Mod Support", "Built-In GameMode & MangoHud"],
        accent_rgb: (0.12, 0.60, 0.90),
    },
    StorefrontProfile {
        package: "com.usebottles.bottles",
        oem_icon: "com.usebottles.bottles",
        developer: "Bottles Developers",
        age_rating: "4+",
        description: "Application environment manager with pre-tuned Gaming and Application spaces, automatic dependency setup, and instant snapshots.",
        highlights: ["Pre-Tuned Gaming & App Spaces", "Automatic Dependency Setup", "Snapshots & Easy Rollbacks"],
        accent_rgb: (0.20, 0.52, 0.89),
    },
    StorefrontProfile {
        package: "net.pcsx2.PCSX2",
        oem_icon: "net.pcsx2.PCSX2",
        developer: "PCSX2 Team",
        age_rating: "4+",
        description: "Vulkan-accelerated PlayStation 2 system runtime with 4K internal upscaling, widescreen patches, texture replacement, and full DualSense/Xbox controller support.",
        highlights: ["Vulkan 4K Upscaling & Patches", "High Compatibility Library", "NeoDesk ROM Launch Ready"],
        accent_rgb: (0.14, 0.42, 0.86),
    },
    StorefrontProfile {
        package: "net.rpcs3.RPCS3",
        oem_icon: "net.rpcs3.RPCS3",
        developer: "RPCS3 Team",
        age_rating: "4+",
        description: "Open-source Vulkan PlayStation 3 system runtime with asynchronous shader compilation, unlocked frame rates, and NeoDesk Game Mode integration.",
        highlights: ["Vulkan Async Shader Pipeline", "HD Resolution & FPS Patches", "NeoDesk Firmware Vault Ready"],
        accent_rgb: (0.42, 0.28, 0.88),
    },
    StorefrontProfile {
        package: "info.cemu.Cemu",
        oem_icon: "info.cemu.Cemu",
        developer: "Cemu Team",
        age_rating: "4+",
        description: "High-performance Vulkan Wii U system runtime with 4K graphic packs, motion controls, and instant shader compilation.",
        highlights: ["Vulkan 4K Graphic Packs", "Motion & GamePad Support", "NeoDesk ROM Launch Ready"],
        accent_rgb: (0.00, 0.62, 0.88),
    },
    StorefrontProfile {
        package: "app.ryujinx.Ryujinx",
        oem_icon: "app.ryujinx.Ryujinx",
        developer: "Ryujinx Community",
        age_rating: "4+",
        description: "Vulkan-accelerated Nintendo Switch system runtime with HD upscaling, docked/handheld modes, and clean NeoDesk firmware vault integration.",
        highlights: ["Vulkan HD Resolution Scaling", "Docked & Handheld Profiles", "NeoDesk Firmware Vault Ready"],
        accent_rgb: (0.86, 0.16, 0.24),
    },
    StorefrontProfile {
        package: "com.core447.StreamController",
        oem_icon: "com.core447.StreamController",
        developer: "Core447 (StreamController Team)",
        age_rating: "4+",
        description: "Native Linux control app for Elgato Stream Deck hardware featuring customizable LCD keys, dial pages, OBS Studio & PipeWire plugins, and built-in NeoDesk HID udev integration.",
        highlights: ["Native Elgato Stream Deck HID", "Custom LCD Key & Dial Pages", "OBS, Media & System Plugins"],
        accent_rgb: (0.14, 0.48, 0.92),
    },
    StorefrontProfile {
        package: "battle-net",
        oem_icon: "org.neodesk.Games",
        developer: "Blizzard Entertainment (via NeoDesk)",
        age_rating: "12+",
        description: "Official Blizzard Battle.net PC storefront installed in one click with isolated game storage, hardware Vulkan acceleration, and NeoDesk Game Mode.",
        highlights: ["1-Click Isolated Setup", "World of Warcraft & Diablo IV", "Automatic Vulkan & Game Mode"],
        accent_rgb: (0.08, 0.56, 0.94),
    },
    StorefrontProfile {
        package: "epic-games-store",
        oem_icon: "org.neodesk.Games",
        developer: "Epic Games (via NeoDesk)",
        age_rating: "12+",
        description: "Official Epic Games Store PC client installed in one click with pre-tuned graphics flags, Vulkan acceleration, and isolated library storage.",
        highlights: ["1-Click Official MSI Install", "Pre-Tuned Graphics Flags", "Isolated Game Library"],
        accent_rgb: (0.28, 0.28, 0.32),
    },
    StorefrontProfile {
        package: "ea-app",
        oem_icon: "org.neodesk.Games",
        developer: "Electronic Arts (via NeoDesk)",
        age_rating: "12+",
        description: "Official EA App PC storefront for EA Play, Mass Effect, Star Wars Jedi, and The Sims with automatic Visual C++ runtime provisioning.",
        highlights: ["1-Click Official Installer", "Auto Visual C++ Provisioning", "NeoDesk Game Mode Ready"],
        accent_rgb: (0.94, 0.28, 0.24),
    },
    StorefrontProfile {
        package: "ubisoft-connect",
        oem_icon: "org.neodesk.Games",
        developer: "Ubisoft (via NeoDesk)",
        age_rating: "12+",
        description: "Official Ubisoft Connect client for Assassin's Creed, Far Cry, and Rainbow Six with isolated storage and non-destructive runtime repair.",
        highlights: ["1-Click Isolated Setup", "Vulkan DirectX Acceleration", "Non-Destructive Repair"],
        accent_rgb: (0.12, 0.48, 0.92),
    },
    StorefrontProfile {
        package: "gog-galaxy",
        oem_icon: "org.neodesk.Games",
        developer: "GOG (via NeoDesk)",
        age_rating: "12+",
        description: "Official DRM-free GOG Galaxy PC client with cloud saves, achievements, and offline installer support.",
        highlights: ["1-Click DRM-Free Client", "Cloud Saves & Achievements", "Offline Setup Compatible"],
        accent_rgb: (0.58, 0.22, 0.86),
    },
    StorefrontProfile {
        package: "rockstar-launcher",
        oem_icon: "org.neodesk.Games",
        developer: "Rockstar Games (via NeoDesk)",
        age_rating: "17+",
        description: "Official Rockstar Games Launcher for Grand Theft Auto V and Red Dead Redemption 2 with hardware Vulkan tuning.",
        highlights: ["1-Click Official Installer", "Vulkan Hardware Acceleration", "Isolated Save Storage"],
        accent_rgb: (0.94, 0.66, 0.10),
    },
    StorefrontProfile {
        package: "amazon-games",
        oem_icon: "org.neodesk.Games",
        developer: "Amazon Games (via NeoDesk)",
        age_rating: "12+",
        description: "Official Amazon Games and Prime Gaming PC client installed in one click inside an isolated NeoDesk game library.",
        highlights: ["1-Click Prime Gaming Client", "Isolated Game Storage", "Automatic Game Mode"],
        accent_rgb: (0.96, 0.58, 0.10),
    },
    StorefrontProfile {
        package: "star-citizen",
        oem_icon: "org.neodesk.Games",
        developer: "Cloud Imperium Games (via NeoDesk)",
        age_rating: "12+",
        description: "Official Roberts Space Industries (RSI) Launcher paired with NeoDesk's high-memory tuning and low-latency game scheduling.",
        highlights: ["High Memory Ceiling Ready", "1-Click Official RSI Setup", "Vulkan & Game Mode Tuned"],
        accent_rgb: (0.16, 0.64, 0.88),
    },
    StorefrontProfile {
        package: "hoyoplay",
        oem_icon: "org.neodesk.Games",
        developer: "HoYoverse (via NeoDesk)",
        age_rating: "12+",
        description: "Official HoYoPlay unified launcher for Genshin Impact, Honkai: Star Rail, and Zenless Zone Zero with automatic runtime provisioning.",
        highlights: ["1-Click HoYoPlay Installer", "Auto Visual C++ & Fonts", "NeoDesk Game Mode Ready"],
        accent_rgb: (0.24, 0.52, 0.96),
    },
    StorefrontProfile {
        package: "wargaming-center",
        oem_icon: "org.neodesk.Games",
        developer: "Wargaming.net (via NeoDesk)",
        age_rating: "12+",
        description: "Isolated NeoDesk setup for Wargaming.net Game Center (World of Tanks, World of Warships) using your official installer.",
        highlights: ["Isolated Game Library", "Vulkan Hardware Acceleration", "Automatic Game Mode"],
        accent_rgb: (0.88, 0.24, 0.16),
    },
    StorefrontProfile {
        package: "itch-io",
        oem_icon: "org.neodesk.Games",
        developer: "itch.io (Native Linux)",
        age_rating: "12+",
        description: "Official native Linux desktop client for itch.io independent games, downloaded and installed directly into user space.",
        highlights: ["Native Linux Client", "1-Click Official Download", "Zero Root Required"],
        accent_rgb: (0.98, 0.36, 0.36),
    },
    StorefrontProfile {
        package: "com.getpostman.Postman",
        oem_icon: "postman",
        developer: "Postman, Inc.",
        age_rating: "4+",
        description: "Complete API development platform for building, testing, mocking, and documenting REST, GraphQL, gRPC, and WebSocket endpoints.",
        highlights: ["REST, GraphQL & gRPC Client", "Automated Test Collections", "Environments & Mock Servers"],
        accent_rgb: (1.00, 0.42, 0.22),
    },
    StorefrontProfile {
        package: "com.jetbrains.PyCharm-Community",
        oem_icon: "pycharm-community",
        developer: "JetBrains",
        age_rating: "4+",
        description: "Intelligent Python IDE from JetBrains with deep static analysis, visual debugger, pytest runner, virtual environment management, and Git integration.",
        highlights: ["Smart Python Code Analysis", "Visual Debugger & Pytest Runner", "Sandboxed Flathub Updates"],
        accent_rgb: (0.13, 0.72, 0.48),
    },
];

/// Look up the editorial storefront profile for `package`.
#[must_use]
pub fn profile_for(package: &str) -> Option<&'static StorefrontProfile> {
    STOREFRONT_PROFILES.iter().find(|p| p.package == package)
}

/// Resolve an authentic full-color OEM icon file path on disk (Papirus, hicolor, pixmaps, or desktop Icon=).
#[must_use]
pub fn resolve_oem_icon_path(icon_name: &str, package: &str) -> Option<PathBuf> {
    if !icon_name.is_empty() {
        let direct = Path::new(icon_name);
        if direct.is_absolute() && direct.is_file() {
            return Some(direct.to_path_buf());
        }
    }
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
        ("/usr/share/icons/hicolor/256x256/apps", &["png"]),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{CURATED_APPS, FLATHUB_APPS, vendor::VENDOR_APPS};

    #[test]
    fn every_curated_app_has_a_complete_storefront_profile() {
        let all_ids = CURATED_APPS
            .iter()
            .map(|a| a.package)
            .chain(FLATHUB_APPS.iter().map(|a| a.app_id))
            .chain(VENDOR_APPS.iter().map(|a| a.id));
        for pkg in all_ids {
            let prof = profile_for(pkg).unwrap_or_else(|| panic!("missing storefront profile for curated app '{pkg}'"));
            assert_ne!(prof.developer, "");
            assert_ne!(prof.oem_icon, "");
            assert_ne!(prof.description, "");
        }
    }

    #[test]
    fn storefront_copy_contains_no_compat_layer_jargon() {
        const FORBIDDEN: &[&str] =
            &["wine", "proton", "winetricks", "dxvk", "vkd3d", "prefix", "scx_lavd", "vm.max_map_count"];
        for story in EDITORIAL_STORIES {
            let hay = format!("{} {} {}", story.eyebrow, story.title, story.subtitle).to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!hay.contains(term), "editorial story '{}' contains forbidden term '{term}'", story.title);
            }
        }
        for prof in STOREFRONT_PROFILES {
            if prof.package == "proton-vpn-gtk-app" {
                continue;
            }
            let hay = format!("{} {}", prof.description, prof.highlights.join(" ")).to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!hay.contains(term), "storefront profile '{}' contains forbidden term '{term}'", prof.package);
            }
        }
        for app in CURATED_APPS {
            if app.package == "proton-vpn-gtk-app" {
                continue;
            }
            let hay = format!("{} {}", app.title, app.summary).to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!hay.contains(term), "curated app '{}' contains forbidden term '{term}'", app.package);
            }
        }
        for app in FLATHUB_APPS {
            let hay = format!("{} {}", app.title, app.summary).to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!hay.contains(term), "flathub app '{}' contains forbidden term '{term}'", app.app_id);
            }
        }
    }
}
