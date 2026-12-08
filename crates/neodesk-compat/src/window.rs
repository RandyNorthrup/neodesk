// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass GTK 4 Windows App Installer and Game Mode Runtime Manager window.

use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gdk, glib};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::prefix::{GraphicsDriver, WindowsEngine};
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;

use crate::{
    FileInspection, capability_badges, discover_games, inspect_file, install_windows_app, launch_installed_app,
    list_installed_apps, uninstall_installed_app,
};

const WINDOW_WIDTH: i32 = 640;
const WINDOW_HEIGHT: i32 = 520;

const CSS: &str = concat!(
    neodesk_services::shared_css!(),
    "
window.neodesk-compat-win {
  background: linear-gradient(165deg, rgba(44, 26, 31, 0.94), rgba(18, 11, 13, 0.96));
  color: #f3dfd9;
}
.compat-header {
  padding: 16px 20px 10px 20px;
}
.compat-title {
  font-size: 18px;
  font-weight: 700;
  color: #fff2ee;
}
.compat-subtitle {
  font-size: 12px;
  color: rgba(243, 223, 217, 0.72);
}
.compat-card {
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 14px;
  padding: 14px 16px;
}
.compat-chip {
  background: rgba(183, 110, 121, 0.25);
  border: 1px solid rgba(224, 191, 184, 0.28);
  border-radius: 999px;
  padding: 3px 10px;
  font-size: 11px;
  color: #f9e6e0;
}
button.compat-primary {
  background: linear-gradient(135deg, #c97d88, #9c5360);
  color: #ffffff;
  border-radius: 10px;
  padding: 8px 18px;
  font-weight: 600;
}
button.compat-danger {
  background: rgba(196, 69, 77, 0.26);
  border: 1px solid rgba(229, 115, 115, 0.45);
  color: #ffd6d6;
  border-radius: 10px;
  padding: 6px 12px;
}
"
);

/// Build and present the frosted-glass `neodesk-compat` GTK 4 window.
pub fn open_window(app: &gtk::Application, dirs: XdgDirs, target_file: Option<PathBuf>) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("NeoDesk App Compatibility")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .css_classes(["neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();

    // Header + live host Game Mode capability chips
    let header =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-header"]).build();
    let title_lbl = gtk::Label::builder()
        .label(if target_file.is_some() { "Install Windows Application" } else { "Windows Apps & Game Library" })
        .halign(gtk::Align::Start)
        .css_classes(["compat-title"])
        .build();
    let subtitle_lbl = gtk::Label::builder()
        .label("100% Native OS Subsystem — Zero VMs, Zero RDP, Isolated Prefixes")
        .halign(gtk::Align::Start)
        .css_classes(["compat-subtitle"])
        .build();
    let chips =
        gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).build();
    for badge in capability_badges(GameModeCapabilities::detect()) {
        let lbl = gtk::Label::builder().label(badge).css_classes(["compat-chip"]).build();
        chips.insert(&lbl, -1);
    }
    header.append(&title_lbl);
    header.append(&subtitle_lbl);
    header.append(&chips);
    root.append(&header);

    if let Some(path) = target_file {
        match inspect_file(&path) {
            Ok(info) => root.append(&build_installer_view(&window, dirs, info)),
            Err(err) => {
                let err_box = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(10)
                    .margin_start(20)
                    .margin_end(20)
                    .css_classes(["compat-card"])
                    .build();
                err_box.append(&gtk::Label::builder().label(&err).wrap(true).halign(gtk::Align::Start).build());
                root.append(&err_box);
            }
        }
    } else {
        root.append(&build_manager_view(&dirs));
    }

    window.set_child(Some(&root));
    window.present();
}

fn build_installer_view(window: &gtk::ApplicationWindow, dirs: XdgDirs, info: FileInspection) -> gtk::Box {
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(20)
        .margin_end(20)
        .margin_bottom(20)
        .build();

    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["compat-card"]).build();

    let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
    let icon_widget =
        info.icon.as_ref().and_then(|ic| gdk::Texture::from_bytes(&glib::Bytes::from(&ic.bytes)).ok()).map_or_else(
            || gtk::Image::builder().icon_name("application-x-ms-dos-executable").pixel_size(48).build(),
            |tex| gtk::Image::builder().paintable(&tex).pixel_size(48).build(),
        );
    top_row.append(&icon_widget);

    let meta_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    let name_entry = gtk::Entry::builder().text(&info.suggested_name).placeholder_text("Application name").build();
    let detail_text = format!(
        "Source: {}  •  Arch: {}  •  Subsystem: {}",
        info.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("unknown"),
        info.arch.map_or_else(|| "Windows".to_owned(), |a| format!("{a:?}")),
        info.subsystem.map_or_else(|| "Desktop".to_owned(), |s| format!("{s:?}")),
    );
    let detail_lbl = gtk::Label::builder()
        .label(&detail_text)
        .halign(gtk::Align::Start)
        .css_classes(["compat-subtitle"])
        .wrap(true)
        .build();
    meta_col.append(&name_entry);
    meta_col.append(&detail_lbl);
    top_row.append(&meta_col);
    card.append(&top_row);

    let engine_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    engine_row.append(&gtk::Label::builder().label("Runtime Engine").halign(gtk::Align::Start).hexpand(true).build());
    let engine_dd = gtk::DropDown::from_strings(&["Wine 11 (Native Wayland)", "GE-Proton (umu-run)"]);
    engine_row.append(&engine_dd);
    card.append(&engine_row);

    let drv_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    drv_row.append(&gtk::Label::builder().label("Graphics Driver").halign(gtk::Align::Start).hexpand(true).build());
    let drv_dd = gtk::DropDown::from_strings(&["Native Wayland (winewayland.drv)", "X11 Fallback (XWayland)"]);
    drv_row.append(&drv_dd);
    card.append(&drv_row);

    let status_lbl =
        gtk::Label::builder().label("").halign(gtk::Align::Start).wrap(true).css_classes(["compat-subtitle"]).build();
    card.append(&status_lbl);

    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    let win_cancel = window.clone();
    cancel_btn.connect_clicked(move |_| win_cancel.close());

    let install_btn = gtk::Button::builder().label("Install Isolated App").css_classes(["compat-primary"]).build();
    let status_ref = status_lbl.clone();
    let name_ref = name_entry.clone();
    let eng_ref = engine_dd.clone();
    let drv_ref = drv_dd.clone();
    install_btn.connect_clicked(move |btn| {
        let engine = if eng_ref.selected() == 1 { WindowsEngine::GeProton } else { WindowsEngine::Wine11 };
        let driver = if drv_ref.selected() == 1 { GraphicsDriver::X11 } else { GraphicsDriver::Wayland };
        match install_windows_app(&dirs, &info, &name_ref.text(), engine, driver) {
            Ok(manifest) => {
                status_ref
                    .set_label(&format!("Installed '{}' into isolated prefix ({}).", manifest.name, manifest.app_id));
                btn.set_sensitive(false);
            }
            Err(err) => status_ref.set_label(&format!("Install error: {err}")),
        }
    });

    actions.append(&cancel_btn);
    actions.append(&install_btn);
    card.append(&actions);
    container.append(&card);
    container
}

fn build_manager_view(dirs: &XdgDirs) -> gtk::Box {
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(20)
        .margin_end(20)
        .margin_bottom(20)
        .vexpand(true)
        .build();

    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
    let switcher = gtk::StackSwitcher::builder().stack(&stack).halign(gtk::Align::Start).build();

    stack.add_titled(&build_apps_tab(dirs), Some("apps"), "Windows Apps");
    stack.add_titled(&build_games_tab(dirs), Some("games"), "Games");

    outer.append(&switcher);
    outer.append(&stack);
    outer
}

fn build_apps_tab(dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let apps_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let installed = list_installed_apps(dirs);
    if installed.is_empty() {
        apps_box.append(
            &gtk::Label::builder()
                .label(
                    "No Windows apps installed yet. Double-click any .exe, .msi, or .lnk in File Explorer to install.",
                )
                .wrap(true)
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    } else {
        for app in installed {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .css_classes(["compat-card"])
                .build();
            let info_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            info_col.append(&gtk::Label::builder().label(&app.name).halign(gtk::Align::Start).build());
            info_col.append(
                &gtk::Label::builder()
                    .label(format!("{:?} • {:?}", app.engine, app.driver))
                    .halign(gtk::Align::Start)
                    .css_classes(["compat-subtitle"])
                    .build(),
            );
            row.append(&info_col);

            let launch_btn = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
            let launch_dirs = dirs.clone();
            let launch_id = app.app_id.clone();
            launch_btn.connect_clicked(move |_| {
                let _ = launch_installed_app(&launch_dirs, &launch_id);
            });

            let remove_btn = gtk::Button::builder().label("Uninstall").css_classes(["compat-danger"]).build();
            let rem_dirs = dirs.clone();
            let rem_id = app.app_id.clone();
            let row_ref = row.clone();
            remove_btn.connect_clicked(move |_| {
                if uninstall_installed_app(&rem_dirs, &rem_id).is_ok() {
                    row_ref.set_visible(false);
                }
            });

            row.append(&launch_btn);
            row.append(&remove_btn);
            apps_box.append(&row);
        }
    }
    gtk::ScrolledWindow::builder().child(&apps_box).vexpand(true).build()
}

fn build_games_tab(dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let games_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let games = discover_games(dirs);
    if games.is_empty() {
        games_box.append(
            &gtk::Label::builder()
                .label("No Steam or Heroic games detected yet. Installed titles appear here automatically.")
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
            let argv = game.launch_argv.clone();
            play_btn.connect_clicked(move |_| {
                let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
            });
            row.append(&play_btn);
            games_box.append(&row);
        }
    }
    gtk::ScrolledWindow::builder().child(&games_box).vexpand(true).build()
}
