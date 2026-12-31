// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The shared services reproduce the Python reference case by case (`tests/conformance/services_cases.json`, made
//! by `tests/conformance/make_services_cases.py`): which media player the keys control, what its card shows, what a
//! key sends; a backlight's steps, its level and what logind is asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::cell::RefCell;
use std::fs;
use std::path::Path;

use glib::prelude::*;
use glib::{Variant, VariantTy};
use neodesk_services::backlight::{self, Backlight};
use neodesk_services::players::{Bus, Players};
use serde_json::{Value, json};

fn cases() -> Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/services_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn error(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

/// The session bus a case scripts (as the `FakeBus` of `tests/conformance/make_services_cases.py` answers).
struct FakeBus {
    case: Value,
    calls: RefCell<Vec<Value>>,
}

const NO_NAME: &str = "org.freedesktop.DBus.Error.ServiceUnknown: no such name";

impl Bus for FakeBus {
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        _reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error> {
        let unpacked: Vec<String> = args
            .map_or_default(|a| (0..a.n_children()).map(|i| a.child_value(i).str().unwrap_or("").to_owned()).collect());
        let mut call = vec![json!(name), json!(path), json!(interface), json!(method)];
        call.extend(unpacked.iter().map(|a| json!(a)));
        self.calls.borrow_mut().push(Value::Array(call));
        if name == "org.freedesktop.DBus" {
            if method == "ListNames" {
                if self.case.get("list_fails").and_then(Value::as_bool) == Some(true) {
                    return Err(error("org.freedesktop.DBus.Error.NoReply: the bus did not answer"));
                }
                let names: Vec<String> =
                    self.case["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_owned()).collect();
                return Ok((names,).to_variant());
            }
            return match self.case["owners"].get(&unpacked[0]).and_then(Value::as_str) {
                Some(owner) => Ok((owner,).to_variant()),
                None => Err(error(NO_NAME)),
            };
        }
        let Some(player) = self.case["players"].get(name) else { return Err(error(NO_NAME)) };
        if interface == "org.freedesktop.DBus.Properties" {
            let Some(value) = player.get(&unpacked[1]) else {
                return Err(error("org.freedesktop.DBus.Error.InvalidArgs: no such property"));
            };
            let ty = VariantTy::new(value["type"].as_str().unwrap()).unwrap();
            let parsed = Variant::parse(Some(ty), value["text"].as_str().unwrap()).unwrap();
            return Ok(Variant::tuple_from_iter([Variant::from_variant(&parsed)]));
        }
        let refused = self.case.get("refuse").and_then(Value::as_array).is_some_and(|r| r.iter().any(|n| n == name));
        if refused {
            return Err(error("org.mpris.MediaPlayer2.Error: not now"));
        }
        Ok(().to_variant())
    }
}

fn run_players(case: &Value) -> Value {
    let players = Players::new(FakeBus { case: case.clone(), calls: RefCell::default() });
    players.recent.replace(case["recent"].as_str().map(str::to_owned));
    let names = match players.names() {
        Ok(names) => names,
        Err(err) => return json!({"error": err.to_string()}),
    };
    let current = players.current().unwrap();
    let mut states = serde_json::Map::new();
    for name in case["players"].as_object().unwrap().keys() {
        let s = players.state(name);
        states.insert(name.clone(), json!([s.status, s.title, s.artist, s.player]));
    }
    let mut controls = serde_json::Map::new();
    for key in ["play-pause", "next", "previous"] {
        players.bus_calls_clear();
        let (name, before) = players.control(key).unwrap();
        controls.insert(key.to_owned(), json!({"result": [name, before], "calls": players.bus_calls()}));
    }
    let unknown = players.control("rewind").unwrap_err().to_string();
    json!({"names": names, "current": current, "states": states, "controls": controls, "unknown_key": unknown})
}

trait Calls {
    fn bus_calls_clear(&self);
    fn bus_calls(&self) -> Vec<Value>;
}

impl Calls for Players<FakeBus> {
    fn bus_calls_clear(&self) {
        self.bus().calls.borrow_mut().clear();
    }

    fn bus_calls(&self) -> Vec<Value> {
        self.bus().calls.borrow().clone()
    }
}

#[test]
fn the_media_keys_choose_and_control_the_player_the_reference_does() {
    for case in cases()["players"].as_array().unwrap() {
        assert_eq!(run_players(&case["case"]), case["found"], "case {}", case["case"]);
    }
}

#[test]
fn a_status_or_track_change_marks_the_recent_player() {
    for case in cases()["changed"].as_array().unwrap() {
        let players = Players::new(FakeBus { case: json!({}), calls: RefCell::default() });
        let props: Vec<String> =
            case["props"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_owned()).collect();
        let told = players.note_change(case["sender"].as_str(), case["interface"].as_str().unwrap(), &props);
        assert_eq!(json!(players.recent.borrow().clone()), case["recent"], "case {case}");
        assert_eq!(json!(told.into_iter().collect::<Vec<_>>()), case["told"], "case {case}");
    }
}

/// logind, scripted: `SetBrightness` writes the new level into the fake sysfs (as the kernel would).
struct LogindBus<'a> {
    root: &'a Path,
    refuse: bool,
    calls: RefCell<Vec<Value>>,
}

impl Bus for LogindBus<'_> {
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        _reply: Option<&VariantTy>,
    ) -> Result<Variant, glib::Error> {
        let (subsystem, device, value) = args.unwrap().get::<(String, String, u32)>().unwrap();
        self.calls.borrow_mut().push(json!([name, path, interface, method, subsystem, device, value]));
        if self.refuse {
            return Err(error("org.freedesktop.DBus.Error.AccessDenied: not at the seat"));
        }
        fs::write(self.root.join(&device).join("brightness"), format!("{value}\n")).unwrap();
        Ok(().to_variant())
    }
}

fn run_backlight(case: &Value) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (device, levels) in case["devices"].as_object().unwrap() {
        fs::create_dir(root.join(device)).unwrap();
        if let Some(now) = levels[0].as_i64() {
            fs::write(root.join(device).join("brightness"), format!("{now}\n")).unwrap();
        }
        if let Some(top) = levels[1].as_i64() {
            fs::write(root.join(device).join("max_brightness"), format!("{top}\n")).unwrap();
        }
    }
    let bus = LogindBus {
        root,
        refuse: case.get("refuse").and_then(Value::as_bool) == Some(true),
        calls: RefCell::default(),
    };
    let light = Backlight::new(
        case["subsystem"].as_str().unwrap(),
        root,
        case["match"].as_str().unwrap(),
        &bus,
        case["minimum"].as_i64().unwrap(),
    );
    let device = light.device().map(|d| d.file_name().unwrap().to_string_lossy().into_owned());
    let percent = light.percent();
    let mut actions = Vec::new();
    for action in case["actions"].as_array().unwrap() {
        bus.calls.borrow_mut().clear();
        let outcome = if action[0] == "step" {
            light
                .step(action[1].as_i64().unwrap(), action[2].as_i64().unwrap(), action[3].as_i64().unwrap())
                .map(|level| json!(level))
        } else {
            light.set_percent(action[1].as_f64().unwrap()).map(|()| Value::Null)
        };
        let calls = bus.calls.borrow().clone();
        actions.push(match outcome {
            Ok(result) => json!({"result": result, "calls": calls}),
            Err(err) => {
                json!({"error": err.to_string().replace(&root.display().to_string(), "<root>"), "calls": calls})
            }
        });
    }
    json!({"device": device, "percent": percent, "actions": actions})
}

#[test]
fn backlights_step_read_and_ask_logind_as_the_reference_does() {
    for case in cases()["backlights"].as_array().unwrap() {
        assert_eq!(run_backlight(&case["case"]), case["found"], "case {}", case["case"]);
    }
}

#[test]
fn a_step_moves_the_raw_level_as_the_reference_does() {
    for case in cases()["stepped"].as_array().unwrap() {
        let n: Vec<i64> = case.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
        assert_eq!(backlight::stepped(n[0], n[1], n[2], n[3], n[4]), n[5], "case {case}");
    }
}
