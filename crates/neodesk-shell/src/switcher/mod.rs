// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The window switcher (Mission Control key, F3), recreated from desktop-menus (`neodesk.switcher`).
//!
//!   model   what it shows and how it is laid out, without GTK
//!   thumb   a picture of a fixed size
//!   window  the surface: its three views, keys, clicks and captures

pub mod model;
pub mod thumb;
pub mod window;
