// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! Native Rust port of the PipeWire audio test surface from `tests/integration/test_bar_audio.py`:
//! verifies WirePlumber `VolumeState` / `Level` / `Device` selection, description, rounding, and
//! live PipeWire integration probe when the host session audio graph is running.

use std::collections::HashMap;
use std::process::Command;

use glib::prelude::ToVariant;
use neodesk_services::audio::{
    Device, Level, VolumeState, describe, device_volume, level_of, percent_of, shown_sink, state_of,
};

fn variant_from_pairs(pairs: &[(&str, glib::Variant)]) -> glib::Variant {
    let mut map: HashMap<String, glib::Variant> = HashMap::new();
    for (k, v) in pairs {
        map.insert((*k).to_owned(), v.clone());
    }
    map.to_variant()
}

#[test]
fn percent_and_level_decoding_handle_bounds_and_channel_volumes() {
    assert_eq!(percent_of(0.0), 0);
    assert_eq!(percent_of(0.5), 50);
    assert_eq!(percent_of(1.0), 100);
    assert_eq!(percent_of(1.5), 150);

    let state_var = variant_from_pairs(&[("volume", 0.72_f64.to_variant()), ("mute", false.to_variant())]);
    let level = level_of(Some(&state_var)).expect("level decoded");
    assert!((level.volume - 0.72).abs() < 1e-6);
    assert!(!level.muted);
    assert!(level.matches(&Level { volume: 0.72, muted: false }));
    assert!(!level.matches(&Level { volume: 0.72, muted: true }));

    let parsed = state_of(Some(&state_var)).expect("state_of");
    assert_eq!(parsed, VolumeState { percent: 72, muted: false });
    assert_eq!(device_volume(Some(&state_var)), Some(VolumeState { percent: 72, muted: false }));
}

#[test]
fn shown_sink_prefers_playing_default_and_describes_friendly_device_roles() {
    let speakers = Device {
        id: 42,
        name: "alsa_output.pci-0000_00_1f.3.analog-stereo".to_owned(),
        description: "Built-in Audio".to_owned(),
        nick: "MacBook Speakers".to_owned(),
        media_class: "Audio/Sink".to_owned(),
        bus: "pci".to_owned(),
        codec: String::new(),
        volume: Some(VolumeState { percent: 60, muted: false }),
        playing: true,
    };
    let headphones = Device {
        id: 77,
        name: "bluez_output.AA_BB_CC".to_owned(),
        description: "Studio Headphones".to_owned(),
        nick: String::new(),
        media_class: "Audio/Sink".to_owned(),
        bus: "bluetooth".to_owned(),
        codec: "aac".to_owned(),
        volume: Some(VolumeState { percent: 80, muted: false }),
        playing: true,
    };
    assert_eq!(shown_sink(42, &[&speakers, &headphones]), 42);
    assert_eq!(shown_sink(999, &[&headphones]), 77);

    let (kind, name, detail) = describe(&speakers);
    assert_eq!(kind, "Output");
    assert_eq!(name, "Built-in Audio");
    assert_eq!(detail, "");

    let (bt_kind, bt_name, bt_detail) = describe(&headphones);
    assert_eq!(bt_kind, "Bluetooth");
    assert_eq!(bt_name, "Studio Headphones");
    assert_eq!(bt_detail, "AAC");
}

#[test]
fn live_pipewire_volume_query_returns_valid_percentage_when_available() {
    let Ok(out) = Command::new("wpctl").args(["get-volume", "@DEFAULT_AUDIO_SINK@"]).output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let volume_token = text.split_whitespace().nth(1).expect("wpctl Volume: <float>");
    let vol: f64 = volume_token.parse().expect("valid float volume");
    let pct = percent_of(vol);
    assert!((0..=200).contains(&pct), "unexpected live sink volume: {pct}% ({text})");
}
