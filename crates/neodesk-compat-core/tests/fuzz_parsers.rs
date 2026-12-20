// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Adversarial mutation & boundary fuzz stress tests across every untrusted binary and text parser
//! in `neodesk-compat-core` (PE32/PE32+, OLE2 MSI, MS-SHLLINK `.lnk`, Console ROM headers,
//! Android Binary XML `AXML`, Office Click-to-Run manifests & `regf` hives, `ClickOnce` manifests,
//! `winget` YAML manifests, and Chocolatey `OData` Atom / `NuSpec` XML).
//!
//! Guarantees zero panics, zero integer overflows (debug assertions enabled), and zero path
//! traversal escapes across thousands of structured + pseudo-random mutated inputs.

use neodesk_compat_core::{android, clickonce, lnk, office_c2r, pe, pkgmgr, rom};

/// Deterministic xorshift64* PRNG so fuzz regressions reproduce identically across every CI runner.
struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        #[allow(clippy::cast_possible_truncation)]
        {
            (self.next_u64() as usize) % bound
        }
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }

    fn mutate(&mut self, seed: &[u8]) -> Vec<u8> {
        let mut out = seed.to_vec();
        if out.is_empty() {
            let len = self.next_usize(128) + 1;
            out.resize(len, 0);
            self.fill_bytes(&mut out);
            return out;
        }
        let ops = 1 + self.next_usize(6);
        for _ in 0..ops {
            match self.next_usize(5) {
                0 if !out.is_empty() => {
                    let idx = self.next_usize(out.len());
                    out[idx] ^= 1_u8 << self.next_usize(8);
                }
                1 if !out.is_empty() => {
                    let idx = self.next_usize(out.len());
                    out[idx] = [0x00, 0x01, 0x7f, 0x80, 0xff][self.next_usize(5)];
                }
                2 if out.len() > 2 => {
                    let new_len = self.next_usize(out.len());
                    out.truncate(new_len);
                }
                3 if out.len() < 8192 => {
                    let extra = self.next_usize(64);
                    let start = out.len();
                    out.resize(start + extra, 0);
                    self.fill_bytes(&mut out[start..]);
                }
                _ => {
                    if out.len() >= 4 {
                        let idx = self.next_usize(out.len() - 3);
                        let v = [0_u32, 1, 0x7fff_ffff, 0xffff_ffff][self.next_usize(4)];
                        out[idx..idx + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        out
    }
}

fn minimal_pe_seed() -> Vec<u8> {
    let mut pe_buf = vec![0_u8; 0x240];
    pe_buf[0..2].copy_from_slice(b"MZ");
    pe_buf[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
    pe_buf[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe_buf[0x84..0x86].copy_from_slice(&0x8664_u16.to_le_bytes());
    pe_buf[0x86..0x88].copy_from_slice(&1_u16.to_le_bytes());
    pe_buf[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
    pe_buf[0x98..0x9a].copy_from_slice(&0x020b_u16.to_le_bytes());
    pe_buf[0x98 + 68..0x98 + 70].copy_from_slice(&2_u16.to_le_bytes());
    pe_buf
}

fn minimal_lnk_seed() -> Vec<u8> {
    let mut buf = vec![0_u8; 128];
    buf[0..4].copy_from_slice(&0x4c_u32.to_le_bytes());
    buf[4..20].copy_from_slice(&[
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
    ]);
    buf[20..24].copy_from_slice(&0x0000_0083_u32.to_le_bytes());
    buf
}

fn minimal_axml_seed() -> Vec<u8> {
    let mut buf = vec![0_u8; 96];
    buf[0..2].copy_from_slice(&0x0003_u16.to_le_bytes());
    buf[2..4].copy_from_slice(&8_u16.to_le_bytes());
    buf[4..8].copy_from_slice(&96_u32.to_le_bytes());
    buf[8..10].copy_from_slice(&0x0001_u16.to_le_bytes());
    buf[10..12].copy_from_slice(&28_u16.to_le_bytes());
    buf[12..16].copy_from_slice(&64_u32.to_le_bytes());
    buf
}

fn minimal_regf_seed() -> Vec<u8> {
    let mut buf = vec![0_u8; 4096 + 256];
    buf[0..4].copy_from_slice(b"regf");
    buf[36..40].copy_from_slice(&0x20_u32.to_le_bytes());
    buf[4096..4100].copy_from_slice(b"hbin");
    buf[4104..4108].copy_from_slice(&4096_u32.to_le_bytes());
    buf
}

#[test]
fn fuzz_pe_and_msi_parsers_never_panic() {
    let mut rng = XorShift64(0x5EED_0001_CAFE_BABE);
    let seeds: [&[u8]; 4] =
        [&[], b"MZ", &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0], &minimal_pe_seed()];
    for seed in seeds {
        let _ = pe::inspect(seed);
        let _ = pe::inspect_msi(seed);
        for _ in 0..400 {
            let mutated = rng.mutate(seed);
            let _ = pe::inspect(&mutated);
            let _ = pe::inspect_msi(&mutated);
        }
    }
    let mut random = vec![0_u8; 512];
    for _ in 0..400 {
        let len = rng.next_usize(512);
        rng.fill_bytes(&mut random[..len]);
        let _ = pe::inspect(&random[..len]);
        let _ = pe::inspect_msi(&random[..len]);
    }
}

#[test]
fn fuzz_lnk_rom_and_axml_parsers_never_panic() {
    let mut rng = XorShift64(0x5EED_0002_DEAD_BEEF);
    let lnk_seed = minimal_lnk_seed();
    let axml_seed = minimal_axml_seed();
    let rom_names = [
        "game.nes", "game.sfc", "game.gba", "game.nds", "game.z64", "game.iso", "game.xci", "game.nsp", "game.gdi",
        "game.bin",
    ];
    for i in 0..500 {
        let m_lnk = rng.mutate(&lnk_seed);
        let _ = lnk::parse(&m_lnk);

        let m_axml = rng.mutate(&axml_seed);
        let _ = android::parse_axml(&m_axml);

        let name = rom_names[i % rom_names.len()];
        let _ = rom::inspect_rom_bytes(name, &m_lnk);
    }
}

#[test]
fn fuzz_pkgmgr_yaml_xml_and_args_never_panic() {
    let mut rng = XorShift64(0x5EED_0003_FACE_FEED);
    let yaml_seed = b"PackageIdentifier: Foo.Bar\nPackageVersion: 1.0\nInstallerType: zip\nInstallers:\n- Architecture: x64\n  InstallerUrl: https://example.com/a.zip\n  InstallerSha256: abcd\n  InstallerSwitches:\n    Silent: /S\n  NestedInstallerFiles:\n  - RelativeFilePath: bin/foo.exe\n    PortableCommandAlias: foo\n";
    let xml_seed = b"<?xml version=\"1.0\"?><feed><entry><title>pkg</title><content src=\"https://x/a\"/><m:properties><d:Id>pkg</d:Id><d:Version>1.0</d:Version><d:Dependencies>a:1:|b:2:</d:Dependencies></m:properties></entry></feed>";
    let nuspec_seed = b"<package><metadata><id>foo</id><version>1.0</version><dependencies><dependency id=\"bar\" version=\"1.0\"/></dependencies></metadata></package>";

    for _ in 0..500 {
        let y_bytes = rng.mutate(yaml_seed);
        let y_str = String::from_utf8_lossy(&y_bytes);
        let m = pkgmgr::parse_winget_manifest(&y_str);
        let _ = pkgmgr::select_best_winget_installer(&m, None);
        let _ = pkgmgr::parse_winget_locale(&y_str);
        let _ = pkgmgr::split_windows_args(&y_str);
        let _ = pkgmgr::xml_unescape(&y_str);

        let x_bytes = rng.mutate(xml_seed);
        let x_str = String::from_utf8_lossy(&x_bytes);
        let _ = pkgmgr::parse_choco_atom_feed(&x_str);

        let n_bytes = rng.mutate(nuspec_seed);
        let n_str = String::from_utf8_lossy(&n_bytes);
        let _ = pkgmgr::parse_nuspec(&n_str);
    }
}

#[test]
fn fuzz_office_c2r_and_clickonce_parsers_never_panic_or_escape() {
    let mut rng = XorShift64(0x5EED_0004_1234_5678);
    let regf = minimal_regf_seed();
    let xml_seed = b"<assembly><assemblyIdentity name=\"App\" version=\"1.0.0.0\"/><deployment/><dependency><dependentAssembly codebase=\"sub/app.exe.manifest\"/></dependency><file name=\"a/b.dll\" size=\"10\"/></assembly>";
    let traversal_inputs = [
        "../../../etc/passwd",
        "..\\..\\Windows\\System32\\cmd.exe",
        "/etc/shadow",
        "C:\\Windows\\win.ini",
        "foo/../../bar",
        "a/b/\0/c",
    ];
    for evil in traversal_inputs {
        assert!(clickonce::sanitize_relative_path(evil).is_none(), "traversal must be rejected: {evil}");
        let clean = office_c2r::sanitize_c2r_db_path(evil, evil);
        assert!(!clean.contains(".."), "sanitized c2r path must never contain '..': {clean}");
    }
    for _ in 0..400 {
        let m_reg = rng.mutate(&regf);
        let _ = office_c2r::parse_regf_hive_to_wine_reg(&m_reg, "HKEY_LOCAL_MACHINE\\Software\\Test");
        let _ = office_c2r::parse_vreg_hive_to_wine_parts(&m_reg);
        let _ = office_c2r::parse_c2r_binary_manifest(&m_reg);
        let _ = office_c2r::parse_c2r_unity_db_header(&m_reg);

        let m_xml = rng.mutate(xml_seed);
        let _ = clickonce::parse_appref_ms(&m_xml);
        let _ = clickonce::parse_application_manifest(&m_xml);
        let _ = clickonce::extract_bootstrapper_application_url(&m_xml);
        let _ = clickonce::parse_deployment_manifest(&m_xml, Some("https://example.com/app.application"), "app");
    }
}
