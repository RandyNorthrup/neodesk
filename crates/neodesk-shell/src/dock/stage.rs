// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The dock surface's container: it holds the orb, the tiles and the All applications sheet, and places each.
//!
//! Tiles and the orb are placed as `Gtk.Fixed` placed them in the reference (at their minimum size, through a
//! transform). The scrim fills the surface, the sheet is centred exactly as the reference's centred overlay box
//! centred it (`width / 2 - w / 2`, in whole pixels), and the growing glass of the transition sits in a rectangle.
//! The stage asks for no size of its own: its size request is the resting dock's, and the sheet, hidden while the
//! dock rests, never makes the resting surface larger.
//!
//! Tiles, the orb and the growing glass are placed in the resting dock's own coordinates (its frame). While the
//! surface covers the output, that frame sits where the compositor placed the resting surface (centred at the
//! bottom, in whole pixels), so the dock does not move when the surface grows or shrinks around it.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Whether two [`Place`] values produce the exact same child allocation.
fn place_eq(a: &Place, b: &Place) -> bool {
    match (a, b) {
        (Place::Fill, Place::Fill) | (Place::Centre, Place::Centre) => true,
        (Place::Rect(ax, ay, aw, ah), Place::Rect(bx, by, bw, bh)) => {
            (ax - bx).abs() < 1e-4 && (ay - by).abs() < 1e-4 && (aw - bw).abs() < 1e-4 && (ah - bh).abs() < 1e-4
        }
        (Place::Transform(at), Place::Transform(bt)) => at == bt,
        _ => false,
    }
}

/// How a child is placed.
#[derive(Debug, Clone)]
pub enum Place {
    /// At its minimum size, through a transform in the dock's frame (as `Gtk.Fixed` places children).
    Transform(gtk::gsk::Transform),
    /// Over the whole stage.
    Fill,
    /// Centred at its preferred size, as a centred overlay box is.
    Centre,
    /// In this rectangle of the dock's frame (x, y, width, height), allocated at that size.
    Rect(f64, f64, f64, f64),
}

mod imp {
    use super::{Cell, Place, RefCell, origin};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Stage {
        pub places: RefCell<Vec<(gtk::Widget, Place)>>,
        pub frame: Cell<(i32, i32)>,
        pub centre_frozen: Cell<bool>,
        pub centre_size: Cell<Option<(i32, i32, i32, i32)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Stage {
        const NAME: &'static str = "NeoDeskStage";
        type Type = super::Stage;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Stage {
        fn dispose(&self) {
            for (child, _) in self.places.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Stage {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let (ox, oy) = origin(self.frame.get(), (width, height));
            #[allow(clippy::cast_possible_truncation)] // whole pixels
            let shift = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(ox as f32, oy as f32));
            for (child, place) in self.places.borrow().iter() {
                if !child.should_layout() {
                    continue;
                }
                match place {
                    Place::Transform(transform) => {
                        let (minimum, _) = child.preferred_size();
                        let placed = shift.clone().transform(Some(transform));
                        child.allocate(minimum.width(), minimum.height(), -1, Some(placed));
                    }
                    Place::Fill => child.allocate(width, height, -1, None),
                    Place::Centre => {
                        let (w, h) = match self.centre_size.get() {
                            Some((sw, sh, cw, ch)) if self.centre_frozen.get() && sw == width && sh == height => {
                                (cw, ch)
                            }
                            _ => {
                                let (minimum, natural) = child.preferred_size();
                                let cw = minimum.width().max(width.min(natural.width()));
                                let ch = minimum.height().max(height.min(natural.height()));
                                self.centre_size.set(Some((width, height, cw, ch)));
                                (cw, ch)
                            }
                        };
                        let (x, y) = (width / 2 - w / 2, height / 2 - h / 2);
                        #[allow(clippy::cast_precision_loss)] // whole pixels
                        let at = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(x as f32, y as f32));
                        child.allocate(w, h, -1, Some(at));
                    }
                    Place::Rect(x, y, w, h) => {
                        let _ = child.preferred_size();
                        #[allow(clippy::cast_possible_truncation)] // pixel positions
                        let at = gtk::gsk::Transform::new()
                            .translate(&gtk::graphene::Point::new((*x + ox) as f32, (*y + oy) as f32));
                        #[allow(clippy::cast_possible_truncation)] // pixel sizes, rounded
                        child.allocate(w.round().max(1.0) as i32, h.round().max(1.0) as i32, -1, Some(at));
                    }
                }
            }
        }
    }
}

glib::wrapper! {
    /// The dock surface's container.
    pub struct Stage(ObjectSubclass<imp::Stage>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Stage {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// Where the resting dock's frame (`frame`) sits in a surface of `size`: at the corner while the surface is the
/// resting dock's, else centred at the bottom in whole pixels, as the compositor places the resting surface.
#[must_use]
pub fn origin(frame: (i32, i32), size: (i32, i32)) -> (f64, f64) {
    if size.0 <= frame.0 && size.1 <= frame.1 {
        return (0.0, 0.0);
    }
    (f64::from((size.0 - frame.0) / 2), f64::from(size.1 - frame.1))
}

impl Stage {
    /// The resting dock's size: its frame, and the stage's size request.
    pub fn set_frame(&self, width: i32, height: i32) {
        self.imp().frame.set((width, height));
        self.set_size_request(width, height);
        self.queue_allocate();
    }

    /// Where the dock's frame sits in the stage now.
    #[must_use]
    pub fn origin(&self) -> (f64, f64) {
        origin(self.imp().frame.get(), (self.width(), self.height()))
    }

    /// Whether the stage is larger than the dock's frame (the surface covers the output).
    #[must_use]
    pub fn beyond_frame(&self) -> bool {
        let (width, height) = self.imp().frame.get();
        self.width() > width || self.height() > height
    }

    /// Add `child` on top of the others, placed by `place`.
    pub fn put(&self, child: &impl IsA<gtk::Widget>, place: Place) {
        child.set_parent(self);
        self.imp().places.borrow_mut().push((child.clone().upcast(), place));
        self.queue_allocate();
    }

    /// Add `child` just below `sibling` (which stays above it).
    pub fn put_below(&self, child: &impl IsA<gtk::Widget>, sibling: &impl IsA<gtk::Widget>, place: Place) {
        child.insert_before(self, Some(sibling));
        self.imp().places.borrow_mut().push((child.clone().upcast(), place));
        self.queue_allocate();
    }

    /// Take `child` off the stage.
    pub fn remove(&self, child: &impl IsA<gtk::Widget>) {
        let widget = child.as_ref();
        self.imp().places.borrow_mut().retain(|(c, _)| c != widget);
        widget.unparent();
        self.queue_allocate();
    }

    /// Place `child` anew (no-op if its placement is unchanged).
    pub fn place(&self, child: &impl IsA<gtk::Widget>, place: Place) {
        let widget = child.as_ref();
        let mut changed = false;
        if let Some(entry) = self.imp().places.borrow_mut().iter_mut().find(|(c, _)| c == widget)
            && !place_eq(&entry.1, &place)
        {
            entry.1 = place;
            changed = true;
        }
        if changed {
            self.queue_allocate();
        }
    }

    /// Update many children's placements in one pass and queue at most a single layout allocation.
    pub fn place_many<W: IsA<gtk::Widget>>(&self, updates: impl IntoIterator<Item = (W, Place)>) {
        let mut places = self.imp().places.borrow_mut();
        let mut changed = false;
        for (child, place) in updates {
            let widget = child.as_ref();
            if let Some(entry) = places.iter_mut().find(|(c, _)| c == widget)
                && !place_eq(&entry.1, &place)
            {
                entry.1 = place;
                changed = true;
            }
        }
        drop(places);
        if changed {
            self.queue_allocate();
        }
    }

    /// Draw `child` just below `sibling` from now on (the drawing order is the children's order).
    pub fn raise_below(&self, child: &impl IsA<gtk::Widget>, sibling: &impl IsA<gtk::Widget>) {
        child.insert_before(self, Some(sibling));
    }

    /// Reuse the last measured size for [`Place::Centre`] during a morph transition so 60 fps frames do not
    /// re-measure the All applications sheet on every tick.
    pub fn freeze_centre_measure(&self, frozen: bool) {
        self.imp().centre_frozen.set(frozen);
        if !frozen {
            self.imp().centre_size.set(None);
        }
    }
}

mod scaled_imp {
    use std::cell::{Cell, RefCell};

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct ScaledFace {
        pub child: RefCell<Option<gtk::Widget>>,
        pub base: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ScaledFace {
        const NAME: &'static str = "NeoDeskScaledFace";
        type Type = super::ScaledFace;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ScaledFace {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ScaledFace {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(child) = self.child.borrow().clone() else { return };
            if !child.should_layout() {
                return;
            }
            let _ = child.preferred_size();
            let base = self.base.get().max(1.0);
            #[allow(clippy::cast_possible_truncation)] // whole pixel base size
            let base_i = base.round().max(1.0) as i32;
            if width == base_i && height == base_i {
                child.allocate(base_i, base_i, -1, None);
            } else {
                #[allow(clippy::cast_possible_truncation)] // GPU scale factors
                let (sx, sy) = ((f64::from(width) / base) as f32, (f64::from(height) / base) as f32);
                let transform = gtk::gsk::Transform::new().scale(sx, sy);
                child.allocate(base_i, base_i, -1, Some(transform));
            }
        }
    }
}

glib::wrapper! {
    /// Scales a dock tile's inner icon and badge to fill the button's allocated size without applying a GSK scale
    /// transform to the outer `.neodesk-glass` button (avoiding Hyprland's rectangular blur halo on scaled glass).
    pub struct ScaledFace(ObjectSubclass<scaled_imp::ScaledFace>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ScaledFace {
    /// Wrap `child` laid out at `base_size` logical pixels and scale it smoothly to whatever size this widget gets.
    #[must_use]
    pub fn new(child: &impl IsA<gtk::Widget>, base_size: f64) -> Self {
        let widget: Self = glib::Object::new();
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.imp().base.set(base_size.max(1.0));
        child.set_parent(&widget);
        widget.imp().child.replace(Some(child.clone().upcast()));
        widget
    }
}
