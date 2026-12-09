// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk OS bare-metal installer library and Sand-themed GTK 4 GUI.
//!
//! Pure, testable planning and cryptography live in [`crypto`], [`disk`], [`hardware`], and
//! [`engine`]; [`window`] renders the full-screen Sand frosted-glass installer UI.

pub mod crypto;
pub mod disk;
pub mod engine;
pub mod hardware;
pub mod live;
pub mod showcase;
pub mod window;
