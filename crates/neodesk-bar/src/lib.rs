// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's bar: the owner's Waybar, recreated (`neodesk.bar`).
//!
//! The same modules in the same places (workspaces with hover thumbnails on the left, the clock in the middle,
//! Bluetooth, network, volume, battery and the tray on the right), the same rose gold look and the same text, and
//! each item opens the same flyout it opened from Waybar.

pub use neodesk_services::audio;
pub mod bars;
pub mod battery;
pub mod bluez;
pub use neodesk_services::dbus;
pub mod flyouts;
pub mod icons;
pub mod label;
pub mod layer;
pub mod log;
pub mod menubar;
pub mod menubar_widgets;
pub mod nm;
pub mod notifications;
pub mod power;
pub mod privacy;
pub mod recording;
pub mod sources;
pub mod text;
pub mod theming;
pub mod thumbnails;
pub mod timedate;
pub mod tooltip;
pub mod tray;
pub mod traymenu;
pub mod window;
