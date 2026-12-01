// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/RectangleSelection.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/RectangleSelection_ListViewBase.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/ItemSelectionStrategy.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/IgnorePreviousItemSelectionStrategy.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/ExtendPreviousItemSelectionStrategy.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/InvertPreviousItemSelectionStrategy.cs (MIT)

//! The selection rectangle (VIEW-17), as Files draws it over Details and Grid (`RectangleSelection_ListViewBase`):
//! a press on the list's empty space starts it (and, without Ctrl or Shift, clears the selection); once the pointer
//! has moved more than 5 px, every move redraws the rectangle and selects at once the items it meets, by one of three
//! strategies (Ctrl inverts the earlier selection, Shift extends it, otherwise it is replaced); a move near the top
//! or bottom edge scrolls the list.
//!
//! The items are known by their place in the list's content (scrolled offset added), taken from the items the list
//! has made (a virtualised list makes only those near the view, as `WinUI`'s does), and more are taken as it scrolls.
//! Positions are `System.Drawing.Rectangle`s: whole pixels, truncated as Files' `(int)` casts truncate.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// How far the pointer moves before a press becomes a rectangle (`RectangleSelection.MinSelectionDelta`).
pub const MIN_SELECTION_DELTA: f64 = 5.0;
/// How near the top or bottom edge a move scrolls the list (`RectangleSelection_PointerMoved`'s 20).
pub const SCROLL_EDGE: f64 = 20.0;
/// The most one move scrolls (its `Math.Min(…, 40)`).
pub const SCROLL_STEP: f64 = 40.0;

/// A rectangle of whole pixels (`System.Drawing.Rectangle`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left.
    pub x: i32,
    /// Top.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// A value as C#'s `(int)` cast gives it: truncated toward zero, saturating.
#[allow(clippy::cast_possible_truncation)] // the cast is the point: C#'s `(int)` truncates
fn int(value: f64) -> i32 {
    value as i32
}

impl Rect {
    /// The rectangle at `x`, `y` of `width` by `height`, each truncated as Files' `(int)` casts do.
    #[must_use]
    pub fn truncated(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x: int(x), y: int(y), width: int(width), height: int(height) }
    }

    /// Whether the two overlap (`Rectangle.IntersectsWith`, dotnet/runtime `System.Drawing.Primitives`): an edge shared
    /// is no overlap.
    #[must_use]
    pub fn intersects_with(&self, other: &Self) -> bool {
        other.x < self.x + self.width
            && self.x < other.x + other.width
            && other.y < self.y + self.height
            && self.y < other.y + other.height
    }
}

/// The rectangle drawn on screen, in the list's own coordinates: left, top, width, height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// Left (`Canvas.Left`).
    pub left: f64,
    /// Top (`Canvas.Top`).
    pub top: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// Whether the pointer has moved from `origin` to `current` by more than [`MIN_SELECTION_DELTA`] either way
/// (`HasMovedMinimalDelta`).
#[must_use]
pub fn has_moved_minimal_delta(origin: (f64, f64), current: (f64, f64)) -> bool {
    (origin.0 - current.0).abs() > MIN_SELECTION_DELTA || (origin.1 - current.1).abs() > MIN_SELECTION_DELTA
}

/// The rectangle from `origin` (the press, as scrolled now) to `current`, kept within the list's top and left and,
/// to the right, within its `width` (`DrawRectangle`).
#[must_use]
pub fn drawn(current: (f64, f64), origin: (f64, f64), width: f64) -> Drawn {
    let (x, y) = current;
    let (ox, oy) = origin;
    let (left, rect_width) = if x >= ox {
        let max_width = width - ox;
        (ox.max(0.0), (x - ox.max(0.0)).min(max_width).max(0.0))
    } else {
        (x.max(0.0), (ox - x.max(0.0)).max(0.0))
    };
    let (top, height) =
        if y <= oy { (y.max(0.0), (oy - y.max(0.0)).max(0.0)) } else { (oy.max(0.0), (y - oy.max(0.0)).max(0.0)) };
    Drawn { left, top, width: rect_width, height }
}

/// How far a move at `y` scrolls a list `height` high (down when positive, up when negative): within [`SCROLL_EDGE`]
/// of the bottom or top, by how far into that edge, at most [`SCROLL_STEP`].
#[must_use]
pub fn scroll_step(y: f64, height: f64) -> f64 {
    if y > height - SCROLL_EDGE {
        (y - (height - SCROLL_EDGE)).min(SCROLL_STEP)
    } else if y < SCROLL_EDGE {
        -(SCROLL_EDGE - y).min(SCROLL_STEP)
    } else {
        0.0
    }
}

/// How a rectangle treats the selection made before it (`ItemSelectionStrategy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// No key: the rectangle's items alone are selected (`IgnorePreviousItemSelectionStrategy`).
    Ignore,
    /// Shift: they are added to the earlier selection (`ExtendPreviousItemSelectionStrategy`).
    Extend,
    /// Ctrl: each one's earlier state is turned over (`InvertPreviousItemSelectionStrategy`).
    Invert,
}

impl Strategy {
    /// The strategy the keys held at the press choose: Ctrl first, then Shift (`RectangleSelection_PointerPressed`).
    #[must_use]
    pub fn for_keys(control: bool, shift: bool) -> Self {
        if control {
            Self::Invert
        } else if shift {
            Self::Extend
        } else {
            Self::Ignore
        }
    }

    /// At the press (`HandleNoItemSelected`): without a key the selection is cleared.
    fn pressed<K: Eq + Hash>(self, selected: &mut HashSet<K>) {
        if self == Self::Ignore {
            selected.clear();
        }
    }

    /// When the rectangle starts (`StartSelection`): without a key the selection is cleared.
    fn started<K: Eq + Hash>(self, selected: &mut HashSet<K>) {
        if self == Self::Ignore {
            selected.clear();
        }
    }

    /// The rectangle meets `item` (`HandleIntersectionWithItem`).
    fn meets<K: Eq + Hash + Clone>(self, item: &K, selected: &mut HashSet<K>, previous: &HashSet<K>) {
        if self == Self::Invert && previous.contains(item) {
            selected.remove(item);
        } else {
            selected.insert(item.clone());
        }
    }

    /// The rectangle misses `item` (`HandleNoIntersectionWithItem`): it goes back to how it was before the rectangle.
    fn misses<K: Eq + Hash + Clone>(self, item: &K, selected: &mut HashSet<K>, previous: &HashSet<K>) {
        if self != Self::Ignore && previous.contains(item) {
            selected.insert(item.clone());
        } else {
            selected.remove(item);
        }
    }
}

/// Where a rectangle is (`SelectionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Pressed, not yet moved far enough.
    Starting,
    /// Drawn and selecting.
    Active,
}

/// What a move did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moved {
    /// The rectangle to draw.
    pub drawn: Drawn,
    /// How far to scroll the list (0: not at all).
    pub scroll: f64,
}

/// One rectangle, from the press to the release (`RectangleSelection_ListViewBase`'s state while pressed). `K` is how
/// an item is known.
#[derive(Debug, Clone)]
pub struct Selection<K> {
    /// The press, in the list's content (its scrolled offset added).
    origin: (f64, f64),
    previous: HashSet<K>,
    strategy: Strategy,
    state: State,
    items: HashMap<K, Rect>,
}

impl<K: Eq + Hash + Clone> Selection<K> {
    /// A press at `at` in the list scrolled by `offset`, with `selected` selected and the keys held: the strategy's
    /// press is applied to `selected` (`RectangleSelection_PointerPressed`).
    pub fn press(at: (f64, f64), offset: f64, selected: &mut HashSet<K>, control: bool, shift: bool) -> Self {
        let strategy = Strategy::for_keys(control, shift);
        let previous = selected.clone();
        strategy.pressed(selected);
        Self { origin: (at.0, at.1 + offset), previous, strategy, state: State::Starting, items: HashMap::new() }
    }

    /// Learn where items are, in the list's content; an item already known keeps its place (`FetchItemsPosition`
    /// takes only those it does not have).
    pub fn learn(&mut self, items: impl IntoIterator<Item = (K, Rect)>) {
        for (key, rect) in items {
            self.items.entry(key).or_insert(rect);
        }
    }

    /// Forget an item that left the list (Files drops one its list no longer has).
    pub fn forget(&mut self, key: &K) {
        self.items.remove(key);
    }

    /// Where it is.
    #[must_use]
    pub fn state(&self) -> State {
        self.state
    }

    /// The pointer moved to `at` in a list `size` big (width, height), scrolled by `offset`: `selected` is changed as
    /// the rectangle now says. None while it has not moved far enough (`RectangleSelection_PointerMoved`).
    pub fn moved(&mut self, at: (f64, f64), offset: f64, size: (f64, f64), selected: &mut HashSet<K>) -> Option<Moved> {
        let origin = (self.origin.0, self.origin.1 - offset); // the press as the list is scrolled now
        if self.state == State::Starting {
            if !has_moved_minimal_delta(origin, at) {
                return None;
            }
            self.strategy.started(selected);
            self.state = State::Active;
        }
        let drawn = drawn(at, origin, size.0);
        let area = Rect::truncated(
            drawn.left,
            self.origin.1.min(at.1 + offset),
            drawn.width,
            (self.origin.1 - (at.1 + offset)).abs(),
        );
        for (key, rect) in &self.items {
            if area.intersects_with(rect) {
                self.strategy.meets(key, selected, &self.previous);
            } else {
                self.strategy.misses(key, selected, &self.previous);
            }
        }
        Some(Moved { drawn, scroll: scroll_step(at.1, size.1) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(keys: &[u32]) -> HashSet<u32> {
        keys.iter().copied().collect()
    }

    /// Three rows 36 high from the top of a list 600 by 400, one under the other (as Details lays them out).
    fn rows(selection: &mut Selection<u32>) {
        selection
            .learn((0..3).map(|i| (i, Rect { x: 8, y: 36 * i32::try_from(i).unwrap_or(0), width: 584, height: 36 })));
    }

    #[test]
    fn rectangles_are_system_drawing_rectangles() {
        let a = Rect { x: 0, y: 0, width: 10, height: 10 };
        assert!(a.intersects_with(&Rect { x: 9, y: 9, width: 5, height: 5 }));
        assert!(!a.intersects_with(&Rect { x: 10, y: 0, width: 5, height: 5 }), "an edge shared is no overlap");
        // .NET's test is strict on edges only: a rectangle 0 wide strictly inside another meets it
        assert!(a.intersects_with(&Rect { x: 2, y: 2, width: 0, height: 5 }));
        assert!(!a.intersects_with(&Rect { x: 0, y: 2, width: 0, height: 5 }), "but not on its left edge");
        assert_eq!(Rect::truncated(1.9, -1.9, 3.5, 0.2), Rect { x: 1, y: -1, width: 3, height: 0 });
    }

    #[test]
    fn it_starts_past_five_pixels() {
        assert!(!has_moved_minimal_delta((10.0, 10.0), (15.0, 5.0)), "5 px is not more than 5");
        assert!(has_moved_minimal_delta((10.0, 10.0), (15.5, 10.0)));
        assert!(has_moved_minimal_delta((10.0, 10.0), (10.0, 4.0)));
    }

    #[test]
    fn the_rectangle_drawn_stays_within_the_list() {
        // up and left past the list's corner: kept at 0
        assert_eq!(
            drawn((-20.0, -30.0), (100.0, 50.0), 600.0),
            Drawn { left: 0.0, top: 0.0, width: 100.0, height: 50.0 }
        );
        // down and right past its right edge: no wider than the list from the press
        assert_eq!(
            drawn((700.0, 80.0), (100.0, 50.0), 600.0),
            Drawn { left: 100.0, top: 50.0, width: 500.0, height: 30.0 }
        );
        // a press scrolled above the list's top: drawn from the top
        assert_eq!(
            drawn((150.0, 40.0), (100.0, -60.0), 600.0),
            Drawn { left: 100.0, top: 0.0, width: 50.0, height: 40.0 }
        );
    }

    #[test]
    fn a_move_at_an_edge_scrolls_by_at_most_forty() {
        assert!(scroll_step(200.0, 400.0).abs() < f64::EPSILON);
        assert!((scroll_step(390.0, 400.0) - 10.0).abs() < f64::EPSILON);
        assert!((scroll_step(500.0, 400.0) - 40.0).abs() < f64::EPSILON, "far below: 40");
        assert!((scroll_step(5.0, 400.0) + 15.0).abs() < f64::EPSILON);
        assert!((scroll_step(-100.0, 400.0) + 40.0).abs() < f64::EPSILON, "far above: 40 up");
    }

    #[test]
    fn without_a_key_the_press_clears_and_the_rectangle_alone_is_selected_as_it_moves() {
        let mut selected = set(&[0]);
        let mut selection = Selection::press((300.0, 200.0), 0.0, &mut selected, false, false);
        assert!(selected.is_empty(), "a press on empty space clears the selection");
        rows(&mut selection);
        assert_eq!(selection.moved((302.0, 197.0), 0.0, (600.0, 400.0), &mut selected), None, "not past 5 px");
        assert_eq!(selection.state(), State::Starting);
        let moved = selection.moved((300.0, 90.0), 0.0, (600.0, 400.0), &mut selected).unwrap();
        assert_eq!(selection.state(), State::Active);
        assert_eq!(selected, set(&[2]), "the third row (72 to 108) is met at once, before any release");
        assert_eq!(moved.drawn, Drawn { left: 300.0, top: 90.0, width: 0.0, height: 110.0 });
        // up past the second row: it is met too
        let _ = selection.moved((290.0, 50.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[1, 2]));
        let _ = selection.moved((290.0, 100.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[2]), "back down: the second row is let go");
    }

    #[test]
    fn shift_extends_the_earlier_selection() {
        let mut selected = set(&[0]);
        let mut selection = Selection::press((300.0, 200.0), 0.0, &mut selected, false, true);
        assert_eq!(selected, set(&[0]), "Shift keeps what was selected at the press");
        rows(&mut selection);
        let _ = selection.moved((290.0, 90.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[0, 2]));
        let _ = selection.moved((290.0, 150.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[0]), "what the rectangle leaves goes back to how it was");
    }

    #[test]
    fn ctrl_inverts_the_earlier_selection() {
        let mut selected = set(&[1]);
        let mut selection = Selection::press((300.0, 200.0), 0.0, &mut selected, true, false);
        assert_eq!(selected, set(&[1]));
        rows(&mut selection);
        let _ = selection.moved((290.0, 50.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[2]), "the selected row met is let go, the other met is selected");
        let _ = selection.moved((290.0, 150.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[1]), "left again, each is as it was");
        // Ctrl wins over Shift, as Files tests Control first
        assert_eq!(Strategy::for_keys(true, true), Strategy::Invert);
    }

    #[test]
    fn the_press_keeps_its_place_in_the_content_as_the_list_scrolls() {
        let mut selected = HashSet::new();
        let mut selection = Selection::press((300.0, 20.0), 72.0, &mut selected, false, false);
        rows(&mut selection);
        // scrolled back to the top, the press (content 92) is now at 92 in the list: a move to 30 spans 30 to 92
        let moved = selection.moved((290.0, 30.0), 0.0, (600.0, 400.0), &mut selected).unwrap();
        assert_eq!(selected, set(&[0, 1, 2]));
        assert_eq!(moved.drawn.top, 30.0);
        assert!((moved.drawn.height - 62.0).abs() < f64::EPSILON);
        selection.forget(&0);
        selected.clear();
        let _ = selection.moved((290.0, 31.0), 0.0, (600.0, 400.0), &mut selected);
        assert_eq!(selected, set(&[1, 2]), "an item gone from the list is not selected");
    }
}
