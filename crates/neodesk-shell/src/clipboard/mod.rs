// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Clipboard History overlay (`Super+Shift+V`) and Clipboard Typer (`Super+Ctrl+V`).

pub mod keys;
pub mod typer;
pub mod window;

pub use window::ClipboardOverlay;
