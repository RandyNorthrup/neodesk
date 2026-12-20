// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The key OSD: the top-row keys make their change and show a rose gold card at the top right (`neodesk.osd`).
//!
//! Recreated from desktop-osd: the same actions, card, place, timing and arithmetic. The card lives in the desktop
//! process; `neodesk osd <action>` hands it the action, and when the process is not running `neodesk-shell osd
//! <action>` makes the change itself, without a card, so the keys keep working ([`without_host`]).
//!
//!   actions  the keys and their changes (logind, WirePlumber, MPRIS)
//!   cards    what each card shows
//!   card     the card on screen

pub mod actions;
pub mod card;
pub mod cards;
pub mod events;

use neodesk_services::players::Players;

/// Make a key's change in this process, without a card (the desktop process is not running).
///
/// # Errors
/// Nothing was changed: the action is unknown, there is no light, no player or no sound output.
pub fn without_host(action: &str) -> Result<(), String> {
    if let Some(steps) = actions::step_of(&actions::LIGHT_KEYS, action) {
        actions::system_lights().screen.step(steps).map(drop).map_err(|e| e.to_string())
    } else if let Some(steps) = actions::step_of(&actions::KEYBOARD_KEYS, action) {
        actions::system_lights().keyboard.step(steps).map(drop).map_err(|e| e.to_string())
    } else if actions::VOLUME_KEYS.contains(&action) || action == actions::MIC_MUTE_KEY {
        actions::volume_once(action)
    } else if let Some(key) = actions::media_of(action) {
        let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|err| format!("there is no session bus to find the media players on: {}", err.message()))?;
        let (name, _before) = Players::new(session).control(key).map_err(|e| e.to_string())?;
        name.map(drop).ok_or_else(|| "no media player is running".to_owned())
    } else if actions::SHOW.contains(&action) {
        Ok(()) // a card without a change: without the host there is nothing to show
    } else {
        Err(format!("unknown action {}", neodesk_core::pyrepr::string(action)))
    }
}
