// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Who hears about a service's changes, in the order they started listening.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Something that changed: what a source calls.
pub type Changed = Rc<dyn Fn()>;

/// Who hears about a source's changes (the bar, and an open flyout), in the order they started listening.
#[derive(Default)]
pub struct Listeners {
    listeners: RefCell<Vec<(u64, Changed)>>,
    next: Cell<u64>,
}

impl Listeners {
    /// Start telling `listener`; the returned key stops it.
    pub fn add(&self, listener: Changed) -> u64 {
        let key = self.next.get();
        self.next.set(key + 1);
        self.listeners.borrow_mut().push((key, listener));
        key
    }

    /// Stop telling the listener `key`.
    pub fn remove(&self, key: u64) {
        self.listeners.borrow_mut().retain(|(k, _)| *k != key);
    }

    /// Whether the listener `key` is still told.
    #[must_use]
    pub fn contains(&self, key: u64) -> bool {
        self.listeners.borrow().iter().any(|(k, _)| *k == key)
    }

    /// Tell every listener (a listener may add or remove listeners while it is told).
    pub fn notify(&self) {
        let listeners: Vec<Changed> = self.listeners.borrow().iter().map(|(_, l)| Rc::clone(l)).collect();
        for listener in listeners {
            listener();
        }
    }
}

/// Calls `changed` once, from the main loop, however many times `poke` was called before it ran.
#[derive(Clone)]
pub struct Coalesce {
    changed: Changed,
    pending: Rc<Cell<bool>>,
}

impl Coalesce {
    /// Wrap `changed`.
    #[must_use]
    pub fn new(changed: Changed) -> Self {
        Self { changed, pending: Rc::new(Cell::new(false)) }
    }

    /// Ask for one call to `changed` soon.
    pub fn poke(&self) {
        if self.pending.replace(true) {
            return;
        }
        let this = self.clone();
        glib::idle_add_local_once(move || {
            this.pending.set(false);
            (this.changed)();
        });
    }
}
