// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![no_main]
use libfuzzer_sys::fuzz_target;
use neodesk_compat_core::rom;

fuzz_target!(|data: &[u8]| {
    for name in ["game.nes", "game.sfc", "game.gba", "game.nds", "game.z64", "game.iso", "game.xci"] {
        let _ = rom::inspect_rom_bytes(name, data);
    }
});
