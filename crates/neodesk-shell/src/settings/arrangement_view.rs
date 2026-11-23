//! The drag-to-place drawing of the screens (Display > Arrangement; `neodesk.settings.arrangement_view`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::arrangement::{self, HEIGHT_PX, WIDTH_PX, fit};
use super::controls::Screen;

const FILL: f64 = 0.18;
const EDGE: f64 = 0.7;
const LABEL_PX: f64 = 6.0;

/// Told the name and new top-left corner of a screen that was dropped somewhere new.
pub type Moved = Rc<dyn Fn(String, i64, i64)>;

#[derive(Default)]
struct State {
    screens: Vec<Screen>,
    /// The screen picked up, as it was.
    picked: Option<Screen>,
    /// The screen being dragged, at its current drag position.
    dragging: Option<Screen>,
}

/// Draws the screens; a dragged screen snaps to another's edge and is reported through `moved`.
#[derive(Clone)]
pub struct ArrangementView {
    area: gtk::DrawingArea,
    state: Rc<RefCell<State>>,
}

impl ArrangementView {
    /// Build the drawing.
    #[must_use]
    pub fn new(moved: Moved) -> Self {
        let area =
            gtk::DrawingArea::builder().content_width(WIDTH_PX).content_height(HEIGHT_PX).focusable(true).build();
        let view = Self { area, state: Rc::default() };
        let state = Rc::clone(&view.state);
        view.area.set_draw_func(move |_, cr, _, _| draw(&state.borrow(), cr));
        let drag = gtk::GestureDrag::new();
        let state = Rc::clone(&view.state);
        drag.connect_drag_begin(move |_, px, py| pressed(&mut state.borrow_mut(), px, py));
        let (state, area) = (Rc::clone(&view.state), view.area.clone());
        drag.connect_drag_update(move |_, dx, dy| {
            if dragged(&mut state.borrow_mut(), dx, dy) {
                area.queue_draw();
            }
        });
        let (state, area) = (Rc::clone(&view.state), view.area.clone());
        drag.connect_drag_end(move |_, _, _| {
            let dropped = dropped(&mut state.borrow_mut());
            if let Some((name, x, y)) = dropped {
                moved(name, x, y);
            }
            area.queue_draw();
        });
        view.area.add_controller(drag);
        view
    }

    /// The drawing's widget.
    #[must_use]
    pub fn area(&self) -> &gtk::DrawingArea {
        &self.area
    }

    /// Show `screens` (read again).
    pub fn refresh(&self, screens: Vec<Screen>) {
        self.state.borrow_mut().screens = screens;
        self.area.queue_draw();
    }
}

#[allow(clippy::cast_precision_loss)] // logical pixels, far below 2^52
fn draw(state: &State, cr: &gtk::cairo::Context) {
    let view = fit(&state.screens);
    for screen in &state.screens {
        let shown = state.dragging.as_ref().filter(|d| d.name == screen.name).unwrap_or(screen);
        let (x, y) = view.to_view(shown.x as f64, shown.y as f64);
        cr.rectangle(x, y, screen.width as f64 * view.scale, screen.height as f64 * view.scale);
        cr.set_source_rgba(1.0, 1.0, 1.0, FILL);
        let _ = cr.fill_preserve(); // a failed cairo context draws nothing, as in the Python view
        cr.set_source_rgba(1.0, 1.0, 1.0, EDGE);
        let _ = cr.stroke();
        cr.move_to(x + LABEL_PX, y + 2.0 * LABEL_PX);
        let _ = cr.show_text(&screen.name);
    }
}

/// Pick up the screen under the pointer (the last one drawn there, as the Python view's loop left it).
#[allow(clippy::cast_precision_loss)] // logical pixels
fn pressed(state: &mut State, px: f64, py: f64) {
    let view = fit(&state.screens);
    for screen in &state.screens {
        let (x, y) = view.to_view(screen.x as f64, screen.y as f64);
        if x <= px
            && px <= x + screen.width as f64 * view.scale
            && y <= py
            && py <= y + screen.height as f64 * view.scale
        {
            state.picked = Some(screen.clone());
            state.dragging = Some(screen.clone());
        }
    }
}

/// Follow the pointer; whether anything moved.
#[allow(clippy::cast_possible_truncation)] // logical pixels
fn dragged(state: &mut State, dx: f64, dy: f64) -> bool {
    let (Some(_), Some(picked)) = (&state.dragging, &state.picked) else { return false };
    let scale = fit(&state.screens).scale;
    #[allow(clippy::cast_precision_loss)]
    let at = |origin: i64, delta: f64| (origin as f64 + delta / scale).round_ties_even() as i64;
    state.dragging =
        Some(Screen { name: picked.name.clone(), x: at(picked.x, dx), y: at(picked.y, dy), ..picked.clone() });
    true
}

/// Snap the dragged screen into place: its name and new corner, if it moved.
fn dropped(state: &mut State) -> Option<(String, i64, i64)> {
    let dropped = state.dragging.take()?;
    let others: Vec<Screen> = state.screens.iter().filter(|s| s.name != dropped.name).cloned().collect();
    let (x, y) = arrangement::snap(&dropped, dropped.x, dropped.y, &others);
    let picked = state.picked.as_ref()?;
    ((x, y) != (picked.x, picked.y)).then(|| (dropped.name.clone(), x, y))
}
