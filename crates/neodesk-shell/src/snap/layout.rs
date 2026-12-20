// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure monitor work-area snap-zone geometry for floating Hyprland windows.
//!
//! Computes exact logical pixel rectangles for Windows 11-style Snap Layouts (Halves, Quarters, 70% Focus Center,
//! and Maximize) respecting multi-monitor origin offsets, the top bar exclusive zone, and `[theme] gaps`.

/// Logical pixel rectangle of a monitor's usable work area (excluding the top bar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    /// Monitor X origin in global layout coordinates.
    pub x: i64,
    /// Monitor Y origin below the top bar in global layout coordinates.
    pub y: i64,
    /// Usable width in logical pixels.
    pub width: i64,
    /// Usable height in logical pixels.
    pub height: i64,
}

/// Target window rectangle in global logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge X.
    pub x: i64,
    /// Top edge Y.
    pub y: i64,
    /// Width in pixels.
    pub width: i64,
    /// Height in pixels.
    pub height: i64,
}

/// Supported snap zones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// Left 50% half.
    Left,
    /// Right 50% half.
    Right,
    /// Top-left 50% × 50% quarter.
    TopLeft,
    /// Top-right 50% × 50% quarter.
    TopRight,
    /// Bottom-left 50% × 50% quarter.
    BottomLeft,
    /// Bottom-right 50% × 50% quarter.
    BottomRight,
    /// Centered 70% × 82% focus layout.
    Center,
    /// Full usable work area.
    Maximize,
}

/// Valid CLI / IPC snap zone names.
pub const ZONE_NAMES: &[&str] =
    &["left", "right", "top-left", "top-right", "bottom-left", "bottom-right", "center", "maximize"];

const MIN_WINDOW_PX: i64 = 120;
const CENTER_WIDTH_NUM: i64 = 7;
const CENTER_WIDTH_DEN: i64 = 10;
const CENTER_HEIGHT_NUM: i64 = 41;
const CENTER_HEIGHT_DEN: i64 = 50;

impl Zone {
    /// All zones in shortcut order (`1`–`8`).
    pub const ALL: [Self; 8] = [
        Self::Left,
        Self::Right,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
        Self::Center,
        Self::Maximize,
    ];

    /// Parse a CLI / IPC zone name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            "center" => Some(Self::Center),
            "maximize" => Some(Self::Maximize),
            _ => None,
        }
    }

    /// Canonical CLI/IPC identifier.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
            Self::Center => "center",
            Self::Maximize => "maximize",
        }
    }

    /// Human-readable label shown on the snap layout card.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left half",
            Self::Right => "Right half",
            Self::TopLeft => "Top left",
            Self::TopRight => "Top right",
            Self::BottomLeft => "Bottom left",
            Self::BottomRight => "Bottom right",
            Self::Center => "Center focus",
            Self::Maximize => "Maximize",
        }
    }

    /// Single-digit keyboard shortcut (`1`..=`8`).
    #[must_use]
    pub const fn key_digit(self) -> &'static str {
        match self {
            Self::Left => "1",
            Self::Right => "2",
            Self::TopLeft => "3",
            Self::TopRight => "4",
            Self::BottomLeft => "5",
            Self::BottomRight => "6",
            Self::Center => "7",
            Self::Maximize => "8",
        }
    }
}

/// Compute the exact logical pixel [`Rect`] for `zone` inside `area`, leaving `gap` px outer and inner margins.
#[must_use]
pub fn zone_rect(area: WorkArea, zone: Zone, gap: i64) -> Rect {
    let g = gap.clamp(0, 64);
    let inner_x = area.x + g;
    let inner_y = area.y + g;
    let inner_w = (area.width - 2 * g).max(MIN_WINDOW_PX);
    let inner_h = (area.height - 2 * g).max(MIN_WINDOW_PX);

    let half_w = ((inner_w - g) / 2).max(MIN_WINDOW_PX);
    let right_x = inner_x + half_w + g;
    let right_w = (inner_w - half_w - g).max(MIN_WINDOW_PX);

    let half_h = ((inner_h - g) / 2).max(MIN_WINDOW_PX);
    let bottom_y = inner_y + half_h + g;
    let bottom_h = (inner_h - half_h - g).max(MIN_WINDOW_PX);

    match zone {
        Zone::Left => Rect { x: inner_x, y: inner_y, width: half_w, height: inner_h },
        Zone::Right => Rect { x: right_x, y: inner_y, width: right_w, height: inner_h },
        Zone::TopLeft => Rect { x: inner_x, y: inner_y, width: half_w, height: half_h },
        Zone::TopRight => Rect { x: right_x, y: inner_y, width: right_w, height: half_h },
        Zone::BottomLeft => Rect { x: inner_x, y: bottom_y, width: half_w, height: bottom_h },
        Zone::BottomRight => Rect { x: right_x, y: bottom_y, width: right_w, height: bottom_h },
        Zone::Center => {
            let w = (inner_w * CENTER_WIDTH_NUM / CENTER_WIDTH_DEN).max(MIN_WINDOW_PX);
            let h = (inner_h * CENTER_HEIGHT_NUM / CENTER_HEIGHT_DEN).max(MIN_WINDOW_PX);
            Rect { x: inner_x + (inner_w - w) / 2, y: inner_y + (inner_h - h) / 2, width: w, height: h }
        }
        Zone::Maximize => Rect { x: inner_x, y: inner_y, width: inner_w, height: inner_h },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_quarters_center_and_maximize_respect_gaps_and_origin() {
        let area = WorkArea { x: 100, y: 36, width: 1280, height: 764 };
        let gap = 12;

        let left = zone_rect(area, Zone::Left, gap);
        let right = zone_rect(area, Zone::Right, gap);
        assert_eq!(left.x, 112);
        assert_eq!(left.y, 48);
        assert_eq!(left.width, right.width);
        assert_eq!(left.height, 740);
        assert_eq!(right.x, left.x + left.width + gap);
        assert_eq!(right.x + right.width, area.x + area.width - gap);

        let tl = zone_rect(area, Zone::TopLeft, gap);
        let br = zone_rect(area, Zone::BottomRight, gap);
        assert_eq!(tl.x, left.x);
        assert_eq!(tl.y, left.y);
        assert_eq!(tl.height, br.height);
        assert_eq!(br.x, right.x);
        assert_eq!(br.y, tl.y + tl.height + gap);
        assert_eq!(br.y + br.height, area.y + area.height - gap);

        let center = zone_rect(area, Zone::Center, gap);
        assert!(center.x > left.x && center.width < area.width);
        assert!(center.y > left.y && center.height < area.height);

        let max = zone_rect(area, Zone::Maximize, gap);
        assert_eq!(max, Rect { x: 112, y: 48, width: 1256, height: 740 });
    }

    #[test]
    fn zone_name_round_trips_and_rejects_unknown() {
        for z in Zone::ALL {
            assert_eq!(Zone::from_name(z.name()), Some(z));
        }
        assert_eq!(Zone::from_name("diagonal"), None);
    }
}
