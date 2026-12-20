// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The power menu: the owner's fuzzel power menu, recreated inside NeoDesk (`neodesk.power_menu`).
//!
//!   model    what it shows and does: the script's lines, fuzzel's search and key bindings
//!   native   the C libraries fuzzel draws with (fontconfig, FreeType, HarfBuzz, pixman)
//!   font     fonts as fcft finds, measures and rasterises them
//!   render   the window's pixels, as fuzzel draws them
//!   actions  what a choice does (logind, Hyprland)
//!   window   the layer surface

pub mod actions;
pub mod font;
pub mod model;
pub mod native;
pub mod render;
pub mod window;
