// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native On-Screen Keyboard (`neodesk keyboard`, `zwp_virtual_keyboard_v1`, 3D Emoji flip card, `Super+Ctrl+K`).

pub mod keys;
pub mod layout;
pub mod virtual_kb;
pub mod window;

pub use window::OnScreenKeyboard;
