// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Dwindle tiling: the layout NeoDesk's windows had under Hyprland (`layout = "dwindle"`, `gaps_in = 4`,
//! `gaps_out = 8`, `border_size = 2`).
//!
//! Every workspace keeps a binary tree. A new window splits the focused tiled window's cell in two along its
//! longer side (side by side when the cell is wider than it is tall, stacked otherwise) and takes the right or
//! bottom half; closing a window gives its whole cell back to its sibling. Cells are separated by `2 * gaps_in`,
//! kept `gaps_out` from the screen edges, and the window content sits `border_size` inside its cell so the border
//! is drawn in the cell, exactly as Hyprland does.

use smithay::utils::{Logical, Rectangle};

/// Gap between a window cell and its neighbours, per side (Hyprland `general.gaps_in`).
pub const GAPS_IN: i32 = 4;
/// Gap between the tiled area and the screen edges (Hyprland `general.gaps_out`).
pub const GAPS_OUT: i32 = 8;
/// Window border width (Hyprland `general.border_size`).
pub const BORDER_SIZE: i32 = 2;
/// Corner radius of window content (Hyprland `decoration.rounding`).
pub const ROUNDING: i32 = 7;
/// Smallest content size a tiled window is configured to.
const MIN_CELL: i32 = 40;
/// Share of a split given to its first child.
const SPLIT_RATIO: f64 = 0.5;

/// One node of a workspace's dwindle tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// A window, by compositor address.
    Leaf(String),
    /// A cell split in two.
    Split {
        /// `true`: children side by side (left | right); `false`: stacked (top / bottom).
        side_by_side: bool,
        /// Share of the cell given to `first`.
        ratio: f64,
        /// Left or top child.
        first: Box<Node>,
        /// Right or bottom child.
        second: Box<Node>,
    },
}

impl Node {
    /// Every window address in the tree, first to last.
    #[must_use]
    pub fn leaves(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf(address) => out.push(address.clone()),
            Self::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }

    /// Whether `address` is a leaf of this tree.
    #[must_use]
    pub fn contains(&self, address: &str) -> bool {
        match self {
            Self::Leaf(a) => a == address,
            Self::Split { first, second, .. } => first.contains(address) || second.contains(address),
        }
    }

    /// Split the leaf `target` (laid out in `area`) so `address` takes its right/bottom half. Returns whether
    /// `target` was found.
    fn split_leaf(&mut self, target: &str, address: &str, area: Rectangle<i32, Logical>) -> bool {
        match self {
            Self::Leaf(a) if a == target => {
                let old = std::mem::replace(self, Self::Leaf(String::new()));
                *self = Self::Split {
                    side_by_side: area.size.w >= area.size.h,
                    ratio: SPLIT_RATIO,
                    first: Box::new(old),
                    second: Box::new(Self::Leaf(address.to_owned())),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { side_by_side, ratio, first, second } => {
                let (a, b) = split_rect(area, *side_by_side, *ratio);
                first.split_leaf(target, address, a) || second.split_leaf(target, address, b)
            }
        }
    }

    /// Remove `address`; its sibling takes the parent's whole cell. Returns `None` when the tree becomes empty.
    fn without(self, address: &str) -> Option<Self> {
        match self {
            Self::Leaf(a) if a == address => None,
            leaf @ Self::Leaf(_) => Some(leaf),
            Self::Split { side_by_side, ratio, first, second } => {
                match (first.without(address), second.without(address)) {
                    (Some(f), Some(s)) => {
                        Some(Self::Split { side_by_side, ratio, first: Box::new(f), second: Box::new(s) })
                    }
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    fn cells(&self, area: Rectangle<i32, Logical>, out: &mut Vec<(String, Rectangle<i32, Logical>)>) {
        match self {
            Self::Leaf(address) => out.push((address.clone(), area)),
            Self::Split { side_by_side, ratio, first, second } => {
                let (a, b) = split_rect(area, *side_by_side, *ratio);
                first.cells(a, out);
                second.cells(b, out);
            }
        }
    }
}

fn split_rect(
    area: Rectangle<i32, Logical>,
    side_by_side: bool,
    ratio: f64,
) -> (Rectangle<i32, Logical>, Rectangle<i32, Logical>) {
    #[allow(clippy::cast_possible_truncation)] // a share of a logical size fits in i32
    if side_by_side {
        let first_w = (f64::from(area.size.w) * ratio).round() as i32;
        (
            Rectangle::new(area.loc, (first_w, area.size.h).into()),
            Rectangle::new((area.loc.x + first_w, area.loc.y).into(), (area.size.w - first_w, area.size.h).into()),
        )
    } else {
        let first_h = (f64::from(area.size.h) * ratio).round() as i32;
        (
            Rectangle::new(area.loc, (area.size.w, first_h).into()),
            Rectangle::new((area.loc.x, area.loc.y + first_h).into(), (area.size.w, area.size.h - first_h).into()),
        )
    }
}

/// The area cells are laid out in: the usable work area less `gaps_out - gaps_in` on every side (each cell then
/// gives up `gaps_in` itself, so screen edges get `gaps_out` and neighbours `2 * gaps_in`).
#[must_use]
pub fn tiling_area(work_area: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let inset = GAPS_OUT - GAPS_IN;
    Rectangle::new(
        (work_area.loc.x + inset, work_area.loc.y + inset).into(),
        ((work_area.size.w - 2 * inset).max(MIN_CELL), (work_area.size.h - 2 * inset).max(MIN_CELL)).into(),
    )
}

/// A window's content rectangle inside its cell: `gaps_in` then `border_size` in from every side.
#[must_use]
pub fn content_rect(cell: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let inset = GAPS_IN + BORDER_SIZE;
    Rectangle::new(
        (cell.loc.x + inset, cell.loc.y + inset).into(),
        ((cell.size.w - 2 * inset).max(MIN_CELL), (cell.size.h - 2 * inset).max(MIN_CELL)).into(),
    )
}

/// Bring `tree` in line with `tiled` (the workspace's tiled windows, in opening order): windows no longer tiled
/// leave, and each new one splits the cell of `focused` (when tiled and already placed) or else the last window's.
/// Returns every window's content rectangle in `work_area`.
pub fn reconcile(
    tree: &mut Option<Node>,
    tiled: &[String],
    focused: Option<&str>,
    work_area: Rectangle<i32, Logical>,
) -> Vec<(String, Rectangle<i32, Logical>)> {
    let area = tiling_area(work_area);
    if let Some(current) = tree.take() {
        let gone: Vec<String> = current.leaves().into_iter().filter(|a| !tiled.contains(a)).collect();
        *tree = gone.iter().try_fold(current, |t, a| t.without(a));
    }
    for address in tiled {
        if tree.as_ref().is_some_and(|t| t.contains(address)) {
            continue;
        }
        match tree {
            None => *tree = Some(Node::Leaf(address.clone())),
            Some(t) => {
                let leaves = t.leaves();
                let target = focused
                    .filter(|f| *f != address && leaves.iter().any(|l| l == f))
                    .map(str::to_owned)
                    .or_else(|| leaves.last().cloned());
                if let Some(target) = target {
                    t.split_leaf(&target, address, area);
                }
            }
        }
    }
    let mut cells = Vec::new();
    if let Some(t) = tree {
        t.cells(area, &mut cells);
    }
    cells.into_iter().map(|(a, cell)| (a, content_rect(cell))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rectangle<i32, Logical> {
        // The 1280x800 logical laptop screen under a 30 px bar.
        Rectangle::new((0, 30).into(), (1280, 770).into())
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn one_window_fills_the_area_less_gaps_out_and_border() {
        let mut tree = None;
        let got = reconcile(&mut tree, &["a".to_owned()], None, area());
        // gaps_out 8 + border 2 from every edge.
        assert_eq!(got, vec![("a".to_owned(), rect(10, 40, 1260, 750))]);
    }

    #[test]
    fn second_window_splits_side_by_side_with_eight_px_between_cells() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned()];
        let got = reconcile(&mut tree, &windows, Some("a"), area());
        // Tiling area 4..1276; halves 4..640 and 640..1276; each content inset 6.
        assert_eq!(got, vec![("a".to_owned(), rect(10, 40, 624, 750)), ("b".to_owned(), rect(646, 40, 624, 750))]);
        // Border-to-border distance between the two windows = 2 * gaps_in.
        let a_right_border = 10 + 624 + BORDER_SIZE;
        let b_left_border = 646 - BORDER_SIZE;
        assert_eq!(b_left_border - a_right_border, 2 * GAPS_IN);
    }

    #[test]
    fn third_window_splits_the_focused_tall_cell_stacked() {
        let mut tree = None;
        let mut windows = vec!["a".to_owned(), "b".to_owned()];
        reconcile(&mut tree, &windows, Some("a"), area());
        windows.push("c".to_owned());
        let got = reconcile(&mut tree, &windows, Some("b"), area());
        // b's right cell (636 x 762) is taller than wide: c goes below b.
        assert_eq!(got[0], ("a".to_owned(), rect(10, 40, 624, 750)));
        assert_eq!(got[1], ("b".to_owned(), rect(646, 40, 624, 369)));
        assert_eq!(got[2], ("c".to_owned(), rect(646, 421, 624, 369)));
    }

    #[test]
    fn closing_a_window_gives_its_cell_to_the_sibling() {
        let mut tree = None;
        let all = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reconcile(&mut tree, &all[..2], Some("a"), area());
        reconcile(&mut tree, &all, Some("b"), area());
        let got = reconcile(&mut tree, &["a".to_owned(), "c".to_owned()], Some("a"), area());
        assert_eq!(got, vec![("a".to_owned(), rect(10, 40, 624, 750)), ("c".to_owned(), rect(646, 40, 624, 750))]);
        let none = reconcile(&mut tree, &[], None, area());
        assert_eq!(none, Vec::new());
        assert!(tree.is_none());
    }
}
