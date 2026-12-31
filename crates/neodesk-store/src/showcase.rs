// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Editorial storefront metadata and real OEM icon resolution for `neodesk-store`.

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
    /// Rich multi-sentence App Store description.
    pub description: &'static str,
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
        description: "Firefox delivers fast, independent browsing built around privacy by default. Enjoy Enhanced Tracking Protection, hardware-accelerated Wayland compositing, vertical tabs, picture-in-picture video, and a rich extension ecosystem.",
    },
    StorefrontProfile {
        package: "chromium",
        oem_icon: "chromium",
        developer: "The Chromium Authors",
        description: "The open-source foundation of the modern web. Built for snappy JavaScript execution, DevTools debugging, WebGPU apps, and full compatibility with cloud productivity suites.",
    },
    StorefrontProfile {
        package: "thunderbird",
        oem_icon: "thunderbird",
        developer: "MZLA Technologies",
        description: "Manage multiple email accounts, calendars, tasks, and RSS feeds in one unified workspace. Features built-in OpenPGP end-to-end encryption, smart unified folders, and fast local search.",
    },
    StorefrontProfile {
        package: "discord",
        oem_icon: "discord",
        developer: "Discord Inc.",
        description: "Talk, hang out, stream games in crisp 60fps, and stay connected with friends and developer communities across voice channels, threads, and low-latency screen sharing.",
    },
    StorefrontProfile {
        package: "signal-desktop",
        oem_icon: "signal-desktop",
        developer: "Signal Foundation",
        description: "State-of-the-art end-to-end encrypted messaging, voice, and video calls powered by the post-quantum Signal Protocol. Zero ads, zero tracking, and instant sync with your mobile device.",
    },
    StorefrontProfile {
        package: "libreoffice-fresh",
        oem_icon: "libreoffice-writer",
        developer: "The Document Foundation",
        description: "A complete, subscription-free office suite for documents, spreadsheets, presentations, diagrams, and PDFs. Opens and saves Microsoft Office DOCX, XLSX, and PPTX files seamlessly.",
    },
    StorefrontProfile {
        package: "obsidian",
        oem_icon: "obsidian",
        developer: "Dynalist Inc.",
        description: "A private, local-first second brain built on plain Markdown files. Connect ideas with bidirectional links, interactive Graph View, infinite Canvas boards, and over a thousand community plugins.",
    },
    StorefrontProfile {
        package: "calibre",
        oem_icon: "calibre",
        developer: "Kovid Goyal",
        description: "The ultimate e-book library manager, reader, and format converter. Organize massive collections, sync directly with e-readers, edit metadata, and read EPUB, MOBI, and PDF cleanly.",
    },
    StorefrontProfile {
        package: "foliate",
        oem_icon: "com.github.johnfactotum.Foliate",
        developer: "John Factotum",
        description: "A serene, book-first GTK e-book reader with two-page spreads, custom typography, annotations, built-in dictionary lookups, and reading progress tracking.",
    },
    StorefrontProfile {
        package: "vlc",
        oem_icon: "vlc",
        developer: "VideoLAN Organization",
        description: "The universal multimedia player that plays virtually any video, audio file, disc, or network stream with hardware decoding, subtitle sync, audio equalizer, and zero spyware.",
    },
    StorefrontProfile {
        package: "mpv",
        oem_icon: "mpv",
        developer: "mpv Project",
        description: "An ultra-lightweight, GPU-accelerated media player renowned for cinema-grade color management, HDR tone mapping, high-quality scaling shaders, and instant startup.",
    },
    StorefrontProfile {
        package: "obs-studio",
        oem_icon: "obs",
        developer: "OBS Project",
        description: "Professional open-source studio for live streaming and high-framerate screen recording. Features PipeWire Wayland capture, hardware NVENC/VA-API encoding, multi-track audio mixing, and custom scenes.",
    },
    StorefrontProfile {
        package: "audacity",
        oem_icon: "audacity",
        developer: "Muse Group",
        description: "Multi-track audio recorder and waveform editor for podcasts, voiceovers, music mastering, and sound design with VST3/LV2 plugin support and spectrogram analysis.",
    },
    StorefrontProfile {
        package: "kdenlive",
        oem_icon: "kdenlive",
        developer: "KDE Community",
        description: "Full-featured non-linear video editor with multi-track timelines, proxy editing for smooth 4K playback, color grading scopes, keyframed effects, and GPU rendering.",
    },
    StorefrontProfile {
        package: "handbrake",
        oem_icon: "fr.handbrake.ghb",
        developer: "HandBrake Team",
        description: "Fast batch video transcoder converting almost any video format into crisp, compact MP4, MKV, or WebM files with hardware AV1/H.265 presets.",
    },
    StorefrontProfile {
        package: "gimp",
        oem_icon: "gimp",
        developer: "GIMP Team",
        description: "Professional raster image editor and photo retouching powerhouse featuring non-destructive layer filters, high-bit-depth color management, RAW integration, and customizable brushes.",
    },
    StorefrontProfile {
        package: "inkscape",
        oem_icon: "inkscape",
        developer: "Inkscape Project",
        description: "Precision SVG vector graphics studio for logos, icons, UI mockups, and print illustration with Boolean path tools, variable fonts, and crisp CMYK/PDF export.",
    },
    StorefrontProfile {
        package: "blender",
        oem_icon: "blender",
        developer: "Blender Foundation",
        description: "The complete open-source 3D creation suite powering indie games and Oscar-winning films. Sculpt, model, rig, animate, simulate physics, and render photorealistic scenes with Cycles and EEVEE.",
    },
    StorefrontProfile {
        package: "krita",
        oem_icon: "krita",
        developer: "Krita Foundation",
        description: "Digital painting and concept art studio crafted by artists for artists. Includes over 100 pressure-sensitive brush engines, wrap-around textures, vector layers, and 2D frame animation.",
    },
    StorefrontProfile {
        package: "code",
        oem_icon: "code",
        developer: "Microsoft / Open Source",
        description: "Extensible code editor with IntelliSense completions, integrated Git diffing, multi-language debugging, and a vast ecosystem of developer extensions.",
    },
    StorefrontProfile {
        package: "zed",
        oem_icon: "zed",
        developer: "Zed Industries",
        description: "A next-generation, GPU-accelerated code editor written in Rust for zero-latency responsiveness. Features native Tree-sitter syntax, instant project-wide search, and multiplayer collaboration.",
    },
    StorefrontProfile {
        package: "neovim",
        oem_icon: "nvim",
        developer: "Neovim Contributors",
        description: "Hyperextensible modal text editor combining classic Vim velocity with an embedded Lua runtime, built-in LSP client, Tree-sitter highlighting, and modern async plugins.",
    },
    StorefrontProfile {
        package: "kitty",
        oem_icon: "kitty",
        developer: "Kovid Goyal",
        description: "GPU-rendered Wayland terminal emulator with ligature typography, inline graphics protocol, splits, tabs, and scriptable kittens.",
    },
    StorefrontProfile {
        package: "steam",
        oem_icon: "steam",
        developer: "Valve Corporation",
        description: "The world's premier PC gaming storefront and library. Play thousands of native and PC games seamlessly with shader pre-caching, Steam Input, and NeoDesk Game Mode.",
    },
    StorefrontProfile {
        package: "mgba-qt",
        oem_icon: "mgba",
        developer: "Jeffrey Pfau",
        description: "Cycle-accurate Game Boy Advance, Game Boy Color, and classic Game Boy emulator with save states, fast-forward, shaders, and link-cable multiplayer.",
    },
    StorefrontProfile {
        package: "bitwarden",
        oem_icon: "bitwarden",
        developer: "Bitwarden Inc.",
        description: "Open-source, independently audited password and passkey manager with zero-knowledge end-to-end encryption, hardware security key support, and cross-device vault sync.",
    },
    StorefrontProfile {
        package: "keepassxc",
        oem_icon: "keepassxc",
        developer: "KeePassXC Team",
        description: "Modern offline password vault encrypted with Argon2id and AES-256/ChaCha20. Keeps every credential, SSH key, and TOTP authenticator code strictly under your local control.",
    },
    StorefrontProfile {
        package: "gparted",
        oem_icon: "gparted",
        developer: "GParted Project",
        description: "Visual disk partition editor for resizing, moving, checking, and formatting Btrfs, ext4, NTFS, and FAT32 volumes cleanly without data loss.",
    },
    StorefrontProfile {
        package: "btop",
        oem_icon: "btop",
        developer: "Aristocratos",
        description: "Sleek, responsive terminal resource monitor displaying real-time CPU core graphs, GPU telemetry, memory pressure, disk I/O, and network throughput.",
    },
    // Expanded Browsers & Communication
    StorefrontProfile {
        package: "vivaldi",
        oem_icon: "vivaldi",
        developer: "Vivaldi Technologies",
        description: "Power-user web browser engineered with two-level tab stacks, workspaces, split-screen tab tiling, built-in mail and calendar, and deep keyboard customization.",
    },
    StorefrontProfile {
        package: "torbrowser-launcher",
        oem_icon: "tor-browser-en",
        developer: "The Tor Project",
        description: "Privacy-hardened browser that routes traffic across the decentralized Tor onion network with automatic fingerprint resistance and zero persistent session state.",
    },
    StorefrontProfile {
        package: "telegram-desktop",
        oem_icon: "telegram-desktop",
        developer: "Telegram Messenger",
        description: "Native Qt desktop messaging client with instant cloud sync, high-speed 2 GB file sharing, channels, folders, and crystal-clear voice and video calls.",
    },
    StorefrontProfile {
        package: "element-desktop",
        oem_icon: "element-desktop",
        developer: "Element (Matrix)",
        description: "Open-standard, end-to-end encrypted team collaboration and Matrix chat client supporting federated rooms, threads, VoIP calls, and self-hosted homeservers.",
    },
    // Expanded Productivity
    StorefrontProfile {
        package: "ost-bin",
        oem_icon: "teams-for-linux",
        developer: "Randy Northrup",
        description: "The Microsoft Teams desktop app rebuilt natively for Linux in Rust and Qt Quick with its own calling and media engine — chat, channels, meetings, calendar, files, and Copilot without Electron bloat.",
    },
    StorefrontProfile {
        package: "nextcloud-client",
        oem_icon: "nextcloud",
        developer: "Nextcloud GmbH",
        description: "Private cloud desktop synchronization client keeping documents, photos, and shared team folders synced with your self-hosted or managed Nextcloud server.",
    },
    StorefrontProfile {
        package: "xournalpp",
        oem_icon: "xournalpp",
        developer: "Xournal++ Team",
        description: "Pressure-sensitive handwriting, drawing, and PDF annotation studio supporting stylus tablets, LaTeX equations, audio recording, and custom paper templates.",
    },
    StorefrontProfile {
        package: "syncthing",
        oem_icon: "syncthing",
        developer: "Syncthing Foundation",
        description: "Continuous, decentralized peer-to-peer file synchronization encrypted with TLS and mutual device authentication — zero third-party cloud servers required.",
    },
    // Expanded Media & Audio
    StorefrontProfile {
        package: "spotify-launcher",
        oem_icon: "spotify-client",
        developer: "Spotify",
        description: "Stream millions of tracks, lossless playlists, and podcasts with full MPRIS media-key integration in the NeoDesk top bar and lock screen.",
    },
    StorefrontProfile {
        package: "strawberry",
        oem_icon: "strawberry",
        developer: "Jonas Kvinge",
        description: "Audiophile music player and library organizer focused on local FLAC, DSD, and hi-res audio collections with PipeWire, ALSA, lyrics, and album art fetching.",
    },
    StorefrontProfile {
        package: "ardour",
        oem_icon: "ardour",
        developer: "Ardour Community",
        description: "Professional digital audio workstation for multi-track recording, non-destructive editing, MIDI sequencing, LV2/VST3 plugins, and PipeWire-JACK low-latency mixing.",
    },
    StorefrontProfile {
        package: "lmms",
        oem_icon: "lmms",
        developer: "LMMS Developers",
        description: "Cross-platform electronic music studio with beat/bassline sequencer, piano roll, built-in synthesizers, SoundFont support, and automation tracks.",
    },
    StorefrontProfile {
        package: "shotcut",
        oem_icon: "shotcut",
        developer: "Meltytech",
        description: "Clean, fast cross-platform timeline video editor with native FFmpeg format support, VA-API/NVENC hardware encoding, keyframes, and rich color filters.",
    },
    // Expanded Graphics & Photography
    StorefrontProfile {
        package: "darktable",
        oem_icon: "darktable",
        developer: "darktable Project",
        description: "Professional open-source RAW photography workflow and virtual lighttable with scene-referred color science, OpenCL GPU acceleration, and tethered shooting.",
    },
    StorefrontProfile {
        package: "rawtherapee",
        oem_icon: "rawtherapee",
        developer: "RawTherapee Team",
        description: "Precision RAW photo developer featuring advanced demosaicing algorithms, film simulation LUTs, wavelets, and 32-bit floating-point color processing.",
    },
    // Expanded Development
    StorefrontProfile {
        package: "vim",
        oem_icon: "gvim",
        developer: "Vim Project",
        description: "The classic ubiquitous modal text editor engineered for lightning-fast keyboard editing, macros, syntax highlighting, and rock-solid stability across every shell.",
    },
    StorefrontProfile {
        package: "helix",
        oem_icon: "helix",
        developer: "Helix Editor Team",
        description: "Post-modern modal editor written in Rust with multi-cursor selection-first editing, built-in Tree-sitter syntax highlighting, and out-of-the-box LSP support.",
    },
    StorefrontProfile {
        package: "godot",
        oem_icon: "godot",
        developer: "Godot Foundation",
        description: "Feature-packed open-source 2D and 3D game engine with a modern Vulkan Forward+ renderer, GDScript, C# support, visual shaders, and zero royalties.",
    },
    StorefrontProfile {
        package: "ghostty",
        oem_icon: "com.mitchellh.ghostty",
        developer: "Mitchell Hashimoto",
        description: "Fast, feature-rich GPU-accelerated native GTK 4 Wayland terminal emulator written in Zig with native splits, tabs, ligatures, and zero-config defaults.",
    },
    StorefrontProfile {
        package: "github-cli",
        oem_icon: "github",
        developer: "GitHub",
        description: "Official GitHub command-line tool bringing pull requests, issues, Actions runs, releases, and code reviews directly into your terminal workflow.",
    },
    StorefrontProfile {
        package: "docker",
        oem_icon: "docker-desktop",
        developer: "Docker, Inc.",
        description: "Industry-standard container engine and CLI for building reproducible images, running isolated dev stacks, and shipping cloud-native services.",
    },
    StorefrontProfile {
        package: "openai-codex",
        oem_icon: "utilities-terminal-symbolic",
        developer: "OpenAI",
        description: "Official OpenAI terminal coding agent that reads your repository, edits files, runs tests in a sandbox, and ships verified changes right from your shell.",
    },
    // Expanded Gaming
    StorefrontProfile {
        package: "prismlauncher",
        oem_icon: "org.prismlauncher.PrismLauncher",
        developer: "Prism Launcher Team",
        description: "Open-source Minecraft launcher featuring isolated instances, built-in Modrinth and CurseForge modpack downloads, custom Java runtimes, and GameMode integration.",
    },
    StorefrontProfile {
        package: "mangohud",
        oem_icon: "goverlay",
        developer: "flightlessmango",
        description: "Lightweight Vulkan and OpenGL performance overlay displaying real-time FPS, 1% lows, frametime graphs, GPU/CPU thermals, and frame-rate limiting.",
    },
    StorefrontProfile {
        package: "goverlay",
        oem_icon: "goverlay",
        developer: "benjamimgois",
        description: "Visual configuration dashboard for MangoHud, vkBasalt, and ReplaySorcery — customize FPS HUD layouts, hotkeys, and post-processing shaders without editing config files.",
    },
    StorefrontProfile {
        package: "retroarch",
        oem_icon: "retroarch",
        developer: "Libretro Team",
        description: "Unified libretro frontend for classic consoles and arcades featuring Vulkan CRT shaders, zero-latency run-ahead, save states, RetroAchievements, and rollback netplay.",
    },
    StorefrontProfile {
        package: "dolphin-emu",
        oem_icon: "dolphin-emu",
        developer: "Dolphin Team",
        description: "High-precision GameCube and Wii emulator with Vulkan 4K upscaling, HD texture packs, native GameCube adapter support, and rock-solid netplay.",
    },
    StorefrontProfile {
        package: "ppsspp",
        oem_icon: "ppsspp",
        developer: "Henrik Rydgård",
        description: "Blazing-fast PlayStation Portable emulator rendering classic titles in crisp HD widescreen over Vulkan with anisotropic filtering, save states, and texture upscaling.",
    },
    // Expanded Utilities & Networking
    StorefrontProfile {
        package: "tailscale",
        oem_icon: "network-vpn-symbolic",
        developer: "Tailscale Inc.",
        description: "Zero-config WireGuard mesh VPN that securely links your laptops, desktops, servers, and phones across NAT and firewalls with MagicDNS and Taildrop.",
    },
    StorefrontProfile {
        package: "proton-vpn-gtk-app",
        oem_icon: "proton-vpn-logo",
        developer: "Proton AG",
        description: "Swiss-audited open-source privacy VPN with WireGuard acceleration, Secure Core multi-hop servers, NetShield ad-blocking, and a permanent kill switch.",
    },
    StorefrontProfile {
        package: "qbittorrent",
        oem_icon: "qbittorrent",
        developer: "qBittorrent Project",
        description: "Fast, lightweight, 100% ad-free BitTorrent client with sequential downloading, integrated search plugins, RSS automation, and VPN interface binding.",
    },
    StorefrontProfile {
        package: "remmina",
        oem_icon: "remmina",
        developer: "Remmina Project",
        description: "Multi-protocol remote desktop client supporting RDP, VNC, SPICE, and SSH tunnels with dynamic HiDPI resolution scaling and GNOME Keyring credential storage.",
    },
    StorefrontProfile {
        package: "virt-manager",
        oem_icon: "virt-manager",
        developer: "libvirt / Red Hat",
        description: "Full-featured desktop interface for managing QEMU/KVM virtual machines with hardware-accelerated SPICE graphics, GPU passthrough, snapshots, and virtual networks.",
    },
    StorefrontProfile {
        package: "wireshark-qt",
        oem_icon: "wireshark",
        developer: "Wireshark Foundation",
        description: "The world's foremost network protocol analyzer for deep live packet capture, TLS inspection, display filter expressions, and latency troubleshooting.",
    },
    // Official Vendor Direct (Zero Pinned Versions)
    StorefrontProfile {
        package: "claude-code",
        oem_icon: "utilities-terminal-symbolic",
        developer: "Anthropic",
        description: "Official Anthropic agentic coding CLI installed directly from Anthropic's SHA-256 verified release channel — understands entire codebases, edits across files, runs tests, and ships PRs.",
    },
    StorefrontProfile {
        package: "antigravity",
        oem_icon: "utilities-terminal-symbolic",
        developer: "Google DeepMind",
        description: "Official Google DeepMind Antigravity terminal coding assistant (agy) installed directly from Google's SHA-512 verified release channel for autonomous engineering and research.",
    },
    StorefrontProfile {
        package: "cursor",
        oem_icon: "cursor",
        developer: "Anysphere",
        description: "AI-native code editor built on VS Code installed directly from Cursor's official Linux release channel with Composer multi-file editing, Tab autocomplete, and full extension compatibility.",
    },
    StorefrontProfile {
        package: "vscode",
        oem_icon: "code",
        developer: "Microsoft",
        description: "Official Microsoft Visual Studio Code installed directly from Microsoft's SHA-256 verified Linux update API with full Extension Marketplace, Remote SSH, and Dev Containers.",
    },
    // Native Google Chrome from the [neodesk] repository
    StorefrontProfile {
        package: "google-chrome",
        oem_icon: "google-chrome",
        developer: "Google LLC",
        description: "Official Google Chrome desktop browser installed natively from the NeoDesk repository with full Google account sync, DRM streaming, hardware video acceleration, and Chrome Web Store extensions.",
    },
    // Verified Flathub Sandboxed Apps
    StorefrontProfile {
        package: "com.brave.Browser",
        oem_icon: "brave-browser",
        developer: "Brave Software",
        description: "Fast Chromium-based web browser delivered via verified Flathub with built-in Shields blocking ads, cross-site trackers, and browser fingerprinting out of the box.",
    },
    StorefrontProfile {
        package: "com.slack.Slack",
        oem_icon: "slack",
        developer: "Slack Technologies",
        description: "Team messaging, channels, huddles, and workflow integrations packaged as a clean sandboxed Flathub desktop app with zero system dependencies.",
    },
    StorefrontProfile {
        package: "us.zoom.Zoom",
        oem_icon: "zoom-desktop",
        developer: "Zoom Communications",
        description: "HD video conferencing, webinars, breakout rooms, and PipeWire Wayland screen sharing packaged cleanly via verified Flathub.",
    },
    StorefrontProfile {
        package: "com.heroicgameslauncher.hgl",
        oem_icon: "heroic",
        developer: "Heroic Games Launcher Team",
        description: "Open-source launcher for Epic Games Store, GOG, and Amazon Games with cloud saves, controller support, and MangoHud integration.",
    },
    StorefrontProfile {
        package: "com.usebottles.bottles",
        oem_icon: "com.usebottles.bottles",
        developer: "Bottles Developers",
        description: "Application environment manager with pre-tuned Gaming and Application spaces, automatic dependency setup, and instant snapshots.",
    },
    StorefrontProfile {
        package: "net.pcsx2.PCSX2",
        oem_icon: "net.pcsx2.PCSX2",
        developer: "PCSX2 Team",
        description: "Vulkan-accelerated PlayStation 2 system runtime with 4K internal upscaling, widescreen patches, texture replacement, and full DualSense/Xbox controller support.",
    },
    StorefrontProfile {
        package: "net.rpcs3.RPCS3",
        oem_icon: "net.rpcs3.RPCS3",
        developer: "RPCS3 Team",
        description: "Open-source Vulkan PlayStation 3 system runtime with asynchronous shader compilation, unlocked frame rates, and NeoDesk Game Mode integration.",
    },
    StorefrontProfile {
        package: "info.cemu.Cemu",
        oem_icon: "info.cemu.Cemu",
        developer: "Cemu Team",
        description: "High-performance Vulkan Wii U system runtime with 4K graphic packs, motion controls, and instant shader compilation.",
    },
    StorefrontProfile {
        package: "app.ryujinx.Ryujinx",
        oem_icon: "app.ryujinx.Ryujinx",
        developer: "Ryujinx Community",
        description: "Vulkan-accelerated Nintendo Switch system runtime with HD upscaling, docked/handheld modes, and clean NeoDesk firmware vault integration.",
    },
    StorefrontProfile {
        package: "com.core447.StreamController",
        oem_icon: "com.core447.StreamController",
        developer: "Core447 (StreamController Team)",
        description: "Native Linux control app for Elgato Stream Deck hardware featuring customizable LCD keys, dial pages, OBS Studio & PipeWire plugins, and built-in NeoDesk HID udev integration.",
    },
    StorefrontProfile {
        package: "battle-net",
        oem_icon: "org.neodesk.Games",
        developer: "Blizzard Entertainment (via NeoDesk)",
        description: "Official Blizzard Battle.net PC storefront installed in one click with isolated game storage, hardware Vulkan acceleration, and NeoDesk Game Mode.",
    },
    StorefrontProfile {
        package: "epic-games-store",
        oem_icon: "org.neodesk.Games",
        developer: "Epic Games (via NeoDesk)",
        description: "Official Epic Games Store PC client installed in one click with pre-tuned graphics flags, Vulkan acceleration, and isolated library storage.",
    },
    StorefrontProfile {
        package: "ea-app",
        oem_icon: "org.neodesk.Games",
        developer: "Electronic Arts (via NeoDesk)",
        description: "Official EA App PC storefront for EA Play, Mass Effect, Star Wars Jedi, and The Sims with automatic Visual C++ runtime provisioning.",
    },
    StorefrontProfile {
        package: "ubisoft-connect",
        oem_icon: "org.neodesk.Games",
        developer: "Ubisoft (via NeoDesk)",
        description: "Official Ubisoft Connect client for Assassin's Creed, Far Cry, and Rainbow Six with isolated storage and non-destructive runtime repair.",
    },
    StorefrontProfile {
        package: "gog-galaxy",
        oem_icon: "org.neodesk.Games",
        developer: "GOG (via NeoDesk)",
        description: "Official DRM-free GOG Galaxy PC client with cloud saves, achievements, and offline installer support.",
    },
    StorefrontProfile {
        package: "rockstar-launcher",
        oem_icon: "org.neodesk.Games",
        developer: "Rockstar Games (via NeoDesk)",
        description: "Official Rockstar Games Launcher for Grand Theft Auto V and Red Dead Redemption 2 with hardware Vulkan tuning.",
    },
    StorefrontProfile {
        package: "amazon-games",
        oem_icon: "org.neodesk.Games",
        developer: "Amazon Games (via NeoDesk)",
        description: "Official Amazon Games and Prime Gaming PC client installed in one click inside an isolated NeoDesk game library.",
    },
    StorefrontProfile {
        package: "star-citizen",
        oem_icon: "org.neodesk.Games",
        developer: "Cloud Imperium Games (via NeoDesk)",
        description: "Official Roberts Space Industries (RSI) Launcher paired with NeoDesk's high-memory tuning and low-latency game scheduling.",
    },
    StorefrontProfile {
        package: "hoyoplay",
        oem_icon: "org.neodesk.Games",
        developer: "HoYoverse (via NeoDesk)",
        description: "Official HoYoPlay unified launcher for Genshin Impact, Honkai: Star Rail, and Zenless Zone Zero with automatic runtime provisioning.",
    },
    StorefrontProfile {
        package: "wargaming-center",
        oem_icon: "org.neodesk.Games",
        developer: "Wargaming.net (via NeoDesk)",
        description: "Isolated NeoDesk setup for Wargaming.net Game Center (World of Tanks, World of Warships) using your official installer.",
    },
    StorefrontProfile {
        package: "itch-io",
        oem_icon: "org.neodesk.Games",
        developer: "itch.io (Native Linux)",
        description: "Official native Linux desktop client for itch.io independent games, downloaded and installed directly into user space.",
    },
    StorefrontProfile {
        package: "com.getpostman.Postman",
        oem_icon: "postman",
        developer: "Postman, Inc.",
        description: "Complete API development platform for building, testing, mocking, and documenting REST, GraphQL, gRPC, and WebSocket endpoints.",
    },
    StorefrontProfile {
        package: "com.jetbrains.PyCharm-Community",
        oem_icon: "pycharm-community",
        developer: "JetBrains",
        description: "Intelligent Python IDE from JetBrains with deep static analysis, visual debugger, pytest runner, virtual environment management, and Git integration.",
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
        const FORBIDDEN: &[&str] = &[
            "wine",
            "proton",
            "darling",
            "darlingserver",
            "winetricks",
            "dxvk",
            "vkd3d",
            "prefix",
            "scx_lavd",
            "vm.max_map_count",
        ];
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
            let hay = prof.description.to_ascii_lowercase();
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
