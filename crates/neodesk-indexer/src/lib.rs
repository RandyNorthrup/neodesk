// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's file index: which files and folders are indexed (walker), the SQLite index the launcher searches
//! (store) and the service that keeps it in step with the filesystem (service).

pub mod service;
pub mod store;
pub mod walker;
