// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust ISO/IEC 18004 QR code encoder (byte mode, error correction level M, versions 1–10).
//!
//! Used by the Wi-Fi Password overlay in `neodesk-bar` to render crisp, scannable `WIFI:` QR codes with zero
//! external runtime dependencies or subprocesses.

/// Encoded square QR code matrix (`true` = dark module, `false` = light module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    /// Width and height in modules (`21..=57`).
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    /// Whether module `(x, y)` is dark (`false` if out of bounds).
    #[must_use]
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size { self.modules[y * self.size + x] } else { false }
    }
}

/// Escape special characters in a Wi-Fi QR field per the ZXing/Apple/Android `WIFI:` specification.
#[must_use]
pub fn escape_wifi_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Build the standard `WIFI:` QR code payload string for joining a wireless network.
#[must_use]
pub fn wifi_payload(ssid: &str, password: Option<&str>, security: &str) -> String {
    let s = escape_wifi_field(ssid);
    match password {
        Some(pw) if !pw.is_empty() => {
            let sec_type = if security.contains("WEP") { "WEP" } else { "WPA" };
            let p = escape_wifi_field(pw);
            format!("WIFI:T:{sec_type};S:{s};P:{p};;")
        }
        _ => format!("WIFI:T:nopass;S:{s};;"),
    }
}

/// Per-version Error Correction Level M parameters (ISO/IEC 18004 Table 9).
#[derive(Clone, Copy)]
struct VersionSpec {
    version: usize,
    /// Group 1: `(num_blocks, data_codewords_per_block)`.
    g1: (usize, usize),
    /// Group 2: `(num_blocks, data_codewords_per_block)`.
    g2: (usize, usize),
    /// Error-correction codewords per block.
    ec_per_block: usize,
    /// Alignment pattern center coordinates (empty for version 1).
    align: &'static [usize],
}

impl VersionSpec {
    const fn total_data_codewords(self) -> usize {
        self.g1.0 * self.g1.1 + self.g2.0 * self.g2.1
    }

    /// Maximum byte-mode payload capacity in bytes.
    const fn max_bytes(self) -> usize {
        let len_bits = if self.version >= 10 { 16 } else { 8 };
        (self.total_data_codewords() * 8 - 4 - len_bits) / 8
    }
}

const VERSIONS_M: [VersionSpec; 10] = [
    VersionSpec { version: 1, g1: (1, 16), g2: (0, 0), ec_per_block: 10, align: &[] },
    VersionSpec { version: 2, g1: (1, 28), g2: (0, 0), ec_per_block: 16, align: &[6, 18] },
    VersionSpec { version: 3, g1: (1, 44), g2: (0, 0), ec_per_block: 26, align: &[6, 22] },
    VersionSpec { version: 4, g1: (2, 32), g2: (0, 0), ec_per_block: 18, align: &[6, 26] },
    VersionSpec { version: 5, g1: (2, 43), g2: (0, 0), ec_per_block: 24, align: &[6, 30] },
    VersionSpec { version: 6, g1: (4, 27), g2: (0, 0), ec_per_block: 16, align: &[6, 34] },
    VersionSpec { version: 7, g1: (4, 31), g2: (0, 0), ec_per_block: 18, align: &[6, 22, 38] },
    VersionSpec { version: 8, g1: (2, 38), g2: (2, 39), ec_per_block: 22, align: &[6, 24, 42] },
    VersionSpec { version: 9, g1: (3, 36), g2: (2, 37), ec_per_block: 22, align: &[6, 26, 46] },
    VersionSpec { version: 10, g1: (4, 43), g2: (1, 44), ec_per_block: 26, align: &[6, 28, 50] },
];

/// Encode `data` into a Level-M QR code (versions 1–10; returns `None` if `data` exceeds 213 bytes).
#[must_use]
pub fn encode(data: &[u8]) -> Option<QrMatrix> {
    let spec = VERSIONS_M.iter().copied().find(|v| data.len() <= v.max_bytes())?;
    let size = spec.version * 4 + 17;
    let codewords = build_codewords(data, spec);

    let (base, is_func) = build_function_modules(spec, size);
    let placed = place_data_bits(&base, &is_func, size, &codewords);

    let mut best_modules = Vec::new();
    let mut best_penalty = u32::MAX;
    for mask in 0..8_u8 {
        let mut candidate = apply_mask(&placed, &is_func, size, mask);
        write_format_bits(&mut candidate, size, mask);
        if spec.version >= 7 {
            write_version_bits(&mut candidate, size, spec.version);
        }
        let penalty = penalty_score(&candidate, size);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }
    Some(QrMatrix { size, modules: best_modules })
}

// Data & Reed-Solomon encoding ----------------------------------------------------------------------------------------

fn push_bits(bits: &mut Vec<bool>, value: u32, count: usize) {
    for shift in (0..count).rev() {
        bits.push(((value >> shift) & 1) != 0);
    }
}

fn build_codewords(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let total_data = spec.total_data_codewords();
    let mut bits = Vec::with_capacity(total_data * 8);
    // Mode indicator: Byte mode = 0100.
    push_bits(&mut bits, 0b0100, 4);
    let len_bits = if spec.version >= 10 { 16 } else { 8 };
    push_bits(&mut bits, u32::try_from(data.len()).unwrap_or(0), len_bits);
    for &byte in data {
        push_bits(&mut bits, u32::from(byte), 8);
    }
    // Terminator (up to 4 zero bits) + zero-pad to byte boundary.
    let capacity = total_data * 8;
    let term = (capacity - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut bytes = Vec::with_capacity(total_data);
    for chunk in bits.as_chunks::<8>().0 {
        let mut val = 0_u8;
        for &bit in chunk {
            val = (val << 1) | u8::from(bit);
        }
        bytes.push(val);
    }
    let mut pad_toggle = false;
    while bytes.len() < total_data {
        bytes.push(if pad_toggle { 0x11 } else { 0xEC });
        pad_toggle = !pad_toggle;
    }

    // Split into RS blocks and interleave data + ECC codewords.
    let gen_poly = rs_generator(spec.ec_per_block);
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(spec.g1.0 + spec.g2.0);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(spec.g1.0 + spec.g2.0);
    let mut offset = 0;
    for (count, block_len) in [spec.g1, spec.g2] {
        for _ in 0..count {
            let block = &bytes[offset..offset + block_len];
            offset += block_len;
            ec_blocks.push(rs_remainder(block, &gen_poly));
            data_blocks.push(block);
        }
    }

    let max_data_len = spec.g1.1.max(spec.g2.1);
    let mut out = Vec::with_capacity(total_data + ec_blocks.len() * spec.ec_per_block);
    for col in 0..max_data_len {
        for block in &data_blocks {
            if let Some(&b) = block.get(col) {
                out.push(b);
            }
        }
    }
    for col in 0..spec.ec_per_block {
        for block in &ec_blocks {
            out.push(block[col]);
        }
    }
    out
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut prod = 0_u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            prod ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D; // x^8 + x^4 + x^3 + x^2 + 1
        }
        b >>= 1;
    }
    prod
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0_u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1_u8;
    for _ in 0..degree {
        for i in 0..degree {
            poly[i] = gf_mul(poly[i], root);
            if i + 1 < degree {
                poly[i] ^= poly[i + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_remainder(data: &[u8], gen_poly: &[u8]) -> Vec<u8> {
    let mut rem = vec![0_u8; gen_poly.len()];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.rotate_left(1);
        *rem.last_mut().unwrap_or(&mut 0) = 0;
        for (slot, &coeff) in rem.iter_mut().zip(gen_poly) {
            *slot ^= gf_mul(coeff, factor);
        }
    }
    rem
}

// Matrix construction -------------------------------------------------------------------------------------------------

fn set_func(modules: &mut [bool], is_func: &mut [bool], size: usize, x: usize, y: usize, dark: bool) {
    let idx = y * size + x;
    modules[idx] = dark;
    is_func[idx] = true;
}

fn draw_finder(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -4_isize..=4 {
        for dx in -4_isize..=4 {
            let (nx, ny) = (cx.cast_signed() + dx, cy.cast_signed() + dy);
            if nx < 0 || ny < 0 {
                continue;
            }
            let (ux, uy) = (nx.cast_unsigned(), ny.cast_unsigned());
            if ux >= size || uy >= size {
                continue;
            }
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 2 && dist != 4;
            set_func(modules, is_func, size, ux, uy, dark);
        }
    }
}

fn draw_alignment(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -2_isize..=2 {
        for dx in -2_isize..=2 {
            let (ux, uy) = ((cx.cast_signed() + dx).cast_unsigned(), (cy.cast_signed() + dy).cast_unsigned());
            let dark = dx.abs().max(dy.abs()) != 1;
            set_func(modules, is_func, size, ux, uy, dark);
        }
    }
}

fn build_function_modules(spec: VersionSpec, size: usize) -> (Vec<bool>, Vec<bool>) {
    let mut modules = vec![false; size * size];
    let mut is_func = vec![false; size * size];

    // Timing patterns.
    for i in 0..size {
        set_func(&mut modules, &mut is_func, size, 6, i, i % 2 == 0);
        set_func(&mut modules, &mut is_func, size, i, 6, i % 2 == 0);
    }

    // Three finder patterns + separators.
    draw_finder(&mut modules, &mut is_func, size, 3, 3);
    draw_finder(&mut modules, &mut is_func, size, size - 4, 3);
    draw_finder(&mut modules, &mut is_func, size, 3, size - 4);

    // Alignment patterns (skipping corners occupied by finders).
    let n_align = spec.align.len();
    for (iy, &cy) in spec.align.iter().enumerate() {
        for (ix, &cx) in spec.align.iter().enumerate() {
            let corner = (ix == 0 && (iy == 0 || iy + 1 == n_align)) || (ix + 1 == n_align && iy == 0);
            if !corner {
                draw_alignment(&mut modules, &mut is_func, size, cx, cy);
            }
        }
    }

    // Reserve format information strips + dark module.
    for i in 0..=8 {
        if i != 6 {
            set_func(&mut modules, &mut is_func, size, 8, i, false);
            set_func(&mut modules, &mut is_func, size, i, 8, false);
        }
    }
    for i in 0..8 {
        set_func(&mut modules, &mut is_func, size, size - 1 - i, 8, false);
    }
    for i in 0..7 {
        set_func(&mut modules, &mut is_func, size, 8, size - 1 - i, false);
    }
    set_func(&mut modules, &mut is_func, size, 8, size - 8, true); // always dark

    // Reserve version info areas for version >= 7.
    if spec.version >= 7 {
        for i in 0..6 {
            for j in 0..3 {
                set_func(&mut modules, &mut is_func, size, size - 11 + j, i, false);
                set_func(&mut modules, &mut is_func, size, i, size - 11 + j, false);
            }
        }
    }
    (modules, is_func)
}

fn place_data_bits(base: &[bool], is_func: &[bool], size: usize, codewords: &[u8]) -> Vec<bool> {
    let mut modules = base.to_vec();
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0_usize;
    let mut upward = true;
    let mut right = size.cast_signed() - 1;
    while right >= 1 {
        if right == 6 {
            right -= 1; // skip vertical timing column
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2_isize {
                let x = (right - dx).cast_unsigned();
                let idx = y * size + x;
                if !is_func[idx] {
                    if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        modules[idx] = ((byte >> (7 - (bit_idx % 8))) & 1) != 0;
                        bit_idx += 1;
                    } else {
                        modules[idx] = false;
                    }
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
    modules
}

fn mask_bit(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => (y / 2 + x / 3).is_multiple_of(2),
        5 => (x * y) % 2 + (x * y) % 3 == 0,
        6 => ((x * y) % 2 + (x * y) % 3).is_multiple_of(2),
        _ => ((x + y) % 2 + (x * y) % 3).is_multiple_of(2),
    }
}

fn apply_mask(placed: &[bool], is_func: &[bool], size: usize, mask: u8) -> Vec<bool> {
    let mut out = placed.to_vec();
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if !is_func[idx] && mask_bit(mask, x, y) {
                out[idx] = !out[idx];
            }
        }
    }
    out
}

fn write_format_bits(modules: &mut [bool], size: usize, mask: u8) {
    // EC level M = 0b00; data = (00 << 3) | mask.
    let data = u32::from(mask & 7);
    let mut rem = data << 10;
    for shift in (0..5).rev() {
        if ((rem >> (shift + 10)) & 1) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    let bits = ((data << 10) | rem) ^ 0x5412;
    let bit = |i: usize| ((bits >> i) & 1) != 0;

    // First copy around top-left finder.
    for i in 0..=5 {
        modules[i * size + 8] = bit(i);
    }
    modules[7 * size + 8] = bit(6);
    modules[8 * size + 8] = bit(7);
    modules[8 * size + 7] = bit(8);
    for i in 9..15 {
        modules[8 * size + (14 - i)] = bit(i);
    }
    // Second copy split between top-right and bottom-left finders.
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
    modules[(size - 8) * size + 8] = true; // dark module
}

fn write_version_bits(modules: &mut [bool], size: usize, version: usize) {
    let data = u32::try_from(version).unwrap_or(7);
    let mut rem = data << 12;
    for shift in (0..6).rev() {
        if ((rem >> (shift + 12)) & 1) != 0 {
            rem ^= 0x1F25 << shift;
        }
    }
    let bits = (data << 12) | rem;
    for i in 0..18 {
        let dark = ((bits >> i) & 1) != 0;
        let a = size - 11 + (i % 3);
        let b = i / 3;
        modules[b * size + a] = dark;
        modules[a * size + b] = dark;
    }
}

fn penalty_score(modules: &[bool], size: usize) -> u32 {
    let at = |x: usize, y: usize| modules[y * size + x];
    let mut score = 0_u32;

    // Rule 1: 5+ consecutive same-colour modules in rows and columns.
    for i in 0..size {
        for horiz in [true, false] {
            let mut run_color = false;
            let mut run_len = 0_u32;
            for j in 0..size {
                let c = if horiz { at(j, i) } else { at(i, j) };
                if j == 0 || c != run_color {
                    if run_len >= 5 {
                        score += 3 + (run_len - 5);
                    }
                    run_color = c;
                    run_len = 1;
                } else {
                    run_len += 1;
                }
            }
            if run_len >= 5 {
                score += 3 + (run_len - 5);
            }
        }
    }

    // Rule 2: 2x2 blocks of same colour.
    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = at(x, y);
            if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                score += 3;
            }
        }
    }

    // Rule 3: finder-like 1:1:3:1:1 patterns with 4 light modules on either side.
    for i in 0..size {
        for horiz in [true, false] {
            let mut pat = 0_u16;
            for j in 0..size {
                let c = if horiz { at(j, i) } else { at(i, j) };
                pat = ((pat << 1) | u16::from(c)) & 0x7FF;
                if j >= 10 && (pat == 0b101_1101_0000 || pat == 0b000_0101_1101) {
                    score += 40;
                }
            }
        }
    }

    // Rule 4: balance of dark vs light modules.
    let dark = modules.iter().filter(|&&m| m).count();
    let total = size * size;
    let pct_diff = (dark * 200).abs_diff(total * 100) / total;
    score += u32::try_from(pct_diff / 10).unwrap_or(0) * 10;
    score
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn wifi_payload_escapes_special_characters_and_handles_open_networks() {
        assert_eq!(wifi_payload("My;Net:1", Some(r#"p\a,s"s"#), "WPA2"), r#"WIFI:T:WPA;S:My\;Net\:1;P:p\\a\,s\"s;;"#);
        assert_eq!(wifi_payload("OldWep", Some("12345"), "WEP"), "WIFI:T:WEP;S:OldWep;P:12345;;");
        assert_eq!(wifi_payload("Cafe WiFi", None, "--"), "WIFI:T:nopass;S:Cafe WiFi;;");
    }

    #[test]
    fn encoder_produces_valid_versions_finders_and_rejects_oversized_payloads() {
        let short = encode(b"WIFI:T:WPA;S:Home;P:secret123;;").unwrap();
        assert_eq!(short.size, 29); // Version 3 (31 bytes fits in V3 M max 42)
        // Top-left, top-right, bottom-left 7x7 finder centers must be dark.
        assert!(short.get(3, 3));
        assert!(short.get(short.size - 4, 3));
        assert!(short.get(3, short.size - 4));
        // Always-dark module at (8, size - 8).
        assert!(short.get(8, short.size - 8));

        let long_payload = wifi_payload("VeryLongEnterpriseSSIDName123456", Some(&"a".repeat(63)), "WPA2");
        let long_qr = encode(long_payload.as_bytes()).unwrap();
        assert!(long_qr.size >= 41);

        assert_eq!(encode(&vec![b'x'; 250]), None);
    }

    #[test]
    fn encoder_decodes_cleanly_with_zbarimg_across_versions() {
        let zbar = std::path::Path::new("/usr/bin/zbarimg");
        if !zbar.is_file() {
            return;
        }
        let samples = [
            "WIFI:T:nopass;S:Cafe;;".to_owned(),
            wifi_payload("HomeNet", Some("CorrectHorse123!"), "WPA2"),
            wifi_payload("My;Net:1", Some(r#"p\a,s"s;1234"#), "WPA2 WPA3"),
            wifi_payload("VeryLongEnterpriseSSIDName123456", Some(&"a".repeat(63)), "WPA2"),
            wifi_payload("Version10PayloadTestSSID", Some(&"0123456789abcdef".repeat(8)), "WPA2"),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (idx, payload) in samples.iter().enumerate() {
            let qr = encode(payload.as_bytes()).unwrap_or_else(|| panic!("encode failed for sample {idx}"));
            let quiet = 4_usize;
            let scale = 6_usize;
            let dim = (qr.size + quiet * 2) * scale;
            let mut pgm = format!("P5\n{dim} {dim}\n255\n").into_bytes();
            pgm.reserve(dim * dim);
            for py in 0..dim {
                let my = py / scale;
                for px in 0..dim {
                    let mx = px / scale;
                    let dark = mx >= quiet
                        && my >= quiet
                        && mx < qr.size + quiet
                        && my < qr.size + quiet
                        && qr.get(mx - quiet, my - quiet);
                    pgm.push(if dark { 0 } else { 255 });
                }
            }
            let path = dir.path().join(format!("qr-{idx}.pgm"));
            std::fs::write(&path, &pgm).unwrap();
            let out = std::process::Command::new(zbar)
                .args(["--quiet", "--raw", "-Sdisable", "-Sqrcode.enable"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "zbarimg failed for sample {idx} (size={}): stdout={:?} stderr={:?}",
                qr.size,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let decoded = String::from_utf8_lossy(&out.stdout);
            assert_eq!(decoded.trim_end_matches('\n'), payload, "sample {idx} (size={}) decoded wrong", qr.size);
        }
    }
}
