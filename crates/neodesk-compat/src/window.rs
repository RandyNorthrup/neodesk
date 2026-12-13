// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Seamless frosted-glass GTK 4 NeoDesk Native App Runner, Console ROM Launcher,
//! Optional Firmware Setup Guide, and Apps & Games Hub.
//!
//! All internal runtime details are handled automatically in the background so users experience
//! native, effortless installation and launch with zero abstraction-layer jargon.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::pe::{BinaryKind, InstallerFramework};
use neodesk_compat_core::prefix::{GraphicsDriver, WindowsEngine};
use neodesk_compat_core::recipes::{GAME_LAUNCHERS, GameLauncherSpec, LauncherCategory, SupportTier};
use neodesk_compat_core::rom::{
    self, CONSOLE_SYSTEMS, ConsoleSystemSpec, FirmwareRequirement, FirmwareStatus, RomInspection,
};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, helper, launching};

use crate::barmenu::{self, BarMenuSession};
use crate::{
    FileInspection, capability_badges, discover_games, inspect_file, install_windows_app, list_installed_apps,
    prepare_portable_app, repair_installed_app, run_installer_and_register_with_progress,
    spawn_rom_child_with_progress, spawn_windows_child, spawn_windows_child_with_progress, uninstall_installed_app,
};

const WINDOW_WIDTH: i32 = 720;
const WINDOW_HEIGHT: i32 = 560;

// Authored in the canonical source theme (`rose-gold`) so `neodesk_core::theme::recolour`
// dynamically adapts every colour to whichever NeoDesk theme the user has active.
const CSS: &str = concat!(
    neodesk_services::shared_css!(),
    "
window.neodesk-compat-win {
  background: linear-gradient(165deg, rgba(44, 26, 31, 0.94), rgba(18, 11, 13, 0.96));
  color: #f3dfd9;
}
window.neodesk-compat-win headerbar {
  background: rgba(28, 17, 20, 0.96);
  color: #f3dfd9;
  border-bottom: 1px solid rgba(224, 191, 184, 0.16);
  box-shadow: none;
  min-height: 36px;
}
window.neodesk-compat-win headerbar .title {
  color: #f3dfd9;
  font-weight: 600;
}
window.neodesk-compat-win headerbar windowcontrols > button {
  background: transparent;
  border: none;
  border-radius: 8px;
  color: rgba(243, 223, 217, 0.85);
  box-shadow: none;
  padding: 2px 6px;
}
window.neodesk-compat-win headerbar windowcontrols > button:hover {
  background: rgba(224, 191, 184, 0.16);
  color: #fff2ee;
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
button.compat-primary {
  background: linear-gradient(135deg, #c97d88, #9c5360);
  color: #ffffff;
  border: 1px solid rgba(224, 191, 184, 0.35);
  border-radius: 10px;
  padding: 8px 18px;
  font-weight: 700;
  box-shadow: none;
}
button.compat-danger {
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
window.neodesk-compat-win button:not(.compat-primary):not(.compat-danger):not(.titlebutton) {
  background: rgba(255, 255, 255, 0.07);
  color: #f3dfd9;
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 10px;
  padding: 6px 14px;
  box-shadow: none;
}
window.neodesk-compat-win button:not(.compat-primary):not(.compat-danger):not(.titlebutton):hover {
  background: rgba(224, 191, 184, 0.16);
}
"
);

const fn engine_label(engine: WindowsEngine) -> &'static str {
    match engine {
        WindowsEngine::Wine11 => "Standard Desktop",
        WindowsEngine::GeProton => "High-Performance Gaming",
    }
}

const fn driver_label(driver: GraphicsDriver) -> &'static str {
    match driver {
        GraphicsDriver::Wayland => "Direct Render",
        GraphicsDriver::X11 => "Legacy Display Mode",
    }
}

fn load_theme_css(dirs: &XdgDirs) {
    let theme_name = config::load(&dirs.config_file()).map_or_else(|_| "rose-gold".to_owned(), |c| c.appearance.theme);
    let themed_css = theme_model::builtin(&theme_name)
        .and_then(|theme| recolour::recolour(CSS, &theme))
        .unwrap_or_else(|_| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&themed_css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// Entry mode when opening `neodesk-compat`.
#[derive(Debug, Clone)]
pub enum OpenMode {
    /// Open the full frosted-glass Apps, Games, Launchers, and Console Systems Hub.
    Hub,
    /// Seamless 1-click native Windows / Console ROM execution (runs immediately with Slide-Down Option Menu!).
    NativeOpen(PathBuf),
    /// Open the interactive Installer / Advanced Options card explicitly (`--configure <FILE>`).
    Configure(PathBuf),
    /// Launch an already-installed Windows app with the Slide-Down Option Menu (`--launch <APP_ID>`).
    LaunchInstalled(String),
}

/// Dispatch the appropriate native window or Slide-Down Option Menu for `mode`.
pub fn open_mode(app: &gtk::Application, dirs: XdgDirs, mode: OpenMode) {
    load_theme_css(&dirs);
    match mode {
        OpenMode::Hub => open_hub_window(app, &dirs),
        OpenMode::Configure(path) => open_configure_window(app, dirs, &path),
        OpenMode::LaunchInstalled(app_id) => {
            let pfx = neodesk_compat_core::prefix::prefix_dir(&dirs, &app_id);
            match neodesk_compat_core::prefix::load_manifest(&pfx) {
                Ok(manifest) => launch_windows_with_progress(app, dirs, manifest),
                Err(err) => show_error_window(app, "Could Not Start Application", &err.to_string()),
            }
        }
        OpenMode::NativeOpen(path) => handle_native_open(app, dirs, &path),
    }
}

/// Backwards-compatible helper preserved for external callers.
pub fn open_window(app: &gtk::Application, dirs: XdgDirs, target_file: Option<PathBuf>) {
    match target_file {
        Some(path) => open_mode(app, dirs, OpenMode::NativeOpen(path)),
        None => open_mode(app, dirs, OpenMode::Hub),
    }
}

fn handle_native_open(app: &gtk::Application, dirs: XdgDirs, path: &Path) {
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
        .default_width(440)
        .default_height(132)
        .resizable(false)
        .css_classes(["neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&gtk::Label::builder().label(heading).halign(gtk::Align::Start).css_classes(["compat-title"]).build());
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["compat-card"]).build();
    let spinner = gtk::Spinner::builder().spinning(true).valign(gtk::Align::Center).build();
    let status = gtk::Label::builder()
        .label(subtitle)
        .halign(gtk::Align::Start)
        .wrap(true)
        .hexpand(true)
        .css_classes(["compat-subtitle"])
        .build();
    card.append(&spinner);
    card.append(&status);
    root.append(&card);
    window.set_child(Some(&root));
    (window, status)
}

fn launch_windows_with_progress(
    app: &gtk::Application,
    dirs: XdgDirs,
    manifest: neodesk_compat_core::prefix::AppManifest,
) {
    let title = format!("Starting {}", manifest.name);
    let (window, status_lbl) = build_preparing_window(app, &title, "Preparing application environment…");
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
    let shown = std::rc::Rc::new(std::cell::Cell::new(false));
    let ticks = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => {
                    status_lbl.set_label(&msg);
                    if !shown.replace(true) {
                        window.present();
                    }
                }
                LaunchEvent::Done(Ok(child)) => {
                    window.close();
                    barmenu::attach_to_bar_menu(
                        &app_ref,
                        &dirs,
                        BarMenuSession::Windows { manifest: manifest.clone(), child },
                    );
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
                LaunchEvent::Done(Err(err)) => {
                    window.close();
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
        if n >= 3 && !shown.replace(true) {
            window.present();
        }
        glib::ControlFlow::Continue
    });
}

fn launch_rom_with_drawer(app: &gtk::Application, dirs: &XdgDirs, rom_info: &RomInspection) {
    let settings = rom::load_rom_settings(dirs, rom_info);
    let _ = rom::save_rom_settings(dirs, &settings);
    let spec = rom::system_spec(rom_info.system);
    let title = format!("Starting {}", rom_info.display_name);
    let (window, status_lbl) = build_preparing_window(app, &title, &format!("Preparing {} support…", spec.name));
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
    let shown = std::rc::Rc::new(std::cell::Cell::new(false));
    let ticks = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                LaunchEvent::Progress(msg) => {
                    status_lbl.set_label(&msg);
                    if !shown.replace(true) {
                        window.present();
                    }
                }
                LaunchEvent::Done(Ok((child, plan))) => {
                    window.close();
                    barmenu::attach_to_bar_menu(
                        &app_ref,
                        &dirs_done,
                        BarMenuSession::Rom { settings: settings.clone(), plan, child },
                    );
                    hold_guard.borrow_mut().take();
                    finished = true;
                }
                LaunchEvent::Done(Err(err)) => {
                    window.close();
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
        if n >= 3 && !shown.replace(true) {
            window.present();
        }
        glib::ControlFlow::Continue
    });
}

fn show_error_window(app: &gtk::Application, heading: &str, message: &str) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(heading)
        .default_width(480)
        .css_classes(["neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&gtk::Label::builder().label(heading).halign(gtk::Align::Start).css_classes(["compat-title"]).build());
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    card.append(&gtk::Label::builder().label(message).wrap(true).halign(gtk::Align::Start).build());
    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let store_btn = gtk::Button::with_label("Open App Store");
    store_btn.connect_clicked(|_| {
        let argv = vec!["neodesk".to_owned(), "store".to_owned()];
        let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
    });
    let close_btn = gtk::Button::builder().label("Close").css_classes(["compat-primary"]).build();
    let win_close = window.clone();
    close_btn.connect_clicked(move |_| win_close.close());
    actions.append(&store_btn);
    actions.append(&close_btn);
    card.append(&actions);
    root.append(&card);
    window.set_child(Some(&root));
    window.present();
}

fn open_firmware_needed_window(app: &gtk::Application, dirs: XdgDirs, rom_info: RomInspection) {
    let spec = rom::system_spec(rom_info.system);
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(format!("{} Firmware Setup", spec.name))
        .default_width(540)
        .css_classes(["neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(
        &gtk::Label::builder()
            .label(format!("{} Needs System Firmware", spec.name))
            .halign(gtk::Align::Start)
            .css_classes(["compat-title"])
            .build(),
    );
    root.append(
        &gtk::Label::builder()
            .label(format!("Ready to launch: {}", rom_info.display_name))
            .halign(gtk::Align::Start)
            .css_classes(["compat-subtitle"])
            .build(),
    );

    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    card.append(&gtk::Label::builder().label(spec.firmware_guide).wrap(true).halign(gtk::Align::Start).build());
    let expected: String =
        spec.firmware_files.iter().map(|f| format!("• {} — {}", f.filename, f.label)).collect::<Vec<_>>().join("\n");
    if !expected.is_empty() {
        card.append(
            &gtk::Label::builder()
                .label(&expected)
                .wrap(true)
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    }

    let status_lbl =
        gtk::Label::builder().label("").wrap(true).halign(gtk::Align::Start).css_classes(["compat-subtitle"]).build();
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
    window.set_child(Some(&root));
    window.present();
}

fn open_anticheat_warning_window(app: &gtk::Application, dirs: XdgDirs, info: FileInspection) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&info.suggested_name)
        .default_width(500)
        .css_classes(["neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(
        &gtk::Label::builder()
            .label(format!("Compatibility Note for {}", info.suggested_name))
            .halign(gtk::Align::Start)
            .css_classes(["compat-title"])
            .build(),
    );
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();
    let summary = info.anti_cheat.as_ref().map_or("Anti-cheat compatibility notice.", |a| a.summary.as_str());
    card.append(&gtk::Label::builder().label(summary).wrap(true).halign(gtk::Align::Start).build());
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
    window.set_child(Some(&root));
    window.present();
}

/// Seamless native installer runner: launches the Windows setup wizard directly (zero config walls),
/// watches for completion on a worker thread, then registers newly installed apps & icons automatically!
#[allow(clippy::too_many_lines)] // builds live installer progress window + background completion handler
fn open_live_installer_window(app: &gtk::Application, dirs: XdgDirs, info: &FileInspection) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&info.suggested_name)
        .default_width(480)
        .css_classes(["neodesk-compat-win"])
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
            || gtk::Image::builder().icon_name("application-x-executable").pixel_size(44).build(),
            |tex| gtk::Image::builder().paintable(&tex).pixel_size(44).build(),
        );
    top.append(&icon_widget);

    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
    let title_lbl = gtk::Label::builder()
        .label(format!("Installing {}", info.suggested_name))
        .halign(gtk::Align::Start)
        .css_classes(["compat-title"])
        .build();
    let subtitle_text = info.version.company_name.as_deref().map_or_else(
        || "Running setup automatically — follow the installer window.".to_owned(),
        |c| format!("{c}  •  Running setup automatically"),
    );
    let status_lbl = gtk::Label::builder()
        .label(&subtitle_text)
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["compat-subtitle"])
        .build();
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
    window.set_child(Some(&root));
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
        .css_classes(["neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    root.append(&build_header("Install or Configure Application"));

    match inspect_file(path) {
        Ok(info) => root.append(&build_installer_view(app, &window, dirs, info)),
        Err(err) => {
            let err_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(10)
                .margin_start(22)
                .margin_end(22)
                .css_classes(["compat-card"])
                .build();
            err_box.append(&gtk::Label::builder().label(&err).wrap(true).halign(gtk::Align::Start).build());
            root.append(&err_box);
        }
    }

    window.set_child(Some(&root));
    window.present();
}

fn open_hub_window(app: &gtk::Application, dirs: &XdgDirs) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("NeoDesk Apps, Games & Consoles")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .css_classes(["neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    root.append(&build_header("Apps, Games & Console Systems"));
    root.append(&build_manager_view(app, &window, dirs));

    window.set_child(Some(&root));
    window.present();
}

fn build_header(title: &str) -> gtk::Box {
    let header =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-header"]).build();
    header.append(&gtk::Label::builder().label(title).halign(gtk::Align::Start).css_classes(["compat-title"]).build());
    header.append(
        &gtk::Label::builder()
            .label("One-click native apps, all console ROMs, slide-down controls, and automatic Game Mode")
            .halign(gtk::Align::Start)
            .css_classes(["compat-subtitle"])
            .build(),
    );
    let chips =
        gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).build();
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
    recipe_box.append(&gtk::Label::builder().label(&headline).halign(gtk::Align::Start).wrap(true).build());
    recipe_box.append(
        &gtk::Label::builder()
            .label(recipe.notes)
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["compat-subtitle"])
            .build(),
    );
    if let Some(alt) = recipe.native_alternative {
        recipe_box.append(
            &gtk::Label::builder()
                .label(format!("Also available natively: {alt}"))
                .halign(gtk::Align::Start)
                .wrap(true)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    }
    recipe_box
}

#[allow(clippy::too_many_lines)] // builds cohesive manual configure card
fn build_installer_view(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    dirs: XdgDirs,
    info: FileInspection,
) -> gtk::Box {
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
            || gtk::Image::builder().icon_name("application-x-executable").pixel_size(48).build(),
            |tex| gtk::Image::builder().paintable(&tex).pixel_size(48).build(),
        );
    top_row.append(&icon_widget);

    let meta_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    let name_entry = gtk::Entry::builder().text(&info.suggested_name).placeholder_text("Application name").build();
    let kind_label = match info.binary_kind {
        Some(BinaryKind::Installer(InstallerFramework::Msi)) => "MSI Installer",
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
    meta_col.append(
        &gtk::Label::builder()
            .label(&detail_text)
            .halign(gtk::Align::Start)
            .css_classes(["compat-subtitle"])
            .wrap(true)
            .build(),
    );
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
    engine_row.append(&gtk::Label::builder().label("Performance Mode").halign(gtk::Align::Start).hexpand(true).build());
    engine_row.append(&engine_dd);
    advanced_box.append(&engine_row);

    let drv_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    drv_row.append(&gtk::Label::builder().label("Display Pipeline").halign(gtk::Align::Start).hexpand(true).build());
    drv_row.append(&drv_dd);
    advanced_box.append(&drv_row);

    card.append(&gtk::Expander::builder().label("Advanced Options").expanded(false).child(&advanced_box).build());

    let status_lbl =
        gtk::Label::builder().label("").halign(gtk::Align::Start).wrap(true).css_classes(["compat-subtitle"]).build();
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
    container
}

fn build_manager_view(app: &gtk::Application, window: &gtk::ApplicationWindow, dirs: &XdgDirs) -> gtk::Box {
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(22)
        .margin_end(22)
        .margin_bottom(22)
        .vexpand(true)
        .build();

    let top_bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
    let switcher = gtk::StackSwitcher::builder().stack(&stack).halign(gtk::Align::Start).hexpand(true).build();

    let open_btn = gtk::Button::builder().label("Open App or ROM…").css_classes(["compat-primary"]).build();
    let app_open = app.clone();
    let win_open = window.clone();
    let dirs_open = dirs.clone();
    open_btn.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::builder().title("Open Windows App, Installer, or Console ROM").build();
        let a = app_open.clone();
        let d = dirs_open.clone();
        dialog.open(Some(&win_open), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                handle_native_open(&a, d.clone(), &path);
            }
        });
    });

    stack.add_titled(&build_apps_tab(app, dirs), Some("apps"), "Applications");
    stack.add_titled(&build_games_tab(app, dirs), Some("games"), "Games");
    stack.add_titled(&build_launchers_tab(app, dirs), Some("launchers"), "Launchers");
    stack.add_titled(&build_systems_firmware_tab(window, dirs), Some("systems"), "Consoles & Firmware");

    top_bar.append(&switcher);
    top_bar.append(&open_btn);
    outer.append(&top_bar);
    outer.append(&stack);
    outer
}

fn build_apps_tab(app: &gtk::Application, dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let apps_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let installed = list_installed_apps(dirs);
    if installed.is_empty() {
        apps_box.append(
            &gtk::Label::builder()
                .label("No installed apps yet. Double-click any Windows app, installer, or console ROM in File Explorer to run it natively.")
                .wrap(true)
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    } else {
        for item in installed {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .css_classes(["compat-card"])
                .build();
            let icon = item.icon_path.as_ref().and_then(|p| gdk::Texture::from_filename(p).ok()).map_or_else(
                || gtk::Image::builder().icon_name("application-x-executable").pixel_size(32).build(),
                |tex| gtk::Image::builder().paintable(&tex).pixel_size(32).build(),
            );
            row.append(&icon);

            let info_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            info_col.append(&gtk::Label::builder().label(&item.name).halign(gtk::Align::Start).build());
            info_col.append(
                &gtk::Label::builder()
                    .label(format!("{} • {}", engine_label(item.engine), driver_label(item.driver)))
                    .halign(gtk::Align::Start)
                    .css_classes(["compat-subtitle"])
                    .build(),
            );
            row.append(&info_col);

            let launch_btn = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
            let app_ref = app.clone();
            let launch_dirs = dirs.clone();
            let manifest_clone = item.clone();
            launch_btn.connect_clicked(move |_| {
                if let Ok(child) = spawn_windows_child(&launch_dirs, &manifest_clone) {
                    barmenu::attach_to_bar_menu(
                        &app_ref,
                        &launch_dirs,
                        BarMenuSession::Windows { manifest: manifest_clone.clone(), child },
                    );
                }
            });

            let repair_btn = gtk::Button::builder()
                .label("Repair")
                .tooltip_text("Rebuilds the app runtime while keeping your saved data and games untouched")
                .build();
            let repair_dirs = dirs.clone();
            let repair_app_id = item.app_id.clone();
            repair_btn.connect_clicked(move |btn| {
                if repair_installed_app(&repair_dirs, &repair_app_id).is_ok() {
                    btn.set_label("Repaired");
                    btn.set_sensitive(false);
                }
            });

            let remove_btn = gtk::Button::builder().label("Uninstall").css_classes(["compat-danger"]).build();
            let rem_dirs = dirs.clone();
            let rem_id = item.app_id.clone();
            let row_ref = row.clone();
            remove_btn.connect_clicked(move |_| {
                if uninstall_installed_app(&rem_dirs, &rem_id).is_ok() {
                    row_ref.set_visible(false);
                }
            });

            row.append(&launch_btn);
            row.append(&repair_btn);
            row.append(&remove_btn);
            apps_box.append(&row);
        }
    }
    gtk::ScrolledWindow::builder().child(&apps_box).vexpand(true).build()
}

fn build_games_tab(app: &gtk::Application, dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let games_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let games = discover_games(dirs);
    if games.is_empty() {
        games_box.append(
            &gtk::Label::builder()
                .label("No Steam, Heroic, Lutris, Bottles, or Console ROM games detected yet. Installed titles appear here automatically.")
                .wrap(true)
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    } else {
        for game in games {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .css_classes(["compat-card"])
                .build();
            let info_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            info_col.append(&gtk::Label::builder().label(&game.name).halign(gtk::Align::Start).build());
            info_col.append(
                &gtk::Label::builder()
                    .label(format!("{:?} • ID {}", game.store, game.id))
                    .halign(gtk::Align::Start)
                    .css_classes(["compat-subtitle"])
                    .build(),
            );
            row.append(&info_col);

            let play_btn = gtk::Button::builder().label("Play").css_classes(["compat-primary"]).build();
            let app_ref = app.clone();
            let dirs_ref = dirs.clone();
            let argv = game.launch_argv.clone();
            let is_rom = game.store == neodesk_compat_core::games::GameStore::Rom;
            let rom_path = game.install_dir.clone();
            play_btn.connect_clicked(move |_| {
                if is_rom {
                    handle_native_open(&app_ref, dirs_ref.clone(), &rom_path);
                } else {
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                }
            });
            row.append(&play_btn);
            games_box.append(&row);
        }
    }
    gtk::ScrolledWindow::builder().child(&games_box).vexpand(true).build()
}

fn launcher_binary_present(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn flatpak_present(dirs: &XdgDirs, app_id: &str) -> bool {
    dirs.data_home.join("flatpak/app").join(app_id).is_dir() || Path::new("/var/lib/flatpak/app").join(app_id).is_dir()
}

fn launcher_ready_source(spec: &GameLauncherSpec, dirs: &XdgDirs, installed_ids: &[String]) -> Option<Vec<String>> {
    if let Some(bin) = spec.native_binary
        && launcher_binary_present(bin)
    {
        return Some(vec![bin.to_owned()]);
    }
    if let Some(fp) = spec.flatpak_id
        && flatpak_present(dirs, fp)
    {
        return Some(vec!["flatpak".to_owned(), "run".to_owned(), fp.to_owned()]);
    }
    if installed_ids.iter().any(|id| id == spec.id) {
        return Some(vec!["neodesk-compat".to_owned(), "--launch".to_owned(), spec.id.to_owned()]);
    }
    None
}

#[allow(clippy::too_many_lines)] // renders grouped gaming launchers with live 1-click install/launch buttons
fn build_launchers_tab(app: &gtk::Application, dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let installed_ids: Vec<String> = list_installed_apps(dirs).into_iter().map(|m| m.app_id).collect();
    let groups = [
        (LauncherCategory::Storefront, "PC STOREFRONTS & PUBLISHERS"),
        (LauncherCategory::CommunityHub, "COMMUNITY & MODDING HUBS"),
        (LauncherCategory::ConsoleSystem, "NATIVE CONSOLE & RETRO SYSTEMS"),
    ];
    for (category, heading) in groups {
        box_.append(
            &gtk::Label::builder()
                .label(heading)
                .halign(gtk::Align::Start)
                .css_classes(["compat-section-heading"])
                .build(),
        );
        for spec in GAME_LAUNCHERS.iter().filter(|l| l.category == category) {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .css_classes(["compat-card"])
                .build();
            let info_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            let ready_argv = launcher_ready_source(spec, dirs, &installed_ids);
            let status = if ready_argv.is_some() { "Ready" } else { "Available" };
            info_col.append(&gtk::Label::builder().label(spec.name).halign(gtk::Align::Start).build());
            info_col.append(
                &gtk::Label::builder()
                    .label(format!("{} • {}", status, spec.tagline))
                    .halign(gtk::Align::Start)
                    .wrap(true)
                    .css_classes(["compat-subtitle"])
                    .build(),
            );
            row.append(&info_col);

            let btn = if let Some(argv) = ready_argv {
                let b = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
                let app_ref = app.clone();
                let d = dirs.clone();
                let id = spec.id;
                let is_isolated = argv.first().is_some_and(|s| s == "neodesk-compat");
                b.connect_clicked(move |_| {
                    if is_isolated {
                        open_mode(&app_ref, d.clone(), OpenMode::LaunchInstalled(id.to_owned()));
                    } else {
                        let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                    }
                });
                b
            } else if spec.native_binary.is_some() || spec.flatpak_id.is_some() {
                let b = gtk::Button::builder().label("Install").css_classes(["compat-primary"]).build();
                let pkg_opt = spec.native_binary.filter(|p| !p.contains(' '));
                let fp_opt = spec.flatpak_id;
                let installed_argv: std::rc::Rc<std::cell::RefCell<Option<Vec<String>>>> =
                    std::rc::Rc::new(std::cell::RefCell::new(None));
                let b_ref = b.clone();
                let argv_cell = std::rc::Rc::clone(&installed_argv);
                b.connect_clicked(move |_| {
                    if let Some(launch_argv) = argv_cell.borrow().as_ref() {
                        let _ = launching::spawn::<std::hash::RandomState>(launch_argv, None);
                        return;
                    }
                    b_ref.set_sensitive(false);
                    b_ref.set_label("Installing…");
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let ok = if let Some(pkg) = pkg_opt
                            && helper::ask(&["install-package", pkg], "install gaming launcher", &helper::run_status)
                                .is_ok()
                        {
                            Ok(vec![pkg.to_owned()])
                        } else if let Some(fp) = fp_opt {
                            let _ = std::process::Command::new("flatpak")
                                .args([
                                    "remote-add",
                                    "--user",
                                    "--if-not-exists",
                                    "flathub",
                                    "https://dl.flathub.org/repo/flathub.flatpakrepo",
                                ])
                                .status();
                            let ok = std::process::Command::new("flatpak")
                                .args(["install", "--user", "-y", "--noninteractive", "flathub", fp])
                                .status()
                                .is_ok_and(|s| s.success());
                            if ok {
                                Ok(vec!["flatpak".to_owned(), "run".to_owned(), fp.to_owned()])
                            } else {
                                Err("Install failed".to_owned())
                            }
                        } else {
                            Err("Install unavailable".to_owned())
                        };
                        let _ = tx.send(ok);
                    });
                    let b_done = b_ref.clone();
                    let argv_done = std::rc::Rc::clone(&argv_cell);
                    glib::timeout_add_local(std::time::Duration::from_millis(150), move || match rx.try_recv() {
                        Ok(Ok(launch_argv)) => {
                            *argv_done.borrow_mut() = Some(launch_argv);
                            b_done.set_label("Launch");
                            b_done.set_sensitive(true);
                            glib::ControlFlow::Break
                        }
                        Ok(Err(_)) => {
                            b_done.set_label("Retry Install");
                            b_done.set_sensitive(true);
                            glib::ControlFlow::Break
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
                    });
                });
                b
            } else {
                let b = gtk::Button::builder().label("Download Installer").build();
                let url = spec.official_url.to_owned();
                b.connect_clicked(move |_| {
                    let argv = vec!["xdg-open".to_owned(), url.clone()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                });
                b
            };
            row.append(&btn);
            box_.append(&row);
        }
    }
    gtk::ScrolledWindow::builder().child(&box_).vexpand(true).build()
}

fn build_systems_firmware_tab(window: &gtk::ApplicationWindow, dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let ready_no_fw = CONSOLE_SYSTEMS.iter().filter(|s| s.firmware_requirement == FirmwareRequirement::None).count();

    let summary_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    summary_card.append(
        &gtk::Label::builder()
            .label(format!(
                "{} Console Systems Supported Natively ({ready_no_fw} Work Immediately Out of the Box)",
                CONSOLE_SYSTEMS.len()
            ))
            .halign(gtk::Align::Start)
            .wrap(true)
            .build(),
    );
    summary_card.append(
        &gtk::Label::builder()
            .label("Double-click any ROM in File Explorer to play natively with NeoDesk's slide-down options menu. Below are the optional systems that accept or require your own console firmware, with clear setup instructions.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["compat-subtitle"])
            .build(),
    );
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

    box_.append(
        &gtk::Label::builder()
            .label("OPTIONAL & REQUIRED CONSOLE FIRMWARE SETUP")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );

    for spec in rom::firmware_capable_systems() {
        box_.append(&build_firmware_system_card(window, dirs, spec));
    }

    gtk::ScrolledWindow::builder().child(&box_).vexpand(true).build()
}

fn build_firmware_system_card(
    window: &gtk::ApplicationWindow,
    dirs: &XdgDirs,
    spec: &'static ConsoleSystemSpec,
) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    top.append(&gtk::Image::builder().icon_name(spec.icon_name).pixel_size(28).build());

    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    title_col.append(&gtk::Label::builder().label(spec.name).halign(gtk::Align::Start).build());
    let status = rom::firmware_status(dirs, spec.system);
    let (badge_text, badge_class) = match status {
        FirmwareStatus::Ready | FirmwareStatus::NotNeeded => ("Firmware Ready", "compat-chip-ok"),
        FirmwareStatus::OptionalMissing => ("Optional — Built-in Open Firmware Active", "compat-chip"),
        FirmwareStatus::RequiredMissing => ("Optional Setup — Firmware Required to Boot", "compat-chip-warn"),
    };
    let badge = gtk::Label::builder().label(badge_text).halign(gtk::Align::Start).css_classes([badge_class]).build();
    title_col.append(&badge);
    top.append(&title_col);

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
        top.append(&folder_btn);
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
    top.append(&import_btn);
    card.append(&top);

    // Collapsible plain-English legal setup guide & expected filenames
    let guide_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).margin_top(4).build();
    guide_box.append(
        &gtk::Label::builder()
            .label(spec.firmware_guide)
            .wrap(true)
            .halign(gtk::Align::Start)
            .css_classes(["compat-subtitle"])
            .build(),
    );
    for fw in spec.firmware_files {
        guide_box.append(
            &gtk::Label::builder()
                .label(format!("• {} — {}", fw.filename, fw.label))
                .wrap(true)
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    }
    card.append(&gtk::Expander::builder().label("How to Set Up").expanded(false).child(&guide_box).build());
    card
}
