// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! End-to-end pure-Rust unit & integration coverage for `neodesk-compat-core`:
//! - `ops`: `inspect_file` (PE32+, MSI, LNK, `ClickOnce`, APK, BAT, ROM), `list_installed_apps`,
//!   `discover_games` (Steam, Heroic/Legendary, Lutris, Bottles, Prism Launcher, native games, ROMs),
//!   `capability_badges`, `inspection_to_json`
//! - `rom`: 43-system catalog, header parsing, firmware vault import/status/sync, settings persistence,
//!   desktop pinning/unpinning, `RetroArch` & libretro config rendering
//! - `android`: package format detection, CPU translator detection, real stored ZIP `.apk`/`.xapk`
//!   inspection, icon extraction, native desktop entry rendering

use std::fs;
use std::net::UdpSocket;
use std::path::Path;

use neodesk_compat_core::android::{
    self, AndroidPackageKind, ArmTranslator, detect_arm_translator_from_cpuinfo, detect_host_arm_translator,
    extract_package_icon, inspect_package, is_android_package, is_valid_package_name, render_native_desktop_entry,
};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::ops;
use neodesk_compat_core::prefix::{AppManifest, WindowsEngine, prefixes_root, save_manifest};
use neodesk_compat_core::rom::{
    self, CONSOLE_SYSTEMS, ConsoleSystem, FirmwareStatus, RomSettings, firmware_capable_systems, firmware_status,
    firmware_vault_dir, icon_name_for_filename, import_firmware_file, import_firmware_path, inspect_rom_bytes,
    inspect_rom_path, load_rom_settings, pin_rom_to_applications, render_libretro_core_options,
    render_retroarch_override_cfg, render_rom_desktop_entry, resolve_rom_runtime, rom_data_dir, save_rom_settings,
    send_live_command, sync_firmware_for_system, system_by_id, system_spec, unpin_rom_from_applications,
};
use neodesk_core::paths::XdgDirs;
use tempfile::TempDir;

fn temp_xdg(root: &Path) -> XdgDirs {
    XdgDirs {
        home: root.to_path_buf(),
        config_home: root.join(".config"),
        cache_home: root.join(".cache"),
        state_home: root.join(".local/state"),
        data_home: root.join(".local/share"),
        runtime_dir: Some(root.join("runtime")),
    }
}

/// Build a valid uncompressed (STORE method=0) ZIP archive in pure Rust for testing `.apk`/`.xapk`.
#[allow(clippy::expect_used)]
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let local_offset = u32::try_from(out.len()).expect("zip offset");
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).expect("name len");
        let data_len = u32::try_from(data.len()).expect("data len");
        // Local file header
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0_u16.to_le_bytes()); // flags
        out.extend_from_slice(&0_u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        out.extend_from_slice(&0_u32.to_le_bytes()); // crc32 (unused by stored parser)
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).expect("cd offset");
    let cd_size = u32::try_from(central.len()).expect("cd size");
    let count = u16::try_from(entries.len()).expect("count");
    out.extend_from_slice(&central);
    // End of central directory record
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

fn minimal_pe64() -> Vec<u8> {
    let mut pe = vec![0_u8; 512];
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe[0x84..0x86].copy_from_slice(&0x8664_u16.to_le_bytes()); // AMD64
    pe[0x86..0x88].copy_from_slice(&0_u16.to_le_bytes()); // 0 sections
    pe[0x94..0x96].copy_from_slice(&0xf0_u16.to_le_bytes()); // opt hdr size
    pe[0x98..0x9a].copy_from_slice(&0x020b_u16.to_le_bytes()); // PE32+
    pe[0xdc..0xde].copy_from_slice(&2_u16.to_le_bytes()); // GUI subsystem
    pe
}

#[allow(clippy::expect_used)]
fn minimal_lnk(target: &str) -> Vec<u8> {
    // 76-byte ShellLinkHeader with HasLinkInfo | HasName | HasWorkingDir | HasArguments
    let mut lnk = vec![0_u8; 76];
    lnk[0..4].copy_from_slice(&0x0000_004c_u32.to_le_bytes());
    lnk[4..20].copy_from_slice(&[
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ]);
    // Flags: HasName (0x04) | HasRelativePath (0x08) | HasWorkingDir (0x10) | HasArguments (0x20)
    lnk[20..24].copy_from_slice(&0x3c_u32.to_le_bytes());
    for s in ["Demo App", target, "C:\\Apps", "--silent"] {
        let len = u16::try_from(s.len()).expect("len");
        lnk.extend_from_slice(&len.to_le_bytes());
        lnk.extend_from_slice(s.as_bytes());
    }
    lnk
}

#[test]
fn ops_inspect_file_covers_all_supported_and_error_formats() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Missing and unsupported files return clear errors.
    assert!(ops::inspect_file(&tmp.path().join("missing.exe")).is_err());
    let txt = tmp.path().join("readme.txt");
    fs::write(&txt, "hello").expect("txt");
    assert!(ops::inspect_file(&txt).is_err());

    // 2. .lnk shortcut
    let lnk_path = tmp.path().join("Demo.lnk");
    fs::write(&lnk_path, minimal_lnk("C:\\Apps\\Demo.exe")).expect("lnk");
    let lnk_info = ops::inspect_file(&lnk_path).expect("inspect lnk");
    assert_eq!(lnk_info.suggested_name, "Demo App");
    assert_eq!(lnk_info.link_args.as_deref(), Some("--silent"));
    assert_eq!(lnk_info.link_working_dir.as_deref(), Some("C:\\Apps"));
    assert!(ops::inspection_to_json(&lnk_info).is_object());

    // 3. ClickOnce .application & .appref-ms
    let app_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<asmv1:assembly xmlns:asmv1="urn:schemas-microsoft-com:asm.v1" xmlns="urn:schemas-microsoft-com:asm.v2">
  <assemblyIdentity name="MTGO.application" version="3.4.12.0" />
  <description publisher="Daybreak" product="Magic Online" />
  <deployment><deploymentProvider codebase="https://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application" /></deployment>
  <dependency><dependentAssembly codebase="Application Files/MTGO_3_4/MTGO.exe.manifest" size="1024"><assemblyIdentity name="MTGO.exe" version="3.4.12.0" /></dependentAssembly></dependency>
</asmv1:assembly>"#;
    let app_path = tmp.path().join("MTGO.application");
    fs::write(&app_path, app_xml).expect("application");
    let co_info = ops::inspect_file(&app_path).expect("inspect .application");
    assert!(co_info.is_dotnet);
    assert!(co_info.runtime_plan.as_ref().is_some_and(|p| p.runtime_verbs.iter().any(|v| v == "dotnet48")));

    let appref_path = tmp.path().join("Shortcut.appref-ms");
    let mut u16_bytes = vec![0xff_u8, 0xfe];
    for ch in "https://example.com/MyApp.application#MyApp.application".encode_utf16() {
        u16_bytes.extend_from_slice(&ch.to_le_bytes());
    }
    fs::write(&appref_path, &u16_bytes).expect("appref");
    let ar_info = ops::inspect_file(&appref_path).expect("inspect .appref-ms");
    assert!(ar_info.is_dotnet);

    // 4. PE32+ .exe (plain + ClickOnce UTF-16LE bootstrapper URL embedded)
    let mut exe_bytes = minimal_pe64();
    for ch in "https://example.com/SetupApp.application\0".encode_utf16() {
        exe_bytes.extend_from_slice(&ch.to_le_bytes());
    }
    let exe_path = tmp.path().join("SetupApp.exe");
    fs::write(&exe_path, &exe_bytes).expect("exe");
    let exe_info = ops::inspect_file(&exe_path).expect("inspect exe");
    assert!(exe_info.arch.is_some());
    assert!(exe_info.is_dotnet);

    // 5. .msi installer
    let mut msi = vec![0_u8; 512];
    msi[0..8].copy_from_slice(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
    let msi_path = tmp.path().join("Installer.msi");
    fs::write(&msi_path, &msi).expect("msi");
    let msi_info = ops::inspect_file(&msi_path).expect("inspect msi");
    assert_eq!(msi_info.suggested_name, "Installer");

    // 6. .bat / .cmd batch script
    let bat_path = tmp.path().join("run_tool.bat");
    fs::write(&bat_path, "@echo off\r\necho hi\r\n").expect("bat");
    let bat_info = ops::inspect_file(&bat_path).expect("inspect bat");
    assert_eq!(bat_info.suggested_name, "run tool");

    // 7. Console ROM (.nes)
    let mut nes = vec![0_u8; 64];
    nes[0..4].copy_from_slice(b"NES\x1a");
    nes[4] = 2;
    let nes_path = tmp.path().join("Super Demo.nes");
    fs::write(&nes_path, &nes).expect("nes");
    let rom_info = ops::inspect_file(&nes_path).expect("inspect nes");
    assert!(rom_info.rom.is_some());

    // 8. Android .xapk (stored ZIP with manifest.json + PNG icon)
    let fake_png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0";
    let xapk_manifest = br#"{"package_name":"com.neodesk.demo","name":"NeoDemo","version_name":"1.2.3","version_code":"12","split_apks":[{"id":"base","file":"base.apk"}]}"#;
    let xapk_bytes =
        build_stored_zip(&[("manifest.json", xapk_manifest), ("icon.png", fake_png), ("base.apk", b"PK\x03\x04")]);
    let xapk_path = tmp.path().join("NeoDemo.xapk");
    fs::write(&xapk_path, &xapk_bytes).expect("xapk");
    let apk_info = ops::inspect_file(&xapk_path).expect("inspect xapk");
    assert_eq!(apk_info.suggested_name, "NeoDemo");
    let android_pkg = apk_info.android.as_ref().expect("android info");
    assert_eq!(android_pkg.package_name, "com.neodesk.demo");

    // Extract icon directly from .xapk via android::extract_package_icon
    let out_icon = tmp.path().join("extracted.png");
    extract_package_icon(&xapk_path, &out_icon).expect("extract xapk icon");
    assert_eq!(fs::read(&out_icon).expect("read icon"), fake_png);
}

#[test]
fn ops_discover_games_and_capability_badges() {
    let tmp = TempDir::new().expect("tempdir");
    let dirs = temp_xdg(tmp.path());

    // 1. Managed Windows / Linux / Store games via AppManifest
    for (id, name, source, is_linux, fav) in [
        ("epic-game", "Epic Hero", Some("epic"), false, true),
        ("gog-game", "GOG Classic", Some("gog"), false, false),
        ("amazon-game", "Amazon Quest", Some("amazon"), false, false),
        ("itch-game", "Itch Indie", Some("itch"), false, false),
        ("linux-game", "Native Runner", None, true, false),
        ("standalone-game", "Standalone RPG", None, false, false),
    ] {
        let dir = prefixes_root(&dirs).join(id);
        fs::create_dir_all(&dir).expect("mkdir");
        let mut m: AppManifest = toml::from_str(&format!(
            "app_id = \"{id}\"\nname = \"{name}\"\nexecutable = \"/tmp/game.exe\"\nengine = \"ge-proton\"\n"
        ))
        .expect("parse manifest");
        m.is_game = true;
        m.is_native_linux = is_linux;
        m.source = source.map(str::to_owned);
        m.favorite = fav;
        m.engine = WindowsEngine::GeProton;
        save_manifest(&dir, &m).expect("save manifest");
    }
    assert_eq!(ops::list_installed_apps(&dirs).len(), 6);

    // 2. Steam library with appmanifest
    let steamapps = dirs.data_home.join("Steam/steamapps");
    fs::create_dir_all(&steamapps).expect("steamapps");
    fs::write(
        steamapps.join("appmanifest_440.acf"),
        "\"AppState\"\n{\n\"appid\" \"440\"\n\"name\" \"Team Fortress 2\"\n\"installdir\" \"Team Fortress 2\"\n\"SizeOnDisk\" \"1024\"\n}\n",
    )
    .expect("acf");

    // 3. Legendary / Heroic installed.json
    let leg_dir = dirs.config_home.join("legendary");
    fs::create_dir_all(&leg_dir).expect("legendary");
    fs::write(
        leg_dir.join("installed.json"),
        r#"{"rocket":{"app_name":"rocket","title":"Rocket Demo","install_path":"/tmp/rocket","install_size":4096}}"#,
    )
    .expect("legendary json");

    // 4. Prism Launcher Minecraft instance
    let prism_inst = dirs.data_home.join("PrismLauncher/instances/Survival");
    fs::create_dir_all(&prism_inst).expect("prism");
    fs::write(prism_inst.join("instance.cfg"), "name=Survival SMP\ntotalTimePlayed=3600\n").expect("cfg");

    // 5. Remembered ROM + scan folder ROM
    let rom_file = tmp.path().join("Chrono.sfc");
    fs::write(&rom_file, vec![0_u8; 64]).expect("rom");
    let rom_info = inspect_rom_path(&rom_file).expect("snes rom");
    let rom_settings = RomSettings::for_inspection(&rom_info);
    save_rom_settings(&dirs, &rom_settings).expect("save rom settings");

    let scan_dir = tmp.path().join("MyRoms");
    fs::create_dir_all(&scan_dir).expect("scan_dir");
    fs::write(scan_dir.join("Advance.gba"), vec![0_u8; 256]).expect("gba");
    fs::create_dir_all(dirs.config_home.join("neodesk")).expect("cfg");
    fs::write(dirs.config_home.join("neodesk/game-folders.toml"), format!("folders = [\"{}\"]\n", scan_dir.display()))
        .expect("game-folders");

    let discovered = ops::discover_games(&dirs);
    assert!(discovered.len() >= 10, "expected >= 10 discovered games, got {}", discovered.len());
    assert!(discovered[0].favorite, "favorites sort first");

    // 6. Capability badges across full & minimal flag sets
    let all_caps = GameModeCapabilities::NTSYNC
        | GameModeCapabilities::SCHED_EXT
        | GameModeCapabilities::SCX_LAVD
        | GameModeCapabilities::GAMESCOPE
        | GameModeCapabilities::MANGOHUD;
    let badges = ops::capability_badges(all_caps);
    assert!(badges.contains(&"Direct Kernel Sync"));
    assert!(badges.contains(&"Gaming Scheduler Ready"));
    assert!(badges.contains(&"Display Scaling"));
    assert!(badges.contains(&"Performance Overlay"));

    let minimal = ops::capability_badges(GameModeCapabilities::SCHED_EXT);
    assert!(minimal.contains(&"Standard Sync"));
    assert!(minimal.contains(&"Adaptive Scheduler"));
}

#[test]
fn rom_catalog_headers_firmware_settings_and_configs() {
    let tmp = TempDir::new().expect("tempdir");
    let dirs = temp_xdg(tmp.path());

    // 1. Verify all 43 systems resolve by spec & id, plus firmware-capable systems.
    assert!(CONSOLE_SYSTEMS.len() >= 43);
    for spec in CONSOLE_SYSTEMS {
        assert_eq!(system_spec(spec.system).id, spec.id);
        assert_eq!(system_by_id(spec.id).map(|s| s.id), Some(spec.id));
    }
    assert!(system_by_id("not-a-console").is_none());
    assert!(!firmware_capable_systems().is_empty());
    assert!(icon_name_for_filename("mario.nes").is_some());
    assert!(icon_name_for_filename("notes.txt").is_none());

    // 2. Inspect representative headers across diverse console families.
    let mut gba = vec![0_u8; 0xc0];
    gba[0xa0..0xac].copy_from_slice(b"METROID ZERO");
    gba[0xb2] = 0x96;
    assert_eq!(inspect_rom_bytes("mzm.gba", &gba).expect("gba").system, ConsoleSystem::GameBoyAdvance);

    let mut n64 = vec![0_u8; 64];
    n64[0..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    n64[0x20..0x34].copy_from_slice(b"SUPER MARIO 64      ");
    assert_eq!(inspect_rom_bytes("sm64.z64", &n64).expect("n64").system, ConsoleSystem::N64);

    let mut gb = vec![0_u8; 0x150];
    gb[0x134..0x13a].copy_from_slice(b"TETRIS");
    assert_eq!(inspect_rom_bytes("tetris.gb", &gb).expect("gb").system, ConsoleSystem::GameBoy);

    let mut nds = vec![0_u8; 64];
    nds[0..12].copy_from_slice(b"MARIOKARTDS\0");
    assert_eq!(inspect_rom_bytes("mkds.nds", &nds).expect("nds").system, ConsoleSystem::NintendoDs);

    let mut gc = vec![0_u8; 64];
    gc[0x1c..0x20].copy_from_slice(&0xc233_9f3d_u32.to_be_bytes());
    gc[0x20..0x2c].copy_from_slice(b"Melee Test\0\0");
    assert_eq!(inspect_rom_bytes("melee.iso", &gc).expect("gc").system, ConsoleSystem::GameCube);

    let mut wii = vec![0_u8; 64];
    wii[0x18..0x1c].copy_from_slice(&0x5d1c_9ea3_u32.to_be_bytes());
    wii[0x20..0x2c].copy_from_slice(b"Galaxy Test\0");
    assert_eq!(inspect_rom_bytes("galaxy.iso", &wii).expect("wii").system, ConsoleSystem::Wii);

    let mut md = vec![0_u8; 0x160];
    md[0x100..0x104].copy_from_slice(b"SEGA");
    md[0x120..0x12a].copy_from_slice(b"SONIC 2   ");
    assert_eq!(inspect_rom_bytes("sonic.md", &md).expect("md").system, ConsoleSystem::Genesis);

    let mut sat = vec![0_u8; 256];
    sat[0..15].copy_from_slice(b"SEGA SEGASATURN");
    assert_eq!(inspect_rom_bytes("nights.bin", &sat).expect("saturn").system, ConsoleSystem::Saturn);

    for ext in ["psp.cso", "dc.cdi", "switch.nsp", "3ds.3ds", "atari.a26", "gg.gg", "sms.sms", "pce.pce"] {
        assert!(inspect_rom_bytes(ext, &[0_u8; 64]).is_some(), "should recognize {ext}");
    }

    // 3. Firmware vault status, single-file & directory import, and emulator sync.
    let vault = firmware_vault_dir(&dirs);
    assert!(vault.ends_with(rom::FIRMWARE_SUBDIR));
    let ps1_status_before = firmware_status(&dirs, ConsoleSystem::PlayStation1);
    assert_eq!(ps1_status_before, FirmwareStatus::RequiredMissing);

    let bios_src = tmp.path().join("scph5501.bin");
    fs::write(&bios_src, vec![0xab_u8; 1024]).expect("bios");
    let imported = import_firmware_file(&dirs, ConsoleSystem::PlayStation1, &bios_src).expect("import bios");
    assert!(imported.is_file());
    let ps1_status_after = firmware_status(&dirs, ConsoleSystem::PlayStation1);
    assert_eq!(ps1_status_after, FirmwareStatus::Ready);
    sync_firmware_for_system(&dirs, ConsoleSystem::PlayStation1);

    let fw_folder = tmp.path().join("bios_pack");
    fs::create_dir_all(&fw_folder).expect("fw_folder");
    fs::write(fw_folder.join("gba_bios.bin"), vec![0xcd_u8; 512]).expect("gba bios");
    let count = import_firmware_path(&dirs, ConsoleSystem::GameBoyAdvance, &fw_folder).expect("import folder");
    assert_eq!(count, 1);

    // 4. ROM settings persistence, desktop pinning/unpinning, RetroArch configs & live UDP command.
    let rom_file = tmp.path().join("Link.gba");
    fs::write(&rom_file, &gba).expect("write gba");
    let info = inspect_rom_path(&rom_file).expect("inspect gba");
    let mut settings = load_rom_settings(&dirs, &info);
    assert_eq!(
        rom_data_dir(&dirs, &settings.rom_id).file_name().and_then(|s| s.to_str()),
        Some(settings.rom_id.as_str())
    );
    save_rom_settings(&dirs, &settings).expect("save settings");
    let reloaded = load_rom_settings(&dirs, &info);
    assert_eq!(reloaded.rom_id, settings.rom_id);

    let desktop = render_rom_desktop_entry(&settings);
    assert!(desktop.contains("neodesk-compat"));
    let pinned = pin_rom_to_applications(&dirs, &mut settings).expect("pin");
    assert!(pinned.is_file());
    assert!(settings.desktop_entry.is_some());
    unpin_rom_from_applications(&dirs, &mut settings).expect("unpin");
    assert!(!pinned.exists());
    assert!(settings.desktop_entry.is_none());

    let core_opts = render_libretro_core_options(&settings);
    assert_ne!(core_opts, "");
    let ra_cfg = render_retroarch_override_cfg(&dirs, &settings, Some(55355));
    assert!(ra_cfg.contains("network_cmd_enable = \"true\""));
    assert!(ra_cfg.contains("network_cmd_port = \"55355\""));
    let _ = resolve_rom_runtime(&dirs, &settings);

    // Real loopback UDP socket test for send_live_command.
    let sock = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
    let port = sock.local_addr().expect("addr").port();
    assert!(send_live_command(port, "PAUSE_TOGGLE"));
    let mut buf = [0_u8; 64];
    let (n, _) = sock.recv_from(&mut buf).expect("recv");
    assert_eq!(&buf[..n], b"PAUSE_TOGGLE\n");
}

#[test]
fn android_format_translator_validation_and_desktop_entry() {
    assert_eq!(AndroidPackageKind::from_path(Path::new("a.apk")), Some(AndroidPackageKind::Apk));
    assert_eq!(AndroidPackageKind::from_path(Path::new("a.xapk")), Some(AndroidPackageKind::Xapk));
    assert_eq!(AndroidPackageKind::from_path(Path::new("a.apkm")), Some(AndroidPackageKind::Apkm));
    assert_eq!(AndroidPackageKind::from_path(Path::new("a.apks")), Some(AndroidPackageKind::Apks));
    assert_eq!(AndroidPackageKind::from_path(Path::new("a.exe")), None);
    assert!(is_android_package(Path::new("app.APK")));
    assert!(!is_android_package(Path::new("app.msi")));

    assert!(is_valid_package_name("com.example.my_app1"));
    assert!(!is_valid_package_name("single"));
    assert!(!is_valid_package_name("com..bad"));
    assert!(!is_valid_package_name("com.bad;rm"));

    assert_eq!(detect_arm_translator_from_cpuinfo("aarch64", ""), ArmTranslator::NativeArm);
    assert_eq!(ArmTranslator::NativeArm.helper_arg(), None);
    assert_eq!(detect_arm_translator_from_cpuinfo("x86_64", "vendor_id : GenuineIntel"), ArmTranslator::Libhoudini);
    assert_eq!(ArmTranslator::Libhoudini.helper_arg(), Some("libhoudini"));
    assert_eq!(detect_arm_translator_from_cpuinfo("x86_64", "vendor_id : AuthenticAMD"), ArmTranslator::Libndk);
    assert_eq!(ArmTranslator::Libndk.helper_arg(), Some("libndk"));
    let _ = detect_host_arm_translator();

    let desktop = render_native_desktop_entry("My App", "com.example.app", Some(Path::new("/tmp/icon.png")));
    assert!(desktop.contains("Name=My App"));
    assert!(desktop.contains("Icon=/tmp/icon.png"));
    assert!(desktop.contains("com.example.app"));

    // Inspect invalid zip gracefully returns Err.
    let tmp = TempDir::new().expect("tempdir");
    let bad = tmp.path().join("broken.apk");
    fs::write(&bad, b"not a zip").expect("bad");
    assert!(inspect_package(&bad).is_err());
    assert!(android::parse_axml(b"garbage").package_name.is_none());
}
