// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The renderers with code of their own (the template-only surfaces render through
//! [`literals::render_template`](super::literals::render_template)). Every renderer is pure.

pub mod icons;
pub mod kitty;
pub mod neodesk_css;
