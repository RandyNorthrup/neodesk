// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk native Wayland session lock screen (`ext-session-lock-v1`).
//!
//! Runs as an isolated binary (`neodesk-lock`) independent of `neodesk-shell` so a desktop-shell restart or crash
//! never unlocks the session. Supports PAM password verification (including `pam_faillock` messages), concurrent
//! `fprintd` / Touch ID verification, T2 SEP lockout hints, multi-monitor surfaces, and NeoDesk glass theming.

pub mod config;
pub mod fprint;
pub mod keyring;
pub mod state;
pub mod ui;
