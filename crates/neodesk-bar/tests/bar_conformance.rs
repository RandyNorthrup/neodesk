// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::cast_possible_truncation)] // test helpers: unreadable cases fail
//! The bar's conformance cases (`tests/conformance/bar_cases.json`, written from the Python bar by
//! `tests/conformance/make_bar_cases.py`): the native bar must give the same for every one.

use std::fs;
use std::path::PathBuf;

use gtk4::glib;
use neodesk_bar::battery::{Adapter, Cell, battery_state};
use neodesk_bar::dbus::Props;
use neodesk_bar::flyouts::clock::{self, Day, Glyph};
use neodesk_bar::flyouts::{battery, network};
use neodesk_bar::text::{self, BatteryState, BluetoothState, Link, NetworkState, Power, VolumeState};
use neodesk_bar::{audio, tooltip};
use serde_json::Value as Json;
use zbus::{OwnedVariant, Variant};

fn cases() -> Json {
    let path =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/bar_cases.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn list<'a>(json: &'a Json, key: &str) -> &'a Vec<Json> {
    json[key].as_array().unwrap_or_else(|| panic!("no {key} cases"))
}

fn string(json: &Json) -> String {
    json.as_str().unwrap().to_owned()
}

fn int(json: &Json) -> Option<i128> {
    json.as_i64().map(i128::from)
}

/// A naive ISO moment ("2026-11-20T09:14:00") as a local date and time.
fn moment(json: &Json) -> glib::DateTime {
    let text = json.as_str().unwrap();
    let (date, time) = text.split_once('T').unwrap();
    let d: Vec<i32> = date.split('-').map(|n| n.parse().unwrap()).collect();
    let t: Vec<i32> = time.split(':').map(|n| n.parse().unwrap()).collect();
    glib::DateTime::from_local(d[0], d[1], d[2], t[0], t[1], f64::from(t[2])).unwrap()
}

fn iso(day: Day) -> String {
    format!("{:04}-{:02}-{:02}", day.year, day.month, day.day)
}

#[test]
fn battery_state_is_waybars() {
    let cases = cases();
    for case in list(&cases, "battery_state") {
        let cells: Vec<Cell> = case["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| Cell {
                status: string(&c["status"]),
                current_now: int(&c["current_now"]),
                time_to_empty_now: int(&c["time_to_empty_now"]),
                time_to_full_now: int(&c["time_to_full_now"]),
                voltage_now: int(&c["voltage_now"]),
                charge_full: int(&c["charge_full"]),
                charge_full_design: int(&c["charge_full_design"]),
                charge_now: int(&c["charge_now"]),
                power_now: int(&c["power_now"]),
                energy_now: int(&c["energy_now"]),
                energy_full: int(&c["energy_full"]),
                energy_full_design: int(&c["energy_full_design"]),
                capacity: int(&c["capacity"]),
            })
            .collect();
        let adapter = case["adapter"]
            .as_object()
            .map(|a| Adapter { online: a["online"].as_bool().unwrap(), status: string(&a["status"]) });
        let state = battery_state(&cells, adapter.as_ref());
        let expected = &case["state"];
        match state {
            None => assert!(expected.is_null(), "{case}"),
            Some(state) => {
                assert_eq!(state.capacity, expected["capacity"].as_i64().unwrap(), "{case}");
                assert_eq!(state.power.name(), expected["power"].as_str().unwrap(), "{case}");
                assert_eq!(state.hours.to_bits(), expected["hours"].as_f64().unwrap().to_bits(), "{case}");
            }
        }
    }
}

#[test]
fn the_items_say_what_waybar_said() {
    let cases = cases();
    let texts = &cases["text"];
    for case in list(texts, "clock") {
        assert_eq!(text::clock(&moment(&case["moment"])), string(&case["text"]), "{case}");
    }
    for case in list(texts, "bluetooth") {
        let state = case["state"].as_array().map(|s| BluetoothState {
            powered: s[0].as_bool().unwrap(),
            device: string(&s[1]),
            battery: s[2].as_i64(),
        });
        assert_eq!(text::bluetooth(state.as_ref()), string(&case["text"]), "{case}");
    }
    for case in list(texts, "network") {
        let link = match case["link"].as_str().unwrap() {
            "wifi" => Link::Wifi,
            "ethernet" => Link::Ethernet,
            _ => Link::Offline,
        };
        let state = NetworkState { essid: string(&case["essid"]), ..NetworkState { link, ..NetworkState::offline() } };
        assert_eq!(text::network(&state), string(&case["text"]), "{case}");
        assert_eq!(text::network_tooltip(&state), string(&case["tooltip"]), "{case}");
    }
    for case in list(texts, "volume") {
        let state = case["state"]
            .as_array()
            .map(|s| VolumeState { percent: s[0].as_i64().unwrap(), muted: s[1].as_bool().unwrap() });
        assert_eq!(text::volume(state.as_ref()), string(&case["text"]), "{case}");
    }
    for case in list(texts, "volume_tooltip") {
        assert_eq!(text::volume_tooltip(case["output"].as_str().unwrap()), string(&case["tooltip"]), "{case}");
    }
    for case in list(texts, "time_remaining") {
        assert_eq!(text::time_remaining(case["hours"].as_f64().unwrap()), string(&case["text"]), "{case}");
    }
    for case in list(texts, "battery") {
        let state = case["state"].as_array().map(|s| BatteryState {
            capacity: s[0].as_i64().unwrap(),
            power: Power::from_name(s[1].as_str().unwrap()).unwrap(),
            hours: s[2].as_f64().unwrap(),
        });
        assert_eq!(text::battery(state.as_ref()), string(&case["text"]), "{case}");
        assert_eq!(text::battery_tooltip(state.as_ref()), string(&case["tooltip"]), "{case}");
    }
}

#[test]
fn tooltips_go_where_gtk_3_put_them() {
    let cases = cases();
    for case in list(&cases, "placement") {
        // The widget's bounds are a graphene rectangle: single precision, as GTK hands them over.
        let w: Vec<f64> =
            case["widget"].as_array().unwrap().iter().map(|n| f64::from(n.as_f64().unwrap() as f32)).collect();
        let size = (case["size"][0].as_i64().unwrap() as i32, case["size"][1].as_i64().unwrap() as i32);
        let bar = (case["bar"][0].as_i64().unwrap() as i32, case["bar"][1].as_i64().unwrap() as i32);
        let at = tooltip::placement(
            [w[0], w[1], w[2], w[3]],
            case["pointer"].as_f64().unwrap(),
            size,
            bar,
            case["padding"].as_i64().unwrap() as i32,
        );
        assert_eq!(
            [i64::from(at.left), i64::from(at.top)],
            [case["at"][0].as_i64().unwrap(), case["at"][1].as_i64().unwrap()],
            "{case}"
        );
    }
}

fn props(json: &Json) -> Props {
    let mut props = Props::new();
    for (key, typed) in json.as_object().unwrap() {
        let value = match typed[0].as_str().unwrap() {
            "b" => Variant::from(typed[1].as_bool().unwrap()),
            "i" => Variant::from(typed[1].as_i64().unwrap()),
            "d" => Variant::from(typed[1].as_f64().unwrap()),
            _ => Variant::from(string(&typed[1])),
        };
        props.insert(key.clone(), OwnedVariant::try_from(value).unwrap());
    }
    props
}

#[test]
fn the_power_flyout_describes_the_battery_as_python_did() {
    let cases = cases();
    for case in list(&cases, "duration") {
        assert_eq!(battery::duration(case["seconds"].as_f64().unwrap()), string(&case["text"]), "{case}");
    }
    for case in list(&cases, "battery_info") {
        let rows: Vec<(String, String)> =
            case["rows"].as_array().unwrap().iter().map(|r| (string(&r[0]), string(&r[1]))).collect();
        assert_eq!(battery::battery_info(&props(&case["props"])), rows, "{case}");
    }
}

#[test]
fn the_clock_flyout_reads_and_draws_as_python_did() {
    let cases = cases();
    let clock_cases = &cases["clock"];
    for case in list(clock_cases, "zone_offset") {
        let instant = glib::DateTime::from_unix_utc(case["instant"].as_i64().unwrap()).unwrap();
        let expected = (string(&case["offset"][0]), string(&case["offset"][1]));
        assert_eq!(clock::zone_offset(case["zone"].as_str().unwrap(), Some(&instant)), expected, "{case}");
    }
    for case in list(clock_cases, "zone_city") {
        assert_eq!(clock::zone_city(case["zone"].as_str().unwrap()), string(&case["city"]), "{case}");
    }
    for case in list(clock_cases, "month_weeks") {
        let year = case["year"].as_i64().unwrap() as i32;
        let month = case["month"].as_i64().unwrap() as i32;
        let weeks: Vec<Vec<String>> =
            clock::month_weeks(year, month).into_iter().map(|w| w.into_iter().map(iso).collect()).collect();
        let expected: Vec<Vec<String>> = case["weeks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_array().unwrap().iter().map(string).collect())
            .collect();
        assert_eq!(weeks, expected, "{case}");
    }
    for case in list(clock_cases, "weekday_names") {
        let expected: Vec<String> = case["names"].as_array().unwrap().iter().map(string).collect();
        assert_eq!(clock::weekday_names(), expected);
    }
    for case in list(clock_cases, "clock_text") {
        let (hour, minute, second, meridiem) = clock::clock_text(&moment(&case["moment"]));
        let expected: Vec<String> = case["text"].as_array().unwrap().iter().map(string).collect();
        assert_eq!(vec![hour, minute, second, meridiem], expected, "{case}");
    }
    for case in list(clock_cases, "long_date") {
        let parts: Vec<i32> = case["day"].as_str().unwrap().split('-').map(|n| n.parse().unwrap()).collect();
        let day = Day { year: parts[0], month: parts[1], day: parts[2] };
        assert_eq!(clock::long_date(day), string(&case["text"]), "{case}");
    }
    for case in list(clock_cases, "timedatectl_error") {
        assert_eq!(clock::timedatectl_error(case["message"].as_str().unwrap()), string(&case["text"]), "{case}");
    }
    for case in list(clock_cases, "glyph_layout") {
        let (glyphs, width) = clock::glyph_layout(case["hour"].as_str().unwrap());
        let shown: Vec<(String, String, u64)> = glyphs
            .into_iter()
            .map(|g| match g {
                Glyph::Hour(c, x) => ("big".to_owned(), c.to_string(), x.to_bits()),
                Glyph::Colon(x) => ("colon".to_owned(), ":".to_owned(), x.to_bits()),
                Glyph::Minute(i, x) => ("big".to_owned(), i.to_string(), x.to_bits()),
                Glyph::Second(i, x) => ("small".to_owned(), i.to_string(), x.to_bits()),
            })
            .collect();
        let expected: Vec<(String, String, u64)> = case["glyphs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (string(&g[0]), string(&g[1]), g[2].as_f64().unwrap().to_bits()))
            .collect();
        assert_eq!(shown, expected, "{case}");
        assert_eq!(width.to_bits(), case["width"].as_f64().unwrap().to_bits(), "{case}");
    }
    for case in list(clock_cases, "display_size") {
        let (w, h) = clock::display_size();
        assert_eq!(
            [i64::from(w), i64::from(h)],
            [case["size"][0].as_i64().unwrap(), case["size"][1].as_i64().unwrap()]
        );
    }
}

#[test]
fn bands_and_volumes_read_as_python_read_them() {
    let cases = cases();
    for case in list(&cases, "band") {
        assert_eq!(network::band(case["freq"].as_i64().unwrap()), case["band"].as_str().unwrap(), "{case}");
    }
    for case in list(&cases, "percent_of") {
        assert_eq!(audio::percent_of(case["volume"].as_f64().unwrap()), case["percent"].as_i64().unwrap(), "{case}");
    }
}
