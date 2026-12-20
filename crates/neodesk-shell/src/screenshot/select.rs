// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What the pointer and keys do over the frozen screen, in each mode: plain state, in the layout's logical pixels,
//! with every point on a device pixel's edge of the output it is on (so what is drawn is what is saved, at any
//! scale and across outputs).

use super::pixels::{Area, Screen};
use super::windows::Scene;

/// How far from a selection's edge (logical pixels) the pointer takes the edge to resize it.
pub const HANDLE_REACH: f64 = 8.0;
/// A lasso point is added once the pointer is this far (device pixels) from the last one.
const LASSO_STEP_PX: f64 = 1.0;
/// Fewer points than this make no outline.
const LASSO_MIN_POINTS: usize = 3;

/// What a capture takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The whole screen (the output under the pointer, or every output).
    Screen,
    /// A window: the one under the pointer, or the focused one.
    Window,
    /// A rectangle, adjusted before it is taken.
    Region,
    /// A freehand outline.
    Lasso,
}

/// Whether the selection is for a picture or a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// A screenshot.
    Picture,
    /// A screen recording.
    Video,
}

/// What is taken, once chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Taken {
    /// One output, by name.
    Screen(String),
    /// Every output.
    AllScreens,
    /// A rectangle (a region).
    Area(Area),
    /// A window: Hyprland's address for it and its frame (logical pixels). Its picture is the window alone where the
    /// compositor can copy one window (Hyprland), else its frame cut from the frozen screen.
    Window {
        /// Hyprland's address.
        address: String,
        /// Its frame.
        frame: Area,
    },
    /// A freehand outline (closed from its last point to its first).
    Lasso(Vec<(f64, f64)>),
}

/// What an event asks of the surfaces.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Nothing changed.
    Nothing,
    /// Draw again.
    Redraw,
    /// Take this.
    Take(Taken),
}

/// One edge of the selection along an axis: left or top (`Start`), right or bottom (`End`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The left (or top) edge.
    Start,
    /// The right (or bottom) edge.
    End,
}

/// Which edges of the selection a drag moves: one along x, one along y, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Edges {
    /// The edge along x.
    pub x: Option<Side>,
    /// The edge along y.
    pub y: Option<Side>,
}

impl Edges {
    fn any(self) -> bool {
        self.x.is_some() || self.y.is_some()
    }
}

/// The edge of `start..start + size` within reach of `value` (the nearer when both are).
fn side_near(value: f64, start: f64, size: f64) -> Option<Side> {
    let (to_start, to_end) = ((value - start).abs(), (value - start - size).abs());
    if to_start.min(to_end) > HANDLE_REACH {
        None
    } else if to_start <= to_end {
        Some(Side::Start)
    } else {
        Some(Side::End)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    None,
    /// A new rectangle from this corner; none until the pointer moves.
    New(f64, f64),
    /// The rectangle moves; the pointer's offset from its corner.
    Move(f64, f64),
    /// These edges follow the pointer.
    Resize(Edges),
    /// A lasso being drawn.
    Lasso,
    /// A click on a window or a screen, taken when the button is let go.
    Click,
}

/// The selection over the frozen screen.
#[derive(Clone, Debug)]
pub struct Selection {
    /// The mode.
    pub mode: Mode,
    /// Picture or recording.
    pub goal: Goal,
    /// The rectangle (region mode).
    pub region: Option<Area>,
    /// The outline drawn so far (lasso mode).
    pub lasso: Vec<(f64, f64)>,
    /// Where the pointer is.
    pub pointer: Option<(f64, f64)>,
    /// Every output takes part in a whole-screen capture.
    pub all_screens: bool,
    screens: Vec<Screen>,
    scene: Scene,
    grab: Grab,
}

impl Selection {
    /// A selection over `screens`, with the windows and pointer of `scene`.
    #[must_use]
    pub fn new(mode: Mode, goal: Goal, screens: Vec<Screen>, scene: Scene) -> Self {
        let pointer = scene.pointer;
        Self {
            mode,
            goal,
            region: None,
            lasso: Vec::new(),
            pointer,
            all_screens: false,
            screens,
            scene,
            grab: Grab::None,
        }
    }

    /// The outputs.
    #[must_use]
    pub fn screens(&self) -> &[Screen] {
        &self.screens
    }

    /// The windows and pointer at the key.
    #[must_use]
    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Change the mode (the toolbar); a drag under way is dropped.
    pub fn set_mode(&mut self, mode: Mode, goal: Goal) {
        self.mode = mode;
        self.goal = goal;
        self.grab = Grab::None;
        self.lasso.clear();
    }

    /// Whether a drag is under way (the size is shown while dragging; the buttons wait for its end).
    #[must_use]
    pub fn dragging(&self) -> bool {
        !matches!(self.grab, Grab::None | Grab::Click)
    }

    /// The output the logical point is on, else the nearest.
    #[must_use]
    pub fn screen_at(&self, x: f64, y: f64) -> Option<&Screen> {
        self.screens.iter().find(|s| s.contains(x, y)).or_else(|| {
            let distance = |s: &Screen| {
                let dx = (s.x - x).max(0.0).max(x - (s.x + s.width));
                let dy = (s.y - y).max(0.0).max(y - (s.y + s.height));
                dx * dx + dy * dy
            };
            self.screens.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))
        })
    }

    /// The output the pointer is on (the first when it is not known).
    #[must_use]
    pub fn pointer_screen(&self) -> Option<&Screen> {
        if let Some((x, y)) = self.pointer {
            return self.screen_at(x, y);
        }
        let named = self.scene.output.as_deref();
        self.screens.iter().find(|s| Some(s.name.as_str()) == named).or_else(|| self.screens.first())
    }

    /// The logical point moved onto a device pixel's edge of its output, and kept within the outputs.
    #[must_use]
    pub fn snap(&self, x: f64, y: f64) -> (f64, f64) {
        let Some(screen) = self.screen_at(x, y) else { return (x, y) };
        let x = x.clamp(screen.x, screen.x + screen.width);
        let y = y.clamp(screen.y, screen.y + screen.height);
        (screen.snap(x, true), screen.snap(y, false))
    }

    /// The window the pointer is over (window mode), else the focused one.
    #[must_use]
    pub fn window(&self) -> Option<&super::windows::Window> {
        self.pointer.and_then(|(x, y)| self.scene.window_at(x, y)).or_else(|| self.scene.focused_window())
    }

    /// The edges of the region within reach of the logical point.
    #[must_use]
    pub fn edges_at(&self, x: f64, y: f64) -> Edges {
        let Some(r) = self.region else { return Edges::default() };
        let within_y = y >= r.y - HANDLE_REACH && y <= r.y + r.height + HANDLE_REACH;
        let within_x = x >= r.x - HANDLE_REACH && x <= r.x + r.width + HANDLE_REACH;
        Edges {
            x: side_near(x, r.x, r.width).filter(|_| within_y),
            y: side_near(y, r.y, r.height).filter(|_| within_x),
        }
    }

    /// The primary button went down at (x, y).
    pub fn press(&mut self, x: f64, y: f64) -> Outcome {
        self.pointer = Some((x, y));
        match self.mode {
            Mode::Region => {
                let edges = self.edges_at(x, y);
                self.grab = if edges.any() {
                    Grab::Resize(edges)
                } else if let Some(r) = self.region.filter(|r| r.contains(x, y)) {
                    Grab::Move(x - r.x, y - r.y)
                } else {
                    let (sx, sy) = self.snap(x, y);
                    Grab::New(sx, sy)
                };
                Outcome::Nothing
            }
            Mode::Lasso => {
                self.lasso.clear();
                self.lasso.push((x, y));
                self.grab = Grab::Lasso;
                Outcome::Redraw
            }
            Mode::Window | Mode::Screen => {
                self.grab = Grab::Click;
                Outcome::Nothing
            }
        }
    }

    /// The pointer moved to (x, y) (with the button down or not).
    pub fn motion(&mut self, x: f64, y: f64) -> Outcome {
        let before = self.pointer;
        self.pointer = Some((x, y));
        match self.grab {
            Grab::New(ax, ay) => {
                let (sx, sy) = self.snap(x, y);
                let area = Area::between(ax, ay, sx, sy);
                self.region = (area.width > 0.0 && area.height > 0.0).then_some(area);
                Outcome::Redraw
            }
            Grab::Move(dx, dy) => {
                let Some(r) = self.region else { return Outcome::Nothing };
                let (left, top) = self.within(x - dx, y - dy, r.width, r.height);
                let (sx, sy) = self.snap(left, top);
                self.region = Some(Area { x: sx, y: sy, ..r });
                Outcome::Redraw
            }
            Grab::Resize(edges) => {
                let Some(r) = self.region else { return Outcome::Nothing };
                let (sx, sy) = self.snap(x, y);
                let (mut x0, mut y0, mut x1, mut y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
                match edges.x {
                    Some(Side::Start) => x0 = sx,
                    Some(Side::End) => x1 = sx,
                    None => {}
                }
                match edges.y {
                    Some(Side::Start) => y0 = sy,
                    Some(Side::End) => y1 = sy,
                    None => {}
                }
                let area = Area::between(x0, y0, x1, y1);
                if area.width > 0.0 && area.height > 0.0 {
                    self.region = Some(area);
                }
                Outcome::Redraw
            }
            Grab::Lasso => {
                let scale = self.screen_at(x, y).map_or(1.0, |s| s.scale);
                let far = self
                    .lasso
                    .last()
                    .is_none_or(|&(lx, ly)| ((lx - x).powi(2) + (ly - y).powi(2)).sqrt() * scale >= LASSO_STEP_PX);
                if far {
                    self.lasso.push((x, y));
                    Outcome::Redraw
                } else {
                    Outcome::Nothing
                }
            }
            Grab::None | Grab::Click => {
                // a window under the pointer is shown picked; a screen under it marked
                let window_changed = |s: &Self, b: Option<(f64, f64)>| {
                    let at = |p: Option<(f64, f64)>| {
                        p.and_then(|(px, py)| s.scene.window_at(px, py)).map(|w| w.address.clone())
                    };
                    at(b) != at(Some((x, y)))
                };
                let screen_changed = |s: &Self, b: Option<(f64, f64)>| {
                    b.and_then(|(px, py)| s.screen_at(px, py)).map(|s| s.name.clone())
                        != s.screen_at(x, y).map(|s| s.name.clone())
                };
                match self.mode {
                    Mode::Window if window_changed(self, before) => Outcome::Redraw,
                    Mode::Screen if screen_changed(self, before) => Outcome::Redraw,
                    _ => Outcome::Nothing,
                }
            }
        }
    }

    /// The corner (x, y) of a `width` by `height` rectangle moved so it stays within the outputs' bounds.
    fn within(&self, x: f64, y: f64, width: f64, height: f64) -> (f64, f64) {
        let bounds = |pick: fn(&Screen) -> (f64, f64)| {
            self.screens
                .iter()
                .map(pick)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (a, b)| (lo.min(a), hi.max(b)))
        };
        let (left, right) = bounds(|s| (s.x, s.x + s.width));
        let (top, bottom) = bounds(|s| (s.y, s.y + s.height));
        if !left.is_finite() || !top.is_finite() {
            return (x, y);
        }
        (x.clamp(left, (right - width).max(left)), y.clamp(top, (bottom - height).max(top)))
    }

    /// The primary button was let go at (x, y).
    pub fn release(&mut self, x: f64, y: f64) -> Outcome {
        let grab = std::mem::replace(&mut self.grab, Grab::None);
        self.pointer = Some((x, y));
        match grab {
            Grab::Lasso => {
                self.lasso.push((x, y));
                let outline = std::mem::take(&mut self.lasso);
                let area = Area::around(&outline);
                match area {
                    Some(a) if outline.len() >= LASSO_MIN_POINTS && a.width > 0.0 && a.height > 0.0 => {
                        Outcome::Take(Taken::Lasso(outline))
                    }
                    _ => Outcome::Redraw, // a click, or a line: nothing enclosed
                }
            }
            Grab::Click => self.confirm().map_or(Outcome::Nothing, Outcome::Take),
            Grab::None | Grab::New(..) | Grab::Move(..) | Grab::Resize(..) => Outcome::Redraw,
        }
    }

    /// Space: switch between drawing a rectangle and picking a window.
    pub fn toggle_window_pick(&mut self) -> Outcome {
        if self.dragging() {
            return Outcome::Nothing;
        }
        self.mode = match self.mode {
            Mode::Window => Mode::Region,
            Mode::Region => Mode::Window,
            Mode::Screen | Mode::Lasso => return Outcome::Nothing,
        };
        self.grab = Grab::None;
        Outcome::Redraw
    }

    /// What Enter, the Capture button or a click takes now (None: nothing chosen yet).
    #[must_use]
    pub fn confirm(&self) -> Option<Taken> {
        match self.mode {
            Mode::Screen if self.all_screens && self.goal == Goal::Picture => Some(Taken::AllScreens),
            Mode::Screen => self.pointer_screen().map(|s| Taken::Screen(s.name.clone())),
            Mode::Window => self.window().map(|w| Taken::Window { address: w.address.clone(), frame: w.frame }),
            Mode::Region => self.region.map(Taken::Area),
            Mode::Lasso => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot::windows::Window;

    fn screens() -> Vec<Screen> {
        vec![
            Screen { name: "A".to_owned(), x: 0.0, y: 0.0, width: 1280.0, height: 800.0, scale: 2.0 },
            Screen { name: "B".to_owned(), x: 1280.0, y: 0.0, width: 1707.0, height: 960.0, scale: 1.5 },
        ]
    }

    fn scene() -> Scene {
        let window = |address: &str, x, y, w, h| Window {
            address: address.to_owned(),
            title: String::new(),
            class: String::new(),
            frame: Area { x, y, width: w, height: h },
        };
        Scene {
            windows: vec![window("0xfloat", 100.0, 100.0, 200.0, 100.0), window("0xtiled", 0.0, 30.0, 640.0, 770.0)],
            focused: Some("0xtiled".to_owned()),
            pointer: Some((1300.0, 10.0)),
            output: None,
        }
    }

    #[test]
    fn a_dragged_rectangle_snaps_to_device_pixels_and_stays_to_be_adjusted() {
        let mut s = Selection::new(Mode::Region, Goal::Picture, screens(), scene());
        assert_eq!(s.press(10.3, 20.6), Outcome::Nothing);
        assert_eq!(s.motion(100.2, 50.9), Outcome::Redraw);
        assert!(s.dragging());
        assert_eq!(s.release(100.2, 50.9), Outcome::Redraw, "not taken on release: adjusted first");
        assert_eq!(s.region, Some(Area { x: 10.5, y: 20.5, width: 89.5, height: 30.5 }), "half pixels at scale 2");
        assert_eq!(s.confirm(), Some(Taken::Area(Area { x: 10.5, y: 20.5, width: 89.5, height: 30.5 })));
        // its right edge dragged: only that edge moves
        s.press(100.0, 30.0);
        s.motion(200.0, 300.0);
        s.release(200.0, 300.0);
        assert_eq!(s.region, Some(Area { x: 10.5, y: 20.5, width: 189.5, height: 30.5 }));
        // dragged from inside: it moves whole, and stays on the outputs
        s.press(50.0, 30.0);
        s.motion(-500.0, 30.0);
        s.release(-500.0, 30.0);
        assert_eq!(s.region.map(|r| (r.x, r.width)), Some((0.0, 189.5)));
    }

    #[test]
    fn on_a_fractional_output_points_snap_to_its_own_pixels() {
        let mut s = Selection::new(Mode::Region, Goal::Picture, screens(), scene());
        s.press(1290.1, 10.1);
        s.motion(1300.0, 20.0);
        let r = s.region.unwrap();
        // B's pixel edges are 1280 + k / 1.5
        for edge in [r.x, r.x + r.width] {
            let k = (edge - 1280.0) * 1.5;
            assert!((k - k.round()).abs() < 1e-9, "{edge} is on a device pixel edge");
        }
    }

    #[test]
    fn a_click_without_a_drag_makes_no_rectangle() {
        let mut s = Selection::new(Mode::Region, Goal::Picture, screens(), scene());
        s.press(10.0, 10.0);
        s.release(10.0, 10.0);
        assert_eq!(s.region, None);
        assert_eq!(s.confirm(), None);
    }

    #[test]
    fn space_switches_to_window_pick_where_a_click_takes_the_window_under_the_pointer() {
        let mut s = Selection::new(Mode::Region, Goal::Picture, screens(), scene());
        assert_eq!(s.toggle_window_pick(), Outcome::Redraw);
        assert_eq!(s.mode, Mode::Window);
        assert_eq!(s.motion(150.0, 150.0), Outcome::Redraw, "the window under the pointer is shown picked");
        assert_eq!(s.motion(151.0, 150.0), Outcome::Nothing, "the same window");
        s.press(150.0, 150.0);
        assert_eq!(
            s.release(150.0, 150.0),
            Outcome::Take(Taken::Window {
                address: "0xfloat".to_owned(),
                frame: Area { x: 100.0, y: 100.0, width: 200.0, height: 100.0 }
            })
        );
        s.toggle_window_pick();
        assert_eq!(s.mode, Mode::Region, "and back");
    }

    #[test]
    fn enter_in_window_mode_takes_the_focused_window_when_the_pointer_is_on_none() {
        let s = Selection::new(Mode::Window, Goal::Picture, screens(), scene());
        assert_eq!(
            s.confirm(),
            Some(Taken::Window {
                address: "0xtiled".to_owned(),
                frame: Area { x: 0.0, y: 30.0, width: 640.0, height: 770.0 }
            })
        );
    }

    #[test]
    fn a_lasso_is_taken_when_let_go_with_an_outline_and_a_line_is_not() {
        let mut s = Selection::new(Mode::Lasso, Goal::Picture, screens(), scene());
        s.press(10.0, 10.0);
        s.motion(10.1, 10.1); // under a device pixel: not a point
        s.motion(50.0, 10.0);
        s.motion(50.0, 50.0);
        assert_eq!(s.lasso.len(), 3);
        assert_eq!(
            s.release(10.0, 50.0),
            Outcome::Take(Taken::Lasso(vec![(10.0, 10.0), (50.0, 10.0), (50.0, 50.0), (10.0, 50.0)]))
        );
        s.press(10.0, 10.0);
        s.motion(20.0, 10.0);
        assert_eq!(s.release(30.0, 10.0), Outcome::Redraw, "a straight line encloses nothing");
    }

    #[test]
    fn a_whole_screen_capture_takes_the_output_under_the_pointer_or_all_of_them() {
        let mut s = Selection::new(Mode::Screen, Goal::Picture, screens(), scene());
        assert_eq!(s.confirm(), Some(Taken::Screen("B".to_owned())), "the pointer is on B");
        s.press(10.0, 10.0);
        assert_eq!(
            s.release(10.0, 10.0),
            Outcome::Take(Taken::Screen("A".to_owned())),
            "a click takes the one clicked"
        );
        s.all_screens = true;
        assert_eq!(s.confirm(), Some(Taken::AllScreens));
        s.goal = Goal::Video;
        assert_eq!(s.confirm(), Some(Taken::Screen("A".to_owned())), "a recording is of one output");
    }
}
