// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `WinUI`'s motion as File Explorer plays it (THEME-08): a `KeySpline`'s easing, and how a `MenuFlyout` opens.
//!
//! The menu's numbers are `WinUI`'s own (microsoft-ui-xaml 1b5b1a0, the `winui3/release/2.7.0` Files 802ee68 builds
//! on; read from its C++, not translated). A `MenuFlyout` with `AreOpenCloseAnimationsEnabled` (the default) is given
//! a `MenuPopupThemeTransition` with `ClosedRatio` 0.5 (`MenuFlyout_Partial.cpp` lines 234-263), a submenu one with
//! 0.67, whatever its menu's own setting (`MenuFlyoutSubItem_Partial.cpp` lines 726-751). On load the transition
//! moves the presenter from `OpenedLength × ClosedRatio` (the presenter's height) above where it ends, or below it
//! when the menu opens upward, to its place in 250 ms on the cubic Bézier (0, 0, 0, 1)
//! (`LayoutTransition_partial.cpp` lines 441-473; `MenuPopupThemeTransition_Partial.h`: `s_OpenDuration` 250).
//! A menu's popup is always windowed (`FlyoutBase_partial.cpp` line 972), so the popup's own window clips the
//! presenter (the clip's animation is skipped: `Popup.cpp` lines 1797-1821) and the unload transition (an 83 ms fade)
//! is cancelled: a menu closes at once (`Popup.cpp` lines 748-755). With animations turned off in the system,
//! nothing moves (`LayoutTransition.cpp` lines 228-235).

/// `MenuPopupThemeTransition::s_OpenDuration`: a menu's opening, in milliseconds.
pub const MENU_OPEN_MS: f64 = 250.0;
/// The opening's easing: the cubic Bézier (0, 0, 0, 1) (`easing.cp3.X = 0`), as a `KeySpline` (x1, y1, x2, y2).
pub const MENU_OPEN_SPLINE: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
/// `MenuFlyout::PreparePopupTheme`'s `closedRatioConstant`: how much of a menu's height it starts away.
pub const MENU_CLOSED_RATIO: f64 = 0.5;
/// `MenuFlyoutSubItem::OnPresenterSizeChanged`'s `closedRatioConstant`, for a submenu.
pub const SUBMENU_CLOSED_RATIO: f64 = 0.67;

/// Where a menu comes from (`WinUI`'s `AnimationDirection`): a menu below what it opens from comes down from above its
/// place (`Top`); one above it (`FlyoutBase::MajorPlacementMode::Top`), and a submenu that opens upward because it
/// does not fit below (`CascadingMenuHelper::GetPositionAndDirection`), comes up from below (`Bottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// `AnimationDirection_Top`: from above, the menu opening downward.
    FromTop,
    /// `AnimationDirection_Bottom`: from below, the menu opening upward.
    FromBottom,
}

/// Where a menu was asked to open, beside what it opens from (a GTK popover's position).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Below or above (a menu button's menu, a context menu at a point), flipped to the other side if it must: it
    /// opens upward when its top is above the top of what it opens from (it may overlap that by a pixel or two).
    AboveOrBelow,
    /// Beside, centred on it (GTK's left or right popover: a submenu beside its item), slid up or down to fit: it
    /// opens upward when slid up.
    Beside,
}

/// A box's top and height, in the coordinates of the surface a menu opens from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    /// Its top.
    pub top: f64,
    /// Its height.
    pub height: f64,
}

/// Rounding of a surface's place to whole pixels.
const PLACE_SLACK: f64 = 0.5;

impl Direction {
    /// The direction of a menu asked to open on `side` of `anchor` that was placed at `menu`: it opens upward when
    /// it is above where it was asked to be (`WinUI`: placement Top, or a submenu that did not fit below its item).
    #[must_use]
    pub fn placed(side: Side, menu: Span, anchor: Span) -> Self {
        let upward = match side {
            Side::AboveOrBelow => menu.top + PLACE_SLACK < anchor.top,
            Side::Beside => menu.top + PLACE_SLACK < anchor.top + (anchor.height - menu.height) / 2.0,
        };
        if upward { Self::FromBottom } else { Self::FromTop }
    }
}

/// How far a menu `height` high is from its place `elapsed_ms` after it began to open with `closed_ratio` from
/// `direction`: `initialTranslateY × (1 − eased)`, negative above its place.
#[must_use]
pub fn menu_offset(elapsed_ms: f64, height: f64, closed_ratio: f64, direction: Direction) -> f64 {
    let sign = match direction {
        Direction::FromTop => -1.0,
        Direction::FromBottom => 1.0,
    };
    let start = height * closed_ratio * sign;
    start * (1.0 - spline(MENU_OPEN_SPLINE, elapsed_ms / MENU_OPEN_MS))
}

/// How far a `SplineDoubleKeyFrame` with the `KeySpline` `spline` has gone at the fraction `time` of its time: the y of
/// the cubic Bézier through (0, 0), (x1, y1), (x2, y2), (1, 1) at the point whose x is `time` (0 before, 1 after).
#[must_use]
pub fn spline(spline: [f64; 4], time: f64) -> f64 {
    let [x1, y1, x2, y2] = spline;
    if time <= 0.0 {
        return 0.0;
    }
    if time >= 1.0 {
        return 1.0;
    }
    let bezier = |a: f64, b: f64, s: f64| 3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s.powi(2) * (1.0 - s) + s.powi(3);
    // x(s) rises from 0 to 1 (both x control points lie in [0, 1]): halve the interval until x(s) is `time`
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for _ in 0..SPLINE_STEPS {
        let middle = f64::midpoint(low, high);
        if bezier(x1, x2, middle) < time {
            low = middle;
        } else {
            high = middle;
        }
    }
    bezier(y1, y2, f64::midpoint(low, high))
}

/// Halvings of the curve's parameter: 2^-40 is far below a pixel of any slide.
const SPLINE_STEPS: u32 = 40;

#[cfg(test)]
mod tests {
    use super::*;

    const SLIDE_SPLINE: [f64; 4] = [0.1, 0.9, 0.2, 1.0]; // the Minimal sidebar's (sidebar_mode)

    #[test]
    fn a_key_spline_eases_from_nothing_to_all() {
        assert!((spline(SLIDE_SPLINE, 0.0)).abs() < f64::EPSILON);
        assert!((spline(SLIDE_SPLINE, 1.0) - 1.0).abs() < f64::EPSILON);
        assert!((spline(SLIDE_SPLINE, -1.0)).abs() < f64::EPSILON);
        assert!((spline(SLIDE_SPLINE, 2.0) - 1.0).abs() < f64::EPSILON);
        // a linear spline is the identity
        for t in [0.1, 0.25, 0.5, 0.9] {
            assert!((spline([0.0, 0.0, 1.0, 1.0], t) - t).abs() < 1e-9, "{t}");
        }
        // 0.1,0.9 0.2,1.0 is a fast start: 85 % of the way at a quarter of the time, and never going back
        let quarter = spline(SLIDE_SPLINE, 0.25);
        assert!((quarter - 0.849_469_5).abs() < 1e-6, "{quarter}");
        let mut last = 0.0;
        for step in 1..=100 {
            let now = spline(SLIDE_SPLINE, f64::from(step) / 100.0);
            assert!(now >= last, "at {step}: {now} < {last}");
            last = now;
        }
    }

    #[test]
    fn a_menu_comes_down_half_its_height_in_a_quarter_second() {
        // a 200 high menu below its button starts 100 above its place and is there at 250 ms
        assert!((menu_offset(0.0, 200.0, MENU_CLOSED_RATIO, Direction::FromTop) + 100.0).abs() < 1e-9);
        assert!(menu_offset(250.0, 200.0, MENU_CLOSED_RATIO, Direction::FromTop).abs() < 1e-9);
        assert!(menu_offset(400.0, 200.0, MENU_CLOSED_RATIO, Direction::FromTop).abs() < 1e-9, "and stays");
        // (0, 0, 0, 1): x = s³ and y = 3s²(1 - s) + s³; at x = 1/2, s = 2^(-1/3) = 0.7937 and y = 0.88988: a fast
        // start, 89 % of the way at half the time, so 11.01 of the 100 are left
        let half = menu_offset(125.0, 200.0, MENU_CLOSED_RATIO, Direction::FromTop);
        assert!((half + 11.011_853).abs() < 1e-3, "{half}");
        // it moves only toward its place
        let mut last = -100.0;
        for ms in (0..=250).step_by(10) {
            let now = menu_offset(f64::from(ms), 200.0, MENU_CLOSED_RATIO, Direction::FromTop);
            assert!(now >= last && now <= 0.0, "at {ms} ms: {now} after {last}");
            last = now;
        }
    }

    #[test]
    fn a_menu_above_its_button_and_a_submenu_come_their_own_ways() {
        assert!((menu_offset(0.0, 200.0, MENU_CLOSED_RATIO, Direction::FromBottom) - 100.0).abs() < 1e-9);
        assert!((menu_offset(0.0, 300.0, SUBMENU_CLOSED_RATIO, Direction::FromTop) + 201.0).abs() < 1e-9);
        let button = Span { top: 8.0, height: 32.0 };
        let menu = |top: f64| Span { top, height: 120.0 };
        let side = Side::AboveOrBelow;
        assert_eq!(Direction::placed(side, menu(40.0), button), Direction::FromTop, "below its button");
        assert_eq!(Direction::placed(side, menu(38.0), button), Direction::FromTop, "overlapping it a little");
        assert_eq!(Direction::placed(side, menu(-112.0), button), Direction::FromBottom, "above it");
        // a submenu beside its item, centred on it as GTK places it (-36 = 8 + (32 - 120) / 2), or slid down to fit:
        // from above; slid up because it does not fit below: from below
        assert_eq!(Direction::placed(Side::Beside, menu(-36.0), button), Direction::FromTop, "centred");
        assert_eq!(Direction::placed(Side::Beside, menu(8.0), button), Direction::FromTop, "slid down");
        assert_eq!(Direction::placed(Side::Beside, menu(-90.0), button), Direction::FromBottom, "slid up");
    }
}
