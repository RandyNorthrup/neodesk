// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Apps that arrange themselves by the size of their window.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::responsive::{ALL_LAYOUT_CLASSES, Density, Orientation, WidthTier};

/// Calls `adapt` with the window's width and height whenever they changed, and once with the size the window asks for
/// before it shows. The size is the one without the window's shadow, and never more than the monitor's: a window whose
/// present arrangement needs more room than the monitor has must still get to the smaller one.
///
/// `adapt` may change style classes, margins and orientations, which GTK allows only at certain times. GTK learns a
/// window's new size in the layout phase of a frame, repeats that phase when something asks for it, but brings the styles
/// up to date only in the update phase. Changed in between, sizes measured with the old styles meet sizes of the new
/// ones, and GTK aborts the app. So a new size is handed over in the update phase of the next frame.
pub fn follow<W: IsA<gtk::Window>>(window: &W, adapt: impl Fn(i32, i32) + 'static) {
    let adapt = Rc::new(adapt);
    window.as_ref().connect_realize(move |window| {
        let Some(surface) = window.surface() else { return };
        let asked = within_monitor(window, window.default_size());
        if asked.0 > 0 && asked.1 > 0 {
            adapt(asked.0, asked.1);
        }
        let told = Rc::new(Cell::new(asked));
        let waiting = Rc::new(Cell::new(false));
        let (window, adapt) = (window.downgrade(), Rc::clone(&adapt));
        surface.connect_layout(move |_, _, _| {
            let Some(window) = window.upgrade() else { return };
            if told.get() == size_of(&window) || waiting.replace(true) {
                return;
            }
            let (told, waiting, adapt) = (Rc::clone(&told), Rc::clone(&waiting), Rc::clone(&adapt));
            window.add_tick_callback(move |window, _| {
                waiting.set(false);
                let size = size_of(window);
                if told.replace(size) != size {
                    adapt(size.0, size.1);
                }
                glib::ControlFlow::Break
            });
        });
    });
}

/// Gives the window the style classes of a width, a density and an orientation, and takes those of the others away.
pub fn set_classes(window: &impl IsA<gtk::Widget>, tier: WidthTier, density: Density, orientation: Orientation) {
    let wanted = [tier.css_class(), density.css_class(), orientation.css_class()];
    for class in ALL_LAYOUT_CLASSES {
        if wanted.contains(&class) {
            window.add_css_class(class);
        } else {
            window.remove_css_class(class);
        }
    }
}

fn size_of(window: &gtk::Window) -> (i32, i32) {
    within_monitor(window, (window.width(), window.height()))
}

fn within_monitor(window: &gtk::Window, (width, height): (i32, i32)) -> (i32, i32) {
    let monitor = window.surface().and_then(|surface| surface.display().monitor_at_surface(&surface));
    monitor
        .map(|monitor| monitor.geometry())
        .filter(|on| on.width() > 0 && on.height() > 0)
        .map_or((width, height), |on| (width.min(on.width()), height.min(on.height())))
}
