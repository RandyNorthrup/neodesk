// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust native Windows app, console ROM, and gaming core for NeoDesk.
//!
//! Zero VMs, zero RDP, zero `unsafe` code (`unsafe_code = "deny"`):
//! - [`pe`]: Pure-Rust PE32/PE32+ (`.exe`/`.dll`) & OLE2 `.msi` inspector, `VS_VERSION_INFO` reader,
//!   import/CLR analyzer, installer fingerprinter, `RT_GROUP_ICON`/`RT_ICON` extractor, and zero-config `RuntimePlan` synthesizer.
//! - [`lnk`]: Pure-Rust Windows `.lnk` (`MS-SHLLINK`) Shell Link parser replacing `winemenubuilder.exe`.
//! - [`prefix`]: Isolated per-app Wine 11 (`winewayland.drv`) / GE-Proton (`umu-run`) prefix lifecycle,
//!   `HiDPI` & user-folder sync, theme palette sync, Start Menu `.lnk` discovery, and atomic 1-click uninstall.
//! - [`registry`] and [`file_types`]: the file and link types that an app registered, so that it opens them here too.
//! - [`rom`]: Native 1-click console ROM engine covering 43 systems with header fingerprinting,
//!   optional firmware vault + legal setup guides, per-ROM settings, and live slide-down menu control.
//! - [`games`]: Unified multi-drive Steam, Epic, GOG, Amazon, native Linux, standalone, and ROM library indexer
//!   plus `NeoDesk Game Mode` host capability detection.
//! - [`installer_script`]: Native OS scripted game installer engine (Lutris YAML/JSON script &
//!   community catalog compatible) plus verified built-in 1-click PC storefront scripts.
//! - [`recipes`]: Zero-VM, zero-Windows-license Automatic App Optimization Profiles & PC Game Storefronts.

pub mod android;
pub mod ble_hci;
pub mod clickonce;
pub mod file_types;
pub mod games;
pub mod installer_script;
pub mod lnk;
pub mod office_c2r;
pub mod ops;
pub mod pe;
pub mod pkgmgr;
pub mod prefix;
pub mod recipes;
pub mod registry;
pub mod rom;
