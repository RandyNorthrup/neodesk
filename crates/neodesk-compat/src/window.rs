// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Seamless, Sand frosted-glass GTK 4 NeoDesk App Installer & Game Library window.
//!
//! All internal runtime details are handled automatically in the background so users experience
//! native, effortless installation and launch with zero abstraction-layer jargon.

use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gdk, glib};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::prefix::{GraphicsDriver, WindowsEngine};
use neodesk_compat_core::recipes::SupportTier;
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching};

use crate::{
    FileInspection, capability_badges, discover_games, inspect_file, install_windows_app, launch_installed_app,
    list_installed_apps, repair_installed_app, uninstall_installed_app,
};
use neodesk_compat_core::recipes::{GAME_LAUNCHERS, GameLauncherSpec};

const WINDOW_WIDTH: i32 = 640;
const WINDOW_HEIGHT: i32 = 520;

// Authored in the canonical source theme (`rose-gold`) so `neodesk_core::theme::recolour`
// dynamically adapts every colour to whichever NeoDesk theme the user has active.
const CSS: &str = concat!(
    neodesk_services::shared_css!(),
    "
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
  color: rgba(243, 223, 217, 0.72);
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
  padding: 6px 16px;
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
window.neodesk-compat-win button:not(.compat-primary):not(.compat-danger) {
  background: rgba(255, 255, 255, 0.07);
  color: #f3dfd9;
  border: 1px solid rgba(224, 191, 184, 0.22);
  border-radius: 10px;
  padding: 6px 14px;
  box-shadow: none;
}
window.neodesk-compat-win button:not(.compat-primary):not(.compat-danger):hover {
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

/// Build and present the theme-matched frosted-glass `neodesk-compat` GTK 4 window.
pub fn open_window(app: &gtk::Application, dirs: XdgDirs, target_file: Option<PathBuf>) {
    let theme_name = config::load(&dirs.config_file()).map_or_else(|_| "rose-gold".to_owned(), |c| c.appearance.theme);
    let themed_css = theme_model::builtin(&theme_name)
        .and_then(|theme| recolour::recolour(CSS, &theme))
        .unwrap_or_else(|_| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&themed_css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(if target_file.is_some() { "NeoDesk App Installer" } else { "NeoDesk Apps & Games" })
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .css_classes(["neodesk-compat-win"])
        .build();

    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();

    let header =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-header"]).build();
    let title_lbl = gtk::Label::builder()
        .label(if target_file.is_some() { "Install Application" } else { "Installed Apps & Game Library" })
        .halign(gtk::Align::Start)
        .css_classes(["compat-title"])
        .build();
    let subtitle_lbl = gtk::Label::builder()
        .label("Seamless native installation, automatic hardware tuning, and one-click launch")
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
                    .margin_start(22)
                    .margin_end(22)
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

fn build_installer_view(window: &gtk::ApplicationWindow, dirs: XdgDirs, info: FileInspection) -> gtk::Box {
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
    let detail_text = format!(
        "Installer: {}  •  {}",
        info.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("Application"),
        info.arch.map_or("Desktop Application", |a| match a {
            neodesk_compat_core::pe::Architecture::X86_64 => "64-bit Application",
            neodesk_compat_core::pe::Architecture::X86 => "32-bit Application",
            neodesk_compat_core::pe::Architecture::Arm64 => "ARM64 Application",
            neodesk_compat_core::pe::Architecture::Unknown(_) => "Desktop Application",
        }),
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

    if let Some(recipe) = info.recipe {
        card.append(&build_recipe_card(recipe));
    }

    // Keep runtime overrides tucked inside a collapsed expander so normal users get a clean 1-click install.
    let engine_dd = gtk::DropDown::from_strings(&["Standard Desktop", "High-Performance Gaming"]);
    if let Some(recipe) = info.recipe
        && recipe.engine == WindowsEngine::GeProton
    {
        engine_dd.set_selected(1);
    }
    let drv_dd = gtk::DropDown::from_strings(&["Direct Render (Recommended)", "Legacy Display Mode"]);
    if let Some(recipe) = info.recipe
        && recipe.driver == GraphicsDriver::X11
    {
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

    let advanced_expander =
        gtk::Expander::builder().label("Advanced Options").expanded(false).child(&advanced_box).build();
    card.append(&advanced_expander);

    let status_lbl =
        gtk::Label::builder().label("").halign(gtk::Align::Start).wrap(true).css_classes(["compat-subtitle"]).build();
    card.append(&status_lbl);

    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel_btn = gtk::Button::with_label("Cancel");
    let win_cancel = window.clone();
    cancel_btn.connect_clicked(move |_| win_cancel.close());

    let install_btn = gtk::Button::builder().label("Install App").css_classes(["compat-primary"]).build();
    let status_ref = status_lbl.clone();
    let name_ref = name_entry.clone();
    let eng_ref = engine_dd.clone();
    let drv_ref = drv_dd.clone();
    install_btn.connect_clicked(move |btn| {
        let engine = if eng_ref.selected() == 1 { WindowsEngine::GeProton } else { WindowsEngine::Wine11 };
        let driver = if drv_ref.selected() == 1 { GraphicsDriver::X11 } else { GraphicsDriver::Wayland };
        match install_windows_app(&dirs, &info, &name_ref.text(), engine, driver) {
            Ok(manifest) => {
                status_ref.set_label(&format!(
                    "Installed '{}' — ready to launch from your Applications menu.",
                    manifest.name
                ));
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
        .margin_start(22)
        .margin_end(22)
        .margin_bottom(22)
        .vexpand(true)
        .build();

    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
    let switcher = gtk::StackSwitcher::builder().stack(&stack).halign(gtk::Align::Start).build();

    stack.add_titled(&build_apps_tab(dirs), Some("apps"), "Applications");
    stack.add_titled(&build_games_tab(dirs), Some("games"), "Games");
    stack.add_titled(&build_launchers_tab(dirs), Some("launchers"), "Launchers");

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
                .label("No installed apps yet. Double-click any installer in File Explorer to install.")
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
                    .label(format!("{} • {}", engine_label(app.engine), driver_label(app.driver)))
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

            let repair_btn = gtk::Button::builder()
                .label("Repair")
                .tooltip_text("Rebuilds the app runtime while keeping your downloaded games untouched")
                .build();
            let repair_dirs = dirs.clone();
            let repair_app_id = app.app_id.clone();
            repair_btn.connect_clicked(move |btn| {
                if repair_installed_app(&repair_dirs, &repair_app_id).is_ok() {
                    btn.set_label("Repaired");
                    btn.set_sensitive(false);
                }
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
            row.append(&repair_btn);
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

fn launcher_binary_present(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn launcher_is_ready(spec: &GameLauncherSpec, installed_ids: &[String]) -> bool {
    if spec.native_binary.is_some_and(launcher_binary_present) {
        return true;
    }
    installed_ids.iter().any(|id| id == spec.id)
}

fn build_launchers_tab(dirs: &XdgDirs) -> gtk::ScrolledWindow {
    let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let installed_ids: Vec<String> = list_installed_apps(dirs).into_iter().map(|m| m.app_id).collect();
    for spec in GAME_LAUNCHERS {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .css_classes(["compat-card"])
            .build();
        let info_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let ready = launcher_is_ready(spec, &installed_ids);
        let status = if ready { "Ready" } else { "Available" };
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

        let btn = if ready {
            let b = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
            let d = dirs.clone();
            let bin = spec.native_binary;
            let id = spec.id;
            b.connect_clicked(move |_| {
                if let Some(native) = bin {
                    let argv = vec![native.to_owned()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                } else {
                    let _ = launch_installed_app(&d, id);
                }
            });
            b
        } else if spec.native_binary.is_some() || spec.flatpak_id.is_some() {
            let b = gtk::Button::builder().label("Get in App Store").css_classes(["compat-primary"]).build();
            b.connect_clicked(move |_| {
                let argv = vec!["neodesk".to_owned(), "store".to_owned()];
                let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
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
    gtk::ScrolledWindow::builder().child(&box_).vexpand(true).build()
}
