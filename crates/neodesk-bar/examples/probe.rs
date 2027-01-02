// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native bar's sources, for the integration tests only (never installed): each source the bar follows, run on
//! its own against the test's mocks, its state printed as one JSON line whenever it changes, and the actions the bar
//! takes read as lines on standard input. The Python integration tests drive it with the same steps they drive the
//! Python sources with (`tests/integration/bar_native.py`).
//!
//! ```text
//! probe audio     volume <id> <percent> | mute <id> <0|1> | default <id>
//! probe bluez     connect|disconnect|forget <path> <name> | power <on|off> | scan <on|off> | pair <path> <name>
//!                 agent <path> <name> <answers: y and n, one per question>
//! probe power     profile <name> | start <until|none> <lid 0|1> <choice|none> | stop | toggle-lid
//!                 (the keep-awake state file and lid preference are the arguments after "power")
//! probe rttime    the process's realtime limit before and after the sound source has connected
//! ```

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use neodesk_bar::audio::{self, Audio};
use neodesk_bar::bluez::{self, BlueZ};
use neodesk_bar::dbus::{self, Props};
use neodesk_bar::flyouts::battery;
use neodesk_bar::power::Power;
use neodesk_bar::text::{BluetoothState, VolumeState};
use neodesk_services::keep_awake::KeepAwake;
use serde_json::{Value, json};
use zbus::Variant;

const RTTIME_WAIT: Duration = Duration::from_secs(5);

fn emit(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Lines of standard input, read on a thread and handed to the main loop.
fn commands() -> mpsc::UnboundedReceiver<Vec<String>> {
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            if tx.unbounded_send(words).is_err() {
                break;
            }
        }
    });
    rx
}

fn volume_json(volume: Option<VolumeState>) -> Value {
    volume.map_or(Value::Null, |v| json!({"percent": v.percent, "muted": v.muted}))
}

fn bluetooth_json(state: Option<BluetoothState>) -> Value {
    state.map_or(Value::Null, |s| json!({"powered": s.powered, "device": s.device, "battery": s.battery}))
}

fn value_json(value: &Variant<'_>) -> Value {
    match value {
        Variant::Bool(b) => json!(b),
        Variant::F64(f) => json!(f),
        Variant::Str(s) => json!(s.as_str()),
        Variant::ObjectPath(p) => json!(p.as_str()),
        Variant::Variant(inner) => value_json(inner),
        other => dbus::value_integer(other).map_or(Value::Null, |n| json!(n)),
    }
}

fn props_json(props: &Props) -> Value {
    Value::Object(props.iter().map(|(k, v)| (k.clone(), value_json(v))).collect())
}

fn connection() -> (Option<zbus::Connection>, Option<zbus::Connection>) {
    let context = glib::MainContext::default();
    let system = context.block_on(dbus::connect(zbus::Address::system())).ok();
    (system, context.block_on(dbus::connect(zbus::Address::session())).ok())
}

fn run_audio(main_loop: &glib::MainLoop) {
    let holder: Rc<RefCell<Option<Rc<Audio>>>> = Rc::new(RefCell::new(None));
    let held = Rc::clone(&holder);
    let output = Audio::new(Rc::new(move || {
        let Some(output) = held.borrow().clone() else { return };
        let devices: Vec<Value> = output
            .devices
            .borrow()
            .iter()
            .map(|d| {
                json!({"id": d.id, "media_class": d.media_class, "name": d.name, "description": d.description,
                       "volume": volume_json(d.volume), "playing": d.playing})
            })
            .collect();
        let defaults = output.defaults.borrow().clone();
        emit(&json!({
            "state": volume_json(output.state.get()),
            "sink": output.sink.get(),
            "devices": devices,
            "defaults": {"sink": defaults.get(audio::SINK), "source": defaults.get(audio::SOURCE)},
        }));
    }));
    holder.replace(Some(Rc::clone(&output)));
    let mut lines = commands();
    let main_loop = main_loop.clone();
    dbus::spawn(async move {
        while let Some(words) = lines.next().await {
            let number = |i: usize| words.get(i).and_then(|w| w.parse::<i64>().ok()).unwrap_or(0);
            let id = u32::try_from(number(1)).unwrap_or(audio::NO_NODE);
            match words.first().map(String::as_str) {
                Some("volume") => output.set_volume(id, number(2)),
                Some("mute") => output.set_muted(id, number(2) != 0),
                Some("default") => output.set_default(id),
                _ => {}
            }
        }
        main_loop.quit();
    });
}

fn run_bluez(main_loop: &glib::MainLoop) {
    let (system, session) = connection();
    let cache = BlueZ::new(system.clone(), session);
    let held = Rc::downgrade(&cache);
    cache.listeners.add(Rc::new(move || {
        let Some(cache) = held.upgrade() else { return };
        let (path, adapter) = cache.adapter();
        let devices: Vec<Value> = cache
            .devices()
            .iter()
            .map(|d| {
                json!({"path": d.path, "name": d.name, "icon": d.icon, "paired": d.paired, "connected": d.connected,
                       "rssi": d.rssi, "battery": d.battery})
            })
            .collect();
        emit(&json!({"state": bluetooth_json(cache.state()), "adapter": path, "adapter_props": props_json(&adapter),
                     "devices": devices}));
    }));
    let mut lines = commands();
    let main_loop = main_loop.clone();
    let agents: Rc<RefCell<Vec<bluez::ServedAgent>>> = Rc::new(RefCell::new(Vec::new()));
    dbus::spawn(async move {
        while let Some(words) = lines.next().await {
            let (path, name) =
                (words.get(1).cloned().unwrap_or_default(), words.get(2..).map_or_default(|w| w.join(" ")));
            match words.first().map(String::as_str) {
                Some("connect") => cache.connect(&path, &name),
                Some("disconnect") => cache.disconnect(&path, &name),
                Some("forget") => cache.forget(&path, &name),
                Some("power") => cache.power(path == "on", None),
                Some("scan") => cache.scan(path == "on"),
                Some("pair") => cache.pair(
                    &path,
                    &name,
                    Rc::new(|_, _, answer| drop(answer)),
                    Rc::new(|_, _, _, answer| drop(answer)),
                ),
                Some("agent") => {
                    // agent <path> <name> <answers> [secrets]: the name is one word here; secrets are comma-separated
                    // ("-" means cancel/decline that secret prompt).
                    let name = words.get(2).cloned().unwrap_or_default();
                    let answers: VecDeque<bool> =
                        words.get(3).map_or_default(|a| a.chars().map(|c| c == 'y').collect());
                    let secrets: VecDeque<Option<String>> = words.get(4).map_or_default(|raw| {
                        raw.split(',').map(|item| (item != "-").then(|| item.to_owned())).collect()
                    });
                    let answers = Rc::new(RefCell::new(answers));
                    let secrets = Rc::new(RefCell::new(secrets));
                    let confirm: bluez::Confirm = Rc::new(move |title, question, answer| {
                        emit(&json!({"question": [title, question]}));
                        let yes = answers.borrow_mut().pop_front().unwrap_or(false);
                        let _ = answer.send(yes);
                    });
                    let prompt_secret: bluez::PromptSecret = Rc::new(move |title, prompt, kind, answer| {
                        emit(&json!({"secret_prompt": [title, prompt, kind.as_str()]}));
                        let secret = secrets.borrow_mut().pop_front().flatten();
                        let _ = answer.send(secret);
                    });
                    if let Some(bus) = &system {
                        let agent = bluez::serve_agent(&cache, bus, &path, &name, confirm, prompt_secret).await;
                        agents.borrow_mut().push(agent);
                        emit(&json!({"agent": bus.unique_name().map(ToString::to_string)}));
                    }
                }
                _ => {}
            }
        }
        main_loop.quit();
    });
}

fn run_power(main_loop: &glib::MainLoop, state_file: PathBuf, lid_file: PathBuf) {
    let (system, session) = connection();
    let source = Power::new(system);
    let awake = KeepAwake::new(session, state_file, lid_file);
    let report = {
        let (source, awake) = (Rc::downgrade(&source), Rc::downgrade(&awake));
        Rc::new(move || {
            let (Some(source), Some(awake)) = (source.upgrade(), awake.upgrade()) else { return };
            let state = awake.state.get().map(|s| json!({"until": s.until, "lid": s.lid, "choice": s.choice}));
            let info: Vec<Value> = battery::info_of(&source).into_iter().map(|(k, v)| json!([k, v])).collect();
            let peripherals: Vec<Value> =
                source.peripherals.borrow().iter().map(|p| json!([p.name, p.kind, p.percentage, p.charging])).collect();
            emit(&json!({
                "battery": props_json(&source.battery.borrow()),
                "peripherals": peripherals,
                "on_battery": source.on_battery.get(),
                "profile": source.profile.borrow().clone(),
                "awake": state,
                "lid_preference": awake.lid_preference(),
                "info": info,
            }));
        })
    };
    source.listeners.add(report.clone());
    awake.listeners.add(report);
    let mut lines = commands();
    let main_loop = main_loop.clone();
    dbus::spawn(async move {
        while let Some(words) = lines.next().await {
            let optional = |i: usize| words.get(i).filter(|w| *w != "none").and_then(|w| w.parse::<f64>().ok());
            match words.first().map(String::as_str) {
                Some("profile") => source.set_profile(words.get(1).map_or("", String::as_str)),
                #[allow(clippy::cast_possible_truncation)]
                // rounded or truncated on purpose, as the Python did; in range
                Some("start") => {
                    awake.start(optional(1), words.get(2).is_some_and(|w| w == "1"), optional(3).map(|c| c as i64));
                }
                Some("stop") => awake.stop(),
                Some("toggle-lid") => awake.toggle_lid(),
                _ => {}
            }
        }
        main_loop.quit();
    });
}

/// The process's soft realtime limit, as /proc says it ("unlimited" or a number).
fn rttime() -> String {
    std::fs::read_to_string("/proc/self/limits")
        .ok()
        .and_then(|limits| limits.lines().find(|l| l.starts_with("Max realtime timeout")).map(str::to_owned))
        .and_then(|line| line.split_whitespace().nth(3).map(str::to_owned))
        .unwrap_or_default()
}

fn run_rttime(main_loop: &glib::MainLoop) {
    let before = rttime();
    let ready: Rc<RefCell<HashMap<&str, bool>>> = Rc::new(RefCell::new(HashMap::new()));
    let (seen, main) = (Rc::clone(&ready), main_loop.clone());
    let holder: Rc<RefCell<Option<Rc<Audio>>>> = Rc::new(RefCell::new(None));
    let held = Rc::clone(&holder);
    let output = Audio::new(Rc::new(move || {
        if held.borrow().as_ref().is_some_and(|o| o.state.get().is_some()) {
            seen.borrow_mut().insert("connected", true);
            main.quit();
        }
    }));
    holder.replace(Some(output));
    let main = main_loop.clone();
    glib::timeout_add_local_once(RTTIME_WAIT, move || main.quit());
    main_loop.run();
    emit(&json!([before, rttime()]));
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let main_loop = glib::MainLoop::new(None, false);
    match args.first().map(String::as_str) {
        Some("audio") => run_audio(&main_loop),
        Some("bluez") => run_bluez(&main_loop),
        Some("power") => {
            let file = |i: usize| PathBuf::from(args.get(i).cloned().unwrap_or_default());
            run_power(&main_loop, file(1), file(2));
        }
        Some("rttime") => {
            run_rttime(&main_loop);
            return ExitCode::SUCCESS;
        }
        _ => {
            neodesk_bar::log::warn("usage: probe audio | bluez | power <state file> <lid file> | rttime");
            return ExitCode::FAILURE;
        }
    }
    main_loop.run();
    ExitCode::SUCCESS
}
