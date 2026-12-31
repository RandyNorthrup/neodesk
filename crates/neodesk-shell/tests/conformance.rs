// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::float_cmp, clippy::cast_precision_loss)] // test helpers; exact equality is the point
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // slot indices carried as JSON numbers

//! The desktop process computes exactly what the Python reference did, case by case
//! (`tests/conformance/shell_cases.json`, made by `tests/conformance/make_shell_cases.py`): the dock's arc,
//! magnification, wake look and burst; the flip card's turn; the orb's spots; the launcher's calculator, addresses,
//! URLs, suggestions, website search and ranking; All applications' filters and sorts; package details; the wallpaper
//! each monitor shows; usage records; latency figures; pins.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use gio::prelude::*;
use neodesk_core::config::WallpaperConfig;
use neodesk_core::desktop_entries::App;
use neodesk_core::theme::model;
use neodesk_indexer::{store, walker};
use neodesk_shell::all_apps::model as all_apps;
use neodesk_shell::dock::pins::{Roles, TERMINALS_LIST};
use neodesk_shell::dock::{layout, motion, wake};
use neodesk_shell::launcher::{calculator, ranking, web};
use neodesk_shell::packages::{self, PackageInfo, Source};
use neodesk_shell::state::Usage;
use neodesk_shell::ui::{flip, orb};
use neodesk_shell::{latency, wallpaper};
use serde_json::{Value, json};

fn cases() -> Value {
    let file =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/shell_cases.json");
    let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn f(value: &Value) -> f64 {
    match value {
        Value::String(s) if s == "nan" => f64::NAN,
        Value::String(s) if s == "inf" => f64::INFINITY,
        Value::String(s) if s == "-inf" => f64::NEG_INFINITY,
        _ => value.as_f64().unwrap_or_else(|| panic!("not a number: {value}")),
    }
}

fn floats(value: &Value) -> Vec<f64> {
    value.as_array().unwrap().iter().map(f).collect()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| text(v).to_owned()).collect()
}

fn usize_of(value: &Value) -> usize {
    usize::try_from(value.as_u64().unwrap()).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap_or_else(|| panic!("not a list: {value}"))
}

/// A dock case's tile size: the case's own, or the default for cases written before the setting.
fn tile(case: &Value) -> f64 {
    case.get("tile").map_or(layout::TILE_PX, f)
}

#[test]
fn the_arc_is_laid_out_as_the_reference_lays_it_out() {
    let all = cases();
    assert!(list(&all["arc"]).len() > 80, "there are cases");
    for case in list(&all["arc"]) {
        let result = layout::arc(usize_of(&case["pinned"]), f(&case["spacing"]), tile(case));
        if let Some(error) = case.get("error") {
            assert_eq!(result.unwrap_err().0, text(error), "{case}");
            continue;
        }
        let (slots, apex) = result.unwrap();
        assert_eq!(apex, usize_of(&case["apex"]), "{case}");
        let got: Vec<Vec<f64>> = slots.iter().map(|s| vec![s.x, s.y, s.size, s.index as f64]).collect();
        let expected: Vec<Vec<f64>> = list(&case["slots"]).iter().map(floats).collect();
        assert_eq!(got, expected, "{case}");
    }
}

#[test]
fn magnification_and_the_extent_match() {
    let all = cases();
    for case in list(&all["magnify"]) {
        let (slots, _) = layout::arc(usize_of(&case["pinned"]), f(&case["spacing"]), tile(case)).unwrap();
        if let Some(magnification) = case.get("extent_magnification") {
            let (w, h) = layout::extent(&slots, f(magnification));
            assert_eq!(vec![w, h], floats(&case["extent"]), "{case}");
            continue;
        }
        let pointer = case["pointer"].as_array().map(|p| (f(&p[0]), f(&p[1])));
        assert_eq!(layout::magnified(&slots, pointer, f(&case["magnification"])), floats(&case["scales"]), "{case}");
    }
}

#[test]
fn the_orb_wakes_as_the_pointer_approaches_exactly_as_before() {
    let all = cases();
    for case in list(&all["wake"]) {
        let distance = case["distance"].as_f64();
        let look = wake::look(distance, f(&case["wake_distance"]), f(&case["radius"]));
        assert_eq!(vec![look.scale, look.opacity], floats(&case["look"]), "{case}");
    }
}

#[test]
fn the_burst_moves_every_tile_on_the_same_frames() {
    let all = cases();
    for case in list(&all["burst"]) {
        let (slots, apex) = layout::arc(usize_of(&case["pinned"]), 1.0, tile(case)).unwrap();
        let speed = f(&case["speed"]);
        assert_eq!(motion::burst_total_ms(&slots, apex, speed), f(&case["total"]), "{case}");
        for frame in list(&case["frames"]) {
            let values = floats(frame);
            let slot = slots[values[0] as usize];
            let got = motion::burst_frame(&slot, apex, values[1], speed);
            assert_eq!(vec![got.dx, got.dy, got.scale, got.opacity], values[2..].to_vec(), "{frame}");
        }
    }
}

#[test]
fn the_card_turns_as_before() {
    let all = cases();
    for case in list(&all["flip"]) {
        let angle = flip::angle_at(f(&case[0]));
        assert_eq!(angle, case[1].as_f64(), "{case}");
        assert_eq!(angle.map(flip::width_at), case[2].as_f64(), "{case}");
    }
}

#[test]
fn the_orb_draws_the_same_spots() {
    let all = cases();
    for case in list(&all["orb"]) {
        let theme = model::builtin(text(&case["theme"])).unwrap();
        let size = floats(&case["size"]);
        let spots = orb::spots(f(&case["t"]), &theme, size[0], size[1], case["awake"].as_bool().unwrap());
        let expected = list(&case["spots"]);
        assert_eq!(spots.len(), expected.len());
        for (spot, want) in spots.iter().zip(expected) {
            let got = json!([spot.x, spot.y, spot.rx, spot.ry, spot.angle, spot.colour.hex(), spot.alpha]);
            assert_eq!(&got, want, "{case}");
        }
    }
}

#[test]
fn the_calculator_answers_as_python_did() {
    let all = cases();
    let mut checked = 0;
    for case in list(&all["calculator"]) {
        let expected = case[1].as_str();
        assert_eq!(calculator::calculate(text(&case[0])).as_deref(), expected, "{}", case[0]);
        checked += 1;
    }
    assert!(checked > 300, "{checked}");
}

#[test]
fn addresses_urls_and_suggestions_are_read_as_before() {
    let all = cases();
    let cases = &all["web"];
    for case in list(&cases["addresses"]) {
        assert_eq!(web::typed_address(text(&case[0])).as_deref(), case[1].as_str(), "{case}");
    }
    for case in list(&cases["search_urls"]) {
        assert_eq!(web::search_url(text(&case[0])), text(&case[1]), "{case}");
    }
    for case in list(&cases["urls"]) {
        let url = text(&case[0]);
        if case[1].is_null() {
            assert_eq!(web::urlsplit(url), None, "{case}");
            continue;
        }
        let (host, path, query) = web::split_url(url);
        assert_eq!(json!([host, path, query]), case[1], "{case}");
        assert_eq!(web::host_of(url), text(&case[2]), "{case}");
        assert_eq!(web::page_key(url), text(&case[3]), "{case}");
        assert_eq!(web::is_search_page(url), case[4].as_bool().unwrap(), "{case}");
    }
    for case in list(&cases["suggestions"]) {
        let query = text(&case[0]);
        let found = match web::suggestion_url(query) {
            Some(_) => web::parse_suggestions(query, text(&case[1]).as_bytes()),
            None => Vec::new(),
        };
        assert_eq!(found, strings(&case[2]), "{case}");
    }
    for case in list(&cases["suggestion_urls"]) {
        assert_eq!(web::suggestion_url(text(&case[0])).as_deref(), case[1].as_str(), "{case}");
    }
}

#[test]
fn websites_rank_as_before() {
    let all = cases();
    let cases = &all["websites"];
    let scratch = tempfile::tempdir().unwrap();
    let profile = scratch.path().join("google-chrome").join("Default");
    fs::create_dir_all(&profile).unwrap();
    let conn = rusqlite::Connection::open(profile.join("History")).unwrap();
    conn.execute_batch(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)",
    )
    .unwrap();
    for row in list(&cases["history"]) {
        conn.execute(
            "INSERT INTO urls VALUES (?, ?, ?, ?, ?, 0)",
            rusqlite::params![text(&row[0]), text(&row[1]), row[2].as_i64(), row[3].as_i64(), row[4].as_i64()],
        )
        .unwrap();
    }
    drop(conn);
    fs::write(profile.join("Bookmarks"), cases["bookmarks"].to_string()).unwrap();
    let sites = web::Websites::new(std::slice::from_ref(&profile));
    let now = f(&cases["now"]);
    for case in list(&cases["searches"]) {
        let found = sites.search(text(&case[0]), usize_of(&case[1]), now);
        let got: Vec<Value> =
            found.iter().map(|s| json!([s.url, s.title, s.match_score, s.bonus, s.bookmarked, s.host])).collect();
        let expected: Vec<Value> =
            list(&case[2]).iter().map(|s| json!([s[0], s[1], f(&s[2]), f(&s[3]), s[4], s[5]])).collect();
        assert_eq!(got, expected, "{}", case[0]);
    }
}

fn apps_of(value: &Value) -> Vec<App> {
    list(value)
        .iter()
        .map(|a| App {
            id: text(&a["id"]).to_owned(),
            name: text(&a["name"]).to_owned(),
            generic: text(&a["generic"]).to_owned(),
            description: text(&a["description"]).to_owned(),
            keywords: strings(&a["keywords"]),
            executable: text(&a["executable"]).to_owned(),
            categories: strings(&a["categories"]),
            filename: text(&a["filename"]).to_owned(),
            icon: None,
        })
        .collect()
}

fn usage_from(value: &Value, folder: &Path) -> Usage {
    let path = folder.join("usage.json");
    fs::write(&path, value.to_string()).unwrap();
    Usage::new(path)
}

#[test]
fn the_launcher_ranks_as_before() {
    let all = cases();
    let cases = &all["ranking"];
    let apps = apps_of(&cases["apps"]);
    let scratch = tempfile::tempdir().unwrap();
    let usage = usage_from(&cases["usage"], scratch.path());
    let index = scratch.path().join("file-index.db");
    let mut db = store::Store::open(&index).unwrap();
    let entries: Vec<walker::Entry> = list(&cases["entries"])
        .iter()
        .map(|e| walker::Entry {
            path: text(&e[0]).to_owned(),
            name: text(&e[1]).to_owned(),
            is_dir: e[2].as_bool().unwrap(),
            mtime: 1_700_000_000.0,
            depth: i64::try_from(text(&e[0]).matches('/').count()).unwrap() - 2,
        })
        .collect();
    db.replace_all(entries.into_iter()).unwrap();
    db.set_state(store::IndexState::Ready).unwrap();
    drop(db);
    let home = Path::new("/home/u");
    let now = neodesk_shell::state::now();
    let rows = |sections: ranking::Sections| -> Value {
        Value::Array(
            sections
                .into_iter()
                .map(|(title, items)| {
                    let rows: Vec<Value> = items
                        .iter()
                        .map(|r| {
                            let icon = r.icon.as_ref().and_then(IconExt::to_string).map(|s| s.to_string());
                            json!([r.kind.name(), r.title, r.detail, r.kind_label, r.key, r.target, icon])
                        })
                        .collect();
                    json!([title, rows])
                })
                .collect(),
        )
    };
    let suggested = vec!["sug one".to_owned(), "sug two".to_owned()];
    for case in list(&cases["results"]) {
        let sources = ranking::Sources { apps: &apps, index: &index, home, websites: None, usage: &usage, now };
        assert_eq!(rows(ranking::results(text(&case[0]), &sources, &suggested)), case[1], "{}", case[0]);
    }
    let missing = scratch.path().join("missing.db");
    for case in list(&cases["no_index"]) {
        let sources = ranking::Sources { apps: &apps, index: &missing, home, websites: None, usage: &usage, now };
        assert_eq!(rows(ranking::results(text(&case[0]), &sources, &[])), case[1], "{}", case[0]);
    }
    for case in list(&cases["matches"]) {
        let got: Vec<Value> =
            ranking::match_apps(text(&case[0]), &apps, &usage).iter().map(|(s, a)| json!([s, a.id])).collect();
        assert_eq!(Value::Array(got), case[1], "{}", case[0]);
    }
    for case in list(&cases["app_scores"]) {
        let query = text(&case[1]);
        let lowered = store::lower(query);
        let words = store::words(&lowered);
        assert_eq!(ranking::app_score(text(&case[0]), &words, &lowered), f(&case[2]), "{case}");
    }
    for case in list(&cases["tilde"]) {
        assert_eq!(ranking::tilde(text(&case[0]), home), text(&case[1]), "{case}");
    }
}

#[test]
fn all_applications_filters_and_sorts_as_before() {
    let all = cases();
    let apps = apps_of(&all["ranking"]["apps"]);
    let cases = &all["all_apps"];
    assert_eq!(all_apps::categories(), strings(&cases["categories"]));
    let labels: Vec<&str> = all_apps::Sort::ALL.iter().map(|s| s.label()).collect();
    assert_eq!(labels, strings(&cases["sorts"]));
    let scratch = tempfile::tempdir().unwrap();
    let usage = usage_from(&all["ranking"]["usage"], scratch.path());
    let favorites = strings(&cases["favorites"]);
    let sizes: HashMap<String, PackageInfo> = cases["sizes"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(path, size)| {
            let info =
                PackageInfo { source: Source::Repository, package: None, size_bytes: size.as_u64(), system: false };
            (path.clone(), info)
        })
        .collect();
    for case in list(&cases["cases"]) {
        let shown = all_apps::visible(
            &apps,
            text(&case["query"]),
            text(&case["category"]),
            case["favorites_only"].as_bool().unwrap(),
            &|id| favorites.iter().any(|f| f == id),
        )
        .unwrap();
        for sort in all_apps::Sort::ALL {
            let got: Vec<String> =
                all_apps::ordered(&shown, sort, &usage, &sizes).iter().map(|a| a.id.clone()).collect();
            assert_eq!(got, strings(&case["ordered"][sort.label()]), "{case} {}", sort.label());
        }
    }
}

#[test]
fn package_details_are_read_as_before() {
    let all = cases();
    let cases = &all["packages"];
    for case in list(&cases["sizes"]) {
        assert_eq!(packages::parse_size(text(&case[0])), case[1].as_u64(), "{case}");
    }
    let info = packages::parse_info(text(&cases["answers"]["-Qi"]));
    let expected: HashMap<String, HashMap<String, String>> = serde_json::from_value(cases["info"].clone()).unwrap();
    assert_eq!(info, expected);
    let asked = std::cell::RefCell::new(Vec::new());
    let run = |argv: &[String]| -> Result<String, String> {
        asked.borrow_mut().push(argv.to_vec());
        Ok(text(&cases["answers"][argv[1].as_str()]).to_owned())
    };
    let found = packages::catalogue(&strings(&cases["files"]), &run).unwrap();
    let expected_asked: Vec<Vec<String>> = list(&cases["asked"]).iter().map(strings).collect();
    assert_eq!(*asked.borrow(), expected_asked);
    for (path, want) in cases["catalogue"].as_object().unwrap() {
        let got = &found[path];
        let source = match got.source {
            Source::Repository => "repository",
            Source::Foreign => "foreign",
            Source::Flatpak => "flatpak",
            Source::Windows => "windows",
            Source::Android => "android",
            Source::Unknown => "unknown",
        };
        assert_eq!(json!([source, got.package, got.size_bytes, got.system, got.removable()]), *want, "{path}");
    }
}

#[test]
fn every_monitor_shows_the_same_wallpaper() {
    let all = cases();
    let cases = &all["wallpaper"];
    let home = tempfile::tempdir().unwrap();
    for name in strings(&cases["files"]) {
        let path = home.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }
    for case in list(&cases["cases"]) {
        let s = &case["settings"];
        let settings = WallpaperConfig {
            mode: text(&s["mode"]).to_owned(),
            image: text(&s["image"]).to_owned(),
            colour: text(&s["colour"]).to_owned(),
            fit: text(&s["fit"]).to_owned(),
            per_monitor: strings(&s["per_monitor"]),
            slideshow_folder: text(&s["slideshow_folder"]).to_owned(),
            slideshow_minutes: s["slideshow_minutes"].as_i64().unwrap(),
            ..WallpaperConfig::default()
        };
        let found = wallpaper::background(&settings, text(&case["output"]), home.path(), f(&case["now"]));
        let image = found.image.map(|p| p.strip_prefix(home.path()).unwrap().to_string_lossy().into_owned());
        assert_eq!(image.as_deref(), case["image"].as_str(), "{case}");
        assert_eq!(found.colour, text(&case["colour"]), "{case}");
        assert_eq!(found.fit, text(&case["fit"]), "{case}");
    }
}

#[test]
fn usage_records_read_and_write_as_before() {
    let all = cases();
    for case in list(&all["usage"]) {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("usage.json");
        fs::write(&path, text(&case["text"])).unwrap();
        let mut usage = Usage::new(path.clone());
        for (key, boost) in case["boosts"].as_object().unwrap() {
            assert_eq!(usage.boost(key), f(boost), "{case} {key}");
        }
        usage.record("app:é", 12.5).unwrap();
        usage.record("x", 13.0).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text(&case["written"]), "{case}");
    }
}

#[test]
fn latency_figures_are_the_same() {
    let all = cases();
    for case in list(&all["latency"]) {
        let record = latency::Latency::default();
        for value in floats(&case["samples"]) {
            record.record("dock", value);
        }
        let stats = record.stats();
        let expected = case["stats"].as_object().unwrap();
        let kind = expected.keys().next().unwrap();
        assert_eq!(stats.get("dock"), expected.get(kind), "{case}");
    }
}

#[test]
fn pins_resolve_as_before() {
    let all = cases();
    let apps = apps_of(&all["ranking"]["apps"]);
    for case in list(&all["pins"]) {
        let home = tempfile::tempdir().unwrap();
        if let Some(list) = case["terminals"].as_str() {
            fs::write(home.path().join(TERMINALS_LIST), list).unwrap();
        }
        let roles = Roles { apps: &apps, config_home: home.path() };
        let pinned = strings(&case["pinned"]);
        let resolved: Vec<String> = roles.resolve(&pinned).into_iter().map(|a| a.id).collect();
        assert_eq!(resolved, strings(&case["resolved"]), "{case}");
        assert_eq!(roles.unpin(&pinned, "kitty.desktop"), strings(&case["unpin_kitty"]), "{case}");
        assert_eq!(roles.pin(&pinned, "gimp.desktop"), strings(&case["pin_gimp"]), "{case}");
    }
}
