// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Links `libpam` for `neodesk-pam` and its `pam_neodesk_pin.so` PAM module.

fn main() {
    println!("cargo:rustc-link-lib=pam");
}
