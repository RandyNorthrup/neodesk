// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk OS Showcase Slideshow shown while installation finishes in the background.
//!
//! Pure, testable slide catalog introducing NeoDesk's desktop, seamless app/game support,
//! performance tuning, post-quantum security, and native app suite without ever exposing
//! underlying compatibility internals.

/// Interval in seconds before the showcase automatically advances to the next slide.
pub const AUTO_ADVANCE_SECS: u64 = 6;

/// One feature showcase slide displayed while the background install finalizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowcaseSlide {
    /// Short uppercase eyebrow label (e.g. `"DESKTOP"`).
    pub category: &'static str,
    /// Standard Freedesktop symbolic icon name rendered alongside the category label.
    pub icon_name: &'static str,
    /// Headline for the slide.
    pub title: &'static str,
    /// Concise two-sentence overview of real NeoDesk OS capabilities.
    pub body: &'static str,
    /// Three compact feature highlight badges rendered beneath the description.
    pub highlights: [&'static str; 3],
    /// Embedded PNG desktop capture illustrating this feature (zero personal data).
    pub screenshot_png: &'static [u8],
    /// Accessible description of the screenshot.
    pub screenshot_alt: &'static str,
}

/// Curated showcase slides introducing NeoDesk OS while installation completes.
pub const SHOWCASE_SLIDES: &[ShowcaseSlide] = &[
    ShowcaseSlide {
        category: "DESKTOP",
        icon_name: "preferences-desktop-appearance-symbolic",
        title: "Meet Your Sand Frosted-Glass Desktop",
        body: "NeoDesk is built from the ground up in pure Rust and GTK 4 for instant responsiveness and 0% idle CPU. Switch between five curated frosted-glass themes anytime, and pull down the discreet App Menu Bar Tray whenever you need classic menus.",
        highlights: ["5 Frosted-Glass Themes", "0% Idle CPU", "Slide-Out Menu Bar"],
        screenshot_png: include_bytes!("../../../docs/media/settings-appearance.png"),
        screenshot_alt: "NeoDesk Settings showing frosted-glass themes and appearance customization",
    },
    ShowcaseSlide {
        category: "APPS & GAMES",
        icon_name: "input-gaming-symbolic",
        title: "Your Favorite Apps & Games, Effortlessly",
        body: "Install curated apps or launch your Steam and Heroic libraries directly from one place. Built-in automatic profiles tune Ableton Live, DaVinci Resolve, Affinity, Office, QuickBooks, and PC games while matching your active desktop theme.",
        highlights: ["1-Click Installers", "Steam & Heroic Unified", "Active Theme Matching"],
        screenshot_png: include_bytes!("../../../docs/media/app-store.png"),
        screenshot_alt: "NeoDesk App Store displaying curated apps and games in frosted glass",
    },
    ShowcaseSlide {
        category: "PERFORMANCE",
        icon_name: "utilities-system-monitor-symbolic",
        title: "Dialed to the Max Out of the Box",
        body: "Powered by the low-latency linux-zen kernel, compressed zram memory, gaming CPU scheduling, full Vulkan graphics drivers, and sub-5 ms pro-audio realtime limits—monitored in real time with Task Manager.",
        highlights: ["linux-zen + zram", "Pro-Audio < 5 ms", "Vulkan Gaming Ready"],
        screenshot_png: include_bytes!("../../../docs/media/task-manager.png"),
        screenshot_alt: "NeoDesk Task Manager showing live CPU, memory, GPU, and system health telemetry",
    },
    ShowcaseSlide {
        category: "CONTROL & PRIVACY",
        icon_name: "security-high-symbolic",
        title: "Post-Quantum & Privacy Built In",
        body: "Every NeoDesk install ships with NSA CNSA 2.0 / NIST FIPS 203–205 Post-Quantum TLS and SSH defaults, quick Control Center flyouts, hardware mic and camera privacy dots, and optional LUKS2 Recovery Keys.",
        highlights: ["CNSA 2.0 Post-Quantum", "Btrfs Snapshots", "Hardware Privacy Dots"],
        screenshot_png: include_bytes!("../../../docs/media/control-center-flyouts.png"),
        screenshot_alt: "NeoDesk top bar and Control Center flyouts for network, sound, and power",
    },
    ShowcaseSlide {
        category: "BUILT-IN SUITE",
        icon_name: "view-app-grid-symbolic",
        title: "Everything Included, Zero Bloat",
        body: "Explore native File Explorer, Text Editor, Notes, Image Viewer, Camera, Calculator, App Store, Launcher, Settings, and Task Manager—all pure Rust + GTK 4 with instant startup.",
        highlights: ["Pure Rust File Explorer", "Unified Search & Launcher", "Health & Snapshots"],
        screenshot_png: include_bytes!("../../../docs/media/file-explorer.png"),
        screenshot_alt: "NeoDesk native File Explorer showing sidebar pins, drives, and frosted-glass layout",
    },
];

/// Advance one slide forward, wrapping back to `0` after the final slide.
#[must_use]
pub const fn next_slide_index(current: usize, total: usize) -> usize {
    if total == 0 { 0 } else { (current + 1) % total }
}

/// Step one slide backward, wrapping to the last slide from `0`.
#[must_use]
pub const fn prev_slide_index(current: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else if current == 0 {
        total - 1
    } else {
        current - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn showcase_slides_wrap_cleanly_in_both_directions() {
        let n = SHOWCASE_SLIDES.len();
        assert!(n >= 5);
        assert_eq!(next_slide_index(0, n), 1);
        assert_eq!(next_slide_index(n - 1, n), 0);
        assert_eq!(prev_slide_index(0, n), n - 1);
        assert_eq!(prev_slide_index(2, n), 1);
        assert_eq!(next_slide_index(0, 0), 0);
        assert_eq!(prev_slide_index(0, 0), 0);
    }

    #[test]
    fn showcase_copy_is_complete_and_never_leaks_abstraction_internals() {
        let forbidden = ["wine", "proton", "winetricks", "dxvk", "vkd3d", "prefix"];
        for slide in SHOWCASE_SLIDES {
            assert_ne!(slide.category, "");
            assert_ne!(slide.icon_name, "");
            assert_ne!(slide.title, "");
            assert_ne!(slide.body, "");
            assert_ne!(slide.screenshot_alt, "");
            assert!(
                slide.screenshot_png.starts_with(b"\x89PNG\r\n\x1a\n"),
                "showcase slide '{}' must embed a valid PNG capture",
                slide.title
            );
            for badge in slide.highlights {
                assert_ne!(badge, "");
            }
            let combined =
                format!("{} {} {}", slide.title, slide.body, slide.highlights.join(" ")).to_ascii_lowercase();
            for term in forbidden {
                assert!(
                    !combined.contains(term),
                    "showcase slide '{}' must never expose internal term '{term}'",
                    slide.title
                );
            }
        }
    }
}
