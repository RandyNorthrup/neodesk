// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Dates that say how long ago ("36 seconds ago") are kept true while they are on screen, all of them at one moment so
//! that no two contradict each other. Files says them again every second (`BaseShellPage.xaml.cs`,
//! `_updateDateDisplayTimer`; `GeneralPage.xaml.cs` in Properties); here they are said again when the next of those
//! shown changes, so that a folder of old files wakes nothing.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::glib;
use gtk::prelude::*;
use neodesk_explorer_core::dates::Moment;

/// Says a label's date at a moment; the moment it is the date of, if it has one.
type Say = Box<dyn Fn(&gtk::Label, Moment) -> Option<Moment>>;

struct Dated {
    label: glib::WeakRef<gtk::Label>,
    say: Say,
}

/// The dates of one view.
pub struct Clock {
    shown: RefCell<Vec<Dated>>,
    next: RefCell<Option<glib::SourceId>>,
    woken: Cell<bool>,
    me: RefCell<Weak<Clock>>,
}

impl Clock {
    /// No dates yet.
    #[must_use]
    pub fn new() -> Rc<Self> {
        let clock = Rc::new(Self {
            shown: RefCell::default(),
            next: RefCell::default(),
            woken: Cell::new(false),
            me: RefCell::default(),
        });
        clock.me.replace(Rc::downgrade(&clock));
        clock
    }

    /// Keep what `label` says true: `say` says it (and whose moment it is).
    pub fn keep(&self, label: &gtk::Label, say: impl Fn(&gtk::Label, Moment) -> Option<Moment> + 'static) {
        // a row made beforehand and not on screen until now: it says what was true when it was made
        let weak = self.me.borrow().clone();
        label.connect_map(move |label| {
            let Some(clock) = weak.upgrade() else { return };
            if let Some(dated) = clock.shown.borrow().iter().find(|dated| dated.label.upgrade().as_ref() == Some(label))
            {
                (dated.say)(label, Moment::now());
            }
            clock.wake();
        });
        self.shown.borrow_mut().push(Dated { label: label.downgrade(), say: Box::new(say) });
    }

    /// Something else is shown (a row was filled, the page came on screen): say every date again, once.
    pub fn wake(&self) {
        if self.woken.replace(true) {
            return;
        }
        let weak = self.me.borrow().clone();
        glib::idle_add_local_once(move || {
            if let Some(clock) = weak.upgrade() {
                clock.woken.set(false);
                clock.tick();
            }
        });
    }

    /// Say every date on screen as it is now, and wait for the next to change.
    fn tick(&self) {
        if let Some(earlier) = self.next.take() {
            earlier.remove();
        }
        let now = Moment::now();
        self.shown.borrow_mut().retain(|dated| dated.label.upgrade().is_some());
        let mut soonest = None;
        for dated in self.shown.borrow().iter() {
            let Some(label) = dated.label.upgrade().filter(WidgetExt::is_mapped) else { continue };
            let change = (dated.say)(&label, now).and_then(|moment| crate::display::date_changes(now, moment));
            soonest = [soonest, change].into_iter().flatten().min();
        }
        let Some(wait) = soonest else { return };
        let weak = self.me.borrow().clone();
        let id = glib::timeout_add_local_once(wait, move || {
            if let Some(clock) = weak.upgrade() {
                clock.next.replace(None); // it has fired
                clock.tick();
            }
        });
        self.next.replace(Some(id));
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        if let Some(id) = self.next.get_mut().take() {
            id.remove();
        }
    }
}

/// Say `text` in `label`, if it says something else.
pub fn say(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}
