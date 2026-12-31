// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The native key OSD reproduces the Python reference case by case (`tests/conformance/osd_cases.json`, made by
//! `tests/conformance/make_osd_cases.py`): what every card shows, what a player is shown as right after a key, and
//! the volume a volume key asks for.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::fs;
use std::path::Path;

use neodesk_services::audio::Level;
use neodesk_services::players::MediaState;
use neodesk_shell::osd::actions::volume_after;
use neodesk_shell::osd::cards::{self, Card};
use serde_json::{Value, json};

fn cases() -> Value {
    let file = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/conformance/osd_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn shown(card: &Card) -> Value {
    json!({
        "kind": card.kind, "icon": card.icon, "title": card.title, "value": card.value, "detail": card.detail,
        "fraction": card.fraction, "dimmed": card.dimmed,
    })
}

fn int(value: &Value) -> i64 {
    value.as_i64().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn state(value: &Value) -> Option<MediaState> {
    value.as_object().map(|s| MediaState {
        status: text(&s["status"]).to_owned(),
        title: text(&s["title"]).to_owned(),
        artist: text(&s["artist"]).to_owned(),
        player: text(&s["player"]).to_owned(),
    })
}

fn media(state: &MediaState) -> Value {
    json!({"status": state.status, "title": state.title, "artist": state.artist, "player": state.player})
}

#[test]
fn every_card_shows_what_the_reference_showed() {
    let all = cases();
    for case in all["brightness"].as_array().unwrap() {
        assert_eq!(shown(&cards::brightness_card(int(&case["percent"]))), case["card"], "{case}");
    }
    for case in all["keyboard"].as_array().unwrap() {
        assert_eq!(shown(&cards::keyboard_card(int(&case["percent"]))), case["card"], "{case}");
    }
    for case in all["volume"].as_array().unwrap() {
        let card = cards::volume_card(int(&case["percent"]), case["muted"].as_bool().unwrap(), text(&case["device"]));
        assert_eq!(shown(&card), case["card"], "{case}");
    }
    assert_eq!(shown(&cards::no_output_card()), all["no_output"]);
    for case in all["media"].as_array().unwrap() {
        let card = cards::media_card(state(&case["state"]).as_ref(), case["key"].as_str());
        assert_eq!(shown(&card), case["card"], "{case}");
    }
}

#[test]
fn a_player_is_shown_where_a_key_sends_it() {
    for case in cases()["expected"].as_array().unwrap() {
        let before = state(&case["state"]).unwrap();
        let after = cards::expected(&before, case["key"].as_str(), case["before"].as_str());
        assert_eq!(media(&after), case["shown"], "{case}");
    }
}

#[test]
fn a_volume_key_asks_for_what_wpctl_would() {
    for case in cases()["volume_after"].as_array().unwrap() {
        let level = Level { volume: case["volume"].as_f64().unwrap(), muted: case["muted"].as_bool().unwrap() };
        let after = volume_after(level, text(&case["action"])).unwrap();
        assert_eq!(json!({"volume": after.volume, "muted": after.muted}), case["after"], "{case}");
    }
}
