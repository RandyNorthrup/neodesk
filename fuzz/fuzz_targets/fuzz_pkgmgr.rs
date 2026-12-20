// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::pkgmgr;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let manifest = pkgmgr::parse_winget_manifest(&text);
    let _ = pkgmgr::select_best_winget_installer(&manifest, None);
    let _ = pkgmgr::parse_winget_locale(&text);
    let _ = pkgmgr::parse_choco_atom_feed(&text);
    let _ = pkgmgr::parse_nuspec(&text);
    let _ = pkgmgr::split_windows_args(&text);
});
