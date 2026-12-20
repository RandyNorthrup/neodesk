// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::print_stdout, clippy::print_stderr)] // a test tool: it answers its driver on standard output
//! The glass audit's measurement from the command line (`tests/ui/glass.py` runs it; never installed):
//!
//! ```text
//! glass_measure BLOCK COVERED REST_PATTERN REST_WHITE REST_BLACK STATE_PATTERN STATE_WHITE STATE_BLACK
//! ```
//!
//! COVERED: the share of the wallpaper a pixel must hide to count as drawn on (see the crate's description).
//!
//! Six binary PPM screenshots (as grim writes them). It prints `COLUMNS ROWS BLOCK`, then one line per block, row by
//! row: coverage, resting coverage, changed share, cross sum, detail sum, blurred-and-uncovered share (see the crate's
//! description).

use std::process::ExitCode;

use neodesk_test_glass::{Shot, measure};

const USAGE: &str =
    "usage: glass_measure BLOCK COVERED REST_PATTERN REST_WHITE REST_BLACK STATE_PATTERN STATE_WHITE STATE_BLACK";
const ARGS: usize = 8;

fn run(args: &[String]) -> Result<(), String> {
    if args.len() != ARGS {
        return Err(USAGE.to_owned());
    }
    let block: usize = args[0].parse().map_err(|_| format!("BLOCK {:?}: a whole number of pixels", args[0]))?;
    let covered: f64 = args[1].parse().map_err(|_| format!("COVERED {:?}: a share from 0 to 1", args[1]))?;
    let mut shots = Vec::with_capacity(ARGS - 2);
    for path in &args[2..] {
        let data = std::fs::read(path).map_err(|err| format!("{path}: {err}"))?;
        shots.push(Shot::from_ppm(&data).map_err(|err| format!("{path}: {err}"))?);
    }
    let (columns, rows, blocks) =
        measure(block, covered, [&shots[0], &shots[1], &shots[2]], [&shots[3], &shots[4], &shots[5]])
            .map_err(|e| e.to_string())?;
    println!("{columns} {rows} {block}");
    for b in blocks {
        println!(
            "{:.4} {:.4} {:.4} {:.1} {:.1} {:.4}",
            b.coverage, b.rest_coverage, b.changed, b.cross, b.detail, b.blurred_bare
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("glass_measure: {why}");
            ExitCode::FAILURE
        }
    }
}
