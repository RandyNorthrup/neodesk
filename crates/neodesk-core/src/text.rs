// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Enterprise display-text normalization: Title Case device names with technical acronym and brand preservation.

/// Canonical hardware/protocol acronyms and product brand spellings preserved verbatim.
const KNOWN_TOKENS: &[(&str, &str)] = &[
    ("usb", "USB"),
    ("hdmi", "HDMI"),
    ("dp", "DP"),
    ("pci", "PCI"),
    ("pcie", "PCIe"),
    ("hd", "HD"),
    ("hifi", "Hi-Fi"),
    ("hi-fi", "Hi-Fi"),
    ("wifi", "Wi-Fi"),
    ("wi-fi", "Wi-Fi"),
    ("lan", "LAN"),
    ("wan", "WAN"),
    ("vpn", "VPN"),
    ("nvme", "NVMe"),
    ("ssd", "SSD"),
    ("hdd", "HDD"),
    ("sd", "SD"),
    ("t2", "T2"),
    ("aac", "AAC"),
    ("ldac", "LDAC"),
    ("sbc", "SBC"),
    ("aptx", "aptX"),
    ("mpris", "MPRIS"),
    ("cpu", "CPU"),
    ("gpu", "GPU"),
    ("ram", "RAM"),
    ("pid", "PID"),
    ("ssid", "SSID"),
    ("mac", "MAC"),
    ("ip", "IP"),
    ("dns", "DNS"),
    ("led", "LED"),
    ("rgb", "RGB"),
    ("macbook", "MacBook"),
    ("iphone", "iPhone"),
    ("ipad", "iPad"),
    ("imac", "iMac"),
    ("airpods", "AirPods"),
    ("bluetooth", "Bluetooth"),
    ("neodesk", "NeoDesk"),
    ("hyprland", "Hyprland"),
    ("wayland", "Wayland"),
];

/// Short conjunctions/prepositions kept lowercase in the middle of a Title Case device label.
const MINOR_WORDS: &[&str] =
    &["a", "an", "and", "at", "by", "for", "from", "in", "of", "on", "or", "the", "to", "with"];

/// Format a raw hardware/OS device name (e.g. from PipeWire, ALSA, BlueZ, `UDisks2`, or sysfs) into clean,
/// enterprise-grade Title Case while preserving mixed-case model identifiers (`WH-1000XM5`, `Scarlett 2i2`,
/// `MX Master 3`) and known technical acronyms (`USB`, `HDMI`, `Wi-Fi`, `MacBook`, `HD`, `NVMe`), and
/// replacing trademarked built-in webcam driver names (`FaceTime`, `iSight`) with clean OS labels.
#[must_use]
pub fn format_device_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(':').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower_full = trimmed.to_ascii_lowercase();
    if lower_full.contains("facetime") || lower_full.contains("isight") {
        let is_hd = lower_full.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| tok == "hd");
        return if is_hd { "Built-in HD Camera".to_owned() } else { "Built-in Camera".to_owned() };
    }
    // Replace snake_case underscores with spaces when no spaces exist or when clearly a driver slug.
    let normalized = if trimmed.contains('_') { trimmed.replace('_', " ") } else { trimmed.to_owned() };
    let words: Vec<&str> = normalized.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let last_idx = words.len() - 1;
    words
        .into_iter()
        .enumerate()
        .map(|(idx, word)| format_token(word, idx == 0 || idx == last_idx))
        .collect::<Vec<_>>()
        .join(" ")
}

fn known_token(lower: &str) -> Option<&'static str> {
    KNOWN_TOKENS.iter().find(|&&(k, _)| k == lower).map(|&(_, canonical)| canonical)
}

fn format_token(word: &str, edge: bool) -> String {
    let lower = word.to_ascii_lowercase();
    if let Some(canonical) = known_token(&lower) {
        return canonical.to_owned();
    }
    // Preserve hyphenated model numbers / already mixed-case tokens (e.g. "WH-1000XM5", "2i2", "AirPods", "USB-C").
    if word.contains('-') {
        return word
            .split('-')
            .enumerate()
            .map(|(i, part)| format_simple_word(part, edge || i == 0))
            .collect::<Vec<_>>()
            .join("-");
    }
    format_simple_word(word, edge)
}

fn format_simple_word(word: &str, force_cap: bool) -> String {
    if word.is_empty() {
        return String::new();
    }
    let lower = word.to_ascii_lowercase();
    if let Some(canonical) = known_token(&lower) {
        return canonical.to_owned();
    }
    // Preserve tokens that contain digits or intentional mixed/all-uppercase brand/model identifiers (e.g. "MX",
    // "JBL", "2i2", "WH1000XM5", "SanDisk") unless the whole token is lowercase.
    let has_upper = word.chars().any(char::is_uppercase);
    let has_lower = word.chars().any(char::is_lowercase);
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    if has_upper && (has_digit || (has_lower && word.chars().skip(1).any(char::is_uppercase))) {
        return word.to_owned();
    }
    if has_upper && !has_lower && word.len() <= 4 {
        return word.to_owned();
    }
    if !force_cap && MINOR_WORDS.contains(&lower.as_str()) {
        return lower;
    }
    let mut chars = lower.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = String::with_capacity(word.len());
            for up in first.to_uppercase() {
                out.push(up);
            }
            out.push_str(chars.as_str());
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_driver_slugs_and_lowercase_device_names_to_title_case() {
        assert_eq!(format_device_name("MacBook speakers"), "MacBook Speakers");
        assert_eq!(format_device_name("MacBook headphone jack"), "MacBook Headphone Jack");
        assert_eq!(format_device_name("apple_t2_speakers"), "Apple T2 Speakers");
        assert_eq!(format_device_name("usb audio device"), "USB Audio Device");
        assert_eq!(format_device_name("realtek hd audio"), "Realtek HD Audio");
        assert_eq!(format_device_name("built-in audio analog stereo"), "Built-In Audio Analog Stereo");
        assert_eq!(format_device_name("hdmi output"), "HDMI Output");
        assert_eq!(format_device_name("   "), "");
    }

    #[test]
    fn preserves_model_numbers_and_brand_casings() {
        assert_eq!(
            format_device_name("Randy's WH-1000XM5 Wireless Headphones"),
            "Randy's WH-1000XM5 Wireless Headphones"
        );
        assert_eq!(format_device_name("Scarlett 2i2"), "Scarlett 2i2");
        assert_eq!(format_device_name("MX Master 3"), "MX Master 3");
        assert_eq!(format_device_name("JBL Flip 6"), "JBL Flip 6");
        assert_eq!(format_device_name("SanDisk Ultra USB"), "SanDisk Ultra USB");
        assert_eq!(format_device_name("AirPods Pro"), "AirPods Pro");
    }

    #[test]
    fn sanitizes_trademarked_builtin_camera_driver_names() {
        assert_eq!(format_device_name("FaceTime HD Camera (Built-in): "), "Built-in HD Camera");
        assert_eq!(format_device_name("facetime hd camera (built-in)"), "Built-in HD Camera");
        assert_eq!(format_device_name("FaceTime Camera"), "Built-in Camera");
        assert_eq!(format_device_name("Apple iSight"), "Built-in Camera");
    }
}
