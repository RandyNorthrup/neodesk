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

use neodesk_core::shortcuts::Direction;
use smithay::utils::{Logical, Point, Rectangle, Size};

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
/// Minimum cell span along its longer axis before `reconcile` splits that leaf; smaller leaves fall back
/// to splitting the largest cell in the workspace so opening many windows never crushes cells to tiny slivers
/// or `0x0` Vulkan surfaces (`H209`).
const MIN_SPLIT_SPAN: i32 = 360;
/// How far a dialog moves right and down when another one is already at its place: the title of the one below stays
/// readable.
pub const CASCADE_STEP: i32 = 32;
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

/// Replace leaf `old` in-place with `new` (preserving the exact split ratio & tree position).
pub fn replace_leaf(tree: &mut Node, old: &str, new: &str) {
    match tree {
        Node::Leaf(address) => {
            if address == old {
                new.clone_into(address);
            }
        }
        Node::Split { first, second, .. } => {
            replace_leaf(first, old, new);
            replace_leaf(second, old, new);
        }
    }
}

/// Find the closest tiled geometric neighbour of `address` in `dir` (`Left`/`Right`/`Up`/`Down`).
#[must_use]
pub fn neighbor_in_direction(
    tree: &Node,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
    address: &str,
    dir: Direction,
) -> Option<String> {
    let mut cells = Vec::new();
    tree.cells(tiling_area(work_area, gaps), &mut cells);
    let (_, cur) = cells.iter().find(|(a, _)| a == address)?.clone();
    let center_x = cur.loc.x + cur.size.w / 2;
    let center_y = cur.loc.y + cur.size.h / 2;

    let mut best: Option<(i32, i32, i32, i32, String)> = None;
    for (other_addr, rect) in &cells {
        if other_addr == address {
            continue;
        }
        let other_x = rect.loc.x + rect.size.w / 2;
        let other_y = rect.loc.y + rect.size.h / 2;
        let (primary_dist, overlap, perp_dist) = match dir {
            Direction::Right => {
                if rect.loc.x < cur.loc.x + cur.size.w - 4 {
                    continue;
                }
                let gap = (rect.loc.x - (cur.loc.x + cur.size.w)).max(0);
                let ov = (cur.loc.y + cur.size.h).min(rect.loc.y + rect.size.h) - cur.loc.y.max(rect.loc.y);
                (gap, ov, (other_y - center_y).abs())
            }
            Direction::Left => {
                if rect.loc.x + rect.size.w > cur.loc.x + 4 {
                    continue;
                }
                let gap = (cur.loc.x - (rect.loc.x + rect.size.w)).max(0);
                let ov = (cur.loc.y + cur.size.h).min(rect.loc.y + rect.size.h) - cur.loc.y.max(rect.loc.y);
                (gap, ov, (other_y - center_y).abs())
            }
            Direction::Down => {
                if rect.loc.y < cur.loc.y + cur.size.h - 4 {
                    continue;
                }
                let gap = (rect.loc.y - (cur.loc.y + cur.size.h)).max(0);
                let ov = (cur.loc.x + cur.size.w).min(rect.loc.x + rect.size.w) - cur.loc.x.max(rect.loc.x);
                (gap, ov, (other_x - center_x).abs())
            }
            Direction::Up => {
                if rect.loc.y + rect.size.h > cur.loc.y + 4 {
                    continue;
                }
                let gap = (cur.loc.y - (rect.loc.y + rect.size.h)).max(0);
                let ov = (cur.loc.x + cur.size.w).min(rect.loc.x + rect.size.w) - cur.loc.x.max(rect.loc.x);
                (gap, ov, (other_x - center_x).abs())
            }
        };
        if overlap <= 0 {
            continue;
        }
        let candidate = (primary_dist, (perp_dist + 8) / 16, rect.loc.y, rect.loc.x, other_addr.clone());
        if best.as_ref().is_none_or(|b| (candidate.0, candidate.1, candidate.2, candidate.3) < (b.0, b.1, b.2, b.3)) {
            best = Some(candidate);
        }
    }
    best.map(|(_, _, _, _, addr)| addr)
}

fn insert_beside(node: &mut Node, target: &str, moving: &str, side_by_side: bool, first: bool) -> bool {
    match node {
        Node::Leaf(addr) if addr == target => {
            let existing = std::mem::replace(node, Node::Leaf(String::new()));
            let incoming = Node::Leaf(moving.to_owned());
            let (f, s) =
                if first { (Box::new(incoming), Box::new(existing)) } else { (Box::new(existing), Box::new(incoming)) };
            *node = Node::Split { side_by_side, ratio: SPLIT_RATIO, first: f, second: s };
            true
        }
        Node::Leaf(_) => false,
        Node::Split { first: f, second: s, .. } => {
            insert_beside(f, target, moving, side_by_side, first)
                || insert_beside(s, target, moving, side_by_side, first)
        }
    }
}

/// Remove `moving` from `tree` and snap it directly beside/above/below `target` inside `target`'s cell.
pub fn split_beside(tree: &mut Option<Node>, target: &str, moving: &str, side_by_side: bool, first: bool) {
    if target == moving {
        return;
    }
    let Some(stripped) = tree.take().and_then(|t| t.without(moving)) else {
        *tree = Some(Node::Leaf(moving.to_owned()));
        return;
    };
    let mut updated = stripped;
    if !insert_beside(&mut updated, target, moving, side_by_side, first) {
        let incoming = Node::Leaf(moving.to_owned());
        let (f, s) =
            if first { (Box::new(incoming), Box::new(updated)) } else { (Box::new(updated), Box::new(incoming)) };
        updated = Node::Split { side_by_side, ratio: SPLIT_RATIO, first: f, second: s };
    }
    *tree = Some(updated);
}

/// Smart drop classification when dragging a window onto a workspace grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropTarget {
    /// Swap cells with `target` (pointer dropped in the central body of `target`).
    Swap(String),
    /// Snap beside/above/below `target` inside its cell (pointer dropped near an inner edge of `target`).
    Split {
        /// Window whose cell is split.
        target: String,
        /// `true` for left/right split, `false` for top/bottom split.
        side_by_side: bool,
        /// `true` for left/top half, `false` for right/bottom half.
        first: bool,
    },
    /// Snap to an outer screen edge (full half of the workspace; remaining windows share the other half).
    Edge {
        /// `true` for left/right half, `false` for top/bottom half.
        side_by_side: bool,
        /// `true` for left/top edge, `false` for right/bottom edge.
        first: bool,
    },
}

/// Classify a drag-drop point on `work_area` into smart edge-snap, cell-split, or cell-swap.
#[must_use]
pub fn classify_drop(
    tree: &Node,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
    moving: &str,
    point: Point<i32, Logical>,
) -> Option<DropTarget> {
    let area = tiling_area(work_area, gaps);
    // 1. Outer workspace edge snap zones (outer 10% band, clamped 36..120 logical px).
    let edge_x = (area.size.w / 10).clamp(36, 120);
    let edge_y = (area.size.h / 10).clamp(36, 100);
    let rel_x = point.x - area.loc.x;
    let rel_y = point.y - area.loc.y;
    if rel_x >= 0 && rel_x <= area.size.w && rel_y >= 0 && rel_y <= area.size.h {
        if rel_x <= edge_x {
            return Some(DropTarget::Edge { side_by_side: true, first: true });
        }
        if area.size.w - rel_x <= edge_x {
            return Some(DropTarget::Edge { side_by_side: true, first: false });
        }
        if rel_y <= edge_y {
            return Some(DropTarget::Edge { side_by_side: false, first: true });
        }
        if area.size.h - rel_y <= edge_y {
            return Some(DropTarget::Edge { side_by_side: false, first: false });
        }
    }

    // 2. Target window cell: outer 22% splits beside it; center 56% swaps cleanly with it.
    let mut cells = Vec::new();
    tree.cells(area, &mut cells);
    let (target, cell) = cells.into_iter().find(|(_, r)| {
        point.x >= r.loc.x && point.x < r.loc.x + r.size.w && point.y >= r.loc.y && point.y < r.loc.y + r.size.h
    })?;
    if target == moving {
        return None;
    }
    let dx_left = point.x - cell.loc.x;
    let dx_right = (cell.loc.x + cell.size.w) - point.x;
    let dy_top = point.y - cell.loc.y;
    let dy_bottom = (cell.loc.y + cell.size.h) - point.y;
    let margin_x = (cell.size.w * 22 / 100).max(24);
    let margin_y = (cell.size.h * 22 / 100).max(24);
    if dx_left < margin_x {
        return Some(DropTarget::Split { target, side_by_side: true, first: true });
    }
    if dx_right < margin_x {
        return Some(DropTarget::Split { target, side_by_side: true, first: false });
    }
    if dy_top < margin_y {
        return Some(DropTarget::Split { target, side_by_side: false, first: true });
    }
    if dy_bottom < margin_y {
        return Some(DropTarget::Split { target, side_by_side: false, first: false });
    }
    Some(DropTarget::Swap(target))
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

/// Result of hit-testing the shared seam/border between adjacent tiled windows (`H245`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitBorderHit {
    /// Leaf on the left side of a vertical split seam (dragging moves its right edge).
    pub vertical_seam_leaf: Option<String>,
    /// Leaf on the top side of a horizontal split seam (dragging moves its bottom edge).
    pub horizontal_seam_leaf: Option<String>,
    /// Leaf on the cursor's side of the seam (picked up when `Shift`+dragging to rearrange).
    pub hover_leaf: String,
    /// Adjacent sibling leaf on the opposite side of the seam.
    pub sibling_leaf: String,
}

fn leaf_closest_in(node: &Node, rect: Rectangle<i32, Logical>, point: Point<i32, Logical>) -> String {
    match node {
        Node::Leaf(addr) => addr.clone(),
        Node::Split { side_by_side, ratio, first, second } => {
            let (a, b) = split_rect(rect, *side_by_side, *ratio);
            let in_first = if *side_by_side { point.x < a.loc.x + a.size.w } else { point.y < a.loc.y + a.size.h };
            if in_first { leaf_closest_in(first, a, point) } else { leaf_closest_in(second, b, point) }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_split_borders(
    node: &Node,
    rect: Rectangle<i32, Logical>,
    point: Point<i32, Logical>,
    margin: i32,
    best_v: &mut Option<(i32, String, String, String)>,
    best_h: &mut Option<(i32, String, String, String)>,
) {
    let Node::Split { side_by_side, ratio, first, second } = node else {
        return;
    };
    let (a, b) = split_rect(rect, *side_by_side, *ratio);
    if *side_by_side {
        let seam_x = a.loc.x + a.size.w;
        let dist = (point.x - seam_x).abs();
        if dist <= margin && point.y >= rect.loc.y && point.y <= rect.loc.y + rect.size.h {
            let py = point.y.clamp(rect.loc.y, (rect.loc.y + rect.size.h - 1).max(rect.loc.y));
            let first_leaf = leaf_closest_in(first, a, Point::from(((seam_x - 1).max(a.loc.x), py)));
            let second_leaf = leaf_closest_in(second, b, Point::from((seam_x.max(b.loc.x), py)));
            let (hover, sib) =
                if point.x < seam_x { (first_leaf.clone(), second_leaf) } else { (second_leaf, first_leaf.clone()) };
            if best_v.as_ref().is_none_or(|cur| dist <= cur.0) {
                *best_v = Some((dist, first_leaf, hover, sib));
            }
        }
    } else {
        let seam_y = a.loc.y + a.size.h;
        let dist = (point.y - seam_y).abs();
        if dist <= margin && point.x >= rect.loc.x && point.x <= rect.loc.x + rect.size.w {
            let px = point.x.clamp(rect.loc.x, (rect.loc.x + rect.size.w - 1).max(rect.loc.x));
            let first_leaf = leaf_closest_in(first, a, Point::from((px, (seam_y - 1).max(a.loc.y))));
            let second_leaf = leaf_closest_in(second, b, Point::from((px, seam_y.max(b.loc.y))));
            let (hover, sib) =
                if point.y < seam_y { (first_leaf.clone(), second_leaf) } else { (second_leaf, first_leaf.clone()) };
            if best_h.as_ref().is_none_or(|cur| dist <= cur.0) {
                *best_h = Some((dist, first_leaf, hover, sib));
            }
        }
    }
    visit_split_borders(first, a, point, margin, best_v, best_h);
    visit_split_borders(second, b, point, margin, best_v, best_h);
}

/// Hit-test the shared border/gap seams between adjacent tiled windows in `tree` (`H245`).
///
/// The hit band covers the full inter-window gap (`2 * gaps_in`), both window borders (`2 * border_size`),
/// plus a comfortable 4 px outer grab margin on each side (`>= 8 px` half-width) without stealing interior clicks.
#[must_use]
pub fn split_border_at(
    tree: &Node,
    work_area: Rectangle<i32, Logical>,
    gaps: Gaps,
    point: Point<i32, Logical>,
) -> Option<SplitBorderHit> {
    let area = tiling_area(work_area, gaps);
    let margin = (gaps.gaps_in + gaps.border_size + 4).max(8);
    if point.x < area.loc.x
        || point.x > area.loc.x + area.size.w
        || point.y < area.loc.y
        || point.y > area.loc.y + area.size.h
    {
        return None;
    }

    let mut best_v: Option<(i32, String, String, String)> = None;
    let mut best_h: Option<(i32, String, String, String)> = None;
    visit_split_borders(tree, area, point, margin, &mut best_v, &mut best_h);

    let (hover_leaf, sibling_leaf) = match (&best_v, &best_h) {
        (Some(v), Some(h)) => {
            if v.0 <= h.0 {
                (v.2.clone(), v.3.clone())
            } else {
                (h.2.clone(), h.3.clone())
            }
        }
        (Some(v), None) => (v.2.clone(), v.3.clone()),
        (None, Some(h)) => (h.2.clone(), h.3.clone()),
        (None, None) => return None,
    };

    Some(SplitBorderHit {
        vertical_seam_leaf: best_v.map(|v| v.1),
        horizontal_seam_leaf: best_h.map(|h| h.1),
        hover_leaf,
        sibling_leaf,
    })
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
    let prev = *ratio;
    *ratio = (*ratio + shift).clamp(SPLIT_MIN, SPLIT_MAX);
    (*ratio - prev).abs() > f64::EPSILON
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
                let mut current_cells = Vec::new();
                t.cells(area, &mut current_cells);
                let preferred = focused
                    .filter(|f| *f != address && current_cells.iter().any(|(l, _)| l == f))
                    .map(str::to_owned)
                    .or_else(|| current_cells.last().map(|(l, _)| l.clone()));
                let preferred_ok = preferred.as_deref().and_then(|p| {
                    current_cells
                        .iter()
                        .find(|(l, _)| l == p)
                        .filter(|(_, r)| r.size.w.max(r.size.h) >= MIN_SPLIT_SPAN)
                        .map(|(l, _)| l.clone())
                });
                let target = preferred_ok
                    .or_else(|| {
                        current_cells
                            .iter()
                            .max_by_key(|(_, r)| i64::from(r.size.w.max(0)) * i64::from(r.size.h.max(0)))
                            .map(|(l, _)| l.clone())
                    })
                    .or(preferred);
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

/// The part of the screen that a window at `win_loc` may draw on: its `tile`, which goes along while the user drags the
/// window.
#[must_use]
pub fn tile_on_screen(
    tile: Rectangle<i32, Logical>,
    win_loc: Point<i32, Logical>,
    dragged: bool,
) -> Rectangle<i32, Logical> {
    if dragged { Rectangle::new(win_loc, tile.size) } else { tile }
}

/// The corner of a floating window of `size` that belongs at `center`, moved `steps` steps right and down, inside `area`.
#[must_use]
pub fn cascade_place(
    center: Point<i32, Logical>,
    size: Size<i32, Logical>,
    area: Rectangle<i32, Logical>,
    steps: i32,
) -> Point<i32, Logical> {
    let inside = |at: i32, start: i32, room: i32, span: i32| at.clamp(start, (start + room - span).max(start));
    let shift = steps.saturating_mul(CASCADE_STEP);
    Point::from((
        inside(center.x.saturating_add(shift), area.loc.x, area.size.w, size.w),
        inside(center.y.saturating_add(shift), area.loc.y, area.size.h, size.h),
    ))
}

/// How many steps a new floating window moves from `center` until its title does not cover that of a window in `taken`
/// (the corners of the others), or until it reaches the corner of `area`.
#[must_use]
pub fn cascade_steps(
    center: Point<i32, Logical>,
    size: Size<i32, Logical>,
    area: Rectangle<i32, Logical>,
    taken: &[Point<i32, Logical>],
) -> i32 {
    let mut steps = 0;
    loop {
        let place = cascade_place(center, size, area, steps);
        let covers =
            |other: &Point<i32, Logical>| (other.x - place.x).abs().max((other.y - place.y).abs()) < CASCADE_STEP / 2;
        if !taken.iter().any(covers) || cascade_place(center, size, area, steps + 1) == place {
            return steps;
        }
        steps += 1;
    }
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
    fn a_dragged_window_takes_its_tile_along() {
        let tile = rect(6, 36, 630, 758);
        assert_eq!(tile_on_screen(tile, (306, 90).into(), true), rect(306, 90, 630, 758));
        // An app that is larger than its tile, or not there yet, stays out of its neighbors.
        assert_eq!(tile_on_screen(tile, (0, 30).into(), false), tile);
    }

    #[test]
    fn a_dialog_moves_aside_until_the_titles_of_the_others_can_be_read() {
        let (center, size) = (Point::from((500, 300)), Size::from((280, 200)));
        let at = |steps| cascade_place(center, size, area(), steps);
        let steps = |taken: &[Point<i32, Logical>]| cascade_steps(center, size, area(), taken);
        assert_eq!((at(0), at(2)), (center, (564, 364).into()));
        assert_eq!(steps(&[]), 0);
        assert_eq!(steps(&[at(0)]), 1);
        assert_eq!(steps(&[at(1), at(0), at(2)]), 3);
        assert_eq!(steps(&[at(0), at(2)]), 1, "a place that is free again is taken again");
        assert_eq!(steps(&[(510, 310).into()]), 1, "the corner need not be exactly the same");
        assert_eq!(steps(&[(500, 340).into(), (460, 300).into()]), 0, "these don't cover the title");
    }

    #[test]
    fn dialogs_that_move_aside_stay_on_the_screen() {
        let (center, size) = (Point::from((500, 300)), Size::from((280, 200)));
        let last = Point::from((1000, 600));
        let mut taken = Vec::new();
        for _ in 0..40 {
            taken.push(cascade_place(center, size, area(), cascade_steps(center, size, area(), &taken)));
        }
        assert!(taken.iter().all(|at| at.x <= last.x && at.y <= last.y));
        assert_eq!(taken.last(), Some(&last), "no more room: they stay in the corner");
        let whole = area().size;
        assert_eq!(
            cascade_steps(area().loc, whole, area(), &[area().loc]),
            0,
            "a dialog as big as the screen can't move"
        );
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

    #[test]
    fn geometric_neighbor_and_smart_drop_classification_work() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reconcile(&mut tree, &windows[..2], Some("a"), area(), Gaps::default());
        reconcile(&mut tree, &windows, Some("b"), area(), Gaps::default());
        let t = tree.as_ref().unwrap();
        assert_eq!(neighbor_in_direction(t, area(), Gaps::default(), "a", Direction::Right).as_deref(), Some("b"));
        assert_eq!(neighbor_in_direction(t, area(), Gaps::default(), "b", Direction::Down).as_deref(), Some("c"));
        assert_eq!(neighbor_in_direction(t, area(), Gaps::default(), "c", Direction::Left).as_deref(), Some("a"));
        assert_eq!(neighbor_in_direction(t, area(), Gaps::default(), "a", Direction::Left), None);

        // Outer left edge snaps full half; center of `b` swaps with `b`.
        assert_eq!(
            classify_drop(t, area(), Gaps::default(), "c", Point::from((20, 400))),
            Some(DropTarget::Edge { side_by_side: true, first: true })
        );
        assert_eq!(
            classify_drop(t, area(), Gaps::default(), "a", Point::from((960, 220))),
            Some(DropTarget::Swap("b".to_owned()))
        );
        split_beside(&mut tree, "a", "c", false, true);
        let after = reconcile(&mut tree, &windows, Some("c"), area(), Gaps::default());
        let c_rect = after.iter().find(|(id, _)| id == "c").unwrap().1;
        let a_rect = after.iter().find(|(id, _)| id == "a").unwrap().1;
        assert!(c_rect.loc.y < a_rect.loc.y && c_rect.loc.x == a_rect.loc.x);
    }

    #[test]
    fn many_windows_split_largest_cell_instead_of_shrinking_to_zero() {
        let mut tree = None;
        let mut windows = Vec::new();
        let mut focused: Option<String> = None;
        for idx in 0..12 {
            let addr = format!("0x{:x}", idx + 1);
            windows.push(addr.clone());
            let got = reconcile(&mut tree, &windows, focused.as_deref(), area(), Gaps::default());
            assert_eq!(got.len(), idx + 1);
            for (win, rect) in &got {
                assert!(
                    rect.size.w >= 160 && rect.size.h >= 160,
                    "window {win} shrank below usable minimum ({:?}) with {} windows open",
                    rect.size,
                    idx + 1
                );
            }
            focused = Some(addr);
        }
    }

    #[test]
    fn split_border_hit_tests_seams_junctions_and_ignores_interiors() {
        let mut tree = None;
        let windows = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reconcile(&mut tree, &windows[..2], Some("a"), area(), Gaps::default());
        reconcile(&mut tree, &windows, Some("b"), area(), Gaps::default());
        let t = tree.as_ref().unwrap();
        let gaps = Gaps::default();

        // Interior of `a` does not hit any shared border.
        assert_eq!(split_border_at(t, area(), gaps, Point::from((200, 400))), None);

        // Vertical seam between `a` (left) and `b` (top-right) around x=640, y=200.
        let v_hit = split_border_at(t, area(), gaps, Point::from((639, 200))).expect("vertical seam");
        assert_eq!(v_hit.vertical_seam_leaf.as_deref(), Some("a"));
        assert_eq!(v_hit.horizontal_seam_leaf, None);
        assert_eq!(v_hit.hover_leaf, "a");
        assert_eq!(v_hit.sibling_leaf, "b");

        // Slightly on the right side of the seam picks `b` as hover_leaf (for Shift+drag).
        let v_hit_r = split_border_at(t, area(), gaps, Point::from((643, 200))).expect("vertical seam right");
        assert_eq!(v_hit_r.vertical_seam_leaf.as_deref(), Some("a"));
        assert_eq!(v_hit_r.hover_leaf, "b");
        assert_eq!(v_hit_r.sibling_leaf, "a");

        // Horizontal seam between `b` (top-right) and `c` (bottom-right) around x=960, y=418.
        let h_hit = split_border_at(t, area(), gaps, Point::from((960, 418))).expect("horizontal seam");
        assert_eq!(h_hit.vertical_seam_leaf, None);
        assert_eq!(h_hit.horizontal_seam_leaf.as_deref(), Some("b"));

        // T-junction where vertical (`a | b/c`) and horizontal (`b / c`) meet around (640, 418).
        let j_hit = split_border_at(t, area(), gaps, Point::from((640, 418))).expect("T-junction");
        assert_eq!(j_hit.vertical_seam_leaf.as_deref(), Some("a"));
        assert_eq!(j_hit.horizontal_seam_leaf.as_deref(), Some("b"));
    }
}
