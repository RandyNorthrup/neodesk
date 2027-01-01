// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's core, without GTK: the parts of files-community/Files (commit 802ee68) that do not draw,
//! translated file by file, and the Linux back ends that stand in for Files' Windows ones
//! (docs/native/files-port.md, "Architecture and crate layout").
//!
//! Every translated file says in its header which Files source it comes from and under which licence;
//! `crates/neodesk-explorer/PROVENANCE.toml` lists them and `tests/explorer_provenance.py` checks them.

pub mod address;
pub mod attributes;
pub mod calendar;
pub mod cleanup;
pub mod columns;
pub mod copy;
pub mod culture;
pub mod dates;
pub mod dotnet_collation;
pub mod dotnet_format;
pub mod drive_letters;
pub mod drives;
pub mod drop;
pub mod filesystems;
pub mod format;
pub mod grouping;
pub mod hidden;
pub mod history;
pub mod item;
pub mod layouts;
pub mod listing;
pub mod location;
pub mod motion;
pub mod names;
pub mod natural;
pub mod new_items;
pub mod operations;
pub mod options;
pub mod photo_import;
pub mod pins;
pub mod properties;
pub mod rectangle;
pub mod search;
pub mod seccomp;
pub mod sidebar_mode;
pub mod size;
pub mod sorting;
pub mod suggestions;
pub mod thumbnailers;
pub mod thumbnailing;
pub mod thumbnails;
pub mod trash;
pub mod workers;
pub mod zip;
