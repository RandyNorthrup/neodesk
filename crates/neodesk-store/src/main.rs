// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-store`: Native frosted-glass GTK 4 **App Store** (`neodesk store`).

mod catalog;
mod showcase;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.AppStore";

fn parse_initial_category() -> catalog::Category {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--gaming" {
            return catalog::Category::Gaming;
        }
        if arg == "--msstore" || arg == "--microsoft-store" {
            return catalog::Category::MicrosoftStore;
        }
        if arg == "--play" || arg == "--google-play" {
            return catalog::Category::GooglePlay;
        }
        if arg == "--category"
            && let Some(val) = iter.next()
        {
            return match val.to_ascii_lowercase().as_str() {
                "gaming" | "games" => catalog::Category::Gaming,
                "internet" => catalog::Category::Internet,
                "development" | "dev" => catalog::Category::Development,
                "graphics" => catalog::Category::Graphics,
                "multimedia" | "media" => catalog::Category::Media,
                "office" | "productivity" => catalog::Category::Productivity,
                "utilities" => catalog::Category::Utilities,
                "msstore" | "microsoft" | "microsoft-store" => catalog::Category::MicrosoftStore,
                "play" | "google-play" | "android" => catalog::Category::GooglePlay,
                "installed" => catalog::Category::Installed,
                "updates" => catalog::Category::Updates,
                _ => catalog::Category::Featured,
            };
        }
    }
    catalog::Category::Featured
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let initial = parse_initial_category();
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    app.connect_activate(move |app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        window::StoreWindow::open_with_category(app, initial);
    });
    let empty: [&str; 0] = [];
    if app.run_with_args(&empty) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
