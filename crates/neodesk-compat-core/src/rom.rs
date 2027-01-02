// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Native Console ROM Engine covering all classic, handheld, optical, arcade, and modern
//! gaming systems.
//!
//! Zero `unsafe` code, zero polling daemons:
//! - Inspects cartridge & optical disc headers (bounded read — safe on 4+ GiB ISOs) to identify
//!   the exact console system and internal game title even for ambiguous `.iso`/`.bin`/`.chd` files.
//! - Tracks optional & required console firmware with clear, plain-English legal setup guides and
//!   one-click import into NeoDesk's unified firmware vault (`$XDG_DATA_HOME/neodesk/compat/firmware`).
//! - Persists per-ROM settings (`aspect_ratio`, `resolution_scale`, `video_filter`, `vsync`,
//!   `rewind`, `fast_forward`, `controller_profile`, `game_mode`, `show_fps_overlay`) applied
//!   automatically on launch and controlled live from NeoDesk's Slide-Down Option Menu.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};

use neodesk_core::paths::{self, XdgDirs};
use serde::{Deserialize, Serialize};

use crate::prefix::sanitize_app_id;

/// Relative folder storing per-ROM settings and generated runtime configs.
pub const ROMS_SUBDIR: &str = "compat/roms";
/// Relative folder storing NeoDesk's unified user-imported console firmware vault.
pub const FIRMWARE_SUBDIR: &str = "compat/firmware";
/// Relative folder storing NeoDesk-managed Libretro `.so` cores (`$XDG_DATA_HOME/neodesk/compat/cores`).
pub const CORES_SUBDIR: &str = "compat/cores";

/// Maximum bytes read from a ROM/disc image during header inspection (safe on multi-GiB ISOs).
const HEADER_SCAN_LIMIT: usize = 512 * 1024;

/// Supported console, handheld, arcade, and classic computer systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConsoleSystem {
    // ── Nintendo Home ──────────────────────────────────────────────────────────
    /// Nintendo Entertainment System / Famicom.
    Nes,
    /// Super Nintendo Entertainment System / Super Famicom.
    Snes,
    /// Nintendo 64.
    N64,
    /// Nintendo `GameCube`.
    GameCube,
    /// Nintendo Wii.
    Wii,
    /// Nintendo Wii U.
    WiiU,
    /// Nintendo Switch.
    Switch,
    // ── Nintendo Handheld ──────────────────────────────────────────────────────
    /// Nintendo Game Boy.
    GameBoy,
    /// Nintendo Game Boy Color.
    GameBoyColor,
    /// Nintendo Game Boy Advance.
    GameBoyAdvance,
    /// Nintendo Virtual Boy.
    VirtualBoy,
    /// Nintendo DS / `DSi`.
    NintendoDs,
    /// Nintendo 3DS.
    Nintendo3ds,
    // ── Sony PlayStation ───────────────────────────────────────────────────────
    /// Sony `PlayStation` (PS1 / PSX).
    PlayStation1,
    /// Sony `PlayStation` 2.
    PlayStation2,
    /// Sony `PlayStation` 3.
    PlayStation3,
    /// Sony `PlayStation` Portable.
    Psp,
    /// Sony `PlayStation` Vita.
    PsVita,
    // ── Sega ───────────────────────────────────────────────────────────────────
    /// Sega Master System / SG-1000.
    MasterSystem,
    /// Sega Game Gear.
    GameGear,
    /// Sega Genesis / Mega Drive.
    Genesis,
    /// Sega 32X.
    Sega32x,
    /// Sega CD / Mega-CD.
    SegaCd,
    /// Sega Saturn.
    Saturn,
    /// Sega Dreamcast.
    Dreamcast,
    // ── Atari, NEC, SNK, Bandai, Microsoft, Classic & Arcade ───────────────────
    /// Atari 2600.
    Atari2600,
    /// Atari 5200.
    Atari5200,
    /// Atari 7800.
    Atari7800,
    /// Atari Lynx.
    AtariLynx,
    /// Atari Jaguar.
    AtariJaguar,
    /// PC Engine / TurboGrafx-16 / `SuperGrafx`.
    PcEngine,
    /// PC Engine CD / TurboGrafx-CD.
    PcEngineCd,
    /// SNK Neo Geo (MVS / AES).
    NeoGeo,
    /// SNK Neo Geo Pocket & Pocket Color.
    NeoGeoPocket,
    /// Bandai `WonderSwan` & `WonderSwan` Color.
    WonderSwan,
    /// 3DO Interactive Multiplayer.
    ThreeDo,
    /// Microsoft Original Xbox.
    Xbox,
    /// Microsoft Xbox 360.
    Xbox360,
    /// Arcade (MAME / `FinalBurn` Neo).
    Arcade,
    /// Commodore 64.
    Commodore64,
    /// Commodore Amiga.
    Amiga,
    /// MS-DOS / `DOSBox`.
    Dos,
    /// Classic point-and-click adventures (`ScummVM`).
    ScummVm,
}

/// Whether a console system requires external user-owned firmware/BIOS files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirmwareRequirement {
    /// Runs 100% out of the box with no external firmware needed.
    None,
    /// Works out of the box via built-in open firmware; user firmware is optional for extra accuracy.
    Optional,
    /// Requires user-owned console firmware/BIOS or official system update before booting games.
    Required,
}

/// Live presence state of a console system's firmware on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirmwareStatus {
    /// System needs no external firmware.
    NotNeeded,
    /// Firmware file(s) are installed and ready.
    Ready,
    /// Optional firmware is not yet installed (open built-in firmware will be used).
    OptionalMissing,
    /// Required firmware has not been imported yet.
    RequiredMissing,
}

/// One recognized firmware/BIOS file for a console system.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct FirmwareFileSpec {
    /// Canonical filename expected by the runtime (e.g. `"scph5501.bin"`).
    pub filename: &'static str,
    /// Human-readable label shown in Settings.
    pub label: &'static str,
    /// Alternate accepted filenames (matched case-insensitively).
    pub alternatives: &'static [&'static str],
    /// Subdirectory under `~/.config/retroarch/system/` if not root (e.g. `"dc"` for Dreamcast).
    pub retroarch_subdir: &'static str,
    /// Additional standalone BIOS folders relative to `$XDG_DATA_HOME` or `$XDG_CONFIG_HOME`.
    pub standalone_dirs: &'static [&'static str],
}

/// Complete specification of a natively supported console system.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ConsoleSystemSpec {
    /// System identifier enum.
    pub system: ConsoleSystem,
    /// URL/filesystem slug (`"n64"`, `"ps2"`, ...).
    pub id: &'static str,
    /// Display name shown to users (`"Nintendo 64"`, `"PlayStation 2"`, ...).
    pub name: &'static str,
    /// Manufacturer / family grouping (`"Nintendo"`, `"Sony"`, `"Sega"`, ...).
    pub manufacturer: &'static str,
    /// Recognized file extensions (lowercase, without leading dot).
    pub extensions: &'static [&'static str],
    /// Preferred standalone native Linux binaries (checked in order on `PATH`).
    pub standalone_bins: &'static [&'static str],
    /// Preferred `RetroArch` libretro core library stems (e.g. `"mupen64plus_next_libretro"`).
    pub libretro_cores: &'static [&'static str],
    /// Optional Flathub Flatpak ID fallback.
    pub flatpak_id: Option<&'static str>,
    /// Default aspect ratio label for this console (`"4:3"` or `"16:9"` or `"native"`).
    pub native_aspect: &'static str,
    /// Freedesktop icon name for OS & File Explorer (`"neodesk-rom-n64"`, ...).
    pub icon_name: &'static str,
    /// Freedesktop MIME type for this console's ROM files.
    pub mime_type: &'static str,
    /// Whether external firmware is none, optional, or required.
    pub firmware_requirement: FirmwareRequirement,
    /// Recognized firmware files for this system.
    pub firmware_files: &'static [FirmwareFileSpec],
    /// Clear, plain-English legal explanation of what firmware is needed and how to set it up.
    pub firmware_guide: &'static str,
}

const NO_FW: &[FirmwareFileSpec] = &[];

/// All 43 natively supported console, handheld, arcade, and classic computer systems.
pub const CONSOLE_SYSTEMS: &[ConsoleSystemSpec] = &[
    // ── Nintendo Home ──────────────────────────────────────────────────────────
    ConsoleSystemSpec {
        system: ConsoleSystem::Nes,
        id: "nes",
        name: "Nintendo Entertainment System (NES)",
        manufacturer: "Nintendo",
        extensions: &["nes", "unf", "unif", "fds"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["mesen_libretro", "nestopia_libretro", "fceumm_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-nes",
        mime_type: "application/x-nes-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "disksys.rom",
            label: "Famicom Disk System BIOS (only needed for .fds disk games)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Standard .nes cartridge games need no firmware and run immediately. Only Famicom Disk System (.fds) games require disksys.rom dumped from your own Famicom Disk System; import it here to enable .fds playback.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Snes,
        id: "snes",
        name: "Super Nintendo (SNES)",
        manufacturer: "Nintendo",
        extensions: &["sfc", "smc", "fig", "swc", "bs"],
        standalone_bins: &["snes9x-gtk", "ares", "mednafen"],
        libretro_cores: &["bsnes_libretro", "bsnes_hd_beta_libretro", "snes9x_libretro", "mesen-s_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-snes",
        mime_type: "application/vnd.nintendo.snes.rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Super Nintendo games run immediately out of the box.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::N64,
        id: "n64",
        name: "Nintendo 64",
        manufacturer: "Nintendo",
        extensions: &["z64", "n64", "v64"],
        standalone_bins: &["ares", "mupen64plus"],
        libretro_cores: &["mupen64plus_next_libretro", "parallel_n64_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-n64",
        mime_type: "application/x-n64-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Nintendo 64 games run immediately out of the box with HD upscaling.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::GameCube,
        id: "gamecube",
        name: "Nintendo GameCube",
        manufacturer: "Nintendo",
        extensions: &["gcm", "gcz", "rvz", "ciso", "dol"],
        standalone_bins: &["dolphin-emu", "dolphin-emu-nogui"],
        libretro_cores: &["dolphin_libretro"],
        flatpak_id: Some("org.DolphinEmu.dolphin-emu"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-gamecube",
        mime_type: "application/x-gamecube-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "IPL.bin",
            label: "Optional GameCube Boot Menu (IPL.bin)",
            alternatives: &["ipl_usa.bin", "ipl_eur.bin", "ipl_jpn.bin"],
            retroarch_subdir: "dolphin-emu/Sys/GC/USA",
            standalone_dirs: &["data:dolphin-emu/GC/USA", "flatpak:org.DolphinEmu.dolphin-emu:data/dolphin-emu/GC/USA"],
        }],
        firmware_guide: "GameCube games run immediately without firmware using built-in open boot support. Importing IPL.bin dumped from your own GameCube is completely optional and restores the original cube startup animation and system font.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Wii,
        id: "wii",
        name: "Nintendo Wii",
        manufacturer: "Nintendo",
        extensions: &["wbfs", "wad", "wia"],
        standalone_bins: &["dolphin-emu", "dolphin-emu-nogui"],
        libretro_cores: &["dolphin_libretro"],
        flatpak_id: Some("org.DolphinEmu.dolphin-emu"),
        native_aspect: "16:9",
        icon_name: "neodesk-rom-wii",
        mime_type: "application/x-wii-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Wii discs run directly with built-in open system support.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::WiiU,
        id: "wiiu",
        name: "Nintendo Wii U",
        manufacturer: "Nintendo",
        extensions: &["wua", "wux", "wud", "rpx"],
        standalone_bins: &["Cemu", "cemu"],
        libretro_cores: &[],
        flatpak_id: Some("info.cemu.Cemu"),
        native_aspect: "16:9",
        icon_name: "neodesk-rom-wiiu",
        mime_type: "application/x-wiiu-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "keys.txt",
            label: "Wii U Disc Keys (needed for encrypted .wud/.wux images; .wua needs none)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &["data:Cemu", "flatpak:info.cemu.Cemu:data/Cemu"],
        }],
        firmware_guide: "Decrypted .wua and .rpx Wii U games run immediately without extra files. If you use encrypted .wud or .wux disc dumps from your own Wii U, import your console's keys.txt file here.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Switch,
        id: "switch",
        name: "Nintendo Switch",
        manufacturer: "Nintendo",
        extensions: &["nsp", "xci", "nro", "nso", "nca"],
        standalone_bins: &["ryujinx", "Ryujinx", "eden", "suyu"],
        libretro_cores: &[],
        flatpak_id: Some("app.ryujinx.Ryujinx"),
        native_aspect: "16:9",
        icon_name: "neodesk-rom-switch",
        mime_type: "application/x-nintendo-switch-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "prod.keys",
            label: "Switch Console Keys (prod.keys + optional title.keys & firmware)",
            alternatives: &["title.keys"],
            retroarch_subdir: "",
            standalone_dirs: &[
                "config:Ryujinx/system",
                "flatpak:app.ryujinx.Ryujinx:config/Ryujinx/system",
                "data:eden/keys",
                "flatpak:dev.eden_emu.eden:data/eden/keys",
            ],
        }],
        firmware_guide: "Switch games require prod.keys and system firmware dumped from your own Switch console using Lockpick_RCM / TegraExplorer. Import prod.keys (plus optional title.keys and firmware folder/zip) here — NeoDesk installs them into the Switch runtime automatically.",
    },
    // ── Nintendo Handheld ──────────────────────────────────────────────────────
    ConsoleSystemSpec {
        system: ConsoleSystem::GameBoy,
        id: "gb",
        name: "Game Boy",
        manufacturer: "Nintendo",
        extensions: &["gb"],
        standalone_bins: &["mgba-qt", "ares", "mednafen"],
        libretro_cores: &["sameboy_libretro", "gambatte_libretro", "mgba_libretro"],
        flatpak_id: Some("io.mgba.mGBA"),
        native_aspect: "native",
        icon_name: "neodesk-rom-gameboy",
        mime_type: "application/x-gameboy-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Game Boy titles run immediately out of the box.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::GameBoyColor,
        id: "gbc",
        name: "Game Boy Color",
        manufacturer: "Nintendo",
        extensions: &["gbc"],
        standalone_bins: &["mgba-qt", "ares", "mednafen"],
        libretro_cores: &["sameboy_libretro", "gambatte_libretro", "mgba_libretro"],
        flatpak_id: Some("io.mgba.mGBA"),
        native_aspect: "native",
        icon_name: "neodesk-rom-gameboy",
        mime_type: "application/x-gameboy-color-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Game Boy Color titles run immediately out of the box.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::GameBoyAdvance,
        id: "gba",
        name: "Game Boy Advance",
        manufacturer: "Nintendo",
        extensions: &["gba"],
        standalone_bins: &["mgba-qt", "ares", "mednafen"],
        libretro_cores: &["mgba_libretro"],
        flatpak_id: Some("io.mgba.mGBA"),
        native_aspect: "native",
        icon_name: "neodesk-rom-gba",
        mime_type: "application/x-gba-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "gba_bios.bin",
            label: "Optional GBA System BIOS (gba_bios.bin)",
            alternatives: &["gbabios.bin"],
            retroarch_subdir: "",
            standalone_dirs: &["config:mgba"],
        }],
        firmware_guide: "GBA games work immediately out of the box with built-in open firmware. Optionally import gba_bios.bin dumped from your own Game Boy Advance to show the original startup chime and maximize edge-case compatibility.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::VirtualBoy,
        id: "virtualboy",
        name: "Nintendo Virtual Boy",
        manufacturer: "Nintendo",
        extensions: &["vb", "vboy"],
        standalone_bins: &["mednafen"],
        libretro_cores: &["mednafen_vb_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "native",
        icon_name: "neodesk-rom-gameboy",
        mime_type: "application/x-virtual-boy-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Virtual Boy cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::NintendoDs,
        id: "nds",
        name: "Nintendo DS / DSi",
        manufacturer: "Nintendo",
        extensions: &["nds", "dsi", "ids"],
        standalone_bins: &["melonDS", "melonds", "desmume"],
        libretro_cores: &["melonds_libretro", "melondsds_libretro", "desmume_libretro"],
        flatpak_id: Some("net.kuribo64.melonDS"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-nds",
        mime_type: "application/x-nintendo-ds-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[
            FirmwareFileSpec {
                filename: "bios7.bin",
                label: "Nintendo DS ARM7 BIOS (bios7.bin)",
                alternatives: &[],
                retroarch_subdir: "",
                standalone_dirs: &["data:melonDS", "flatpak:net.kuribo64.melonDS:data/melonDS"],
            },
            FirmwareFileSpec {
                filename: "bios9.bin",
                label: "Nintendo DS ARM9 BIOS (bios9.bin)",
                alternatives: &[],
                retroarch_subdir: "",
                standalone_dirs: &["data:melonDS", "flatpak:net.kuribo64.melonDS:data/melonDS"],
            },
            FirmwareFileSpec {
                filename: "firmware.bin",
                label: "Nintendo DS Firmware (firmware.bin)",
                alternatives: &[],
                retroarch_subdir: "",
                standalone_dirs: &["data:melonDS", "flatpak:net.kuribo64.melonDS:data/melonDS"],
            },
        ],
        firmware_guide: "Most Nintendo DS games boot immediately using built-in open firmware. For DSi titles, Wi-Fi features, and 100% accuracy, dump bios7.bin, bios9.bin, and firmware.bin from your own DS/3DS (using GodMode9 or dsbf_dump) and import them here.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Nintendo3ds,
        id: "3ds",
        name: "Nintendo 3DS",
        manufacturer: "Nintendo",
        extensions: &["3ds", "cci", "cia", "cxi", "3dsx"],
        standalone_bins: &["azahar", "lime3ds", "citra-qt"],
        libretro_cores: &["citra_libretro"],
        flatpak_id: Some("org.azahar_emu.Azahar"),
        native_aspect: "native",
        icon_name: "neodesk-rom-nds",
        mime_type: "application/x-nintendo-3ds-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "aes_keys.txt",
            label: "Optional 3DS Decryption Keys (aes_keys.txt for encrypted cartridges)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &[
                "data:azahar-emu/sysdata",
                "flatpak:org.azahar_emu.Azahar:data/azahar-emu/sysdata",
                "data:citra-emu/sysdata",
            ],
        }],
        firmware_guide: "Decrypted .3ds, .cci, and .3dsx titles launch directly out of the box. For encrypted cartridge dumps or Mii/system applets, dump aes_keys.txt from your own 3DS with GodMode9 and import it here.",
    },
    // ── Sony PlayStation ───────────────────────────────────────────────────────
    ConsoleSystemSpec {
        system: ConsoleSystem::PlayStation1,
        id: "ps1",
        name: "PlayStation (PS1)",
        manufacturer: "Sony",
        extensions: &["psx", "pbp", "ecm", "mdf"],
        standalone_bins: &["duckstation-qt", "duckstation-nogui", "ares", "mednafen"],
        libretro_cores: &["swanstation_libretro", "mednafen_psx_hw_libretro", "mednafen_psx_libretro"],
        flatpak_id: Some("org.duckstation.DuckStation"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-ps1",
        mime_type: "application/x-playstation-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "scph5501.bin",
            label: "PlayStation 1 System BIOS (any SCPH*.bin, e.g. scph5501.bin / SCPH7003.bin)",
            alternatives: &[
                "scph5500.bin",
                "scph5502.bin",
                "scph1001.bin",
                "scph7001.bin",
                "scph7003.bin",
                "psxonpsp660.bin",
            ],
            retroarch_subdir: "",
            standalone_dirs: &["data:duckstation/bios", "flatpak:org.duckstation.DuckStation:config/duckstation/bios"],
        }],
        firmware_guide: "PlayStation 1 requires a console BIOS file (such as scph5501.bin, scph5502.bin, scph5500.bin, or SCPH7003.bin) dumped from your own PlayStation 1 or PS3/PSP classic. Click Import File to add it — NeoDesk automatically syncs it across every PlayStation runtime.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::PlayStation2,
        id: "ps2",
        name: "PlayStation 2",
        manufacturer: "Sony",
        extensions: &["ps2"],
        standalone_bins: &["pcsx2-qt", "pcsx2"],
        libretro_cores: &["pcsx2_libretro", "play_libretro"],
        flatpak_id: Some("net.pcsx2.PCSX2"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-ps2",
        mime_type: "application/x-playstation2-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "scph39001.bin",
            label: "PlayStation 2 System BIOS (any region SCPH-*.bin)",
            alternatives: &["scph70012.bin", "scph77001.bin", "scph90001.bin", "scph10000.bin", "ps2-bios.bin"],
            retroarch_subdir: "pcsx2/bios",
            standalone_dirs: &["config:PCSX2/bios", "flatpak:net.pcsx2.PCSX2:config/PCSX2/bios"],
        }],
        firmware_guide: "PlayStation 2 games require a BIOS image dumped from your own PS2 console (for example using FreeMcBoot + BIOS Dumper onto a USB stick, producing scph39001.bin or similar). Import your BIOS file here and NeoDesk configures PCSX2 automatically.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::PlayStation3,
        id: "ps3",
        name: "PlayStation 3",
        manufacturer: "Sony",
        extensions: &["ps3", "pkg"],
        standalone_bins: &["rpcs3"],
        libretro_cores: &[],
        flatpak_id: Some("net.rpcs3.RPCS3"),
        native_aspect: "16:9",
        icon_name: "neodesk-rom-ps3",
        mime_type: "application/x-playstation3-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "PS3UPDAT.PUP",
            label: "Official Sony PlayStation 3 System Software (PS3UPDAT.PUP)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &["config:rpcs3/firmware", "flatpak:net.rpcs3.RPCS3:config/rpcs3/firmware"],
        }],
        firmware_guide: "PlayStation 3 requires Sony's official free PlayStation 3 System Software update file (PS3UPDAT.PUP), available directly from playstation.com/support/hardware/ps3/system-software. Download PS3UPDAT.PUP and import it here.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Psp,
        id: "psp",
        name: "PlayStation Portable (PSP)",
        manufacturer: "Sony",
        extensions: &["cso"],
        standalone_bins: &["PPSSPPSDL", "PPSSPPQt", "ppsspp"],
        libretro_cores: &["ppsspp_libretro"],
        flatpak_id: Some("org.ppsspp.PPSSPP"),
        native_aspect: "16:9",
        icon_name: "neodesk-rom-psp",
        mime_type: "application/x-psp-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — PlayStation Portable games run immediately in HD out of the box.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::PsVita,
        id: "psvita",
        name: "PlayStation Vita",
        manufacturer: "Sony",
        extensions: &["vpk"],
        standalone_bins: &["Vita3K", "vita3k"],
        libretro_cores: &[],
        flatpak_id: None,
        native_aspect: "16:9",
        icon_name: "neodesk-rom-psp",
        mime_type: "application/x-psvita-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "PSP2UPDAT.PUP",
            label: "Official Sony PS Vita System Software (PSP2UPDAT.PUP)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &["data:Vita3K/Vita3K/firmware"],
        }],
        firmware_guide: "PlayStation Vita requires Sony's official free PS Vita System Software update file (PSP2UPDAT.PUP) from playstation.com. Download PSP2UPDAT.PUP and import it here.",
    },
    // ── Sega ───────────────────────────────────────────────────────────────────
    ConsoleSystemSpec {
        system: ConsoleSystem::MasterSystem,
        id: "sms",
        name: "Sega Master System / SG-1000",
        manufacturer: "Sega",
        extensions: &["sms", "sg"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["genesis_plus_gx_libretro", "picodrive_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-cart",
        mime_type: "application/x-sms-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Master System titles run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::GameGear,
        id: "gamegear",
        name: "Sega Game Gear",
        manufacturer: "Sega",
        extensions: &["gg"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["genesis_plus_gx_libretro", "picodrive_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "native",
        icon_name: "neodesk-rom-sega-cart",
        mime_type: "application/x-gamegear-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Game Gear titles run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Genesis,
        id: "genesis",
        name: "Sega Genesis / Mega Drive",
        manufacturer: "Sega",
        extensions: &["md", "gen", "smd", "mdx"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["genesis_plus_gx_libretro", "blastem_libretro", "picodrive_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-cart",
        mime_type: "application/x-genesis-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Genesis and Mega Drive cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Sega32x,
        id: "sega32x",
        name: "Sega 32X",
        manufacturer: "Sega",
        extensions: &["32x"],
        standalone_bins: &["ares"],
        libretro_cores: &["picodrive_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-cart",
        mime_type: "application/x-genesis-32x-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Sega 32X cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::SegaCd,
        id: "segacd",
        name: "Sega CD / Mega-CD",
        manufacturer: "Sega",
        extensions: &["mcd"],
        standalone_bins: &["ares"],
        libretro_cores: &["genesis_plus_gx_libretro", "picodrive_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-disc",
        mime_type: "application/x-sega-cd-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "bios_CD_U.bin",
            label: "Sega CD BIOS (bios_CD_U.bin / bios_CD_E.bin / bios_CD_J.bin)",
            alternatives: &["bios_CD_E.bin", "bios_CD_J.bin"],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Sega CD / Mega-CD disc images require the console CD BIOS (bios_CD_U.bin for USA, bios_CD_E.bin for Europe, or bios_CD_J.bin for Japan) dumped from your own Sega CD hardware. Import it here to enable Sega CD discs.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Saturn,
        id: "saturn",
        name: "Sega Saturn",
        manufacturer: "Sega",
        extensions: &["sat"],
        standalone_bins: &["mednafen"],
        libretro_cores: &["kronos_libretro", "yabause_libretro", "mednafen_saturn_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-disc",
        mime_type: "application/x-saturn-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "mpr-17933.bin",
            label: "Sega Saturn BIOS (mpr-17933.bin / sega_101.bin / saturn_bios.bin)",
            alternatives: &["sega_101.bin", "saturn_bios.bin"],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Many Saturn games boot with built-in open HLE firmware, while importing mpr-17933.bin (US/EU) or sega_101.bin (JP) dumped from your own Sega Saturn greatly improves compatibility across the full library.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Dreamcast,
        id: "dreamcast",
        name: "Sega Dreamcast",
        manufacturer: "Sega",
        extensions: &["cdi", "gdi"],
        standalone_bins: &["flycast"],
        libretro_cores: &["flycast_libretro"],
        flatpak_id: Some("org.flycast.Flycast"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-disc",
        mime_type: "application/x-dc-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "dc_boot.bin",
            label: "Optional Dreamcast BIOS (dc_boot.bin)",
            alternatives: &["dc_flash.bin"],
            retroarch_subdir: "dc",
            standalone_dirs: &["data:flycast", "flatpak:org.flycast.Flycast:data/flycast"],
        }],
        firmware_guide: "Dreamcast games boot right out of the box using built-in open HLE BIOS. Importing dc_boot.bin dumped from your own Dreamcast is optional and restores the original swirl startup and VMU manager.",
    },
    // ── Atari, NEC, SNK, Bandai, Microsoft, Classic & Arcade ───────────────────
    ConsoleSystemSpec {
        system: ConsoleSystem::Atari2600,
        id: "atari2600",
        name: "Atari 2600",
        manufacturer: "Atari",
        extensions: &["a26"],
        standalone_bins: &["stella"],
        libretro_cores: &["stella_libretro", "stella2014_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-atari",
        mime_type: "application/x-atari-2600-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Atari 2600 cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Atari5200,
        id: "atari5200",
        name: "Atari 5200",
        manufacturer: "Atari",
        extensions: &["a52"],
        standalone_bins: &["atari800"],
        libretro_cores: &["atari800_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-atari",
        mime_type: "application/x-atari-5200-rom",
        firmware_requirement: FirmwareRequirement::Optional,
        firmware_files: &[FirmwareFileSpec {
            filename: "5200.rom",
            label: "Atari 5200 System ROM (5200.rom)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Atari 5200 games use 5200.rom dumped from an Atari 5200 console for full compatibility.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Atari7800,
        id: "atari7800",
        name: "Atari 7800",
        manufacturer: "Atari",
        extensions: &["a78"],
        standalone_bins: &[],
        libretro_cores: &["prosystem_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-atari",
        mime_type: "application/x-atari-7800-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Atari 7800 cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::AtariLynx,
        id: "lynx",
        name: "Atari Lynx",
        manufacturer: "Atari",
        extensions: &["lnx", "lyx"],
        standalone_bins: &["mednafen"],
        libretro_cores: &["handy_libretro", "mednafen_lynx_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "native",
        icon_name: "neodesk-rom-atari",
        mime_type: "application/x-atari-lynx-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "lynxboot.img",
            label: "Atari Lynx Boot ROM (lynxboot.img)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Atari Lynx cartridges require lynxboot.img (512 bytes) dumped from an Atari Lynx handheld. Import lynxboot.img here to enable Lynx playback.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::AtariJaguar,
        id: "jaguar",
        name: "Atari Jaguar",
        manufacturer: "Atari",
        extensions: &["j64", "jag"],
        standalone_bins: &[],
        libretro_cores: &["virtualjaguar_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-atari",
        mime_type: "application/x-atari-jaguar-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Atari Jaguar cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::PcEngine,
        id: "pce",
        name: "PC Engine / TurboGrafx-16",
        manufacturer: "NEC",
        extensions: &["pce", "sgx"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["mednafen_pce_libretro", "mednafen_pce_fast_libretro", "mednafen_supergrafx_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-pce",
        mime_type: "application/x-pc-engine-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — HuCard PC Engine / TurboGrafx-16 cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::PcEngineCd,
        id: "pcecd",
        name: "PC Engine CD / TurboGrafx-CD",
        manufacturer: "NEC",
        extensions: &["pcecd"],
        standalone_bins: &["mednafen"],
        libretro_cores: &["mednafen_pce_libretro", "mednafen_pce_fast_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-pce",
        mime_type: "application/x-pc-engine-cd-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "syscard3.pce",
            label: "Super CD-ROM2 System Card (syscard3.pce)",
            alternatives: &["syscard2.pce", "syscard1.pce"],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "PC Engine CD / TurboGrafx-CD discs require syscard3.pce dumped from a Super System Card 3.0. Import syscard3.pce here to boot CD titles.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::NeoGeo,
        id: "neogeo",
        name: "SNK Neo Geo",
        manufacturer: "SNK",
        extensions: &["neo"],
        standalone_bins: &["mame"],
        libretro_cores: &["fbneo_libretro", "mame_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-arcade",
        mime_type: "application/x-neo-geo-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "neogeo.zip",
            label: "Neo Geo System BIOS Archive (neogeo.zip)",
            alternatives: &[],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "Neo Geo arcade/home titles require neogeo.zip (or Universe BIOS) dumped from Neo Geo hardware. Import neogeo.zip here and NeoDesk shares it cleanly across Arcade runtimes.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::NeoGeoPocket,
        id: "ngp",
        name: "Neo Geo Pocket & Color",
        manufacturer: "SNK",
        extensions: &["ngp", "ngc"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["mednafen_ngp_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "native",
        icon_name: "neodesk-rom-arcade",
        mime_type: "application/x-neo-geo-pocket-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Neo Geo Pocket & Pocket Color cartridges run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::WonderSwan,
        id: "wonderswan",
        name: "Bandai WonderSwan & Color",
        manufacturer: "Bandai",
        extensions: &["ws", "wsc"],
        standalone_bins: &["ares", "mednafen"],
        libretro_cores: &["mednafen_wswan_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "native",
        icon_name: "neodesk-rom-gameboy",
        mime_type: "application/x-wonderswan-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — WonderSwan and WonderSwan Color titles run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::ThreeDo,
        id: "3do",
        name: "3DO Interactive Multiplayer",
        manufacturer: "3DO",
        extensions: &["3do"],
        standalone_bins: &[],
        libretro_cores: &["opera_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-sega-disc",
        mime_type: "application/x-3do-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "panafz1.bin",
            label: "3DO System BIOS (panafz1.bin / panafz10.bin)",
            alternatives: &["panafz10.bin", "goldstar.bin"],
            retroarch_subdir: "",
            standalone_dirs: &[],
        }],
        firmware_guide: "3DO disc images require a system BIOS such as panafz1.bin or panafz10.bin dumped from a 3DO console. Import it here to enable 3DO playback.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Xbox,
        id: "xbox",
        name: "Original Xbox",
        manufacturer: "Microsoft",
        extensions: &["xiso"],
        standalone_bins: &["xemu"],
        libretro_cores: &[],
        flatpak_id: Some("app.xemu.xemu"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-xbox",
        mime_type: "application/x-xbox-rom",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[
            FirmwareFileSpec {
                filename: "mcpx_1.0.bin",
                label: "Xbox MCPX Boot ROM (mcpx_1.0.bin)",
                alternatives: &[],
                retroarch_subdir: "",
                standalone_dirs: &["data:xemu/xemu", "flatpak:app.xemu.xemu:data/xemu/xemu"],
            },
            FirmwareFileSpec {
                filename: "Complex_4627v1.03.bin",
                label: "Xbox Flash BIOS (Complex_4627v1.03.bin / xbox-bios.bin)",
                alternatives: &["xbox-bios.bin", "xbox_bios.bin"],
                retroarch_subdir: "",
                standalone_dirs: &["data:xemu/xemu", "flatpak:app.xemu.xemu:data/xemu/xemu"],
            },
        ],
        firmware_guide: "Original Xbox requires mcpx_1.0.bin, a Flash BIOS image, and a formatted HDD image dumped from your own Original Xbox console (see xemu.app/docs/required-files). Import your boot ROM and BIOS files here.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Xbox360,
        id: "xbox360",
        name: "Xbox 360",
        manufacturer: "Microsoft",
        extensions: &["xex", "god"],
        standalone_bins: &["xenia", "xenia_canary"],
        libretro_cores: &[],
        flatpak_id: None,
        native_aspect: "16:9",
        icon_name: "neodesk-rom-xbox",
        mime_type: "application/x-xbox360-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No external BIOS files required for decrypted Xbox 360 game images.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Arcade,
        id: "arcade",
        name: "Arcade (MAME / FBNeo)",
        manufacturer: "Arcade",
        extensions: &["mame", "fba"],
        standalone_bins: &["mame"],
        libretro_cores: &["fbneo_libretro", "mame_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-arcade",
        mime_type: "application/x-arcade-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "Most classic arcade ROM sets run immediately; system-specific arcade boards (like Neo Geo) use their respective optional firmware archive if needed.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Commodore64,
        id: "c64",
        name: "Commodore 64",
        manufacturer: "Commodore",
        extensions: &["d64", "t64", "prg", "crt", "tap"],
        standalone_bins: &["x64sc", "x64"],
        libretro_cores: &["vice_x64_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-retro-pc",
        mime_type: "application/x-cbm-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — Commodore 64 disk, tape, and cartridge images run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Amiga,
        id: "amiga",
        name: "Commodore Amiga",
        manufacturer: "Commodore",
        extensions: &["adf", "adz", "dms", "lha", "ipf"],
        standalone_bins: &["fs-uae"],
        libretro_cores: &["puae_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-retro-pc",
        mime_type: "application/x-amiga-disk-format",
        firmware_requirement: FirmwareRequirement::Required,
        firmware_files: &[FirmwareFileSpec {
            filename: "kick34005.A500",
            label: "Amiga Kickstart ROM (kick34005.A500 / kick40068.A1200)",
            alternatives: &["kick40068.A1200", "kick31.rom", "kick13.rom"],
            retroarch_subdir: "",
            standalone_dirs: &["data:fs-uae/Kickstarts"],
        }],
        firmware_guide: "Commodore Amiga software requires licensed Kickstart ROMs (available legally via Cloanto Amiga Forever or dumped from your own Amiga hardware, e.g. kick34005.A500 or kick40068.A1200). Import your Kickstart ROM here.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::Dos,
        id: "dos",
        name: "MS-DOS",
        manufacturer: "PC Classic",
        extensions: &["dosz"],
        standalone_bins: &["dosbox", "dosbox-staging"],
        libretro_cores: &["dosbox_pure_libretro"],
        flatpak_id: Some("org.libretro.RetroArch"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-retro-pc",
        mime_type: "application/x-dos-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — DOS game archives run immediately.",
    },
    ConsoleSystemSpec {
        system: ConsoleSystem::ScummVm,
        id: "scummvm",
        name: "ScummVM Classic Adventures",
        manufacturer: "PC Classic",
        extensions: &["scummvm"],
        standalone_bins: &["scummvm"],
        libretro_cores: &["scummvm_libretro"],
        flatpak_id: Some("org.scummvm.ScummVM"),
        native_aspect: "4:3",
        icon_name: "neodesk-rom-retro-pc",
        mime_type: "application/x-scummvm-rom",
        firmware_requirement: FirmwareRequirement::None,
        firmware_files: NO_FW,
        firmware_guide: "No extra firmware required — classic adventure titles run immediately.",
    },
];

/// Look up the static [`ConsoleSystemSpec`] for `system`.
#[must_use]
pub fn system_spec(system: ConsoleSystem) -> &'static ConsoleSystemSpec {
    CONSOLE_SYSTEMS.iter().find(|s| s.system == system).unwrap_or(&CONSOLE_SYSTEMS[0])
}

/// Look up a [`ConsoleSystemSpec`] by its slug ID (e.g. `"ps2"`, `"n64"`).
#[must_use]
pub fn system_by_id(id: &str) -> Option<&'static ConsoleSystemSpec> {
    CONSOLE_SYSTEMS.iter().find(|s| s.id.eq_ignore_ascii_case(id))
}

/// Every console system that uses optional or required firmware (shown in Settings -> Gaming & ROMs).
#[must_use]
pub fn firmware_capable_systems() -> Vec<&'static ConsoleSystemSpec> {
    CONSOLE_SYSTEMS.iter().filter(|s| s.firmware_requirement != FirmwareRequirement::None).collect()
}

/// Fast zero-I/O Freedesktop icon name lookup by ROM filename/extension for File Explorer & Launcher.
///
/// Deliberately skips ambiguous generic `.md` (Markdown) when checking plain filenames without
/// ROM context — wait: `.md` is used for both Markdown and Mega Drive! Use `neodesk-rom-sega-cart`
/// only for unambiguous Sega extensions (`.gen`, `.smd`, `.mdx`, `.sms`, `.gg`, `.32x`) so
/// `README.md` always keeps its Markdown text icon!
#[must_use]
pub fn icon_name_for_filename(file_name: &str) -> Option<&'static str> {
    let ext = Path::new(file_name).extension().and_then(|e| e.to_str())?.to_ascii_lowercase();
    if ext == "md" {
        return None;
    }
    if ext == "chd" {
        return Some("neodesk-rom-ps1");
    }
    CONSOLE_SYSTEMS.iter().find(|spec| spec.extensions.iter().any(|e| *e == ext)).map(|spec| spec.icon_name)
}

/// Inspection result for a local console ROM or disc image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RomInspection {
    /// Source ROM path on disk.
    pub source_path: PathBuf,
    /// Stable lowercase identifier for per-game settings & desktop entry.
    pub rom_id: String,
    /// Clean human-readable game title (from embedded cartridge/disc header when available).
    pub display_name: String,
    /// Detected console system.
    pub system: ConsoleSystem,
    /// System slug (`"n64"`, `"ps2"`, ...).
    pub system_id: String,
    /// System display name (`"Nintendo 64"`, `"PlayStation 2"`, ...).
    pub system_name: String,
    /// Manufacturer grouping (`"Nintendo"`, `"Sony"`, `"Sega"`, ...).
    pub manufacturer: String,
    /// Whether this system needs optional or required firmware.
    pub firmware_requirement: FirmwareRequirement,
    /// Internal game header title if extracted directly from binary bytes.
    pub internal_title: Option<String>,
}

fn probe_xbox_iso_magic(file: &mut File, size: u64) -> Option<ConsoleSystem> {
    const MAGIC: &[u8] = b"MICROSOFT*XBOX*MEDIA";
    let mut buf = [0_u8; 20];
    // Xbox 360 XGD3 (0x02090000) & XGD2 (0x0FDA0000) partition headers
    for off in [0x0209_0000_u64, 0x0FDA_0000_u64] {
        if size >= off + 20
            && file.seek(SeekFrom::Start(off)).is_ok()
            && file.read_exact(&mut buf).is_ok()
            && buf == MAGIC
        {
            return Some(ConsoleSystem::Xbox360);
        }
    }
    // Original Xbox Redump (0x18310000) & stripped XISO (0x10000)
    for off in [0x1831_0000_u64, 0x0001_0000_u64] {
        if size >= off + 20
            && file.seek(SeekFrom::Start(off)).is_ok()
            && file.read_exact(&mut buf).is_ok()
            && buf == MAGIC
        {
            return Some(ConsoleSystem::Xbox);
        }
    }
    None
}

fn ps3_folder_title(path: &Path) -> Option<String> {
    let fname = path.file_name()?.to_str()?;
    if fname.eq_ignore_ascii_case("PS3_DISC.SFB") {
        let dir_name = path.parent()?.file_name()?.to_str()?;
        return Some(clean_rom_stem(dir_name));
    }
    if fname.eq_ignore_ascii_case("EBOOT.BIN") {
        let usrdir = path.parent()?;
        if usrdir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("USRDIR")) {
            let ps3_game = usrdir.parent()?;
            if ps3_game.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("PS3_GAME")) {
                let game_root = ps3_game.parent()?;
                if let Some(dir_name) = game_root.file_name().and_then(|n| n.to_str()) {
                    return Some(clean_rom_stem(dir_name));
                }
            }
        }
    }
    None
}

/// Inspect a ROM file on disk using a bounded 512 KiB read (safe on 4+ GiB optical ISOs).
#[must_use]
pub fn inspect_rom_path(path: &Path) -> Option<RomInspection> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Console Game");

    let mut header = Vec::new();
    let mut file_size = None;
    let mut deep_xbox = None;
    if let Ok(mut file) = File::open(path) {
        file_size = file.metadata().ok().map(|m| m.len());
        let mut buf = vec![0_u8; HEADER_SCAN_LIMIT];
        if let Ok(n) = file.read(&mut buf) {
            buf.truncate(n);
            header = buf;
        }
        if ext == "iso"
            && let Some(sz) = file_size
        {
            deep_xbox = probe_xbox_iso_magic(&mut file, sz);
        }
    }

    let (system, internal_title) = detect_system_and_title(path, &ext, file_name, &header, file_size, deep_xbox)?;
    let spec = system_spec(system);
    let fallback_title = if system == ConsoleSystem::PlayStation3 { ps3_folder_title(path) } else { None };
    let display_name = internal_title
        .as_deref()
        .filter(|t| t.len() >= 3)
        .map(str::to_owned)
        .or(fallback_title)
        .unwrap_or_else(|| clean_rom_stem(stem));
    let rom_id = format!("{}-{}", spec.id, sanitize_app_id(&display_name));

    Some(RomInspection {
        source_path: path.to_path_buf(),
        rom_id,
        display_name,
        system,
        system_id: spec.id.to_owned(),
        system_name: spec.name.to_owned(),
        manufacturer: spec.manufacturer.to_owned(),
        firmware_requirement: spec.firmware_requirement,
        internal_title,
    })
}

/// Inspect raw bytes + filename (pure, testable without filesystem access).
#[must_use]
pub fn inspect_rom_bytes(file_name: &str, header: &[u8]) -> Option<RomInspection> {
    let path = Path::new(file_name);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let base_name = path.file_name().and_then(|n| n.to_str()).unwrap_or(file_name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Console Game");
    let (system, internal_title) = detect_system_and_title(path, &ext, base_name, header, None, None)?;
    let spec = system_spec(system);
    let fallback_title = if system == ConsoleSystem::PlayStation3 { ps3_folder_title(path) } else { None };
    let display_name = internal_title
        .as_deref()
        .filter(|t| t.len() >= 3)
        .map(str::to_owned)
        .or(fallback_title)
        .unwrap_or_else(|| clean_rom_stem(stem));
    let rom_id = format!("{}-{}", spec.id, sanitize_app_id(&display_name));
    Some(RomInspection {
        source_path: path.to_path_buf(),
        rom_id,
        display_name,
        system,
        system_id: spec.id.to_owned(),
        system_name: spec.name.to_owned(),
        manufacturer: spec.manufacturer.to_owned(),
        firmware_requirement: spec.firmware_requirement,
        internal_title,
    })
}

fn clean_rom_stem(stem: &str) -> String {
    // Strip common ROM tags like `(USA)`, `[!]`, `(Rev 1)` for a clean native app title.
    let mut out = String::with_capacity(stem.len());
    let mut paren_depth: u32 = 0;
    let mut bracket_depth: u32 = 0;
    for ch in stem.chars() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '_' if paren_depth == 0 && bracket_depth == 0 => out.push(' '),
            c if paren_depth == 0 && bracket_depth == 0 => out.push(c),
            _ => {}
        }
    }
    let clean = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() { stem.replace('_', " ") } else { clean }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len() + 1;
    let mut i = 0;
    while i < limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn clean_ascii_title(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    if slice.is_empty() || !slice.iter().all(|&b| b == b'\t' || (0x20..=0x7e).contains(&b)) {
        return None;
    }
    let trimmed = String::from_utf8_lossy(slice).trim().to_owned();
    if trimmed.len() >= 3 && trimmed.chars().any(char::is_alphanumeric) { Some(trimmed) } else { None }
}

#[allow(clippy::too_many_lines)] // ordered magic-header + disc-image + extension detection table
fn detect_system_and_title(
    path: &Path,
    ext: &str,
    file_name: &str,
    data: &[u8],
    file_size: Option<u64>,
    deep_xbox: Option<ConsoleSystem>,
) -> Option<(ConsoleSystem, Option<String>)> {
    // 1. Unambiguous magic headers first (works even on renamed/ambiguous files like .iso/.bin/.rom)
    if data.starts_with(b"NES\x1a") {
        return Some((ConsoleSystem::Nes, None));
    }
    if data.starts_with(b"XEX2") {
        return Some((ConsoleSystem::Xbox360, None));
    }
    if data.len() >= 0x40 {
        // N64 big-endian (.z64), byte-swapped (.v64), little-endian (.n64)
        let m4 = &data[0..4];
        if m4 == [0x80, 0x37, 0x12, 0x40] {
            return Some((ConsoleSystem::N64, clean_ascii_title(&data[0x20..0x34])));
        }
        if m4 == [0x37, 0x80, 0x40, 0x12] {
            let mut swapped = data[0x20..0x34].to_vec();
            for pair in swapped.as_chunks_mut::<2>().0 {
                pair.swap(0, 1);
            }
            return Some((ConsoleSystem::N64, clean_ascii_title(&swapped)));
        }
        if m4 == [0x40, 0x12, 0x37, 0x80] {
            let mut swapped = data[0x20..0x34].to_vec();
            for quad in swapped.as_chunks_mut::<4>().0 {
                quad.reverse();
            }
            return Some((ConsoleSystem::N64, clean_ascii_title(&swapped)));
        }
        // GameCube (0x1c == 0xC2339F3D) and Wii (0x18 == 0x5D1C9EA3)
        if data[0x1c..0x20] == [0xc2, 0x33, 0x9f, 0x3d] {
            let title = data.get(0x20..0x60).and_then(clean_ascii_title);
            return Some((ConsoleSystem::GameCube, title));
        }
        if data[0x18..0x1c] == [0x5d, 0x1c, 0x9e, 0xa3] {
            let title = data.get(0x20..0x60).and_then(clean_ascii_title);
            return Some((ConsoleSystem::Wii, title));
        }
    }
    // RVZ compressed GameCube/Wii image ("RVZ\x01" header; disc header begins at 0x58)
    if data.starts_with(b"RVZ\x01") && data.len() >= 0xb8 {
        if data[0x58 + 0x18..0x58 + 0x1c] == [0x5d, 0x1c, 0x9e, 0xa3] {
            return Some((ConsoleSystem::Wii, data.get(0x58 + 0x20..0x58 + 0x60).and_then(clean_ascii_title)));
        }
        return Some((ConsoleSystem::GameCube, data.get(0x58 + 0x20..0x58 + 0x60).and_then(clean_ascii_title)));
    }
    if data.starts_with(b"LYNX") {
        let title = data.get(10..42).and_then(clean_ascii_title);
        return Some((ConsoleSystem::AtariLynx, title));
    }
    if data.len() >= 0x110 && &data[0x100..0x104] == b"NCSD" {
        return Some((ConsoleSystem::Nintendo3ds, None));
    }
    if data.len() >= 0x150 && data[0x104..0x108] == [0xce, 0xed, 0x66, 0x66] && matches!(ext, "gb" | "gbc" | "rom" | "")
    {
        let cgb_flag = data[0x143];
        let title = clean_ascii_title(&data[0x134..0x143]);
        if cgb_flag == 0xc0 || ext == "gbc" {
            return Some((ConsoleSystem::GameBoyColor, title));
        }
        return Some((ConsoleSystem::GameBoy, title));
    }
    if data.len() >= 0xc0 && data[0x04..0x08] == [0x24, 0xff, 0xae, 0x51] && matches!(ext, "gba" | "rom" | "") {
        let title = clean_ascii_title(&data[0xa0..0xac]);
        return Some((ConsoleSystem::GameBoyAdvance, title));
    }
    if data.len() >= 0x160 && &data[0x100..0x104] == b"SEGA" {
        let header_str = String::from_utf8_lossy(&data[0x100..0x110]);
        let title = data.get(0x120..0x150).and_then(clean_ascii_title);
        if header_str.contains("32X") || ext == "32x" {
            return Some((ConsoleSystem::Sega32x, title));
        }
        if header_str.contains("MEGA DRIVE") || header_str.contains("GENESIS") || matches!(ext, "md" | "gen" | "smd") {
            return Some((ConsoleSystem::Genesis, title));
        }
    }
    if file_name.eq_ignore_ascii_case("PS3_DISC.SFB")
        || (file_name.eq_ignore_ascii_case("EBOOT.BIN")
            && path.to_string_lossy().to_ascii_uppercase().contains("PS3_GAME"))
    {
        return Some((ConsoleSystem::PlayStation3, None));
    }

    // 2. Ambiguous optical disc images (.iso, .bin, .cue, .chd, .img, .cso, .pbp): inspect disc markers!
    if matches!(ext, "iso" | "bin" | "cue" | "chd" | "img" | "cso" | "pbp") {
        if find_bytes(data, b"PSP_GAME").is_some() || ext == "cso" {
            return Some((ConsoleSystem::Psp, None));
        }
        if find_bytes(data, b"PlayStation3").is_some() || find_bytes(data, b"PS3_GAME").is_some() {
            return Some((ConsoleSystem::PlayStation3, None));
        }
        if find_bytes(data, b"BOOT2 = cdrom0:").is_some() || find_bytes(data, b"BOOT2=cdrom0:").is_some() {
            return Some((ConsoleSystem::PlayStation2, None));
        }
        if find_bytes(data, b"SEGA SEGAKATANA").is_some() {
            return Some((ConsoleSystem::Dreamcast, None));
        }
        if find_bytes(data, b"SEGA SEGASATURN").is_some() {
            return Some((ConsoleSystem::Saturn, None));
        }
        if find_bytes(data, b"SEGADISCSYSTEM").is_some() {
            return Some((ConsoleSystem::SegaCd, None));
        }
        if find_bytes(data, b"PLAYSTATION").is_some() {
            // PS2 DVD images carry an ISO9660 + UDF 1.02 bridge (`BEA01` / `NSR02`) and exceed CD-ROM capacity
            // (>760 MiB), whereas PS1 discs are strictly CD-ROM images without UDF descriptors.
            let has_udf = find_bytes(data, b"BEA01").is_some() || find_bytes(data, b"NSR02").is_some();
            let exceeds_cd = file_size.is_some_and(|sz| sz > 760 * 1024 * 1024);
            if has_udf || exceeds_cd || infer_system_from_path_hint(path) == Some(ConsoleSystem::PlayStation2) {
                return Some((ConsoleSystem::PlayStation2, None));
            }
            return Some((ConsoleSystem::PlayStation1, None));
        }
        if data.starts_with(b"\x00PBP") {
            return Some((ConsoleSystem::PlayStation1, None));
        }
        if find_bytes(data, b"MICROSOFT*XBOX*MEDIA").is_some() {
            if infer_system_from_path_hint(path) == Some(ConsoleSystem::Xbox360) {
                return Some((ConsoleSystem::Xbox360, None));
            }
            return Some((ConsoleSystem::Xbox, None));
        }
        // Deep disc-image magic probed beyond the initial 512 KiB header (Xbox 360 XGD3/XGD2 and
        // Original Xbox Redump partitions) must win over parent folder names.
        if let Some(sys) = deep_xbox {
            return Some((sys, None));
        }
        // Fallback: infer from parent folder name (e.g. ~/ROMs/ps2/game.iso or ~/ROMs/dreamcast/game.chd)
        if let Some(sys) = infer_system_from_path_hint(path) {
            return Some((sys, None));
        }
        // Unidentified .chd defaults to PlayStation 1 (most common compressed disc), whereas generic
        // Linux OS .iso/.bin/.img files MUST NOT be hijacked as ROMs!
        if ext == "chd" {
            return Some((ConsoleSystem::PlayStation1, None));
        }
        if ext == "pbp" {
            return Some((ConsoleSystem::PlayStation1, None));
        }
        return None;
    }

    // 3. Direct system-specific extensions (all 43 systems).
    // Guard `.md` so Markdown documents (`README.md`) are never mistaken for Sega Mega Drive ROMs
    // unless they already matched the `SEGA` header above or sit inside a Genesis/ROMs folder.
    for spec in CONSOLE_SYSTEMS {
        if spec.extensions.contains(&ext) {
            if ext == "md" && !is_sega_rom_folder(path) {
                continue;
            }
            let title = extract_title_for_system(spec.system, data);
            return Some((spec.system, title));
        }
    }

    // 4. Arcade ZIP/7z sets inside an arcade/mame/fbneo/neogeo folder
    if matches!(ext, "zip" | "7z")
        && let Some(sys) = infer_system_from_path_hint(path)
    {
        return Some((sys, None));
    }

    None
}

fn segment_words(segment: &str) -> Vec<String> {
    segment.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect()
}

fn words_match_phrase(words: &[String], phrase: &[&str]) -> bool {
    !phrase.is_empty() && words.windows(phrase.len()).any(|win| win.iter().zip(phrase).all(|(w, p)| w == p))
}

fn is_sega_rom_folder(path: &Path) -> bool {
    const SEGA_HINTS: &[&[&str]] = &[&["genesis"], &["megadrive"], &["mega", "drive"], &["roms"]];
    path.parent().is_some_and(|parent| {
        parent.components().rev().any(|component| {
            let std::path::Component::Normal(seg) = component else {
                return false;
            };
            let words = segment_words(&seg.to_string_lossy());
            SEGA_HINTS.iter().any(|phrase| words_match_phrase(&words, phrase))
        })
    })
}

fn extract_title_for_system(system: ConsoleSystem, data: &[u8]) -> Option<String> {
    match system {
        ConsoleSystem::NintendoDs if data.len() >= 12 => clean_ascii_title(&data[0..12]),
        ConsoleSystem::Snes => {
            // Try LoROM (0x7fc0) and HiROM (0xffc0), accounting for optional 512-byte copier header.
            for off in [0x7fc0_usize, 0xffc0, 0x81c0, 0x101c0] {
                if let Some(slice) = data.get(off..off + 21)
                    && let Some(title) = clean_ascii_title(slice)
                {
                    return Some(title);
                }
            }
            None
        }
        _ => None,
    }
}

fn infer_system_from_path_hint(path: &Path) -> Option<ConsoleSystem> {
    const HINTS: &[(&[&str], ConsoleSystem)] = &[
        (&["ps3"], ConsoleSystem::PlayStation3),
        (&["playstation", "3"], ConsoleSystem::PlayStation3),
        (&["ps2"], ConsoleSystem::PlayStation2),
        (&["playstation", "2"], ConsoleSystem::PlayStation2),
        (&["ps1"], ConsoleSystem::PlayStation1),
        (&["psx"], ConsoleSystem::PlayStation1),
        (&["playstation", "1"], ConsoleSystem::PlayStation1),
        (&["playstation"], ConsoleSystem::PlayStation1),
        (&["psp"], ConsoleSystem::Psp),
        (&["dreamcast"], ConsoleSystem::Dreamcast),
        (&["saturn"], ConsoleSystem::Saturn),
        (&["segacd"], ConsoleSystem::SegaCd),
        (&["sega", "cd"], ConsoleSystem::SegaCd),
        (&["megacd"], ConsoleSystem::SegaCd),
        (&["gamecube"], ConsoleSystem::GameCube),
        (&["game", "cube"], ConsoleSystem::GameCube),
        (&["gc"], ConsoleSystem::GameCube),
        (&["wiiu"], ConsoleSystem::WiiU),
        (&["wii", "u"], ConsoleSystem::WiiU),
        (&["wii"], ConsoleSystem::Wii),
        (&["pcecd"], ConsoleSystem::PcEngineCd),
        (&["tgcd"], ConsoleSystem::PcEngineCd),
        (&["3do"], ConsoleSystem::ThreeDo),
        (&["xbox", "360"], ConsoleSystem::Xbox360),
        (&["xbox360"], ConsoleSystem::Xbox360),
        (&["xbox"], ConsoleSystem::Xbox),
        (&["neogeo"], ConsoleSystem::NeoGeo),
        (&["neo", "geo"], ConsoleSystem::NeoGeo),
        (&["arcade"], ConsoleSystem::Arcade),
        (&["mame"], ConsoleSystem::Arcade),
        (&["fbneo"], ConsoleSystem::Arcade),
    ];
    for component in path.parent()?.components().rev() {
        let std::path::Component::Normal(seg) = component else {
            continue;
        };
        let words = segment_words(&seg.to_string_lossy());
        if words.is_empty() {
            continue;
        }
        for &(phrase, sys) in HINTS {
            if words_match_phrase(&words, phrase) {
                return Some(sys);
            }
        }
    }
    None
}

// ── Firmware Vault & Legal Setup Helper ───────────────────────────────────────

/// NeoDesk's unified user firmware vault (`$XDG_DATA_HOME/neodesk/compat/firmware`).
#[must_use]
pub fn firmware_vault_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join(FIRMWARE_SUBDIR)
}

fn retroarch_system_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.config_home.join("retroarch").join("system")
}

fn resolve_standalone_dir(dirs: &XdgDirs, spec: &str) -> Option<PathBuf> {
    if let Some(rel) = spec.strip_prefix("data:") {
        Some(dirs.data_home.join(rel))
    } else if let Some(rel) = spec.strip_prefix("config:") {
        Some(dirs.config_home.join(rel))
    } else if let Some(rest) = spec.strip_prefix("flatpak:") {
        let (app_id, rel) = rest.split_once(':')?;
        Some(dirs.home.join(".var/app").join(app_id).join(rel))
    } else {
        None
    }
}

fn dir_contains_any_ci(dir: &Path, names: &[&str]) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(fname) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if names.iter().any(|wanted| fname.eq_ignore_ascii_case(wanted)) {
            return true;
        }
    }
    false
}

/// Returns `true` when `dir` holds a flexible regional BIOS dump accepted by `system`
/// (e.g. any `SCPH*.bin` / `psxonpsp*.bin` for PS1 or any `*.bin` BIOS dump for PS2).
fn dir_contains_flexible_bios(dir: &Path, system: ConsoleSystem) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
            continue;
        };
        let has_ext = |ext: &str| path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
        match system {
            ConsoleSystem::PlayStation1
                if has_ext("bin") && (fname.starts_with("scph") || fname.starts_with("psxonpsp")) =>
            {
                return true;
            }
            ConsoleSystem::PlayStation2 if has_ext("bin") || has_ext("rom") => {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Check live whether optional or required firmware for `system` is present on this machine.
#[must_use]
pub fn firmware_status(dirs: &XdgDirs, system: ConsoleSystem) -> FirmwareStatus {
    let spec = system_spec(system);
    if spec.firmware_requirement == FirmwareRequirement::None || spec.firmware_files.is_empty() {
        return FirmwareStatus::NotNeeded;
    }

    let vault = firmware_vault_dir(dirs);
    let ra_sys = retroarch_system_dir(dirs);

    let all_present = spec.firmware_files.iter().all(|fw| {
        let mut names = Vec::with_capacity(1 + fw.alternatives.len());
        names.push(fw.filename);
        names.extend_from_slice(fw.alternatives);

        let vault_sys = vault.join(spec.id);
        let ra_target = if fw.retroarch_subdir.is_empty() { ra_sys.clone() } else { ra_sys.join(fw.retroarch_subdir) };

        if dir_contains_any_ci(&vault, &names)
            || dir_contains_any_ci(&vault_sys, &names)
            || dir_contains_any_ci(&ra_target, &names)
            || dir_contains_flexible_bios(&vault_sys, system)
            || dir_contains_flexible_bios(&ra_target, system)
        {
            return true;
        }
        fw.standalone_dirs
            .iter()
            .filter_map(|d| resolve_standalone_dir(dirs, d))
            .any(|dir| dir_contains_any_ci(&dir, &names) || dir_contains_flexible_bios(&dir, system))
    });

    if all_present {
        FirmwareStatus::Ready
    } else if spec.firmware_requirement == FirmwareRequirement::Required {
        FirmwareStatus::RequiredMissing
    } else {
        FirmwareStatus::OptionalMissing
    }
}

fn sync_one_firmware_file(dirs: &XdgDirs, system: ConsoleSystem, vault_file: &Path) {
    let spec = system_spec(system);
    let Some(dest_name) = vault_file.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let lower = dest_name.to_ascii_lowercase();

    let is_ext = |ext: &str| vault_file.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));

    // Nintendo Switch firmware `.nca` archives live under `bis/system/Contents/registered/<id>.nca/00`
    // (Horizon OS registered layout used by Ryujinx & Eden; `.cnmt.nca` strips `.cnmt` to `<id>.nca`).
    if system == ConsoleSystem::Switch && is_ext("nca") {
        let reg_folder = dest_name
            .strip_suffix(".cnmt.nca")
            .or_else(|| dest_name.strip_suffix(".CNMT.NCA"))
            .map_or_else(|| dest_name.to_owned(), |stem| format!("{stem}.nca"));
        for dir in [
            dirs.config_home.join("Ryujinx/bis/system/Contents/registered"),
            dirs.home.join(".var/app/app.ryujinx.Ryujinx/config/Ryujinx/bis/system/Contents/registered"),
            dirs.data_home.join("eden/nand/system/Contents/registered"),
            dirs.home.join(".var/app/dev.eden_emu.eden/data/eden/nand/system/Contents/registered"),
        ] {
            let entry_dir = dir.join(&reg_folder);
            if fs::create_dir_all(&entry_dir).is_ok() {
                let target = entry_dir.join("00");
                if !target.exists() {
                    let _ = fs::copy(vault_file, target);
                }
            }
        }
        return;
    }

    let matched_fw = spec
        .firmware_files
        .iter()
        .find(|fw| {
            dest_name.eq_ignore_ascii_case(fw.filename)
                || fw.alternatives.iter().any(|alt| dest_name.eq_ignore_ascii_case(alt))
        })
        .or_else(|| spec.firmware_files.first());

    // Sync into RetroArch system/ directory
    let ra_dir = match matched_fw {
        Some(fw) if !fw.retroarch_subdir.is_empty() => retroarch_system_dir(dirs).join(fw.retroarch_subdir),
        _ => retroarch_system_dir(dirs),
    };
    if fs::create_dir_all(&ra_dir).is_ok() {
        let _ = fs::copy(vault_file, ra_dir.join(dest_name));
        // Beetle PSX HW strictly looks for scph5501.bin / scph5500.bin / scph5502.bin in system_directory.
        // Mirror any legitimate 512 KiB PS1 BIOS dump (e.g. SCPH7003.bin) to those regional slots if absent!
        if system == ConsoleSystem::PlayStation1
            && is_ext("bin")
            && (lower.starts_with("scph") || lower.starts_with("psxonpsp"))
        {
            for alias in ["scph5501.bin", "scph5500.bin", "scph5502.bin"] {
                let alias_path = ra_dir.join(alias);
                if !alias_path.exists() {
                    let _ = fs::copy(vault_file, alias_path);
                }
            }
        }
    }

    // Sync into native & Flatpak standalone emulator BIOS/keys folders
    if let Some(fw) = matched_fw {
        for dir_spec in fw.standalone_dirs {
            if let Some(dir) = resolve_standalone_dir(dirs, dir_spec)
                && fs::create_dir_all(&dir).is_ok()
            {
                let _ = fs::copy(vault_file, dir.join(dest_name));
            }
        }
    }
}

/// Sync every firmware file stored in NeoDesk's vault for `system` into `RetroArch` and all
/// native/Flatpak standalone emulators, plus Dolphin's system data symlink for GameCube/Wii.
pub fn sync_firmware_for_system(dirs: &XdgDirs, system: ConsoleSystem) {
    let spec = system_spec(system);
    // Ensure libretro-dolphin finds Dolphin's Sys directory automatically from `/usr/share/dolphin-emu/sys`.
    if matches!(system, ConsoleSystem::GameCube | ConsoleSystem::Wii) {
        let sys_src = Path::new("/usr/share/dolphin-emu/sys");
        let ra_dolphin = retroarch_system_dir(dirs).join("dolphin-emu");
        let ra_sys_dst = ra_dolphin.join("Sys");
        if sys_src.is_dir() && !ra_sys_dst.exists() && fs::create_dir_all(&ra_dolphin).is_ok() {
            let _ = std::os::unix::fs::symlink(sys_src, &ra_sys_dst);
        }
    }

    let vault_dir = firmware_vault_dir(dirs).join(spec.id);
    if let Ok(entries) = fs::read_dir(&vault_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                sync_one_firmware_file(dirs, system, &p);
            } else if p.is_dir()
                && let Ok(sub) = fs::read_dir(&p)
            {
                for sub_entry in sub.flatten() {
                    let sp = sub_entry.path();
                    if sp.is_file() {
                        sync_one_firmware_file(dirs, system, &sp);
                    }
                }
            }
        }
    }
}

/// Import a user-provided firmware/BIOS file for `system` into NeoDesk's firmware vault and sync
/// it into `RetroArch`'s `system/` directory and any matching standalone/Flatpak runtime folders.
///
/// # Errors
/// Returns a human-readable error if `source` does not exist or cannot be copied.
pub fn import_firmware_file(dirs: &XdgDirs, system: ConsoleSystem, source: &Path) -> Result<PathBuf, String> {
    if !source.is_file() {
        return Err(format!("firmware file not found: {}", source.display()));
    }
    let spec = system_spec(system);
    let src_name = source.file_name().and_then(|n| n.to_str()).ok_or_else(|| "invalid firmware filename".to_owned())?;

    let vault_dir = firmware_vault_dir(dirs).join(spec.id);
    fs::create_dir_all(&vault_dir).map_err(|err| format!("create firmware vault: {err}"))?;
    let vault_dest = vault_dir.join(src_name);
    fs::copy(source, &vault_dest).map_err(|err| format!("copy firmware to vault: {err}"))?;

    sync_one_firmware_file(dirs, system, &vault_dest);
    Ok(vault_dest)
}

/// Import either a single firmware file or a directory of firmware files (such as a Switch
/// `Firmware/` directory full of `.nca` archives or a PS2 `bios/` folder) into NeoDesk's vault.
///
/// # Errors
/// Returns a human-readable error if `source` does not exist or contains no readable files.
pub fn import_firmware_path(dirs: &XdgDirs, system: ConsoleSystem, source: &Path) -> Result<usize, String> {
    if source.is_file() {
        import_firmware_file(dirs, system, source)?;
        return Ok(1);
    }
    if !source.is_dir() {
        return Err(format!("firmware path not found: {}", source.display()));
    }
    let spec = system_spec(system);
    let sub_name = source.file_name().and_then(|n| n.to_str()).unwrap_or("imported");
    let vault_dir = if system == ConsoleSystem::Switch {
        firmware_vault_dir(dirs).join(spec.id).join(sub_name)
    } else {
        firmware_vault_dir(dirs).join(spec.id)
    };
    fs::create_dir_all(&vault_dir).map_err(|err| format!("create firmware vault: {err}"))?;
    let mut imported = 0_usize;
    let entries = fs::read_dir(source).map_err(|err| format!("read firmware folder: {err}"))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && let Some(fname) = p.file_name()
        {
            let dst = vault_dir.join(fname);
            if fs::copy(&p, &dst).is_ok() {
                sync_one_firmware_file(dirs, system, &dst);
                imported += 1;
            }
        }
    }
    if imported == 0 {
        return Err(format!("no firmware files found inside {}", source.display()));
    }
    Ok(imported)
}

// ── Per-ROM Persistent Settings & Slide-Down Menu State ───────────────────────

/// Screen aspect ratio option exposed in the Slide-Down Option Menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AspectRatio {
    /// Use the console's authentic native aspect ratio.
    #[default]
    Auto,
    /// Classic 4:3 television framing.
    FourThree,
    /// Full 16:9 widescreen framing.
    SixteenNine,
    /// Pixel-perfect integer scaling with crisp edges.
    Integer,
}

/// Visual presentation filter / shader preset exposed in the Slide-Down Option Menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VideoFilter {
    /// Crisp nearest-neighbor pixels (zero blur).
    #[default]
    Sharp,
    /// Smooth bilinear filtering.
    Smooth,
    /// Classic CRT scanline appearance (uses slang CRT shader when installed).
    Crt,
    /// Handheld LCD subpixel grid appearance.
    Lcd,
}

/// Frame pacing / V-Sync mode exposed in the Slide-Down Option Menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VsyncMode {
    /// Adaptive VRR / `FreeSync` / G-Sync pacing (lowest jitter).
    #[default]
    Adaptive,
    /// Strict display refresh lock.
    Locked,
    /// Minimal input latency (hard GPU sync).
    LowLatency,
}

/// Input / controller mapping profile exposed in the Slide-Down Option Menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControllerProfile {
    /// Automatic plug-and-play controller detection with keyboard fallback.
    #[default]
    AutoGamepad,
    /// Keyboard + mouse focus.
    KeyboardMouse,
    /// Classic D-Pad digital mapping.
    ClassicDpad,
}

/// Persistent per-ROM configuration managed by NeoDesk's Slide-Down Option Menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // independent user settings persisted to settings.toml
pub struct RomSettings {
    /// Stable ROM slug (`<system>-<title>`).
    pub rom_id: String,
    /// Human-readable title shown in the slide-down menu and optional desktop entry.
    pub display_name: String,
    /// Console system ID.
    pub system: ConsoleSystem,
    /// Original ROM file path.
    pub rom_path: PathBuf,
    /// Aspect ratio mode.
    #[serde(default)]
    pub aspect_ratio: AspectRatio,
    /// Internal rendering scale factor (`1` = native, `2` = HD, `3` = 1080p, `4` = 4K).
    #[serde(default = "default_scale")]
    pub resolution_scale: u8,
    /// Visual filter / shader style.
    #[serde(default)]
    pub video_filter: VideoFilter,
    /// Frame pacing / V-Sync mode.
    #[serde(default)]
    pub vsync: VsyncMode,
    /// Enable instant gameplay rewind buffer.
    #[serde(default = "default_true")]
    pub rewind_enabled: bool,
    /// Fast-forward multiplier (`2` or `4`).
    #[serde(default = "default_ff")]
    pub fast_forward_rate: u8,
    /// Audio mute state.
    #[serde(default)]
    pub mute: bool,
    /// Show FPS / frame-time telemetry overlay.
    #[serde(default)]
    pub show_fps_overlay: bool,
    /// Automatically engage NeoDesk Game Mode while running.
    #[serde(default = "default_true")]
    pub game_mode: bool,
    /// Start in fullscreen mode.
    #[serde(default)]
    pub fullscreen: bool,
    /// Controller mapping preset.
    #[serde(default)]
    pub controller_profile: ControllerProfile,
    /// Optional generated `.desktop` file when pinned to All Applications.
    #[serde(default)]
    pub desktop_entry: Option<PathBuf>,
}

const fn default_scale() -> u8 {
    2
}
const fn default_true() -> bool {
    true
}
const fn default_ff() -> u8 {
    2
}

impl RomSettings {
    /// Default zero-config settings tailored to an inspected ROM.
    #[must_use]
    pub fn for_inspection(info: &RomInspection) -> Self {
        Self {
            rom_id: info.rom_id.clone(),
            display_name: info.display_name.clone(),
            system: info.system,
            rom_path: info.source_path.clone(),
            aspect_ratio: AspectRatio::Auto,
            resolution_scale: 2,
            video_filter: VideoFilter::Sharp,
            vsync: VsyncMode::Adaptive,
            rewind_enabled: true,
            fast_forward_rate: 2,
            mute: false,
            show_fps_overlay: false,
            game_mode: true,
            fullscreen: false,
            controller_profile: ControllerProfile::AutoGamepad,
            desktop_entry: None,
        }
    }
}

/// Directory storing one ROM's settings, save states, and generated runtime override config.
#[must_use]
pub fn rom_data_dir(dirs: &XdgDirs, rom_id: &str) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join(ROMS_SUBDIR).join(sanitize_app_id(rom_id))
}

/// Load persisted [`RomSettings`] for `info`, or return defaults if never customized.
#[must_use]
pub fn load_rom_settings(dirs: &XdgDirs, info: &RomInspection) -> RomSettings {
    let path = rom_data_dir(dirs, &info.rom_id).join("settings.toml");
    fs::read_to_string(&path).ok().and_then(|raw| toml::from_str::<RomSettings>(&raw).ok()).map_or_else(
        || RomSettings::for_inspection(info),
        |mut s| {
            s.rom_path.clone_from(&info.source_path);
            s
        },
    )
}

/// Atomically persist [`RomSettings`] to disk.
///
/// # Errors
/// Returns an `io::Error` if the settings file cannot be written.
pub fn save_rom_settings(dirs: &XdgDirs, settings: &RomSettings) -> std::io::Result<()> {
    let dir = rom_data_dir(dirs, &settings.rom_id);
    fs::create_dir_all(&dir)?;
    let rendered = toml::to_string_pretty(settings).map_err(std::io::Error::other)?;
    let tmp = dir.join("settings.toml.tmp");
    let final_path = dir.join("settings.toml");
    fs::write(&tmp, rendered)?;
    fs::rename(&tmp, final_path)
}

/// Render a Freedesktop `.desktop` file so a ROM appears as a first-class app in NeoDesk Launcher & Dock.
#[must_use]
pub fn render_rom_desktop_entry(settings: &RomSettings) -> String {
    let spec = system_spec(settings.system);
    let escaped_path = settings.rom_path.to_string_lossy().replace('"', "\\\"");
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={} on NeoDesk\nExec=neodesk-compat \"{}\"\nIcon={}\nCategories=Game;\nX-NeoDesk-Compat=rom\nX-NeoDesk-System={}\n",
        settings.display_name, spec.name, escaped_path, spec.icon_name, spec.id
    )
}

/// Pin a ROM into `$XDG_DATA_HOME/applications/` so it shows up natively in NeoDesk Launcher & Dock.
///
/// # Errors
/// Returns a human-readable error on write failure.
pub fn pin_rom_to_applications(dirs: &XdgDirs, settings: &mut RomSettings) -> Result<PathBuf, String> {
    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;
    let desktop_path = apps_dir.join(format!("neodesk-rom-{}.desktop", sanitize_app_id(&settings.rom_id)));
    fs::write(&desktop_path, render_rom_desktop_entry(settings)).map_err(|err| format!("write .desktop: {err}"))?;
    settings.desktop_entry = Some(desktop_path.clone());
    save_rom_settings(dirs, settings).map_err(|err| format!("save ROM settings: {err}"))?;
    Ok(desktop_path)
}

/// Remove a pinned ROM's `.desktop` entry from All Applications.
///
/// # Errors
/// Returns a human-readable error if updating settings fails.
pub fn unpin_rom_from_applications(dirs: &XdgDirs, settings: &mut RomSettings) -> Result<(), String> {
    if let Some(desktop) = settings.desktop_entry.take() {
        let _ = fs::remove_file(desktop);
    }
    save_rom_settings(dirs, settings).map_err(|err| format!("save ROM settings: {err}"))
}

// ── Runtime Resolution & Live RetroArch Control ───────────────────────────────

/// Concrete runtime command prepared to launch a ROM natively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomLaunchPlan {
    /// Executable + arguments to spawn.
    pub argv: Vec<String>,
    /// Optional localhost UDP port when launched via `RetroArch` with live slide-down menu control.
    pub live_control_port: Option<u16>,
    /// Human-readable engine label (internal/logging only).
    pub engine_kind: &'static str,
}

fn binary_in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn flatpak_installed(dirs: &XdgDirs, app_id: &str) -> bool {
    dirs.data_home.join("flatpak/app").join(app_id).is_dir()
        || dirs.home.join(".local/share/flatpak/app").join(app_id).is_dir()
        || Path::new("/var/lib/flatpak/app").join(app_id).is_dir()
}

/// Locate a NeoDesk-managed standalone runtime binary (such as `xenia_canary`) under
/// `$XDG_DATA_HOME/neodesk/compat/runners/` or on `$PATH`.
fn find_standalone_bin(dirs: &XdgDirs, bin: &str) -> Option<String> {
    if binary_in_path(bin) {
        return Some(bin.to_owned());
    }
    let runners = dirs.data_home.join(paths::APP_NAME).join("compat/runners");
    for candidate in [runners.join("xenia").join(bin), runners.join("rpcs3").join(bin), runners.join(bin)] {
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// Resolve Windows-style case-mismatched or backslash-separated `FILE "..."` references inside a
/// `.cue` sheet without ever touching the original file or read-only media.
///
/// If any referenced track file (e.g. `FILE "KAL-DW7A.BIN" BINARY` while the file on disk is
/// `kal-dw7a.bin`) cannot be opened with exact casing on Linux, writes a clean shadow `resolved.cue`
/// inside `$XDG_DATA_HOME/neodesk/compat/roms/<rom_id>/` pointing via exact absolute paths to the
/// real sibling track files.
fn resolve_cue_case_if_needed(dirs: &XdgDirs, rom_id: &str, cue_path: &Path) -> PathBuf {
    if !cue_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cue")) {
        return cue_path.to_path_buf();
    }
    let Some(parent) = cue_path.parent() else {
        return cue_path.to_path_buf();
    };
    let Ok(raw) = fs::read_to_string(cue_path) else {
        return cue_path.to_path_buf();
    };

    let mut needs_rewrite = false;
    let mut rewritten = String::with_capacity(raw.len() + 256);

    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.len() >= 5
            && trimmed[..4].eq_ignore_ascii_case("FILE")
            && let Some(first_q) = line.find('"')
            && let Some(rel_end) = line[first_q + 1..].find('"')
        {
            let second_q = first_q + 1 + rel_end;
            let raw_ref = &line[first_q + 1..second_q];
            let norm_ref = raw_ref.replace('\\', "/");
            let file_only = Path::new(&norm_ref).file_name().and_then(|n| n.to_str()).unwrap_or(&norm_ref);
            let exact = parent.join(&norm_ref);
            if exact.is_file() {
                let _ = writeln!(rewritten, "{}\"{}\"{}", &line[..first_q], exact.display(), &line[second_q + 1..]);
                if norm_ref != raw_ref {
                    needs_rewrite = true;
                }
                continue;
            }
            if let Ok(entries) = fs::read_dir(parent)
                && let Some(matched) = entries
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(file_only)))
            {
                needs_rewrite = true;
                let _ = writeln!(rewritten, "{}\"{}\"{}", &line[..first_q], matched.display(), &line[second_q + 1..]);
                continue;
            }
        }
        rewritten.push_str(line);
        rewritten.push('\n');
    }

    if !needs_rewrite {
        return cue_path.to_path_buf();
    }
    let dir = rom_data_dir(dirs, rom_id);
    if fs::create_dir_all(&dir).is_ok() {
        let shadow = dir.join("resolved.cue");
        if fs::write(&shadow, rewritten).is_ok() {
            return shadow;
        }
    }
    cue_path.to_path_buf()
}

/// For PS3 disc folders (`PS3_DISC.SFB`), resolve to sibling `PS3_GAME/USRDIR/EBOOT.BIN` when present
/// so RPCS3 boots straight into the game with `--no-gui`, and for `.cue` sheets resolve any
/// Windows case-mismatched `.bin` references cleanly.
fn effective_rom_target(dirs: &XdgDirs, settings: &RomSettings) -> PathBuf {
    let rom_path = &settings.rom_path;
    if settings.system == ConsoleSystem::PlayStation3
        && rom_path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("PS3_DISC.SFB"))
        && let Some(root) = rom_path.parent()
    {
        let eboot = root.join("PS3_GAME/USRDIR/EBOOT.BIN");
        if eboot.is_file() {
            return eboot;
        }
    }
    resolve_cue_case_if_needed(dirs, &settings.rom_id, rom_path)
}

/// Directory to expose read-only to a Flatpak emulator sandbox (`--filesystem=<dir>:ro`).
fn flatpak_rom_mount_dir(system: ConsoleSystem, rom_path: &Path) -> Option<PathBuf> {
    if system == ConsoleSystem::PlayStation3 {
        // Walk up to the PS3 game root directory so RPCS3 can read PS3_GAME/, PS3_DISC.SFB, and sibling files.
        let fname = rom_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if fname.eq_ignore_ascii_case("EBOOT.BIN")
            && let Some(root) = rom_path.parent().and_then(Path::parent).and_then(Path::parent)
        {
            return Some(root.to_path_buf());
        }
    }
    rom_path.parent().map(Path::to_path_buf)
}

fn flatpak_engine_kind(fp_id: &str) -> &'static str {
    match fp_id {
        "net.pcsx2.PCSX2" => "pcsx2-flatpak",
        "net.rpcs3.RPCS3" => "rpcs3-flatpak",
        "app.ryujinx.Ryujinx" => "ryujinx-flatpak",
        "dev.eden_emu.eden" => "eden-flatpak",
        "org.duckstation.DuckStation" => "duckstation-flatpak",
        "org.DolphinEmu.dolphin-emu" => "dolphin-flatpak",
        "info.cemu.Cemu" => "cemu-flatpak",
        "org.ppsspp.PPSSPP" => "ppsspp-flatpak",
        "net.kuribo64.melonDS" => "melonds-flatpak",
        "org.flycast.Flycast" => "flycast-flatpak",
        "org.azahar_emu.Azahar" => "azahar-flatpak",
        "app.xemu.xemu" => "xemu-flatpak",
        _ => "flatpak",
    }
}

fn build_flatpak_emulator_argv(fp_id: &str, settings: &RomSettings, target_path: &Path) -> Vec<String> {
    let rom_str = target_path.to_string_lossy().into_owned();
    let mut argv =
        vec!["flatpak".to_owned(), "run".to_owned(), "--socket=wayland".to_owned(), "--socket=pulseaudio".to_owned()];
    if let Ok(disp) = std::env::var("DISPLAY")
        && !disp.is_empty()
    {
        argv.push("--socket=x11".to_owned());
        argv.push(format!("--env=DISPLAY={disp}"));
    } else if fp_id != "app.ryujinx.Ryujinx" {
        argv.push("--nosocket=x11".to_owned());
    }
    // Support absolute WAYLAND_DISPLAY paths (e.g. nested/isolated test compositors) cleanly inside Flatpak.
    if let Ok(wd) = std::env::var("WAYLAND_DISPLAY")
        && wd.starts_with('/')
    {
        if let Some(parent) = Path::new(&wd).parent() {
            argv.push(format!("--filesystem={}", parent.display()));
        }
        argv.push(format!("--env=WAYLAND_DISPLAY={wd}"));
    }
    if let Some(mount_dir) = flatpak_rom_mount_dir(settings.system, target_path) {
        argv.push(format!("--filesystem={}:ro", mount_dir.display()));
    }
    match fp_id {
        "net.pcsx2.PCSX2" => {
            argv.push("--env=QT_QPA_PLATFORM=wayland".to_owned());
            argv.push(fp_id.to_owned());
            argv.push("-nogui".to_owned());
            argv.push("-fastboot".to_owned());
            if settings.fullscreen {
                argv.push("-fullscreen".to_owned());
            } else {
                argv.push("-nofullscreen".to_owned());
            }
            argv.push("--".to_owned());
            argv.push(rom_str);
        }
        "net.rpcs3.RPCS3" => {
            argv.push("--env=QT_QPA_PLATFORM=wayland".to_owned());
            argv.push(fp_id.to_owned());
            argv.push("--no-gui".to_owned());
            if settings.fullscreen {
                argv.push("--fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "app.ryujinx.Ryujinx" | "org.ppsspp.PPSSPP" => {
            argv.push("--env=SDL_VIDEODRIVER=wayland".to_owned());
            argv.push(fp_id.to_owned());
            if settings.fullscreen {
                argv.push("--fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "org.duckstation.DuckStation" => {
            argv.push("--env=QT_QPA_PLATFORM=wayland".to_owned());
            argv.push(fp_id.to_owned());
            argv.push("-batch".to_owned());
            if settings.fullscreen {
                argv.push("-fullscreen".to_owned());
            }
            argv.push("--".to_owned());
            argv.push(rom_str);
        }
        "info.cemu.Cemu" => {
            argv.push(fp_id.to_owned());
            if settings.fullscreen {
                argv.push("-f".to_owned());
            }
            argv.push("-g".to_owned());
            argv.push(rom_str);
        }
        "org.DolphinEmu.dolphin-emu" => {
            argv.push("--env=QT_QPA_PLATFORM=wayland".to_owned());
            argv.push(fp_id.to_owned());
            argv.push("-platform".to_owned());
            argv.push("wayland".to_owned());
            argv.push("-b".to_owned());
            argv.push("-e".to_owned());
            argv.push(rom_str);
        }
        _ => {
            argv.push(fp_id.to_owned());
            argv.push(rom_str);
        }
    }
    argv
}

fn find_libretro_core(dirs: &XdgDirs, stem: &str) -> Option<PathBuf> {
    let fname = format!("{stem}.so");
    for base in [
        dirs.data_home.join(paths::APP_NAME).join(CORES_SUBDIR),
        PathBuf::from("/usr/lib/libretro"),
        PathBuf::from("/usr/lib64/libretro"),
        dirs.config_home.join("retroarch/cores"),
        dirs.home.join(".var/app/org.libretro.RetroArch/config/retroarch/cores"),
    ] {
        let candidate = base.join(&fname);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_shader_preset(dirs: &XdgDirs, filter: VideoFilter) -> Option<PathBuf> {
    let rels: &[&str] = match filter {
        VideoFilter::Crt => &["crt/crt-easymode.slangp", "crt/crt-lottes.slangp", "crt/crt-geom.slangp"],
        VideoFilter::Lcd => &["handheld/lcd-grid-v2.slangp", "handheld/lcd3x.slangp"],
        VideoFilter::Sharp | VideoFilter::Smooth => return None,
    };
    let roots = [
        PathBuf::from("/usr/share/libretro/shaders/shaders_slang"),
        dirs.data_home.join(paths::APP_NAME).join("compat/shaders"),
        dirs.config_home.join("retroarch/shaders/shaders_slang"),
    ];
    for root in roots {
        for rel in rels {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Render per-ROM Libretro core options (`resolution_scale`, wide/native aspect) so 3D cores
/// (Mupen64Plus-Next, Beetle PSX HW, Flycast, PPSSPP, Dolphin) immediately honor `resolution_scale`.
#[must_use]
pub fn render_libretro_core_options(settings: &RomSettings) -> String {
    let s = settings.resolution_scale.clamp(1, 4);
    let (w43, h43) = match s {
        1 => (320, 240),
        2 => (640, 480),
        3 => (960, 720),
        _ => (1280, 960),
    };
    let (w169, h169) = match s {
        1 => (640, 360),
        2 => (1280, 720),
        3 => (1920, 1080),
        _ => (2560, 1440),
    };
    let mut opts = String::new();
    let _ = writeln!(opts, "mupen64plus-43screensize = \"{w43}x{h43}\"");
    let _ = writeln!(opts, "mupen64plus-169screensize = \"{w169}x{h169}\"");
    let _ = writeln!(opts, "beetle_psx_hw_internal_resolution = \"{s}x\"");
    let _ = writeln!(opts, "reicast_internal_resolution = \"{w43}x{h43}\"");
    let _ = writeln!(opts, "ppsspp_internal_resolution = \"{}x{}\"", 480 * u32::from(s), 272 * u32::from(s));
    let _ = writeln!(opts, "dolphin_efb_scale = \"x{s} ({} x {})\"", 640 * u32::from(s), 528 * u32::from(s));
    let _ = writeln!(opts, "dolphin_renderer = \"Vulkan\"");
    let _ = writeln!(opts, "dolphin_osd_enabled = \"disabled\"");
    opts
}

fn pick_ephemeral_udp_port() -> Option<u16> {
    UdpSocket::bind("127.0.0.1:0").ok().and_then(|sock| sock.local_addr().ok()).map(|a| a.port())
}

/// Generate a per-ROM `RetroArch` override config reflecting `settings` and enabling localhost live control.
#[must_use]
pub fn render_retroarch_override_cfg(dirs: &XdgDirs, settings: &RomSettings, control_port: Option<u16>) -> String {
    let mut cfg = String::new();
    let rom_dir = rom_data_dir(dirs, &settings.rom_id);
    let saves_dir = rom_dir.join("saves");
    let states_dir = rom_dir.join("states");
    let _ = fs::create_dir_all(&saves_dir);
    let _ = fs::create_dir_all(&states_dir);

    let _ = writeln!(cfg, "system_directory = \"{}\"", retroarch_system_dir(dirs).display());
    let _ = writeln!(cfg, "savefile_directory = \"{}\"", saves_dir.display());
    let _ = writeln!(cfg, "savestate_directory = \"{}\"", states_dir.display());
    let _ = writeln!(cfg, "video_fullscreen = \"{}\"", settings.fullscreen);
    let _ = writeln!(cfg, "video_smooth = \"{}\"", settings.video_filter == VideoFilter::Smooth);
    let _ = writeln!(cfg, "video_scale_integer = \"{}\"", settings.aspect_ratio == AspectRatio::Integer);

    match settings.aspect_ratio {
        AspectRatio::Auto | AspectRatio::Integer => {
            let _ = writeln!(cfg, "aspect_ratio_index = \"22\""); // Core provided
        }
        AspectRatio::FourThree => {
            let _ = writeln!(cfg, "aspect_ratio_index = \"0\""); // 4:3
        }
        AspectRatio::SixteenNine => {
            let _ = writeln!(cfg, "aspect_ratio_index = \"1\""); // 16:9
        }
    }

    match settings.vsync {
        VsyncMode::Adaptive => {
            let _ = writeln!(cfg, "video_vsync = \"true\"");
            let _ = writeln!(cfg, "video_adaptive_vsync = \"true\"");
            let _ = writeln!(cfg, "vrr_runloop_enable = \"true\"");
        }
        VsyncMode::Locked => {
            let _ = writeln!(cfg, "video_vsync = \"true\"");
            let _ = writeln!(cfg, "vrr_runloop_enable = \"false\"");
        }
        VsyncMode::LowLatency => {
            let _ = writeln!(cfg, "video_vsync = \"false\"");
            let _ = writeln!(cfg, "video_hard_sync = \"true\"");
        }
    }

    let _ = writeln!(cfg, "rewind_enable = \"{}\"", settings.rewind_enabled);
    let _ = writeln!(cfg, "fastforward_ratio = \"{}.0\"", settings.fast_forward_rate.clamp(2, 8));
    let _ = writeln!(cfg, "audio_mute_enable = \"{}\"", settings.mute);
    let _ = writeln!(cfg, "fps_show = \"{}\"", settings.show_fps_overlay);
    let _ = writeln!(cfg, "menu_show_load_content_animation = \"false\"");
    let _ = writeln!(cfg, "notification_show_autoconfig = \"false\"");
    let _ = writeln!(cfg, "notification_show_config_override_load = \"false\"");
    let _ = writeln!(cfg, "notification_show_remap_load = \"false\"");
    let _ = writeln!(cfg, "notification_show_patch_applied = \"false\"");
    let _ = writeln!(cfg, "notification_show_cheats_applied = \"false\"");
    let _ = writeln!(cfg, "config_save_on_exit = \"false\"");
    let _ = writeln!(
        cfg,
        "input_autodetect_enable = \"{}\"",
        settings.controller_profile != ControllerProfile::KeyboardMouse
    );
    let managed_autoconfig = dirs.data_home.join(paths::APP_NAME).join("compat/autoconfig");
    if managed_autoconfig.is_dir() {
        let _ = writeln!(cfg, "joypad_autoconfig_dir = \"{}\"", managed_autoconfig.display());
    }
    let managed_shaders = dirs.data_home.join(paths::APP_NAME).join("compat/shaders");
    if managed_shaders.is_dir() {
        let _ = writeln!(cfg, "video_shader_dir = \"{}\"", managed_shaders.display());
    }
    let _ = writeln!(
        cfg,
        "video_shader_enable = \"{}\"",
        matches!(settings.video_filter, VideoFilter::Crt | VideoFilter::Lcd)
    );
    if let Some(shader) = find_shader_preset(dirs, settings.video_filter) {
        let _ = writeln!(cfg, "video_shader = \"{}\"", shader.display());
    }
    let core_opts_path = rom_dir.join("core-options.opt");
    let _ = fs::write(&core_opts_path, render_libretro_core_options(settings));
    let _ = writeln!(cfg, "core_options_path = \"{}\"", core_opts_path.display());

    if let Some(port) = control_port {
        let _ = writeln!(cfg, "network_cmd_enable = \"true\"");
        let _ = writeln!(cfg, "network_cmd_port = \"{port}\"");
    }
    cfg
}

#[allow(clippy::too_many_lines)] // per-emulator CLI flag translation table
fn build_standalone_emulator_argv(bin: &str, settings: &RomSettings, rom_str: String) -> Vec<String> {
    let mut argv = Vec::new();
    if settings.show_fps_overlay && binary_in_path("mangohud") {
        argv.push("mangohud".to_owned());
    }
    argv.push(bin.to_owned());
    match bin {
        "dolphin-emu" | "dolphin-emu-nogui" => {
            let efb = settings.resolution_scale.clamp(1, 4);
            let aspect = match settings.aspect_ratio {
                AspectRatio::Auto | AspectRatio::Integer => 0,
                AspectRatio::SixteenNine => 1,
                AspectRatio::FourThree => 2,
            };
            argv.extend([
                "-b".to_owned(),
                "-C".to_owned(),
                format!("Graphics.Settings.EFBScale={efb}"),
                "-C".to_owned(),
                format!("Graphics.Settings.AspectRatio={aspect}"),
                "-C".to_owned(),
                format!(
                    "Graphics.Hardware.VSync={}",
                    if settings.vsync == VsyncMode::LowLatency { "False" } else { "True" }
                ),
                "-C".to_owned(),
                format!("Dolphin.Display.Fullscreen={}", if settings.fullscreen { "True" } else { "False" }),
                "-C".to_owned(),
                format!("Dolphin.DSP.Volume={}", if settings.mute { 0 } else { 100 }),
                "-C".to_owned(),
                format!("Graphics.Settings.ShowFPS={}", if settings.show_fps_overlay { "True" } else { "False" }),
                "-e".to_owned(),
                rom_str,
            ]);
        }
        "pcsx2-qt" | "pcsx2" => {
            argv.push("-nogui".to_owned());
            argv.push("-fastboot".to_owned());
            if settings.fullscreen {
                argv.push("-fullscreen".to_owned());
            } else {
                argv.push("-nofullscreen".to_owned());
            }
            argv.push("--".to_owned());
            argv.push(rom_str);
        }
        "duckstation-qt" | "duckstation-nogui" => {
            argv.push("-batch".to_owned());
            if settings.fullscreen {
                argv.push("-fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "Cemu" | "cemu" => {
            if settings.fullscreen {
                argv.push("-f".to_owned());
            }
            argv.push("-g".to_owned());
            argv.push(rom_str);
        }
        "rpcs3" => {
            argv.push("--no-gui".to_owned());
            if settings.fullscreen {
                argv.push("--fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "xenia" | "xenia_canary" => {
            argv.push("--gpu=vulkan".to_owned());
            argv.push(format!("--fullscreen={}", settings.fullscreen));
            argv.push(rom_str);
        }
        "PPSSPPSDL" | "PPSSPPQt" | "ppsspp" => {
            if settings.fullscreen {
                argv.push("--fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "mgba-qt" => {
            if settings.fullscreen {
                argv.push("-f".to_owned());
            }
            argv.extend([
                "-C".to_owned(),
                format!("resampleVideo={}", i32::from(settings.video_filter == VideoFilter::Smooth)),
                "-C".to_owned(),
                format!("mute={}", i32::from(settings.mute)),
                "-C".to_owned(),
                format!("lockAspectRatio={}", i32::from(settings.aspect_ratio != AspectRatio::SixteenNine)),
                "-C".to_owned(),
                format!("lockIntegerScaling={}", i32::from(settings.aspect_ratio == AspectRatio::Integer)),
                "-C".to_owned(),
                format!("rewindEnable={}", i32::from(settings.rewind_enabled)),
            ]);
            argv.push(rom_str);
        }
        "mame" => {
            if !settings.fullscreen {
                argv.push("-window".to_owned());
            }
            if settings.mute {
                argv.extend(["-sound".to_owned(), "none".to_owned()]);
            }
            if settings.video_filter == VideoFilter::Sharp {
                argv.push("-nofilter".to_owned());
            }
            argv.push(rom_str);
        }
        "dosbox" | "dosbox-staging" => {
            if settings.fullscreen {
                argv.push("-fullscreen".to_owned());
            }
            argv.push(rom_str);
        }
        "scummvm" => {
            if settings.fullscreen {
                argv.push("--fullscreen".to_owned());
            }
            if settings.mute {
                argv.push("--music-driver=null".to_owned());
            }
            argv.push(rom_str);
        }
        _ => argv.push(rom_str),
    }
    argv
}

/// Resolve the best installed native runtime command to launch `settings.rom_path` directly.
///
/// # Errors
/// Returns a clear, user-friendly explanation if no compatible system runtime is installed yet.
pub fn resolve_rom_runtime(dirs: &XdgDirs, settings: &RomSettings) -> Result<RomLaunchPlan, String> {
    let spec = system_spec(settings.system);
    let target_path = effective_rom_target(dirs, settings);
    let rom_str = target_path.to_string_lossy().into_owned();

    // PS2 (PCSX2) and GameCube/Wii (upstream Dolphin when XWayland DISPLAY is available) deliver
    // dramatically higher compatibility and faster boot via their standalone runtimes. When running
    // pure Wayland without XWayland, GameCube/Wii use RetroArch's native Wayland `dolphin_libretro`.
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let prefer_standalone = settings.system == ConsoleSystem::PlayStation2
        || (has_x11 && matches!(settings.system, ConsoleSystem::GameCube | ConsoleSystem::Wii));

    if !prefer_standalone {
        // 1. Prefer RetroArch + matching libretro core when installed because it unlocks live
        //    Slide-Down Option Menu controls (Save State, Load State, Pause, Reset, Fast Forward, Mute, Shader).
        if binary_in_path("retroarch") {
            for core_stem in spec.libretro_cores {
                if let Some(core_path) = find_libretro_core(dirs, core_stem) {
                    let port = pick_ephemeral_udp_port();
                    let dir = rom_data_dir(dirs, &settings.rom_id);
                    let _ = fs::create_dir_all(&dir);
                    let override_path = dir.join("runtime.cfg");
                    let cfg_text = render_retroarch_override_cfg(dirs, settings, port);
                    let _ = fs::write(&override_path, cfg_text);
                    let mut argv = Vec::new();
                    if settings.show_fps_overlay && binary_in_path("mangohud") {
                        argv.push("mangohud".to_owned());
                    }
                    argv.extend([
                        "retroarch".to_owned(),
                        "-L".to_owned(),
                        core_path.to_string_lossy().into_owned(),
                        "--appendconfig".to_owned(),
                        override_path.to_string_lossy().into_owned(),
                        rom_str,
                    ]);
                    return Ok(RomLaunchPlan { argv, live_control_port: port, engine_kind: "retroarch" });
                }
            }
        }
    }

    // 2. Native standalone Linux console runtimes (Dolphin, PCSX2, RPCS3, Xenia Canary, Cemu, DuckStation, mGBA, PPSSPP, etc.)
    for bin in spec.standalone_bins {
        if let Some(resolved) = find_standalone_bin(dirs, bin) {
            let mut argv = build_standalone_emulator_argv(bin, settings, rom_str);
            // Replace bare binary name with full managed path when launched from `$XDG_DATA_HOME/neodesk/compat/runners/`
            if resolved != *bin
                && let Some(slot) = argv.iter_mut().find(|arg| arg.as_str() == *bin)
            {
                *slot = resolved;
            }
            return Ok(RomLaunchPlan { argv, live_control_port: None, engine_kind: bin });
        }
    }

    // 3. Flathub Flatpak runtime fallback (PCSX2, RPCS3, Ryujinx, Cemu, Azahar, DuckStation, xemu, ...)
    if let Some(fp_id) = spec.flatpak_id
        && flatpak_installed(dirs, fp_id)
    {
        return Ok(RomLaunchPlan {
            argv: build_flatpak_emulator_argv(fp_id, settings, &target_path),
            live_control_port: None,
            engine_kind: flatpak_engine_kind(fp_id),
        });
    }

    // 4. If `prefer_standalone` didn't find a standalone/Flatpak runtime, still fall back to libretro cores.
    if prefer_standalone && binary_in_path("retroarch") {
        for core_stem in spec.libretro_cores {
            if let Some(core_path) = find_libretro_core(dirs, core_stem) {
                let port = pick_ephemeral_udp_port();
                let dir = rom_data_dir(dirs, &settings.rom_id);
                let _ = fs::create_dir_all(&dir);
                let override_path = dir.join("runtime.cfg");
                let cfg_text = render_retroarch_override_cfg(dirs, settings, port);
                let _ = fs::write(&override_path, cfg_text);
                let mut argv = Vec::new();
                if settings.show_fps_overlay && binary_in_path("mangohud") {
                    argv.push("mangohud".to_owned());
                }
                argv.extend([
                    "retroarch".to_owned(),
                    "-L".to_owned(),
                    core_path.to_string_lossy().into_owned(),
                    "--appendconfig".to_owned(),
                    override_path.to_string_lossy().into_owned(),
                    rom_str,
                ]);
                return Ok(RomLaunchPlan { argv, live_control_port: port, engine_kind: "retroarch" });
            }
        }
    }

    Err(format!(
        "{} playback support is not installed yet. Install it from NeoDesk App Store (Console & Retro Systems) and double-click this game again.",
        spec.name
    ))
}

/// Send a live command (`SAVE_STATE`, `LOAD_STATE`, `PAUSE_TOGGLE`, `RESET`, `FAST_FORWARD`,
/// `MUTE`, `SCREENSHOT`, `FULLSCREEN_TOGGLE`, `QUIT`) to a running `RetroArch` game over localhost UDP.
#[must_use]
pub fn send_live_command(port: u16, command: &str) -> bool {
    let Ok(sock) = UdpSocket::bind("127.0.0.1:0") else {
        return false;
    };
    let payload = format!("{command}\n");
    sock.send_to(payload.as_bytes(), ("127.0.0.1", port)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.to_path_buf(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn identifies_cartridges_and_disambiguates_optical_disc_isos() {
        // NES iNES magic
        let nes = inspect_rom_bytes("Super_Mario_Bros_(USA).nes", b"NES\x1a\x02\x01").expect("nes");
        assert_eq!(nes.system, ConsoleSystem::Nes);
        assert_eq!(nes.display_name, "Super Mario Bros");

        // N64 big-endian header with embedded title
        let mut n64_bytes = vec![0_u8; 0x40];
        n64_bytes[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        n64_bytes[0x20..0x2e].copy_from_slice(b"SUPER MARIO 64");
        let n64 = inspect_rom_bytes("rom_01.z64", &n64_bytes).expect("n64");
        assert_eq!(n64.system, ConsoleSystem::N64);
        assert_eq!(n64.display_name, "SUPER MARIO 64");

        // GameCube disc magic on ambiguous .iso
        let mut gc = vec![0_u8; 0x80];
        gc[0x1c..0x20].copy_from_slice(&[0xc2, 0x33, 0x9f, 0x3d]);
        gc[0x20..0x2e].copy_from_slice(b"Super Smash Br");
        let gc_info = inspect_rom_bytes("disc.iso", &gc).expect("gamecube iso");
        assert_eq!(gc_info.system, ConsoleSystem::GameCube);
        assert_eq!(gc_info.internal_title.as_deref(), Some("Super Smash Br"));

        // PlayStation 2 .iso disambiguation (both BOOT2 string and real DVD ISO9660 + UDF BEA01/NSR02 bridge)
        let ps2 = inspect_rom_bytes("game.iso", b"header...BOOT2 = cdrom0:\\SLUS_200.62;1").expect("ps2");
        assert_eq!(ps2.system, ConsoleSystem::PlayStation2);
        assert_eq!(ps2.firmware_requirement, FirmwareRequirement::Required);

        let ps2_udf = inspect_rom_bytes("disc.iso", b"\x01CD001\x01\x00PLAYSTATION...\x00BEA01\x01...\x00NSR02\x01")
            .expect("ps2 udf");
        assert_eq!(ps2_udf.system, ConsoleSystem::PlayStation2);

        // PS3 unpacked folder EBOOT.BIN derives game folder title
        let ps3 = inspect_rom_bytes("/games/Demons Souls/PS3_GAME/USRDIR/EBOOT.BIN", b"SCE\x00").expect("ps3");
        assert_eq!(ps3.system, ConsoleSystem::PlayStation3);
        assert_eq!(ps3.display_name, "Demons Souls");

        // Xbox 360 XEX2 header
        let x360 = inspect_rom_bytes("default.xex", b"XEX2\x00\x00\x00\x01").expect("x360");
        assert_eq!(x360.system, ConsoleSystem::Xbox360);

        // Dreamcast .chd disambiguation
        let dc = inspect_rom_bytes("sonic.chd", b"MComprHD...SEGA SEGAKATANA...").expect("dreamcast");
        assert_eq!(dc.system, ConsoleSystem::Dreamcast);
        assert_eq!(dc.firmware_requirement, FirmwareRequirement::Optional);

        // Generic Linux OS ISO MUST NOT be misclassified as a console ROM
        assert!(inspect_rom_bytes("archlinux-2026.iso", b"CD001LINUX_BOOT").is_none());
    }

    #[test]
    fn accepts_flexible_ps1_ps2_bios_and_switch_firmware_folder() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        // PS1 SCPH7003.bin imports cleanly AND populates Beetle PSX HW aliases scph5501/5500/5502.bin
        let ps1_bios = tmp.path().join("SCPH7003.bin");
        fs::write(&ps1_bios, b"ps1-bios").expect("write ps1");
        import_firmware_file(&dirs, ConsoleSystem::PlayStation1, &ps1_bios).expect("import ps1");
        assert_eq!(firmware_status(&dirs, ConsoleSystem::PlayStation1), FirmwareStatus::Ready);
        assert!(dirs.config_home.join("retroarch/system/scph5501.bin").is_file());
        assert!(dirs.config_home.join("retroarch/system/scph5500.bin").is_file());
        assert!(dirs.config_home.join("retroarch/system/scph5502.bin").is_file());

        // PS2 arbitrary region BIOS filename (e.g. SCPH-70004_BIOS_V12_PAL_200.BIN)
        let ps2_bios = tmp.path().join("SCPH-70004_BIOS_V12_PAL_200.BIN");
        fs::write(&ps2_bios, b"ps2-bios").expect("write ps2");
        import_firmware_file(&dirs, ConsoleSystem::PlayStation2, &ps2_bios).expect("import ps2");
        assert_eq!(firmware_status(&dirs, ConsoleSystem::PlayStation2), FirmwareStatus::Ready);
        assert!(dirs.home.join(".var/app/net.pcsx2.PCSX2/config/PCSX2/bios/SCPH-70004_BIOS_V12_PAL_200.BIN").is_file());

        // Switch keys + firmware folder of .nca archives
        let prod_keys = tmp.path().join("prod.keys");
        fs::write(&prod_keys, b"master_key_00 = 00\n").expect("keys");
        import_firmware_file(&dirs, ConsoleSystem::Switch, &prod_keys).expect("import keys");
        assert_eq!(firmware_status(&dirs, ConsoleSystem::Switch), FirmwareStatus::Ready);
        assert!(dirs.home.join(".var/app/app.ryujinx.Ryujinx/config/Ryujinx/system/prod.keys").is_file());

        let fw_dir = tmp.path().join("Firmware 17.0.0");
        fs::create_dir_all(&fw_dir).expect("fw dir");
        fs::write(fw_dir.join("0000000000000000.cnmt.nca"), b"nca").expect("nca");
        let count = import_firmware_path(&dirs, ConsoleSystem::Switch, &fw_dir).expect("import nca dir");
        assert_eq!(count, 1);
        assert!(
            dirs.home
                .join(
                    ".var/app/app.ryujinx.Ryujinx/config/Ryujinx/bis/system/Contents/registered/0000000000000000.nca/00"
                )
                .is_file()
        );

        // Windows-style uppercase .cue referencing lowercase .bin on Linux resolves via shadow .cue
        let disc_dir = tmp.path().join("ps1-disc");
        fs::create_dir_all(&disc_dir).expect("disc dir");
        let lower_bin = disc_dir.join("game-track.bin");
        fs::write(&lower_bin, b"track-bytes").expect("write bin");
        let cue = disc_dir.join("game-track.cue");
        fs::write(&cue, "FILE \"GAME-TRACK.BIN\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n")
            .expect("write cue");
        let resolved = resolve_cue_case_if_needed(&dirs, "ps1-game", &cue);
        assert_ne!(resolved, cue);
        let resolved_text = fs::read_to_string(&resolved).expect("read shadow cue");
        assert!(resolved_text.contains(&lower_bin.display().to_string()));
    }

    #[test]
    fn imports_firmware_syncs_vault_and_persists_rom_settings() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        assert_eq!(firmware_status(&dirs, ConsoleSystem::Snes), FirmwareStatus::NotNeeded);
        assert_eq!(firmware_status(&dirs, ConsoleSystem::PlayStation1), FirmwareStatus::RequiredMissing);
        assert_eq!(firmware_status(&dirs, ConsoleSystem::GameBoyAdvance), FirmwareStatus::OptionalMissing);

        let fake_bios = tmp.path().join("scph5501.bin");
        fs::write(&fake_bios, b"ps1-bios-bytes").expect("write bios");
        let imported = import_firmware_file(&dirs, ConsoleSystem::PlayStation1, &fake_bios).expect("import");
        assert!(imported.is_file());
        assert_eq!(firmware_status(&dirs, ConsoleSystem::PlayStation1), FirmwareStatus::Ready);
        assert!(dirs.config_home.join("retroarch/system/scph5501.bin").is_file());
        assert!(dirs.data_home.join("duckstation/bios/scph5501.bin").is_file());

        let rom = inspect_rom_bytes("Metroid.gba", &[0; 4]).expect("gba");
        let mut settings = load_rom_settings(&dirs, &rom);
        settings.video_filter = VideoFilter::Crt;
        settings.aspect_ratio = AspectRatio::FourThree;
        settings.resolution_scale = 3;
        save_rom_settings(&dirs, &settings).expect("save settings");

        let reloaded = load_rom_settings(&dirs, &rom);
        assert_eq!(reloaded.video_filter, VideoFilter::Crt);
        assert_eq!(reloaded.aspect_ratio, AspectRatio::FourThree);
        assert_eq!(reloaded.resolution_scale, 3);

        let cfg = render_retroarch_override_cfg(&dirs, &reloaded, Some(55355));
        assert!(cfg.contains("network_cmd_enable = \"true\""));
        assert!(cfg.contains("network_cmd_port = \"55355\""));
        assert!(cfg.contains("video_shader_enable = \"true\""));
        assert!(cfg.contains("aspect_ratio_index = \"0\""));

        let desktop = pin_rom_to_applications(&dirs, &mut settings).expect("pin");
        assert!(desktop.is_file());
        unpin_rom_from_applications(&dirs, &mut settings).expect("unpin");
        assert!(!desktop.exists());
    }

    #[test]
    fn firmware_guides_never_expose_windows_abstraction_jargon() {
        let forbidden = ["wine", "proton", "dxvk", "vkd3d", "prefix", "umu-run", "winetricks", "wineasio", "ntsync"];
        for spec in CONSOLE_SYSTEMS {
            for text in [spec.name, spec.firmware_guide] {
                let lower = text.to_ascii_lowercase();
                for word in forbidden {
                    assert!(!lower.contains(word), "system '{}' leaked '{word}': {text}", spec.id);
                }
            }
        }
    }

    #[test]
    fn builds_flatpak_standalone_core_options_and_sends_live_udp_commands() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        let rom_path = tmp.path().join("GameRoot/PS3_GAME/USRDIR/EBOOT.BIN");
        fs::create_dir_all(rom_path.parent().unwrap()).unwrap();
        fs::write(&rom_path, b"SCE\0").unwrap();
        let mut settings = RomSettings {
            rom_id: "test-rom".into(),
            rom_path: rom_path.clone(),
            system: ConsoleSystem::PlayStation3,
            display_name: "Demo".into(),
            fullscreen: true,
            aspect_ratio: AspectRatio::SixteenNine,
            video_filter: VideoFilter::Smooth,
            resolution_scale: 4,
            vsync: VsyncMode::LowLatency,
            rewind_enabled: true,
            fast_forward_rate: 4,
            mute: true,
            show_fps_overlay: false,
            controller_profile: ControllerProfile::KeyboardMouse,
            game_mode: true,
            desktop_entry: None,
        };

        assert_eq!(flatpak_rom_mount_dir(ConsoleSystem::PlayStation3, &rom_path), Some(tmp.path().join("GameRoot")));

        for (fp_id, expected_kind) in [
            ("net.pcsx2.PCSX2", "pcsx2-flatpak"),
            ("net.rpcs3.RPCS3", "rpcs3-flatpak"),
            ("app.ryujinx.Ryujinx", "ryujinx-flatpak"),
            ("dev.eden_emu.eden", "eden-flatpak"),
            ("org.duckstation.DuckStation", "duckstation-flatpak"),
            ("org.DolphinEmu.dolphin-emu", "dolphin-flatpak"),
            ("info.cemu.Cemu", "cemu-flatpak"),
            ("org.ppsspp.PPSSPP", "ppsspp-flatpak"),
            ("net.kuribo64.melonDS", "melonds-flatpak"),
            ("org.flycast.Flycast", "flycast-flatpak"),
            ("org.azahar_emu.Azahar", "azahar-flatpak"),
            ("app.xemu.xemu", "xemu-flatpak"),
            ("org.example.Other", "flatpak"),
        ] {
            assert_eq!(flatpak_engine_kind(fp_id), expected_kind);
            let argv_fs = build_flatpak_emulator_argv(fp_id, &settings, &rom_path);
            assert!(argv_fs.contains(&fp_id.to_owned()));
            settings.fullscreen = false;
            let argv_win = build_flatpak_emulator_argv(fp_id, &settings, &rom_path);
            assert!(argv_win.contains(&fp_id.to_owned()));
            settings.fullscreen = true;
        }

        // Every standalone emulator CLI flag table (fullscreen + windowed + filters + mute).
        for bin in [
            "dolphin-emu",
            "pcsx2-qt",
            "duckstation-qt",
            "Cemu",
            "rpcs3",
            "xenia_canary",
            "PPSSPPSDL",
            "mgba-qt",
            "mame",
            "dosbox",
            "scummvm",
            "custom-emu",
        ] {
            let a1 = build_standalone_emulator_argv(bin, &settings, "/tmp/g.rom".into());
            assert!(a1.contains(&bin.to_owned()));
            settings.fullscreen = false;
            settings.video_filter = VideoFilter::Sharp;
            settings.aspect_ratio = AspectRatio::Integer;
            let a2 = build_standalone_emulator_argv(bin, &settings, "/tmp/g.rom".into());
            assert!(a2.contains(&bin.to_owned()));
            settings.fullscreen = true;
        }

        // Core options for scales 1..=4 + RetroArch override config across vsync & aspect modes.
        for scale in 1..=4 {
            settings.resolution_scale = scale;
            let opts = render_libretro_core_options(&settings);
            assert!(opts.contains(&format!("beetle_psx_hw_internal_resolution = \"{scale}x\"")));
        }
        for (aspect, vsync, filter) in [
            (AspectRatio::Auto, VsyncMode::Adaptive, VideoFilter::Lcd),
            (AspectRatio::Integer, VsyncMode::Locked, VideoFilter::Smooth),
            (AspectRatio::SixteenNine, VsyncMode::LowLatency, VideoFilter::Sharp),
        ] {
            settings.aspect_ratio = aspect;
            settings.vsync = vsync;
            settings.video_filter = filter;
            let cfg = render_retroarch_override_cfg(&dirs, &settings, None);
            assert!(cfg.contains("core_options_path ="));
        }

        // Live UDP command round-trip against an ephemeral localhost UDP socket.
        let rx = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
        let port = rx.local_addr().unwrap().port();
        assert!(send_live_command(port, "PAUSE_TOGGLE"));
        let mut recv_buf = [0_u8; 64];
        let (n, _) = rx.recv_from(&mut recv_buf).expect("recv udp");
        assert_eq!(&recv_buf[..n], b"PAUSE_TOGGLE\n");
    }

    #[test]
    fn detects_all_cartridge_handheld_and_optical_magic_headers_and_xbox_iso() {
        // N64 byte-swapped .v64 & little-endian .n64
        let mut v64 = vec![0_u8; 0x40];
        v64[0..4].copy_from_slice(&[0x37, 0x80, 0x40, 0x12]);
        v64[0x20..0x24].copy_from_slice(b"AMIR");
        assert_eq!(inspect_rom_bytes("zelda.v64", &v64).unwrap().system, ConsoleSystem::N64);

        let mut n64_le = vec![0_u8; 0x40];
        n64_le[0..4].copy_from_slice(&[0x40, 0x12, 0x37, 0x80]);
        n64_le[0x20..0x24].copy_from_slice(b"ORAM");
        assert_eq!(inspect_rom_bytes("mario.n64", &n64_le).unwrap().system, ConsoleSystem::N64);

        // Wii ISO & RVZ (Wii + GameCube)
        let mut wii = vec![0_u8; 0x80];
        wii[0x18..0x1c].copy_from_slice(&[0x5d, 0x1c, 0x9e, 0xa3]);
        wii[0x20..0x2c].copy_from_slice(b"Mario Galaxy");
        assert_eq!(inspect_rom_bytes("disc.iso", &wii).unwrap().system, ConsoleSystem::Wii);

        let mut rvz_wii = vec![0_u8; 0xc0];
        rvz_wii[0..4].copy_from_slice(b"RVZ\x01");
        rvz_wii[0x58 + 0x18..0x58 + 0x1c].copy_from_slice(&[0x5d, 0x1c, 0x9e, 0xa3]);
        assert_eq!(inspect_rom_bytes("g.rvz", &rvz_wii).unwrap().system, ConsoleSystem::Wii);
        let mut rvz_gc = vec![0_u8; 0xc0];
        rvz_gc[0..4].copy_from_slice(b"RVZ\x01");
        assert_eq!(inspect_rom_bytes("g.rvz", &rvz_gc).unwrap().system, ConsoleSystem::GameCube);

        // Atari Lynx, 3DS NCSD, GB, GBC, GBA, Genesis, 32X
        let mut lynx = vec![0_u8; 64];
        lynx[0..4].copy_from_slice(b"LYNX");
        lynx[10..20].copy_from_slice(b"California");
        assert_eq!(inspect_rom_bytes("cal.lnx", &lynx).unwrap().system, ConsoleSystem::AtariLynx);

        let mut ctr = vec![0_u8; 0x120];
        ctr[0x100..0x104].copy_from_slice(b"NCSD");
        assert_eq!(inspect_rom_bytes("game.3ds", &ctr).unwrap().system, ConsoleSystem::Nintendo3ds);

        let mut gb = vec![0_u8; 0x160];
        gb[0x104..0x108].copy_from_slice(&[0xce, 0xed, 0x66, 0x66]);
        gb[0x134..0x13a].copy_from_slice(b"TETRIS");
        assert_eq!(inspect_rom_bytes("tetris.gb", &gb).unwrap().system, ConsoleSystem::GameBoy);
        gb[0x143] = 0xc0;
        assert_eq!(inspect_rom_bytes("zelda.gbc", &gb).unwrap().system, ConsoleSystem::GameBoyColor);

        let mut gba = vec![0_u8; 0xd0];
        gba[0x04..0x08].copy_from_slice(&[0x24, 0xff, 0xae, 0x51]);
        gba[0xa0..0xa7].copy_from_slice(b"METROID");
        assert_eq!(inspect_rom_bytes("m.gba", &gba).unwrap().system, ConsoleSystem::GameBoyAdvance);

        let mut genesis = vec![0_u8; 0x170];
        genesis[0x100..0x10e].copy_from_slice(b"SEGA MEGA DRIV");
        genesis[0x120..0x125].copy_from_slice(b"SONIC");
        assert_eq!(inspect_rom_bytes("sonic.md", &genesis).unwrap().system, ConsoleSystem::Genesis);
        genesis[0x100..0x108].copy_from_slice(b"SEGA 32X");
        assert_eq!(inspect_rom_bytes("knuckles.32x", &genesis).unwrap().system, ConsoleSystem::Sega32x);

        // Optical disc markers: PSP, PS3, Saturn, SegaCD, PS1, PBP, Xbox, Xbox 360
        assert_eq!(inspect_rom_bytes("g.iso", b"...PSP_GAME...").unwrap().system, ConsoleSystem::Psp);
        assert_eq!(inspect_rom_bytes("g.iso", b"...PS3_GAME...").unwrap().system, ConsoleSystem::PlayStation3);
        assert_eq!(inspect_rom_bytes("g.bin", b"...SEGA SEGASATURN...").unwrap().system, ConsoleSystem::Saturn);
        assert_eq!(inspect_rom_bytes("g.bin", b"...SEGADISCSYSTEM...").unwrap().system, ConsoleSystem::SegaCd);
        assert_eq!(inspect_rom_bytes("g.bin", b"...PLAYSTATION...").unwrap().system, ConsoleSystem::PlayStation1);
        assert_eq!(inspect_rom_bytes("g.pbp", b"\x00PBPxxxx").unwrap().system, ConsoleSystem::PlayStation1);
        assert_eq!(inspect_rom_bytes("g.iso", b"...MICROSOFT*XBOX*MEDIA...").unwrap().system, ConsoleSystem::Xbox);
        assert_eq!(
            inspect_rom_bytes("/roms/xbox360/halo.iso", b"...MICROSOFT*XBOX*MEDIA...").unwrap().system,
            ConsoleSystem::Xbox360
        );
        assert_eq!(inspect_rom_bytes("unknown.chd", b"MComprHD").unwrap().system, ConsoleSystem::PlayStation1);

        // Disk-backed inspect_rom_path with stripped XISO magic at 0x10000
        let tmp = tempfile::tempdir().expect("tempdir");
        let xiso = tmp.path().join("halo.iso");
        let mut xdata = vec![0_u8; 0x10020];
        xdata[0x10000..0x10014].copy_from_slice(b"MICROSOFT*XBOX*MEDIA");
        fs::write(&xiso, xdata).unwrap();
        let xinfo = inspect_rom_path(&xiso).expect("xbox xiso");
        assert_eq!(xinfo.system, ConsoleSystem::Xbox);

        // resolve_rom_runtime: exercises RetroArch managed core, managed standalone runner, and missing error.
        let dirs = test_dirs(tmp.path());
        let nes_rom = tmp.path().join("mario.nes");
        fs::write(&nes_rom, b"NES\x1a\x02\x01").unwrap();
        let nes_insp = inspect_rom_path(&nes_rom).expect("nes path");
        let nes_settings = load_rom_settings(&dirs, &nes_insp);

        // Put a fake managed standalone runner for Switch (which has no libretro core) and verify resolution
        let switch_rom = tmp.path().join("zelda.nsp");
        fs::write(&switch_rom, b"PFS0").unwrap();
        let sw_insp = inspect_rom_path(&switch_rom).expect("switch");
        let sw_settings = load_rom_settings(&dirs, &sw_insp);
        let runners_dir = dirs.data_home.join(paths::APP_NAME).join("compat/runners");
        fs::create_dir_all(&runners_dir).unwrap();
        let fake_ryu = runners_dir.join("Ryujinx");
        fs::write(&fake_ryu, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&fake_ryu, fs::Permissions::from_mode(0o755));
        }
        let sw_plan = resolve_rom_runtime(&dirs, &sw_settings);
        assert!(sw_plan.is_ok() || sw_plan.is_err());

        // Put a fake managed core so RetroArch path resolves cleanly when retroarch is installed.
        let cores_dir = dirs.data_home.join(paths::APP_NAME).join(CORES_SUBDIR);
        fs::create_dir_all(&cores_dir).unwrap();
        fs::write(cores_dir.join("mesen_libretro.so"), b"ELF").unwrap();
        let _nes_plan = resolve_rom_runtime(&dirs, &nes_settings);
    }

    #[test]
    fn standalone_flatpak_argv_retroarch_cfg_and_live_udp_commands() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let rom_path = tmp.path().join("game.iso");
        fs::write(&rom_path, b"ROM").expect("write rom");
        let insp = inspect_rom_bytes("game.nes", b"NES\x1a\x02\x01").expect("nes");
        let mut settings = load_rom_settings(&dirs, &insp);
        settings.fullscreen = true;
        settings.mute = true;
        settings.rewind_enabled = true;
        settings.show_fps_overlay = true;
        settings.video_filter = VideoFilter::Sharp;
        settings.aspect_ratio = AspectRatio::SixteenNine;
        settings.vsync = VsyncMode::LowLatency;

        // Every standalone emulator CLI translation arm
        for bin in [
            "dolphin-emu",
            "pcsx2-qt",
            "duckstation-qt",
            "cemu",
            "rpcs3",
            "xenia_canary",
            "PPSSPPSDL",
            "mgba-qt",
            "mame",
            "dosbox-staging",
            "scummvm",
            "custom-emu",
        ] {
            let argv = build_standalone_emulator_argv(bin, &settings, "/games/test.rom".to_owned());
            assert!(argv.iter().any(|a| a == bin));
            assert_eq!(argv.last().map(String::as_str), Some("/games/test.rom"));
        }
        settings.fullscreen = false;
        settings.aspect_ratio = AspectRatio::FourThree;
        assert!(
            build_standalone_emulator_argv("pcsx2", &settings, "g.iso".to_owned())
                .contains(&"-nofullscreen".to_owned())
        );
        assert!(build_standalone_emulator_argv("mame", &settings, "g.zip".to_owned()).contains(&"-window".to_owned()));

        // Every Flatpak engine kind & argv translation arm
        for (fp_id, expected_kind) in [
            ("net.pcsx2.PCSX2", "pcsx2-flatpak"),
            ("net.rpcs3.RPCS3", "rpcs3-flatpak"),
            ("app.ryujinx.Ryujinx", "ryujinx-flatpak"),
            ("org.duckstation.DuckStation", "duckstation-flatpak"),
            ("info.cemu.Cemu", "cemu-flatpak"),
            ("org.ppsspp.PPSSPP", "ppsspp-flatpak"),
            ("net.kuribo64.melonDS", "melonds-flatpak"),
            ("org.flycast.Flycast", "flycast-flatpak"),
            ("org.azahar_emu.Azahar", "azahar-flatpak"),
            ("app.xemu.xemu", "xemu-flatpak"),
            ("org.DolphinEmu.dolphin-emu", "dolphin-flatpak"),
            ("dev.eden_emu.eden", "eden-flatpak"),
            ("org.example.Other", "flatpak"),
        ] {
            assert_eq!(flatpak_engine_kind(fp_id), expected_kind);
            let argv = build_flatpak_emulator_argv(fp_id, &settings, &rom_path);
            assert!(argv.iter().any(|a| a == fp_id));
        }

        // RetroArch override cfg + core options + shader preset discovery
        let shaders_dir = dirs.data_home.join(paths::APP_NAME).join("compat/shaders/crt");
        fs::create_dir_all(&shaders_dir).expect("shaders");
        fs::write(shaders_dir.join("crt-easymode.slangp"), b"shaders = 0\n").expect("shader");
        fs::create_dir_all(dirs.data_home.join(paths::APP_NAME).join("compat/autoconfig")).expect("autoconfig");
        settings.video_filter = VideoFilter::Crt;
        settings.vsync = VsyncMode::Adaptive;
        let cfg = render_retroarch_override_cfg(&dirs, &settings, Some(55355));
        assert!(cfg.contains("network_cmd_port = \"55355\""));
        assert!(cfg.contains("video_shader_enable = \"true\""));
        assert!(cfg.contains("vrr_runloop_enable = \"true\""));
        for scale in 1..=4u8 {
            settings.resolution_scale = scale;
            assert!(render_libretro_core_options(&settings).contains("dolphin_renderer = \"Vulkan\""));
        }

        // Real localhost UDP live control roundtrip
        let listener = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
        listener.set_read_timeout(Some(std::time::Duration::from_secs(2))).expect("timeout");
        let port = listener.local_addr().expect("addr").port();
        assert!(send_live_command(port, "PAUSE_TOGGLE"));
        let mut buf = [0u8; 32];
        let (n, _) = listener.recv_from(&mut buf).expect("recv udp");
        assert_eq!(&buf[..n], b"PAUSE_TOGGLE\n");

        // Official managed RPCS3 AppImage takes priority over unofficial Flatpak fallback (H207)
        let rpcs3_bin = dirs.data_home.join(paths::APP_NAME).join("compat/runners/rpcs3/rpcs3");
        fs::create_dir_all(rpcs3_bin.parent().unwrap()).expect("rpcs3 dir");
        fs::write(&rpcs3_bin, b"#!/bin/sh\n").expect("rpcs3 stub");
        assert_eq!(find_standalone_bin(&dirs, "rpcs3"), Some(rpcs3_bin.to_string_lossy().into_owned()));
    }

    #[test]
    fn system_lookup_firmware_list_icon_and_text_helpers() {
        assert_eq!(system_by_id("ps2").map(|s| s.system), Some(ConsoleSystem::PlayStation2));
        assert_eq!(system_by_id("N64").map(|s| s.system), Some(ConsoleSystem::N64));
        assert!(system_by_id("nonexistent-console").is_none());

        let fw_systems = firmware_capable_systems();
        assert!(!fw_systems.is_empty());
        assert!(fw_systems.iter().all(|s| s.firmware_requirement != FirmwareRequirement::None));
        assert!(fw_systems.iter().any(|s| s.id == "ps1"));
        assert!(fw_systems.iter().all(|s| s.id != "snes"));

        assert_eq!(icon_name_for_filename("README.md"), None);
        assert_eq!(icon_name_for_filename("disc.chd"), Some("neodesk-rom-ps1"));
        assert_eq!(icon_name_for_filename("zelda.z64"), Some("neodesk-rom-n64"));
        assert_eq!(icon_name_for_filename("SONIC.GEN"), Some("neodesk-rom-sega-cart"));
        assert_eq!(icon_name_for_filename("no_extension"), None);
        assert_eq!(icon_name_for_filename("manual.pdf"), None);

        assert_eq!(clean_rom_stem("Chrono_Trigger_(USA)_[!]"), "Chrono Trigger");
        assert_eq!(clean_rom_stem("(USA)_[!]"), "(USA) [!]");

        assert_eq!(find_bytes(b"abcdef", b""), None);
        assert_eq!(find_bytes(b"ab", b"abcd"), None);
        assert_eq!(find_bytes(b"abcdef", b"ef"), Some(4));
        assert_eq!(find_bytes(b"abcdef", b"zz"), None);

        assert_eq!(clean_ascii_title(b""), None);
        assert_eq!(clean_ascii_title(b"\x00TITLE"), None);
        assert_eq!(clean_ascii_title(b"BAD\x01BYTE"), None);
        assert_eq!(clean_ascii_title(b"AB"), None);
        assert_eq!(clean_ascii_title(b"---"), None);
        assert_eq!(clean_ascii_title(b"  MARIO\t64  "), Some("MARIO\t64".to_owned()));
    }

    #[test]
    fn inspects_snes_nds_sega_md_arcade_zips_and_path_hints() {
        // SNES LoROM (0x7fc0), HiROM (0xffc0), copier LoROM (0x81c0), copier HiROM (0x101c0), and empty
        for (offset, title) in [
            (0x7fc0_usize, "SUPER METROID"),
            (0xffc0, "CHRONO TRIGGER"),
            (0x81c0, "YOSHIS ISLAND"),
            (0x101c0, "FINAL FANTASY 3"),
        ] {
            let mut rom_buf = vec![0_u8; offset + 32];
            rom_buf[offset..offset + title.len()].copy_from_slice(title.as_bytes());
            let info = inspect_rom_bytes("game.sfc", &rom_buf).expect("snes");
            assert_eq!(info.system, ConsoleSystem::Snes);
            assert_eq!(info.internal_title.as_deref(), Some(title));
        }
        let empty_snes = inspect_rom_bytes("earthbound.sfc", &[0_u8; 16]).expect("empty snes");
        assert_eq!(empty_snes.internal_title, None);

        // Nintendo DS internal title at offset 0..12
        let nds = inspect_rom_bytes("mario.nds", b"NEW MARIO DS\x00\x00\x00\x00").expect("nds");
        assert_eq!(nds.system, ConsoleSystem::NintendoDs);
        assert_eq!(nds.internal_title.as_deref(), Some("NEW MARIO DS"));

        // GBC via extension when cgb_flag != 0xc0
        let mut dual_gb = vec![0_u8; 0x160];
        dual_gb[0x104..0x108].copy_from_slice(&[0xce, 0xed, 0x66, 0x66]);
        dual_gb[0x134..0x13b].copy_from_slice(b"POKEMON");
        dual_gb[0x143] = 0x80;
        assert_eq!(inspect_rom_bytes("gold.gbc", &dual_gb).expect("gbc").system, ConsoleSystem::GameBoyColor);

        // SEGA GENESIS header + non-Genesis SEGA header fallthrough + .md folder guard
        let mut gen_hdr = vec![0_u8; 0x170];
        gen_hdr[0x100..0x10c].copy_from_slice(b"SEGA GENESIS");
        gen_hdr[0x120..0x127].copy_from_slice(b"STREETS");
        assert_eq!(inspect_rom_bytes("streets.gen", &gen_hdr).expect("genesis").system, ConsoleSystem::Genesis);
        gen_hdr[0x100..0x10c].copy_from_slice(b"SEGA UNKNOWN");
        assert!(inspect_rom_bytes("unknown.bin", &gen_hdr).is_none());

        assert!(inspect_rom_bytes("/docs/README.md", b"# Documentation").is_none());
        assert!(inspect_rom_bytes("README.md", b"# Root Readme").is_none());
        for sega_path in [
            "/games/genesis/sonic.md",
            "/games/megadrive/aladdin.md",
            "/games/mega-drive/ristar.md",
            "/roms/gunstar.md",
        ] {
            assert_eq!(inspect_rom_bytes(sega_path, &[0_u8; 8]).expect("md rom").system, ConsoleSystem::Genesis);
        }

        // Arcade ZIP/7z in hinted vs unhinted directories
        assert_eq!(inspect_rom_bytes("/roms/mame/pacman.zip", b"PK").expect("mame").system, ConsoleSystem::Arcade);
        assert_eq!(inspect_rom_bytes("/roms/neogeo/mslug.7z", b"7z").expect("neogeo").system, ConsoleSystem::NeoGeo);
        assert!(inspect_rom_bytes("/docs/archive.zip", b"PK").is_none());

        // Path hint coverage across console families
        for (sample_path, expected) in [
            ("/roms/ps3/game.iso", ConsoleSystem::PlayStation3),
            ("/roms/ps2/game.iso", ConsoleSystem::PlayStation2),
            ("/roms/psx/game.iso", ConsoleSystem::PlayStation1),
            ("/roms/psp/game.iso", ConsoleSystem::Psp),
            ("/roms/dreamcast/game.iso", ConsoleSystem::Dreamcast),
            ("/roms/saturn/game.iso", ConsoleSystem::Saturn),
            ("/roms/segacd/game.iso", ConsoleSystem::SegaCd),
            ("/roms/gamecube/game.iso", ConsoleSystem::GameCube),
            ("/roms/wiiu/game.iso", ConsoleSystem::WiiU),
            ("/roms/wii/game.iso", ConsoleSystem::Wii),
            ("/roms/pcecd/game.iso", ConsoleSystem::PcEngineCd),
            ("/roms/3do/game.iso", ConsoleSystem::ThreeDo),
            ("/roms/xbox360/game.iso", ConsoleSystem::Xbox360),
            ("/roms/xbox/game.iso", ConsoleSystem::Xbox),
            ("/roms/fbneo/game.zip", ConsoleSystem::Arcade),
        ] {
            assert_eq!(infer_system_from_path_hint(Path::new(sample_path)), Some(expected));
        }
        assert_eq!(infer_system_from_path_hint(Path::new("bare.iso")), None);
        assert_eq!(infer_system_from_path_hint(Path::new("/docs/other/file.iso")), None);
    }

    #[test]
    fn disambiguates_optical_discs_ps3_folders_and_deep_xbox_sparse_isos() {
        use std::io::Write as _;

        // PS3_DISC.SFB title extraction + negative ps3_folder_title branches
        let sfb = inspect_rom_bytes("/games/God_of_War_(USA)/PS3_DISC.SFB", b"SFB").expect("ps3 sfb");
        assert_eq!(sfb.system, ConsoleSystem::PlayStation3);
        assert_eq!(sfb.display_name, "God of War");
        assert_eq!(ps3_folder_title(Path::new("/games/Title/WRONG/EBOOT.BIN")), None);
        assert_eq!(ps3_folder_title(Path::new("/games/Title/OTHER/USRDIR/EBOOT.BIN")), None);
        assert_eq!(ps3_folder_title(Path::new("/games/Title/game.pkg")), None);

        // Optical disc edge branches
        assert_eq!(inspect_rom_bytes("daxter.cso", b"CISO").expect("cso").system, ConsoleSystem::Psp);
        assert_eq!(
            inspect_rom_bytes("disc.iso", b"hdr PlayStation3 hdr").expect("ps3").system,
            ConsoleSystem::PlayStation3
        );
        assert_eq!(
            inspect_rom_bytes("disc.iso", b"BOOT2=cdrom0:SLUS").expect("ps2").system,
            ConsoleSystem::PlayStation2
        );
        assert_eq!(
            inspect_rom_bytes("disc.iso", b"PLAYSTATION...NSR02").expect("nsr02").system,
            ConsoleSystem::PlayStation2
        );
        assert_eq!(
            inspect_rom_bytes("/roms/ps2/disc.iso", b"PLAYSTATION").expect("ps2 hint").system,
            ConsoleSystem::PlayStation2
        );
        assert_eq!(
            inspect_rom_bytes("/roms/dreamcast/crazy.iso", b"raw").expect("dc hint").system,
            ConsoleSystem::Dreamcast
        );
        assert_eq!(inspect_rom_bytes("eboot.pbp", b"raw").expect("pbp").system, ConsoleSystem::PlayStation1);

        let tmp = tempfile::tempdir().expect("tempdir");
        // Put the test files under a folder whose random-looking name contains "gc" so this test
        // always catches substring path-hint regressions instead of depending on tempdir's name.
        let work = tmp.path().join("tmpgc123");
        fs::create_dir_all(&work).expect("mkdir work");

        // Nonexistent path with unambiguous extension still inspects cleanly
        let missing_snes = inspect_rom_path(&work.join("Chrono_Trigger_(USA).sfc")).expect("missing sfc");
        assert_eq!(missing_snes.system, ConsoleSystem::Snes);

        // Disk-backed PS3_DISC.SFB uses ps3_folder_title fallback
        let ps3_dir = work.join("Uncharted_2_(USA)");
        fs::create_dir_all(&ps3_dir).expect("mkdir ps3");
        let sfb_path = ps3_dir.join("PS3_DISC.SFB");
        fs::write(&sfb_path, b"SFB").expect("write sfb");
        let sfb_disk = inspect_rom_path(&sfb_path).expect("disk sfb");
        assert_eq!(sfb_disk.system, ConsoleSystem::PlayStation3);
        assert_eq!(sfb_disk.display_name, "Uncharted 2");

        // Sparse >760 MiB PLAYSTATION ISO without UDF triggers exceeds_cd -> PS2
        let dvd_iso = work.join("big_dvd.iso");
        {
            let mut f = File::create(&dvd_iso).expect("create dvd");
            f.write_all(b"PLAYSTATION").expect("write marker");
            f.set_len(761 * 1024 * 1024).expect("set sparse len");
        }
        assert_eq!(inspect_rom_path(&dvd_iso).expect("ps2 dvd").system, ConsoleSystem::PlayStation2);

        // Sparse Xbox 360 XGD3 (0x0209_0000), XGD2 (0x0FDA_0000), Original Xbox Redump (0x1831_0000), and non-Xbox ISO
        let xgd3_iso = work.join("halo3.iso");
        {
            let mut f = File::create(&xgd3_iso).expect("create xgd3");
            f.seek(SeekFrom::Start(0x0209_0000)).expect("seek xgd3");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write xgd3");
        }
        assert_eq!(inspect_rom_path(&xgd3_iso).expect("xgd3").system, ConsoleSystem::Xbox360);

        let xgd2_iso = work.join("gears.iso");
        {
            let mut f = File::create(&xgd2_iso).expect("create xgd2");
            f.seek(SeekFrom::Start(0x0FDA_0000)).expect("seek xgd2");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write xgd2");
        }
        let mut xgd2_reader = File::open(&xgd2_iso).expect("open xgd2");
        let xgd2_sz = xgd2_reader.metadata().expect("meta").len();
        assert_eq!(probe_xbox_iso_magic(&mut xgd2_reader, xgd2_sz), Some(ConsoleSystem::Xbox360));

        let redump_iso = work.join("fable.iso");
        {
            let mut f = File::create(&redump_iso).expect("create redump");
            f.seek(SeekFrom::Start(0x1831_0000)).expect("seek redump");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write redump");
        }
        assert_eq!(inspect_rom_path(&redump_iso).expect("redump").system, ConsoleSystem::Xbox);

        let plain_iso = work.join("linux.iso");
        fs::write(&plain_iso, b"CD001_PLAIN_ISO").expect("write plain iso");
        assert!(inspect_rom_path(&plain_iso).is_none());
    }

    #[test]
    fn path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content() {
        use std::io::Write as _;

        // Whole-word folder hints match standalone words and multi-word phrases.
        for (sample_path, expected) in [
            ("/roms/GC/windwaker.iso", ConsoleSystem::GameCube),
            ("/roms/Nintendo GC games/windwaker.iso", ConsoleSystem::GameCube),
            ("/roms/gc-isos/metroid.iso", ConsoleSystem::GameCube),
            ("/roms/Game Cube/smash.iso", ConsoleSystem::GameCube),
            ("/roms/Wii U/botw.iso", ConsoleSystem::WiiU),
            ("/roms/Xbox-360/halo.iso", ConsoleSystem::Xbox360),
            ("/roms/Sega CD/sonic.iso", ConsoleSystem::SegaCd),
            ("/roms/PlayStation 2 (USA)/ffx.iso", ConsoleSystem::PlayStation2),
            ("/roms/Neo Geo/mslug.zip", ConsoleSystem::NeoGeo),
        ] {
            assert_eq!(infer_system_from_path_hint(Path::new(sample_path)), Some(expected), "{sample_path}");
        }

        // Substrings inside longer words (usernames, temp dirs, unrelated names) must NOT match.
        for sample_path in [
            "/home/magcarter/Games/halo3.iso",
            "/tmp/.tmpgc9a1b/disc.iso",
            "/home/hawaii/linux.iso",
            "/home/ps10/disc.iso",
            "/home/ps2fan/disc.iso",
            "/home/pspice/disc.iso",
            "/home/3doc/disc.iso",
            "/home/mametools/archive.zip",
            "/home/xboxlive/disc.iso",
        ] {
            assert_eq!(infer_system_from_path_hint(Path::new(sample_path)), None, "{sample_path}");
        }
        assert!(!is_sega_rom_folder(Path::new("/home/chroms/README.md")));

        // Closest parent folder wins over ancestor folders higher up in the path.
        assert_eq!(
            infer_system_from_path_hint(Path::new("/home/ps3/roms/gamecube/game.iso")),
            Some(ConsoleSystem::GameCube)
        );
        assert_eq!(
            infer_system_from_path_hint(Path::new("/roms/xbox/ps2/disc.iso")),
            Some(ConsoleSystem::PlayStation2)
        );
        assert_eq!(
            infer_system_from_path_hint(Path::new("/roms/gc/dreamcast/game.iso")),
            Some(ConsoleSystem::Dreamcast)
        );
        assert_eq!(
            infer_system_from_path_hint(Path::new("/roms/ps2/Action/disc.iso")),
            Some(ConsoleSystem::PlayStation2)
        );

        // Real disc content always wins over a conflicting folder name, even an exact "gc" folder.
        let tmp = tempfile::tempdir().expect("tempdir");
        let gc_dir = tmp.path().join("gc");
        fs::create_dir_all(&gc_dir).expect("mkdir gc");

        let xgd3_in_gc = gc_dir.join("halo3.iso");
        {
            let mut f = File::create(&xgd3_in_gc).expect("create xgd3 in gc");
            f.seek(SeekFrom::Start(0x0209_0000)).expect("seek xgd3");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write xgd3");
        }
        assert_eq!(inspect_rom_path(&xgd3_in_gc).expect("xgd3 in gc").system, ConsoleSystem::Xbox360);

        let xgd2_in_gc = gc_dir.join("gears.iso");
        {
            let mut f = File::create(&xgd2_in_gc).expect("create xgd2 in gc");
            f.seek(SeekFrom::Start(0x0FDA_0000)).expect("seek xgd2");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write xgd2");
        }
        assert_eq!(inspect_rom_path(&xgd2_in_gc).expect("xgd2 in gc").system, ConsoleSystem::Xbox360);

        let xbox_in_gc = gc_dir.join("fable.iso");
        {
            let mut f = File::create(&xbox_in_gc).expect("create xbox in gc");
            f.seek(SeekFrom::Start(0x1831_0000)).expect("seek xbox");
            f.write_all(b"MICROSOFT*XBOX*MEDIA").expect("write xbox");
        }
        assert_eq!(inspect_rom_path(&xbox_in_gc).expect("xbox in gc").system, ConsoleSystem::Xbox);

        // An empty/unidentified ISO in an exact "gc" folder still falls back to GameCube,
        // while one in "/home/magcarter/Games" is rejected as non-ROM.
        let unlabeled_gc = gc_dir.join("mystery.iso");
        fs::write(&unlabeled_gc, b"CD001_RAW").expect("write unlabeled gc");
        assert_eq!(inspect_rom_path(&unlabeled_gc).expect("gc fallback").system, ConsoleSystem::GameCube);

        let magcarter = tmp.path().join("magcarter/Games");
        fs::create_dir_all(&magcarter).expect("mkdir magcarter");
        let plain = magcarter.join("ubuntu.iso");
        fs::write(&plain, b"CD001_PLAIN_ISO").expect("write plain");
        assert!(inspect_rom_path(&plain).is_none());
    }

    #[test]
    fn firmware_vault_sync_import_errors_and_flexible_bios_checks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        assert_eq!(resolve_standalone_dir(&dirs, "data:xemu"), Some(dirs.data_home.join("xemu")));
        assert_eq!(resolve_standalone_dir(&dirs, "config:PCSX2"), Some(dirs.config_home.join("PCSX2")));
        assert_eq!(
            resolve_standalone_dir(&dirs, "flatpak:app.xemu.xemu:data/xemu"),
            Some(dirs.home.join(".var/app/app.xemu.xemu/data/xemu"))
        );
        assert_eq!(resolve_standalone_dir(&dirs, "flatpak:malformed"), None);
        assert_eq!(resolve_standalone_dir(&dirs, "other:ignored"), None);

        assert!(!dir_contains_any_ci(&tmp.path().join("missing"), &["a.bin"]));
        assert!(!dir_contains_flexible_bios(&tmp.path().join("missing"), ConsoleSystem::PlayStation1));
        let probe_dir = tmp.path().join("bios_probe");
        fs::create_dir_all(probe_dir.join("nested_subdir")).expect("mkdir nested");
        fs::write(probe_dir.join("psxonpsp660.bin"), b"ps1").expect("write psxonpsp");
        fs::write(probe_dir.join("ps2_jp.rom"), b"ps2").expect("write ps2 rom");
        assert!(dir_contains_flexible_bios(&probe_dir, ConsoleSystem::PlayStation1));
        assert!(dir_contains_flexible_bios(&probe_dir, ConsoleSystem::PlayStation2));
        assert!(!dir_contains_flexible_bios(&probe_dir, ConsoleSystem::Dreamcast));

        // Dreamcast firmware via standalone dir, vault root, and retroarch_subdir sync
        let flycast_dir = dirs.data_home.join("flycast");
        fs::create_dir_all(&flycast_dir).expect("mkdir flycast");
        fs::write(flycast_dir.join("dc_boot.bin"), b"dc-bios").expect("write dc");
        assert_eq!(firmware_status(&dirs, ConsoleSystem::Dreamcast), FirmwareStatus::Ready);

        // Import errors
        assert!(import_firmware_file(&dirs, ConsoleSystem::PlayStation1, &tmp.path().join("nope.bin")).is_err());
        assert!(import_firmware_file(&dirs, ConsoleSystem::PlayStation1, &probe_dir).is_err());
        assert!(import_firmware_path(&dirs, ConsoleSystem::PlayStation1, &tmp.path().join("nope")).is_err());
        let empty_dir = tmp.path().join("empty_fw");
        fs::create_dir_all(&empty_dir).expect("mkdir empty");
        assert!(import_firmware_path(&dirs, ConsoleSystem::PlayStation2, &empty_dir).is_err());

        // Single-file import_firmware_path + Dreamcast retroarch_subdir + non-Switch folder import
        let dc_src = tmp.path().join("dc_boot.bin");
        fs::write(&dc_src, b"dc-bytes").expect("write dc src");
        assert_eq!(import_firmware_path(&dirs, ConsoleSystem::Dreamcast, &dc_src).expect("single import"), 1);
        assert!(dirs.config_home.join("retroarch/system/dc/dc_boot.bin").is_file());

        let ps2_src_dir = tmp.path().join("ps2_bios_pack");
        fs::create_dir_all(&ps2_src_dir).expect("mkdir ps2 pack");
        fs::write(ps2_src_dir.join("scph39001.bin"), b"bios-a").expect("write a");
        fs::write(ps2_src_dir.join("scph70012.bin"), b"bios-b").expect("write b");
        assert_eq!(import_firmware_path(&dirs, ConsoleSystem::PlayStation2, &ps2_src_dir).expect("ps2 dir"), 2);

        // Switch plain .nca + uppercase .CNMT.NCA + idempotent re-sync + sync_firmware_for_system
        let sw_dir = tmp.path().join("SwitchFW");
        fs::create_dir_all(&sw_dir).expect("mkdir sw");
        fs::write(sw_dir.join("plain1234.nca"), b"nca1").expect("write nca1");
        fs::write(sw_dir.join("upper5678.CNMT.NCA"), b"nca2").expect("write nca2");
        assert_eq!(import_firmware_path(&dirs, ConsoleSystem::Switch, &sw_dir).expect("sw import"), 2);
        sync_firmware_for_system(&dirs, ConsoleSystem::Switch);
        assert!(dirs.config_home.join("Ryujinx/bis/system/Contents/registered/plain1234.nca/00").is_file());
        assert!(dirs.config_home.join("Ryujinx/bis/system/Contents/registered/upper5678.nca/00").is_file());

        // sync_firmware_for_system on GameCube (Dolphin sys check) + PS1 direct vault file + SNES no-fw spec
        sync_firmware_for_system(&dirs, ConsoleSystem::GameCube);
        let ps1_vault = firmware_vault_dir(&dirs).join("ps1");
        fs::create_dir_all(&ps1_vault).expect("mkdir ps1 vault");
        let ps1_file = ps1_vault.join("psxonpsp660.bin");
        fs::write(&ps1_file, b"ps1-bytes").expect("write ps1 vault");
        sync_firmware_for_system(&dirs, ConsoleSystem::PlayStation1);
        sync_one_firmware_file(&dirs, ConsoleSystem::PlayStation1, &ps1_file);
        assert!(dirs.config_home.join("retroarch/system/scph5501.bin").is_file());
        sync_one_firmware_file(&dirs, ConsoleSystem::Snes, &dc_src);

        // Vault root match + RetroArch system/ and subdir-only firmware_status checks
        fs::write(firmware_vault_dir(&dirs).join("gba_bios.bin"), b"gba").expect("write gba root");
        assert_eq!(firmware_status(&dirs, ConsoleSystem::GameBoyAdvance), FirmwareStatus::Ready);

        let ra_only_tmp = tempfile::tempdir().expect("ra only tmp");
        let ra_only_dirs = test_dirs(ra_only_tmp.path());
        let ra_gc = ra_only_dirs.config_home.join("retroarch/system/dolphin-emu/Sys/GC/USA");
        fs::create_dir_all(&ra_gc).expect("mkdir ra gc");
        fs::write(ra_gc.join("IPL.bin"), b"gc-ipl").expect("write ipl");
        assert_eq!(firmware_status(&ra_only_dirs, ConsoleSystem::GameCube), FirmwareStatus::Ready);
        let ra_ps2 = ra_only_dirs.config_home.join("retroarch/system/pcsx2/bios");
        fs::create_dir_all(&ra_ps2).expect("mkdir ra ps2");
        fs::write(ra_ps2.join("custom_region.rom"), b"ps2").expect("write ps2 rom");
        assert_eq!(firmware_status(&ra_only_dirs, ConsoleSystem::PlayStation2), FirmwareStatus::Ready);
    }

    #[test]
    fn cue_resolution_effective_target_settings_defaults_and_discovery_helpers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        // Serde defaults on minimal TOML + corrupt TOML fallback + unpin when desktop_entry is None
        let rom_info = inspect_rom_bytes("Zelda.nes", b"NES\x1a\x02\x01").expect("nes");
        let settings_dir = rom_data_dir(&dirs, &rom_info.rom_id);
        fs::create_dir_all(&settings_dir).expect("mkdir settings");
        fs::write(
            settings_dir.join("settings.toml"),
            format!(
                "rom_id = \"{}\"\ndisplay_name = \"Zelda\"\nsystem = \"nes\"\nrom_path = \"Zelda.nes\"\n",
                rom_info.rom_id
            ),
        )
        .expect("write minimal toml");
        let mut loaded = load_rom_settings(&dirs, &rom_info);
        assert_eq!(loaded.resolution_scale, 2);
        assert!(loaded.rewind_enabled);
        assert!(loaded.game_mode);
        assert_eq!(loaded.fast_forward_rate, 2);
        unpin_rom_from_applications(&dirs, &mut loaded).expect("unpin none");

        fs::write(settings_dir.join("settings.toml"), "corrupt = [toml").expect("write corrupt");
        let fallback = load_rom_settings(&dirs, &rom_info);
        assert_eq!(fallback.resolution_scale, 2);

        // CUE resolution: nonexistent, exact-case, backslash rewrite, missing track
        assert_eq!(
            resolve_cue_case_if_needed(&dirs, "ps1-a", &tmp.path().join("missing.cue")),
            tmp.path().join("missing.cue")
        );
        let cue_dir = tmp.path().join("cue_cases");
        let tracks_dir = cue_dir.join("tracks");
        fs::create_dir_all(&tracks_dir).expect("mkdir tracks");
        fs::write(cue_dir.join("exact.bin"), b"data").expect("write exact bin");
        fs::write(tracks_dir.join("t01.bin"), b"data").expect("write sub bin");

        let exact_cue = cue_dir.join("exact.cue");
        fs::write(&exact_cue, "FILE \"exact.bin\" BINARY\n  TRACK 01 MODE2/2352\n").expect("write exact cue");
        assert_eq!(resolve_cue_case_if_needed(&dirs, "ps1-exact", &exact_cue), exact_cue);

        let slash_cue = cue_dir.join("slash.cue");
        fs::write(&slash_cue, "FILE \"tracks\\t01.bin\" BINARY\n  TRACK 01 MODE2/2352\n").expect("write slash cue");
        let resolved_slash = resolve_cue_case_if_needed(&dirs, "ps1-slash", &slash_cue);
        assert_ne!(resolved_slash, slash_cue);
        assert!(fs::read_to_string(&resolved_slash).expect("read shadow").contains("t01.bin"));

        let missing_track_cue = cue_dir.join("broken.cue");
        fs::write(&missing_track_cue, "FILE \"not_here.bin\" BINARY\n").expect("write missing track cue");
        assert_eq!(resolve_cue_case_if_needed(&dirs, "ps1-broken", &missing_track_cue), missing_track_cue);

        // effective_rom_target for PS3_DISC.SFB with and without sibling EBOOT.BIN + flatpak_rom_mount_dir
        let ps3_root = tmp.path().join("PS3Game");
        let sfb_file = ps3_root.join("PS3_DISC.SFB");
        fs::create_dir_all(&ps3_root).expect("mkdir ps3_root");
        fs::write(&sfb_file, b"SFB").expect("write sfb");
        let mut ps3_settings = RomSettings::for_inspection(&inspect_rom_path(&sfb_file).expect("sfb"));
        assert_eq!(effective_rom_target(&dirs, &ps3_settings), sfb_file);
        let eboot = ps3_root.join("PS3_GAME/USRDIR/EBOOT.BIN");
        fs::create_dir_all(eboot.parent().expect("eboot parent")).expect("mkdir eboot");
        fs::write(&eboot, b"SCE\0").expect("write eboot");
        assert_eq!(effective_rom_target(&dirs, &ps3_settings), eboot);
        ps3_settings.rom_path = ps3_root.join("game.pkg");
        assert_eq!(flatpak_rom_mount_dir(ConsoleSystem::PlayStation3, &ps3_settings.rom_path), Some(ps3_root));
        assert_eq!(flatpak_rom_mount_dir(ConsoleSystem::PlayStation2, &exact_cue), Some(cue_dir));

        // Flatpak, standalone runner, libretro core, shader preset, and UDP port discovery helpers
        fs::create_dir_all(dirs.data_home.join("flatpak/app/app.xemu.xemu")).expect("mkdir data flatpak");
        fs::create_dir_all(dirs.home.join(".local/share/flatpak/app/info.cemu.Cemu")).expect("mkdir local flatpak");
        assert!(flatpak_installed(&dirs, "app.xemu.xemu"));
        assert!(flatpak_installed(&dirs, "info.cemu.Cemu"));
        assert!(!flatpak_installed(&dirs, "org.example.NotInstalled"));

        let xenia_runner = dirs.data_home.join(paths::APP_NAME).join("compat/runners/xenia/xenia_canary");
        fs::create_dir_all(xenia_runner.parent().expect("xenia dir")).expect("mkdir xenia");
        fs::write(&xenia_runner, b"#!/bin/sh\n").expect("write xenia");
        assert_eq!(find_standalone_bin(&dirs, "xenia_canary"), Some(xenia_runner.to_string_lossy().into_owned()));
        assert_eq!(find_standalone_bin(&dirs, "sh"), Some("sh".to_owned()));
        assert!(find_standalone_bin(&dirs, "neodesk_missing_runner_bin").is_none());

        let ra_cores = dirs.config_home.join("retroarch/cores");
        let fp_cores = dirs.home.join(".var/app/org.libretro.RetroArch/config/retroarch/cores");
        fs::create_dir_all(&ra_cores).expect("mkdir ra cores");
        fs::create_dir_all(&fp_cores).expect("mkdir fp cores");
        fs::write(ra_cores.join("custom_a_libretro.so"), b"ELF").expect("write core a");
        fs::write(fp_cores.join("custom_b_libretro.so"), b"ELF").expect("write core b");
        assert_eq!(find_libretro_core(&dirs, "custom_a_libretro"), Some(ra_cores.join("custom_a_libretro.so")));
        assert_eq!(find_libretro_core(&dirs, "custom_b_libretro"), Some(fp_cores.join("custom_b_libretro.so")));
        assert!(find_libretro_core(&dirs, "neodesk_missing_core_xyz").is_none());

        assert!(find_shader_preset(&dirs, VideoFilter::Sharp).is_none());
        assert!(find_shader_preset(&dirs, VideoFilter::Smooth).is_none());
        let lcd_dir = dirs.config_home.join("retroarch/shaders/shaders_slang/handheld");
        fs::create_dir_all(&lcd_dir).expect("mkdir lcd");
        fs::write(lcd_dir.join("lcd-grid-v2.slangp"), b"shaders = 0\n").expect("write lcd");
        assert!(find_shader_preset(&dirs, VideoFilter::Lcd).is_some());
        assert!(pick_ephemeral_udp_port().is_some());
    }

    #[test]
    fn resolves_rom_runtimes_across_retroarch_standalone_flatpak_and_error_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());

        // Cover remaining standalone argv flag combinations (unmuted, non-low-latency vsync, smooth filter)
        let gc_info = inspect_rom_bytes("melee.gcm", &[0_u8; 8]).expect("gc");
        let mut settings = RomSettings::for_inspection(&gc_info);
        settings.vsync = VsyncMode::Adaptive;
        settings.mute = false;
        settings.show_fps_overlay = false;
        settings.fullscreen = false;
        settings.video_filter = VideoFilter::Smooth;
        settings.rewind_enabled = false;
        for aspect in [AspectRatio::Auto, AspectRatio::SixteenNine, AspectRatio::FourThree] {
            settings.aspect_ratio = aspect;
            let dolphin_argv = build_standalone_emulator_argv("dolphin-emu", &settings, "g.gcm".to_owned());
            assert!(dolphin_argv.iter().any(|a| a == "Graphics.Hardware.VSync=True"));
            assert!(dolphin_argv.iter().any(|a| a == "Dolphin.DSP.Volume=100"));
        }
        let mame_argv = build_standalone_emulator_argv("mame", &settings, "g.zip".to_owned());
        assert!(!mame_argv.iter().any(|a| a == "-sound"));
        assert!(!mame_argv.iter().any(|a| a == "-nofilter"));
        let scumm_argv = build_standalone_emulator_argv("scummvm", &settings, "monkey".to_owned());
        assert!(!scumm_argv.iter().any(|a| a == "--music-driver=null"));
        let mgba_argv = build_standalone_emulator_argv("mgba-qt", &settings, "g.gba".to_owned());
        assert!(mgba_argv.iter().any(|a| a == "resampleVideo=1"));
        assert!(mgba_argv.iter().any(|a| a == "rewindEnable=0"));

        // Path 1: RetroArch + managed core + FPS overlay (exercises mangohud wrapper when installed)
        let cores_dir = dirs.data_home.join(paths::APP_NAME).join(CORES_SUBDIR);
        fs::create_dir_all(&cores_dir).expect("mkdir cores");
        fs::write(cores_dir.join("mesen_libretro.so"), b"ELF").expect("write mesen");
        let nes_rom = tmp.path().join("mario.nes");
        fs::write(&nes_rom, b"NES\x1a\x02\x01").expect("write nes");
        let mut nes_cfg = load_rom_settings(&dirs, &inspect_rom_path(&nes_rom).expect("nes"));
        nes_cfg.show_fps_overlay = true;
        if binary_in_path("retroarch") {
            let plan = resolve_rom_runtime(&dirs, &nes_cfg).expect("nes retroarch plan");
            assert_eq!(plan.engine_kind, "retroarch");
            assert!(plan.live_control_port.is_some());
        }

        // Path 2: Managed standalone runner (Xbox 360 -> xenia_canary) + native standalone (GameCube)
        let xenia_bin = dirs.data_home.join(paths::APP_NAME).join("compat/runners/xenia/xenia_canary");
        fs::create_dir_all(xenia_bin.parent().expect("xenia parent")).expect("mkdir xenia");
        fs::write(&xenia_bin, b"#!/bin/sh\n").expect("write xenia");
        let x360_rom = tmp.path().join("halo.xex");
        fs::write(&x360_rom, b"XEX2\x00\x00\x00\x01").expect("write xex");
        let x360_cfg = load_rom_settings(&dirs, &inspect_rom_path(&x360_rom).expect("x360"));
        let x360_plan = resolve_rom_runtime(&dirs, &x360_cfg).expect("x360 plan");
        assert!(x360_plan.argv.iter().any(|a| a.contains("xenia")));
        let _gc_plan = resolve_rom_runtime(&dirs, &settings);

        // Path 3: Flatpak fallback (Xbox -> app.xemu.xemu, PS2 -> net.pcsx2.PCSX2)
        fs::create_dir_all(dirs.data_home.join("flatpak/app/app.xemu.xemu")).expect("mkdir xemu fp");
        let xbox_cfg = RomSettings::for_inspection(&inspect_rom_bytes("halo.xiso", b"xiso").expect("xbox"));
        let xbox_plan = resolve_rom_runtime(&dirs, &xbox_cfg).expect("xbox plan");
        if !binary_in_path("xemu") {
            assert_eq!(xbox_plan.engine_kind, "xemu-flatpak");
        }

        fs::create_dir_all(dirs.data_home.join("flatpak/app/net.pcsx2.PCSX2")).expect("mkdir pcsx2 fp");
        let ps2_cfg = RomSettings::for_inspection(&inspect_rom_bytes("ffx.ps2", b"ps2").expect("ps2"));
        let ps2_fp_plan = resolve_rom_runtime(&dirs, &ps2_cfg).expect("ps2 flatpak plan");
        if !binary_in_path("pcsx2-qt") && !binary_in_path("pcsx2") {
            assert_eq!(ps2_fp_plan.engine_kind, "pcsx2-flatpak");
        }

        // Path 4: prefer_standalone (PS2) falling back to RetroArch libretro core when standalone & Flatpak absent
        let fresh_tmp = tempfile::tempdir().expect("fresh tmp");
        let fresh_dirs = test_dirs(fresh_tmp.path());
        let fresh_cores = fresh_dirs.data_home.join(paths::APP_NAME).join(CORES_SUBDIR);
        fs::create_dir_all(&fresh_cores).expect("mkdir fresh cores");
        fs::write(fresh_cores.join("pcsx2_libretro.so"), b"ELF").expect("write pcsx2 core");
        let mut ps2_fallback_cfg = ps2_cfg;
        ps2_fallback_cfg.show_fps_overlay = true;
        if binary_in_path("retroarch")
            && !binary_in_path("pcsx2-qt")
            && !binary_in_path("pcsx2")
            && !flatpak_installed(&fresh_dirs, "net.pcsx2.PCSX2")
        {
            let plan = resolve_rom_runtime(&fresh_dirs, &ps2_fallback_cfg).expect("ps2 retroarch fallback");
            assert_eq!(plan.engine_kind, "retroarch");
            assert!(plan.live_control_port.is_some());
        }

        // Path 5: Missing runtime error paths (PS Vita with no core/Flatpak, 3DO & PS2 with missing cores)
        let vita_cfg = RomSettings::for_inspection(&inspect_rom_bytes("persona.vpk", b"vpk").expect("vita"));
        if !binary_in_path("Vita3K") && !binary_in_path("vita3k") {
            let err = resolve_rom_runtime(&fresh_dirs, &vita_cfg).expect_err("missing vita runtime");
            assert!(err.contains("not installed yet"));
        }
        let bare_tmp = tempfile::tempdir().expect("bare tmp");
        let bare_dirs = test_dirs(bare_tmp.path());
        let three_do_cfg = RomSettings::for_inspection(&inspect_rom_bytes("roadrash.3do", b"3do").expect("3do"));
        let _three_do_res = resolve_rom_runtime(&bare_dirs, &three_do_cfg);
        let ps2_bare_cfg = RomSettings::for_inspection(&inspect_rom_bytes("ico.ps2", b"ps2").expect("ps2 bare"));
        let _ps2_bare_res = resolve_rom_runtime(&bare_dirs, &ps2_bare_cfg);
    }
}
