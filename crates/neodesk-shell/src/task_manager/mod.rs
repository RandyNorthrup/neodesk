// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Built-in Task Manager overlay (`neodesk task-manager`).
//!
//! Centered frosted-glass overlay matching Settings, providing live process monitoring, Cairo performance graphs
//! (CPU, Memory, Disk, Network, GPU), XDG startup apps, per-user totals, process details/priority controls, and
//! user/system systemd service management.

pub mod charts;
pub mod system;
pub mod window;

pub use window::{Tab, TaskManager};
