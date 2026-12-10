// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-compat` CLI & frosted-glass GTK 4 Windows App Installer / Game Library entrypoint.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use gio::prelude::*;
use neodesk_compat::{
    discover_games, inspect_file, inspection_to_json, launch_installed_app, list_installed_apps,
    uninstall_installed_app, window,
};
use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::recipes;
use neodesk_core::paths;

const APP_ID: &str = "org.neodesk.Compat";

fn write_stdout(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn write_stderr(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dirs = match paths::resolve() {
        Ok(d) => d,
        Err(err) => {
            write_stderr(&format!("neodesk-compat: XDG path error: {err}"));
            return ExitCode::FAILURE;
        }
    };

    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["-h" | "--help"] => {
            write_stdout(
                "Usage: neodesk-compat [FILE.exe|FILE.msi|FILE.lnk] | [--inspect FILE | --list | --games | --caps | --recipes | --launch APP_ID | --uninstall APP_ID]",
            );
            return ExitCode::SUCCESS;
        }
        ["--inspect" | "inspect", file] => match inspect_file(std::path::Path::new(file)) {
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
        ["--list" | "list"] => {
            let apps = list_installed_apps(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&apps) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
        ["--games" | "games"] => {
            let games = discover_games(&dirs);
            if let Ok(json) = serde_json::to_string_pretty(&games) {
                write_stdout(&json);
            }
            return ExitCode::SUCCESS;
        }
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
        ["--launch" | "launch", app_id] => match launch_installed_app(&dirs, app_id) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        ["--uninstall" | "uninstall", app_id] => match uninstall_installed_app(&dirs, app_id) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                write_stderr(&format!("neodesk-compat: {err}"));
                return ExitCode::FAILURE;
            }
        },
        _ => {}
    }

    let target_file = args.first().map(PathBuf::from);
    let app = gtk::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| {
        window::open_window(app, dirs.clone(), target_file.clone());
    });
    let empty: [&str; 0] = [];
    let code = app.run_with_args(&empty);
    if code == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
