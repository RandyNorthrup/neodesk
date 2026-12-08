// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-comp` CLI entrypoint.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use neodesk_comp::{BackendKind, CompConfig, backend};

fn parse_args(args: &[String]) -> Result<Option<CompConfig>, String> {
    let mut cfg = CompConfig::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--auto" => cfg.backend = BackendKind::Auto,
            "--headless" => cfg.backend = BackendKind::Headless,
            "--nested" => cfg.backend = BackendKind::Nested,
            "--drm" => cfg.backend = BackendKind::Drm,
            "--width" => {
                let raw = iter.next().ok_or("--width requires a value")?;
                cfg.width = raw.parse::<i32>().map_err(|_| format!("invalid --width '{raw}'"))?.max(320);
            }
            "--height" => {
                let raw = iter.next().ok_or("--height requires a value")?;
                cfg.height = raw.parse::<i32>().map_err(|_| format!("invalid --height '{raw}'"))?.max(240);
            }
            "--scale" => {
                let raw = iter.next().ok_or("--scale requires a value")?;
                let parsed = raw.parse::<f64>().map_err(|_| format!("invalid --scale '{raw}'"))?;
                if !parsed.is_finite() || parsed <= 0.0 || parsed > 4.0 {
                    return Err(format!("--scale must be within (0, 4], got '{raw}'"));
                }
                cfg.scale = parsed;
            }
            "--socket" => {
                let raw = iter.next().ok_or("--socket requires a Wayland socket name")?;
                cfg.wayland_socket = Some(raw.clone());
            }
            "--ipc-socket" => {
                let raw = iter.next().ok_or("--ipc-socket requires a path")?;
                cfg.ipc_socket = Some(PathBuf::from(raw));
            }
            "--events-socket" => {
                let raw = iter.next().ok_or("--events-socket requires a path")?;
                cfg.events_socket = Some(PathBuf::from(raw));
            }
            "--exec" => {
                cfg.startup_command = iter.cloned().collect();
                break;
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }
    Ok(Some(cfg))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(None) => {
            let _ = std::io::Write::write_all(
                &mut std::io::stdout(),
                b"Usage: neodesk-comp [--auto | --drm | --nested | --headless] [--width W] [--height H] [--scale S] [--socket NAME] [--ipc-socket PATH] [--events-socket PATH] [--exec CMD...]\n",
            );
            ExitCode::SUCCESS
        }
        Ok(Some(cfg)) => match backend::run(&cfg) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("neodesk-comp: {err}\n").as_bytes());
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("neodesk-comp: {err}\n").as_bytes());
            ExitCode::from(2)
        }
    }
}
