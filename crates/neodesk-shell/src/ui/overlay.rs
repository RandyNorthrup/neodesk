// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A centred glass sheet over the whole screen (the launcher; the prompt is built the same way).
//!
//! The surface is a full-screen overlay layer with exclusive keyboard focus: it sees every click, so a click outside
//! the sheet closes it, as do Esc and the window losing focus. Pointer input follows keyboard focus on Hyprland, so
//! an exclusive full-screen layer is what makes "click outside to close" reliable. A surface whose child fills the
//! screen (the window switcher) says itself which clicks are on the background ([`Overlay::set_outside`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};

use super::{a11y, layer, style};

const ANIM_CSS: &str = "
.neodesk-overlay-content { transition: opacity 140ms cubic-bezier(0.16, 1, 0.3, 1); }
.neodesk-overlay-content.neodesk-enter { opacity: 0.72; }
";

/// A full-screen layer with one centred child; [`Overlay::open`]/[`Overlay::close`] show and hide it.
#[derive(Clone)]
pub struct Overlay {
    inner: Rc<Inner>,
}

/// A surface and what makes it go away.
type Leave = (glib::WeakRef<gtk::Window>, Rc<dyn Fn()>);

thread_local! {
    /// The surfaces that close when the user goes on to another window ([`leave_on_switching`]), and how.
    static LEAVE_ON_SWITCHING: RefCell<Vec<Leave>> = const { RefCell::new(Vec::new()) };
}

/// Have `leave` called when the user goes on to another window with `Alt+Tab` while `window` is on the screen.
///
/// A surface that has the keyboard to itself doesn't notice that: the compositor gives it the keyboard back.
pub fn leave_on_switching(window: &gtk::Window, leave: impl Fn() + 'static) {
    stay_on_switching(window);
    LEAVE_ON_SWITCHING.with_borrow_mut(|surfaces| surfaces.push((window.downgrade(), Rc::new(leave))));
}

/// Close `window` when the user goes on to another window with `Alt+Tab` ([`leave_on_switching`]).
pub fn close_on_switching(window: &gtk::Window) {
    let weak = window.downgrade();
    leave_on_switching(window, move || {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
}

/// Keep `window` when the user goes on to another window.
pub fn stay_on_switching(window: &gtk::Window) {
    LEAVE_ON_SWITCHING.with_borrow_mut(|surfaces| surfaces.retain(|(w, _)| w.upgrade().is_some_and(|w| w != *window)));
}

/// The user goes on to another window: close what they leave behind.
pub fn leave_for_switching() {
    let on_screen: Vec<Rc<dyn Fn()>> = LEAVE_ON_SWITCHING.with_borrow(|surfaces| {
        surfaces
            .iter()
            .filter(|(window, _)| window.upgrade().is_some_and(|w| w.is_visible()))
            .map(|(_, leave)| Rc::clone(leave))
            .collect()
    });
    for leave in on_screen {
        leave();
    }
}

/// Whether a click at (x, y) in the window is on the background.
type Outside = Box<dyn Fn(f64, f64) -> bool>;

struct Inner {
    window: gtk::Window,
    content: gtk::Box,
    sizer: gtk::DrawingArea,
    on_closed: RefCell<Option<Box<dyn Fn()>>>,
    outside: RefCell<Option<Outside>>,
    close_on_focus_loss: Cell<bool>,
    animated: Cell<bool>,
    was_active: Cell<bool>,
    shown_target: RefCell<Option<layer::ActiveTarget>>,
    _anim_provider: gtk::CssProvider,
}

impl Overlay {
    /// Create (not show) the overlay; `title` is its accessible name.
    #[must_use]
    pub fn new(namespace: &str, title: &str, scrim: bool) -> Self {
        let window = gtk::Window::builder().title(title).build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, namespace, Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);
        let backdrop = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        if scrim {
            backdrop.add_css_class("neodesk-scrim");
        }
        let sizer = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::None)
            .build();
        backdrop.append(&sizer);
        let anim_provider = style::add_provider(ANIM_CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let content = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        content.add_css_class("neodesk-overlay-content");
        let stack = gtk::Overlay::builder().child(&backdrop).build();
        stack.add_overlay(&content);
        window.set_child(Some(&stack));
        a11y::name(&window, title, None);
        let inner = Rc::new(Inner {
            window,
            content,
            sizer,
            on_closed: RefCell::new(None),
            outside: RefCell::new(None),
            close_on_focus_loss: Cell::new(true),
            animated: Cell::new(false),
            was_active: Cell::new(false),
            shown_target: RefCell::new(None),
            _anim_provider: anim_provider,
        });
        let overlay = Self { inner };
        overlay.connect();
        overlay
    }

    fn connect(&self) {
        let window = &self.inner.window;
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape
                && let Some(inner) = weak.upgrade()
            {
                Self { inner }.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.inner);
        click.connect_released(move |gesture, _, x, y| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.clicked(gesture, x, y);
            }
        });
        window.add_controller(click);
        let weak = Rc::downgrade(&self.inner);
        window.connect_is_active_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.focus_changed();
            }
        });
        close_on_switching(window);
        let weak = Rc::downgrade(&self.inner);
        window.connect_close_request(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.close();
            }
            glib::Propagation::Stop // keep the window for the next open
        });
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Observe the overlay's true full-screen logical viewport size `(width, height)`, unaffected by the centred
    /// child sheet's own minimum-size request, so sheets can shrink and reflow cleanly on portrait, rotated, and
    /// `HiDPI` monitors without layout feedback deadlocks.
    pub fn connect_viewport_resize(&self, on_resize: impl Fn(i32, i32) + 'static) {
        let last = Cell::new((0_i32, 0_i32));
        self.inner.sizer.connect_resize(move |_, w, h| {
            if w > 0 && h > 0 && last.get() != (w, h) {
                last.set((w, h));
                on_resize(w, h);
            }
        });
    }

    /// Called each time the overlay closes.
    pub fn set_on_closed(&self, on_closed: impl Fn() + 'static) {
        *self.inner.on_closed.borrow_mut() = Some(Box::new(on_closed));
    }

    /// Keep the overlay open when another surface takes the keyboard (or close it, the default).
    pub fn set_close_on_focus_loss(&self, close: bool) {
        self.inner.close_on_focus_loss.set(close);
    }

    /// Wire standard Escape (`stop-search`) handling onto an overlay's [`gtk::SearchEntry`] (`#172`):
    /// pressing Esc clears non-empty text first, and closes the overlay when the field is already empty.
    pub fn bind_search(&self, entry: &gtk::SearchEntry) {
        let overlay = self.clone();
        entry.connect_stop_search(move |search| {
            if search.text().is_empty() {
                overlay.close();
            } else {
                search.set_text("");
            }
        });
    }

    /// Enable or disable the 140 ms ease-out open transition (`animations = "full"`).
    pub fn set_animated(&self, animated: bool) {
        self.inner.animated.set(animated);
        if !animated {
            self.inner.content.remove_css_class("neodesk-enter");
        }
    }

    /// Replace "outside the child" as the test of which clicks (x, y in the window) close the overlay.
    pub fn set_outside(&self, outside: impl Fn(f64, f64) -> bool + 'static) {
        *self.inner.outside.borrow_mut() = Some(Box::new(outside));
    }

    /// Let the child fill the whole screen instead of centring it at its own size.
    pub fn fill(&self) {
        self.inner.content.set_halign(gtk::Align::Fill);
        self.inner.content.set_valign(gtk::Align::Fill);
    }

    /// Take the keyboard exclusively (the default) or not at all (a preview that only shows).
    pub fn set_keyboard(&self, keyboard: KeyboardMode) {
        layer::set_keyboard(&self.inner.window, keyboard);
    }

    /// Put the child `margin_px` below the top edge instead of centring it (the launcher's search pill).
    pub fn place_at_top(&self, margin_px: i32) {
        self.inner.content.set_valign(gtk::Align::Start);
        self.inner.content.set_margin_top(margin_px);
    }

    /// Put `child` (normally a glass sheet) in the centre.
    pub fn set_child(&self, child: &impl IsA<gtk::Widget>) {
        while let Some(old) = self.inner.content.first_child() {
            self.inner.content.remove(&old);
        }
        self.inner.content.append(child);
    }

    /// Whether the overlay is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.window.is_visible()
    }

    /// Whether the overlay is open, but on a different monitor or workspace than the currently active one.
    #[must_use]
    pub fn is_open_on_other_target(&self) -> bool {
        if !self.is_open() {
            return false;
        }
        let now = layer::active_target();
        layer::should_relocate(self.inner.shown_target.borrow().as_ref(), &now)
    }

    /// Show the overlay on the currently active monitor/workspace and take the keyboard.
    pub fn open(&self) {
        self.inner.was_active.set(false);
        layer::place_on_active_target(&self.inner.window, &mut self.inner.shown_target.borrow_mut());
        if self.inner.animated.get() {
            self.inner.content.add_css_class("neodesk-enter");
            let content = self.inner.content.clone();
            glib::idle_add_local_once(move || content.remove_css_class("neodesk-enter"));
        } else {
            self.inner.content.remove_css_class("neodesk-enter");
        }
        self.inner.window.present();
    }

    /// Hide the overlay (it can be opened again).
    pub fn close(&self) {
        *self.inner.shown_target.borrow_mut() = None;
        if !self.inner.window.is_visible() {
            return;
        }
        self.inner.window.set_visible(false);
        if let Some(on_closed) = self.inner.on_closed.borrow().as_ref() {
            on_closed();
        }
    }

    /// Open when closed (or move onto the active monitor/workspace if already open elsewhere); close when open here.
    pub fn toggle(&self) {
        if self.is_open() && !self.is_open_on_other_target() {
            self.close();
        } else {
            self.open();
        }
    }

    fn clicked(&self, gesture: &gtk::GestureClick, x: f64, y: f64) {
        let outside = self.inner.outside.borrow().as_ref().map(|outside| outside(x, y));
        if let Some(outside) = outside {
            if outside {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                self.close();
            }
            return;
        }
        let Some(child) = self.inner.content.first_child() else {
            self.close();
            return;
        };
        #[allow(clippy::cast_possible_truncation)] // pointer positions in logical pixels
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let inside = child.compute_bounds(&self.inner.window).is_some_and(|bounds| bounds.contains_point(&point));
        if !inside {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            self.close();
        }
    }

    fn focus_changed(&self) {
        let window = &self.inner.window;
        if window.is_active() {
            self.inner.was_active.set(true);
            // Redraw the focused text field when the overlay becomes active so non-blinking carets render immediately.
            if let Some(focused) = GtkWindowExt::focus(window) {
                focused.queue_draw();
            }
        } else if self.inner.close_on_focus_loss.get() && self.inner.was_active.get() {
            // Focus went elsewhere (another window, a click on the desktop): close, once the events that came with
            // the loss are handled. A compositor that re-focuses the surface (Sway does when layers are arranged)
            // sends the leave and the enter together, and the overlay closed on the leave (fixed in both).
            let weak = Rc::downgrade(&self.inner);
            glib::idle_add_local_once(move || {
                if let Some(inner) = weak.upgrade() {
                    Self { inner }.focus_lost();
                }
            });
        }
    }

    fn focus_lost(&self) {
        let window = &self.inner.window;
        // Opening one of our own menus also moves focus, into the menu: that must not close the overlay.
        if window.is_visible() && !window.is_active() && self.inner.was_active.get() && !popover_open(window) {
            self.close();
        }
    }
}

/// Whether a popover (a menu) inside `widget` is showing.
#[must_use]
pub fn popover_open(widget: &impl IsA<gtk::Widget>) -> bool {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if (current.is::<gtk::Popover>() && current.is_visible()) || popover_open(&current) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}
