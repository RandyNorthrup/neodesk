// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `Super+Alt+S` opens NeoDesk's visual Window Snap Zones overlay (`neodesk snap toggle`).

use neodesk_core::compositor::hyprland_settings::{Bind, Store};

use crate::screenshot::keys::same;

/// Key combination for Window Snap Zones (`Super+Alt+S`).
pub const KEY: &str = "SUPER + ALT + S";
/// Command executed by the binding.
pub const COMMAND: &str = "neodesk snap toggle";

/// The binding definition.
#[must_use]
pub fn bind() -> Bind {
    Bind { keys: KEY.to_owned(), command: COMMAND.to_owned(), release: false }
}

/// Return `binds_now` with NeoDesk's snap-zones binding preserved once at the end.
#[must_use]
pub fn with_key(binds_now: &[Bind]) -> Vec<Bind> {
    let mut wanted: Vec<Bind> = binds_now.iter().filter(|b| b.command != COMMAND).cloned().collect();
    wanted.push(bind());
    wanted
}

/// Write `Super+Alt+S` into NeoDesk's Hyprland settings file; returns whether the bindings changed.
///
/// # Errors
/// Returns an error if the bindings could not be saved or Hyprland could not reload.
pub fn apply(hypr: &mut Store) -> Result<bool, String> {
    let wanted = with_key(&hypr.settings.binds);
    if same(&wanted, &hypr.settings.binds) {
        return Ok(false);
    }
    hypr.set_binds(wanted).map_err(|err| err.to_string())?;
    hypr.reload().map_err(|err| err.to_string())?;
    Ok(true)
}
