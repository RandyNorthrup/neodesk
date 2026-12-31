// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native window switcher reproduces the Python reference case by case (`tests/conformance/switcher_cases.json`,
//! made by `tests/conformance/make_switcher_cases.py`): names and labels, filtering, the screen, the views' sizes,
//! the capture width and the arrows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use gio::prelude::*;
use neodesk_core::compositor::{Mode, Monitor, Window};
use neodesk_core::desktop_entries::WindowApp;
use neodesk_shell::switcher::model::{self, Area, Entry};
use serde_json::{Value, json};

fn cases() -> Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/switcher_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

/// The reference's app table (`APPS` in the case maker).
fn apps() -> HashMap<String, WindowApp> {
    let table: [(&str, &str, Option<&str>); 6] = [
        ("firefox", "Firefox", Some("firefox")),
        ("org.gnome.nautilus", "Files", Some("org.gnome.Nautilus")),
        ("nautilus", "Files", Some("org.gnome.Nautilus")),
        ("google-chrome", "Google Chrome", Some("google-chrome")),
        ("brave-browser", "Brave", None),
        ("notesapp", "Notes", None),
    ];
    table
        .into_iter()
        .map(|(key, name, icon)| {
            let icon = icon.map(|i| gio::ThemedIcon::new(i).upcast::<gio::Icon>());
            (key.to_owned(), WindowApp { id: format!("{key}.desktop"), name: name.to_owned(), icon })
        })
        .collect()
}

fn window(fields: &Value) -> Window {
    let f: Vec<String> = fields.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
    Window {
        address: f[0].clone(),
        stable_id: f[1].clone(),
        wm_class: f[2].clone(),
        initial_class: f[3].clone(),
        title: f[4].clone(),
        workspace: f[5].clone(),
        blocked: false,
    }
}

fn entries(all: &Value) -> Vec<Entry> {
    let apps = apps();
    all["entries"].as_array().unwrap().iter().map(|c| model::entry_of(&window(&c["window"]), &apps)).collect()
}

#[test]
fn windows_are_named_and_labelled_as_the_reference_did() {
    let all = cases();
    for (case, entry) in all["entries"].as_array().unwrap().iter().zip(entries(&all)) {
        let icon = entry.icon.as_ref().and_then(IconExt::to_string).map(|s| s.to_string());
        let seen = json!({
            "window": case["window"], "app_name": entry.app_name, "icon": icon, "workspace": entry.workspace,
            "special": entry.special, "search": entry.search,
        });
        assert_eq!(seen, *case);
    }
}

#[test]
fn typed_words_leave_the_windows_they_left() {
    let all = cases();
    let entries = entries(&all);
    for case in all["matching"].as_array().unwrap() {
        assert_eq!(json!(model::matching(&entries, case["text"].as_str().unwrap())), case["shown"], "{case}");
    }
    for case in all["initial"].as_array().unwrap() {
        let n = usize::try_from(case["count"].as_u64().unwrap()).unwrap();
        assert_eq!(json!(model::initial_selection(&entries[..n])), case["selected"], "{case}");
    }
}

#[test]
fn the_screen_and_the_views_are_sized_as_the_reference_sized_them() {
    let all = cases();
    for case in all["screens"].as_array().unwrap() {
        let monitor = case["monitor"].as_array().map(|m| Monitor {
            name: "M".to_owned(),
            description: String::new(),
            mode: Mode { width: m[0].as_i64().unwrap(), height: m[1].as_i64().unwrap(), refresh_hz: 60.0 },
            available_modes: Vec::new(),
            x: 0,
            y: 0,
            scale: m[2].as_f64().unwrap(),
            transform: m[3].as_i64().unwrap(),
            focused: true,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: false,
        });
        let (w, h, s) = model::screen_of(monitor.as_ref());
        assert_eq!(json!([w, h, s]), case["screen"], "{case}");
    }
    for case in all["sizes"].as_array().unwrap() {
        let a: Vec<f64> = case["area"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let c: Vec<f64> = case["chrome"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let area = Area { width: a[0], height: a[1], aspect: a[2] };
        let chrome = (c[0], c[1]);
        let count = usize::try_from(case["count"].as_u64().unwrap()).unwrap();
        let (columns, w, h) = model::grid(count, area, chrome, area.width * model::MAX_SCREEN_FRACTION);
        assert_eq!(json!([columns, w, h]), case["grid"], "{case}");
        let (pw, ph, sw, sh) = model::gallery(count, area, chrome, (c[0] / 2.0, c[1] / 3.0), area.width * 0.72);
        assert_eq!(json!([pw, ph, sw, sh]), case["gallery"], "{case}");
        let list = model::list_thumb(count, area, (c[0] / 2.0, c[1] / 4.0), chrome);
        assert_eq!(json!(list), case["list"], "{case}");
    }
    for case in all["captures"].as_array().unwrap() {
        let width = model::capture_width(
            case["preview"].as_i64().unwrap(),
            case["screen"].as_f64().unwrap(),
            case["scale"].as_f64().unwrap(),
        );
        assert_eq!(json!(width), case["width"], "{case}");
    }
}

#[test]
fn the_arrows_move_as_the_reference_moved() {
    for case in cases()["moves"].as_array().unwrap() {
        let index = case["index"].as_i64().map(|i| usize::try_from(i).unwrap_or(usize::MAX));
        let step = case["step"].as_array().unwrap();
        let to = model::move_selection(
            index,
            usize::try_from(case["count"].as_u64().unwrap()).unwrap(),
            (step[0].as_i64().unwrap(), step[1].as_i64().unwrap()),
            case["columns"].as_i64(),
        );
        assert_eq!(json!(to), case["to"], "{case}");
    }
}
