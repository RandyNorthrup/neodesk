// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::pe;

fuzz_target!(|data: &[u8]| {
    let _ = pe::inspect(data);
    let _ = pe::inspect_msi(data);
});
