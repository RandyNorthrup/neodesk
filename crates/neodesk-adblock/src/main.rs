// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-adblock`: the ad blocker's service and its weekly list update, both started by systemd.

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use neodesk_adblock::{service, update};
use neodesk_core::adblock::Files;

const EXIT_USAGE: u8 = 2;
const USAGE: &str = "usage: neodesk-adblock serve [ROOT] | update [ROOT [SOURCE]]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["serve"] => service::serve(Files::default()),
        ["serve", root] => service::serve(Files::below(Path::new(root))),
        ["update"] => run_update(&Files::default(), update::SOURCE),
        ["update", root] => run_update(&Files::below(Path::new(root)), update::SOURCE),
        ["update", root, source] => run_update(&Files::below(Path::new(root)), source),
        _ => {
            let _ = writeln!(io::stderr().lock(), "{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "neodesk-adblock: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_update(files: &Files, source: &str) -> Result<(), String> {
    let names = update::run(files, source)?;
    let _ = writeln!(io::stdout().lock(), "the block list has {names} names");
    Ok(())
}
