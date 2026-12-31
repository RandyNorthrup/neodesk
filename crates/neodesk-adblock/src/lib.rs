// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's ad blocker.
//!
//! `systemd-resolved` asks a hook service before every name lookup (`io.systemd.Resolve.Hook`, a Varlink interface).
//! [`service`] is that service: it answers "no such name" for the names in the block list ([`list`]) and leaves all
//! others alone. [`update`] fetches a new block list every week. The switch, the allowed names and the files are in
//! `neodesk_core::adblock`.

pub mod list;
pub mod service;
pub mod update;
