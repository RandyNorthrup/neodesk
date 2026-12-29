// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The bar's tooltips: Waybar's GTK 3 tooltip, its look, timing and placement, for the items and the previews
//! (`neodesk.bar.tooltip`).
//!
//! Look (the owner's style.css over GTK 3's tooltip window, measured on Waybar itself): frosted rose gold glass with a
//! 1 px border and 14 px corners; text #e0bfb8 in DejaVu Sans 12 px with Adwaita's `text-shadow: 0 1px black`,
//! wrapping at 70 characters (GTK 3's tooltip label). Hyprland blurs behind it (`backdrop-filter`).
//!
//! Timing (gtktooltip.c, GTK 3.24): a tooltip shows once the pointer has rested on its widget for [`HOVER_MS`]; any
//! motion restarts the wait. While browsing (a tooltip is up, or one hid less than [`BROWSE_DISABLE_MS`] ago) the
//! wait is [`BROWSE_MS`]. Leaving the widget or pressing a button hides it. The browsing state is shared by every bar
//! ([`Browse`]); each bar has its own window for it, on its monitor.
//!
//! No tooltip shows while a flyout is on screen, as with the Python bar, whose flyouts cover the bar. The native
//! flyouts leave the bar uncovered (one click swaps them), so the pointer still reaches the items: hovering one, or
//! the pointer crossing that swapping flyouts sends to the item just clicked, armed its tooltip, which then showed,
//! a top-layer surface, through the new flyout's frosted glass (an overlay surface). Every flyout opens from a click
//! on the bar, which hides the tooltip first, or from a choice in a flyout already open.
//!
//! Placement (`gtk_tooltip_position`): the widget grown by 4 px is the anchor; the tooltip hangs from its bottom,
//! centred under it but never more than 32 px from the pointer, and slides sideways to stay on the monitor.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib, graphene};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};

use crate::flyouts::frame;
use crate::label::{BarLabel, Shadow};
use crate::{layer, theming};

/// How long the pointer rests before a tooltip shows.
pub const HOVER_MS: u64 = 500;
/// The wait while browsing.
pub const BROWSE_MS: u64 = 60;
/// How long browsing lasts after a tooltip hides.
pub const BROWSE_DISABLE_MS: u64 = 500;
/// The widget is grown by MAX (4, cursor size - 32): 4 px for cursors up to 36 px.
const ANCHOR_PADDING_PX: i32 = 4;
const CURSOR_ALLOWANCE_PX: i32 = 32;
/// GTK 3's Wayland cursor size when none is set.
const DEFAULT_CURSOR_PX: i32 = 32;
/// How far the tooltip's centre may be from the pointer.
const MAX_POINTER_DISTANCE_PX: i32 = 32;
/// GTK 3's tooltip label wraps beyond this.
pub const MAX_WIDTH_CHARS: i32 = 70;
/// The tooltip window's layer namespace and CSS class.
pub const NAMESPACE: &str = "neodesk-bar-tooltip";
/// The glass frame's CSS class.
pub const FRAME: &str = "bar-tooltip";
const CSS: &str = "
window.neodesk-bar-tooltip { background: transparent; }
.bar-tooltip {
  background: linear-gradient(170deg, rgba(74, 44, 51, 0.94) 0%, rgba(20, 12, 14, 0.95) 45%,
                                      rgba(13, 8, 9, 0.97) 100%);
  border: 1px solid rgba(224, 191, 184, 0.36); border-radius: 14px; padding: 9px;
  box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);
  backdrop-filter: blur(22px);
}
.bar-tooltip > label { font-size: 12px; color: #e0bfb8; padding: 4px; }
";

/// What to show now (None: nothing, as a false query-tooltip).
pub type Query = Rc<dyn Fn() -> Option<gtk4::Widget>>;

/// GTK 3's browse mode, one per display: after a tooltip, the next one shows after [`BROWSE_MS`].
#[derive(Default)]
pub struct Browse {
    browsing: Cell<bool>,
    expiry: RefCell<Option<glib::SourceId>>,
}

impl Browse {
    /// How long the pointer must rest before a tooltip shows.
    #[must_use]
    pub fn wait(&self) -> Duration {
        Duration::from_millis(if self.browsing.get() { BROWSE_MS } else { HOVER_MS })
    }

    /// A tooltip is up: browsing until [`BROWSE_DISABLE_MS`] after it hides.
    pub fn shown(&self) {
        self.browsing.set(true);
        if let Some(source) = self.expiry.borrow_mut().take() {
            source.remove();
        }
    }

    /// A tooltip hid: browsing ends [`BROWSE_DISABLE_MS`] from now, unless another shows first.
    pub fn hidden(self: &Rc<Self>) {
        if self.expiry.borrow().is_some() {
            return;
        }
        let this = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(Duration::from_millis(BROWSE_DISABLE_MS), move || {
            if let Some(this) = this.upgrade() {
                this.expiry.borrow_mut().take();
                this.browsing.set(false);
            }
        });
        self.expiry.replace(Some(source));
    }
}

/// Where a tooltip goes: its left edge on the bar, and its gap under the bar's reserved space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Left margin on the monitor.
    pub left: i32,
    /// Top margin under the bar.
    pub top: i32,
}

/// Python's `round` (halves to even) of a coordinate.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn py_round(value: f64) -> i32 {
    value.round_ties_even() as i32
}

/// GTK 3's `gtk_tooltip_position` for a tooltip of `size` over `widget` (x, y, width, height in bar coordinates).
///
/// `bar` is the bar's width and height; the tooltip's top is given below the bar, which reserves its height.
/// `padding` grows the widget into the anchor. The bar's items are 30 px tall, so the anchor is never taller than
/// GTK 3's 56 px limit, past which it would hang from the pointer instead.
#[must_use]
pub fn placement(widget: [f64; 4], pointer_x: f64, size: (i32, i32), bar: (i32, i32), padding: i32) -> Placement {
    let [wx, wy, ww, wh] = widget;
    let x = py_round(wx) - padding;
    let width = py_round(ww) + 2 * padding;
    let bottom = py_round(wy + wh) + padding;
    let centre = x + width.div_euclid(2);
    let distance = py_round(pointer_x) - centre;
    let offset = if distance > MAX_POINTER_DISTANCE_PX {
        distance - MAX_POINTER_DISTANCE_PX
    } else if distance < -MAX_POINTER_DISTANCE_PX {
        distance + MAX_POINTER_DISTANCE_PX
    } else {
        0
    };
    let (tooltip_width, _height) = size;
    let (bar_width, bar_height) = bar;
    let left = centre + offset - tooltip_width.div_euclid(2); // the compositor centres the popup on the anchor point
    Placement { left: left.min(bar_width - tooltip_width).max(0), top: bottom - bar_height }
}

/// Left-aligned placement directly below `widget` (used for wide workspace preview flyouts so workspaces 1–5
/// open underneath their own button rather than all clamping to the left screen edge).
#[must_use]
pub fn placement_under(widget: [f64; 4], size: (i32, i32), bar: (i32, i32), padding: i32) -> Placement {
    let [wx, wy, _ww, wh] = widget;
    let bottom = py_round(wy + wh) + padding;
    let (tooltip_width, _height) = size;
    let (bar_width, bar_height) = bar;
    let left = py_round(wx).min((bar_width - tooltip_width).max(0)).max(0);
    Placement { left, top: bottom - bar_height }
}

/// GTK 3's anchor padding for the cursor size set: MAX (4, size - 32).
#[must_use]
pub fn anchor_padding(settings: &gtk4::Settings) -> i32 {
    let size = settings.gtk_cursor_theme_size();
    let size = if size == 0 { DEFAULT_CURSOR_PX } else { size };
    ANCHOR_PADDING_PX.max(size - CURSOR_ALLOWANCE_PX)
}

/// A widget's bounds in `target` (zeros when they cannot be computed).
#[must_use]
pub fn bounds_in(widget: &impl IsA<gtk4::Widget>, target: &impl IsA<gtk4::Widget>) -> [f64; 4] {
    widget.compute_bounds(target).map_or([0.0; 4], |rect| {
        [f64::from(rect.x()), f64::from(rect.y()), f64::from(rect.width()), f64::from(rect.height())]
    })
}

struct Inner {
    bar: gtk4::Window,
    browse: Rc<Browse>,
    window: gtk4::Window,
    frame: gtk4::Box,
    label: BarLabel,
    owner: RefCell<Option<gtk4::Widget>>,
    suppressed: RefCell<Option<gtk4::Widget>>,
    waiting: RefCell<Option<(gtk4::Widget, Query, bool)>>,
    align_left: Cell<bool>,
    pointer_x: Cell<f64>,
    timer: RefCell<Option<glib::SourceId>>,
}

/// A bar's tooltip window: one at a time, for whichever item or button the pointer rests on.
#[derive(Clone)]
pub struct Tooltip(Rc<Inner>);

impl Tooltip {
    /// A hidden tooltip for the bar `bar` on `monitor`.
    #[must_use]
    pub fn new(monitor: &gdk::Monitor, bar: &gtk4::Window, browse: Rc<Browse>) -> Self {
        let window = gtk4::Window::builder().title("Tooltip").decorated(false).build();
        window.add_css_class(NAMESPACE);
        layer::init(&window, NAMESPACE, Layer::Top, KeyboardMode::None);
        layer::set_monitor(&window, monitor);
        window.set_can_target(false); // the pointer stays with the bar under it
        let frame = gtk4::Box::builder().css_classes([FRAME]).build();
        window.set_child(Some(&frame));
        let shadow = Shadow { color: gdk::RGBA::new(0.0, 0.0, 0.0, 1.0), dx: 0.0, dy: 1.0 };
        Self(Rc::new(Inner {
            bar: bar.clone(),
            browse,
            window,
            frame,
            label: BarLabel::wrapping(shadow, MAX_WIDTH_CHARS),
            owner: RefCell::new(None),
            suppressed: RefCell::new(None),
            waiting: RefCell::new(None),
            align_left: Cell::new(false),
            pointer_x: Cell::new(0.0),
            timer: RefCell::new(None),
        }))
    }

    /// The tooltip's window.
    #[must_use]
    pub fn window(&self) -> &gtk4::Window {
        &self.0.window
    }

    /// The tooltip's text label.
    #[must_use]
    pub fn label(&self) -> &BarLabel {
        &self.0.label
    }

    /// The widget whose tooltip is on screen.
    #[must_use]
    pub fn owner(&self) -> Option<gtk4::Widget> {
        self.0.owner.borrow().clone()
    }

    /// What the tooltip shows (None while hidden).
    #[must_use]
    pub fn content(&self) -> Option<gtk4::Widget> {
        if self.0.owner.borrow().is_some() { self.0.frame.first_child() } else { None }
    }

    /// The tooltip's label showing `shown`, or None for no tooltip (Waybar's empty tooltip).
    #[must_use]
    pub fn text(&self, shown: &str) -> Option<gtk4::Widget> {
        if shown.is_empty() {
            return None;
        }
        self.0.label.set_label(shown);
        Some(self.0.label.clone().upcast())
    }

    /// The pointer entered or moved on `widget` (at `x` in it): (re)start the wait for its tooltip.
    pub fn hover(&self, widget: &gtk4::Widget, x: f64, query: Query) {
        self.hover_with_align(widget, x, query, false);
    }

    /// Like [`Tooltip::hover`], but aligns the flyout's left edge directly below `widget` (for workspace previews).
    pub fn hover_under(&self, widget: &gtk4::Widget, x: f64, query: Query) {
        self.hover_with_align(widget, x, query, true);
    }

    fn hover_with_align(&self, widget: &gtk4::Widget, x: f64, query: Query, align_left: bool) {
        if self.0.suppressed.borrow().as_ref() == Some(widget) {
            return;
        }
        self.0.suppressed.replace(None);
        #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
        let point = widget.compute_point(&self.0.bar, &graphene::Point::new(x as f32, 0.0));
        self.0.pointer_x.set(point.map_or(x, |p| f64::from(p.x())));
        if self.0.owner.borrow().as_ref() == Some(widget) {
            return;
        }
        self.hide();
        self.cancel();
        self.0.waiting.replace(Some((widget.clone(), query, align_left)));
        let this = Rc::downgrade(&self.0);
        let source = glib::timeout_add_local_once(self.0.browse.wait(), move || {
            if let Some(inner) = this.upgrade() {
                Tooltip(inner).due();
            }
        });
        self.0.timer.replace(Some(source));
    }

    /// Hide the tooltip on a click on `widget` and suppress re-arming it for `widget` until the pointer leaves it
    /// (unmapping a layer-shell tooltip can deliver a synthetic pointer crossing on the clicked widget while browse
    /// mode is still active, which would otherwise pop the tooltip back up after [`BROWSE_MS`]).
    pub fn dismiss(&self, widget: &gtk4::Widget) {
        self.0.suppressed.replace(Some(widget.clone()));
        self.hide();
    }

    /// The pointer left `widget`: no tooltip for it.
    pub fn leave(&self, widget: &gtk4::Widget) {
        if self.0.suppressed.borrow().as_ref() == Some(widget) {
            self.0.suppressed.replace(None);
        }
        let waiting_for = self.0.waiting.borrow().as_ref().map(|(w, _, _)| w.clone());
        if waiting_for.as_ref() == Some(widget) {
            self.cancel();
        }
        if self.0.owner.borrow().as_ref() == Some(widget) {
            self.hide();
        }
    }

    /// Take the tooltip away (and stop waiting for one), as a button press or leaving did in GTK 3.
    pub fn hide(&self) {
        self.cancel();
        if self.0.owner.borrow_mut().take().is_none() {
            return;
        }
        self.0.window.set_visible(false);
        self.0.browse.hidden();
    }

    /// Immediately show a pending workspace-aligned tooltip (e.g. when `Shift` is pressed while hovering a workspace).
    pub fn flush_pending_under(&self) {
        let is_under = self.0.waiting.borrow().as_ref().is_some_and(|(_, _, align_left)| *align_left);
        if is_under {
            if let Some(source) = self.0.timer.borrow_mut().take() {
                source.remove();
            }
            self.due();
        }
    }

    /// Re-measure and reposition an already visible tooltip after its content changed size.
    pub fn resize_to_content(&self) {
        let Some(widget) = self.0.owner.borrow().clone() else { return };
        let Some(content) = self.content() else { return };
        self.show(&widget, &content, self.0.align_left.get());
    }

    /// `widget`'s tooltip changed: show the new one at once if it is up (Waybar's live tooltips).
    pub fn refresh(&self, widget: &gtk4::Widget, query: &Query) {
        if self.0.owner.borrow().as_ref() != Some(widget) {
            return;
        }
        match query() {
            Some(content) => self.show(widget, &content, self.0.align_left.get()),
            None => self.hide(),
        }
    }

    /// Remove the tooltip (its bar is going away).
    pub fn close(&self) {
        self.cancel();
        self.0.window.destroy();
    }

    fn cancel(&self) {
        self.0.waiting.replace(None);
        if let Some(source) = self.0.timer.borrow_mut().take() {
            source.remove();
        }
    }

    fn due(&self) {
        self.0.timer.borrow_mut().take();
        let waiting = self.0.waiting.borrow_mut().take();
        if let Some((widget, query, align_left)) = waiting
            && !frame::any_open() // none while a flyout is on screen
            && let Some(content) = query()
        {
            self.show(&widget, &content, align_left);
        }
    }

    fn show(&self, widget: &gtk4::Widget, content: &gtk4::Widget, align_left: bool) {
        let inner = &self.0;
        inner.align_left.set(align_left);
        if inner.frame.first_child().as_ref() != Some(content) {
            while let Some(child) = inner.frame.first_child() {
                inner.frame.remove(&child);
            }
            inner.frame.append(content);
        }
        inner.owner.replace(Some(widget.clone()));
        inner.browse.shown();
        let (_minimum, natural) = inner.frame.preferred_size();
        let size = (natural.width(), natural.height());
        let bounds = bounds_in(widget, &inner.bar);
        let bar = (inner.bar.width(), inner.bar.height());
        let padding = anchor_padding(&inner.bar.settings());
        let at = if align_left {
            placement_under(bounds, size, bar, padding)
        } else {
            placement(bounds, inner.pointer_x.get(), size, bar, padding)
        };
        layer::anchor(&inner.window, &[Edge::Top, Edge::Left], &[(Edge::Top, at.top), (Edge::Left, at.left)]);
        inner.window.set_size_request(size.0, size.1);
        inner.window.set_default_size(size.0, size.1); // a shorter text shrinks the tooltip
        inner.window.queue_resize();
        inner.window.present();
    }
}

/// The tooltip's look (the Waybar tooltip's frosted glass), in the bar's theme.
pub fn install_css(display: &gdk::Display) {
    theming::install(display, "tooltip", CSS, theming::ABOVE_APPLICATION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_hangs_under_its_item_within_32_px_of_the_pointer() {
        // An item at x 100, 60 wide (anchor 96..164, centre 130); the pointer 80 px left of the centre: the
        // tooltip's centre is moved to 32 px from it.
        let at = placement([100.0, 0.0, 60.0, 30.0], 50.0, (80, 30), (1280, 30), 4);
        assert_eq!(at, Placement { left: 130 - 48 - 40, top: 4 });
        assert_eq!(placement([100.0, 0.0, 60.0, 30.0], 110.0, (80, 30), (1280, 30), 4).left, 90);
        // Near the right edge it slides back onto the monitor.
        assert_eq!(placement([1250.0, 0.0, 30.0, 30.0], 1260.0, (200, 30), (1280, 30), 4).left, 1080);
        assert_eq!(py_round(2.5), 2);
        // Wide workspace previews align cleanly under each workspace button rather than all clamping to 0.
        assert_eq!(placement_under([10.0, 0.0, 26.0, 30.0], (340, 220), (1280, 30), 4).left, 10);
        assert_eq!(placement_under([40.0, 0.0, 26.0, 30.0], (340, 220), (1280, 30), 4).left, 40);
        assert_eq!(placement_under([70.0, 0.0, 26.0, 30.0], (340, 220), (1280, 30), 4).left, 70);
        assert_eq!(placement_under([1100.0, 0.0, 26.0, 30.0], (340, 220), (1280, 30), 4).left, 940);
    }
}
