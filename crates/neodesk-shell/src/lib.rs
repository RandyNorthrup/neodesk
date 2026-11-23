//! NeoDesk's resident desktop process: the dock and All applications (one surface), the launcher, the wallpaper
//! and the UI kit they are built from; the surfaces not native yet are handed to the Python implementation.

pub mod all_apps;
pub mod apps;
pub mod config_watch;
pub mod dock;
pub mod handover;
pub mod latency;
pub mod launcher;
pub mod memory;
pub mod osd;
pub mod packages;
pub mod power_menu;
pub mod shell;
pub mod state;
pub mod switcher;
pub mod trace;
pub mod ui;
pub mod wallpaper;
