// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-compat` CLI & frosted-glass GTK 4 Native Windows App Runner, Console ROM Launcher,
//! Slide-Down Option Menu, and Apps & Games Hub entrypoint.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use gio::prelude::*;
use neodesk_compat::{
    discover_games, extract_exe_thumbnail, inspect_file, inspection_to_json, launch_installed_app_with_args,
    list_installed_apps, uninstall_installed_app, window,
};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::recipes;
use neodesk_compat_core::rom::{self, CONSOLE_SYSTEMS};
use neodesk_core::paths;
use neodesk_core::restrictions::{AccountRestrictions, AppRestrictionMode};

const APP_ID: &str = "org.neodesk.Compat";

fn write_stdout(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn write_stderr(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn is_path_permitted(policy: &AccountRestrictions, path: &Path) -> bool {
    if !policy.enabled {
        return true;
    }
    if !policy.is_path_allowed(path) {
        return false;
    }
    if let Ok(canon) = std::fs::canonicalize(path)
        && !policy.is_path_allowed(&canon)
    {
        return false;
    }
    true
}

fn compat_app_allowed(policy: &AccountRestrictions, desktop_id: &str, app_id: &str, exec: &str) -> bool {
    if !policy.enabled {
        return true;
    }
    match policy.app_mode {
        AppRestrictionMode::All => true,
        AppRestrictionMode::Allowlist => {
            policy.is_app_allowed(desktop_id, Some(exec))
                || policy.is_app_allowed(app_id, Some(exec))
                || policy.is_app_allowed("neodesk-compat", Some(exec))
        }
        AppRestrictionMode::Blocklist => {
            policy.is_app_allowed(desktop_id, Some(exec))
                && policy.is_app_allowed(app_id, Some(exec))
                && policy.is_app_allowed("neodesk-compat", Some(exec))
        }
    }
}

fn check_compat_launch(
    policy: &AccountRestrictions,
    desktop_id: &str,
    app_id: &str,
    exec: &str,
    display_name: &str,
) -> Result<(), String> {
    if compat_app_allowed(policy, desktop_id, app_id, exec) {
        Ok(())
    } else {
        Err(format!("launching '{display_name}' is restricted by your administrator."))
    }
}

fn check_file_launch(policy: &AccountRestrictions, path: &Path) -> Result<(), String> {
    if !is_path_permitted(policy, path) {
        return Err(format!("access to '{}' is restricted by your administrator.", path.display()));
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(file_name);
    let is_rom = rom::inspect_rom_path(path).is_some() || rom::icon_name_for_filename(file_name).is_some();
    let (desktop_id, exec) = if is_rom {
        ("org.neodesk.Games".to_owned(), "retroarch".to_owned())
    } else {
        (format!("neodesk-win-{stem}"), file_name.to_owned())
    };
    check_compat_launch(policy, &desktop_id, stem, &exec, if file_name.is_empty() { stem } else { file_name })
}

fn installed_exec_for(dirs: &paths::XdgDirs, app_id: &str) -> String {
    list_installed_apps(dirs)
        .into_iter()
        .find(|m| m.app_id == app_id)
        .and_then(|m| Path::new(&m.executable).file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| app_id.to_owned())
}

#[allow(clippy::too_many_lines)] // top-level CLI subcommand dispatch
fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let argv0 = std::env::args().next().unwrap_or_default();
    let argv0_name = Path::new(&argv0).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Native multicall dispatch for `/usr/bin/winget`, `/usr/bin/choco`, and explicit
    // `neodesk-compat --winget ...` / `neodesk-compat --choco ...`.
    let pkgmgr_mode = if argv0_name.eq_ignore_ascii_case("winget") || argv0_name.eq_ignore_ascii_case("winget.exe") {
        Some((true, args.as_slice()))
    } else if argv0_name.eq_ignore_ascii_case("choco")
        || argv0_name.eq_ignore_ascii_case("choco.exe")
        || argv0_name.eq_ignore_ascii_case("chocolatey")
    {
        Some((false, args.as_slice()))
    } else if args.first().is_some_and(|a| a == "--winget") {
        Some((true, &args[1..]))
    } else if args.first().is_some_and(|a| a == "--choco") {
        Some((false, &args[1..]))
    } else {
        None
    };
    if let Some((is_winget, sub_args)) = pkgmgr_mode {
        let policy = AccountRestrictions::load_current_user();
        let tool_name = if is_winget { "winget" } else { "choco" };
        if let Err(err) = check_compat_launch(&policy, tool_name, tool_name, tool_name, tool_name) {
            write_stderr(&format!("neodesk-compat: {err}"));
            return ExitCode::FAILURE;
        }
        let dirs = match paths::resolve() {
            Ok(d) => d,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: XDG path error: {err}"));
                return ExitCode::FAILURE;
            }
        };
        return if is_winget {
            neodesk_compat::pkgmgr::run_winget_cli(&dirs, sub_args)
        } else {
            neodesk_compat::pkgmgr::run_choco_cli(&dirs, sub_args)
        };
    }

    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    // Handle stateless/sandboxed CLI commands BEFORE resolving XDG paths so thumbnailers running
    // inside `bwrap --clearenv` (with no user `$HOME` or XDG folders) succeed cleanly.
    match words.as_slice() {
        ["-h" | "--help"] => {
            write_stdout(
                "Usage: neodesk-compat [FILE.exe|FILE.msi|FILE.lnk|ROM|Office.img] | [--version | --configure FILE | --install-office PATH | --update-office-prefix [PFX] [--quiet] | --update-office-all [--quiet] | --warm-base-prefix | --install-script FILE.yml|json | --install-storefront SLUG | --search-games QUERY | --runners | --launchers | --inspect FILE | --list | --games | --caps | --recipes | --systems | --firmware | --import-firmware SYS PATH | --usbmux-bridge | --probe-usbmux | --ble-bridge [SOCK] | --ble-scan [SECS] | --ble-probe MAC [public|random] | --vr-status | --vr-bridge | --vr-link | --vr-install wivrn|alvr|riftlift|all | --vr-runtime wivrn|steamvr | --vr-hub | --install-browser-compat SRC ROOT | --thumbnail IN.exe OUT.png [SIZE] | --launch APP_ID | --launch-in APP_ID EXE [ARGS...] | --uninstall APP_ID]",
            );
            return ExitCode::SUCCESS;
        }
        ["-V" | "--version"] => {
            write_stdout(concat!("neodesk-compat ", env!("CARGO_PKG_VERSION")));
            return ExitCode::SUCCESS;
        }
        ["--search-games" | "search-games", query] => {
            let hits = neodesk_compat::script_runner::search_community_catalog(query);
            if let Ok(json) = serde_json::to_string_pretty(&hits) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--inspect" | "inspect", file] => match inspect_file(Path::new(file)) {
            Ok(info) => {
                if let Ok(json) = serde_json::to_string_pretty(&inspection_to_json(&info)) {
                    write_stdout(&json);
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--caps" | "caps"] => {
            let badges = neodesk_compat::capability_badges(GameModeCapabilities::detect());
            if let Ok(json) = serde_json::to_string_pretty(&badges) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--recipes" | "recipes"] => {
            if let Ok(json) = serde_json::to_string_pretty(recipes::BUILTIN_RECIPES) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--systems" | "systems"] => {
            if let Ok(json) = serde_json::to_string_pretty(CONSOLE_SYSTEMS) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--usbmux-bridge"] => {
            match neodesk_compat::usbmux::run_bridge(
                neodesk_compat::usbmux::DEFAULT_TCP_ADDR,
                Path::new(neodesk_compat::usbmux::DEFAULT_USBMUX_SOCKET),
            ) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--probe-usbmux"] => {
            match neodesk_compat::usbmux::probe_usbmux_plist(neodesk_compat::usbmux::DEFAULT_TCP_ADDR, "ReadBUID") {
                Ok(xml) => {
                    write_stdout(&xml);
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--vr-bridge"] => neodesk_compat::vr::run_vr_bridge_loop(),
        ["--vr-link"] => match neodesk_compat::vr::sync_usb_link_tunnels() {
            Ok(n) => {
                write_stdout(&format!("Synced PCVR USB Link ADB tunnels for {n} authorized headset(s)."));
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--install-browser-compat", src, root] => {
            match neodesk_compat::browser_compat::install_browser_compat(Path::new(src), Path::new(root)) {
                Ok((ext_id, version)) => {
                    write_stdout(&format!(
                        "Installed NeoDesk Windows Download Compatibility CRX3: id={ext_id} version={version}"
                    ));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--ble-bridge"] => {
            let sock = neodesk_compat::ble_bridge::default_socket_path();
            match neodesk_compat::ble_bridge::run_ble_bridge(&sock) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--ble-bridge", sock] => match neodesk_compat::ble_bridge::run_ble_bridge(Path::new(sock)) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--ble-scan"] => {
            let devs = neodesk_compat::ble_bridge::scan_ble_devices(4);
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::ble_bridge::devices_to_json(&devs)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--ble-scan", secs] => {
            let seconds = secs.parse::<u64>().unwrap_or(4);
            let devs = neodesk_compat::ble_bridge::scan_ble_devices(seconds);
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::ble_bridge::devices_to_json(&devs)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--ble-probe", mac] => match neodesk_compat::ble_bridge::probe_ble_device(mac, None) {
            Ok(report) => {
                if let Ok(json) =
                    serde_json::to_string_pretty(&neodesk_compat::ble_bridge::probe_report_to_json(&report))
                {
                    write_stdout(&json);
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--ble-probe", mac, addr_type] => {
            let kind = match *addr_type {
                "public" => Some(neodesk_compat_core::ble_hci::BleAddrType::Public),
                "random" => Some(neodesk_compat_core::ble_hci::BleAddrType::Random),
                other => {
                    write_stderr(&format!(
                        "neodesk-compat: unknown BLE address type '{other}' (expected public|random)"
                    ));
                    return ExitCode::FAILURE;
                }
            };
            match neodesk_compat::ble_bridge::probe_ble_device(mac, kind) {
                Ok(report) => {
                    if let Ok(json) =
                        serde_json::to_string_pretty(&neodesk_compat::ble_bridge::probe_report_to_json(&report))
                    {
                        write_stdout(&json);
                    }
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--thumbnail" | "thumbnail", input, output] => {
            match extract_exe_thumbnail(Path::new(input), Path::new(output), None) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--thumbnail" | "thumbnail", input, output, size] => {
            let max_size = size.parse::<i32>().ok().filter(|&s| s > 0);
            match extract_exe_thumbnail(Path::new(input), Path::new(output), max_size) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--thumbnail-apk" | "thumbnail-apk", input, output] => {
            match neodesk_compat::android::extract_apk_thumbnail(Path::new(input), Path::new(output), None) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--thumbnail-apk" | "thumbnail-apk", input, output, size] => {
            let max_size = size.parse::<i32>().ok().filter(|&s| s > 0);
            match neodesk_compat::android::extract_apk_thumbnail(Path::new(input), Path::new(output), max_size) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        _ => {}
    }

    let dirs = match paths::resolve() {
        Ok(d) => d,
        Err(err) => {
            write_stderr(&format!("neodesk-compat: XDG path error: {err}"));
            return ExitCode::FAILURE;
        }
    };

    let policy = AccountRestrictions::load_current_user();

    let open_mode = match words.as_slice() {
        ["--list" | "list"] => {
            let _ = neodesk_compat::prune_orphaned_windows_launchers(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&list_installed_apps(&dirs)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--prune-orphans" | "prune-orphans"] => {
            let removed = neodesk_compat::prune_orphaned_windows_launchers(&dirs);
            write_stdout(&format!("Removed {removed} orphaned Windows launcher(s)."));
            return ExitCode::SUCCESS;
        }
        ["--games" | "games"] => {
            if let Ok(json) = serde_json::to_string_pretty(&discover_games(&dirs)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--runners" | "runners"] => {
            let list = neodesk_compat::runners::list_installed_runners(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::runners::runners_to_json(&list)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--launchers" | "launchers"] => {
            let list = neodesk_compat::hub::launcher_statuses_json(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&list) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--warm-base-prefix"] => match neodesk_compat::warm_base_prefix(&dirs, &mut |msg| write_stdout(msg)) {
            Ok(path) => {
                write_stdout(&format!("Windows base prefix template ready: {}", path.display()));
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--install-script" | "install-script", file] => {
            if let Err(err) = check_file_launch(&policy, Path::new(file)) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::RunScript(PathBuf::from(file))
        }
        ["--install-storefront" | "install-storefront", slug] => {
            if let Err(err) = check_compat_launch(&policy, &format!("neodesk-win-{slug}"), slug, slug, slug) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::InstallStorefront((*slug).to_owned())
        }
        ["--firmware" | "firmware"] => {
            let rows: Vec<serde_json::Value> = rom::firmware_capable_systems()
                .into_iter()
                .map(|s| {
                    serde_json::json!({
                        "id": s.id,
                        "name": s.name,
                        "requirement": s.firmware_requirement,
                        "status": rom::firmware_status(&dirs, s.system),
                        "files": s.firmware_files,
                        "guide": s.firmware_guide,
                    })
                })
                .collect();
            if let Ok(json) = serde_json::to_string_pretty(&rows) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--import-firmware" | "import-firmware", sys_id, fw_path] => {
            let Some(spec) = rom::system_by_id(sys_id) else {
                write_stderr(&format!("neodesk-compat: unknown console system '{sys_id}'"));
                return ExitCode::FAILURE;
            };
            match rom::import_firmware_path(&dirs, spec.system, Path::new(fw_path)) {
                Ok(count) => {
                    write_stdout(&format!("Imported {count} firmware file(s) for {}", spec.name));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--launch-headless", app_id, rest @ ..] => {
            let exec = installed_exec_for(&dirs, app_id);
            if let Err(err) = check_compat_launch(&policy, &format!("neodesk-win-{app_id}"), app_id, &exec, app_id) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            let extra: Vec<String> = rest.iter().map(|s| (*s).to_owned()).collect();
            match launch_installed_app_with_args(&dirs, app_id, &extra) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--launch-android", pkg, rest @ ..] => {
            if policy.web_filter_active() {
                write_stderr(
                    "neodesk-compat: mobile apps are disabled while website filtering is active on this account.",
                );
                return ExitCode::FAILURE;
            }
            if let Err(err) = check_compat_launch(&policy, &format!("neodesk-android-{pkg}"), pkg, "waydroid", pkg) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            let no_ui = rest.contains(&"--no-ui");
            let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
            if !no_ui && has_display && neodesk_compat::android::needs_startup_progress_ui() {
                let display_name = neodesk_compat::android::list_installed_android_apps(&dirs)
                    .into_iter()
                    .find(|a| a.package_name == *pkg)
                    .map_or_else(|| (*pkg).to_owned(), |a| a.name);
                return window::run_android_launch_window(
                    dirs,
                    (*pkg).to_owned(),
                    display_name,
                    *pkg == neodesk_compat::android::PLAY_STORE_PACKAGE,
                );
            }
            match neodesk_compat::android::launch_android_app(pkg) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--list-android" | "list-android"] => {
            let apps = neodesk_compat::android::list_installed_android_apps(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::android::installed_android_to_json(&apps)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--install-android", file] => {
            if policy.web_filter_active() {
                write_stderr(
                    "neodesk-compat: mobile apps are disabled while website filtering is active on this account.",
                );
                return ExitCode::FAILURE;
            }
            let file_path = Path::new(file);
            let stem = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or(file);
            if !is_path_permitted(&policy, file_path) {
                write_stderr(&format!("neodesk-compat: access to '{file}' is restricted by your administrator."));
                return ExitCode::FAILURE;
            }
            if let Err(err) = check_compat_launch(&policy, "waydroid", stem, "waydroid", file) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::android::install_android_package(&dirs, file_path, &|msg| write_stdout(msg)) {
                Ok(info) => {
                    write_stdout(&format!("Installed and launched {} ({})", info.app_name, info.package_name));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--install-android-only", file] => {
            if policy.web_filter_active() {
                write_stderr(
                    "neodesk-compat: mobile apps are disabled while website filtering is active on this account.",
                );
                return ExitCode::FAILURE;
            }
            let file_path = Path::new(file);
            let stem = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or(file);
            if !is_path_permitted(&policy, file_path) {
                write_stderr(&format!("neodesk-compat: access to '{file}' is restricted by your administrator."));
                return ExitCode::FAILURE;
            }
            if let Err(err) = check_compat_launch(&policy, "waydroid", stem, "waydroid", file) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::android::install_android_package_only(&dirs, file_path, &|msg| {
                write_stdout(msg);
            }) {
                Ok(info) => {
                    write_stdout(&format!("Installed {} ({})", info.app_name, info.package_name));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--uninstall-android", pkg] => match neodesk_compat::android::uninstall_android_app(&dirs, pkg) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--list-macos" | "list-macos"] => {
            let apps = neodesk_compat::macos::list_installed_macos_apps(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&apps) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--install-macos-only", file] => {
            let file_path = Path::new(file);
            if !is_path_permitted(&policy, file_path) {
                write_stderr(&format!("neodesk-compat: access to '{file}' is restricted by your administrator."));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::macos::install_macos_packages_only(&dirs, file_path, &policy, &|msg| {
                write_stdout(msg);
            }) {
                Ok(apps) => {
                    for app in apps {
                        write_stdout(&format!("Installed {} ({})", app.app_name, app.bundle_id));
                    }
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--install-macos", file] => {
            let file_path = Path::new(file);
            if !is_path_permitted(&policy, file_path) {
                write_stderr(&format!("neodesk-compat: access to '{file}' is restricted by your administrator."));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::macos::install_macos_packages_only(&dirs, file_path, &policy, &|msg| {
                write_stdout(msg);
            }) {
                Ok(apps) => {
                    for app in &apps {
                        write_stdout(&format!("Installed {} ({})", app.app_name, app.bundle_id));
                    }
                    if let Some(first) = apps.first() {
                        match neodesk_compat::macos::launch_macos_app(&dirs, &first.bundle_id, &[]) {
                            Ok(()) => return ExitCode::SUCCESS,
                            Err(err) => {
                                write_stderr(&format!("neodesk-compat: {err}"));
                                return ExitCode::FAILURE;
                            }
                        }
                    }
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--launch-macos", bundle_id, rest @ ..] => {
            let display_name = neodesk_compat::macos::find_installed_macos_app(&dirs, bundle_id)
                .map_or_else(|| (*bundle_id).to_owned(), |a| a.app_name);
            let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
            if let Err(err) = neodesk_compat::macos::check_macos_app_allowed(&policy, bundle_id, &display_name) {
                write_stderr(&format!("neodesk-compat: {err}"));
                if has_display {
                    window::OpenMode::ShowError {
                        heading: "Application Restricted".to_owned(),
                        message: err,
                        offer_store: false,
                    }
                } else {
                    return ExitCode::FAILURE;
                }
            } else {
                let open_args: Vec<String> = rest.iter().map(|s| (*s).to_owned()).collect();
                if has_display {
                    window::OpenMode::LaunchMacos { bundle_id: (*bundle_id).to_owned(), open_args }
                } else {
                    match neodesk_compat::macos::launch_macos_app(&dirs, bundle_id, &open_args) {
                        Ok(()) => return ExitCode::SUCCESS,
                        Err(err) => {
                            write_stderr(&format!("neodesk-compat: {err}"));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            }
        }
        ["--uninstall-macos", bundle_id] => match neodesk_compat::macos::uninstall_macos_app(&dirs, bundle_id) {
            Ok(app) => {
                write_stdout(&format!("Uninstalled {} ({})", app.app_name, app.bundle_id));
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--play-store" | "play-store", rest @ ..] => {
            if policy.web_filter_active() {
                write_stderr(
                    "neodesk-compat: mobile apps are disabled while website filtering is active on this account.",
                );
                return ExitCode::FAILURE;
            }
            if let Err(err) = check_compat_launch(
                &policy,
                "neodesk-android-com.android.vending",
                "com.android.vending",
                "waydroid",
                "Google Play Store",
            ) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            let no_ui = rest.contains(&"--no-ui");
            let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
            if !no_ui && has_display && neodesk_compat::android::needs_startup_progress_ui() {
                return window::run_android_launch_window(
                    dirs,
                    neodesk_compat::android::PLAY_STORE_PACKAGE.to_owned(),
                    "Google Play Store".to_owned(),
                    true,
                );
            }
            match neodesk_compat::android::launch_play_store(&dirs, &|msg| write_stdout(msg)) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--gsf-id" | "gsf-id"] => match neodesk_compat::android::read_play_gsf_id() {
            Ok(id) => {
                write_stdout(&id);
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--certify-play-device" | "certify-play-device", rest @ ..] => {
            let open_browser = !rest.contains(&"--no-open");
            match neodesk_compat::android::certify_play_device(open_browser, &|msg| write_stdout(msg)) {
                Ok(id) => {
                    write_stdout(&format!(
                        "Google Play Services Framework ID: {id}\nRegister at: {}",
                        neodesk_compat::android::PLAY_CERTIFY_URL
                    ));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--sync-android" | "sync-android"] => match neodesk_compat::android::sync_android_apps_once(&dirs, false) {
            Ok(summary) => {
                if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                    "added": summary.added,
                    "removed": summary.removed,
                })) {
                    write_stdout(&json);
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--watch-android" | "watch-android"] => {
            neodesk_compat::android::watch_android_apps(&dirs);
            return ExitCode::SUCCESS;
        }
        ["--search-msstore" | "search-msstore", query] => match neodesk_compat::msstore::search_store(query) {
            Ok(hits) => {
                if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::msstore::hits_to_json(&hits)) {
                    write_stdout(&json);
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--install-msstore" | "install-msstore", product_id] => {
            let app_id = neodesk_compat::msstore::msstore_app_id(product_id);
            if let Err(err) =
                check_compat_launch(&policy, &format!("neodesk-win-{app_id}"), &app_id, "neodesk-compat", product_id)
            {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::msstore::install_msstore_product(&dirs, product_id) {
                Ok(pkg) => {
                    write_stdout(&format!("Installed {} ({}) -> {}", pkg.name, pkg.id, pkg.app_id));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--uninstall-msstore" | "uninstall-msstore", product_id] => {
            let app_id = neodesk_compat::msstore::msstore_app_id(product_id);
            match uninstall_installed_app(&dirs, &app_id) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--install-office" | "install-office", path] => {
            if let Err(err) = check_file_launch(&policy, Path::new(path)) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            match neodesk_compat::office_c2r::install_office_c2r_with_progress(&dirs, Path::new(path), &mut |msg| {
                write_stdout(msg);
            }) {
                Ok(manifest) => {
                    write_stdout(&format!("Installed {} ({})", manifest.name, manifest.app_id));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--install-clickonce" | "install-clickonce", path] => {
            let src = Path::new(path);
            if let Err(err) = check_file_launch(&policy, src) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            let inspection = match inspect_file(src) {
                Ok(info) => info,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let plan = inspection.runtime_plan.as_ref();
            let engine = plan.map_or(neodesk_compat_core::prefix::WindowsEngine::Wine11, |p| p.engine);
            let driver = plan.map_or(neodesk_compat_core::prefix::GraphicsDriver::Wayland, |p| p.driver);
            match neodesk_compat::run_installer_and_register_with_progress(
                &dirs,
                &inspection,
                &inspection.suggested_name,
                engine,
                driver,
                &mut |msg| write_stdout(msg),
            ) {
                Ok(manifest) => {
                    write_stdout(&format!(
                        "Installed {} ({}) -> {}",
                        manifest.name, manifest.app_id, manifest.executable
                    ));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--update-adobe-all" | "update-adobe-all", rest @ ..] => {
            let quiet = rest.contains(&"--quiet");
            let results = neodesk_compat::update_all_adobe_prefixes(&dirs, quiet);
            if results.is_empty() && !quiet {
                write_stdout("No Adobe Creative Cloud prefixes installed.");
            }
            return ExitCode::SUCCESS;
        }
        ["--update-office-all" | "update-office-all", rest @ ..] => {
            let quiet = rest.contains(&"--quiet");
            let results = neodesk_compat::office_c2r::update_all_office_prefixes(&dirs, quiet, &mut |msg| {
                write_stdout(msg);
            });
            let mut had_err = false;
            for (slug, res) in results {
                match res {
                    Ok(outcome) => write_stdout(&format!("{slug}: {outcome:?}")),
                    Err(err) => {
                        write_stderr(&format!("neodesk-compat ({slug}): {err}"));
                        had_err = true;
                    }
                }
            }
            return if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS };
        }
        ["--update-office-prefix" | "update-office-prefix", rest @ ..] => {
            let quiet = rest.contains(&"--quiet");
            let pfx_arg = rest.iter().copied().find(|a| !a.starts_with('-'));
            if let Some(pfx) = pfx_arg {
                match neodesk_compat::office_c2r::check_and_update_office_prefix(
                    &dirs,
                    Path::new(pfx),
                    quiet,
                    &mut |msg| write_stdout(msg),
                ) {
                    Ok(outcome) => {
                        write_stdout(&format!("{outcome:?}"));
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        write_stderr(&format!("neodesk-compat: {err}"));
                        return ExitCode::FAILURE;
                    }
                }
            }
            let results = neodesk_compat::office_c2r::update_all_office_prefixes(&dirs, quiet, &mut |msg| {
                write_stdout(msg);
            });
            let mut had_err = false;
            for (slug, res) in results {
                match res {
                    Ok(outcome) => write_stdout(&format!("{slug}: {outcome:?}")),
                    Err(err) => {
                        write_stderr(&format!("neodesk-compat ({slug}): {err}"));
                        had_err = true;
                    }
                }
            }
            return if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS };
        }
        ["--launch-in", app_id, exe, rest @ ..] => {
            let exe_path = Path::new(exe);
            let exe_name = exe_path.file_name().and_then(|n| n.to_str()).unwrap_or(exe);
            if !is_path_permitted(&policy, exe_path) {
                write_stderr(&format!("neodesk-compat: access to '{exe}' is restricted by your administrator."));
                return ExitCode::FAILURE;
            }
            // When app restrictions are active, prevent `--launch-in <allowed_id> /any/evil.exe`
            // from executing arbitrary binaries outside the allowed app's installed prefix (`H5`).
            if policy.enabled && policy.app_mode != AppRestrictionMode::All {
                let pfx = neodesk_compat_core::prefix::prefix_dir(&dirs, app_id);
                let inside_prefix = std::fs::canonicalize(&pfx)
                    .ok()
                    .zip(std::fs::canonicalize(exe_path).ok())
                    .is_some_and(|(pfx_c, exe_c)| exe_c.starts_with(&pfx_c));
                if !inside_prefix {
                    write_stderr(&format!(
                        "neodesk-compat: launching external executable '{exe_name}' inside '{app_id}' is restricted by your administrator."
                    ));
                    return ExitCode::FAILURE;
                }
            }
            if let Err(err) = check_compat_launch(&policy, &format!("neodesk-win-{app_id}"), app_id, exe_name, app_id) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::LaunchInPrefix {
                app_id: (*app_id).to_owned(),
                executable: PathBuf::from(exe),
                args: rest.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        ["--launch" | "launch", app_id, rest @ ..] => {
            let exec = installed_exec_for(&dirs, app_id);
            if let Err(err) = check_compat_launch(&policy, &format!("neodesk-win-{app_id}"), app_id, &exec, app_id) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::LaunchInstalled {
                app_id: (*app_id).to_owned(),
                extra_args: rest.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        ["--uninstall" | "uninstall", app_id] => match uninstall_installed_app(&dirs, app_id) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--vr-status" | "vr-status"] => {
            let report = neodesk_compat::vr::detect_vr_environment(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_compat::vr::vr_report_to_json(&report)) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--vr-install" | "vr-install", target] => {
            let mut progress = |msg: &str| write_stdout(msg);
            let res: Result<(), String> = match *target {
                "wivrn" => neodesk_compat::vr::install_wivrn(&dirs, &mut progress),
                "alvr" => neodesk_compat::vr::install_alvr(&dirs, &mut progress).map(|_| ()),
                "riftlift" => neodesk_compat::vr::install_riftlift(&dirs, &mut progress).map(|_| ()),
                "all" => neodesk_compat::vr::install_wivrn(&dirs, &mut progress)
                    .and_then(|()| neodesk_compat::vr::install_alvr(&dirs, &mut progress).map(|_| ()))
                    .and_then(|()| neodesk_compat::vr::install_riftlift(&dirs, &mut progress).map(|_| ())),
                other => Err(format!("unknown VR component '{other}' (expected wivrn, alvr, riftlift, or all)")),
            };
            match res {
                Ok(()) => return ExitCode::SUCCESS,
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--vr-runtime" | "vr-runtime", target] => {
            let rt = match *target {
                "wivrn" => neodesk_compat::vr::OpenXrTarget::WiVRn,
                "steamvr" => neodesk_compat::vr::OpenXrTarget::SteamVr,
                other => {
                    write_stderr(&format!(
                        "neodesk-compat: unknown OpenXR runtime '{other}' (expected wivrn or steamvr)"
                    ));
                    return ExitCode::FAILURE;
                }
            };
            match neodesk_compat::vr::switch_openxr_runtime(&dirs, rt) {
                Ok(path) => {
                    write_stdout(&format!("Active OpenXR runtime set to {}", path.display()));
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    write_stderr(&format!("neodesk-compat: {err}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        ["--vr-hub" | "vr-hub"] => {
            if let Err(err) =
                check_compat_launch(&policy, "org.neodesk.Games", "org.neodesk.Games", "neodesk-compat", "VR Hub")
            {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::VrHub
        }
        ["--configure" | "configure", file] => {
            if let Err(err) = check_file_launch(&policy, Path::new(file)) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::Configure(PathBuf::from(file))
        }
        [flag] if flag.starts_with('-') && !Path::new(flag).exists() => {
            write_stderr(&format!("neodesk-compat: unknown option '{flag}' (try --help)"));
            return ExitCode::from(2);
        }
        [file] => {
            if let Err(err) = check_file_launch(&policy, Path::new(file)) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::NativeOpen(PathBuf::from(file))
        }
        _ => {
            if let Err(err) = check_compat_launch(
                &policy,
                "org.neodesk.Games",
                "org.neodesk.Games",
                "neodesk-compat",
                "Apps & Games Hub",
            ) {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
            window::OpenMode::Hub
        }
    };

    let app = gtk::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| {
        window::open_mode(app, dirs.clone(), open_mode.clone());
    });
    let empty: [&str; 0] = [];
    let code = app.run_with_args(&empty);
    if code == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use neodesk_core::restrictions::FileRestrictions;

    use super::*;

    #[test]
    fn compat_launch_enforcement_checks_windows_android_roms_and_paths() {
        let allowlist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["neodesk-win-calc".to_owned(), "org.khanacademy.android".to_owned()],
            files: FileRestrictions {
                allow_external_drives: false,
                blocked_paths: vec!["/home/admin".to_owned()],
                ..Default::default()
            },
            ..Default::default()
        }
        .sanitized();

        assert!(check_compat_launch(&allowlist, "neodesk-win-calc", "calc", "calc.exe", "calc").is_ok());
        assert!(check_compat_launch(&allowlist, "neodesk-win-steam", "steam", "steam.exe", "steam").is_err());
        assert!(
            check_compat_launch(
                &allowlist,
                "neodesk-android-org.khanacademy.android",
                "org.khanacademy.android",
                "waydroid",
                "Khan Academy",
            )
            .is_ok()
        );
        assert!(check_compat_launch(&allowlist, "neodesk-android-com.game", "com.game", "waydroid", "Game").is_err());
        assert!(check_file_launch(&allowlist, Path::new("/home/guest/mario.nes")).is_err());
        assert!(check_file_launch(&allowlist, Path::new("/run/media/guest/USB/calc.exe")).is_err());
        assert!(check_file_launch(&allowlist, Path::new("/home/admin/calc.exe")).is_err());

        let blocklist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["retroarch".to_owned(), "steam".to_owned()],
            ..Default::default()
        }
        .sanitized();
        assert!(check_file_launch(&blocklist, Path::new("/home/guest/mario.nes")).is_err());
        assert!(check_compat_launch(&blocklist, "neodesk-win-steam", "steam", "steam.exe", "steam").is_err());
        assert!(check_compat_launch(&blocklist, "neodesk-win-notepad", "notepad", "notepad.exe", "notepad").is_ok());
    }
}
