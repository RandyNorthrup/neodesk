// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's resident desktop process: the dock and All applications (one surface), the launcher, Settings, the key
//! OSD, the power menu, the window switcher, the wallpaper and the UI kit they are built from.

pub mod all_apps;
pub mod apps;
pub mod clipboard;
pub mod cluster;
pub mod colour_picker;
pub mod config_watch;
pub mod device_manager;
pub mod dock;
pub mod drive_share;
pub mod drives;
pub mod emoji;
pub mod help_overlay;
pub mod ics_viewer;
pub mod idle;
pub mod keyboard;
pub mod latency;
pub mod launcher;
pub mod media;
pub mod memory;
pub mod night_light;
pub mod not_responding;
pub mod notifications;
pub mod osd;
pub mod overview;
pub mod packages;
pub mod polkit;
pub mod power_menu;
pub mod preload;
pub mod reminders;
pub mod screensaver;
pub mod screenshot;
pub mod session_end;
pub mod settings;
pub mod shell;
pub mod snap;
pub mod state;
pub mod switcher;
pub mod task_manager;
pub mod trace;
pub mod ui;
pub mod wallpaper;
pub mod wallpaper_live;
