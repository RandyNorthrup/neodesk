// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The frozen screen: one layer surface per output over everything (the bar too), each showing its output's picture
//! from the moment of the key pixel for pixel, with the selection drawn over it in the theme's colours.
//!
//! A drag that starts on one output and goes onto another stays with the surface it started on (the compositor
//! keeps sending it the pointer), so a selection can span outputs; each surface draws its part of it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};
use gtk4_layer_shell::{KeyboardMode, Layer};

use super::pixels::{Area, Screen, scale_for, size_at};
use super::select::{Goal, Mode, Outcome, Selection, Taken};
use super::toolbar::Toolbar;
use crate::ui::overlay::leave_on_switching;
use crate::ui::{a11y, layer};

/// The layer namespace (Hyprland rules can name it).
pub const NAMESPACE: &str = "neodesk-screenshot";
/// The surfaces' accessible name.
pub const TITLE: &str = "Screenshot";
/// The size label's and the buttons' distance from the selection.
const CHROME_GAP: f64 = 10.0;
/// The selection's outline, logical pixels (drawn outside it: the selected pixels stay as they are).
const OUTLINE: f32 = 1.0;
/// A handle's radius, logical pixels.
const HANDLE_RADIUS: f32 = 4.5;
/// A selection smaller than this (logical pixels) shows no handles on its sides.
const SIDE_HANDLES_MIN: f64 = 40.0;
/// The lasso's line, logical pixels.
const LASSO_WIDTH: f32 = 2.0;
/// Darkening around a selection.
const SCRIM_ALPHA: f32 = 0.35;
/// A picked window's or screen's tint.
const TINT_ALPHA: f32 = 0.22;
/// The toolbar's distance from the bottom of the screen: above the resting orb and its glow (52 logical pixels), so
/// no panel covers it.
const TOOLBAR_MARGIN: i32 = 72;

const CSS: &str = "
window.neodesk-screenshot { background: transparent; }
.neodesk-screenshot-chrome { border-radius: 999px; padding: 4px 12px; }
.neodesk-screenshot-chrome label { font-feature-settings: \"tnum\"; font-size: 12px; }
.neodesk-glass.neodesk-screenshot-chrome button { border-radius: 999px; padding: 2px 14px; min-height: 0; }
";

/// The theme's colours the selection is drawn in.
#[derive(Clone, Copy, Debug)]
pub struct Colours {
    /// The selection's outline, handles and tints.
    pub accent: gdk::RGBA,
    /// The handles' rim.
    pub light: gdk::RGBA,
}

impl Colours {
    /// The current theme's (Rose Gold's before any theme is set).
    #[must_use]
    pub fn of_theme() -> Self {
        let theme = neodesk_services::theming::current().or_else(|| neodesk_core::theme::model::builtin("slate").ok());
        let rgba = |c: neodesk_core::theme::model::Rgb| {
            gdk::RGBA::new(f32::from(c.r) / 255.0, f32::from(c.g) / 255.0, f32::from(c.b) / 255.0, 1.0)
        };
        theme.map_or(Self { accent: gdk::RGBA::WHITE, light: gdk::RGBA::WHITE }, |t| Self {
            accent: rgba(t.accent),
            light: rgba(t.light),
        })
    }
}

#[allow(clippy::cast_possible_truncation)] // logical pixels, far inside f32's range
fn rect(x: f64, y: f64, width: f64, height: f64) -> graphene::Rect {
    graphene::Rect::new(x as f32, y as f32, width as f32, height as f32)
}

mod imp {
    use super::{Cell, Colours, ObjectImpl, ObjectSubclass, Rc, RefCell, Selection, WidgetImpl, gdk};

    pub struct View {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub origin: Cell<(f64, f64)>,
        pub selection: RefCell<Option<Rc<RefCell<Selection>>>>,
        pub colours: Cell<Colours>,
        /// Whether this is the output the toolbar is on (only then is a whole screen marked under the pointer).
        pub main: Cell<bool>,
    }

    impl Default for View {
        fn default() -> Self {
            Self {
                texture: RefCell::new(None),
                origin: Cell::new((0.0, 0.0)),
                selection: RefCell::new(None),
                colours: Cell::new(Colours { accent: gdk::RGBA::WHITE, light: gdk::RGBA::WHITE }),
                main: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for View {
        const NAME: &'static str = "NeodeskScreenshotView";
        type Type = super::View;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            use gtk::subclass::widget::WidgetClassExt;
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for View {}

    impl WidgetImpl for View {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            super::draw(self, snapshot);
        }
    }
}

glib::wrapper! {
    /// One output's frozen picture and the selection over it.
    pub struct View(ObjectSubclass<imp::View>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for View {
    fn default() -> Self {
        glib::Object::new()
    }
}

fn draw(view: &imp::View, snapshot: &gtk::Snapshot) {
    let widget = view.obj();
    let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
    if let Some(texture) = view.texture.borrow().as_ref() {
        // One texture pixel to one device pixel, every device pixel sampled at its texel's centre: it is the screen as
        // it was. A plain texture node: GSK draws a scaled-texture node (the nearest filter) through an offscreen at
        // the node's logical size, which at scale 2 kept every other pixel.
        snapshot.append_texture(texture, &rect(0.0, 0.0, width, height));
    }
    let Some(selection) = view.selection.borrow().clone() else { return };
    let selection = selection.borrow();
    let (ox, oy) = view.origin.get();
    let colours = view.colours.get();
    let mut tint = colours.accent;
    tint.set_alpha(TINT_ALPHA);
    let outline = |snapshot: &gtk::Snapshot, area: &Area| {
        let (x, y, w, h) = (area.x - ox, area.y - oy, area.width, area.height);
        let line = f64::from(OUTLINE);
        for (bx, by, bw, bh) in [
            (x - line, y - line, w + 2.0 * line, line),
            (x - line, y + h, w + 2.0 * line, line),
            (x - line, y, line, h),
            (x + w, y, line, h),
        ] {
            snapshot.append_color(&colours.accent, &rect(bx, by, bw, bh));
        }
    };
    match selection.mode {
        Mode::Region => {
            let Some(area) = selection.region else { return };
            let (x, y, w, h) = (area.x - ox, area.y - oy, area.width, area.height);
            let scrim = gdk::RGBA::new(0.0, 0.0, 0.0, SCRIM_ALPHA);
            for (bx, by, bw, bh) in [
                (0.0, 0.0, width, y.max(0.0)),
                (0.0, y + h, width, (height - y - h).max(0.0)),
                (0.0, y, x.max(0.0), h),
                (x + w, y, (width - x - w).max(0.0), h),
            ] {
                if bw > 0.0 && bh > 0.0 {
                    snapshot.append_color(&scrim, &rect(bx, by, bw, bh));
                }
            }
            outline(snapshot, &area);
            handles(snapshot, &colours, x, y, w, h);
        }
        Mode::Window => {
            if let Some(window) = selection.window() {
                let frame = window.frame;
                snapshot.append_color(&tint, &rect(frame.x - ox, frame.y - oy, frame.width, frame.height));
                outline(snapshot, &frame);
            }
        }
        Mode::Lasso => {
            let builder = gsk::PathBuilder::new();
            #[allow(clippy::cast_possible_truncation)] // logical pixels
            for (index, &(px, py)) in selection.lasso.iter().enumerate() {
                let (lx, ly) = ((px - ox) as f32, (py - oy) as f32);
                if index == 0 {
                    builder.move_to(lx, ly);
                } else {
                    builder.line_to(lx, ly);
                }
            }
            if selection.lasso.len() > 1 {
                snapshot.append_stroke(&builder.to_path(), &gsk::Stroke::new(LASSO_WIDTH), &colours.accent);
            }
        }
        Mode::Screen => {
            let marked = selection
                .pointer
                .is_some_and(|(px, py)| selection.screen_at(px, py).is_some_and(|s| (s.x, s.y) == (ox, oy)));
            if marked {
                snapshot.append_color(&tint, &rect(0.0, 0.0, width, height));
            }
        }
    }
}

fn handles(snapshot: &gtk::Snapshot, colours: &Colours, x: f64, y: f64, w: f64, h: f64) {
    let mut points = vec![(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
    if w >= SIDE_HANDLES_MIN {
        points.extend([(x + w / 2.0, y), (x + w / 2.0, y + h)]);
    }
    if h >= SIDE_HANDLES_MIN {
        points.extend([(x, y + h / 2.0), (x + w, y + h / 2.0)]);
    }
    let radius = f64::from(HANDLE_RADIUS);
    for (cx, cy) in points {
        let rim = gsk::RoundedRect::from_rect(
            rect(cx - radius - 1.0, cy - radius - 1.0, 2.0 * radius + 2.0, 2.0 * radius + 2.0),
            HANDLE_RADIUS + 1.0,
        );
        snapshot.push_rounded_clip(&rim);
        snapshot.append_color(&colours.light, rim.bounds());
        snapshot.pop();
        let dot =
            gsk::RoundedRect::from_rect(rect(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius), HANDLE_RADIUS);
        snapshot.push_rounded_clip(&dot);
        snapshot.append_color(&colours.accent, dot.bounds());
        snapshot.pop();
    }
}

impl View {
    /// Show `texture` (the output's picture), the output's origin in the layout, and `selection`.
    pub fn show(
        &self,
        texture: Option<&gdk::Texture>,
        origin: (f64, f64),
        selection: &Rc<RefCell<Selection>>,
        colours: Colours,
        main: bool,
    ) {
        let imp = self.imp();
        imp.texture.replace(texture.cloned());
        imp.origin.set(origin);
        imp.selection.replace(Some(Rc::clone(selection)));
        imp.colours.set(colours);
        imp.main.set(main);
        self.queue_draw();
    }

    /// Let go of the picture (its memory goes with the last reference).
    pub fn clear(&self) {
        self.imp().texture.replace(None);
        self.imp().selection.replace(None);
    }
}

/// What the overlay tells its owner.
pub struct Hooks {
    /// Something was chosen (the selection's goal says picture or recording).
    pub take: Box<dyn Fn(Taken, Goal)>,
    /// Esc, the close button or the same key again.
    pub cancel: Box<dyn Fn()>,
    /// The toolbar's sound changed.
    pub sound: Box<dyn Fn(&str)>,
}

struct Surface {
    connector: String,
    window: gtk::Window,
    view: View,
    size: gtk::Label,
    actions: gtk::Box,
    capture: gtk::Button,
    origin: Cell<(f64, f64)>,
    stack: gtk::Overlay,
}

struct Inner {
    surfaces: RefCell<Vec<Rc<Surface>>>,
    selection: RefCell<Option<Rc<RefCell<Selection>>>>,
    toolbar: Toolbar,
    /// Whether the toolbar shows (else the size label and the Capture button follow the selection).
    with_toolbar: Cell<bool>,
    hooks: RefCell<Option<Hooks>>,
    open: Cell<bool>,
    /// Whether the surface with the keyboard has drawn its first frame since it opened (it takes input from then).
    shown: Rc<Cell<bool>>,
    _style: gtk::CssProvider,
}

/// The surfaces over every output.
#[derive(Clone)]
pub struct Overlay(Rc<Inner>);

impl Overlay {
    /// The overlay (no surface yet: [`Overlay::prepare`] makes them).
    #[must_use]
    pub fn new() -> Self {
        let style = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let overlay = Self(Rc::new(Inner {
            surfaces: RefCell::new(Vec::new()),
            selection: RefCell::new(None),
            toolbar: Toolbar::new(),
            with_toolbar: Cell::new(false),
            hooks: RefCell::new(None),
            open: Cell::new(false),
            shown: Rc::new(Cell::new(false)),
            _style: style,
        }));
        overlay.wire_toolbar();
        overlay
    }

    /// Who is told what the user chose.
    pub fn set_hooks(&self, hooks: Hooks) {
        self.0.hooks.replace(Some(hooks));
    }

    /// The toolbar.
    #[must_use]
    pub fn toolbar(&self) -> &Toolbar {
        &self.0.toolbar
    }

    fn wire_toolbar(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.toolbar.connect_mode(move |mode, goal| {
            if let Some(overlay) = upgrade(&weak) {
                overlay.set_mode(mode, goal);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.toolbar.connect_capture(move || {
            if let Some(overlay) = upgrade(&weak) {
                overlay.confirm();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.toolbar.connect_cancel(move || {
            if let Some(overlay) = upgrade(&weak) {
                overlay.cancel();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.toolbar.connect_all_screens(move |all| {
            if let Some(overlay) = upgrade(&weak)
                && let Some(selection) = overlay.selection()
            {
                selection.borrow_mut().all_screens = all;
                overlay.redraw();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.toolbar.connect_sound(move |sound| {
            if let Some(overlay) = upgrade(&weak)
                && let Some(hooks) = overlay.0.hooks.borrow().as_ref()
            {
                (hooks.sound)(sound);
            }
        });
    }

    /// Make a surface for every output now, so the key does not wait for them.
    pub fn prepare(&self) {
        for monitor in monitors() {
            let surface = self.surface_for(&monitor);
            WidgetExt::realize(&surface.window);
        }
        let _ = self.0.toolbar.widget().measure(gtk::Orientation::Horizontal, -1);
    }

    /// The renderers of the surfaces made so far (each draws its own output's frames).
    #[must_use]
    pub fn renderers(&self) -> Vec<gsk::Renderer> {
        self.0.surfaces.borrow().iter().filter_map(|s| s.window.renderer()).collect()
    }

    /// The surface of `monitor` (made the first time).
    fn surface_for(&self, monitor: &gdk::Monitor) -> Rc<Surface> {
        let connector = monitor.connector().map_or_default(|c| c.to_string());
        if let Some(surface) = self.0.surfaces.borrow().iter().find(|s| s.connector == connector) {
            layer::set_monitor(&surface.window, Some(monitor));
            return Rc::clone(surface);
        }
        let surface = Rc::new(self.make_surface(monitor, connector));
        self.0.surfaces.borrow_mut().push(Rc::clone(&surface));
        surface
    }

    fn make_surface(&self, monitor: &gdk::Monitor, connector: String) -> Surface {
        let window = gtk::Window::builder().title(TITLE).decorated(false).build();
        window.add_css_class("neodesk-surface");
        window.add_css_class(NAMESPACE);
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);
        layer::set_monitor(&window, Some(monitor));
        a11y::name(&window, TITLE, Some("Drag to select, Space to pick a window, Enter to capture, Esc to cancel"));
        let view = View::default();
        view.set_hexpand(true);
        view.set_vexpand(true);
        a11y::name(&view, "The screen, as it was at the key", None);
        let stack = gtk::Overlay::builder().child(&view).build();
        let size = gtk::Label::new(None);
        size.add_css_class("neodesk-glass");
        size.add_css_class("neodesk-screenshot-chrome");
        size.set_halign(gtk::Align::Start);
        size.set_valign(gtk::Align::Start);
        size.set_can_target(false);
        size.set_visible(false);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.add_css_class("neodesk-glass");
        actions.add_css_class("neodesk-screenshot-chrome");
        actions.set_halign(gtk::Align::Start);
        actions.set_valign(gtk::Align::Start);
        actions.set_visible(false);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.set_focusable(false); // Space and Enter belong to the selection
        a11y::name(&cancel, "Cancel", None);
        let capture = gtk::Button::with_label("Capture");
        capture.set_focusable(false);
        a11y::name(&capture, "Capture", None);
        actions.append(&cancel);
        actions.append(&capture);
        stack.add_overlay(&size);
        stack.add_overlay(&actions);
        window.set_child(Some(&stack));
        let surface = Surface { connector, window, view, size, actions, capture, origin: Cell::new((0.0, 0.0)), stack };
        self.wire(&surface, &cancel);
        surface
    }

    fn wire(&self, surface: &Surface, cancel: &gtk::Button) {
        let weak = Rc::downgrade(&self.0);
        cancel.connect_clicked(move |_| {
            if let Some(overlay) = upgrade(&weak) {
                overlay.cancel();
            }
        });
        let weak = Rc::downgrade(&self.0);
        surface.capture.connect_clicked(move |_| {
            if let Some(overlay) = upgrade(&weak) {
                overlay.confirm();
            }
        });
        // where the chrome goes: from the selection, in this surface's coordinates
        let (weak, origin) = (Rc::downgrade(&self.0), surface.view.downgrade());
        let (size_label, buttons) = (surface.size.clone(), surface.actions.clone());
        surface.stack.connect_get_child_position(move |_, child| {
            // the size and the buttons follow the selection; anything else (the toolbar) keeps its own place
            if child != size_label.upcast_ref::<gtk::Widget>() && child != buttons.upcast_ref::<gtk::Widget>() {
                return None;
            }
            let overlay = upgrade(&weak)?;
            let view = origin.upgrade()?;
            overlay.chrome_place(&view, child, &size_label)
        });
        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        let (weak, view) = (Rc::downgrade(&self.0), surface.view.downgrade());
        drag.connect_drag_begin(move |_, x, y| {
            if let (Some(overlay), Some(view)) = (upgrade(&weak), view.upgrade()) {
                let (gx, gy) = global(&view, x, y);
                overlay.event(|s| s.press(gx, gy));
            }
        });
        let (weak, view) = (Rc::downgrade(&self.0), surface.view.downgrade());
        drag.connect_drag_update(move |gesture, dx, dy| {
            if let (Some(overlay), Some(view), Some((x, y))) = (upgrade(&weak), view.upgrade(), gesture.start_point()) {
                let (gx, gy) = global(&view, x + dx, y + dy);
                overlay.event(|s| s.motion(gx, gy));
            }
        });
        let (weak, view) = (Rc::downgrade(&self.0), surface.view.downgrade());
        drag.connect_drag_end(move |gesture, dx, dy| {
            if let (Some(overlay), Some(view), Some((x, y))) = (upgrade(&weak), view.upgrade(), gesture.start_point()) {
                let (gx, gy) = global(&view, x + dx, y + dy);
                overlay.event(|s| s.release(gx, gy));
            }
        });
        surface.view.add_controller(drag);
        let twice = gtk::GestureClick::new();
        twice.set_button(gdk::BUTTON_PRIMARY);
        let weak = Rc::downgrade(&self.0);
        twice.connect_pressed(move |_, presses, _, _| {
            if presses == 2
                && let Some(overlay) = upgrade(&weak)
                && overlay.selection().is_some_and(|s| s.borrow().mode == Mode::Region)
            {
                overlay.confirm(); // a double click in the selection takes it
            }
        });
        surface.view.add_controller(twice);
        let motion = gtk::EventControllerMotion::new();
        let (weak, view) = (Rc::downgrade(&self.0), surface.view.downgrade());
        let pointed = move |x: f64, y: f64| {
            if let (Some(overlay), Some(view)) = (upgrade(&weak), view.upgrade()) {
                let (gx, gy) = global(&view, x, y);
                let dragging = overlay.selection().is_some_and(|s| s.borrow().dragging());
                if !dragging {
                    overlay.event(|s| s.motion(gx, gy));
                }
                overlay.cursor(&view, gx, gy);
            }
        };
        let entered = pointed.clone();
        motion.connect_enter(move |_, x, y| entered(x, y));
        motion.connect_motion(move |_, x, y| pointed(x, y));
        surface.view.add_controller(motion);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&self.0);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(overlay) = upgrade(&weak) else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => overlay.cancel(),
                gdk::Key::space if !overlay.0.with_toolbar.get() => overlay.event(Selection::toggle_window_pick),
                gdk::Key::Return | gdk::Key::KP_Enter if !overlay.0.with_toolbar.get() => overlay.confirm(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        surface.window.add_controller(keys);
        let weak = Rc::downgrade(&self.0);
        layer::on_close(&surface.window, move || {
            if let Some(overlay) = upgrade(&weak) {
                overlay.cancel();
            }
        });
        let weak = Rc::downgrade(&self.0);
        leave_on_switching(&surface.window, move || {
            if let Some(overlay) = upgrade(&weak) {
                overlay.cancel();
            }
        });
    }

    fn selection(&self) -> Option<Rc<RefCell<Selection>>> {
        self.0.selection.borrow().clone()
    }

    /// Apply an event to the selection and do what it asks.
    fn event(&self, apply: impl FnOnce(&mut Selection) -> Outcome) {
        let Some(selection) = self.selection() else { return };
        let outcome = apply(&mut selection.borrow_mut());
        match outcome {
            Outcome::Nothing => {}
            Outcome::Redraw => self.redraw(),
            Outcome::Take(taken) => {
                let goal = selection.borrow().goal;
                self.take(taken, goal);
            }
        }
    }

    fn cursor(&self, view: &View, x: f64, y: f64) {
        let Some(selection) = self.selection() else { return };
        let selection = selection.borrow();
        let name = match selection.mode {
            Mode::Region => {
                let edges = selection.edges_at(x, y);
                match (edges.x, edges.y) {
                    (Some(along_x), Some(along_y)) if along_x == along_y => "nwse-resize",
                    (Some(_), Some(_)) => "nesw-resize",
                    (Some(_), None) => "ew-resize",
                    (None, Some(_)) => "ns-resize",
                    (None, None) if selection.region.is_some_and(|r| r.contains(x, y)) => "move",
                    (None, None) => "crosshair",
                }
            }
            Mode::Lasso => "crosshair",
            Mode::Window | Mode::Screen => "pointer",
        };
        view.set_cursor_from_name(Some(name));
    }

    fn redraw(&self) {
        let selection = self.selection();
        // the size and the buttons show on the output the selection's bottom-left corner is on
        let (label, host) = selection.as_ref().map_or((String::new(), None), |s| {
            let s = s.borrow();
            let host = s
                .region
                .filter(|_| s.mode == Mode::Region)
                .and_then(|r| s.screen_at(r.x, r.y + r.height).map(|screen| (screen.x, screen.y)));
            (size_text(&s), host)
        });
        for surface in self.0.surfaces.borrow().iter() {
            surface.view.queue_draw();
            surface.size.set_label(&label);
            a11y::name(&surface.view, &format!("The screen, as it was at the key. {label}"), None);
            let show_chrome = host == Some(surface.origin.get());
            surface.size.set_visible(show_chrome);
            let buttons =
                show_chrome && !self.0.with_toolbar.get() && selection.as_ref().is_some_and(|s| !s.borrow().dragging());
            surface.actions.set_visible(buttons);
            surface.stack.queue_allocate();
        }
        if let Some(selection) = &selection {
            let s = selection.borrow();
            self.0.toolbar.set_capturable(s.confirm().is_some() || s.mode == Mode::Lasso);
        }
    }

    /// Where the size label and the buttons go on `view`'s surface (None: off this surface).
    fn chrome_place(&self, view: &View, child: &gtk::Widget, size: &gtk::Label) -> Option<gdk::Rectangle> {
        let selection = self.selection()?;
        let selection = selection.borrow();
        let area = selection.region?;
        let (ox, oy) = view.imp().origin.get();
        // the chrome belongs to the output the selection's bottom-left corner is on
        let corner = selection.screen_at(area.x, area.y + area.height)?;
        if (corner.x, corner.y) != (ox, oy) {
            return None;
        }
        let (width, height) = (f64::from(view.width()), f64::from(view.height()));
        let (_, natural, ..) = child.measure(gtk::Orientation::Horizontal, -1);
        let (_, tall, ..) = child.measure(gtk::Orientation::Vertical, natural);
        let (cw, ch) = (f64::from(natural), f64::from(tall));
        let mut x = area.x - ox;
        if child != size.upcast_ref::<gtk::Widget>() {
            let (_, label_width, ..) = size.measure(gtk::Orientation::Horizontal, -1);
            x += f64::from(label_width) + CHROME_GAP; // the buttons beside the size
        }
        let below = area.y - oy + area.height + CHROME_GAP;
        let y = if below + ch <= height { below } else { (area.y - oy - CHROME_GAP - ch).max(0.0) };
        let x = x.clamp(0.0, (width - cw).max(0.0));
        #[allow(clippy::cast_possible_truncation)] // logical pixels on one output
        Some(gdk::Rectangle::new(x.round() as i32, y.round() as i32, natural, tall))
    }

    /// Show the frozen `screens` (each with its picture) with `selection`; the toolbar on the pointer's output when
    /// `with_toolbar`. The keyboard goes to the pointer's output's surface; returns that surface.
    #[must_use = "the surface with the keyboard is where the opening is timed"]
    pub fn open(
        &self,
        pictures: &[(Screen, gdk::Texture)],
        selection: Selection,
        with_toolbar: bool,
    ) -> Option<gtk::Window> {
        let main_name = selection.pointer_screen().map(|s| s.name.clone());
        let mode = (selection.mode, selection.goal);
        let all = selection.all_screens;
        let selection = Rc::new(RefCell::new(selection));
        self.0.selection.replace(Some(Rc::clone(&selection)));
        self.0.with_toolbar.set(with_toolbar);
        let colours = Colours::of_theme();
        let mut main_window = None;
        let toolbar = self.0.toolbar.widget().clone();
        if let Some(parent) = toolbar.parent().and_downcast::<gtk::Overlay>() {
            parent.remove_overlay(&toolbar);
        }
        let shown: Vec<gdk::Monitor> = monitors();
        for monitor in &shown {
            let connector = monitor.connector().map_or_default(|c| c.to_string());
            let Some((screen, texture)) = pictures.iter().find(|(s, _)| s.name == connector) else { continue };
            let surface = self.surface_for(monitor);
            let main = main_name.as_deref() == Some(connector.as_str());
            surface.origin.set((screen.x, screen.y));
            surface.view.show(Some(texture), (screen.x, screen.y), &selection, colours, main);
            layer::set_keyboard(&surface.window, if main { KeyboardMode::Exclusive } else { KeyboardMode::None });
            if main {
                if with_toolbar {
                    toolbar.set_halign(gtk::Align::Center);
                    toolbar.set_valign(gtk::Align::End);
                    toolbar.set_margin_bottom(TOOLBAR_MARGIN);
                    surface.stack.add_overlay(&toolbar);
                    self.0.toolbar.show_state(mode.0, mode.1, all);
                }
                main_window = Some(surface.window.clone());
            }
        }
        if main_window.is_none() {
            // the pointer's output is not one GTK knows: the first surface takes the keyboard
            main_window = self.0.surfaces.borrow().first().map(|s| s.window.clone());
        }
        self.redraw();
        for surface in self.0.surfaces.borrow().iter() {
            if surface.view.imp().texture.borrow().is_some() {
                surface.window.present();
            }
        }
        self.0.open.set(true);
        self.0.shown.set(false);
        if let Some(clock) = main_window.as_ref().and_then(WidgetExt::frame_clock) {
            let (shown, handler) = (Rc::clone(&self.0.shown), Rc::new(Cell::new(None::<glib::SignalHandlerId>)));
            let once = Rc::clone(&handler);
            let id = clock.connect_after_paint(move |clock| {
                shown.set(true);
                if let Some(id) = once.take() {
                    clock.disconnect(id);
                }
            });
            handler.set(Some(id));
        }
        if with_toolbar {
            self.0.toolbar.focus_capture();
        }
        main_window
    }

    /// Whether it is open and on screen (its first frame drawn).
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.0.open.get() && self.0.shown.get()
    }

    /// Whether it is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }

    /// Hide every surface and let go of the pictures.
    pub fn close(&self) {
        self.0.open.set(false);
        self.0.shown.set(false);
        for surface in self.0.surfaces.borrow().iter() {
            surface.window.set_visible(false);
            surface.view.clear();
            surface.size.set_visible(false);
            surface.actions.set_visible(false);
        }
        self.0.selection.replace(None);
    }

    fn set_mode(&self, mode: Mode, goal: Goal) {
        let Some(selection) = self.selection() else { return };
        {
            let mut s = selection.borrow_mut();
            s.set_mode(mode, goal);
            if mode == Mode::Region && s.region.is_none() {
                s.region = default_region(&s);
            }
        }
        self.redraw();
    }

    /// Take what is chosen (Enter, Capture, a double click).
    fn confirm(&self) {
        let Some(selection) = self.selection() else { return };
        let (taken, goal) = {
            let s = selection.borrow();
            (s.confirm(), s.goal)
        };
        if let Some(taken) = taken {
            self.take(taken, goal);
        }
    }

    fn take(&self, taken: Taken, goal: Goal) {
        if let Some(hooks) = self.0.hooks.borrow().as_ref() {
            (hooks.take)(taken, goal);
        }
    }

    fn cancel(&self) {
        if let Some(hooks) = self.0.hooks.borrow().as_ref() {
            (hooks.cancel)();
        }
    }

    /// The selection's region (to remember for the next toolbar).
    #[must_use]
    pub fn region(&self) -> Option<Area> {
        self.selection().and_then(|s| s.borrow().region)
    }

    /// The toolbar's mode, goal and screens choice, when the toolbar is showing.
    #[must_use]
    pub fn toolbar_choices(&self) -> Option<(Mode, Goal, bool)> {
        if !self.0.with_toolbar.get() {
            return None;
        }
        self.selection().map(|s| {
            let s = s.borrow();
            (s.mode, s.goal, s.all_screens)
        })
    }
}

impl Default for Overlay {
    fn default() -> Self {
        Self::new()
    }
}

fn upgrade(weak: &Weak<Inner>) -> Option<Overlay> {
    weak.upgrade().map(Overlay)
}

/// A point on `view` in the layout's logical pixels.
fn global(view: &View, x: f64, y: f64) -> (f64, f64) {
    let (ox, oy) = view.imp().origin.get();
    (ox + x, oy + y)
}

/// The size a capture of the selection would be, as shown beside it: `width × height` in pixels.
#[must_use]
pub fn size_text(selection: &Selection) -> String {
    let Some(area) = selection.region else { return String::new() };
    let scale = scale_for(selection.screens(), &area).unwrap_or(1.0);
    let (width, height) = size_at(&area, scale);
    format!("{width} \u{d7} {height}")
}

/// The region the toolbar starts with when there is none: half the pointer's output, in its middle.
#[must_use]
pub fn default_region(selection: &Selection) -> Option<Area> {
    let screen = selection.pointer_screen()?;
    let (x0, y0) = (screen.x + screen.width / 4.0, screen.y + screen.height / 4.0);
    let (x0, y0) = (screen.snap(x0, true), screen.snap(y0, false));
    let (x1, y1) = (screen.snap(x0 + screen.width / 2.0, true), screen.snap(y0 + screen.height / 2.0, false));
    Some(Area::between(x0, y0, x1, y1))
}

/// GTK's monitors.
#[must_use]
pub fn monitors() -> Vec<gdk::Monitor> {
    let Some(display) = gdk::Display::default() else { return Vec::new() };
    let list = display.monitors();
    (0..list.n_items()).filter_map(|i| list.item(i).and_downcast::<gdk::Monitor>()).collect()
}

/// The outputs as GTK lays them out: place and size in logical pixels, and scale.
#[must_use]
pub fn screens() -> Vec<Screen> {
    monitors()
        .iter()
        .filter_map(|m| {
            let name = m.connector()?.to_string();
            let g = m.geometry();
            Some(Screen {
                name,
                x: f64::from(g.x()),
                y: f64::from(g.y()),
                width: f64::from(g.width()),
                height: f64::from(g.height()),
                scale: m.scale(),
            })
        })
        .collect()
}
