// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! How long ordering a folder of 10 000 items by name takes (`sorting::order`), with the machine's load beside it:
//! a timing counts only on an idle machine (load ≤ 1.5, AGENTS.md).
//!
//! `cargo run --release -p neodesk-explorer-core --example sort_timing`

use std::io::Write;
use std::time::Instant;

use neodesk_explorer_core::options::{SortDirection, SortOption};
use neodesk_explorer_core::sorting::{self, SortSettings, Sortable};

const ITEMS: usize = 10_000;
const ROUNDS: usize = 5;
const STEMS: [&str; 8] = ["IMG_", "Report ", "report-", "notes", "Résumé", "Data_", "zeta", "Ωmega"];
const EXTENSIONS: [&str; 5] = ["", ".txt", ".JPG", ".tar.gz", ".md"];

struct Item {
    name: String,
    folder: bool,
    kind: String,
}

impl Sortable for Item {
    fn name(&self) -> &str {
        &self.name
    }
    fn is_file_like(&self) -> bool {
        !self.folder
    }
    fn date_modified(&self) -> i64 {
        0
    }
    fn date_created(&self) -> i64 {
        0
    }
    fn item_type(&self) -> &str {
        &self.kind
    }
    fn size(&self) -> i64 {
        0
    }
    fn path(&self) -> &str {
        &self.name
    }
    fn original_folder(&self) -> Option<&str> {
        None
    }
    fn date_deleted(&self) -> Option<i64> {
        None
    }
    fn first_tag(&self) -> Option<&str> {
        None
    }
}

fn main() {
    // A fixed pseudo-random spread of names (a linear congruential generator: the same folder every run).
    let mut seed: u64 = 2026;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(seed >> 33).unwrap_or(0) % below
    };
    let items: Vec<Item> = (0..ITEMS)
        .map(|_| Item {
            name: format!("{}{}{}", STEMS[next(STEMS.len())], next(5000), EXTENSIONS[next(EXTENSIONS.len())]),
            folder: next(10) == 0,
            kind: String::new(),
        })
        .collect();
    let settings = SortSettings {
        option: SortOption::Name,
        direction: SortDirection::Ascending,
        alongside: false,
        files_first: false,
    };
    let mut best = f64::MAX;
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let order = sorting::order(&items, settings);
        best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(order);
    }
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load = load.split_whitespace().next().unwrap_or("unknown");
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{ITEMS} items by name: best of {ROUNDS} {best:.1} ms (load {load})");
}
