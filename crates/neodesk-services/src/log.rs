// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Warnings to the journal, as the Python services gave them: the bare message on standard error.

use std::io::{self, Write};

/// Write a warning (one line, or several for a reason that has them).
pub fn warn(message: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "{message}");
}
