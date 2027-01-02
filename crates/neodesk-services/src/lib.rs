// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The desktop's services, shared by the bar, the desktop process and Settings: sound devices and volumes through
//! WirePlumber ([`audio`]), the media players over MPRIS ([`players`]), the backlights through logind
//! ([`backlight`]), NetworkManager's objects ([`nm`]) and the D-Bus calls and signals they are read with ([`dbus`]).
//!
//! The `neodesk` command does not link this crate: every key pays for what the command loads, and WirePlumber is
//! not light. A program that needs a service links it here, so each service has one implementation.

pub mod audio;
pub mod backlight;
pub mod backup;
pub mod calendar;
pub mod capture;
pub mod clipboard;
pub mod compositor;
pub mod dbus;
pub mod ddc;
pub mod disks;
pub mod flip;
pub mod fprint;
pub mod idle;
pub mod keep_awake;
pub mod listeners;
mod log;
pub mod maintenance;
pub mod network_shares;
pub mod night_light;
pub mod nm;
pub mod notifications;
pub mod onedrive;
pub mod players;
pub mod polkit;
pub mod power_actions;
pub mod qr;
pub mod security;
pub mod speedtest;
pub mod strip_widgets;
pub mod theming;
pub mod timers;
pub mod tray_prefs;
pub mod udisks;
pub mod updates;
pub mod wine_session;
