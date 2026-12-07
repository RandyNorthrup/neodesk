// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Shared responsive layout breakpoints, density tiers, and viewport clamping for all NeoDesk apps and overlays.
//!
//! Every standalone GTK 4 app (`neodesk-calculator`, `neodesk-notes`, `neodesk-store`, `neodesk-setup`,
//! `neodesk-view`, `neodesk-camera`) and shell sheet (`Settings`, `Task Manager`) derives its layout from this single
//! module so behaviour is consistent across ultrawide, 16:10, 4:3, narrow tiled splits, portrait screens, and 1×–2×
//! `HiDPI` / zoom scales.

/// Maximum logical width (px) of a compact / portrait / narrow-tile surface.
pub const COMPACT_MAX_W: i32 = 619;
/// Maximum logical width (px) of a medium / half-split surface.
pub const MEDIUM_MAX_W: i32 = 919;
/// Minimum logical width (px) considered ultrawide.
pub const ULTRAWIDE_MIN_W: i32 = 1380;

/// Height (px) below which vertical density tightens to avoid clipping controls.
pub const COMPACT_MAX_H: i32 = 500;
/// Width (px) above which spacious typography and padding activate.
pub const SPACIOUS_MIN_W: i32 = 1040;
/// Height (px) above which spacious typography and padding activate.
pub const SPACIOUS_MIN_H: i32 = 680;

/// Minimum safe outer margin (px) kept around floating sheets on small monitors.
pub const SHEET_MIN_MARGIN: i32 = 24;
/// Minimum width (px) below which an App Store grid drops to 1 column.
pub const STORE_ONE_COL_MAX_W: i32 = 579;
/// Minimum width (px) at which an App Store grid expands to 3 columns.
pub const STORE_THREE_COL_MIN_W: i32 = 1040;

/// Horizontal layout tier derived from a window's allocated logical width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidthTier {
    /// Narrow tiled split, mobile/portrait width, or high-zoom small viewport (`< 620 px`).
    Compact,
    /// Half-screen tiled split or compact desktop window (`620..919 px`).
    Medium,
    /// Standard desktop window (`920..1379 px`).
    Wide,
    /// Ultrawide monitor or maximized 1440p/4K surface (`>= 1380 px`).
    Ultrawide,
}

impl WidthTier {
    /// Classify `width` (in logical pixels) into a [`WidthTier`].
    #[must_use]
    pub const fn for_width(width: i32) -> Self {
        if width <= COMPACT_MAX_W {
            Self::Compact
        } else if width <= MEDIUM_MAX_W {
            Self::Medium
        } else if width < ULTRAWIDE_MIN_W {
            Self::Wide
        } else {
            Self::Ultrawide
        }
    }

    /// CSS class name representing this width tier.
    #[must_use]
    pub const fn css_class(self) -> &'static str {
        match self {
            Self::Compact => "tier-compact",
            Self::Medium => "tier-medium",
            Self::Wide => "tier-wide",
            Self::Ultrawide => "tier-ultrawide",
        }
    }
}

/// Visual spacing and typography density derived from both width and height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    /// Tight spacing for short or narrow windows, quarter tiles, or high zoom.
    Compact,
    /// Balanced default spacing for normal desktop windows.
    Regular,
    /// Generous spacing for large desktop and ultrawide windows.
    Spacious,
}

impl Density {
    /// Classify `(width, height)` in logical pixels into a [`Density`].
    #[must_use]
    pub const fn for_size(width: i32, height: i32) -> Self {
        if width <= COMPACT_MAX_W || height <= COMPACT_MAX_H {
            Self::Compact
        } else if width >= SPACIOUS_MIN_W && height >= SPACIOUS_MIN_H {
            Self::Spacious
        } else {
            Self::Regular
        }
    }

    /// CSS class name representing this density tier.
    #[must_use]
    pub const fn css_class(self) -> &'static str {
        match self {
            Self::Compact => "density-compact",
            Self::Regular => "density-regular",
            Self::Spacious => "density-spacious",
        }
    }
}

/// Aspect orientation derived from a window or viewport's logical dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Width is greater than or equal to height (`w >= h`).
    Landscape,
    /// Height is strictly greater than width (`h > w`).
    Portrait,
}

impl Orientation {
    /// Classify `(width, height)` in logical pixels into an [`Orientation`].
    #[must_use]
    pub const fn for_size(width: i32, height: i32) -> Self {
        if height > width { Self::Portrait } else { Self::Landscape }
    }

    /// CSS class name representing this orientation.
    #[must_use]
    pub const fn css_class(self) -> &'static str {
        match self {
            Self::Landscape => "orient-landscape",
            Self::Portrait => "orient-portrait",
        }
    }
}

/// All CSS tier, density, and orientation classes that should be cleared before applying the active ones.
pub const ALL_LAYOUT_CLASSES: [&str; 9] = [
    "tier-compact",
    "tier-medium",
    "tier-wide",
    "tier-ultrawide",
    "density-compact",
    "density-regular",
    "density-spacious",
    "orient-landscape",
    "orient-portrait",
];

/// Compute a centered content column's target width inside `avail_w`, leaving at least `gutter` on each side and
/// never exceeding `max_w` (nor falling below `min_w` when `avail_w` allows).
#[must_use]
pub fn centered_clamp_width(avail_w: i32, min_w: i32, max_w: i32, gutter: i32) -> i32 {
    let usable = (avail_w - gutter.saturating_mul(2)).max(1);
    if usable <= min_w { usable } else { usable.min(max_w.max(min_w)) }
}

/// Compute balanced `(width, height)` for a centered desktop sheet (such as Settings or Task Manager) on a monitor of
/// logical size `(mon_w, mon_h)`.
///
/// When the monitor comfortably fits `(preferred_w, preferred_h)` with [`SHEET_MIN_MARGIN`] on every side, those exact
/// preferred dimensions are returned unchanged (preserving pixel goldens on standard 1280×800 displays). On smaller,
/// portrait, or high-zoom monitors, the sheet shrinks cleanly so no edge is ever clipped.
#[must_use]
pub fn overlay_sheet_size(
    screen_w: i32,
    screen_h: i32,
    preferred_w: i32,
    preferred_h: i32,
    min_w: i32,
    min_h: i32,
) -> (i32, i32) {
    let avail_w = (screen_w - SHEET_MIN_MARGIN.saturating_mul(2)).max(1);
    let avail_h = (screen_h - SHEET_MIN_MARGIN.saturating_mul(2)).max(1);
    let w = if avail_w >= preferred_w { preferred_w } else { avail_w.max(min_w.min(avail_w)) };
    let h = if avail_h >= preferred_h { preferred_h } else { avail_h.max(min_h.min(avail_h)) };
    (w, h)
}

/// Adaptive card column count for App Store / grid views given the content viewport width `content_w`.
#[must_use]
pub const fn store_grid_columns(content_w: i32) -> u32 {
    if content_w <= STORE_ONE_COL_MAX_W {
        1
    } else if content_w < STORE_THREE_COL_MIN_W {
        2
    } else {
        3
    }
}

/// Ideal centered calculator body width given `(window_w, wide_mode)` where `wide_mode` is true for Scientific and
/// Programmer layouts that carry 5 columns of keys.
#[must_use]
pub fn calculator_body_width(window_w: i32, wide_mode: bool) -> i32 {
    let max_w = if wide_mode { 620 } else { 460 };
    let gutter = if window_w <= 420 { 8 } else { 20 };
    centered_clamp_width(window_w, 260, max_w, gutter)
}

/// Ideal centered calculator body height given `window_h`, keeping keys comfortably proportioned on tall or maximized
/// windows without collapsing on short tiled splits.
#[must_use]
pub fn calculator_body_height(window_h: i32, wide_mode: bool) -> i32 {
    let max_h = if wide_mode { 700 } else { 640 };
    let gutter: i32 = if window_h <= 480 { 6 } else { 18 };
    let usable = (window_h - gutter.saturating_mul(2)).max(1);
    usable.min(max_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_tiers_cover_all_desktop_shapes() {
        // Portrait / quarter-tile / high-zoom
        assert_eq!(WidthTier::for_width(360), WidthTier::Compact);
        assert_eq!(WidthTier::for_width(480), WidthTier::Compact);
        assert_eq!(WidthTier::for_width(619), WidthTier::Compact);
        // Half-screen tiled split (e.g. 1280/2 = 640)
        assert_eq!(WidthTier::for_width(620), WidthTier::Medium);
        assert_eq!(WidthTier::for_width(640), WidthTier::Medium);
        assert_eq!(WidthTier::for_width(919), WidthTier::Medium);
        // Standard 16:10 / 16:9
        assert_eq!(WidthTier::for_width(920), WidthTier::Wide);
        assert_eq!(WidthTier::for_width(1280), WidthTier::Wide);
        // Ultrawide
        assert_eq!(WidthTier::for_width(1380), WidthTier::Ultrawide);
        assert_eq!(WidthTier::for_width(3440), WidthTier::Ultrawide);
    }

    #[test]
    fn density_tracks_both_width_and_height() {
        assert_eq!(Density::for_size(400, 800), Density::Compact);
        assert_eq!(Density::for_size(1200, 420), Density::Compact);
        assert_eq!(Density::for_size(800, 600), Density::Regular);
        assert_eq!(Density::for_size(1280, 800), Density::Spacious);
    }

    #[test]
    fn overlay_sheet_preserves_standard_and_shrinks_on_small_or_portrait() {
        // Standard 1280x800 preserves exact 940x640 golden dimensions.
        assert_eq!(overlay_sheet_size(1280, 800, 940, 640, 320, 320), (940, 640));
        // Portrait 720x1280 shrinks width to fit with safe margins, keeps height 640.
        assert_eq!(overlay_sheet_size(720, 1280, 940, 640, 320, 320), (672, 640));
        // High-zoom 2x on 1280x800 -> 640x400 logical viewport: shrinks both cleanly.
        assert_eq!(overlay_sheet_size(640, 400, 940, 640, 320, 320), (592, 352));
    }

    #[test]
    fn calculator_centers_and_clamps_cleanly_across_layouts() {
        // Narrow 320px split fills with minimal gutter
        assert_eq!(calculator_body_width(320, false), 304);
        // Fullscreen 1280px clamps Standard to 460px and Scientific to 620px
        assert_eq!(calculator_body_width(1280, false), 460);
        assert_eq!(calculator_body_width(1280, true), 620);
        // Ultrawide 3440px stays crisp and never stretches keys across the screen
        assert_eq!(calculator_body_width(3440, false), 460);
        assert_eq!(calculator_body_height(1440, false), 640);
        // Short 400px split fits inside height without clipping
        assert_eq!(calculator_body_height(400, false), 388);
    }

    #[test]
    fn orientation_distinguishes_landscape_and_portrait() {
        assert_eq!(Orientation::for_size(1280, 800), Orientation::Landscape);
        assert_eq!(Orientation::for_size(640, 400), Orientation::Landscape);
        assert_eq!(Orientation::for_size(600, 600), Orientation::Landscape);
        assert_eq!(Orientation::for_size(480, 900), Orientation::Portrait);
        assert_eq!(Orientation::for_size(720, 1280), Orientation::Portrait);
        assert_eq!(Orientation::Landscape.css_class(), "orient-landscape");
        assert_eq!(Orientation::Portrait.css_class(), "orient-portrait");
    }

    #[test]
    fn store_columns_scale_from_portrait_to_ultrawide() {
        assert_eq!(store_grid_columns(420), 1);
        assert_eq!(store_grid_columns(720), 2);
        assert_eq!(store_grid_columns(1200), 3);
    }
}
