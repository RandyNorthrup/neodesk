// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A menu's popover that opens as `WinUI`'s `MenuFlyout` does (THEME-08; `neodesk_explorer_core::motion` has `WinUI`'s
//! numbers and where they are): the menu, background and items together, comes from half its height away (a submenu
//! from two thirds) to its place in 250 ms, inside its own surface, which shows only the part already in place, as a
//! windowed popup's window does. It closes at once. A menu Files opens without its animation
//! (`AreOpenCloseAnimationsEnabled="False"`), and every menu while animations are off (gtk-enable-animations,
//! NeoDesk's reduced motion), opens at once.

use gtk::glib;
use gtk::subclass::prelude::*;
use neodesk_explorer_core::motion::{self, Direction};

/// Microseconds in a millisecond (the frame clock counts microseconds).
const MICROSECONDS_PER_MS: f64 = 1000.0;

mod imp {
    use super::{Direction, MICROSECONDS_PER_MS, glib, motion};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use std::cell::Cell;

    #[derive(Default)]
    pub struct MenuPopover {
        /// How much of its height the menu starts away (`ClosedRatio`), or None: it opens at once.
        pub ratio: Cell<Option<f64>>,
        /// Whether it is opening now.
        pub opening: Cell<bool>,
        /// The frame its opening began at (the first drawn), in the frame clock's microseconds.
        pub started: Cell<Option<i64>>,
        /// Where it comes from, as its surface was placed.
        pub direction: Cell<Option<Direction>>,
        /// How far it was from its place when the opening began (None: it opened at once) …
        pub from: Cell<Option<f64>>,
        /// … and how far it is now.
        pub now: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MenuPopover {
        const NAME: &'static str = "NeodeskExplorerMenuPopover";
        type Type = super::MenuPopover;
        type ParentType = gtk::Popover;
    }

    impl ObjectImpl for MenuPopover {}

    impl WidgetImpl for MenuPopover {
        fn map(&self) {
            self.parent_map();
            let menu = self.obj();
            self.started.set(None);
            self.direction.set(None);
            self.now.set(0.0);
            let moving = self.ratio.get().is_some() && menu.settings().is_gtk_enable_animations();
            self.opening.set(moving);
            self.from.set(None);
            if moving {
                menu.add_tick_callback(|menu, _| {
                    menu.queue_draw();
                    if menu.imp().opening.get() { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
                });
            }
        }

        fn unmap(&self) {
            self.opening.set(false); // a windowed popup's unload transition is cancelled: it goes at once
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let offset = self.offset();
            if offset == 0.0 {
                self.parent_snapshot(snapshot);
                return;
            }
            snapshot.save();
            #[allow(clippy::cast_possible_truncation)] // pixels of a menu's height
            snapshot.translate(&gtk::graphene::Point::new(0.0, offset as f32));
            self.parent_snapshot(snapshot);
            snapshot.restore();
        }
    }

    impl PopoverImpl for MenuPopover {}

    impl MenuPopover {
        /// How far the menu is from its place in the frame being drawn (0 once it is there).
        fn offset(&self) -> f64 {
            let (Some(ratio), true) = (self.ratio.get(), self.opening.get()) else { return 0.0 };
            let menu = self.obj();
            let Some(clock) = menu.frame_clock() else { return 0.0 };
            let started = self.started.get().unwrap_or_else(|| clock.frame_time());
            self.started.set(Some(started));
            let direction = self.direction.get().unwrap_or_else(|| self.placed());
            self.direction.set(Some(direction));
            // the presenter (`OpenedLength`): the contents node that draws the menu's background, around its items
            let height = menu.child().and_then(|child| child.parent()).map_or_else(|| menu.height(), |c| c.height());
            #[allow(clippy::cast_precision_loss)] // microseconds of a quarter second
            let elapsed = (clock.frame_time() - started) as f64 / MICROSECONDS_PER_MS;
            let offset = motion::menu_offset(elapsed, f64::from(height), ratio, direction);
            if self.from.get().is_none() {
                self.from.set(Some(motion::menu_offset(0.0, f64::from(height), ratio, direction)));
            }
            if elapsed >= motion::MENU_OPEN_MS {
                self.opening.set(false);
                self.now.set(0.0);
                return 0.0;
            }
            self.now.set(offset);
            offset
        }

        /// Where the menu comes from, now that its surface is placed: from below when it is above where it was
        /// asked to be (it opened upward, above its button, or a submenu slid up because it did not fit below).
        fn placed(&self) -> Direction {
            let menu = self.obj();
            let surface = menu.native().and_then(|native| native.surface()).and_downcast::<gtk::gdk::Popup>();
            let (Some(surface), Some(parent)) = (surface, menu.parent()) else { return Direction::FromTop };
            let Some(native) = parent.native() else { return Direction::FromTop };
            // what it opens from: the point or box it points to, else its whole parent (in the parent's coordinates)
            let (pointed, rect) = menu.pointing_to();
            #[allow(clippy::cast_precision_loss)] // widget coordinates
            let (top, height) =
                if pointed { (rect.y() as f32, rect.height() as f32) } else { (0.0, parent.height() as f32) };
            let Some(point) = parent.compute_point(&native, &gtk::graphene::Point::new(0.0, top)) else {
                return Direction::FromTop;
            };
            let (_, surface_top) = native.surface_transform();
            let anchor = motion::Span { top: f64::from(point.y()) + surface_top, height: f64::from(height) };
            let placed = motion::Span { top: f64::from(surface.position_y()), height: f64::from(surface.height()) };
            let side = match menu.position() {
                gtk::PositionType::Left | gtk::PositionType::Right => motion::Side::Beside,
                _ => motion::Side::AboveOrBelow,
            };
            Direction::placed(side, placed, anchor)
        }
    }
}

glib::wrapper! {
    /// A menu's popover, opening as a `MenuFlyout` does.
    pub struct MenuPopover(ObjectSubclass<imp::MenuPopover>)
        @extends gtk::Popover, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::ShortcutManager;
}

impl MenuPopover {
    /// A popover that opens from `closed_ratio` of its height away (`MenuPopupThemeTransition`), or at once (None).
    #[must_use]
    pub fn new(closed_ratio: Option<f64>) -> Self {
        let menu: Self = glib::Object::new();
        menu.imp().ratio.set(closed_ratio);
        menu
    }

    /// For the look checks: how far the menu was from its place when it began to open (None: it opens at once), how
    /// far it is now, and whether it is still opening (from its showing to its last frame of motion).
    #[must_use]
    pub fn slide(&self) -> (Option<f64>, f64, bool) {
        (self.imp().from.get(), self.imp().now.get(), self.imp().opening.get())
    }
}
