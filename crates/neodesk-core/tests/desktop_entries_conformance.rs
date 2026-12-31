// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::print_stdout)] // test helpers; the child reports on stdout
//! The native desktop entries list the same apps, names, ids, groups, icons and window-class keys as the Python
//! reference did through GIO, for every environment in `tests/conformance/desktop_entries_cases.json` (made by
//! `tests/conformance/make_desktop_entries_cases.py` from the fixture folders in `tests/fixtures/desktop-entries`).
//!
//! GIO reads the environment once per process, so each environment runs in a fresh process: this test binary
//! itself, running only [`dump_installed_apps_for_the_parent`] with the case's environment.

use std::path::Path;
use std::process::Command;

use gio::prelude::IconExt;
use neodesk_core::desktop_entries;
use serde_json::{Map, Value, json};

const BEGIN: &str = "<<<neodesk-apps";
const END: &str = "neodesk-apps>>>";

fn icon(icon: Option<&gio::Icon>) -> Value {
    icon.and_then(IconExt::to_string).map_or(Value::Null, |text| Value::String(text.to_string()))
}

/// Run by the conformance test below in a fresh process with a case's environment: prints what was found.
#[test]
#[ignore = "runs only as the child process of every_environment_lists_what_the_reference_listed"]
fn dump_installed_apps_for_the_parent() {
    let installed: Vec<Value> = desktop_entries::installed()
        .iter()
        .map(|a| {
            let fields: Vec<Value> = a
                .match_fields()
                .into_iter()
                .map(|(text, weight)| json!([text, neodesk_core::pyrepr::float(weight)]))
                .collect();
            json!({
                "id": a.id, "name": a.name, "generic": a.generic, "description": a.description,
                "keywords": a.keywords, "executable": a.executable, "categories": a.categories,
                "filename": a.filename, "icon": icon(a.icon.as_ref()), "group": a.group(), "match_fields": fields,
            })
        })
        .collect();
    let classes: Map<String, Value> = desktop_entries::by_window_class()
        .into_iter()
        .map(|(key, app)| (key, json!({"name": app.name, "icon": icon(app.icon.as_ref())})))
        .collect();
    println!("{BEGIN}\n{}\n{END}", json!({"installed": installed, "by_window_class": classes}));
}

#[test]
fn every_environment_lists_what_the_reference_listed() {
    let root = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests");
    let fixtures = root.join("fixtures/desktop-entries").canonicalize().unwrap();
    let cases: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("conformance/desktop_entries_cases.json")).unwrap())
            .unwrap();
    let cases = cases.as_array().unwrap();
    assert!(cases.len() >= 8, "every environment has a case");
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let (fixtures_text, tmp_text) =
            (fixtures.to_string_lossy().into_owned(), scratch.path().to_string_lossy().into_owned());
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["dump_installed_apps_for_the_parent", "--exact", "--ignored", "--nocapture", "--test-threads=1"]);
        child.env_clear();
        for (key, value) in case["env"].as_object().unwrap() {
            child.env(key, value.as_str().unwrap().replace("$FIXTURES", &fixtures_text).replace("$TMP", &tmp_text));
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{name}: {stdout}{}", String::from_utf8_lossy(&output.stderr));
        let text = stdout
            .split(BEGIN)
            .nth(1)
            .and_then(|rest| rest.split(END).next())
            .unwrap_or_else(|| panic!("{name}: {stdout}"));
        let found: Value =
            serde_json::from_str(&text.replace(&fixtures_text, "$FIXTURES").replace(&tmp_text, "$TMP")).unwrap();
        assert_eq!(found["installed"], case["installed"], "installed apps in {name}");
        assert_eq!(found["by_window_class"], case["by_window_class"], "window classes in {name}");
    }
}
