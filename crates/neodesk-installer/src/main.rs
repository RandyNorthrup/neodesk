// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-installer`: Sand frosted-glass NeoDesk OS bare-metal installer entrypoint.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use gio::prelude::*;
use neodesk_installer::disk::{
    InstallTarget, ResizablePartition, demo_resizable_partitions, demo_targets, parse_lsblk_targets,
    parse_resizable_partitions,
};
use neodesk_installer::window::{self, WindowOptions};

const APP_ID: &str = "org.neodesk.Installer";

fn write_stdout(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn write_stderr(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn discover_live_storage() -> Result<(Vec<InstallTarget>, Vec<ResizablePartition>), String> {
    let output = Command::new("/usr/bin/lsblk")
        .args([
            "--json",
            "--bytes",
            "--output",
            "NAME,PATH,SIZE,TYPE,MODEL,TRAN,FSTYPE,FSUSED,MOUNTPOINT,MOUNTPOINTS,LABEL,PARTLABEL,PARTTYPE",
        ])
        .output()
        .map_err(|err| format!("run lsblk: {err}"))?;
    if !output.status.success() {
        return Err(format!("lsblk failed with status {}", output.status));
    }
    let text = String::from_utf8(output.stdout).map_err(|err| format!("lsblk UTF-8: {err}"))?;
    Ok((parse_lsblk_targets(&text)?, parse_resizable_partitions(&text)?))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        write_stdout(
            "Usage: neodesk-installer [--demo] [--demo-out DIR] [--initial-kb LAYOUT] [--initial-tz TIMEZONE] [--plan-json]",
        );
        return ExitCode::SUCCESS;
    }

    let demo_mode = args.iter().any(|a| a == "--demo");
    let demo_recovery_root = args.windows(2).find(|w| w[0] == "--demo-out").map(|w| PathBuf::from(&w[1]));
    let initial_kb = args.windows(2).find(|w| w[0] == "--initial-kb").map(|w| w[1].clone());
    let initial_tz = args.windows(2).find(|w| w[0] == "--initial-tz").map(|w| w[1].clone());

    let (targets, resizable_partitions) = if demo_mode {
        (demo_targets(), demo_resizable_partitions())
    } else {
        match discover_live_storage() {
            Ok(found) => found,
            Err(err) => {
                write_stderr(&format!("neodesk-installer: {err}"));
                return ExitCode::FAILURE;
            }
        }
    };

    if args.iter().any(|a| a == "--plan-json") {
        if let Ok(json) = serde_json::to_string_pretty(&targets) {
            write_stdout(&json);
        }
        return ExitCode::SUCCESS;
    }

    let opts = WindowOptions { demo_mode, demo_recovery_root, initial_kb, initial_tz, targets, resizable_partitions };
    let app = gtk::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| {
        window::open_window(app, opts.clone());
    });
    let empty: [&str; 0] = [];
    if app.run_with_args(&empty) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
