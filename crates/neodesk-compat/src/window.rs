// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Seamless frosted-glass GTK 4 NeoDesk Native App Runner, Console ROM Launcher,
//! Optional Firmware Setup Guide, and Apps & Games Hub.
//!
//! All internal runtime details are handled automatically in the background so users experience
//! native, effortless installation and launch with zero abstraction-layer jargon.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::pe::{BinaryKind, InstallerFramework};
use neodesk_compat_core::prefix::{GraphicsDriver, WindowsEngine};
use neodesk_compat_core::recipes::SupportTier;
use neodesk_compat_core::rom::{
    self, CONSOLE_SYSTEMS, ConsoleSystemSpec, FirmwareRequirement, FirmwareStatus, RomInspection,
};
use neodesk_core::paths::XdgDirs;
use neodesk_core::responsive::{self, Density, Orientation, WidthTier};
use neodesk_core::theme::render::neodesk_css::APP_CHROME_CLASS;
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching};

use crate::barmenu::{self, BarMenuSession};
use crate::{
    FileInspection, capability_badges, inspect_file, install_windows_app, prepare_portable_app,
    run_installer_and_register_with_progress, spawn_rom_child_with_progress, spawn_windows_child,
    spawn_windows_child_with_progress,
};

const WINDOW_WIDTH: i32 = 720;
const WINDOW_HEIGHT: i32 = 560;

// Authored in the canonical source theme (`rose-gold`) so `neodesk_core::theme::recolour`
// dynamically adapts every colour to whichever NeoDesk theme the user has active.
const CSS: &str = "
window.neodesk-compat-win {
  background: linear-gradient(165deg, rgba(44, 26, 31, 0.94), rgba(18, 11, 13, 0.96));
  color: #f3dfd9;
}
.compat-header {
  padding: 18px 22px 10px 22px;
}
.compat-title {
  font-size: 19px;
  font-weight: 700;
  color: #fff2ee;
}
.compat-subtitle {
  font-size: 12px;
  color: rgba(243, 223, 217, 0.74);
}
.compat-section-heading {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.5px;
  color: rgba(243, 223, 217, 0.68);
  margin-top: 8px;
}
.compat-card {
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 14px;
  padding: 14px 16px;
}
.compat-chip {
  background: rgba(183, 110, 121, 0.24);
  border: 1px solid rgba(224, 191, 184, 0.28);
  border-radius: 999px;
  padding: 3px 10px;
  font-size: 11px;
  color: #f9e6e0;
}
.compat-chip-ok {
  background: rgba(74, 181, 118, 0.22);
  border: 1px solid rgba(118, 224, 158, 0.36);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 11px;
  color: #d9ffe8;
}
.compat-chip-warn {
  background: rgba(217, 150, 67, 0.22);
  border: 1px solid rgba(240, 188, 110, 0.42);
  border-radius: 999px;
  padding: 2px 9px;
  font-size: 11px;
  color: #fff0d1;
}
window.neodesk-compat-win button.compat-primary {
  background: linear-gradient(135deg, #c97d88, #9c5360);
  color: #ffffff;
  border: 1px solid rgba(224, 191, 184, 0.35);
  border-radius: 10px;
  padding: 7px 16px;
  font-weight: 700;
  box-shadow: none;
}
window.neodesk-compat-win button.compat-primary:hover {
  background: linear-gradient(135deg, #d68b96, #ad5e6c);
  color: #ffffff;
}
window.neodesk-compat-win button.compat-danger {
  background: rgba(196, 69, 77, 0.24);
  border: 1px solid rgba(229, 115, 115, 0.45);
  color: #ffd6d6;
  border-radius: 10px;
  padding: 6px 12px;
  box-shadow: none;
}
window.neodesk-compat-win stackswitcher {
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 12px;
  padding: 3px;
}
window.neodesk-compat-win stackswitcher > button {
  background: transparent;
  color: rgba(243, 223, 217, 0.80);
  border: 1px solid transparent;
  border-radius: 9px;
  padding: 6px 14px;
  font-weight: 600;
  box-shadow: none;
}
window.neodesk-compat-win stackswitcher > button:hover {
  background: rgba(224, 191, 184, 0.12);
  color: #fff2ee;
}
window.neodesk-compat-win stackswitcher > button:checked {
  background: rgba(183, 110, 121, 0.42);
  border-color: rgba(224, 191, 184, 0.48);
  color: #fff2ee;
}
window.neodesk-compat-win menubutton.compat-primary > button {
  background: linear-gradient(135deg, #c97d88, #9c5360);
  color: #ffffff;
  border: 1px solid rgba(224, 191, 184, 0.35);
  border-radius: 10px;
  padding: 7px 16px;
  font-weight: 700;
  box-shadow: none;
}
window.neodesk-compat-win.tier-compact .compat-header,
window.neodesk-compat-win.density-compact .compat-header {
  padding: 12px 14px 8px 14px;
}
window.neodesk-compat-win.tier-compact .compat-title,
window.neodesk-compat-win.density-compact .compat-title {
  font-size: 16px;
}
window.neodesk-compat-win.tier-compact .compat-card,
window.neodesk-compat-win.density-compact .compat-card {
  padding: 10px 12px;
  border-radius: 12px;
}
window.neodesk-compat-win.tier-compact .compat-chip,
window.neodesk-compat-win.tier-compact .compat-chip-ok,
window.neodesk-compat-win.tier-compact .compat-chip-warn {
  padding: 2px 8px;
  font-size: 10px;
}
window.neodesk-compat-win.tier-compact button.compat-primary,
window.neodesk-compat-win.density-compact button.compat-primary {
  padding: 6px 14px;
}
window.neodesk-compat-win.tier-compact menubutton.compat-primary > button,
window.neodesk-compat-win.density-compact menubutton.compat-primary > button {
  padding: 6px 12px;
}
";

fn load_theme_css(dirs: &XdgDirs) {
    let combined = format!("{CSS}\n{}", crate::hub::HUB_CSS);
    let theme_name = config::load(&dirs.config_file()).map_or_else(|_| "slate".to_owned(), |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name).or_else(|_| theme_model::builtin("slate")).ok();
    let themed_css = theme.as_ref().and_then(|t| recolour::recolour(&combined, t).ok()).unwrap_or(combined);
    if let Some(display) = gdk::Display::default() {
        if let Some(active) = theme {
            neodesk_services::theming::use_theme(active);
        }
        neodesk_services::theming::install_app_chrome(&display);
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&themed_css);
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
    }
}

fn apply_window_layout_classes(window: &gtk::ApplicationWindow, w: i32, h: i32) -> (WidthTier, Density) {
    let tier = WidthTier::for_width(w);
    let density = Density::for_size(w, h);
    let orientation = Orientation::for_size(w, h);
    for cls in responsive::ALL_LAYOUT_CLASSES {
        window.remove_css_class(cls);
    }
    window.add_css_class(tier.css_class());
    window.add_css_class(density.css_class());
    window.add_css_class(orientation.css_class());
    (tier, density)
}

/// Observe live GTK 4 surface layout changes (works reliably under both floating and tiling
/// Wayland compositors such as `neodesk-comp`) and invoke `on_resize(w, h)` whenever dimensions
/// change.
pub(crate) fn wire_surface_layout<F>(window: &gtk::ApplicationWindow, on_resize: F)
where
    F: Fn(i32, i32) + 'static,
{
    let cb = std::rc::Rc::new(on_resize);
    let last = std::rc::Rc::new(std::cell::Cell::new((0_i32, 0_i32)));

    let cb_realize = std::rc::Rc::clone(&cb);
    let last_realize = std::rc::Rc::clone(&last);
    window.connect_realize(move |win| {
        if let Some(surface) = win.surface() {
            let cb_layout = std::rc::Rc::clone(&cb_realize);
            let last_layout = std::rc::Rc::clone(&last_realize);
            surface.connect_layout(move |surf, w, h| {
                let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                    let g = mon.geometry();
                    (w.min(g.width().max(320)), h.min(g.height().max(300)))
                });
                if eff_w > 0 && eff_h > 0 && last_layout.get() != (eff_w, eff_h) {
                    last_layout.set((eff_w, eff_h));
                    cb_layout(eff_w, eff_h);
                }
            });
        }
    });

    let cb_map = std::rc::Rc::clone(&cb);
    let last_map = std::rc::Rc::clone(&last);
    window.connect_map(move |win| {
        let win_weak = win.downgrade();
        let cb_idle = std::rc::Rc::clone(&cb_map);
        let last_idle = std::rc::Rc::clone(&last_map);
        glib::idle_add_local_once(move || {
            let Some(w_ref) = win_weak.upgrade() else { return };
            let w = w_ref.width();
            let h = w_ref.height();
            if w > 0 && h > 0 && last_idle.get() != (w, h) {
                last_idle.set((w, h));
                cb_idle(w, h);
            }
        });
    });
}

/// Build a left-aligned, word/character-wrapped label safe for narrow portrait tiles.
pub(crate) fn wrap_label(text: &str, css_class: Option<&str>) -> gtk::Label {
    let lbl = gtk::Label::builder()
        .label(text)
        .halign(gtk::Align::Start)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .xalign(0.0)
        .build();
    if let Some(cls) = css_class {
        lbl.add_css_class(cls);
    }
    lbl
}

fn wire_card_window_responsive(window: &gtk::ApplicationWindow, root: &gtk::Box, reflow_rows: Vec<gtk::Box>) {
    let win_weak = window.downgrade();
    let root_ref = root.clone();
    wire_surface_layout(window, move |w, h| {
        let Some(win) = win_weak.upgrade() else { return };
        let (tier, density) = apply_window_layout_classes(&win, w, h);
        let compact = tier == WidthTier::Compact || density == Density::Compact;
        let (my, mx) = if compact { (12, 12) } else { (18, 22) };
        root_ref.set_margin_top(my);
        root_ref.set_margin_bottom(my);
        root_ref.set_margin_start(mx);
        root_ref.set_margin_end(mx);
        let orient = if tier == WidthTier::Compact { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
        for row in &reflow_rows {
            row.set_orientation(orient);
        }
    });
}

/// Entry mode when opening `neodesk-compat`.
#[derive(Debug, Clone)]
pub enum OpenMode {
    /// Open the full frosted-glass NeoDesk Games Hub (replaces external Lutris).
    Hub,
    /// Open NeoDesk Games Hub directly on the VR & Spatial Link hardware/runtime pane (`--vr-hub`).
    VrHub,
    /// Seamless 1-click native Windows / Console ROM execution (runs immediately with Slide-Down Option Menu!).
    NativeOpen(PathBuf),
    /// Open the interactive Installer / Advanced Options card explicitly (`--configure <FILE>`).
    Configure(PathBuf),
    /// Launch an already-installed Windows/Linux game or app with the Slide-Down Option Menu (`--launch <APP_ID> [ARGS...]`).
    LaunchInstalled {
        /// Installed prefix slug.
        app_id: String,
        /// Optional trailing URI/CLI arguments (e.g. `tel:+15551234567`).
        extra_args: Vec<String>,
    },
    /// Launch a specific executable inside an existing installed prefix (`--launch-in <APP_ID> <EXE> [ARGS...]`).
    LaunchInPrefix {
        /// Installed prefix slug (e.g. `"microsoft-office-2019"` or `"microsoft-365"`).
        app_id: String,
        /// Executable inside the prefix (e.g. `EXCEL.EXE`, `POWERPNT.EXE`).
        executable: PathBuf,
        /// Optional command-line arguments / document paths.
        args: Vec<String>,
    },
    /// Install Microsoft Office / Microsoft 365 Click-to-Run natively (`--install-office <PATH>`).
    InstallOffice(PathBuf),
    /// Execute a local `.yml` / `.yaml` / `.json` game installer script (`--install-script <FILE>`).
    RunScript(PathBuf),
    /// Install a built-in 1-click PC Storefront invoked from App Store (`--install-storefront <SLUG>`).
    InstallStorefront(String),
    /// Launch an installed macOS application with GUI error feedback when started from the desktop menu.
    LaunchMacos {
        /// Installed macOS bundle ID or display name.
        bundle_id: String,
        /// Optional document paths or URLs passed via `%U`.
        open_args: Vec<String>,
    },
    /// Present a standalone frosted-glass error dialog directly (e.g. policy denial on desktop launch).
    ShowError {
        /// Dialog title & heading.
        heading: String,
        /// Body explanation.
        message: String,
        /// Whether to include the "Open App Store" button.
        offer_store: bool,
    },
}

/// Dispatch the appropriate native window or Slide-Down Option Menu for `mode`.
pub fn open_mode(app: &gtk::Application, dirs: XdgDirs, mode: OpenMode) {
    load_theme_css(&dirs);
    match mode {
        OpenMode::Hub => crate::hub::open_games_hub_window(app, &dirs),
        OpenMode::VrHub => crate::hub::open_vr_hub_window(app, &dirs),
        OpenMode::Configure(path) => open_configure_window(app, dirs, &path),
        OpenMode::LaunchInstalled { app_id, extra_args } => {
            let pfx = neodesk_compat_core::prefix::prefix_dir(&dirs, &app_id);
            match neodesk_compat_core::prefix::load_manifest(&pfx) {
                Ok(mut manifest) => {
                    manifest.args.extend(extra_args.into_iter().filter(|a| !a.is_empty() && !a.contains('\0')));
                    launch_windows_with_progress(app, dirs, manifest);
                }
                Err(err) => show_error_window(app, "Could Not Start Application", &err.to_string()),
            }
        }
        OpenMode::LaunchInPrefix { app_id, executable, args } => {
            match crate::manifest_for_exe_in_prefix(&dirs, &app_id, &executable, &args) {
                Ok(manifest) => launch_windows_with_progress(app, dirs, manifest),
                Err(err) => show_error_window(app, "Could Not Start Application", &err),
            }
        }
        OpenMode::InstallOffice(path) => install_office_with_progress(app, dirs, path),
        OpenMode::NativeOpen(path) => handle_native_open(app, dirs, &path),
        OpenMode::RunScript(path) => {
            let parent = gtk::ApplicationWindow::builder().application(app).build();
            crate::hub::open_script_file_install(app, &parent, &dirs, &path, None);
            parent.close();
        }
        OpenMode::InstallStorefront(slug) => {
            if let Some(script) = neodesk_compat_core::installer_script::builtin_script_by_slug(&slug) {
                let parent = gtk::ApplicationWindow::builder().application(app).build();
                crate::hub::start_script_install_flow(app, &parent, &dirs, script, None);
                parent.close();
            } else {
                show_error_window(app, "Unknown Storefront", &format!("No built-in installer exists for '{slug}'."));
            }
        }
        OpenMode::LaunchMacos { bundle_id, open_args } => launch_macos_with_error_ui(app, dirs, bundle_id, open_args),
        OpenMode::ShowError { heading, message, offer_store } => {
            show_error_dialog(app, &heading, &message, offer_store);
        }
    }
}

fn macos_error_heading(err: &str) -> &'static str {
    if err.contains("closed unexpectedly") {
        "Application Closed Unexpectedly"
    } else if err.contains("restricted by your administrator") {
        "Application Restricted"
    } else {
        "Could Not Open Application"
    }
}

fn launch_macos_with_error_ui(app: &gtk::Application, dirs: XdgDirs, bundle_id: String, open_args: Vec<String>) {
    let app_clone = app.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::spawn(move || {
        let res = crate::macos::launch_macos_app(&dirs, &bundle_id, &open_args);
        let _ = tx.send(res);
    });
    let hold = std::cell::RefCell::new(Some(app.hold()));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || match rx.try_recv() {
        Ok(Err(err)) => {
            show_error_dialog(&app_clone, macos_error_heading(&err), &err, false);
            hold.borrow_mut().take();
            glib::ControlFlow::Break
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Ok(Ok(())) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            hold.borrow_mut().take();
            glib::ControlFlow::Break
        }
    });
}

/// Backwards-compatible helper preserved for external callers.
pub fn open_window(app: &gtk::Application, dirs: XdgDirs, target_file: Option<PathBuf>) {
    match target_file {
        Some(path) => open_mode(app, dirs, OpenMode::NativeOpen(path)),
        None => open_mode(app, dirs, OpenMode::Hub),
    }
}

fn install_macos_with_progress(app: &gtk::Application, dirs: XdgDirs, path: &Path, is_dmg: bool) {
    let app_clone = app.clone();
    let pkg_path = path.to_path_buf();
    let pkg_label = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Application").to_owned();
    let prep: std::rc::Rc<std::cell::RefCell<Option<(gtk::ApplicationWindow, gtk::Label)>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let (tx, rx) = std::sync::mpsc::channel::<LaunchEvent<()>>();
    let tx_bg = tx.clone();
    std::thread::spawn(move || {
        let policy = neodesk_core::restrictions::AccountRestrictions::load_current_user();
        let on_status = |msg: &str| {
            let _ = tx_bg.send(LaunchEvent::Progress(msg.to_owned()));
        };
        let res = match crate::macos::install_macos_packages_only(&dirs, &pkg_path, &policy, &on_status) {
            Ok(installed) => {
                let _ = tx_bg.send(LaunchEvent::Progress(String::new()));
                if installed.len() > 1 {
                    let names: Vec<&str> = installed.iter().map(|a| a.app_name.as_str()).collect();
                    let _ = std::process::Command::new("/usr/bin/notify-send")
                        .args([
                            "-a",
                            "NeoDesk",
                            &format!("Installed {} Applications", installed.len()),
                            &format!("{} are ready in All Applications.", names.join(", ")),
                        ])
                        .status();
                }
                if let Some(first) = installed.first() {
                    crate::macos::launch_macos_app(&dirs, &first.bundle_id, &[])
                } else {
                    Ok(())
                }
            }
            Err(err) if is_dmg && err.contains("No macOS application was found") => {
                // Pure data disk image (not an app installer): open cleanly in File Explorer.
                let _ = std::process::Command::new("/usr/bin/neodesk-explorer").arg(&pkg_path).spawn();
                Ok(())
            }
            Err(err) => Err(err),
        };
        let _ = tx_bg.send(LaunchEvent::Done(res));
    });
    let hold = std::cell::RefCell::new(Some(app.hold()));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) if msg.is_empty() => {
                    dismiss_preparing_window(&app_clone, &prep);
                }
                LaunchEvent::Progress(msg) => {
                    let mut slot = prep.borrow_mut();
                    if let Some((_, ref lbl)) = *slot {
                        lbl.set_label(&msg);
                    } else {
                        let (win, lbl) = build_preparing_window(&app_clone, &format!("Installing {pkg_label}"), &msg);
                        win.present();
                        *slot = Some((win, lbl));
                    }
                }
                LaunchEvent::Done(Ok(())) => {
                    dismiss_preparing_window(&app_clone, &prep);
                    hold.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                LaunchEvent::Done(Err(err)) => {
                    dismiss_preparing_window(&app_clone, &prep);
                    show_error_dialog(&app_clone, macos_error_heading(&err), &err, false);
                    hold.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

fn handle_native_open(app: &gtk::Application, dirs: XdgDirs, path: &Path) {
    // 0a. Native macOS application packages (.dmg, .pkg, .app, or .zip containing a .app bundle, #185).
    let macos_kind = neodesk_compat_core::macos::MacPackageKind::from_path(path);
    let is_macos_pkg = matches!(
        macos_kind,
        Some(
            neodesk_compat_core::macos::MacPackageKind::AppBundle
                | neodesk_compat_core::macos::MacPackageKind::Dmg
                | neodesk_compat_core::macos::MacPackageKind::Pkg
        )
    ) || (macos_kind == Some(neodesk_compat_core::macos::MacPackageKind::Zip)
        && crate::macos::zip_contains_macos_app(path));
    if is_macos_pkg {
        let is_dmg = macos_kind == Some(neodesk_compat_core::macos::MacPackageKind::Dmg);
        install_macos_with_progress(app, dirs, path, is_dmg);
        return;
    }

    // 0. Microsoft Office / Microsoft 365 Click-to-Run (.img/.iso, Office/Data, OfficeSetup.exe)
    if neodesk_compat_core::office_c2r::detect_office_c2r_source(path).is_some() {
        install_office_with_progress(app, dirs, path.to_path_buf());
        return;
    }

    // 0b. Executable already inside an installed prefix -> launch inside its enclosing prefix!
    if let Some(manifest) = crate::resolve_enclosing_prefix_manifest(&dirs, path, &[]) {
        launch_windows_with_progress(app, dirs, manifest);
        return;
    }

    let info = match inspect_file(path) {
        Ok(i) => i,
        Err(err) => {
            show_error_window(app, "Unsupported File", &err);
            return;
        }
    };

    // 1. Native Console ROM -> immediate 1-click launch with Slide-Down Option Menu (or friendly firmware prompt)
    if let Some(rom_info) = info.rom {
        if rom::firmware_status(&dirs, rom_info.system) == FirmwareStatus::RequiredMissing {
            open_firmware_needed_window(app, dirs, rom_info);
            return;
        }
        launch_rom_with_drawer(app, &dirs, &rom_info);
        return;
    }

    // 1b. Native Mobile/Android package (.apk/.xapk/.apkm/.apks) -> invisible 1-click install & launch!
    if let Some(android_info) = info.android {
        install_android_with_progress(app, dirs, android_info);
        return;
    }

    // 2. Honest advisory if a kernel-blocked anti-cheat is detected (e.g. Riot Vanguard)
    if let Some(ref ac) = info.anti_cheat
        && !ac.supported
    {
        open_anticheat_warning_window(app, dirs, info);
        return;
    }

    // 3. Windows Installer (.exe setup wizard / .msi) -> direct native installer flow + automatic app registration!
    if matches!(info.binary_kind, Some(BinaryKind::Installer(_))) {
        open_live_installer_window(app, dirs, &info);
        return;
    }

    // 4. Windows Portable App, .lnk, or .bat/.cmd -> 1-click native launch in-place + Slide-Down Option Menu!
    match prepare_portable_app(&dirs, &info) {
        Ok(manifest) => launch_windows_with_progress(app, dirs, manifest),
        Err(err) => show_error_window(app, &format!("Could Not Start {}", info.suggested_name), &err),
    }
}

fn install_office_with_progress(app: &gtk::Application, dirs: XdgDirs, source_path: PathBuf) {
    let suite_label = neodesk_compat_core::office_c2r::detect_office_c2r_source(&source_path)
        .map_or("Microsoft Office", |s| s.suite_display_name())
        .to_owned();
    let heading = format!("Installing {suite_label}");
    let (window, status_label) = build_preparing_window(app, &heading, "Preparing installation…");
    window.present();

    let (tx, rx) = std::sync::mpsc::channel::<LaunchEvent<neodesk_compat_core::prefix::AppManifest>>();
    let dirs_bg = dirs.clone();
    std::thread::spawn(move || {
        let res = crate::office_c2r::install_office_c2r_with_progress(&dirs_bg, &source_path, &mut |msg| {
            let _ = tx.send(LaunchEvent::Progress(msg.to_owned()));
        });
        let _ = tx.send(LaunchEvent::Done(res));
    });

    let app_clone = app.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => status_label.set_label(&msg),
                LaunchEvent::Done(Ok(manifest)) => {
                    window.close();
                    launch_windows_with_progress(&app_clone, dirs.clone(), manifest);
                    return glib::ControlFlow::Break;
                }
                LaunchEvent::Done(Err(err)) => {
                    window.close();
                    show_error_window(&app_clone, &format!("Could Not Install {suite_label}"), &err);
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

fn install_android_with_progress(
    app: &gtk::Application,
    dirs: XdgDirs,
    pkg: neodesk_compat_core::android::AndroidPackageInfo,
) {
    let heading = format!("Installing {}", pkg.app_name);
    let (window, status_label) = build_preparing_window(app, &heading, "Preparing native application…");
    window.present();

    let (tx, rx) = std::sync::mpsc::channel::<LaunchEvent<String>>();
    let source = pkg.path.clone();
    std::thread::spawn(move || {
        let res = crate::android::install_android_package(&dirs, &source, &|msg| {
            let _ = tx.send(LaunchEvent::Progress(msg.to_owned()));
        })
        .map(|info| info.app_name);
        let _ = tx.send(LaunchEvent::Done(res));
    });

    let app_clone = app.clone();
    let app_name = pkg.app_name;
    glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => status_label.set_label(&msg),
                LaunchEvent::Done(Ok(_)) => {
                    window.close();
                    return glib::ControlFlow::Break;
                }
                LaunchEvent::Done(Err(err)) => {
                    window.close();
                    show_error_window(&app_clone, &format!("Could Not Install {app_name}"), &err);
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

enum LaunchEvent<T> {
    Progress(String),
    Done(Result<T, String>),
}

fn build_preparing_window(
    app: &gtk::Application,
    heading: &str,
    subtitle: &str,
) -> (gtk::ApplicationWindow, gtk::Label) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(heading)
        .default_width(400)
        .default_height(132)
        .resizable(false)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(heading, Some("compat-title")));
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["compat-card"]).build();
    let spinner = gtk::Spinner::builder().spinning(true).valign(gtk::Align::Center).build();
    let status = wrap_label(subtitle, Some("compat-subtitle"));
    status.set_hexpand(true);
    card.append(&spinner);
    card.append(&status);
    root.append(&card);
    wire_card_window_responsive(&window, &root, Vec::new());
    window.set_child(Some(&root));
    (window, status)
}

fn dismiss_preparing_window(
    app: &gtk::Application,
    slot: &std::cell::RefCell<Option<(gtk::ApplicationWindow, gtk::Label)>>,
) {
    if let Some((window, _)) = slot.borrow_mut().take() {
        app.remove_window(&window);
        window.destroy();
    }
}

fn launch_windows_with_progress(
    app: &gtk::Application,
    dirs: XdgDirs,
    manifest: neodesk_compat_core::prefix::AppManifest,
) {
    let title = format!("Starting {}", manifest.name);
    let prep: std::rc::Rc<std::cell::RefCell<Option<(gtk::ApplicationWindow, gtk::Label)>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let hold_guard = std::rc::Rc::new(std::cell::RefCell::new(Some(app.hold())));
    let (tx, rx) = std::sync::mpsc::channel();
    let dirs_bg = dirs.clone();
    let manifest_bg = manifest.clone();
    std::thread::spawn(move || {
        let mut on_progress = |msg: &str| {
            let _ = tx.send(LaunchEvent::Progress(msg.to_owned()));
        };
        let res = spawn_windows_child_with_progress(&dirs_bg, &manifest_bg, &mut on_progress);
        let _ = tx.send(LaunchEvent::Done(res));
    });

    let app_ref = app.clone();
    let ticks = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => {
                    let mut slot = prep.borrow_mut();
                    let (win, lbl) = slot.get_or_insert_with(|| build_preparing_window(&app_ref, &title, &msg));
                    lbl.set_label(&msg);
                    win.present();
                }
                LaunchEvent::Done(Ok(child)) => {
                    dismiss_preparing_window(&app_ref, &prep);
                    barmenu::attach_to_bar_menu(
                        &app_ref,
                        &dirs,
                        BarMenuSession::Windows { manifest: manifest.clone(), child },
                    );
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
                LaunchEvent::Done(Err(err)) => {
                    dismiss_preparing_window(&app_ref, &prep);
                    show_error_window(&app_ref, &format!("Could Not Start {}", manifest.name), &err);
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
            }
        }
        if finished {
            return glib::ControlFlow::Break;
        }
        let n = ticks.get().saturating_add(1);
        ticks.set(n);
        if n >= 3 && prep.borrow().is_none() {
            let (win, lbl) = build_preparing_window(&app_ref, &title, "Preparing application environment…");
            win.present();
            prep.borrow_mut().replace((win, lbl));
        }
        glib::ControlFlow::Continue
    });
}

fn launch_rom_with_drawer(app: &gtk::Application, dirs: &XdgDirs, rom_info: &RomInspection) {
    let settings = rom::load_rom_settings(dirs, rom_info);
    let _ = rom::save_rom_settings(dirs, &settings);
    let spec = rom::system_spec(rom_info.system);
    let title = format!("Starting {}", rom_info.display_name);
    let default_subtitle = format!("Preparing {} support…", spec.name);
    let prep: std::rc::Rc<std::cell::RefCell<Option<(gtk::ApplicationWindow, gtk::Label)>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let hold_guard = std::rc::Rc::new(std::cell::RefCell::new(Some(app.hold())));
    let (tx, rx) = std::sync::mpsc::channel();
    let dirs_bg = dirs.clone();
    let settings_bg = settings.clone();
    std::thread::spawn(move || {
        let mut on_progress = |msg: &str| {
            let _ = tx.send(LaunchEvent::Progress(msg.to_owned()));
        };
        let res = spawn_rom_child_with_progress(&dirs_bg, &settings_bg, &mut on_progress);
        let _ = tx.send(LaunchEvent::Done(res));
    });

    let app_ref = app.clone();
    let dirs_done = dirs.clone();
    let rom_name = rom_info.display_name.clone();
    let ticks = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => {
                    let mut slot = prep.borrow_mut();
                    let (win, lbl) = slot.get_or_insert_with(|| build_preparing_window(&app_ref, &title, &msg));
                    lbl.set_label(&msg);
                    win.present();
                }
                LaunchEvent::Done(Ok((child, plan))) => {
                    dismiss_preparing_window(&app_ref, &prep);
                    barmenu::attach_to_bar_menu(
                        &app_ref,
                        &dirs_done,
                        BarMenuSession::Rom { settings: settings.clone(), plan, child },
                    );
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
                LaunchEvent::Done(Err(err)) => {
                    dismiss_preparing_window(&app_ref, &prep);
                    show_error_window(&app_ref, &format!("Could Not Start {rom_name}"), &err);
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
            }
        }
        if finished {
            return glib::ControlFlow::Break;
        }
        let n = ticks.get().saturating_add(1);
        ticks.set(n);
        if n >= 3 && prep.borrow().is_none() {
            let (win, lbl) = build_preparing_window(&app_ref, &title, &default_subtitle);
            win.present();
            prep.borrow_mut().replace((win, lbl));
        }
        glib::ControlFlow::Continue
    });
}

fn show_error_window(app: &gtk::Application, heading: &str, message: &str) {
    show_error_dialog(app, heading, message, true);
}

fn show_error_dialog(app: &gtk::Application, heading: &str, message: &str, offer_store: bool) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(heading)
        .default_width(460)
        .resizable(false)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(heading, Some("compat-title")));
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    card.append(&wrap_label(message, None));
    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    if offer_store {
        let store_btn = gtk::Button::with_label("Open App Store");
        store_btn.connect_clicked(|_| {
            let argv = vec!["neodesk".to_owned(), "store".to_owned()];
            let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
        });
        actions.append(&store_btn);
    }
    let close_btn = gtk::Button::builder().label("Close").css_classes(["compat-primary"]).build();
    let win_close = window.clone();
    close_btn.connect_clicked(move |_| win_close.close());
    actions.append(&close_btn);
    card.append(&actions);
    root.append(&card);
    wire_card_window_responsive(&window, &root, Vec::new());
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .child(&root)
        .build();
    window.set_child(Some(&scroll));
    window.present();
}

fn open_firmware_needed_window(app: &gtk::Application, dirs: XdgDirs, rom_info: RomInspection) {
    let spec = rom::system_spec(rom_info.system);
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(format!("{} Firmware Setup", spec.name))
        .default_width(500)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(&format!("{} Needs System Firmware", spec.name), Some("compat-title")));
    root.append(&wrap_label(&format!("Ready to launch: {}", rom_info.display_name), Some("compat-subtitle")));

    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    card.append(&wrap_label(spec.firmware_guide, None));
    let expected: String =
        spec.firmware_files.iter().map(|f| format!("• {} — {}", f.filename, f.label)).collect::<Vec<_>>().join("\n");
    if !expected.is_empty() {
        card.append(&wrap_label(&expected, Some("compat-subtitle")));
    }

    let status_lbl = wrap_label("", Some("compat-subtitle"));
    card.append(&status_lbl);

    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    let win_cancel = window.clone();
    cancel_btn.connect_clicked(move |_| win_cancel.close());

    let import_btn = gtk::Button::builder().label("Import Firmware File…").css_classes(["compat-primary"]).build();
    let app_ref = app.clone();
    let win_ref = window.clone();
    let dirs_ref = dirs.clone();
    let rom_ref = rom_info.clone();
    let st_ref = status_lbl.clone();
    import_btn.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::builder().title(format!("Select {} Firmware File", spec.name)).build();
        let app_c = app_ref.clone();
        let win_c = win_ref.clone();
        let dirs_c = dirs_ref.clone();
        let rom_c = rom_ref.clone();
        let st_c = st_ref.clone();
        dialog.open(Some(&win_ref), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match rom::import_firmware_file(&dirs_c, rom_c.system, &path) {
                    Ok(_) => {
                        if rom::firmware_status(&dirs_c, rom_c.system) == FirmwareStatus::Ready {
                            win_c.close();
                            launch_rom_with_drawer(&app_c, &dirs_c, &rom_c);
                        } else {
                            st_c.set_label("Imported file — import any remaining listed file to launch.");
                        }
                    }
                    Err(err) => st_c.set_label(&err),
                }
            }
        });
    });

    let anyway_btn = gtk::Button::with_label("Try Launch Anyway");
    let app_any = app.clone();
    let win_any = window.clone();
    anyway_btn.connect_clicked(move |_| {
        win_any.close();
        launch_rom_with_drawer(&app_any, &dirs, &rom_info);
    });

    actions.append(&cancel_btn);
    actions.append(&anyway_btn);
    actions.append(&import_btn);
    card.append(&actions);
    root.append(&card);
    wire_card_window_responsive(&window, &root, vec![actions]);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .child(&root)
        .build();
    window.set_child(Some(&scroll));
    window.present();
}

fn open_anticheat_warning_window(app: &gtk::Application, dirs: XdgDirs, info: FileInspection) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&info.suggested_name)
        .default_width(480)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(&format!("Compatibility Note for {}", info.suggested_name), Some("compat-title")));
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    let summary = info.anti_cheat.as_ref().map_or("Anti-cheat compatibility notice.", |a| a.summary.as_str());
    card.append(&wrap_label(summary, None));
    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    let win_cancel = window.clone();
    cancel_btn.connect_clicked(move |_| win_cancel.close());

    let run_btn = gtk::Button::builder().label("Continue Anyway").css_classes(["compat-primary"]).build();
    let app_ref = app.clone();
    let win_ref = window.clone();
    run_btn.connect_clicked(move |_| {
        win_ref.close();
        if matches!(info.binary_kind, Some(BinaryKind::Installer(_))) {
            open_live_installer_window(&app_ref, dirs.clone(), &info);
        } else if let Ok(m) = prepare_portable_app(&dirs, &info)
            && let Ok(child) = spawn_windows_child(&dirs, &m)
        {
            barmenu::attach_to_bar_menu(&app_ref, &dirs, BarMenuSession::Windows { manifest: m, child });
        }
    });
    actions.append(&cancel_btn);
    actions.append(&run_btn);
    card.append(&actions);
    root.append(&card);
    wire_card_window_responsive(&window, &root, Vec::new());
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .child(&root)
        .build();
    window.set_child(Some(&scroll));
    window.present();
}

/// Seamless native installer runner: launches the Windows setup wizard directly (zero config walls),
/// watches for completion on a worker thread, then registers newly installed apps & icons automatically!
#[allow(clippy::too_many_lines)] // builds live installer progress window + background completion handler
fn open_live_installer_window(app: &gtk::Application, dirs: XdgDirs, info: &FileInspection) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&info.suggested_name)
        .default_width(460)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();

    let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
    let icon_widget =
        info.icon.as_ref().and_then(|ic| gdk::Texture::from_bytes(&glib::Bytes::from(&ic.bytes)).ok()).map_or_else(
            || {
                gtk::Image::builder()
                    .icon_name("application-x-executable")
                    .pixel_size(44)
                    .valign(gtk::Align::Start)
                    .build()
            },
            |tex| gtk::Image::builder().paintable(&tex).pixel_size(44).valign(gtk::Align::Start).build(),
        );
    top.append(&icon_widget);

    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
    let title_lbl = wrap_label(&format!("Installing {}", info.suggested_name), Some("compat-title"));
    let subtitle_text = info.version.company_name.as_deref().map_or_else(
        || "Running setup automatically — follow the installer window.".to_owned(),
        |c| format!("{c}  •  Running setup automatically"),
    );
    let status_lbl = wrap_label(&subtitle_text, Some("compat-subtitle"));
    title_col.append(&title_lbl);
    title_col.append(&status_lbl);
    top.append(&title_col);
    root.append(&top);

    let spinner = gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).build();
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    card.append(&spinner);
    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();

    let options_btn = gtk::Button::with_label("Manual Options");
    let app_opt = app.clone();
    let win_opt = window.clone();
    let dirs_opt = dirs.clone();
    let path_opt = info.source_path.clone();
    options_btn.connect_clicked(move |_| {
        win_opt.close();
        open_configure_window(&app_opt, dirs_opt.clone(), &path_opt);
    });
    actions.append(&options_btn);
    card.append(&actions);
    root.append(&card);
    wire_card_window_responsive(&window, &root, Vec::new());
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .child(&root)
        .build();
    window.set_child(Some(&scroll));
    window.present();

    let hold_guard = std::rc::Rc::new(std::cell::RefCell::new(Some(app.hold())));
    let engine = info.runtime_plan.as_ref().map_or(WindowsEngine::Wine11, |p| p.engine);
    let driver = info.runtime_plan.as_ref().map_or(GraphicsDriver::Wayland, |p| p.driver);
    let (tx, rx) = std::sync::mpsc::channel();
    let dirs_bg = dirs.clone();
    let info_bg = info.clone();
    let name_bg = info.suggested_name.clone();
    std::thread::spawn(move || {
        let mut on_progress = |msg: &str| {
            let _ = tx.send(LaunchEvent::Progress(msg.to_owned()));
        };
        let res =
            run_installer_and_register_with_progress(&dirs_bg, &info_bg, &name_bg, engine, driver, &mut on_progress);
        let _ = tx.send(LaunchEvent::Done(res));
    });

    let app_done = app.clone();
    let win_done = window.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => {
                    status_lbl.set_label(&msg);
                    // Once the Windows setup wizard itself starts, hide this companion window so
                    // the native installer owns the workspace cleanly without tiling clutter.
                    if msg.starts_with("Running setup") {
                        win_done.set_visible(false);
                    }
                }
                LaunchEvent::Done(Ok(manifest)) => {
                    spinner.set_spinning(false);
                    spinner.set_visible(false);
                    options_btn.set_visible(false);
                    title_lbl.set_label(&format!("{} Installed", manifest.name));
                    status_lbl.set_label("Ready in All Applications — click Launch to start now.");

                    let close_btn = gtk::Button::with_label("Done");
                    let wc = win_done.clone();
                    close_btn.connect_clicked(move |_| wc.close());

                    let launch_btn = gtk::Button::builder().label("Launch Now").css_classes(["compat-primary"]).build();
                    let app_l = app_done.clone();
                    let win_l = win_done.clone();
                    let dirs_l = dirs.clone();
                    launch_btn.connect_clicked(move |_| {
                        win_l.close();
                        launch_windows_with_progress(&app_l, dirs_l.clone(), manifest.clone());
                    });
                    actions.append(&close_btn);
                    actions.append(&launch_btn);
                    win_done.present();
                    hold_guard.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                LaunchEvent::Done(Err(err)) => {
                    spinner.set_spinning(false);
                    spinner.set_visible(false);
                    title_lbl.set_label("Setup Incomplete");
                    status_lbl.set_label(&err);
                    let close_btn = gtk::Button::builder().label("Close").css_classes(["compat-primary"]).build();
                    let wc = win_done.clone();
                    close_btn.connect_clicked(move |_| wc.close());
                    actions.append(&close_btn);
                    win_done.present();
                    hold_guard.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

fn open_configure_window(app: &gtk::Application, dirs: XdgDirs, path: &Path) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("NeoDesk App Installer")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    root.append(&build_header("Install or Configure Application"));

    let (body_box, reflow_rows) = match inspect_file(path) {
        Ok(info) => build_installer_view(app, &window, dirs, info),
        Err(err) => {
            let err_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(10)
                .margin_start(22)
                .margin_end(22)
                .margin_bottom(22)
                .css_classes(["compat-card"])
                .build();
            err_box.append(&wrap_label(&err, None));
            (err_box, Vec::new())
        }
    };
    root.append(&body_box);

    let win_weak = window.downgrade();
    wire_surface_layout(&window, move |w, h| {
        let Some(win) = win_weak.upgrade() else { return };
        let (tier, density) = apply_window_layout_classes(&win, w, h);
        let compact = tier == WidthTier::Compact || density == Density::Compact;
        let mx = if compact { 12 } else { 22 };
        body_box.set_margin_start(mx);
        body_box.set_margin_end(mx);
        body_box.set_margin_bottom(mx);
        let (orient, spacing) = if tier == WidthTier::Compact {
            (gtk::Orientation::Vertical, 4)
        } else {
            (gtk::Orientation::Horizontal, 10)
        };
        for row in &reflow_rows {
            row.set_orientation(orient);
            row.set_spacing(spacing);
        }
    });

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .vexpand(true)
        .child(&root)
        .build();
    window.set_child(Some(&scroll));
    window.present();
}

fn build_header(title: &str) -> gtk::Box {
    let header =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-header"]).build();
    header.append(&wrap_label(title, Some("compat-title")));
    header.append(&wrap_label(
        "One-click native apps, all console ROMs, slide-down controls, and automatic Game Mode",
        Some("compat-subtitle"),
    ));
    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .min_children_per_line(1)
        .build();
    for badge in capability_badges(GameModeCapabilities::detect()) {
        chips.insert(&gtk::Label::builder().label(badge).css_classes(["compat-chip"]).build(), -1);
    }
    header.append(&chips);
    header
}

fn build_recipe_card(recipe: &neodesk_compat_core::recipes::AppRecipe) -> gtk::Box {
    let tier_label = match recipe.tier {
        SupportTier::Native => "Native Edition Available",
        SupportTier::Verified => "Optimized Profile Ready",
        SupportTier::Supported => "Automatic Profile Ready",
    };
    let recipe_box =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["compat-card"]).build();
    let mut headline = format!("{}  •  {tier_label}", recipe.display_name);
    if recipe.realtime_audio {
        headline.push_str("  •  Sub-5 ms Studio Audio");
    }
    recipe_box.append(&wrap_label(&headline, None));
    recipe_box.append(&wrap_label(recipe.notes, Some("compat-subtitle")));
    if let Some(alt) = recipe.native_alternative {
        recipe_box.append(&wrap_label(&format!("Also available natively: {alt}"), Some("compat-subtitle")));
    }
    recipe_box
}

#[allow(clippy::too_many_lines)] // builds cohesive manual configure card
fn build_installer_view(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    dirs: XdgDirs,
    info: FileInspection,
) -> (gtk::Box, Vec<gtk::Box>) {
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(22)
        .margin_end(22)
        .margin_bottom(22)
        .build();

    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["compat-card"]).build();

    let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
    let icon_widget =
        info.icon.as_ref().and_then(|ic| gdk::Texture::from_bytes(&glib::Bytes::from(&ic.bytes)).ok()).map_or_else(
            || {
                gtk::Image::builder()
                    .icon_name("application-x-executable")
                    .pixel_size(48)
                    .valign(gtk::Align::Start)
                    .build()
            },
            |tex| gtk::Image::builder().paintable(&tex).pixel_size(48).valign(gtk::Align::Start).build(),
        );
    top_row.append(&icon_widget);

    let meta_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    let name_entry = gtk::Entry::builder()
        .text(&info.suggested_name)
        .placeholder_text("Application name")
        .width_chars(8)
        .hexpand(true)
        .build();
    let kind_label = match info.binary_kind {
        Some(BinaryKind::Installer(InstallerFramework::Msi)) => "MSI Installer",
        Some(BinaryKind::Installer(InstallerFramework::Msix)) => "Windows App Package",
        Some(BinaryKind::Installer(_)) => "Setup Installer",
        Some(BinaryKind::PortableApp) => "Portable App",
        Some(BinaryKind::DynamicLibrary) => "Library",
        None => "Desktop Application",
    };
    let publisher = info.version.company_name.as_deref().map_or_else(String::new, |c| format!("  •  {c}"));
    let version = info.version.file_version.as_deref().map_or_else(String::new, |v| format!(" v{v}"));
    let detail_text = format!(
        "{kind_label}: {}{version}{publisher}",
        info.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("Application"),
    );
    meta_col.append(&name_entry);
    meta_col.append(&wrap_label(&detail_text, Some("compat-subtitle")));
    top_row.append(&meta_col);
    card.append(&top_row);

    if let Some(recipe) = info.recipe {
        card.append(&build_recipe_card(recipe));
    }

    let engine_dd = gtk::DropDown::from_strings(&["Standard Desktop", "High-Performance Gaming"]);
    if info.runtime_plan.as_ref().is_some_and(|p| p.engine == WindowsEngine::GeProton) {
        engine_dd.set_selected(1);
    }
    let drv_dd = gtk::DropDown::from_strings(&["Direct Render (Recommended)", "Legacy Display Mode"]);
    if info.runtime_plan.as_ref().is_some_and(|p| p.driver == GraphicsDriver::X11) {
        drv_dd.set_selected(1);
    }

    let advanced_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_top(6).build();
    let engine_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let engine_lbl = gtk::Label::builder().label("Performance Mode").halign(gtk::Align::Start).hexpand(true).build();
    neodesk_core::a11y::label_dropdown_with(&engine_dd, &engine_lbl, None);
    engine_row.append(&engine_lbl);
    engine_row.append(&engine_dd);
    advanced_box.append(&engine_row);

    let drv_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let drv_lbl = gtk::Label::builder().label("Display Pipeline").halign(gtk::Align::Start).hexpand(true).build();
    neodesk_core::a11y::label_dropdown_with(&drv_dd, &drv_lbl, None);
    drv_row.append(&drv_lbl);
    drv_row.append(&drv_dd);
    advanced_box.append(&drv_row);

    card.append(&gtk::Expander::builder().label("Advanced Options").expanded(false).child(&advanced_box).build());

    let status_lbl = wrap_label("", Some("compat-subtitle"));
    card.append(&status_lbl);

    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    let win_cancel = window.clone();
    cancel_btn.connect_clicked(move |_| win_cancel.close());

    let install_btn = gtk::Button::builder().label("Install & Launch").css_classes(["compat-primary"]).build();
    let app_ref = app.clone();
    let win_ref = window.clone();
    install_btn.connect_clicked(move |btn| {
        let engine = if engine_dd.selected() == 1 { WindowsEngine::GeProton } else { WindowsEngine::Wine11 };
        let driver = if drv_dd.selected() == 1 { GraphicsDriver::X11 } else { GraphicsDriver::Wayland };
        match install_windows_app(&dirs, &info, &name_entry.text(), engine, driver) {
            Ok(manifest) => {
                status_lbl.set_label(&format!("Installed '{}' — starting now.", manifest.name));
                btn.set_sensitive(false);
                if let Ok(child) = spawn_windows_child(&dirs, &manifest) {
                    win_ref.close();
                    barmenu::attach_to_bar_menu(&app_ref, &dirs, BarMenuSession::Windows { manifest, child });
                }
            }
            Err(err) => status_lbl.set_label(&format!("Install error: {err}")),
        }
    });

    actions.append(&cancel_btn);
    actions.append(&install_btn);
    card.append(&actions);
    container.append(&card);
    (container, vec![engine_row, drv_row])
}

pub(crate) fn build_systems_firmware_tab(
    window: &gtk::ApplicationWindow,
    dirs: &XdgDirs,
    register_reflow: &impl Fn(&gtk::Box),
) -> gtk::ScrolledWindow {
    let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let ready_no_fw = CONSOLE_SYSTEMS.iter().filter(|s| s.firmware_requirement == FirmwareRequirement::None).count();

    let summary_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    summary_card.append(&wrap_label(
        &format!(
            "{} Console Systems Supported Natively ({ready_no_fw} Work Immediately Out of the Box)",
            CONSOLE_SYSTEMS.len()
        ),
        None,
    ));
    summary_card.append(&wrap_label(
        "Double-click any ROM in File Explorer to play natively with NeoDesk's slide-down options menu. Below are the optional systems that accept or require your own console firmware, with clear setup instructions.",
        Some("compat-subtitle"),
    ));
    let open_vault_btn = gtk::Button::builder().label("Open Firmware Folder").halign(gtk::Align::Start).build();
    let dirs_vault = dirs.clone();
    open_vault_btn.connect_clicked(move |_| {
        let vault = rom::firmware_vault_dir(&dirs_vault);
        let _ = std::fs::create_dir_all(&vault);
        let argv = vec!["xdg-open".to_owned(), vault.to_string_lossy().into_owned()];
        let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
    });
    summary_card.append(&open_vault_btn);
    box_.append(&summary_card);

    box_.append(&wrap_label("OPTIONAL & REQUIRED CONSOLE FIRMWARE SETUP", Some("compat-section-heading")));

    for spec in rom::firmware_capable_systems() {
        box_.append(&build_firmware_system_card(window, dirs, spec, register_reflow));
    }

    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&box_)
        .vexpand(true)
        .build()
}

fn build_firmware_guide_box(spec: &'static ConsoleSystemSpec) -> gtk::Box {
    let guide_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).margin_top(4).build();
    guide_box.append(&wrap_label(spec.firmware_guide, Some("compat-subtitle")));
    for fw in spec.firmware_files {
        guide_box.append(&wrap_label(&format!("• {} — {}", fw.filename, fw.label), Some("compat-subtitle")));
    }
    guide_box
}

fn build_firmware_system_card(
    window: &gtk::ApplicationWindow,
    dirs: &XdgDirs,
    spec: &'static ConsoleSystemSpec,
    register_reflow: &impl Fn(&gtk::Box),
) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    register_reflow(&top);

    let left = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).hexpand(true).build();
    left.append(&gtk::Image::builder().icon_name(spec.icon_name).pixel_size(28).valign(gtk::Align::Start).build());

    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    title_col.append(&wrap_label(spec.name, None));
    let status = rom::firmware_status(dirs, spec.system);
    let (badge_text, badge_class) = match status {
        FirmwareStatus::Ready | FirmwareStatus::NotNeeded => ("Firmware Ready", "compat-chip-ok"),
        FirmwareStatus::OptionalMissing => ("Optional — Built-in Open Firmware Active", "compat-chip"),
        FirmwareStatus::RequiredMissing => ("Optional Setup — Firmware Required to Boot", "compat-chip-warn"),
    };
    let badge = wrap_label(badge_text, Some(badge_class));
    title_col.append(&badge);
    left.append(&title_col);
    top.append(&left);

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();

    if matches!(spec.system, rom::ConsoleSystem::Switch | rom::ConsoleSystem::PlayStation2) {
        let folder_btn = gtk::Button::builder().label("Import Folder…").build();
        let win_f = window.clone();
        let dirs_f = dirs.clone();
        let badge_f = badge.clone();
        folder_btn.connect_clicked(move |_| {
            let dialog = gtk::FileDialog::builder().title(format!("Import {} Firmware Folder", spec.name)).build();
            let d = dirs_f.clone();
            let b = badge_f.clone();
            dialog.select_folder(Some(&win_f), gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res
                    && let Some(path) = folder.path()
                {
                    match rom::import_firmware_path(&d, spec.system, &path) {
                        Ok(n) => {
                            if rom::firmware_status(&d, spec.system) == FirmwareStatus::Ready {
                                b.set_label(&format!("Firmware Ready ({n} files)"));
                                b.set_css_classes(&["compat-chip-ok"]);
                            } else {
                                b.set_label(&format!("Imported {n} file(s) — Add Remaining Key/BIOS File"));
                            }
                        }
                        Err(err) => b.set_label(&err),
                    }
                }
            });
        });
        actions.append(&folder_btn);
    }

    let import_btn = gtk::Button::builder().label("Import File…").css_classes(["compat-primary"]).build();
    let win_ref = window.clone();
    let dirs_ref = dirs.clone();
    let badge_ref = badge.clone();
    import_btn.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::builder().title(format!("Import {} Firmware File", spec.name)).build();
        let d = dirs_ref.clone();
        let b = badge_ref.clone();
        dialog.open(Some(&win_ref), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match rom::import_firmware_file(&d, spec.system, &path) {
                    Ok(_) => {
                        if rom::firmware_status(&d, spec.system) == FirmwareStatus::Ready {
                            b.set_label("Firmware Ready");
                            b.set_css_classes(&["compat-chip-ok"]);
                        } else {
                            b.set_label("File Imported — Add Remaining Listed File(s)");
                        }
                    }
                    Err(err) => b.set_label(&err),
                }
            }
        });
    });
    actions.append(&import_btn);
    top.append(&actions);
    card.append(&top);

    // Collapsible plain-English legal setup guide & expected filenames
    let guide_box = build_firmware_guide_box(spec);
    card.append(&gtk::Expander::builder().label("How to Set Up").expanded(false).child(&guide_box).build());
    card
}

enum AndroidLaunchMsg {
    Status(String),
    Done(Result<(), String>),
}

fn build_android_launch_widgets(
    app: &gtk::Application,
    dirs: &XdgDirs,
    first_time: bool,
    package_name: &str,
    display_name: &str,
    is_play_store: bool,
) -> (gtk::ApplicationWindow, gtk::ProgressBar, gtk::Label, gtk::Button) {
    let heading = if first_time {
        if is_play_store {
            "Setting up Google Play, first time only".to_owned()
        } else {
            format!("Setting up {display_name}, first time only")
        }
    } else {
        format!("Starting {display_name}")
    };
    let subtitle = if first_time {
        "Downloading app runtime (~1.4 GB download, ~3 GB unpacked)".to_owned()
    } else {
        "Preparing app environment — your window will open automatically".to_owned()
    };

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&heading)
        .default_width(480)
        .default_height(210)
        .resizable(false)
        .build();
    window.add_css_class("neodesk-compat-win");
    window.add_css_class(APP_CHROME_CLASS);
    let header =
        gtk::HeaderBar::builder().show_title_buttons(true).title_widget(&gtk::Label::new(Some(&heading))).build();
    window.set_titlebar(Some(&header));

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(22)
        .margin_end(22)
        .build();

    let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
    let app_icon_path = dirs.data_home.join("neodesk/compat/icons").join(format!("android-{package_name}.png"));
    let icon_img = if is_play_store {
        gtk::Image::builder().icon_name("org.neodesk.GooglePlayStore").pixel_size(40).valign(gtk::Align::Center).build()
    } else if app_icon_path.is_file() {
        let img = gtk::Image::from_file(&app_icon_path);
        img.set_pixel_size(40);
        img.set_valign(gtk::Align::Center);
        img
    } else {
        gtk::Image::builder().icon_name("application-x-executable").pixel_size(40).valign(gtk::Align::Center).build()
    };
    top.append(&icon_img);
    let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
    text_col.append(
        &gtk::Label::builder()
            .label(&heading)
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["compat-title"])
            .build(),
    );
    text_col.append(
        &gtk::Label::builder()
            .label(&subtitle)
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["compat-subtitle"])
            .build(),
    );
    top.append(&text_col);
    root.append(&top);

    let progress = gtk::ProgressBar::builder().show_text(first_time).hexpand(true).build();
    progress.pulse();
    root.append(&progress);

    let status_lbl = gtk::Label::builder()
        .label(if first_time { "Starting download…" } else { "Starting app runtime…" })
        .halign(gtk::Align::Start)
        .wrap(true)
        .xalign(0.0)
        .css_classes(["compat-subtitle"])
        .build();
    root.append(&status_lbl);

    let action_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    action_row.append(&cancel_btn);
    root.append(&action_row);

    window.set_child(Some(&root));
    window.present();
    (window, progress, status_lbl, cancel_btn)
}

fn update_android_launch_progress(progress: &gtk::ProgressBar, first_time: bool) {
    if first_time && !crate::android::is_container_initialized() {
        let bytes = crate::android::measured_runtime_image_bytes();
        if bytes > 0 {
            #[allow(clippy::cast_precision_loss)]
            let frac = (bytes as f64 / crate::android::EXPECTED_RUNTIME_UNPACKED_BYTES as f64).clamp(0.05, 0.92);
            progress.set_fraction(frac);
            #[allow(clippy::cast_precision_loss)]
            let mb = bytes as f64 / (1024.0 * 1024.0);
            let label =
                if mb >= 1024.0 { format!("{:.2} GB / ~3.0 GB", mb / 1024.0) } else { format!("{mb:.0} MB / ~3.0 GB") };
            progress.set_text(Some(&label));
        } else {
            progress.set_text(Some("Connecting…"));
            progress.pulse();
        }
    } else {
        progress.set_show_text(false);
        progress.pulse();
    }
}

/// Immediate, single-instance frosted-glass setup & startup progress window for Google Play Store
/// and native Android apps (`#125`).
///
/// Uses `org.neodesk.AndroidSetup` single-instance activation so a second click while first-time
/// download or cold boot is in progress brings this window straight to the front instead of
/// spawning a duplicate launch. Closes automatically the instant the real app window opens.
#[must_use = "returns the process exit code"]
pub fn run_android_launch_window(
    dirs: XdgDirs,
    package_name: String,
    display_name: String,
    is_play_store: bool,
) -> std::process::ExitCode {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::mpsc;

    let app = gtk::Application::builder()
        .application_id("org.neodesk.AndroidSetup")
        .flags(gio::ApplicationFlags::FLAGS_NONE)
        .build();
    let exit_ok = Rc::new(Cell::new(true));
    let exit_ok_cb = Rc::clone(&exit_ok);

    app.connect_activate(move |app| {
        // Single-instance guard (`#125`): a second click brings the running progress window to the front.
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }
        load_theme_css(&dirs);

        let first_time = !crate::android::is_container_initialized();
        let (window, progress, status_lbl, cancel_btn) =
            build_android_launch_widgets(app, &dirs, first_time, &package_name, &display_name, is_play_store);

        let cancel = crate::android::CancelHandle::new();
        let finished = Rc::new(Cell::new(false));
        let (c_btn, f_btn, s_btn, b_btn, w_btn) =
            (cancel.clone(), Rc::clone(&finished), status_lbl.clone(), cancel_btn.clone(), window.clone());
        cancel_btn.connect_clicked(move |_| {
            if f_btn.get() {
                w_btn.close();
                return;
            }
            c_btn.cancel();
            s_btn.set_label("Canceling…");
            b_btn.set_sensitive(false);
        });

        let (c_close, f_close) = (cancel.clone(), Rc::clone(&finished));
        window.connect_close_request(move |_| {
            if !f_close.get() {
                c_close.cancel();
            }
            glib::Propagation::Proceed
        });

        let (tx, rx) = mpsc::channel::<AndroidLaunchMsg>();
        let (w_dirs, w_pkg, w_name, w_cancel) =
            (dirs.clone(), package_name.clone(), display_name.clone(), cancel.clone());
        let _ = std::thread::Builder::new().name("android-setup-worker".to_owned()).spawn(move || {
            let tx_status = tx.clone();
            let on_status = move |msg: &str| {
                let _ = tx_status.send(AndroidLaunchMsg::Status(msg.to_owned()));
            };
            let res = if is_play_store {
                crate::android::launch_play_store_cancellable(&w_dirs, Some(&w_cancel), &on_status)
            } else {
                crate::android::launch_android_app_cancellable(&w_pkg, &w_name, false, Some(&w_cancel), &on_status)
            };
            let _ = tx.send(AndroidLaunchMsg::Done(res));
        });

        let exit_poll = Rc::clone(&exit_ok_cb);
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            let mut done_res: Option<Result<(), String>> = None;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    AndroidLaunchMsg::Status(text) => status_lbl.set_label(&text),
                    AndroidLaunchMsg::Done(res) => done_res = Some(res),
                }
            }
            if let Some(res) = done_res {
                finished.set(true);
                match res {
                    Ok(()) => {
                        exit_poll.set(true);
                        window.close();
                    }
                    Err(_) if cancel.is_cancelled() => {
                        exit_poll.set(false);
                        window.close();
                    }
                    Err(err) => {
                        exit_poll.set(false);
                        progress.set_visible(false);
                        status_lbl.set_label(&err);
                        cancel_btn.set_label("Close");
                        cancel_btn.set_sensitive(true);
                    }
                }
                return glib::ControlFlow::Break;
            }
            update_android_launch_progress(&progress, first_time);
            glib::ControlFlow::Continue
        });
    });

    app.run_with_args::<&str>(&[]);
    if exit_ok.get() { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE }
}
