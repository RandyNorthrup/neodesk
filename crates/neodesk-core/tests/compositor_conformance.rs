// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failure to read the cases is a failed test
//! The native compositor backend reads Hyprland, talks to it and writes NeoDesk's Hyprland settings exactly as the
//! Python reference did, case by case (`tests/conformance/compositor_cases.json`, made by
//! `tests/conformance/make_compositor_cases.py`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use neodesk_core::compositor::hyprland::{self, Hyprland};
use neodesk_core::compositor::hyprland_settings::{self as hs, Bind, Gesture, HyprSettings, Store};
use neodesk_core::compositor::{Backend, CompositorError, Mode, Monitor, Window};
use neodesk_core::{paths, pyrepr};
use serde_json::{Map, Value, json};

fn cases() -> Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/compositor_cases.json");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap_or_else(|| panic!("not a list: {value}"))
}

type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// hyprctl answering one recorded text; the calls are kept.
fn fake(answer: &str) -> (Hyprland, Calls) {
    let calls: Calls = Arc::default();
    let (answer, kept) = (answer.to_owned(), Arc::clone(&calls));
    let backend = Hyprland::new(Box::new(move |args: &[String]| {
        kept.lock().unwrap().push(args.to_vec());
        Ok(answer.clone())
    }));
    (backend, calls)
}

fn mode_json(mode: &Mode) -> Value {
    json!([mode.width, mode.height, pyrepr::float(mode.refresh_hz)])
}

fn monitor_json(m: &Monitor) -> Value {
    let (width, height) = m.logical_size();
    json!({
        "name": m.name,
        "description": m.description,
        "mode": mode_json(&m.mode),
        "available_modes": m.available_modes.iter().map(mode_json).collect::<Vec<_>>(),
        "x": m.x,
        "y": m.y,
        "scale": pyrepr::float(m.scale),
        "transform": m.transform,
        "focused": m.focused,
        "enabled": m.enabled,
        "vrr": m.vrr,
        "mirror_of": m.mirror_of,
        "logical_size": [width, height],
    })
}

fn window_json(w: &Window) -> Value {
    json!([w.address, w.stable_id, w.wm_class, w.initial_class, w.title, w.workspace])
}

/// The reference's error, word for word, or (where it quoted the JSON decoder) the part before the decoder's own.
fn assert_error(err: &CompositorError, case: &Value, what: &str) {
    match (case.get("error"), case.get("error_prefix")) {
        (Some(expected), _) => assert_eq!(err.0, s(expected), "{what}"),
        (None, Some(prefix)) => assert!(err.0.starts_with(s(prefix)), "{what}: {err}"),
        _ => panic!("{what}: the native core failed where the reference did not: {err} vs {case}"),
    }
}

#[test]
fn monitors_are_read_as_the_reference_read_them() {
    for case in list(&cases()["monitors"]) {
        let text = s(&case["text"]);
        match hyprland::parse_monitors(text) {
            Ok(found) => assert_eq!(Value::Array(found.iter().map(monitor_json).collect()), case["monitors"], "{text}"),
            Err(err) => assert_error(&err, case, text),
        }
        let (backend, calls) = fake(text);
        match backend.focused_monitor() {
            Ok(monitor) => assert_eq!(monitor.name, s(&case["focused"]["name"]), "{text}"),
            Err(err) => assert_error(&err, &case["focused"], text),
        }
        assert_eq!(*calls.lock().unwrap(), [["-j", "monitors", "all"]]);
    }
}

#[test]
fn modes_are_read_as_the_reference_read_them() {
    for case in list(&cases()["modes"]) {
        match hyprland::parse_mode(s(&case["text"])) {
            Ok(mode) => assert_eq!(mode_json(&mode), case["mode"], "{case}"),
            Err(err) => assert_eq!(err.0, s(&case["error"]), "{case}"),
        }
    }
}

#[test]
fn windows_are_read_and_ordered_as_the_reference_did() {
    for case in list(&cases()["windows"]) {
        let text = s(&case["text"]);
        let (backend, calls) = fake(text);
        match backend.windows() {
            Ok(found) => assert_eq!(Value::Array(found.iter().map(window_json).collect()), case["windows"], "{text}"),
            Err(err) => assert_error(&err, case, text),
        }
        assert_eq!(*calls.lock().unwrap(), [["-j", "clients"]]);
    }
}

#[test]
fn every_request_sends_and_judges_the_answer_as_the_reference_did() {
    for case in list(&cases()["requests"]) {
        let (backend, calls) = fake(s(&case["answer"]));
        let arg = s(&case["arg"]);
        let outcome = match s(&case["call"]) {
            "focus" => backend.focus_window(&Window {
                address: arg.to_owned(),
                stable_id: String::new(),
                wm_class: String::new(),
                initial_class: String::new(),
                title: String::new(),
                workspace: String::new(),
                blocked: false,
            }),
            "eval" => backend.eval_lua(arg),
            "reload" => backend.reload(),
            _ => backend.exit_session(),
        };
        match outcome {
            Ok(()) => assert!(case.get("ok").is_some(), "{case}"),
            Err(err) => assert_eq!(err.0, s(&case["error"]), "{case}"),
        }
        assert_eq!(json!(*calls.lock().unwrap()), case["calls"], "{case}");
    }
}

#[test]
fn options_are_read_as_the_reference_read_them() {
    for case in list(&cases()["options"]) {
        let (backend, calls) = fake(s(&case["text"]));
        assert_eq!(backend.option("input:kb_layout").unwrap_or(Value::Null), case["value"], "{case}");
        assert_eq!(json!(*calls.lock().unwrap()), case["calls"]);
    }
}

#[test]
fn lua_literals_are_written_as_the_reference_wrote_them() {
    for case in list(&cases()["lua"]) {
        let value = &case["value"];
        match (hs::lua(value, 0), hs::lua(value, 1)) {
            (Ok(top), Ok(nested)) => {
                assert_eq!(top, s(&case["lua"]), "{value}");
                assert_eq!(nested, s(&case["lua1"]), "{value}");
            }
            (Err(err), _) => assert_eq!(err.to_string(), s(&case["error"]), "{value}"),
            (Ok(_), Err(err)) => panic!("{value}: {err}"),
        }
    }
}

fn binds(value: &Value) -> Vec<Bind> {
    list(value)
        .iter()
        .map(|b| Bind { keys: s(&b[0]).to_owned(), command: s(&b[1]).to_owned(), release: b[2].as_bool().unwrap() })
        .collect()
}

fn gestures(value: &Value) -> Vec<Gesture> {
    list(value)
        .iter()
        .map(|g| Gesture {
            fingers: g[0].as_i64().unwrap(),
            direction: s(&g[1]).to_owned(),
            action: s(&g[2]).to_owned(),
        })
        .collect()
}

fn settings_from(json: &Value) -> HyprSettings {
    HyprSettings {
        config: json["config"].as_object().unwrap().clone(),
        monitors: json["monitors"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_object().unwrap().clone()))
            .collect(),
        env: json["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect(),
        binds: binds(&json["binds"]),
        unbinds: list(&json["unbinds"]).iter().map(|k| s(k).to_owned()).collect(),
        shortcuts: binds(&json["shortcuts"]),
        gestures: gestures(&json["gestures"]),
    }
}

fn settings_json(settings: &HyprSettings) -> Value {
    let bind = |b: &Bind| json!([b.keys, b.command, b.release]);
    json!({
        "config": settings.config,
        "monitors": settings.monitors.iter().map(|(k, v)| (k.clone(), Value::Object(v.clone()))).collect::<Map<_, _>>(),
        "env": settings.env,
        "binds": settings.binds.iter().map(bind).collect::<Vec<_>>(),
        "unbinds": settings.unbinds,
        "shortcuts": settings.shortcuts.iter().map(bind).collect::<Vec<_>>(),
        "gestures": settings.gestures.iter().map(|g| json!([g.fingers, g.direction, g.action])).collect::<Vec<_>>(),
    })
}

#[test]
fn the_settings_file_is_rendered_as_the_reference_rendered_it() {
    for case in list(&cases()["renders"]) {
        assert_eq!(settings_from(&case["settings"]).render().unwrap(), s(&case["lua"]));
    }
}

fn dirs_in(root: &Path) -> paths::XdgDirs {
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), root.join("home").to_string_lossy().into_owned()),
        ("XDG_RUNTIME_DIR".to_owned(), root.join("run").to_string_lossy().into_owned()),
    ]
    .into();
    paths::resolve_from(&environ).unwrap()
}

#[test]
fn state_files_are_read_back_as_the_reference_read_them() {
    for case in list(&cases()["states"]) {
        let scratch = tempfile::tempdir().unwrap();
        let dirs = dirs_in(scratch.path());
        std::fs::create_dir_all(dirs.state_dir()).unwrap();
        std::fs::write(dirs.state_dir().join(hs::STATE_FILE), s(&case["text"])).unwrap();
        let store = Store::new(dirs, Box::new(|_| Ok(())), Box::new(|| Ok(())));
        assert_eq!(settings_json(&store.settings), case["settings"], "{}", s(&case["text"]));
    }
}

fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    let root_text = root.to_string_lossy().into_owned();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                found.insert(rel, std::fs::read_to_string(&path).unwrap().replace(&root_text, "$ROOT"));
            }
        }
    }
    found
}

fn store_with(dirs: &paths::XdgDirs, applied: &Arc<Mutex<Vec<String>>>, reloads: &Arc<Mutex<usize>>) -> Store {
    let (applied, reloads) = (Arc::clone(applied), Arc::clone(reloads));
    Store::new(
        dirs.clone(),
        Box::new(move |code: &str| {
            applied.lock().unwrap().push(code.to_owned());
            Ok(())
        }),
        Box::new(move || {
            *reloads.lock().unwrap() += 1;
            Ok(())
        }),
    )
}

#[test]
fn settings_changes_leave_the_references_files_and_apply_the_same_lua() {
    for (name, scenario) in cases()["store"].as_object().unwrap() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let root_text = root.to_string_lossy().into_owned();
        let dirs = dirs_in(root);
        if let Some(text) = scenario["hyprland_lua"].as_str() {
            std::fs::create_dir_all(dirs.config_home.join("hypr")).unwrap();
            std::fs::write(dirs.config_home.join("hypr/hyprland.lua"), text).unwrap();
        }
        let (applied, reloads): (Arc<Mutex<Vec<String>>>, Arc<Mutex<usize>>) = Default::default();
        let mut store = store_with(&dirs, &applied, &reloads);
        for (i, (op, expected)) in list(&scenario["ops"]).iter().zip(list(&scenario["results"])).enumerate() {
            let what = format!("{name} step {i}: {op}");
            applied.lock().unwrap().clear();
            *reloads.lock().unwrap() = 0;
            let outcome = match s(&op["op"]) {
                "set_option" => {
                    let path: Vec<&str> = list(&op["path"]).iter().map(s).collect();
                    store.set_option(&path, op["value"].clone())
                }
                "set_monitor" => store.set_monitor(s(&op["name"]), op["fields"].as_object().unwrap().clone()),
                "set_env" => store.set_env(s(&op["name"]), s(&op["value"])),
                "set_binds" => store.set_binds(binds(&op["binds"])),
                "set_shortcuts" => {
                    let unbinds: Vec<String> = list(&op["unbinds"]).iter().map(|k| s(k).to_owned()).collect();
                    store.set_shortcuts(binds(&op["binds"]), &unbinds)
                }
                "set_gestures" => store.set_gestures(gestures(&op["gestures"])),
                "refuse" => {
                    store.set_apply_now(Box::new(|code: &str| {
                        Err(CompositorError(format!("Hyprland rejected the change: {code}")))
                    }));
                    Ok(())
                }
                _ => Ok(()),
            };
            if s(&op["op"]) == "reopen" {
                store = store_with(&dirs, &applied, &reloads);
            }
            match (outcome, expected.get("error")) {
                (Ok(()), None) => {}
                (Err(err), Some(message)) => {
                    assert_eq!(err.to_string().replace(&root_text, "$ROOT"), s(message), "{what}");
                }
                (got, _) => panic!("{what}: disagree: {got:?} vs {expected}"),
            }
            assert_eq!(json!(*applied.lock().unwrap()), expected["applied"], "applied: {what}");
            assert_eq!(json!(*reloads.lock().unwrap()), expected["reloads"], "reloads: {what}");
            assert_eq!(settings_json(&store.settings), expected["settings"], "settings: {what}");
            let files: BTreeMap<String, String> =
                expected["files"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect();
            assert_eq!(tree(root), files, "files: {what}");
        }
    }
}
