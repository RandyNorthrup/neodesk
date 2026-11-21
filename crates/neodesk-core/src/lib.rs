//! NeoDesk's shared core: the config file, XDG paths, the request protocol between NeoDesk's processes,
//! themes and desktop entries. Every NeoDesk binary builds on it.

pub mod config;
pub mod ipc;
pub mod paths;
pub mod pyrepr;
