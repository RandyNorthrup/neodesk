// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native bar's look fixture, for the UI tests only (never installed): the bar and its flyouts shown with fixed
//! content in the test's compositor, photographed with grim, so they can be compared with the reviewed goldens.
//!
//! The native counterpart of `tests/ui/bar_look.py` and `tests/ui/flyout_look.py`, set up as they set up the bar's
//! process (the bar's and the tray menus' CSS installed in Rose Gold).
//!
//! ```text
//! look bar <shot.png>                    the bar at the test output's scale, as bar_look.py shows it
//! look flyouts <states.json> <folder>    each state of tests/ui/flyout_states.py, as flyout_look.py shows it
//! look icons <folder>                    every status icon state in every theme, <theme>.png a row per state
//! ```

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use neodesk_bar::flyouts::clock::ClockFlyout;
use neodesk_bar::flyouts::frame::{Action, Anchor, Cells, Column, Control, Item, Menu, MenuSpec, Section};
use neodesk_bar::flyouts::{battery, bluetooth, network, sound};
use neodesk_bar::sources::{Listeners, Workspace, Workspaces};
use neodesk_bar::text::{BatteryKind, BatterySnapshot, BluetoothState, Link, NetworkState, VolumeState};
use neodesk_bar::timedate::{Done, TimeSource, TimeState};
use neodesk_bar::tooltip::Browse;
use neodesk_bar::window::{self, Bar, Commands, State, Wiring};
use neodesk_bar::{log, traymenu};
use serde_json::Value;

const GRIM: &str = "/usr/bin/grim";
const BAR_REGION: &str = "0,0 1280x30";
const BAR_SETTLE: Duration = Duration::from_millis(1500);
const BAR_WIDTH: i32 = 1280;
const OPEN_SETTLE: Duration = Duration::from_millis(1200);
const STEP_SETTLE: Duration = Duration::from_millis(600);
const FRAME: Duration = Duration::from_millis(250);
const SHOTS_MAX: usize = 40;

/// The state `bars.state_example` gives: what the owner's bar showed on 2026-11-20.
fn state_example(connector: &str) -> State {
    let workspace = |id: i64| Workspace { id, name: id.to_string(), monitor: connector.to_owned(), urgent: false };
    State {
        workspaces: Workspaces {
            all: vec![workspace(1), workspace(2)],
            active: HashMap::from([(connector.to_owned(), 2)]),
        },
        now: glib::DateTime::from_utc(2026, 11, 20, 9, 14, 0.0).ok(),
        bluetooth: Some(BluetoothState { powered: true, ..BluetoothState::default() }),
        network: NetworkState { link: Link::Wifi, essid: "Wireless".to_owned(), signal: 80, vpn: false },
        volume: Some(VolumeState { percent: 40, muted: false }),
        battery: Some(BatterySnapshot {
            percentage: 100.0,
            kind: BatteryKind::Full,
            plugged_in: Some(true),
            seconds_left: None,
            power_watts: None,
            health_percent: None,
            charge_cycles: None,
        }),
        notifications: None,
        output: "Built-in Audio Analog Stereo".to_owned(),
    }
}

fn grab() -> Option<Vec<u8>> {
    Command::new(GRIM).arg("-").output().ok().filter(|o| o.status.success()).map(|o| o.stdout)
}

fn fail(message: &str) -> ! {
    log::warn(message);
    std::process::exit(1)
}

fn first_monitor(display: &gdk::Display) -> gdk::Monitor {
    display.monitors().item(0).and_downcast::<gdk::Monitor>().unwrap_or_else(|| fail("no monitor"))
}

fn pin_reviewed_bar_font() {
    // Production `neodesk-bar` inherits the user's active GTK font (`#163`); pin `DejaVu Sans`
    // in this test-only golden fixture so pixel diffs stay deterministic across CI and desktops.
    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_font_name(Some("DejaVu Sans 10"));
    }
}

fn show_bar(shot: PathBuf) -> u8 {
    pin_reviewed_bar_font();
    let display = gdk::Display::default().unwrap_or_else(|| fail("no display"));
    window::install_css(&display);
    let monitor = first_monitor(&display);
    let connector = monitor.connector().map_or_default(|c| c.to_string());
    let wiring = Wiring {
        commands: Commands::default(),
        switch_to: Rc::new(|_, _| {}),
        run: Rc::new(|_, _| {}),
        previews: None,
        flyout: None,
        close_flyout: None,
        toggle_menubar: None,
        browse: Rc::new(Browse::default()),
    };
    let bar = Bar::new(&monitor, &connector, &wiring);
    bar.update(&state_example(&connector));
    bar.show();
    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    glib::timeout_add_local_once(BAR_SETTLE, move || {
        let status = Command::new(GRIM).args(["-g", BAR_REGION]).arg(&shot).status();
        if !status.is_ok_and(|s| s.success()) {
            fail("grim could not photograph the bar");
        }
        quit.quit();
    });
    main_loop.run();
    drop(bar);
    0
}

// The status icons ---------------------------------------------------------------------------------------------------

/// The right part of the bar: its status items, clear of the clock.
const ICONS_REGION: &str = "800,0 480x30";
const ICON_SETTLE: Duration = Duration::from_millis(400);

/// Every status icon state (docs/native/bar-icons.md), a row each: the battery, the volume, the network, Bluetooth.
fn icon_states(connector: &str) -> Vec<State> {
    let battery = |capacity, kind, plugged_in| {
        Some(BatterySnapshot {
            percentage: capacity,
            kind,
            plugged_in,
            seconds_left: None,
            power_watts: None,
            health_percent: None,
            charge_cycles: None,
        })
    };
    let volume = |percent, muted| Some(VolumeState { percent, muted });
    let wifi = |signal, vpn| NetworkState { link: Link::Wifi, essid: "Wireless".to_owned(), signal, vpn };
    let wired = |vpn| NetworkState { link: Link::Ethernet, essid: String::new(), signal: 0, vpn };
    let on = |device: &str, battery| Some(BluetoothState { powered: true, device: device.to_owned(), battery });
    let off = Some(BluetoothState::default());
    let rows = [
        (battery(100.0, BatteryKind::Full, Some(true)), volume(40, false), wifi(80, false), on("", None)),
        (battery(85.0, BatteryKind::Discharging, Some(false)), volume(0, false), wifi(50, false), on("K380", None)),
        (battery(50.0, BatteryKind::Charging, Some(true)), volume(25, false), wifi(20, false), off.clone()),
        (battery(20.0, BatteryKind::Discharging, Some(false)), volume(100, false), wifi(90, true), None),
        (battery(5.0, BatteryKind::Discharging, Some(false)), volume(60, true), wired(false), on("", None)),
        (battery(15.0, BatteryKind::Charging, Some(true)), None, wired(true), on("Headphones", Some(80))),
        (battery(72.0, BatteryKind::NotCharging, Some(true)), volume(70, false), NetworkState::offline(), on("", None)),
    ];
    rows.into_iter()
        .map(|(battery, volume, network, bluetooth)| State {
            battery,
            volume,
            network,
            bluetooth,
            ..state_example(connector)
        })
        .collect()
}

/// Stack the photographs (PNG) one under another.
fn sheet(rows: &[Vec<u8>], path: &Path) {
    let pictures: Vec<gdk_pixbuf::Pixbuf> = rows
        .iter()
        .map(|png| {
            let loader = gdk_pixbuf::PixbufLoader::new();
            let read = loader.write(png).and_then(|()| loader.close());
            read.ok().and_then(|()| loader.pixbuf()).unwrap_or_else(|| fail("a photograph could not be read"))
        })
        .collect();
    let width = pictures.first().map_or(0, gdk_pixbuf::Pixbuf::width);
    let height: i32 = pictures.iter().map(gdk_pixbuf::Pixbuf::height).sum();
    let Some(sheet) = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, width, height) else {
        fail("no memory for the sheet")
    };
    let mut top = 0;
    for picture in &pictures {
        picture.copy_area(0, 0, picture.width(), picture.height(), &sheet, 0, top);
        top += picture.height();
    }
    if sheet.savev(path, "png", &[]).is_err() {
        fail("the sheet could not be saved");
    }
}

/// Every status icon state in every built-in theme: `<folder>/<theme>.png`, a row per state.
fn show_icons(folder: PathBuf) -> u8 {
    pin_reviewed_bar_font();
    let display = gdk::Display::default().unwrap_or_else(|| fail("no display"));
    window::install_css(&display);
    let monitor = first_monitor(&display);
    let connector = monitor.connector().map_or_default(|c| c.to_string());
    let wiring = Wiring {
        commands: Commands::default(),
        switch_to: Rc::new(|_, _| {}),
        run: Rc::new(|_, _| {}),
        previews: None,
        flyout: None,
        close_flyout: None,
        toggle_menubar: None,
        browse: Rc::new(Browse::default()),
    };
    let bar = Bar::new(&monitor, &connector, &wiring);
    let states = icon_states(&connector);
    bar.update(&states[0]);
    bar.show();
    let themes = neodesk_core::theme::model::all_builtin().unwrap_or_else(|_| fail("the built-in themes"));
    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    let steps: Vec<(usize, usize)> = (0..themes.len()).flat_map(|t| (0..states.len()).map(move |s| (t, s))).collect();
    let taken: Rc<RefCell<Vec<Vec<u8>>>> = Rc::new(RefCell::new(Vec::new()));
    let next = Rc::new(RefCell::new(0_usize));
    let shown_bar = bar.clone();
    glib::timeout_add_local_once(BAR_SETTLE, move || {
        glib::timeout_add_local(ICON_SETTLE, move || {
            let index = *next.borrow();
            if index > 0 {
                let output = Command::new(GRIM).args(["-g", ICONS_REGION, "-"]).output();
                let shot = output.ok().filter(|o| o.status.success()).map(|o| o.stdout);
                taken.borrow_mut().push(shot.unwrap_or_else(|| fail("grim could not photograph the icons")));
                let (theme, state) = steps[index - 1];
                if state + 1 == states.len() {
                    sheet(&taken.borrow(), &folder.join(format!("{}.png", themes[theme].key)));
                    taken.borrow_mut().clear();
                }
            }
            let Some(&(theme, state)) = steps.get(index) else {
                quit.quit();
                return glib::ControlFlow::Break;
            };
            if state == 0 {
                neodesk_bar::theming::use_theme(themes[theme].clone());
            }
            shown_bar.update(&states[state]);
            *next.borrow_mut() = index + 1;
            glib::ControlFlow::Continue
        });
    });
    main_loop.run();
    0
}

// The flyouts ------------------------------------------------------------------------------------------------------

/// timedated as a state has it: already answered, nothing followed, the state's zones listed.
struct FixedTimeDate {
    state: TimeState,
    zones: Vec<String>,
    listeners: Listeners,
}

impl TimeSource for FixedTimeDate {
    fn state(&self) -> Option<TimeState> {
        Some(self.state.clone())
    }

    fn listeners(&self) -> &Listeners {
        &self.listeners
    }

    fn refresh(&self) {}

    fn zones(&self, then: Box<dyn FnOnce(Vec<String>)>) {
        then(self.zones.clone());
    }

    fn set_ntp(&self, _on: bool, _done: Done) {}

    fn set_timezone(&self, _zone: &str, _done: Done) {}

    fn set_time(&self, _epoch_seconds: f64, _done: Done) {}
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn cells_of(value: Option<&Value>) -> Option<Cells> {
    let object = value?.as_object()?;
    Some(object.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect())
}

fn item_of(value: &Value) -> (i32, i32) {
    let item = value.get("item").and_then(Value::as_array).cloned().unwrap_or_default();
    let int = |i: usize| item.get(i).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok()).unwrap_or(0);
    (int(0), int(1))
}

fn menu_of(state: &Value, anchor: Anchor) -> (Menu, Option<usize>) {
    let (columns, name): (&[Column], &str) = match text(state, "flyout").as_str() {
        "sound" => (&sound::COLUMNS, sound::NAME),
        "network" => (&network::COLUMNS, network::NAME),
        "bluetooth" => (&bluetooth::COLUMNS, bluetooth::NAME),
        _ => (&battery::COLUMNS, battery::NAME),
    };
    let no_op: Action = Rc::new(|| {});
    let sections = state
        .get("parts")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
        .iter()
        .map(|part| Section {
            title: text(part, "title"),
            headers: cells_of(part.get("headers")),
            items: part
                .get("rows")
                .and_then(Value::as_array)
                .map_or_default(Vec::as_slice)
                .iter()
                .map(|row| {
                    let chooses = row.get("chooses").and_then(Value::as_bool).unwrap_or(true);
                    let meters: Vec<(String, Option<i64>)> = row
                        .get("meters")
                        .and_then(Value::as_object)
                        .map_or_default(|m| m.iter().map(|(k, v)| (k.clone(), v.as_i64())).collect());
                    let mut item =
                        Item::new(cells_of(row.get("cells")).unwrap_or_default(), chooses.then(|| Rc::clone(&no_op)))
                            .active(row.get("active").and_then(Value::as_bool).unwrap_or(false));
                    item.meters = meters.into_iter().collect();
                    item
                })
                .collect(),
        })
        .collect();
    let mut spec = MenuSpec::new(&text(state, "title"), &text(state, "placeholder"), columns, sections);
    spec.controls = state
        .get("controls")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
        .iter()
        .map(|c| {
            let label = c.get(0).and_then(Value::as_str).unwrap_or_default();
            Control::new(label, c.get(1).and_then(Value::as_i64).unwrap_or(0), Rc::new(|_| {}))
        })
        .collect();
    spec.controls_title = state.get("controls_title").and_then(Value::as_str).map(str::to_owned);
    spec.info = state
        .get("info")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
        .iter()
        .map(|f| {
            (
                f.get(0).and_then(Value::as_str).unwrap_or_default().to_owned(),
                f.get(1).and_then(Value::as_str).unwrap_or_default().to_owned(),
            )
        })
        .collect();
    spec.info_title = state.get("info_title").and_then(Value::as_str).map(str::to_owned);
    spec.searchable = state.get("searchable").and_then(Value::as_bool).unwrap_or(true);
    let focus = state.get("focus_row").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
    (Menu::new(name, Some(anchor), spec), focus)
}

/// A shown state: how to do its step, and how to close it.
struct Shown {
    step: Box<dyn Fn()>,
    close: Box<dyn Fn()>,
}

fn open_menu(state: &Value, anchor: Anchor) -> Shown {
    let (menu, focus) = menu_of(state, anchor);
    menu.open();
    let (stepping, closing) = (menu.clone(), menu);
    Shown {
        step: Box::new(move || {
            if let Some(index) = focus
                && let Some(row) = stepping.listbox().row_at_index(i32::try_from(index).unwrap_or(0))
            {
                stepping.listbox().select_row(Some(&row));
                row.grab_focus();
            }
        }),
        close: Box::new(move || closing.close()),
    }
}

fn open_clock(state: &Value, anchor: Anchor) -> Shown {
    let zone = text(state, "zone");
    // The state's moment in its zone (the Python fixture set TZ for its naive moment: the same local time).
    let now = text(state, "now");
    let parts: Vec<i32> = now.split(['-', 'T', ':']).filter_map(|p| p.parse().ok()).collect();
    let tz = glib::TimeZone::from_identifier(Some(&zone)).unwrap_or_else(glib::TimeZone::utc);
    let moment = match parts[..] {
        [y, mo, d, h, mi, s] => glib::DateTime::new(&tz, y, mo, d, h, mi, f64::from(s)).ok(),
        _ => None,
    };
    let source = Rc::new(FixedTimeDate {
        state: TimeState {
            timezone: zone,
            ntp: state.get("ntp").and_then(Value::as_bool).unwrap_or(false),
            synced: state.get("synced").and_then(Value::as_bool).unwrap_or(false),
            can_ntp: state.get("can_ntp").and_then(Value::as_bool).unwrap_or(false),
        },
        zones: state
            .get("zones")
            .and_then(Value::as_array)
            .map_or_default(|z| z.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        listeners: Listeners::default(),
    });
    let clock = ClockFlyout::new(source, Some(anchor), Rc::new(move || moment.clone()));
    clock.open();
    let button = state.get("click").and_then(Value::as_str).map(str::to_owned);
    let (stepping, closing) = (clock.clone(), clock);
    Shown {
        step: Box::new(move || {
            if let Some(label) = &button {
                stepping.click(label);
            }
        }),
        close: Box::new(move || closing.close()),
    }
}

/// What shows the next state.
type Next = Rc<dyn Fn()>;

fn photograph(name: String, folder: PathBuf, shown: Rc<Shown>, next: Next) {
    glib::timeout_add_local_once(OPEN_SETTLE, move || {
        (shown.step)();
        glib::timeout_add_local_once(STEP_SETTLE, move || {
            let shots: Rc<RefCell<Vec<Vec<u8>>>> = Rc::new(RefCell::new(Vec::new()));
            glib::timeout_add_local(FRAME, move || {
                let Some(shot) = grab() else { fail("grim could not photograph the output") };
                let mut taken = shots.borrow_mut();
                taken.push(shot);
                let count = taken.len();
                if count > 1 && taken[count - 1] == taken[count - 2] {
                    if std::fs::write(folder.join(format!("{name}.png")), &taken[count - 1]).is_err() {
                        fail("the picture could not be saved");
                    }
                    (shown.close)();
                    let next = Rc::clone(&next);
                    glib::idle_add_local_once(move || next());
                    return glib::ControlFlow::Break;
                }
                if count > SHOTS_MAX {
                    fail(&format!("{name} never settled"));
                }
                glib::ControlFlow::Continue
            });
        });
    });
}

fn show_flyouts(states: &Path, folder: PathBuf) -> u8 {
    let text_states = std::fs::read_to_string(states).unwrap_or_else(|_| fail("the states could not be read"));
    let states: Vec<Value> = serde_json::from_str(&text_states).unwrap_or_else(|_| fail("the states are not JSON"));
    let display = gdk::Display::default().unwrap_or_else(|| fail("no display"));
    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_cursor_blink(false); // no blinking text cursor: a picture would catch it on or off
    }
    window::install_css(&display); // as the bar's process has them
    traymenu::install_css(&display);
    let monitor = first_monitor(&display);
    let main_loop = glib::MainLoop::new(None, false);
    let pending = Rc::new(RefCell::new(states.into_iter().rev().collect::<Vec<Value>>()));
    let next: Rc<RefCell<Option<Next>>> = Rc::new(RefCell::new(None));
    let step: Rc<dyn Fn()> = {
        let (pending, next, main_loop) = (Rc::clone(&pending), Rc::clone(&next), main_loop.clone());
        Rc::new(move || {
            let Some(state) = pending.borrow_mut().pop() else {
                main_loop.quit();
                return;
            };
            if let Some(theme) =
                state.get("theme").and_then(Value::as_str).and_then(|key| neodesk_core::theme::model::builtin(key).ok())
            {
                neodesk_bar::theming::use_theme(theme);
            }
            let (x, width) = item_of(&state);
            let anchor = Anchor { monitor: monitor.clone(), x, width, bar_width: BAR_WIDTH };
            let shown =
                if text(&state, "kind") == "clock" { open_clock(&state, anchor) } else { open_menu(&state, anchor) };
            let Some(again) = next.borrow().clone() else { return };
            photograph(text(&state, "name"), folder.clone(), Rc::new(shown), again);
        })
    };
    next.replace(Some(Rc::clone(&step)));
    glib::idle_add_local_once(move || step());
    main_loop.run();
    next.replace(None);
    0
}

fn main() -> ExitCode {
    if gtk4::init().is_err() {
        fail("no Wayland display");
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let status = match args.as_slice() {
        [what, shot] if what == "bar" => show_bar(PathBuf::from(shot)),
        [what, states, folder] if what == "flyouts" => show_flyouts(Path::new(states), PathBuf::from(folder)),
        [what, folder] if what == "icons" => show_icons(PathBuf::from(folder)),
        _ => fail("usage: look bar <shot.png> | look flyouts <states.json> <folder> | look icons <folder>"),
    };
    ExitCode::from(status)
}
