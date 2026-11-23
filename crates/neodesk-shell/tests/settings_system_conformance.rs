//! The native Settings system pages reproduce the Python reference case by case
//! (`tests/conformance/settings_system_cases.json`, made by `tests/conformance/make_settings_system_cases.py`):
//! monitor fields and changes (with the generated Lua), night light and hypridle files and commands, systemd-style
//! configuration reading, battery texts, faillock values and labels, mako's blocks, keyboard layouts and the
//! shortcut editor step by step, the manual time's instant in several zones, locale facts and finger names.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use neodesk_core::compositor::hyprland_settings::Store;
use neodesk_core::compositor::{Mode, Monitor};
use neodesk_core::config::NotificationsConfig;
use neodesk_shell::settings::controls::{Res, SettingError};
use neodesk_shell::settings::interface::{Interface, SCHEMA};
use neodesk_shell::settings::system::backends::datetime::{self as dtb, DateTime, DateTimeBackend};
use neodesk_shell::settings::system::backends::display::{self as dsp, Display, NightLight, Sunset};
use neodesk_shell::settings::system::backends::fingerprint::finger_name;
use neodesk_shell::settings::system::backends::idle::{self as idl, Idle, IdleSettings};
use neodesk_shell::settings::system::backends::keyboard::{self as kb, Keyboard, Shortcut};
use neodesk_shell::settings::system::backends::localtime::{TZDIR, Zone};
use neodesk_shell::settings::system::backends::notifications::{self as nt, Notifications};
use neodesk_shell::settings::system::backends::power::Battery;
use neodesk_shell::settings::system::backends::{LazyBus, Light, effective};
use neodesk_shell::settings::system::pages::datetime::parse;
use neodesk_shell::settings::system::pages::keyboard::{KeyboardPage, parse_new};
use neodesk_shell::settings::system::pages::{display as display_page, lock, power};
use neodesk_shell::settings::tools::{Helper, Runner};
use serde_json::{Map, Value, json};

fn cases() -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/settings_system_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn int(value: &Value) -> i64 {
    value.as_i64().unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn optional(value: &Value) -> Option<&str> {
    value.as_str()
}

fn strings(value: &Value) -> Vec<String> {
    list(value).iter().map(|v| text(v).to_owned()).collect()
}

fn pairs(map: &Map<String, Value>) -> Value {
    Value::Array(map.iter().map(|(k, v)| json!([k, v])).collect())
}

fn fields(value: &Value) -> Map<String, Value> {
    list(value).iter().map(|pair| (text(&pair[0]).to_owned(), pair[1].clone())).collect()
}

fn options(found: &[(String, String)]) -> Value {
    Value::Array(found.iter().map(|(v, l)| json!([v, l])).collect())
}

fn mode(value: &Value) -> Mode {
    Mode { width: int(&value[0]), height: int(&value[1]), refresh_hz: value[2].as_f64().unwrap() }
}

fn monitor(value: &Value) -> Monitor {
    Monitor {
        name: text(&value["name"]).to_owned(),
        description: text(&value["description"]).to_owned(),
        mode: mode(&value["mode"]),
        available_modes: list(&value["modes"]).iter().map(mode).collect(),
        x: int(&value["x"]),
        y: int(&value["y"]),
        scale: value["scale"].as_f64().unwrap(),
        transform: int(&value["transform"]),
        focused: value["focused"].as_bool().unwrap(),
        enabled: value["enabled"].as_bool().unwrap(),
        vrr: value["vrr"].as_bool().unwrap(),
        mirror_of: value["mirror"].as_str().map(str::to_owned),
    }
}

struct NoLight;

impl Light for NoLight {
    fn device(&self) -> Option<PathBuf> {
        None
    }

    fn percent(&self) -> Option<i64> {
        None
    }

    fn set_percent(&self, _percent: f64) -> Res<()> {
        Err(SettingError::new("this light cannot be adjusted"))
    }
}

/// A Hyprland settings store in `root` recording the Lua applied and the reloads.
struct Hypr {
    store: Rc<RefCell<Store>>,
    applied: Arc<Mutex<Vec<String>>>,
    reloads: Arc<Mutex<usize>>,
}

fn hypr(root: &Path, user_lua: &str) -> Hypr {
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), root.join("home").display().to_string()),
        ("XDG_RUNTIME_DIR".to_owned(), root.join("run").display().to_string()),
    ]
    .into_iter()
    .collect();
    let dirs = neodesk_core::paths::resolve_from(&environ).unwrap();
    fs::create_dir_all(dirs.config_home.join("hypr")).unwrap();
    fs::write(dirs.config_home.join("hypr").join("hyprland.lua"), user_lua).unwrap();
    let (applied, reloads) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
    let (recording, counting) = (Arc::clone(&applied), Arc::clone(&reloads));
    let store = Store::new(
        dirs,
        Box::new(move |code| {
            recording.lock().unwrap().push(code.to_owned());
            Ok(())
        }),
        Box::new(move || {
            *counting.lock().unwrap() += 1;
            Ok(())
        }),
    );
    Hypr { store: Rc::new(RefCell::new(store)), applied, reloads }
}

fn lua(store: &Store) -> Value {
    fs::read_to_string(store.lua_path()).map_or(Value::Null, Value::String)
}

fn outcome<T>(result: Res<T>) -> Value {
    match result {
        Ok(_) => Value::Null,
        Err(err) => Value::String(err.0),
    }
}

/// A runner recording its commands; `failing` names the program that fails.
fn recorder(failing: Option<&'static str>) -> (Runner, Rc<RefCell<Vec<Vec<String>>>>) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&calls);
    let run: Runner = Rc::new(move |args: &[&str]| {
        seen.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
        if failing == args.first().copied() {
            return Err(SettingError(format!("{} failed", args[0])));
        }
        Ok(String::new())
    });
    (run, calls)
}

fn read_or_null(path: &Path) -> Value {
    fs::read_to_string(path).map_or(Value::Null, Value::String)
}

#[test]
fn mode_strings_and_menus_match() {
    let all = cases();
    for case in list(&all["mode_text"]) {
        let found = dsp::mode_text(int(&case["width"]), int(&case["height"]), case["hz"].as_f64().unwrap());
        assert_eq!(found, text(&case["text"]), "{case}");
    }
    for case in list(&all["choices"]) {
        let m = monitor(&case["monitor"]);
        assert_eq!(pairs(&dsp::fields_of(&m)), case["fields"], "{case}");
        assert_eq!(options(&display_page::resolutions(&m)), case["resolutions"], "{case}");
        assert_eq!(display_page::resolution(&m), text(&case["resolution"]), "{case}");
        assert_eq!(options(&display_page::rates(&m)), case["rates"], "{case}");
    }
}

#[test]
fn monitor_changes_are_checked_applied_in_order_and_reverted() {
    let all = cases();
    for case in list(&all["change"]) {
        let scratch = tempfile::tempdir().unwrap();
        let hypr = hypr(scratch.path(), "");
        let monitors: Vec<Monitor> = list(&case["monitors"]).iter().map(monitor).collect();
        let calls: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        let (seen, store) = (Rc::clone(&calls), Rc::clone(&hypr.store));
        let display = Display::new(
            Box::new(move || Ok(monitors.clone())),
            Box::new(move |name, fields| {
                seen.borrow_mut().push(json!([name, pairs(&fields)]));
                store.borrow_mut().set_monitor(name, fields).map_err(|err| err.to_string())
            }),
            Box::new(NoLight),
        );
        let result = display.change(text(&case["name"]), &fields(&case["changes"]));
        match result {
            Err(err) => {
                assert_eq!(Some(err.0.as_str()), optional(&case["error"]), "{case}");
                assert!(calls.borrow().is_empty(), "nothing applied: {case}");
            }
            Ok(change) => {
                assert!(case["error"].is_null(), "{case}");
                assert_eq!(calls.borrow().last().unwrap(), &case["applied"], "{case}");
                assert_eq!(pairs(&change.previous), case["previous"], "{case}");
                assert_eq!(hypr.applied.lock().unwrap().last().unwrap(), text(&case["eval"]), "{case}");
                assert_eq!(lua(&hypr.store.borrow()), case["lua"], "{case}");
                display.revert(&change).unwrap();
                assert_eq!(calls.borrow().last().unwrap(), &case["reverted"], "{case}");
                assert_eq!(lua(&hypr.store.borrow()), case["reverted_lua"], "{case}");
            }
        }
    }
}

fn night(value: &Value) -> NightLight {
    NightLight {
        enabled: value["enabled"].as_bool().unwrap(),
        temperature: int(&value["temperature"]),
        start: text(&value["start"]).to_owned(),
        end: text(&value["end"]).to_owned(),
    }
}

#[test]
fn the_night_light_schedule_reads_and_writes_as_the_reference() {
    let all = cases();
    for case in list(&all["sunset"]["read"]) {
        assert_eq!(dsp::read_text(text(&case["text"])), night(&case["light"]), "{case}");
    }
    for case in list(&all["sunset"]["write"]) {
        let scratch = tempfile::tempdir().unwrap();
        let (run, calls) = recorder(None);
        let sunset = Sunset::new(scratch.path(), run);
        if let Some(existing) = optional(&case["existing"]) {
            fs::create_dir_all(sunset.path.parent().unwrap()).unwrap();
            fs::write(&sunset.path, existing).unwrap();
        }
        let backup = PathBuf::from(format!("{}{}", sunset.path.display(), dsp::SUNSET_BACKUP));
        for step in list(&case["steps"]) {
            calls.borrow_mut().clear();
            assert_eq!(outcome(sunset.write(&night(&step["light"]))), step["error"], "{step}");
            assert_eq!(read_or_null(&sunset.path), step["file"], "{step}");
            assert_eq!(read_or_null(&backup), step["backup"], "{step}");
            assert_eq!(json!(*calls.borrow()), step["commands"], "{step}");
        }
    }
}

fn idle_settings(value: &Value) -> IdleSettings {
    IdleSettings {
        lock_minutes: int(&value["lock_minutes"]),
        screen_off_minutes: int(&value["screen_off_minutes"]),
        sleep_minutes: int(&value["sleep_minutes"]),
        lock_on_suspend: value["lock_on_suspend"].as_bool().unwrap(),
    }
}

#[test]
fn hypridle_files_render_parse_and_write_as_the_reference() {
    let all = cases();
    let idle_cases = &all["idle"];
    for case in list(&idle_cases["render"]) {
        assert_eq!(idl::render(&idle_settings(&case["settings"])), text(&case["text"]), "{case}");
    }
    for case in list(&idle_cases["parse"]) {
        assert_eq!(idl::parse(text(&case["text"])), idle_settings(&case["settings"]), "{case}");
    }
    for case in list(&idle_cases["read"]) {
        let scratch = tempfile::tempdir().unwrap();
        let idle = Idle::new(scratch.path(), recorder(None).0);
        if let Some(file) = optional(&case["file"]) {
            fs::create_dir_all(idle.path.parent().unwrap()).unwrap();
            fs::write(&idle.path, file).unwrap();
        }
        assert_eq!(idle.read().unwrap(), idle_settings(&case["settings"]), "{case}");
    }
    for case in list(&idle_cases["write"]) {
        let scratch = tempfile::tempdir().unwrap();
        let failing = case["pkill_fails"].as_bool().unwrap().then_some("pkill");
        let (run, calls) = recorder(failing);
        let idle = Idle::new(scratch.path(), run);
        if let Some(existing) = optional(&case["existing"]) {
            fs::create_dir_all(idle.path.parent().unwrap()).unwrap();
            fs::write(&idle.path, existing).unwrap();
        }
        let backup = PathBuf::from(format!("{}{}", idle.path.display(), idl::BACKUP_SUFFIX));
        for step in list(&case["steps"]) {
            calls.borrow_mut().clear();
            assert_eq!(outcome(idle.write(&idle_settings(&step["settings"]))), step["error"], "{step}");
            assert_eq!(read_or_null(&idle.path), step["file"], "{step}");
            assert_eq!(read_or_null(&backup), step["backup"], "{step}");
            assert_eq!(json!(*calls.borrow()), step["commands"], "{step}");
            assert_eq!(idle.read().unwrap(), idle_settings(&step["read"]), "{step}");
        }
    }
}

#[test]
fn configuration_files_are_read_in_systemds_order() {
    for case in list(&cases()["effective"]) {
        let scratch = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        for entry in list(&case["entries"]) {
            let path = scratch.path().join(text(&entry["path"]));
            if let Some(dir) = entry["dir"].as_object() {
                fs::create_dir(&path).unwrap();
                for (name, content) in dir {
                    match content.as_str() {
                        Some(content) => fs::write(path.join(name), content).unwrap(),
                        None => fs::write(path.join(name), b"HandleLidSwitch=\xff\n").unwrap(),
                    }
                }
            } else if let Some(content) = entry["text"].as_str() {
                fs::write(&path, content).unwrap();
            }
            files.push(path);
        }
        for pair in list(&case["values"]) {
            assert_eq!(effective(&files, text(&pair[0])).as_deref(), optional(&pair[1]), "{case} {pair}");
        }
    }
}

#[test]
fn battery_texts_and_menus_match() {
    let all = cases();
    for case in list(&all["battery"]) {
        let battery = case["battery"].as_object().map(|b| Battery {
            percent: b["percent"].as_f64().unwrap(),
            state: text(&b["state"]).to_owned(),
            minutes_left: b["minutes_left"].as_i64(),
            health: b["health"].as_f64(),
        });
        assert_eq!(power::battery_text(battery.as_ref()), text(&case["text"]), "{case}");
        assert_eq!(power::health_text(battery.as_ref()), text(&case["health"]), "{case}");
    }
    assert_eq!(options(&power::minute_options()), all["labels"]["minute_options"]);
    for case in list(&all["labels"]["with_current"]) {
        let labels: &[(&str, &str)] =
            if text(&case["labels"]) == "action" { &power::ACTION_LABELS } else { &power::CRITICAL_LABELS };
        assert_eq!(options(&power::with_current(labels, text(&case["current"]))), case["options"], "{case}");
    }
}

#[test]
fn lockout_values_labels_and_finger_names_match() {
    let all = cases();
    for case in list(&all["lock"]["faillock"]) {
        let scratch = tempfile::tempdir().unwrap();
        let conf = scratch.path().join("faillock.conf");
        if let Some(content) = optional(&case["text"]) {
            fs::write(&conf, content).unwrap();
        }
        let (deny, unlock) = lock::faillock_values(&conf);
        assert_eq!(json!([deny, unlock]), case["values"], "{case}");
    }
    for case in list(&all["lock"]["lockout_label"]) {
        assert_eq!(lock::lockout_label(int(&case["seconds"])), text(&case["label"]), "{case}");
    }
    for case in list(&all["lock"]["attempts_label"]) {
        assert_eq!(lock::attempts_label(int(&case["count"])), text(&case["label"]), "{case}");
    }
    for case in list(&all["lock"]["finger_name"]) {
        assert_eq!(finger_name(text(&case["finger"])), text(&case["name"]), "{case}");
    }
}

fn notifications_config(value: &Value) -> NotificationsConfig {
    NotificationsConfig {
        position: text(&value["position"]).to_owned(),
        timeout_seconds: int(&value["timeout_seconds"]),
        history: int(&value["history"]),
        muted: strings(&value["muted"]),
    }
}

#[test]
fn makos_configuration_is_read_and_written_as_the_reference() {
    let all = cases();
    let found = &all["notifications"];
    for case in list(&found["render_blocks"]) {
        let (top, end) = nt::render_blocks(&notifications_config(&case["settings"]));
        assert_eq!(json!([top, end]), case["blocks"], "{case}");
    }
    for case in list(&found["with_blocks"]) {
        let result = nt::with_blocks(text(&case["text"]), &notifications_config(&case["settings"]));
        assert_eq!(result, text(&case["result"]), "{case}");
    }
    for case in list(&found["readings"]) {
        let scratch = tempfile::tempdir().unwrap();
        let conf = scratch.path().join("config");
        fs::write(&conf, text(&case["text"])).unwrap();
        let mako = Notifications::new(&conf, &scratch.path().join("template"), Box::new(|| Ok(())), recorder(None).0);
        assert_eq!(mako.position(), text(&case["position"]), "{case}");
        assert_eq!(mako.timeout_seconds(), text(&case["timeout"]), "{case}");
        assert_eq!(mako.history_size(), text(&case["history"]), "{case}");
        for pair in list(&case["effective"]) {
            let value = nt::effective(text(&case["text"]), text(&pair[0]));
            assert_eq!(value.as_deref(), optional(&pair[1]), "{case} {pair}");
        }
    }
    for case in list(&found["apply"]) {
        let scratch = tempfile::tempdir().unwrap();
        let mako = Notifications::new(
            &scratch.path().join("config"),
            &scratch.path().join("template"),
            Box::new(|| Ok(())),
            recorder(None).0,
        );
        let settings = NotificationsConfig { muted: vec![text(&case["app"]).to_owned()], ..Default::default() };
        assert_eq!(outcome(mako.apply(&settings)), case["error"], "{case}");
    }
    for case in list(&found["notes"]) {
        let notes: Vec<Value> = nt::notes_of(text(&case["output"]))
            .into_iter()
            .map(|n| json!({"app": n.app, "summary": n.summary}))
            .collect();
        assert_eq!(Value::Array(notes), case["notes"], "{case}");
    }
}

fn shortcut_json(s: &Shortcut) -> Value {
    json!({"keys": s.keys, "action": s.action, "command": s.command, "yours": s.yours})
}

fn path_of(value: &Value) -> Vec<&str> {
    list(value).iter().map(text).collect()
}

fn run_step(page: &Rc<KeyboardPage>, op: &str, args: &[Value]) -> Res<Option<String>> {
    let k = page.keyboard();
    match op {
        "set_shortcut" => k.set_shortcut(text(&args[0]), text(&args[1]), optional(&args[2])).map(|()| None),
        "remove_shortcut" => k.remove_shortcut(text(&args[0])).map(Some),
        "reset_shortcut" => k.reset_shortcut(text(&args[0])).map(Some),
        "set_number" => k.set_number(&path_of(&args[0]), &args[1]).map(|()| None),
        "set_layouts" => k.set_layouts(&strings(&args[0])).map(|()| None),
        "add_layout" => page.add_layout(text(&args[0])).map(|()| None),
        "set_first_layout" => page.set_first_layout(text(&args[0])).map(|()| None),
        "set_group" => k.set_group(text(&args[0]), text(&args[1])).map(|()| None),
        "set_workspace_swipe" => k.set_workspace_swipe(args[0].as_bool().unwrap()).map(|()| None),
        "set_accel_profile" => k.set_accel_profile(text(&args[0])).map(|()| None),
        "set" => k.set(&path_of(&args[0]), args[1].clone()).map(|()| None),
        "add_shortcut" => page.add_shortcut(text(&args[0])).map(Some),
        other => panic!("unknown step {other}"),
    }
}

#[test]
fn the_keyboard_backend_and_shortcut_editor_follow_the_reference_step_by_step() {
    let all = cases();
    let found = &all["keyboard"];
    for case in list(&found["check_keys"]) {
        match kb::check_keys(text(&case["keys"])) {
            Ok(keys) => assert_eq!(Some(keys.as_str()), optional(&case["result"]), "{case}"),
            Err(err) => assert_eq!(Some(err.0.as_str()), optional(&case["error"]), "{case}"),
        }
    }
    for case in list(&found["layouts"]) {
        let scratch = tempfile::tempdir().unwrap();
        let lst = scratch.path().join("evdev.lst");
        if let Some(content) = optional(&case["lst"]) {
            fs::write(&lst, content).unwrap();
        }
        assert_eq!(options(&kb::layouts(&lst)), case["layouts"], "{case}");
    }
    let mine: Vec<Value> =
        kb::user_shortcuts(text(&found["user_shortcuts"]["text"])).iter().map(shortcut_json).collect();
    assert_eq!(Value::Array(mine), found["user_shortcuts"]["shortcuts"]);
    for case in list(&found["parse_new"]) {
        match parse_new(text(&case["text"])) {
            Ok((keys, command)) => assert_eq!(json!([keys, command]), case["result"], "{case}"),
            Err(err) => assert_eq!(Some(err.0.as_str()), optional(&case["error"]), "{case}"),
        }
    }
    for scenario in list(&found["scenarios"]) {
        let scratch = tempfile::tempdir().unwrap();
        let hypr = hypr(scratch.path(), text(&found["user_lua"]));
        let lst = scratch.path().join("evdev.lst");
        fs::write(&lst, text(&found["lst"])).unwrap();
        let running = scenario["running"].as_object().unwrap().clone();
        let hyprland_lua = hypr.store.borrow().hyprland_lua();
        let keyboard = Keyboard::new(
            Rc::clone(&hypr.store),
            Rc::new(move |name: &str| running.get(name).cloned()),
            &hyprland_lua,
            &lst,
        );
        let page = KeyboardPage::new(keyboard, Rc::new(NoLight));
        let k = page.keyboard();
        let initial = &scenario["initial"];
        assert_eq!(json!(k.current_layouts()), initial["layouts"]);
        assert_eq!(json!(k.xkb_options()), initial["options"]);
        assert_eq!(json!(["caps", "compose", "switch"].map(|n| k.group(n))), initial["groups"]);
        assert_eq!(options(&page.layout_options()), initial["layout_options"]);
        let numbers = [page.number(&["input", "repeat_delay"], 600.0), page.number(&["input", "sensitivity"], 0.0)];
        let expected: Vec<f64> = list(&initial["numbers"]).iter().map(|n| n.as_f64().unwrap()).collect();
        assert_eq!(numbers.to_vec(), expected, "a number, as the slider reads it");
        for step in list(&scenario["steps"]) {
            let before = hypr.applied.lock().unwrap().len();
            let result = run_step(&page, text(&step["op"]), list(&step["args"]));
            match result {
                Ok(message) => {
                    assert!(step["error"].is_null(), "{step}");
                    assert_eq!(message.as_deref(), optional(&step["result"]), "{step}");
                }
                Err(err) => assert_eq!(Some(err.0.as_str()), optional(&step["error"]), "{step}"),
            }
            assert_eq!(json!(hypr.applied.lock().unwrap()[before..]), step["applied"], "{step}");
            assert_eq!(json!(*hypr.reloads.lock().unwrap()), step["reloads"], "{step}");
            assert_eq!(lua(&hypr.store.borrow()), step["lua"], "{step}");
            assert_eq!(json!(k.current_layouts()), step["layouts"], "{step}");
            assert_eq!(json!(k.xkb_options()), step["options"], "{step}");
            assert_eq!(json!(k.workspace_swipe()), step["swipe"], "{step}");
            let shortcuts: Vec<Value> = k.shortcuts().iter().map(shortcut_json).collect();
            assert_eq!(Value::Array(shortcuts), step["shortcuts"], "{step}");
            assert_eq!(json!(k.changed()), step["changed"], "{step}");
        }
    }
}

#[test]
fn manual_times_locale_facts_and_formats_match() {
    let all = cases();
    let found = &all["datetime"];
    for case in list(&found["manual"]) {
        let zone = Zone::named(text(&case["zone"]), Path::new(TZDIR)).unwrap();
        match parse(text(&case["text"]), &zone) {
            Ok(seconds) => assert_eq!(json!(seconds * 1_000_000), case["usec"], "{case}"),
            Err(err) => assert_eq!(Some(err.0.as_str()), optional(&case["error"]), "{case}"),
        }
    }
    for case in list(&found["locale_facts"]) {
        let facts = dtb::facts_from(text(&case["stdout"]), text(&case["stderr"]), int(&case["code"]) == 0);
        assert_eq!(facts.map_or(Value::Null, |(a, b)| json!([a, b])), case["facts"], "{case}");
    }
    let installed = ["C.UTF-8", "de_DE.UTF-8"];
    for case in list(&found["time_locale"]) {
        let scratch = tempfile::tempdir().unwrap();
        let hypr = hypr(scratch.path(), "");
        let backend = date_time(&hypr, Rc::new(|_argv: &[String]| Ok((0, String::new()))), &installed);
        assert_eq!(outcome(backend.set_time_locale(text(&case["name"]))), case["error"], "{case}");
        let env: Map<String, Value> =
            hypr.store.borrow().settings.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        assert_eq!(Value::Object(env), case["env"], "{case}");
    }
    for case in list(&found["clock"]) {
        let scratch = tempfile::tempdir().unwrap();
        let backend = date_time(&hypr(scratch.path(), ""), Rc::new(|_argv: &[String]| Ok((0, String::new()))), &[]);
        assert_eq!(outcome(backend.set_clock_format(text(&case["value"]))), case["error"], "{case}");
    }
    for case in list(&found["servers"]) {
        let scratch = tempfile::tempdir().unwrap();
        let asked: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&asked);
        let helper: Helper = Rc::new(move |argv: &[String]| {
            seen.borrow_mut().push(argv[2..].to_vec());
            Ok((0, String::new()))
        });
        date_time(&hypr(scratch.path(), ""), helper, &[]).set_time_servers(text(&case["servers"])).unwrap();
        assert_eq!(json!(asked.borrow()[0]), case["argv"], "{case}");
    }
}

fn date_time(hypr: &Hypr, helper: Helper, installed: &[&'static str]) -> DateTime {
    let installed: Vec<&'static str> = installed.to_vec();
    DateTime::new(
        Interface::in_memory(SCHEMA),
        Rc::clone(&hypr.store),
        LazyBus::new(Box::new(|| Err(glib::Error::new(gio::IOErrorEnum::Failed, "no bus")))),
        helper,
        Vec::new(),
        Rc::new(move |name: &str| installed.contains(&name).then(|| ("31.12.26".to_owned(), "Monday".to_owned()))),
    )
}
