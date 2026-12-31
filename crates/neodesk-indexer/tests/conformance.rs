// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failure to read the cases is a failed test
//! The native index lowercases, scores, resolves folders and measures depth exactly as the Python reference did,
//! case by case (`tests/conformance/index_cases.json`, made by `tests/conformance/make_index_cases.py`).

use std::path::Path;

use neodesk_core::config::{Config, Value};
use neodesk_indexer::{store, walker};
use serde_json::Value as Json;

fn cases() -> Json {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/index_cases.json");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn text(json: &Json) -> &str {
    json.as_str().unwrap_or_else(|| panic!("not a string: {json}"))
}

fn strings(json: &Json) -> Vec<String> {
    json.as_array().unwrap().iter().map(|v| text(v).to_owned()).collect()
}

#[test]
fn names_are_lowercased_as_the_index_column_holds_them() {
    let all = cases();
    let lower = all["lower"].as_array().unwrap();
    assert_ne!(lower.len(), 0, "there are cases");
    for case in lower {
        assert_eq!(store::lower(text(&case["name"])), text(&case["lower"]), "{case}");
    }
}

#[test]
fn names_score_as_the_launcher_ranks_them() {
    let all = cases();
    for case in all["score"].as_array().unwrap() {
        let lowered = store::lower(text(&case["query"]));
        let words = store::words(&lowered);
        assert_eq!(words, strings(&case["words"]), "{case}");
        let got = store::score(text(&case["name"]), &words, &words.join(" "));
        let expected = case["score"].as_f64().unwrap();
        assert!((got - expected).abs() < f64::EPSILON, "{case}: got {got}");
    }
}

#[test]
fn configured_folders_become_the_same_roots_and_exclusions() {
    let all = cases();
    for case in all["folders"].as_array().unwrap() {
        let cfg = Config::default()
            .with_value("search", "indexed_folders", &Value::List(strings(&case["indexed"])))
            .and_then(|c| c.with_value("search", "excluded_folders", &Value::List(strings(&case["excluded"]))))
            .unwrap();
        let rules = walker::rules_from(&cfg, Path::new(text(&case["home"]))).unwrap();
        assert_eq!(rules.roots, strings(&case["roots"]), "{case}");
        let mut excluded = rules.excluded.clone();
        excluded.sort();
        assert_eq!(excluded, strings(&case["out"]), "{case}");
    }
}

#[test]
fn depths_count_the_folders_below_the_root() {
    let all = cases();
    for case in all["depth"].as_array().unwrap() {
        let entry = walker::make_entry(text(&case["path"]), false, 0.0, text(&case["root"]));
        assert_eq!(entry.depth, case["depth"].as_i64().unwrap(), "{case}");
    }
}
