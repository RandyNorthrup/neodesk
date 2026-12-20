// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::lnk;

fuzz_target!(|data: &[u8]| {
    let _ = lnk::parse(data);
});
