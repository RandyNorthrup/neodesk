// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Dwindle tiling: every window on a workspace tiles in a binary tree; no window ever floats.
//!
//! A new window splits the focused window's cell in two along its longer side (side by side when the cell is
//! wider than it is tall, stacked otherwise) and takes the right or bottom half; closing a window gives its
//! whole cell back to its sibling. Dragging a window swaps its cell with the one it is dropped on, dragging an
//! edge moves the nearest split, and a snap moves the window to a tree edge. Cells are separated by
//! `2 * gaps_in`, kept `gaps_out` from the screen edges, and the window content sits `border_size` inside its
//! cell so the border is drawn in the cell.

use smithay::utils::{Logical, Point, Rectangle};

/// Default gap between a window cell and its neighbours, per side (`[compositor] gaps_in`).
pub const GAPS_IN: i32 = 2;
/// Default gap between the tiled area and the screen edges (`[compositor] gaps_out`).
pub const GAPS_OUT: i32 = 4;
/// Window border width (Hyprland `general.border_size`).
pub const BORDER_SIZE: i32 = 2;
/// Corner radius of window content (Hyprland `decoration.rounding`).
pub const ROUNDING: i32 = 7;
/// Smallest content size a tiled window is configured to.
const MIN_CELL: i32 = 40;
/// Share of a split given to its first child.
const SPLIT_RATIO: f64 = 0.5;
/// Smallest share an edge drag can give a split's first child.
const SPLIT_MIN: f64 = 0.15;
/// Largest share an edge drag can give a split's first child.
const SPLIT_MAX: f64 = 0.85;

/// The gaps and border the layout draws with, from `[compositor]` in the config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gaps {
    /// Gap between a window cell and its neighbours, per side.
    pub gaps_in: i32,
    /// Gap between the tiled area and the screen edges.
    pub gaps_out: i32,
    /// Window border width.
    pub border_size: i32,
}

impl Default for Gaps {
    fn default() -> Self {
        Self { gaps_in: GAPS_IN, gaps_out: GAPS_OUT, border_size: BORDER_SIZE }
    }
}

impl Gaps {
    /// The gaps a validated config asks for.
    #[must_use]
    pub fn from_config(cfg: &neodesk_core::config::Config) -> Self {
        Self {
            gaps_in: i32::try_from(cfg.compositor.gaps_in).unwrap_or(GAPS_IN),
            gaps_out: i32::try_from(cfg.compositor.gaps_out).unwrap_or(GAPS_OUT),
            border_size: BORDER_SIZE,
        }
    }
}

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
pub fn tiling_area(work_area: Rectangle<i32, Logical>, gaps: Gaps) -> Rectangle<i32, Logical> {
    let inset = gaps.gaps_out - gaps.gaps_in;
    Rectangle::new(
        (work_area.loc.x + inset, work_area.loc.y + inset).into(),
        ((work_area.size.w - 2 * inset).max(MIN_CELL), (work_area.size.h - 2 * inset).max(MIN_CELL)).into(),
    )
}

/// A window's content rectangle inside its cell: `gaps_in` then `border_size` in from every side.
#[must_use]
pub fn content_rect(cell: Rectangle<i32, Logical>, gaps: Gaps) -> Rectangle<i32, Logical> {
    let inset = gaps.gaps_in + gaps.border_size;
    Rectangle::new(
        (cell.loc.x + inset, cell.loc.y + inset).into(),
        ((cell.size.w - 2 * inset).max(MIN_CELL), (cell.size.h - 2 * inset).max(MIN_CELL)).into(),
    )
}

/// Swap the cells of two windows in the tree (a window dropped onto another takes its place).
pub fn swap_leaves(tree: &mut Node, a: &str, b: &str) {
    if a == b {
        return;
    }
    match tree {
        Node::Leaf(address) => {
            if address == a {
                b.clone_into(address);
            } else if address == b {
                a.clone_into(address);
            }
        }
        Node::Split { first, second, .. } => {
            swap_leaves(first, a, b);
            swap_leaves(second, a, b);
        }
    }
}

/// The window whose cell contains `point`, if any.
#[must_use]
pub fn window_at(
    tree: &Node,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
    point: Point<i32, Logical>,
) -> Option<String> {
    let mut cells = Vec::new();
    tree.cells(tiling_area(work_area, gaps), &mut cells);
    cells
        .into_iter()
        .find(|(_, r)| {
            point.x >= r.loc.x && point.x < r.loc.x + r.size.w && point.y >= r.loc.y && point.y < r.loc.y + r.size.h
        })
        .map(|(address, _)| address)
}

/// Move `address` to one edge of the tree: it takes that edge's half and the remaining windows keep their
/// relative layout in the other half (a snap, expressed as tiling).
pub fn place_at_edge(tree: &mut Option<Node>, address: &str, side_by_side: bool, first: bool) {
    let rest = tree.take().and_then(|t| t.without(address));
    let leaf = Node::Leaf(address.to_owned());
    *tree = Some(match rest {
        None => leaf,
        Some(rest) => {
            let (f, s) = if first { (Box::new(leaf), Box::new(rest)) } else { (Box::new(rest), Box::new(leaf)) };
            Node::Split { side_by_side, ratio: SPLIT_RATIO, first: f, second: s }
        }
    });
}

/// Move the split nearest to `address`'s near (`left`/`top`) or far (`right`/`bottom`) edge by `delta`
/// logical pixels. Returns whether a split moved.
pub fn resize_edge(
    tree: &mut Node,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
    address: &str,
    horizontal: bool,
    near_edge: bool,
    delta: i32,
) -> bool {
    if delta == 0 || !tree.contains(address) {
        return false;
    }
    let area = tiling_area(work_area, gaps);
    let mut cells = Vec::new();
    tree.cells(area, &mut cells);
    let Some((_, cell)) = cells.into_iter().find(|(a, _)| a == address) else {
        return false;
    };
    let edge = if horizontal {
        if near_edge { cell.loc.x } else { cell.loc.x + cell.size.w }
    } else if near_edge {
        cell.loc.y
    } else {
        cell.loc.y + cell.size.h
    };
    adjust(tree, area, address, edge, horizontal, delta)
}

fn adjust(
    node: &mut Node,
    rect: Rectangle<i32, Logical>,
    address: &str,
    edge: i32,
    horizontal: bool,
    delta: i32,
) -> bool {
    if !node.contains(address) {
        return false;
    }
    let Node::Split { side_by_side, ratio, first, second } = node else {
        return false;
    };
    let (a, b) = split_rect(rect, *side_by_side, *ratio);
    if adjust(first, a, address, edge, horizontal, delta) || adjust(second, b, address, edge, horizontal, delta) {
        return true;
    }
    if *side_by_side != horizontal {
        return false;
    }
    let (span, boundary) =
        if horizontal { (rect.size.w, a.loc.x + a.size.w) } else { (rect.size.h, a.loc.y + a.size.h) };
    if boundary != edge || span <= 0 {
        return false;
    }
    #[allow(clippy::cast_precision_loss)] // a logical-pixel delta over a logical span
    let shift = f64::from(delta) / f64::from(span);
    *ratio = (*ratio + shift).clamp(SPLIT_MIN, SPLIT_MAX);
    true
}

/// Bring `tree` in line with `tiled` (the workspace's tiled windows, in opening order): windows no longer tiled
/// leave, and each new one splits the cell of `focused` (when tiled and already placed) or else the last window's.
/// Returns every window's content rectangle in `work_area`.
pub fn reconcile(
    tree: &mut Option<Node>,
    tiled: &[String],
    focused: Option<&str>,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
) -> Vec<(String, Rectangle<i32, Logical>)> {
    let area = tiling_area(work_area, gaps);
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
    cells.into_iter().map(|(a, cell)| (a, content_rect(cell, gaps))).collect()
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
        let got = reconcile(&mut tree, &["a".to_owned()], None, area(), Gaps::default());
        // gaps_out 4 + border 2 from every edge.
        assert_eq!(got, vec![("a".to_owned(), rect(6, 36, 1268, 758))]);
    }

    #[test]
    fn second_window_splits_side_by_side_with_four_px_between_cells() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned()];
        let got = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        // Tiling area 2..1278; halves 2..640 and 640..1278; each content inset 4.
        assert_eq!(got, vec![("a".to_owned(), rect(6, 36, 630, 758)), ("b".to_owned(), rect(644, 36, 630, 758))]);
        // Border-to-border distance between the two windows = 2 * gaps_in.
        let a_right_border = 6 + 630 + BORDER_SIZE;
        let b_left_border = 644 - BORDER_SIZE;
        assert_eq!(b_left_border - a_right_border, 2 * GAPS_IN);
    }

    #[test]
    fn third_window_splits_the_focused_tall_cell_stacked() {
        let mut tree = None;
        let mut windows = vec!["a".to_owned(), "b".to_owned()];
        reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        windows.push("c".to_owned());
        let got = reconcile(&mut tree, &windows, Some("b"), area(), Gaps::default());
        // b's right cell (638 x 766) is taller than wide: c goes below b.
        assert_eq!(got[0], ("a".to_owned(), rect(6, 36, 630, 758)));
        assert_eq!(got[1], ("b".to_owned(), rect(644, 36, 630, 375)));
        assert_eq!(got[2], ("c".to_owned(), rect(644, 419, 630, 375)));
    }

    #[test]
    fn closing_a_window_gives_its_cell_to_the_sibling() {
        let mut tree = None;
        let all = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reconcile(&mut tree, &all[..2], Some("a"), area(), Gaps::default());
        reconcile(&mut tree, &all, Some("b"), area(), Gaps::default());
        let got = reconcile(&mut tree, &["a".to_owned(), "c".to_owned()], Some("a"), area(), Gaps::default());
        assert_eq!(got, vec![("a".to_owned(), rect(6, 36, 630, 758)), ("c".to_owned(), rect(644, 36, 630, 758))]);
        let none = reconcile(&mut tree, &[], None, area(), Gaps::default());
        assert_eq!(none, Vec::new());
        assert!(tree.is_none());
    }

    #[test]
    fn configured_gaps_change_the_geometry() {
        let mut tree = None;
        let gaps = Gaps { gaps_in: 6, gaps_out: 12, border_size: 2 };
        let got = reconcile(&mut tree, &["a".to_owned()], None, area(), gaps);
        // tiling inset 12 - 6 = 6 in, then content inset 6 + 2 = 8 more.
        assert_eq!(got, vec![("a".to_owned(), rect(14, 44, 1252, 742))]);
    }

    #[test]
    fn swapping_leaves_exchanges_their_cells() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned()];
        let before = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        swap_leaves(tree.as_mut().unwrap(), "a", "b");
        let after = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        let a_after = after.iter().find(|(w, _)| w == "a").unwrap().1;
        let b_after = after.iter().find(|(w, _)| w == "b").unwrap().1;
        assert_eq!(a_after, before[1].1, "a took b's cell");
        assert_eq!(b_after, before[0].1, "b took a's cell");
        assert_eq!(
            window_at(tree.as_ref().unwrap(), area(), Gaps::default(), Point::from((100, 100))),
            Some("b".to_owned())
        );
    }

    #[test]
    fn placing_at_an_edge_gives_that_half_to_the_window() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        place_at_edge(&mut tree, "c", true, true);
        let got = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        let c = got.iter().find(|(a, _)| a == "c").unwrap();
        assert_eq!(c.1, rect(6, 36, 630, 758), "c takes the left half");
        let a = got.iter().find(|(a, _)| a == "a").unwrap();
        assert_eq!(a.1.loc.x, 644, "the others share the right half");
    }

    #[test]
    fn resizing_an_edge_moves_the_nearest_split() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned()];
        let before = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        assert!(resize_edge(tree.as_mut().unwrap(), area(), Gaps::default(), "a", true, false, 100));
        let after = reconcile(&mut tree, &windows, Some("a"), area(), Gaps::default());
        assert_eq!(after[0].1.size.w, before[0].1.size.w + 100);
        assert_eq!(after[1].1.size.w, before[1].1.size.w - 100);
        assert!(!resize_edge(tree.as_mut().unwrap(), area(), Gaps::default(), "missing", true, false, 10));
    }
}
