// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::{clickonce, office_c2r};

fuzz_target!(|data: &[u8]| {
    let _ = office_c2r::parse_regf_hive_to_wine_reg(data, "HKEY_LOCAL_MACHINE\\Software\\Fuzz");
    let _ = office_c2r::parse_vreg_hive_to_wine_parts(data);
    let _ = office_c2r::parse_c2r_binary_manifest(data);
    let _ = office_c2r::parse_c2r_unity_db_header(data);
    let _ = clickonce::parse_appref_ms(data);
    let _ = clickonce::parse_application_manifest(data);
    let _ = clickonce::parse_deployment_manifest(
        data,
        Some("https://example.com/app.application"),
        "app",
    );
});
