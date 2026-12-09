// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust native compatibility & gaming core for NeoDesk (`v0.3.0`).
//!
//! Zero VMs, zero RDP, zero `unsafe` code (`unsafe_code = "deny"`):
//! - [`pe`]: Pure-Rust PE32/PE32+ (`.exe`/`.dll`) inspector, `RT_GROUP_ICON`/`RT_ICON` extractor, and `VS_VERSION_INFO` reader.
//! - [`lnk`]: Pure-Rust Windows `.lnk` (`MS-SHLLINK`) Shell Link parser replacing `winemenubuilder.exe`.
//! - [`prefix`]: Isolated per-app Wine 11 (`winewayland.drv`) / GE-Proton (`umu-run`) prefix lifecycle, registry theme sync, and atomic 1-click uninstall.
//! - [`games`]: Unified Steam (`appmanifest_*.acf`) & Heroic library indexer and native `NeoDesk Game Mode` runtime planner (`/dev/ntsync`, `sched_ext`/`scx_lavd`).
//! - [`recipes`]: Zero-VM, zero-Windows-license Automatic App Recipe Engine (Ableton Live/`wineasio`, `DaVinci` Resolve, Affinity, Office, `QuickBooks`, creative tools).

pub mod games;
pub mod lnk;
pub mod ops;
pub mod pe;
pub mod prefix;
pub mod recipes;
