// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `WinUI`'s motion as File Explorer plays it (THEME-08): a `KeySpline`'s easing, and how a `MenuFlyout`, the command
//! bar's "See more" and a windowed `Flyout` open.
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
//!
//! Where a submenu opens decides which way it comes, so its place is here too (`CascadingMenuHelper.cpp`): its top
//! level with its item's top, beside the item and overlapping it by 4 pixels (`m_subMenuOverlapPixels`,
//! `CascadingMenuHelper.h` line 121; lines 713-720 for the first place, 1091-1111 for the other side); when it does
//! not fit below, its bottom level with the item's bottom, and when it fits neither way, its top at the top of the
//! screen, both opening upward (lines 1138-1174).
//!
//! A `Flyout` (Files' Layout flyout and status center) opens with a `PopupThemeTransition` whose start is `WinUI`'s:
//! 50 pixels from its place, on the side it opens from (`FlyoutBase::g_entranceThemeOffset`, `FlyoutBase_partial.cpp`
//! line 74; `SetTransitionParameters`, lines 2032-2063). Its timings are not in `WinUI`'s sources: the transition asks
//! Windows' theme data for its storyboard (`ThemeGenerator::AddTimelinesForThemeAnimation` with `TAS_SHOWPOPUP`,
//! `LayoutTransition_partial.cpp` line 1067; `ThemeGenerator.cpp` lines 718-787: uxtheme's `OpenThemeData(NULL,
//! L"Animations")`, and no values of its own when there is none, at 1b5b1a0 as on `main`). They are taken from the
//! same animation in Microsoft's HTML implementation of the Windows animation library, `WinJS`'s `showPopup`
//! (winjs/winjs b9e0b33, `src/js/WinJS/Animations.js` lines 1161-1181, MIT; Microsoft's documentation of it says the
//! pop-up moves 50 pixels as it fades in, `hh465259`): the move in 367 ms on the cubic Bézier (0.1, 0.9, 0.2, 1), and
//! a fade in from 83 ms to 166 ms. Whether Windows 11's theme data holds the same numbers cannot be read here (no
//! Windows). Files opens both flyouts windowed (`ShouldConstrainToRootBounds="False"`, `Toolbar.xaml` line 258,
//! `NavigationToolbar.xaml` line 493), so the transition moves the presenter's child inside the popup's own window
//! (`FlyoutBase_partial.cpp` lines 1987-2010), which clips it, and the unload transition is cancelled: it closes at
//! once (`Popup.cpp` lines 748-755).

/// `MenuPopupThemeTransition::s_OpenDuration`: a menu's opening, in milliseconds.
pub const MENU_OPEN_MS: f64 = 250.0;
/// The opening's easing: the cubic Bézier (0, 0, 0, 1) (`easing.cp3.X = 0`), as a `KeySpline` (x1, y1, x2, y2).
pub const MENU_OPEN_SPLINE: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
/// `MenuFlyout::PreparePopupTheme`'s `closedRatioConstant`: how much of a menu's height it starts away.
pub const MENU_CLOSED_RATIO: f64 = 0.5;
/// `MenuFlyoutSubItem::OnPresenterSizeChanged`'s `closedRatioConstant`, for a submenu.
pub const SUBMENU_CLOSED_RATIO: f64 = 0.67;
/// How much of its height the command bar's "See more" (`CommandBarOverflowPresenter`) starts away: all of it.
/// `CommandBar`'s visual transition from `CompactClosed` to `CompactOpenDown` (`CommandBar_themeresources.xaml`
/// lines 196-228) moves the overflow popup's `OverflowContentTransform` from `NegativeOverflowContentHeight` to 0 in
/// `ControlNormalAnimationDuration` (250 ms) on `ControlFastOutSlowInKeySpline` (0,0,0,1)
/// (`Common_themeresources_any.xaml` lines 602-603: the menu's own duration and curve); to `CompactOpenUp`, from
/// `OverflowContentHeight` (lines 124-162). `OverflowContentHeight` is the overflow's height less the bar's compact
/// height (`CommandBar_Partial.cpp` lines 2277-2304), and the overflow is the presenter and a padding row as high as
/// the bar (`WindowedPopupPadding`, line 883), whose height Files' bar of right-labelled buttons keeps as its compact
/// height (`AppBar_Partial.cpp` lines 491-515): the presenter's own height. The transform is the popup's
/// `TransitionTarget`, inside its window (`CommandBar_Partial.cpp` lines 1283-1330), so the window clips it: the
/// overflow comes out from under the bar's edge.
pub const OVERFLOW_CLOSED_RATIO: f64 = 1.0;

/// `FlyoutBase::g_entranceThemeOffset` (`FlyoutBase_partial.cpp` line 74): how far a `Flyout` starts from its place.
pub const POPUP_OFFSET: f64 = 50.0;
/// `WinJS`'s `showPopup` move (`Animations.js` lines 1173-1181): its time, in milliseconds …
pub const POPUP_OPEN_MS: f64 = 367.0;
/// … and its curve, `cubic-bezier(0.1, 0.9, 0.2, 1)` (x1, y1, x2, y2).
pub const POPUP_OPEN_SPLINE: [f64; 4] = [0.1, 0.9, 0.2, 1.0];
/// `WinJS`'s `showPopup` fade in (`Animations.js` lines 1164-1172): from transparent to opaque, linearly, 83 ms long
/// after 83 ms.
pub const POPUP_FADE: Fade = Fade { delay_ms: 83.0, duration_ms: 83.0 };

/// How far a popup starts from its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Distance {
    /// That much of its own height (a menu's `ClosedRatio`, the overflow's whole height).
    OfHeight(f64),
    /// That many pixels (a `Flyout`'s entrance offset).
    Pixels(f64),
}

/// A fade in from transparent to opaque, linear.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    /// When it begins, in milliseconds after the opening began.
    pub delay_ms: f64,
    /// How long it takes.
    pub duration_ms: f64,
}

/// How a popup opens: it moves from `distance` away to its place in `duration_ms` on the `KeySpline` `spline`, and
/// fades in if it has a `fade`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opening {
    /// How far it starts.
    pub distance: Distance,
    /// How long it moves, in milliseconds.
    pub duration_ms: f64,
    /// The move's curve.
    pub spline: [f64; 4],
    /// Its fade in, if any.
    pub fade: Option<Fade>,
}

/// A `MenuFlyout`'s `MenuPopupThemeTransition`.
pub const MENU: Opening = Opening {
    distance: Distance::OfHeight(MENU_CLOSED_RATIO),
    duration_ms: MENU_OPEN_MS,
    spline: MENU_OPEN_SPLINE,
    fade: None,
};
/// A submenu's.
pub const SUBMENU: Opening = Opening { distance: Distance::OfHeight(SUBMENU_CLOSED_RATIO), ..MENU };
/// The command bar's "See more" (`CommandBar`'s `CompactClosed` to `CompactOpenDown`): `ControlNormalAnimationDuration`
/// and `ControlFastOutSlowInKeySpline`, the menu's own numbers.
pub const OVERFLOW: Opening = Opening { distance: Distance::OfHeight(OVERFLOW_CLOSED_RATIO), ..MENU };
/// A windowed `Flyout`'s `PopupThemeTransition` (see the module's notes for where its numbers are from).
pub const POPUP: Opening = Opening {
    distance: Distance::Pixels(POPUP_OFFSET),
    duration_ms: POPUP_OPEN_MS,
    spline: POPUP_OPEN_SPLINE,
    fade: Some(POPUP_FADE),
};

impl Opening {
    /// How far a popup `height` high is from its place `elapsed_ms` after it began to open from `direction`:
    /// `initialTranslateY × (1 − eased)`, negative above its place.
    #[must_use]
    pub fn offset(&self, elapsed_ms: f64, height: f64, direction: Direction) -> f64 {
        let sign = match direction {
            Direction::FromTop => -1.0,
            Direction::FromBottom => 1.0,
        };
        let distance = match self.distance {
            Distance::OfHeight(ratio) => height * ratio,
            Distance::Pixels(pixels) => pixels,
        };
        distance * sign * (1.0 - spline(self.spline, elapsed_ms / self.duration_ms))
    }

    /// How opaque it is `elapsed_ms` after it began to open (1 without a fade).
    #[must_use]
    pub fn opacity(&self, elapsed_ms: f64) -> f64 {
        self.fade.map_or(1.0, |fade| ((elapsed_ms - fade.delay_ms) / fade.duration_ms).clamp(0.0, 1.0))
    }

    /// When it is done moving and fading, in milliseconds after it began.
    #[must_use]
    pub fn total_ms(&self) -> f64 {
        self.fade.map_or(self.duration_ms, |fade| self.duration_ms.max(fade.delay_ms + fade.duration_ms))
    }
}

/// Where a menu comes from (`WinUI`'s `AnimationDirection`): a menu below what it opens from (or a submenu level with
/// its item) comes down from above its place (`Top`); one above it (`FlyoutBase::MajorPlacementMode::Top`), and a
/// submenu that opens upward because it does not fit below (`CascadingMenuHelper::GetPositionAndDirection`'s
/// `isSubMenuDirectionUp`), comes up from below (`Bottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// `AnimationDirection_Top`: from above, the menu opening downward.
    FromTop,
    /// `AnimationDirection_Bottom`: from below, the menu opening upward.
    FromBottom,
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
    /// The direction of a menu asked to open below `anchor` (or beside it, its top level with the anchor's) that was
    /// placed at `menu`: it opens upward when its top is above the anchor's (`WinUI`: placement Top, or a submenu that
    /// did not fit below its item). It may overlap what it opens from by a pixel or two and still open downward.
    #[must_use]
    pub fn placed(menu: Span, anchor: Span) -> Self {
        if menu.top + PLACE_SLACK < anchor.top { Self::FromBottom } else { Self::FromTop }
    }
}

/// `CascadingMenuHelper::m_subMenuOverlapPixels` (`CascadingMenuHelper.h` line 121): how far a submenu overlaps its
/// item, on whichever side it opens.
pub const SUBMENU_OVERLAP: f64 = 4.0;

/// The part of an item (its box's `left` and `width`) a submenu opens beside: the box less the overlap at each end, so
/// that a submenu on the right starts 4 pixels before the item's right edge (`subItemWidth - m_subMenuOverlapPixels`,
/// `CascadingMenuHelper.cpp` line 719) and one flipped to the left ends 4 pixels after its left edge
/// (`ownerPosition.X - presenterWidth + m_subMenuOverlapPixels`, line 1104). Never narrower than a pixel.
#[must_use]
pub fn submenu_anchor(left: f64, width: f64) -> (f64, f64) {
    let inner = (width - 2.0 * SUBMENU_OVERLAP).max(1.0);
    (left + (width - inner) / 2.0, inner)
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
        assert!((MENU.offset(0.0, 200.0, Direction::FromTop) + 100.0).abs() < 1e-9);
        assert!(MENU.offset(250.0, 200.0, Direction::FromTop).abs() < 1e-9);
        assert!(MENU.offset(400.0, 200.0, Direction::FromTop).abs() < 1e-9, "and stays");
        // (0, 0, 0, 1): x = s³ and y = 3s²(1 - s) + s³; at x = 1/2, s = 2^(-1/3) = 0.7937 and y = 0.88988: a fast
        // start, 89 % of the way at half the time, so 11.01 of the 100 are left
        let half = MENU.offset(125.0, 200.0, Direction::FromTop);
        assert!((half + 11.011_853).abs() < 1e-3, "{half}");
        // it moves only toward its place
        let mut last = -100.0;
        for ms in (0..=250).step_by(10) {
            let now = MENU.offset(f64::from(ms), 200.0, Direction::FromTop);
            assert!(now >= last && now <= 0.0, "at {ms} ms: {now} after {last}");
            last = now;
        }
    }

    #[test]
    fn see_more_comes_out_its_whole_height_in_a_quarter_second() {
        // a 160 high overflow below the bar starts all of it above its place, and is there at 250 ms, as a menu is
        assert!((OVERFLOW.offset(0.0, 160.0, Direction::FromTop) + 160.0).abs() < 1e-9);
        assert!((OVERFLOW.offset(0.0, 160.0, Direction::FromBottom) - 160.0).abs() < 1e-9, "opening up: from below");
        assert!(OVERFLOW.offset(250.0, 160.0, Direction::FromTop).abs() < 1e-9);
        // the same curve as a menu's: half way through, 11.01 % of the way is left
        assert!((OVERFLOW.offset(125.0, 160.0, Direction::FromTop) + 160.0 * 0.110_118_5).abs() < 1e-3);
        assert!((OVERFLOW.opacity(0.0) - 1.0).abs() < f64::EPSILON, "no fade");
        assert!((OVERFLOW.total_ms() - 250.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_flyout_comes_fifty_pixels_and_fades_in_after_83_ms() {
        // 50 pixels above, whatever its height, at the start; there at 367 ms
        assert!((POPUP.offset(0.0, 400.0, Direction::FromTop) + 50.0).abs() < 1e-9);
        assert!((POPUP.offset(0.0, 90.0, Direction::FromBottom) - 50.0).abs() < 1e-9);
        assert!(POPUP.offset(367.0, 400.0, Direction::FromTop).abs() < 1e-9);
        // (0.1, 0.9, 0.2, 1) is a fast start: at a quarter of the time (91.75 ms) 85 % of the way is gone
        assert!((POPUP.offset(91.75, 400.0, Direction::FromTop) + 50.0 * (1.0 - 0.849_469_5)).abs() < 1e-4);
        // transparent until 83 ms, half at 124.5, opaque from 166 on
        assert!(POPUP.opacity(0.0).abs() < f64::EPSILON && POPUP.opacity(83.0).abs() < f64::EPSILON);
        assert!((POPUP.opacity(124.5) - 0.5).abs() < 1e-9);
        assert!((POPUP.opacity(166.0) - 1.0).abs() < f64::EPSILON);
        assert!((POPUP.opacity(300.0) - 1.0).abs() < f64::EPSILON);
        assert!((POPUP.total_ms() - 367.0).abs() < f64::EPSILON, "the move outlasts the fade");
        let late = Opening { fade: Some(Fade { delay_ms: 300.0, duration_ms: 100.0 }), ..POPUP };
        assert!((late.total_ms() - 400.0).abs() < f64::EPSILON, "a fade that outlasts the move");
    }

    #[test]
    fn a_submenu_overlaps_its_item_by_four_pixels_on_either_side() {
        // an item 240 wide at 10: a submenu on the right starts at 246 (10 + 240 - 4), one on the left ends at 14
        let (left, width) = submenu_anchor(10.0, 240.0);
        assert!((left - 14.0).abs() < 1e-9 && (left + width - 246.0).abs() < 1e-9, "{left} {width}");
        // an item too narrow to lose 8 pixels still gives a pixel, in its middle
        let (left, width) = submenu_anchor(0.0, 6.0);
        assert!((width - 1.0).abs() < 1e-9 && (left - 2.5).abs() < 1e-9, "{left} {width}");
    }

    #[test]
    fn a_menu_above_its_button_and_a_submenu_come_their_own_ways() {
        assert!((MENU.offset(0.0, 200.0, Direction::FromBottom) - 100.0).abs() < 1e-9);
        assert!((SUBMENU.offset(0.0, 300.0, Direction::FromTop) + 201.0).abs() < 1e-9);
        let button = Span { top: 8.0, height: 32.0 };
        let menu = |top: f64| Span { top, height: 120.0 };
        assert_eq!(Direction::placed(menu(40.0), button), Direction::FromTop, "below its button");
        assert_eq!(Direction::placed(menu(38.0), button), Direction::FromTop, "overlapping it a little");
        assert_eq!(Direction::placed(menu(-112.0), button), Direction::FromBottom, "above it");
        // a submenu beside its item: level with its top, from above; its bottom level with the item's (-80 = 8 + 32 -
        // 120) or its top at the screen's, because it does not fit below: from below
        assert_eq!(Direction::placed(menu(8.0), button), Direction::FromTop, "level with its item");
        assert_eq!(Direction::placed(menu(-80.0), button), Direction::FromBottom, "bottoms level");
        assert_eq!(Direction::placed(menu(0.0), button), Direction::FromBottom, "at the screen's top");
    }
}
