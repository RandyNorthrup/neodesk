// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native power menu reproduces the Python reference case by case (`tests/conformance/power_menu_cases.json`,
//! made by `tests/conformance/make_power_menu_cases.py`): the menu after every key, fcft's load flags, fonts'
//! metrics, glyphs, kerning and shaped runs, the window's size and pixels at several scales and themes, and the rows
//! under the pointer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use neodesk_core::theme::model::builtin;
use neodesk_shell::power_menu::font::{self, Font, Glyph};
use neodesk_shell::power_menu::model::{self, Menu, Modifiers};
use neodesk_shell::power_menu::native::Settings;
use neodesk_shell::power_menu::render::{self, Output, Renderer, Rgba};
use serde_json::{Value, json};

fn cases() -> &'static Value {
    static CASES: OnceLock<Value> = OnceLock::new();
    CASES.get_or_init(|| {
        let file = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../../tests/conformance/power_menu_cases.json");
        serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
    })
}

fn sha(bytes: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes).unwrap().to_string()
}

fn modifiers(text: &str) -> Modifiers {
    Modifiers { ctrl: text.contains("ctrl"), alt: text.contains("alt"), shift: text.contains("shift") }
}

fn state(menu: &Menu) -> Value {
    json!({
        "text": menu.text(),
        "cursor": menu.cursor,
        "selected": u64::try_from(menu.selected).unwrap(),
        "matches": menu.matches.iter().map(|m| json!([m.entry.title, m.spans.iter().map(|(s, l)| json!([s, l])).collect::<Vec<_>>()])).collect::<Vec<_>>(),
        "choice": menu.choice,
    })
}

fn outcome(found: model::Outcome) -> &'static str {
    match found {
        model::Outcome::Open => "open",
        model::Outcome::Cancelled => "cancelled",
        model::Outcome::Chosen => "chosen",
    }
}

fn press_all(menu: &mut Menu, keys: &Value) -> Vec<Value> {
    keys.as_array()
        .unwrap()
        .iter()
        .map(|key| {
            let key = key.as_array().unwrap();
            let (name, mods, text) = (key[0].as_str().unwrap(), key[1].as_str().unwrap(), key[2].as_str().unwrap());
            let found = model::press(menu, name, modifiers(mods), text);
            let mut step = state(menu);
            step.as_object_mut().unwrap().insert("outcome".to_owned(), json!(outcome(found)));
            step
        })
        .collect()
}

#[test]
fn every_key_leaves_the_menu_as_the_reference_did() {
    for case in cases()["model"].as_array().unwrap() {
        let mut menu = Menu::default();
        let steps = press_all(&mut menu, &case["keys"]);
        for (seen, expected) in steps.iter().zip(case["steps"].as_array().unwrap()) {
            let mut expected = expected.clone();
            let outcome = expected.as_object_mut().unwrap().remove("outcome").unwrap();
            let mut seen = seen.clone();
            let seen_outcome = seen.as_object_mut().unwrap().remove("outcome").unwrap();
            assert_eq!((seen, seen_outcome), (expected, outcome), "keys {}", case["keys"]);
        }
    }
}

#[test]
fn the_search_finds_and_orders_lines_as_the_reference_does() {
    for case in cases()["search"].as_array().unwrap() {
        let entries: Vec<model::Entry> = case["lines"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, title)| model::Entry { index, title: title.as_str().unwrap().to_owned() })
            .collect();
        let found: Vec<Value> = model::search(&entries, case["search"].as_str().unwrap())
            .iter()
            .map(|m| json!([m.entry.title, m.spans.iter().map(|(s, l)| json!([s, l])).collect::<Vec<_>>()]))
            .collect();
        assert_eq!(json!(found), case["matches"], "{} in {}", case["search"], case["lines"]);
    }
}

struct Table<'a>(&'a Value);

impl Settings for Table<'_> {
    fn boolean(&self, key: &str) -> Option<bool> {
        self.0["booleans"].get(key).and_then(Value::as_bool)
    }

    fn integer(&self, key: &str) -> Option<i64> {
        self.0["integers"].get(key).and_then(Value::as_i64)
    }
}

#[test]
fn the_load_flags_follow_fcft_for_every_setting() {
    for case in cases()["flags"].as_array().unwrap() {
        let (flags, render, antialias) = font::load_flags(&Table(case));
        assert_eq!(
            json!([flags, render, antialias]),
            json!([case["flags"], case["render"], case["antialias"]]),
            "{case}"
        );
    }
}

fn glyph(found: Option<&Glyph>) -> Value {
    found.map_or(Value::Null, |g| {
        json!({
            "x": g.x, "y": g.y, "width": g.width, "height": g.height, "advance": g.advance, "cluster": g.cluster,
            "mask": g.mask.as_ref().map(|m| sha(&m.pixels())),
        })
    })
}

#[test]
fn fonts_are_found_measured_and_drawn_as_fcft_does() {
    for case in cases()["fonts"].as_array().unwrap() {
        let family = case["family"].as_str().unwrap();
        let loaded = Font::new(family, case["points"].as_f64().unwrap(), case["dpi"].as_f64().unwrap()).unwrap();
        let m = loaded.metrics;
        let what = format!("{family} {} {}", case["points"], case["dpi"]);
        assert_eq!(
            json!([m.height, m.ascent, m.descent, m.max_advance, m.underline_position, m.underline_thickness]),
            case["metrics"],
            "{what}"
        );
        let primary = loaded.primary();
        assert_eq!(json!([primary.load_flags, primary.render_mode]), case["flags"], "{what}");
        for (text, expected) in case["chars"].as_object().unwrap() {
            let c = text.chars().next().unwrap();
            assert_eq!(glyph(loaded.char(u32::from(c)).as_deref()), *expected, "{what}: {c:?}");
        }
        for (pair, expected) in case["kerning"].as_object().unwrap() {
            let chars: Vec<u32> = pair.chars().map(u32::from).collect();
            assert_eq!(json!(loaded.kerning(chars[0], chars[1])), *expected, "{what}: {pair}");
        }
        for (text, expected) in case["runs"].as_object().unwrap() {
            let run: Vec<Value> = loaded.run(text).iter().map(|g| glyph(Some(g))).collect();
            assert_eq!(json!(run), *expected, "{what}: {text:?}");
        }
    }
}

#[test]
fn the_font_size_follows_dpi_aware_auto() {
    for case in cases()["outputs"].as_array().unwrap() {
        let outputs: Vec<Output> = case["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                let v: Vec<i32> =
                    o.as_array().unwrap().iter().map(|n| i32::try_from(n.as_i64().unwrap()).unwrap()).collect();
                Output { scale: v[0], width_px: v[1], height_px: v[2], width_mm: v[3], height_mm: v[4] }
            })
            .collect();
        let (points, dpi) = render::font_size(&outputs, case["scale"].as_f64().unwrap());
        assert_eq!(json!([points, dpi]), case["size"], "{case}");
    }
}

#[test]
fn the_colours_move_with_the_theme_and_premultiply_as_fuzzel_does() {
    for case in cases()["colours"].as_array().unwrap() {
        let theme = builtin(case["theme"].as_str().unwrap()).unwrap();
        let colors = render::themed(Some(&theme));
        let named: HashMap<&str, Rgba> = HashMap::from([
            ("background", colors.background),
            ("text", colors.text),
            ("prompt", colors.prompt),
            ("input", colors.input),
            ("match", colors.matched),
            ("selection", colors.selection),
            ("selection_text", colors.selection_text),
            ("selection_match", colors.selection_match),
            ("border", colors.border),
        ]);
        for (name, expected) in case["colors"].as_object().unwrap() {
            let rgba = named[name.as_str()];
            let p = rgba.pixman();
            assert_eq!(json!([rgba.0, [p.red, p.green, p.blue, p.alpha]]), *expected, "{} {name}", case["theme"]);
        }
    }
}

const DRAWN: [(&str, &str); 11] = [
    ("open", "[]"),
    ("lo", r#"[["l","","l"],["o","","o"]]"#),
    ("down-down", r#"[["Down","",""],["Down","",""]]"#),
    ("wrapped", r#"[["Down","",""],["Down","",""],["Down","",""],["x","","x"],["BackSpace","",""]]"#),
    ("no-match", r#"[["z","","z"],["z","","z"]]"#),
    ("long", ""),
    ("longer", ""),
    ("cursor-home", r#"[["d","","d"],["o","","o"],["Home","",""]]"#),
    ("cursor-middle", ""),
    ("unicode", ""),
    ("last", r#"[["End","ctrl",""]]"#),
];

fn typed(text: &str) -> Value {
    json!(text.chars().map(|c| json!([c.to_string(), "", c.to_string()])).collect::<Vec<_>>())
}

fn keys_for(name: &str, written: &str) -> Value {
    match name {
        "long" => typed("restartrestartlock"),
        "longer" => typed("restart restart lock shut down AVAVAV"),
        "unicode" => typed("Δx\u{1d49c}"),
        "cursor-middle" => {
            let mut keys = typed("restartrestartlock").as_array().unwrap().clone();
            keys.push(json!(["Home", "", ""]));
            keys.extend(std::iter::repeat_n(json!(["Right", "", ""]), 9));
            json!(keys)
        }
        _ => serde_json::from_str(written).unwrap(),
    }
}

#[test]
fn the_window_is_drawn_pixel_for_pixel_as_the_reference_draws_it() {
    for case in cases()["render"].as_array().unwrap() {
        let theme = builtin(case["theme"].as_str().unwrap()).unwrap();
        let scale = case["scale"].as_f64().unwrap();
        let renderer = Renderer::new(scale, render::font_size(&[], scale), render::themed(Some(&theme))).unwrap();
        let what = format!("{} at {scale}", case["theme"]);
        assert_eq!(json!([renderer.width, renderer.height]), case["size"], "{what}");
        let (w, h) = renderer.logical_size();
        assert_eq!(json!([w, h]), case["logical"], "{what}");
        assert_eq!(json!(renderer.row_height), case["row_height"], "{what}");
        for (name, written) in DRAWN {
            let mut menu = Menu::default();
            press_all(&mut menu, &keys_for(name, written));
            let image = renderer.render(&menu).unwrap();
            let expected = &case["drawn"][name];
            assert_eq!(json!(image.stride()), expected["stride"], "{what}: {name}");
            assert_eq!(json!(sha(&image.pixels())), expected["pixels"], "{what}: {name}");
            assert_eq!(json!(renderer.input_offset.get()), expected["input_offset"], "{what}: {name}");
        }
        for (at, expected) in case["rows"].as_object().unwrap() {
            let v: Vec<i32> = at.split(',').map(|n| n.parse().unwrap()).collect();
            let row = renderer.row_at(v[0], v[1], usize::try_from(v[2]).unwrap()).map(|r| u64::try_from(r).unwrap());
            assert_eq!(json!(row), *expected, "{what}: row at {at}");
        }
    }
}
