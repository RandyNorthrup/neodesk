// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A menu's or flyout's popover that opens as `WinUI`'s windowed popups do (THEME-08; `neodesk_explorer_core::motion`
//! has the numbers and where they are): a `MenuFlyout`, background and items together, comes from half its height
//! away (a submenu from two thirds) to its place in 250 ms; the command bar's "See more" from its whole height, in the
//! same time; a windowed `Flyout` (the Layout flyout, the status center) from 50 pixels, fading in. Each moves inside
//! its own surface, which shows only the part already in place, as a windowed popup's window does, and closes at
//! once. A menu Files opens without its animation (`AreOpenCloseAnimationsEnabled="False"`), and every popover while
//! animations are off (gtk-enable-animations, NeoDesk's reduced motion), opens at once.
//!
//! A submenu opens where `WinUI`'s `CascadingMenuHelper` puts it (`motion` has the numbers and lines): beside its
//! item, 4 pixels over it, its top level with the item's; on the left when it does not fit on the right; when it does
//! not fit below, its bottom level with the item's, or, fitting neither way, its top at the screen's. A Wayland client
//! does not know where it is on the screen, so the compositor finds the room: the submenu is asked for level with the
//! item's top (`valign` Start: `NORTH_EAST` on `NORTH_WEST`, flipped to the left, slid up or down to fit,
//! `gtkpopover.c` `create_popup_layout`); if it had to slide up, it did not fit below, and it is asked again for its
//! bottom level with the item's (`valign` End), which the compositor slides down only as far as the screen's top.
//! The first answer is the surface's place from the first frame's layout on (`gdkpopup-wayland.c`
//! `gdk_wayland_popup_compute_size`), where the second request is made, and GDK waits for its answer
//! (`gdk_wayland_surface_present_popup`): the first frame is drawn where the submenu stays.

use gtk::glib;
use gtk::prelude::*;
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
        /// How it opens, or None: at once.
        pub motion: Cell<Option<motion::Opening>>,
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
        /// How opaque it is now (it fades in as it opens, if its opening says so).
        pub fade: Cell<f64>,
        /// Whether it is a submenu, opening beside its item (`CascadingMenuHelper`).
        pub beside: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MenuPopover {
        const NAME: &'static str = "NeodeskExplorerMenuPopover";
        type Type = super::MenuPopover;
        type ParentType = gtk::Popover;
    }

    impl ObjectImpl for MenuPopover {}

    impl WidgetImpl for MenuPopover {
        fn realize(&self) {
            self.parent_realize();
            // a popup's place, as the compositor answered, is its surface's from the frame's layout on
            // (`gdk_wayland_popup_compute_size`), before that frame is drawn
            if let Some(surface) = self.obj().surface() {
                let menu = self.obj().downgrade();
                surface.connect_layout(move |_, _, _| {
                    if let Some(menu) = menu.upgrade() {
                        menu.imp().fit_beside();
                    }
                });
            }
        }

        fn map(&self) {
            self.parent_map();
            let menu = self.obj();
            self.started.set(None);
            self.direction.set(None);
            self.now.set(0.0);
            self.fade.set(1.0);
            let moving = self.motion.get().is_some() && menu.settings().is_gtk_enable_animations();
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
            let (offset, opacity) = self.frame();
            if offset == 0.0 && opacity >= 1.0 {
                self.parent_snapshot(snapshot);
                return;
            }
            snapshot.save();
            #[allow(clippy::cast_possible_truncation)] // pixels of a menu's height
            snapshot.translate(&gtk::graphene::Point::new(0.0, offset as f32));
            let fading = opacity < 1.0;
            if fading {
                snapshot.push_opacity(opacity);
            }
            self.parent_snapshot(snapshot);
            if fading {
                snapshot.pop();
            }
            snapshot.restore();
        }
    }

    impl PopoverImpl for MenuPopover {}

    impl MenuPopover {
        /// How far the popover is from its place in the frame being drawn (0 once it is there), and how opaque it is.
        fn frame(&self) -> (f64, f64) {
            let (Some(opening), true) = (self.motion.get(), self.opening.get()) else { return (0.0, 1.0) };
            let menu = self.obj();
            let Some(clock) = menu.frame_clock() else { return (0.0, 1.0) };
            let started = self.started.get().unwrap_or_else(|| clock.frame_time());
            self.started.set(Some(started));
            let direction = self.direction.get().unwrap_or_else(|| self.placed());
            self.direction.set(Some(direction));
            // the presenter (`OpenedLength`): the contents node that draws the menu's background, around its items
            let height = menu.child().and_then(|child| child.parent()).map_or_else(|| menu.height(), |c| c.height());
            #[allow(clippy::cast_precision_loss)] // microseconds of a quarter second
            let elapsed = (clock.frame_time() - started) as f64 / MICROSECONDS_PER_MS;
            let offset = opening.offset(elapsed, f64::from(height), direction);
            if self.from.get().is_none() {
                self.from.set(Some(opening.offset(0.0, f64::from(height), direction)));
            }
            if elapsed >= opening.total_ms() {
                self.opening.set(false);
                self.now.set(0.0);
                self.fade.set(1.0);
                return (0.0, 1.0);
            }
            let opacity = opening.opacity(elapsed);
            self.now.set(offset);
            self.fade.set(opacity);
            (offset, opacity)
        }

        /// A submenu asked for level with its item's top that the compositor had to slide up, because it does not fit
        /// below: asked again for its bottom level with the item's (`CascadingMenuHelper.cpp` lines 1138-1174). GDK
        /// waits for the compositor's answer, so the first frame drawn is at its place.
        fn fit_beside(&self) {
            let menu = self.obj();
            if self.beside.get()
                && menu.is_mapped()
                && menu.valign() == gtk::Align::Start
                && self.placed() == Direction::FromBottom
            {
                menu.set_valign(gtk::Align::End);
                menu.present();
            }
        }

        /// Where the menu comes from, now that its surface is placed: from below when its box's top is above the top
        /// of what it opens from (it opened upward, above its button, or a submenu did not fit below its item).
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
            // where the menu's box is: its surface's place less the surface's edge around the box (the shadow's
            // room GDK leaves, `gdk_wayland_popup_compute_size`), which the compositor's answer does not count
            let (_, inside) = menu.surface_transform();
            let shown = menu.child().and_then(|child| child.parent()).and_then(|box_| box_.compute_bounds(&*menu));
            let (top, height) = shown
                .map_or((0.0, f64::from(surface.height())), |b| (f64::from(b.y()) + inside, f64::from(b.height())));
            let placed = motion::Span { top: f64::from(surface.position_y()) + top, height };
            Direction::placed(placed, anchor)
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
    /// A popover that opens as `opening` says (`motion::MENU`, `motion::POPUP` …), or at once (None).
    #[must_use]
    pub fn new(opening: Option<motion::Opening>) -> Self {
        let menu: Self = glib::Object::new();
        menu.imp().motion.set(opening);
        menu.imp().fade.set(1.0);
        menu
    }

    /// Make it a submenu of the item it hangs from (its parent), opening beside it as `WinUI`'s does.
    pub fn set_beside(&self) {
        self.imp().beside.set(true);
        self.set_position(gtk::PositionType::Right);
    }

    /// Open beside its item (see the module's notes): first asked for its top level with the item's, 4 pixels over the
    /// item's right edge, or over its left edge when the compositor flips it for want of room on the right.
    pub fn open_beside(&self) {
        if let Some(item) = self.parent()
            && let Some(bounds) = item.compute_bounds(&item)
        {
            let (left, width) = motion::submenu_anchor(f64::from(bounds.x()), f64::from(bounds.width()));
            #[allow(clippy::cast_possible_truncation)] // pixels of a menu item
            let rect = gtk::gdk::Rectangle::new(
                left.round() as i32,
                bounds.y().round() as i32,
                width.round() as i32,
                bounds.height().round() as i32,
            );
            self.set_pointing_to(Some(&rect));
        }
        self.set_valign(gtk::Align::Start);
        self.popup();
    }

    /// For the look checks: how far the popover was from its place when it began to open (None: it opens at once), how
    /// far it is now, and whether it is still opening (from its showing to its last frame of motion).
    #[must_use]
    pub fn slide(&self) -> (Option<f64>, f64, bool) {
        (self.imp().from.get(), self.imp().now.get(), self.imp().opening.get())
    }

    /// For the look checks: how opaque it is now (1 unless it is fading in).
    #[must_use]
    pub fn fade(&self) -> f64 {
        self.imp().fade.get()
    }
}
