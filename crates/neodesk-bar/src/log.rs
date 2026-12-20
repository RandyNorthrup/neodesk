// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The bar's messages to the journal, as the Python bar's logging gave them: warnings and errors only, each the bare
//! message on standard error (Python's last-resort handler), nothing below a warning.

use std::io::{self, Write};

/// Write a warning or an error (one line, or several for a reason that has them).
pub fn warn(message: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "{message}");
}
