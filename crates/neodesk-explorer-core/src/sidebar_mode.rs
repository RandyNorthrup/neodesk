// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App.Controls/Sidebar/SidebarDisplayMode.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App.Controls/Sidebar/SidebarView.xaml.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App.Controls/Sidebar/SidebarView.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Actions/Show/ToggleSidebarAction.cs (MIT)

//! How the sidebar is shown (SB-02): Files' `SidebarDisplayMode`, chosen as Files chooses it.
//!
//! Below a window width of 641 (`MainPage.xaml`'s `MinimalSidebarAdaptiveTrigger`) the sidebar is Minimal: hidden,
//! and shown over the content when asked for. From 641 it is beside the content, Expanded (names) or Compact (only
//! the icons of the top items), as the user chose (`SidebarViewModel.SidebarDisplayMode`, kept as `IsSidebarOpen`):
//! no width chooses Compact by itself. Ctrl+B switches Expanded and Compact and does nothing while Minimal
//! (`ToggleSidebarAction`); so does a double click on the sidebar's divider (`SidebarResizer_DoubleTapped`); the
//! divider dragged below 200 makes it Compact, past 200 Expanded at that width (`UpdateDisplayModeForPaneWidth`).
//! Minimal's pane slides in and out over 0.35 s on the curve `KeySpline="0.1,0.9 0.2,1.0"` (`SidebarView.xaml`).

/// `SidebarDisplayMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    /// Hidden, and shown over the content when asked for (`IsPaneOpen`).
    Minimal,
    /// Only the icons of the top items.
    Compact,
    /// Names, and sections that fold.
    Expanded,
}

/// `MinimalSidebarAdaptiveTrigger`: a window at least this wide has the sidebar beside the content.
pub const BESIDE_FROM: i32 = 641;
/// `SidebarView.COMPACT_MAX_WIDTH`: the divider dragged below this makes the sidebar Compact.
pub const COMPACT_MAX_WIDTH: i32 = 200;
/// `SidebarView.COMPACT_PANE_LENGTH`: a Compact sidebar's width …
pub const COMPACT_PANE_LENGTH: i32 = 56;
/// … and `FLOATING_PANE_EXTRA_LENGTH`, added for the floating pane's chrome (`UseFloatingPaneStyle`, as File
/// Explorer's main window has it).
pub const FLOATING_PANE_EXTRA_LENGTH: i32 = 4;
/// `SidebarView`'s `OpenPaneLength` default: an Expanded sidebar's width …
pub const OPEN_PANE_LENGTH: i32 = 240;
/// … and its most (`PaneColumnDefinition`'s `MaxWidth`).
pub const OPEN_PANE_MAX: i32 = 480;
/// The Minimal pane's slide (`MinimalCollapsed` ↔ `MinimalExpanded`): its time …
pub const SLIDE_MS: i64 = 350;
/// … and its `KeySpline` (the control points (x1, y1) and (x2, y2) of a cubic Bézier from (0, 0) to (1, 1), eased by
/// [`crate::motion::spline`]).
pub const SLIDE_SPLINE: [f64; 4] = [0.1, 0.9, 0.2, 1.0];

/// How the sidebar of a window `width` wide is shown when the user chose it `expanded` (`IsSidebarOpen`).
#[must_use]
pub fn mode(width: i32, expanded: bool) -> DisplayMode {
    if width < BESIDE_FROM {
        DisplayMode::Minimal
    } else if expanded {
        DisplayMode::Expanded
    } else {
        DisplayMode::Compact
    }
}

/// A Compact sidebar's width (`UpdateDisplayMode`), with the floating pane's chrome or without.
#[must_use]
pub const fn compact_length(floating: bool) -> i32 {
    if floating { COMPACT_PANE_LENGTH + FLOATING_PANE_EXTRA_LENGTH } else { COMPACT_PANE_LENGTH }
}

/// What the divider dragged to `width` makes of the sidebar (`UpdateDisplayModeForPaneWidth`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dragged {
    /// Compact (below [`COMPACT_MAX_WIDTH`]).
    Compact,
    /// Expanded, this wide (past [`COMPACT_MAX_WIDTH`], at most [`OPEN_PANE_MAX`]).
    Expanded(i32),
    /// Nothing changes (exactly [`COMPACT_MAX_WIDTH`]).
    Unchanged,
}

/// What the divider dragged to `width` makes of the sidebar.
#[must_use]
pub fn dragged(width: i32) -> Dragged {
    match width.cmp(&COMPACT_MAX_WIDTH) {
        std::cmp::Ordering::Less => Dragged::Compact,
        std::cmp::Ordering::Greater => Dragged::Expanded(width.min(OPEN_PANE_MAX)),
        std::cmp::Ordering::Equal => Dragged::Unchanged,
    }
}

/// What Ctrl+B (`ToggleSidebarAction`) or a double click on the divider makes of the sidebar shown as `mode`: Expanded
/// and Compact switch; Minimal has no such command (`IsExecutable` is false).
#[must_use]
pub const fn toggled(mode: DisplayMode) -> Option<DisplayMode> {
    match mode {
        DisplayMode::Expanded => Some(DisplayMode::Compact),
        DisplayMode::Compact => Some(DisplayMode::Expanded),
        DisplayMode::Minimal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_window_has_the_minimal_sidebar_whatever_the_user_chose() {
        assert_eq!(mode(640, true), DisplayMode::Minimal);
        assert_eq!(mode(640, false), DisplayMode::Minimal);
        assert_eq!(mode(641, true), DisplayMode::Expanded);
        assert_eq!(mode(641, false), DisplayMode::Compact);
        assert_eq!(mode(1920, false), DisplayMode::Compact, "no width chooses Compact by itself, nor Expanded");
    }

    #[test]
    fn compact_is_56_wide_and_60_with_the_floating_chrome() {
        assert_eq!(compact_length(false), 56);
        assert_eq!(compact_length(true), 60);
    }

    #[test]
    fn the_divider_makes_it_compact_below_200_and_expanded_past_it() {
        assert_eq!(dragged(199), Dragged::Compact);
        assert_eq!(dragged(0), Dragged::Compact);
        assert_eq!(dragged(200), Dragged::Unchanged);
        assert_eq!(dragged(201), Dragged::Expanded(201));
        assert_eq!(dragged(480), Dragged::Expanded(480));
        assert_eq!(dragged(900), Dragged::Expanded(480), "never past the column's most");
    }

    #[test]
    fn ctrl_b_switches_expanded_and_compact_and_is_not_offered_while_minimal() {
        assert_eq!(toggled(DisplayMode::Expanded), Some(DisplayMode::Compact));
        assert_eq!(toggled(DisplayMode::Compact), Some(DisplayMode::Expanded));
        assert_eq!(toggled(DisplayMode::Minimal), None);
    }
}
