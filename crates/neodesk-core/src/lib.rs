// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's shared core: the config file, XDG paths, the request protocol between NeoDesk's processes, themes,
//! desktop entries, launching and the compositor. Every NeoDesk binary builds on it.

#[cfg(feature = "gtk")]
pub mod a11y;
pub mod adblock;
#[cfg(feature = "gtk")]
pub mod app_theme;
pub mod appmenu;
#[cfg(feature = "gtk")]
pub mod backdrop;
pub mod battery;
pub mod biometric;
pub mod bus_names;
pub mod cluster;
pub mod cluster_llm;
pub mod compositor;
pub mod config;
pub mod config_watch;
pub mod desktop_entries;
pub mod devices;
pub mod drive_share;
pub mod drives;
pub mod helper;
pub mod hotspot;
pub mod i18n;
pub mod ipc;
pub mod launching;
pub mod lock_config;
pub mod media;
pub mod memory;
pub mod menubar;
pub mod migrate;
pub mod nvidia;
pub mod paths;
pub mod process;
pub mod pyjson;
pub mod pyrepr;
pub mod pyvalue;
#[cfg(feature = "gtk")]
pub mod question;
pub mod responsive;
pub mod restrictions;
pub mod session;
pub mod shortcuts;
pub mod text;
pub mod theme;
pub mod web_shortcut;
#[cfg(feature = "gtk")]
pub mod window_size;
