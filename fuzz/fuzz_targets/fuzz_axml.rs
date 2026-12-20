// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::android;

fuzz_target!(|data: &[u8]| {
    let _ = android::parse_axml(data);
});
