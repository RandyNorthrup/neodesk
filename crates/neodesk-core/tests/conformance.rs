// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failure to read the cases is a failed test
//! The native config reads, rejects and writes exactly as the cases say (`tests/conformance/config_cases.json`).
//! The cases were generated from the Python reference until it was removed (2026-12-11); since then they are
//! reviewed by hand, and keys added after it (`[compositor]`) have hand-written cases derived from the schema.

use std::path::{Path, PathBuf};

use neodesk_core::config::{self, Value};

fn cases() -> serde_json::Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/config_cases.json");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn value_of(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) if n.is_i64() => Value::Int(n.as_i64().unwrap_or_default()),
        serde_json::Value::Number(n) => Value::Float(n.as_f64().unwrap_or_default()),
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(items) => {
            Value::List(items.iter().map(|i| i.as_str().unwrap_or_default().to_owned()).collect())
        }
        other => panic!("unexpected value {other}"),
    }
}

/// The native reading of `text` matches the reference's `expected` outcome (as the desktop reads it, or strictly).
fn read_as_the_reference(text: &str, path: &Path, strict: bool, expected: &serde_json::Value) {
    match (config::read(text, path, strict), expected.get("render"), expected.get("error")) {
        (Ok(parsed), Some(rendered), None) => {
            assert_eq!(config::render(&parsed.config), rendered.as_str().unwrap_or_default(), "rendering {text:?}");
            let warnings: Vec<&str> =
                expected["warnings"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str).collect();
            assert_eq!(parsed.warnings, warnings, "the warnings reading {text:?} (strict: {strict})");
            if strict {
                assert_eq!(config::parse_strict(text, path), Ok(parsed.config), "parse_strict reads {text:?} the same");
            } else {
                assert_eq!(config::parse(text, path), Ok(parsed.config), "parse reads {text:?} the same");
            }
        }
        (Err(err), None, Some(message)) => {
            let message = message.as_str().unwrap_or_default();
            if message.ends_with("not valid TOML") {
                assert!(err.0.starts_with(message), "{text:?}: {err}");
            } else {
                assert_eq!(err.0, message, "rejecting {text:?} (strict: {strict})");
            }
        }
        (got, _, _) => panic!("{text:?}: the reference and the native core disagree: {got:?} vs {expected}"),
    }
}

#[test]
fn every_file_is_read_rendered_or_rejected_as_the_reference_did() {
    let all = cases();
    let path = PathBuf::from(all["path"].as_str().unwrap_or_default());
    let mut settled = 0;
    for case in all["cases"].as_array().into_iter().flatten() {
        let text = case["text"].as_str().unwrap_or_default();
        read_as_the_reference(text, &path, false, case);
        read_as_the_reference(text, &path, true, &case["strict"]);
        settled += usize::from(case["warnings"].as_array().is_some_and(|w| !w.is_empty()));
    }
    assert!(settled > 0, "the cases include values read as their raised minimum");
}

#[test]
fn every_change_is_validated_and_rendered_as_the_reference_did() {
    for edit in cases()["edits"].as_array().into_iter().flatten() {
        let (section, key) = (edit["section"].as_str().unwrap_or_default(), edit["key"].as_str().unwrap_or_default());
        let changed = config::Config::default().with_value(section, key, &value_of(&edit["value"]));
        match (changed, edit.get("render"), edit.get("error")) {
            (Ok(config), Some(expected), None) => {
                assert_eq!(config::render(&config), expected.as_str().unwrap_or_default());
            }
            (Err(err), None, Some(expected)) => assert_eq!(err.0, expected.as_str().unwrap_or_default()),
            (got, _, _) => panic!("{section}.{key}: disagree: {got:?} vs {edit}"),
        }
    }
}

#[test]
fn a_missing_file_is_created_with_the_defaults_and_read_back() {
    let scratch = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let file = scratch.path().join("neodesk/config.toml");
    assert_eq!(config::load(&file), Ok(config::Config::default()));
    let written = std::fs::read_to_string(&file).unwrap_or_default();
    assert_eq!(written, config::render(&config::Config::default()));
    assert_eq!(config::load(&file), Ok(config::Config::default()));
}

#[test]
fn folders_expand_from_home_or_must_be_absolute() {
    let home = Path::new("/home/u");
    assert_eq!(config::expand_home("~", home), Ok(PathBuf::from("/home/u")));
    assert_eq!(config::expand_home("~/Music", home), Ok(PathBuf::from("/home/u/Music")));
    assert_eq!(config::expand_home("/data", home), Ok(PathBuf::from("/data")));
    assert_eq!(
        config::expand_home("data", home).map_err(|e| e.0),
        Err("folder 'data' must be absolute or start with ~".to_owned())
    );
}
