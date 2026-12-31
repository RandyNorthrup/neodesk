// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failure to read the cases is a failed test
//! The native theme engine renders, adopts, rejects and computes exactly as the Python reference did, case by case
//! (`tests/conformance/theme_cases.json`, made by `tests/conformance/make_theme_cases.py`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use neodesk_core::theme::apply::{self, CommandResult};
use neodesk_core::theme::model::{self, Rgb, Theme};
use neodesk_core::theme::render::{icons, kitty, neodesk_css};
use neodesk_core::theme::{literals, templates};
use neodesk_core::{paths, pyrepr};
use serde_json::Value;

fn cases() -> Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/theme_cases.json");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap_or_else(|| panic!("not a list: {value}"))
}

fn theme(key: &str) -> Theme {
    model::builtin(key).unwrap_or_else(|e| panic!("{e}"))
}

fn rgb(hex: &str) -> Rgb {
    Rgb::parse(hex).unwrap_or_else(|e| panic!("{e}"))
}

/// `{"output": …}` or `{"error": …}` as the reference left it, against what the native code made.
fn assert_outcome<E: std::fmt::Display>(got: Result<String, E>, expected: &Value, what: &str) {
    match (got, expected.get("output"), expected.get("error")) {
        (Ok(text), Some(output), None) => assert_eq!(text, s(output), "{what}"),
        (Err(err), None, Some(error)) => assert_eq!(err.to_string(), s(error), "{what}"),
        (got, _, _) => panic!(
            "{what}: the reference and the native core disagree: {:?} vs {expected}",
            got.map_err(|e| e.to_string())
        ),
    }
}

#[test]
fn the_built_in_themes_have_the_references_tokens_and_names() {
    let all = cases();
    let themes = list(&all["themes"]);
    assert_eq!(themes.len(), 5);
    for case in themes {
        let theme = theme(s(&case["key"]));
        assert_eq!(theme.name, s(&case["name"]));
        let tokens: Vec<Value> =
            theme.tokens().iter().map(|(name, colour)| serde_json::json!([name, colour.hex()])).collect();
        assert_eq!(&tokens, list(&case["tokens"]), "{}", theme.key);
    }
    assert_eq!(model::builtin("pink").map_err(|e| e.0), Err(s(&all["unknown_theme"]).to_owned()));
}

#[test]
fn theme_files_are_read_or_rejected_as_the_reference_did() {
    for case in list(&cases()["theme_files"]) {
        let text = s(&case["text"]);
        match (model::parse("t", text), case.get("error")) {
            (Ok(theme), None) => {
                assert_eq!(theme.name, s(&case["name"]));
                let tokens: Vec<Value> =
                    theme.tokens().iter().map(|(name, colour)| serde_json::json!([name, colour.hex()])).collect();
                assert_eq!(&tokens, list(&case["tokens"]));
            }
            (Err(err), Some(expected)) if s(expected).ends_with("not valid TOML") => {
                assert!(err.0.starts_with(s(expected)), "{text:?}: {err}");
            }
            (Err(err), Some(expected)) => assert_eq!(err.0, s(expected), "{text:?}"),
            (got, _) => panic!("{text:?}: disagree: {got:?} vs {case}"),
        }
    }
}

#[test]
fn colour_maths_and_float_formatting_match_to_the_last_digit() {
    let all = cases();
    let maths = &all["maths"];
    for case in list(&maths["mix"]) {
        let [a, b, amount, result] = s(case).split(' ').collect::<Vec<_>>()[..] else { panic!("{case}") };
        let amount: f64 = amount.parse().unwrap();
        assert_eq!(rgb(a).mix(rgb(b), amount).hex(), result, "{case}");
    }
    for case in list(&maths["luminance"]) {
        let [colour, luminance] = s(case).split(' ').collect::<Vec<_>>()[..] else { panic!("{case}") };
        assert_eq!(pyrepr::float(rgb(colour).luminance()), luminance, "{case}");
    }
    for case in list(&maths["contrast"]) {
        let [a, b, ratio] = s(case).split(' ').collect::<Vec<_>>()[..] else { panic!("{case}") };
        assert_eq!(pyrepr::float(model::contrast(rgb(a), rgb(b))), ratio, "{case}");
    }
    for case in list(&maths["floats"]) {
        let value: f64 = s(&case[0]).parse().unwrap();
        assert_eq!(pyrepr::format_g(value), s(&case[1]), "format({value}, 'g')");
        assert_eq!(pyrepr::float(pyrepr::round_digits(value, 3)), s(&case[2]), "round({value}, 3)");
    }
}

#[test]
fn every_renderer_writes_the_references_bytes_for_every_theme() {
    let all = cases();
    let renders = list(&all["renders"]);
    assert_eq!(renders.len(), 5 * (10 + 7), "every renderer for every theme, and the glass variants");
    for case in renders {
        let theme = theme(s(&case["theme"]));
        let renderer = s(&case["renderer"]);
        let output = match (renderer, case.get("glass")) {
            ("neodesk.css", Some(glass)) => {
                let opacity = glass[0].as_f64().unwrap();
                let (blur, radius) = (glass[1].as_u64().unwrap(), glass[2].as_u64().unwrap());
                neodesk_css::render(&theme, opacity, u32::try_from(blur).unwrap(), u32::try_from(radius).unwrap())
            }
            ("neodesk.css", None) => neodesk_css::render_default(&theme),
            ("kitty-theme.conf", None) => kitty::render(&theme),
            ("waybar-colors.css", None) => literals::css_definitions(&theme),
            ("hyprland-colors.lua", None) => literals::lua_table(&theme),
            (template, None) => {
                let text = templates::packaged(template).unwrap_or_else(|| panic!("no template {template}"));
                literals::render_template(text, &theme).unwrap_or_else(|e| panic!("{template}: {e}"))
            }
            (other, Some(_)) => panic!("unexpected glass case for {other}"),
        };
        assert_eq!(output, s(&case["output"]), "{renderer} for {}", theme.key);
    }
}

#[test]
fn every_users_file_is_adopted_and_rendered_back_as_the_reference_did() {
    let all = cases();
    let sources = all["sources"].as_object().unwrap();
    for case in list(&all["adoptions"]) {
        let text = s(&sources[s(&case["source"])]);
        let theme = theme(s(&case["theme"]));
        let what = format!("{} adopted with {}", s(&case["source"]), theme.key);
        let template = literals::adopt_template(text, &theme).unwrap();
        assert_eq!(template, s(&case["template"]), "template: {what}");
        assert_eq!(literals::adopt_css(text, &theme).unwrap(), s(&case["css"]), "css: {what}");
        assert_eq!(literals::adopt_lua(text, &theme).unwrap(), s(&case["lua"]), "lua: {what}");
        for (other, expected) in case["rendered"].as_object().unwrap() {
            assert_outcome(literals::render_template(&template, &self::theme(other)), expected, &what);
        }
    }
}

#[test]
fn placeholders_render_or_are_rejected_as_the_reference_did() {
    for case in list(&cases()["placeholders"]) {
        let template = s(&case["template"]);
        let names: Vec<Value> = literals::placeholders(template).unwrap().into_iter().map(Value::String).collect();
        assert_eq!(&names, list(&case["placeholders"]), "{template}");
        for (key, expected) in case["rendered"].as_object().unwrap() {
            assert_outcome(literals::render_template(template, &theme(key)), expected, template);
        }
    }
}

#[test]
fn folder_icons_are_recoloured_as_the_reference_did() {
    let all = cases();
    for case in list(&all["icons"]["recolour"]) {
        let got = icons::recolour(s(&case["svg"]), s(&case["size"]), &theme(s(&case["theme"]))).unwrap();
        assert_eq!(got.as_deref(), case["output"].as_str(), "{case}");
    }
    for case in list(&all["icons"]["variants"]) {
        assert_eq!(icons::is_colour_variant(s(&case[0])), case[1].as_bool().unwrap(), "{case}");
    }
}

/// What the reference's test runner did: records commands, remembers gsettings values, pkexec exits as told.
#[derive(Default)]
struct Fake {
    calls: Vec<Vec<String>>,
    settings: BTreeMap<String, String>,
    sddm_exit: i32,
}

fn fake_runner(fake: &Arc<Mutex<Fake>>) -> apply::Runner {
    let fake = Arc::clone(fake);
    Box::new(move |argv: &[String], _timeout_s: u64| {
        let mut fake = fake.lock().unwrap();
        fake.calls.push(argv.to_vec());
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        match words[..] {
            ["gsettings", "get", _, key] => {
                CommandResult { code: 0, out: format!("'{}'", fake.settings.get(key).cloned().unwrap_or_default()) }
            }
            ["gsettings", "set", _, key, value] => {
                fake.settings.insert(key.to_owned(), value.to_owned());
                CommandResult { code: 0, out: String::new() }
            }
            [apply::PKEXEC, ..] => CommandResult {
                code: fake.sddm_exit,
                out: if fake.sddm_exit == 0 { String::new() } else { "dismissed".to_owned() },
            },
            _ => CommandResult { code: 0, out: String::new() },
        }
    })
}

/// Every file (its text, or `hex:` bytes when not UTF-8), symlink and empty folder under `root`.
fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.clone());
            if path.is_dir() && !path.is_symlink() {
                walk(&path, found);
            }
        }
    }
    let mut paths = Vec::new();
    walk(root, &mut paths);
    let root_text = root.to_string_lossy().into_owned();
    let mut found = BTreeMap::new();
    for path in paths {
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        if path.is_symlink() {
            found.insert(rel, format!("-> {}", std::fs::read_link(&path).unwrap().display()));
        } else if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8(bytes.clone()).map_or_else(
                |_| bytes.iter().fold("hex:".to_owned(), |hex, b| hex + &format!("{b:02x}")),
                |text| text.replace(&root_text, "$ROOT"),
            );
            found.insert(rel, text);
        } else if std::fs::read_dir(&path).unwrap().next().is_none() {
            found.insert(format!("{rel}/"), String::new());
        }
    }
    found
}

fn strings(value: &Value) -> Vec<String> {
    list(value).iter().map(|v| s(v).to_owned()).collect()
}

fn hex_bytes(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn whole_apply_and_restore_runs_leave_the_references_files_commands_and_state() {
    let all = cases();
    for (name, scenario) in all["apply"].as_object().unwrap() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        for (rel, text) in scenario["setup"]["files"].as_object().unwrap() {
            std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(rel), s(text)).unwrap();
        }
        for (rel, target) in scenario["setup"]["links"].as_object().unwrap() {
            std::os::unix::fs::symlink(s(target), root.join(rel)).unwrap();
        }
        std::fs::create_dir_all(root.join("home")).unwrap();
        let environ: HashMap<String, String> = [
            ("HOME".to_owned(), root.join("home").to_string_lossy().into_owned()),
            ("XDG_RUNTIME_DIR".to_owned(), root.join("run").to_string_lossy().into_owned()),
        ]
        .into();
        let dirs = paths::resolve_from(&environ).unwrap();
        let fake = Arc::new(Mutex::new(Fake {
            settings: [("gtk-theme", "RoseGold"), ("icon-theme", "RoseGold")]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .into(),
            ..Fake::default()
        }));
        let root_text = root.to_string_lossy().into_owned();
        for (i, (step, expected)) in list(&scenario["steps"]).iter().zip(list(&scenario["results"])).enumerate() {
            let what = format!("{name} step {i}");
            {
                let mut fake = fake.lock().unwrap();
                fake.calls.clear();
                fake.sddm_exit = i32::try_from(step.get("sddm_exit").and_then(Value::as_i64).unwrap_or(0)).unwrap();
            }
            if let Some(rel) = step.get("write").or_else(|| step.get("write_bytes")) {
                let target = root.join(s(rel));
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                let bytes = step.get("text").map_or_else(|| hex_bytes(s(&step["hex"])), |t| s(t).as_bytes().to_vec());
                std::fs::write(target, bytes).unwrap();
                continue;
            }
            let icons =
                if step.get("icons").and_then(Value::as_str) == Some("absent") { "absent" } else { "Papirus-Dark" };
            let mut ctx = apply::Context::new(dirs.clone(), apply::load_state(&dirs).unwrap());
            ctx.runner = Some(fake_runner(&fake));
            ctx.icon_source = root.join(icons);
            let report = if step.get("restore").is_some() {
                apply::restore(&mut ctx).unwrap()
            } else {
                let theme = theme(s(&step["apply"]));
                let surfaces = strings(&step["surfaces"]);
                apply::apply_theme(&theme, &surfaces, &mut ctx, &self::theme(s(&step["adopt_with"]))).unwrap()
            };
            assert_eq!(report.done, strings(&expected["done"]), "done: {what}");
            let failed: Vec<Vec<String>> =
                report.failed.iter().map(|(n, why)| vec![n.clone(), why.replace(&root_text, "$ROOT")]).collect();
            let expected_failed: Vec<Vec<String>> = list(&expected["failed"]).iter().map(strings).collect();
            assert_eq!(failed, expected_failed, "failed: {what}");
            let fake = fake.lock().unwrap();
            let calls: Vec<Vec<String>> = list(&expected["calls"]).iter().map(strings).collect();
            assert_eq!(fake.calls, calls, "commands: {what}");
            let settings: BTreeMap<String, String> =
                expected["settings"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect();
            assert_eq!(fake.settings, settings, "gsettings: {what}");
            let files: BTreeMap<String, String> =
                expected["tree"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect();
            let got = tree(root);
            for (path, text) in &files {
                assert_eq!(got.get(path), Some(text), "{path}: {what}");
            }
            assert_eq!(got.keys().collect::<Vec<_>>(), files.keys().collect::<Vec<_>>(), "files: {what}");
        }
    }
}
