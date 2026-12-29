// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic PCI GPU driver selection (including `[multilib]` `lib32-` gaming packages)
//! and curated optional app bundles installed in parallel while the base OS unpacks.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use neodesk_core::nvidia::{
    NvidiaDriverBranch, detect_nvidia_gpus_in, driver_packages as nvidia_driver_packages, required_driver_branch,
};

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
///
/// Defaults NVIDIA entries to [`NvidiaDriverBranch::OpenModern`]; use
/// [`gpu_driver_packages_with_nvidia`] or [`gpu_driver_packages_for_sysfs`] when exact PCI device
/// IDs are available so Maxwell/Pascal/Volta GPUs (e.g. GTX 1080 Ti) receive `nvidia-580xx-*`
/// and pre-Maxwell GPUs receive Mesa Nouveau.
#[must_use]
pub fn gpu_driver_packages(vendors: &[GpuVendor]) -> Vec<&'static str> {
    let nvidia_branch = vendors.contains(&GpuVendor::Nvidia).then_some(NvidiaDriverBranch::OpenModern);
    gpu_driver_packages_with_nvidia(vendors, nvidia_branch)
}

/// Return the optimal Arch + `[multilib]` + `[neodesk]` driver packages for `vendors` and an
/// exact [`NvidiaDriverBranch`] (classified from PCI device IDs via `neodesk_core::nvidia`).
#[must_use]
pub fn gpu_driver_packages_with_nvidia(
    vendors: &[GpuVendor],
    nvidia_branch: Option<NvidiaDriverBranch>,
) -> Vec<&'static str> {
    let mut pkgs = BTreeSet::from([
        "mesa",
        "lib32-mesa",
        "ocl-icd",
        "lib32-ocl-icd",
        "opencl-mesa-neodesk",
        "lib32-opencl-mesa",
        "vulkan-icd-loader",
        "lib32-vulkan-icd-loader",
        "vulkan-swrast",
        "lib32-vulkan-swrast",
    ]);
    let hybrid_igpu = vendors.contains(&GpuVendor::Intel) || vendors.contains(&GpuVendor::Amd);
    for vendor in vendors {
        match vendor {
            GpuVendor::Amd => {
                // `mesa` already provides VA-API (`libva-mesa-driver`) in Arch Mesa 25+/26+.
                pkgs.extend(["vulkan-radeon", "lib32-vulkan-radeon"]);
            }
            GpuVendor::Intel => {
                pkgs.extend(["vulkan-intel", "lib32-vulkan-intel", "intel-media-driver", "intel-compute-runtime"]);
            }
            GpuVendor::Nvidia => {
                let branch = nvidia_branch.unwrap_or(NvidiaDriverBranch::OpenModern);
                pkgs.extend(nvidia_driver_packages(branch, hybrid_igpu));
            }
        }
    }
    pkgs.into_iter().collect()
}

/// Inspect `sysfs_pci` (`/sys/bus/pci/devices`) and return the exact generation-aware driver
/// packages for every connected GPU (including `nvidia-580xx-*` for Pascal/Maxwell/Volta cards
/// such as GTX 1080 Ti and `nvidia-open-dkms` for Turing/Ampere/Ada/Blackwell).
#[must_use]
pub fn gpu_driver_packages_for_sysfs(sysfs_pci: &Path) -> Vec<&'static str> {
    let vendors = detect_gpus_in(sysfs_pci);
    let nv_gpus = detect_nvidia_gpus_in(sysfs_pci);
    let nv_branch = required_driver_branch(&nv_gpus);
    gpu_driver_packages_with_nvidia(&vendors, nv_branch)
}

/// Human-readable description of the built-in hardware video acceleration stack for `vendors`.
#[must_use]
pub fn media_codec_summary(vendors: &[GpuVendor]) -> String {
    let mut hw = Vec::new();
    for v in vendors {
        match v {
            GpuVendor::Intel => hw.push("Intel VA-API (intel-media-driver)"),
            GpuVendor::Amd => hw.push("AMD Radeon VA-API (Mesa)"),
            GpuVendor::Nvidia => hw.push("NVIDIA NVDEC VA-API (libva-nvidia-driver)"),
        }
    }
    let accel = if hw.is_empty() { "Universal Mesa VA-API".to_owned() } else { hw.join(" + ") };
    format!(
        "Pre-installed automatically: H.264, HEVC/H.265, AV1, AAC, FLAC, MP3, HEIF/AVIF/JPEG XL, DVD playback, Windows media playback, and {accel}."
    )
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
        summary: "Steam, Prism Launcher, Gamescope, MangoHud, GameMode, Discord, OBS Studio, and emulators",
        packages: &[
            "steam",
            "umu-launcher",
            "innoextract",
            "prismlauncher",
            "gamescope",
            "discord",
            "obs-studio",
            "mangohud",
            "goverlay",
            "gamemode",
            "retroarch",
            "dolphin-emu",
        ],
        apps: &[
            AppOption { package: "steam", label: "Steam" },
            AppOption { package: "umu-launcher", label: "Windows Game Compatibility Engine" },
            AppOption { package: "innoextract", label: "GOG / Inno Installer Extractor" },
            AppOption { package: "prismlauncher", label: "Prism Launcher (Minecraft)" },
            AppOption { package: "gamescope", label: "Gamescope Microcompositor" },
            AppOption { package: "discord", label: "Discord" },
            AppOption { package: "obs-studio", label: "OBS Studio" },
            AppOption { package: "mangohud", label: "MangoHud (FPS Overlay)" },
            AppOption { package: "goverlay", label: "GOverlay" },
            AppOption { package: "gamemode", label: "Feral GameMode" },
            AppOption { package: "retroarch", label: "RetroArch" },
            AppOption { package: "dolphin-emu", label: "Dolphin Emulator" },
        ],
    },
    AppBundle {
        id: "productivity",
        title: "Productivity & Office",
        summary: "LibreOffice, OST (Microsoft Teams), Obsidian, Thunderbird, Bitwarden, Nextcloud, and more",
        packages: &[
            "libreoffice-fresh",
            "ost-bin",
            "obsidian",
            "thunderbird",
            "bitwarden",
            "keepassxc",
            "nextcloud-client",
            "xournalpp",
            "calibre",
            "syncthing",
        ],
        apps: &[
            AppOption { package: "libreoffice-fresh", label: "LibreOffice Suite" },
            AppOption { package: "ost-bin", label: "OST (Microsoft Teams)" },
            AppOption { package: "obsidian", label: "Obsidian" },
            AppOption { package: "thunderbird", label: "Thunderbird Mail" },
            AppOption { package: "bitwarden", label: "Bitwarden" },
            AppOption { package: "keepassxc", label: "KeePassXC" },
            AppOption { package: "nextcloud-client", label: "Nextcloud Desktop" },
            AppOption { package: "xournalpp", label: "Xournal++ (PDF & Notes)" },
            AppOption { package: "calibre", label: "Calibre" },
            AppOption { package: "syncthing", label: "Syncthing" },
        ],
    },
    AppBundle {
        id: "creative",
        title: "Creative Studio",
        summary: "GIMP, Krita, Inkscape, darktable, Blender, Kdenlive, Shotcut, Audacity, Ardour, and Godot",
        packages: &[
            "gimp",
            "krita",
            "inkscape",
            "darktable",
            "blender",
            "kdenlive",
            "shotcut",
            "audacity",
            "ardour",
            "handbrake",
            "godot",
        ],
        apps: &[
            AppOption { package: "gimp", label: "GIMP" },
            AppOption { package: "krita", label: "Krita" },
            AppOption { package: "inkscape", label: "Inkscape" },
            AppOption { package: "darktable", label: "darktable (RAW Photo)" },
            AppOption { package: "blender", label: "Blender" },
            AppOption { package: "kdenlive", label: "Kdenlive" },
            AppOption { package: "shotcut", label: "Shotcut" },
            AppOption { package: "audacity", label: "Audacity" },
            AppOption { package: "ardour", label: "Ardour (DAW)" },
            AppOption { package: "handbrake", label: "HandBrake" },
            AppOption { package: "godot", label: "Godot Engine" },
        ],
    },
    AppBundle {
        id: "devtools",
        title: "Developer Tools",
        summary: "Git, GitHub CLI, Rust, Python/uv, Node.js, Go, Java, Docker, Zed, Code - OSS, Vim, Neovim, and Codex",
        packages: &[
            "git",
            "github-cli",
            "base-devel",
            "cmake",
            "clang",
            "rustup",
            "python",
            "uv",
            "nodejs",
            "npm",
            "go",
            "jdk-openjdk",
            "docker",
            "docker-compose",
            "podman",
            "zed",
            "code",
            "vim",
            "neovim",
            "ghostty",
            "openai-codex",
        ],
        apps: &[
            AppOption { package: "git", label: "Git" },
            AppOption { package: "github-cli", label: "GitHub CLI (gh)" },
            AppOption { package: "base-devel", label: "C/C++ Build Tools" },
            AppOption { package: "cmake", label: "CMake" },
            AppOption { package: "clang", label: "Clang / LLVM" },
            AppOption { package: "rustup", label: "Rust (rustup)" },
            AppOption { package: "python", label: "Python" },
            AppOption { package: "uv", label: "uv (Python Package Manager)" },
            AppOption { package: "nodejs", label: "Node.js" },
            AppOption { package: "npm", label: "npm" },
            AppOption { package: "go", label: "Go" },
            AppOption { package: "jdk-openjdk", label: "OpenJDK (Java)" },
            AppOption { package: "docker", label: "Docker" },
            AppOption { package: "docker-compose", label: "Docker Compose" },
            AppOption { package: "podman", label: "Podman" },
            AppOption { package: "zed", label: "Zed Editor" },
            AppOption { package: "code", label: "Code - OSS (VS Code)" },
            AppOption { package: "vim", label: "Vim" },
            AppOption { package: "neovim", label: "Neovim" },
            AppOption { package: "ghostty", label: "Ghostty Terminal" },
            AppOption { package: "openai-codex", label: "OpenAI Codex CLI" },
        ],
    },
    AppBundle {
        id: "browsers",
        title: "Browsers & Communication",
        summary: "Google Chrome, Chromium, Firefox, Vivaldi, Tor Browser, Signal, Telegram, and Element",
        packages: &[
            "google-chrome",
            "chromium",
            "firefox",
            "vivaldi",
            "torbrowser-launcher",
            "signal-desktop",
            "telegram-desktop",
            "element-desktop",
        ],
        apps: &[
            AppOption { package: "google-chrome", label: "Google Chrome" },
            AppOption { package: "chromium", label: "Chromium" },
            AppOption { package: "firefox", label: "Firefox" },
            AppOption { package: "vivaldi", label: "Vivaldi" },
            AppOption { package: "torbrowser-launcher", label: "Tor Browser" },
            AppOption { package: "signal-desktop", label: "Signal" },
            AppOption { package: "telegram-desktop", label: "Telegram" },
            AppOption { package: "element-desktop", label: "Element (Matrix)" },
        ],
    },
    AppBundle {
        id: "media",
        title: "Media & Streaming",
        summary: "VLC, mpv, Spotify, and Strawberry music player",
        packages: &["vlc", "mpv", "spotify-launcher", "strawberry"],
        apps: &[
            AppOption { package: "vlc", label: "VLC Media Player" },
            AppOption { package: "mpv", label: "mpv" },
            AppOption { package: "spotify-launcher", label: "Spotify" },
            AppOption { package: "strawberry", label: "Strawberry Music Player" },
        ],
    },
    AppBundle {
        id: "utilities",
        title: "Networking & Utilities",
        summary: "Tailscale, Proton VPN, qBittorrent, Remmina, Virtual Machine Manager, Wireshark, GParted, and btop++",
        packages: &[
            "tailscale",
            "proton-vpn-gtk-app",
            "qbittorrent",
            "remmina",
            "virt-manager",
            "wireshark-qt",
            "gparted",
            "btop",
        ],
        apps: &[
            AppOption { package: "tailscale", label: "Tailscale VPN" },
            AppOption { package: "proton-vpn-gtk-app", label: "Proton VPN" },
            AppOption { package: "qbittorrent", label: "qBittorrent" },
            AppOption { package: "remmina", label: "Remmina (Remote Desktop)" },
            AppOption { package: "virt-manager", label: "Virtual Machine Manager" },
            AppOption { package: "wireshark-qt", label: "Wireshark" },
            AppOption { package: "gparted", label: "GParted" },
            AppOption { package: "btop", label: "btop++" },
        ],
    },
    AppBundle {
        id: "pentest",
        title: "Penetration Testing & Security",
        summary: "Nmap, Metasploit, OWASP ZAP, Wireshark, Aircrack-ng, Hashcat, John, Hydra, sqlmap, mitmproxy, and more",
        packages: &[
            "nmap",
            "masscan",
            "wireshark-qt",
            "tcpdump",
            "metasploit",
            "exploitdb",
            "zaproxy",
            "mitmproxy",
            "nikto",
            "sqlmap",
            "gobuster",
            "ettercap",
            "aircrack-ng",
            "wifite",
            "bettercap",
            "kismet",
            "hashcat",
            "john",
            "hydra",
            "impacket",
            "lynis",
            "trivy",
            "proxychains-ng",
            "socat",
            "openbsd-netcat",
        ],
        apps: &[
            AppOption { package: "nmap", label: "Nmap (Network Scanner)" },
            AppOption { package: "masscan", label: "Masscan (High-Speed Port Scanner)" },
            AppOption { package: "wireshark-qt", label: "Wireshark (Packet Analyzer)" },
            AppOption { package: "tcpdump", label: "tcpdump (CLI Packet Capture)" },
            AppOption { package: "metasploit", label: "Metasploit Framework" },
            AppOption { package: "exploitdb", label: "Exploit-DB / SearchSploit" },
            AppOption { package: "zaproxy", label: "OWASP ZAP (Web Security Scanner)" },
            AppOption { package: "mitmproxy", label: "mitmproxy (HTTPS Intercept Proxy)" },
            AppOption { package: "nikto", label: "Nikto (Web Server Scanner)" },
            AppOption { package: "sqlmap", label: "sqlmap (SQL Injection Testing)" },
            AppOption { package: "gobuster", label: "Gobuster (Directory & DNS Discovery)" },
            AppOption { package: "ettercap", label: "Ettercap (LAN Sniffing & Auditing)" },
            AppOption { package: "aircrack-ng", label: "Aircrack-ng (Wi-Fi Auditing Suite)" },
            AppOption { package: "wifite", label: "Wifite (Automated Wireless Auditor)" },
            AppOption { package: "bettercap", label: "Bettercap (Network & MITM Framework)" },
            AppOption { package: "kismet", label: "Kismet (Wireless Sniffer & WIDS)" },
            AppOption { package: "hashcat", label: "Hashcat (GPU Password Recovery)" },
            AppOption { package: "john", label: "John the Ripper" },
            AppOption { package: "hydra", label: "THC-Hydra (Network Login Auditor)" },
            AppOption { package: "impacket", label: "Impacket (Network Protocol Toolkit)" },
            AppOption { package: "lynis", label: "Lynis (System Security Auditor)" },
            AppOption { package: "trivy", label: "Trivy (Vulnerability Scanner)" },
            AppOption { package: "proxychains-ng", label: "ProxyChains-NG" },
            AppOption { package: "socat", label: "Socat (Multipurpose Relay)" },
            AppOption { package: "openbsd-netcat", label: "OpenBSD Netcat" },
        ],
    },
    AppBundle {
        id: "reversing",
        title: "Reverse Engineering",
        summary: "Ghidra, Rizin + Cutter, radare2 + Iaito, GDB + pwndbg, LLDB, bpftrace, Binwalk, JADX, Pwntools, YARA, and QEMU",
        packages: &[
            "ghidra",
            "rizin",
            "rz-cutter",
            "radare2",
            "iaito",
            "gdb",
            "pwndbg",
            "lldb",
            "bpftrace",
            "strace",
            "ltrace",
            "valgrind",
            "binwalk",
            "jadx",
            "yara",
            "sleuthkit",
            "python-pwntools",
            "ropper",
            "capstone",
            "checksec",
            "patchelf",
            "elfutils",
            "binutils",
            "hexyl",
            "ghex",
            "qemu-full",
            "qemu-user",
            "android-tools",
        ],
        apps: &[
            AppOption { package: "ghidra", label: "Ghidra (NSA Reverse Engineering Suite)" },
            AppOption { package: "rizin", label: "Rizin (Reverse Engineering Framework)" },
            AppOption { package: "rz-cutter", label: "Cutter (Rizin Graphical RE Platform)" },
            AppOption { package: "radare2", label: "radare2 (CLI Disassembler & RE)" },
            AppOption { package: "iaito", label: "Iaito (radare2 GUI)" },
            AppOption { package: "gdb", label: "GDB (GNU Debugger)" },
            AppOption { package: "pwndbg", label: "pwndbg (GDB/LLDB RE Plugin)" },
            AppOption { package: "lldb", label: "LLDB (LLVM Debugger)" },
            AppOption { package: "bpftrace", label: "bpftrace (Dynamic eBPF Tracer)" },
            AppOption { package: "strace", label: "strace (Syscall Tracer)" },
            AppOption { package: "ltrace", label: "ltrace (Library Call Tracer)" },
            AppOption { package: "valgrind", label: "Valgrind (Memory & Call Profiler)" },
            AppOption { package: "binwalk", label: "Binwalk (Firmware Analysis)" },
            AppOption { package: "jadx", label: "JADX (Dex / APK Decompiler)" },
            AppOption { package: "yara", label: "YARA (Malware & Pattern Rules)" },
            AppOption { package: "sleuthkit", label: "The Sleuth Kit (Forensics)" },
            AppOption { package: "python-pwntools", label: "Pwntools (Binary Exploitation Toolkit)" },
            AppOption { package: "ropper", label: "Ropper (ROP Gadget Finder)" },
            AppOption { package: "capstone", label: "Capstone (Multi-Arch Disassembler)" },
            AppOption { package: "checksec", label: "checksec (Binary Hardening Checker)" },
            AppOption { package: "patchelf", label: "PatchELF (ELF Dynamic Editor)" },
            AppOption { package: "elfutils", label: "elfutils (ELF Inspection Tools)" },
            AppOption { package: "binutils", label: "GNU Binutils (objdump / readelf)" },
            AppOption { package: "hexyl", label: "hexyl (Terminal Hex Viewer)" },
            AppOption { package: "ghex", label: "GHex (Graphical Hex Editor)" },
            AppOption { package: "qemu-full", label: "QEMU Full (Multi-Arch Emulation)" },
            AppOption { package: "qemu-user", label: "QEMU User-Mode (Cross-Arch Execution)" },
            AppOption { package: "android-tools", label: "Android Platform Tools (ADB / Fastboot)" },
        ],
    },
    AppBundle {
        id: "consoles",
        title: "Console & Retro Systems (Native ROM Support)",
        summary: "RetroArch, all official Arch console cores (NES, SNES, N64, GameCube/Wii, GB/GBA, DS, PS1/PS2/PSP, Genesis, Saturn, Dreamcast, PCE, Arcade), Dolphin, mGBA, PPSSPP, Ares, Mednafen, MAME, DOSBox, and ScummVM",
        packages: &[
            "retroarch",
            "libretro-core-info",
            "libretro-shaders-slang",
            "libretro-mesen",
            "libretro-nestopia",
            "libretro-bsnes",
            "libretro-snes9x",
            "libretro-mupen64plus-next",
            "libretro-dolphin",
            "libretro-mgba",
            "libretro-sameboy",
            "libretro-melonds",
            "libretro-beetle-psx-hw",
            "libretro-play",
            "libretro-ppsspp",
            "libretro-genesis-plus-gx",
            "libretro-picodrive",
            "libretro-kronos",
            "libretro-flycast",
            "libretro-beetle-pce",
            "libretro-beetle-supergrafx",
            "libretro-mame",
            "libretro-scummvm",
            "dolphin-emu",
            "mgba-qt",
            "ppsspp",
            "ares-emu",
            "mednafen",
            "mame",
            "scummvm",
            "dosbox",
            "vice",
            "fs-uae",
        ],
        apps: &[
            AppOption { package: "retroarch", label: "RetroArch (Multi-System Core Engine)" },
            AppOption { package: "libretro-core-info", label: "Console Core Metadata" },
            AppOption { package: "libretro-shaders-slang", label: "CRT & Handheld Visual Shaders" },
            AppOption { package: "libretro-mesen", label: "NES / Famicom Core (Mesen)" },
            AppOption { package: "libretro-nestopia", label: "NES Backup Core (Nestopia)" },
            AppOption { package: "libretro-bsnes", label: "Super Nintendo Core (bsnes)" },
            AppOption { package: "libretro-snes9x", label: "Super Nintendo Core (Snes9x)" },
            AppOption { package: "libretro-mupen64plus-next", label: "Nintendo 64 Core (Mupen64Plus-Next)" },
            AppOption { package: "libretro-dolphin", label: "GameCube & Wii Core (Dolphin)" },
            AppOption { package: "libretro-mgba", label: "Game Boy Advance Core (mGBA)" },
            AppOption { package: "libretro-sameboy", label: "Game Boy / GBC Core (SameBoy)" },
            AppOption { package: "libretro-melonds", label: "Nintendo DS Core (melonDS)" },
            AppOption { package: "libretro-beetle-psx-hw", label: "PlayStation 1 Core (Beetle PSX HW)" },
            AppOption { package: "libretro-play", label: "PlayStation 2 Core (Play!)" },
            AppOption { package: "libretro-ppsspp", label: "PlayStation Portable Core (PPSSPP)" },
            AppOption { package: "libretro-genesis-plus-gx", label: "Sega Master System / Genesis / CD Core" },
            AppOption { package: "libretro-picodrive", label: "Sega 32X / Genesis Core (PicoDrive)" },
            AppOption { package: "libretro-kronos", label: "Sega Saturn Core (Kronos)" },
            AppOption { package: "libretro-flycast", label: "Sega Dreamcast Core (Flycast)" },
            AppOption { package: "libretro-beetle-pce", label: "PC Engine / TurboGrafx-16 Core" },
            AppOption { package: "libretro-beetle-supergrafx", label: "PC Engine SuperGrafx Core" },
            AppOption { package: "libretro-mame", label: "Arcade Core (MAME)" },
            AppOption { package: "libretro-scummvm", label: "Classic Adventures Core (ScummVM)" },
            AppOption { package: "dolphin-emu", label: "Dolphin Standalone (GameCube & Wii)" },
            AppOption { package: "mgba-qt", label: "mGBA Standalone (GB / GBC / GBA)" },
            AppOption { package: "ppsspp", label: "PPSSPP Standalone (PSP)" },
            AppOption { package: "ares-emu", label: "ares Multi-System Runtime" },
            AppOption { package: "mednafen", label: "Mednafen (Lynx, Virtual Boy, WonderSwan, NGP, Saturn)" },
            AppOption { package: "mame", label: "MAME Standalone Arcade" },
            AppOption { package: "scummvm", label: "ScummVM Standalone" },
            AppOption { package: "dosbox", label: "DOSBox (MS-DOS)" },
            AppOption { package: "vice", label: "VICE (Commodore 64)" },
            AppOption { package: "fs-uae", label: "FS-UAE (Commodore Amiga)" },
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
            "nvidia-prime",
            "lib32-vulkan-icd-loader",
            "vulkan-swrast",
            "lib32-vulkan-swrast",
        ] {
            assert!(pkgs.contains(&expected), "missing driver package {expected}");
        }
        // Machines without a hardware Vulkan GPU (e.g. Hyper-V VMs) still get software Vulkan fallback.
        let vm_pkgs = gpu_driver_packages(&[]);
        assert!(vm_pkgs.contains(&"vulkan-swrast"));
        assert!(vm_pkgs.contains(&"lib32-vulkan-swrast"));
    }

    #[test]
    fn selects_nvidia_580xx_automatically_for_pascal_gtx_1080_ti() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let gpu = tmp.path().join("0000:01:00.0");
        fs::create_dir_all(&gpu).expect("mkdir");
        fs::write(gpu.join("class"), "0x030000\n").expect("class");
        fs::write(gpu.join("vendor"), "0x10de\n").expect("vendor");
        fs::write(gpu.join("device"), "0x1b06\n").expect("device");

        let pkgs = gpu_driver_packages_for_sysfs(tmp.path());
        for expected in [
            "nvidia-580xx-dkms",
            "nvidia-580xx-utils",
            "lib32-nvidia-580xx-utils",
            "opencl-nvidia-580xx",
            "lib32-opencl-nvidia-580xx",
            "nvidia-580xx-settings",
            "libva-nvidia-driver",
            "egl-wayland",
        ] {
            assert!(pkgs.contains(&expected), "missing 580xx package {expected}: {pkgs:?}");
        }
        assert!(!pkgs.contains(&"nvidia-open-dkms"), "GTX 1080 Ti must never select nvidia-open-dkms");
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
            "openai-codex".to_owned(),
            "zed".to_owned(),
            "not-a-curated-pkg".to_owned(),
        ]);
        let pkgs = collect_selected_packages(&picked);
        assert_eq!(pkgs, vec!["openai-codex", "ost-bin", "steam", "zed"]);
        assert!(packages_for_bundle("browsers").contains(&"google-chrome"));
        assert!(packages_for_bundle("browsers").contains(&"chromium"));
        assert!(packages_for_bundle("productivity").contains(&"ost-bin"));
        assert!(packages_for_bundle("devtools").contains(&"openai-codex"));
        assert!(packages_for_bundle("pentest").contains(&"nmap"));
        assert!(packages_for_bundle("pentest").contains(&"metasploit"));
        assert!(packages_for_bundle("pentest").contains(&"zaproxy"));
        assert!(packages_for_bundle("reversing").contains(&"ghidra"));
        assert!(packages_for_bundle("reversing").contains(&"pwndbg"));
        assert!(packages_for_bundle("reversing").contains(&"binwalk"));
        assert!(packages_for_bundle("consoles").contains(&"retroarch"));
        assert!(packages_for_bundle("consoles").contains(&"libretro-mupen64plus-next"));
        assert!(packages_for_bundle("consoles").contains(&"ares-emu"));
        for bundle in CURATED_BUNDLES {
            assert_eq!(
                bundle.apps.len(),
                bundle.packages.len(),
                "bundle {} apps and packages must stay in sync",
                bundle.id
            );
        }
    }

    #[test]
    fn installer_copy_contains_no_compat_layer_jargon() {
        const FORBIDDEN: &[&str] = &["wine", "proton", "waydroid", "winetricks", "dxvk", "vkd3d", "umu"];
        let codec = media_codec_summary(&[GpuVendor::Intel, GpuVendor::Amd, GpuVendor::Nvidia]).to_ascii_lowercase();
        for term in FORBIDDEN {
            assert!(!codec.contains(term), "media_codec_summary contains forbidden term '{term}': {codec}");
        }
        for bundle in CURATED_BUNDLES {
            let hay = format!("{} {}", bundle.title, bundle.summary).to_ascii_lowercase().replace("proton vpn", "");
            for term in FORBIDDEN {
                assert!(!hay.contains(term), "bundle '{}' contains forbidden term '{term}'", bundle.id);
            }
            for app in bundle.apps {
                if app.package == "proton-vpn-gtk-app" {
                    continue;
                }
                let lbl = app.label.to_ascii_lowercase();
                for term in FORBIDDEN {
                    assert!(!lbl.contains(term), "app '{}' label '{}' contains '{term}'", app.package, app.label);
                }
            }
        }
    }
}
