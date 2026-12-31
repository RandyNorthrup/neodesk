// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native Settings window reproduces the Python reference case by case (`tests/conformance/
//! settings_window_cases.json`, made by `tests/conformance/make_settings_window_cases.py`): where a dragged screen
//! lands, how the screens fit the drawing, an item moved up or down, a slider's value as written beside it, and the
//! reply to a page that does not exist.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::fs;
use std::path::Path;

use neodesk_shell::settings::arrangement::{fit, snap};
use neodesk_shell::settings::controls::{Screen, fmt_g};
use neodesk_shell::settings::page::moved;
use neodesk_shell::settings::window::unknown_page;
use serde_json::Value;

fn cases() -> Value {
    let file = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../tests/conformance/settings_window_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn screen(value: &Value) -> Screen {
    let parts = value.as_array().unwrap();
    Screen::simple(
        parts[0].as_str().unwrap().to_owned(),
        parts[1].as_i64().unwrap(),
        parts[2].as_i64().unwrap(),
        parts[3].as_i64().unwrap(),
        parts[4].as_i64().unwrap(),
    )
}

fn screens(value: &Value) -> Vec<Screen> {
    value.as_array().unwrap().iter().map(screen).collect()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_dropped_screen_lands_where_the_reference_put_it() {
    let all = cases();
    let cases = all["snap"].as_array().unwrap();
    assert!(cases.len() > 50);
    for case in cases {
        let drop = case["drop"].as_array().unwrap();
        let landed = snap(
            &screen(&case["moving"]),
            drop[0].as_i64().unwrap(),
            drop[1].as_i64().unwrap(),
            &screens(&case["others"]),
        );
        let expected = case["landed"].as_array().unwrap();
        assert_eq!([landed.0, landed.1], [expected[0].as_i64().unwrap(), expected[1].as_i64().unwrap()], "{case}");
    }
}

#[test]
fn the_screens_fit_the_drawing_as_the_reference_fitted_them() {
    for case in cases()["fit"].as_array().unwrap() {
        let found = fit(&screens(&case["screens"]));
        let expected: Vec<f64> = case["fit"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(vec![found.scale, found.left, found.top], expected, "{case}");
    }
}

#[test]
fn an_item_moves_as_the_reference_moved_it() {
    for case in cases()["moved"].as_array().unwrap() {
        let index = usize::try_from(case["index"].as_u64().unwrap()).unwrap();
        let step = isize::try_from(case["step"].as_i64().unwrap()).unwrap();
        assert_eq!(moved(&strings(&case["items"]), index, step), strings(&case["moved"]), "{case}");
    }
}

#[test]
fn a_slider_value_reads_as_the_reference_wrote_it() {
    for case in cases()["value_text"].as_array().unwrap() {
        let text = format!("{}{}", fmt_g(case["value"].as_f64().unwrap()), case["unit"].as_str().unwrap());
        assert_eq!(text, case["text"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn a_page_that_does_not_exist_is_refused_with_the_reference_words() {
    for case in cases()["unknown_page"].as_array().unwrap() {
        assert_eq!(unknown_page(case["page"].as_str().unwrap()), case["error"].as_str().unwrap());
    }
}
