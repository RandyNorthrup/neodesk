// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-store`: Native frosted-glass GTK 4 **App Store** (`neodesk store`) and authentic
//! Windows 11 **Microsoft Store** standalone mode (`--msstore-app` / `--category msstore`).

mod catalog;
mod msstore_app;
mod odrs;
mod showcase;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.AppStore";
const MSSTORE_APP_ID: &str = "org.neodesk.MicrosoftStore";

enum LaunchMode {
    AppStore(catalog::Category),
    MicrosoftStoreApp,
}

fn parse_launch_mode() -> LaunchMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--gaming" {
            return LaunchMode::AppStore(catalog::Category::Gaming);
        }
        if arg == "--msstore-app" || arg == "--msstore" || arg == "--microsoft-store" {
            return LaunchMode::MicrosoftStoreApp;
        }
        if arg == "--play" || arg == "--google-play" {
            return LaunchMode::AppStore(catalog::Category::GooglePlay);
        }
        if arg == "--category"
            && let Some(val) = iter.next()
        {
            return match val.to_ascii_lowercase().as_str() {
                "gaming" | "games" => LaunchMode::AppStore(catalog::Category::Gaming),
                "internet" => LaunchMode::AppStore(catalog::Category::Internet),
                "development" | "dev" => LaunchMode::AppStore(catalog::Category::Development),
                "graphics" => LaunchMode::AppStore(catalog::Category::Graphics),
                "multimedia" | "media" => LaunchMode::AppStore(catalog::Category::Media),
                "office" | "productivity" => LaunchMode::AppStore(catalog::Category::Productivity),
                "utilities" => LaunchMode::AppStore(catalog::Category::Utilities),
                "msstore" | "microsoft" | "microsoft-store" => LaunchMode::MicrosoftStoreApp,
                "play" | "google-play" | "android" => LaunchMode::AppStore(catalog::Category::GooglePlay),
                "installed" => LaunchMode::AppStore(catalog::Category::Installed),
                "updates" => LaunchMode::AppStore(catalog::Category::Updates),
                _ => LaunchMode::AppStore(catalog::Category::Featured),
            };
        }
    }
    LaunchMode::AppStore(catalog::Category::Featured)
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let mode = parse_launch_mode();
    let app_id = match mode {
        LaunchMode::MicrosoftStoreApp => MSSTORE_APP_ID,
        LaunchMode::AppStore(_) => APP_ID,
    };
    let app = gtk::Application::new(Some(app_id), gio::ApplicationFlags::FLAGS_NONE);
    let is_msstore = matches!(mode, LaunchMode::MicrosoftStoreApp);
    app.connect_startup(move |_| {
        if let Some(display) = gdk::Display::default() {
            if is_msstore {
                msstore_app::install_style(&display);
            } else {
                window::install_style(&display);
            }
        }
    });
    let initial_cat = match mode {
        LaunchMode::AppStore(cat) => Some(cat),
        LaunchMode::MicrosoftStoreApp => None,
    };
    app.connect_activate(move |app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        if let Some(cat) = initial_cat {
            window::StoreWindow::open_with_category(app, cat);
        } else {
            msstore_app::MsStoreWindow::open(app);
        }
    });
    let empty: [&str; 0] = [];
    if app.run_with_args(&empty) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
