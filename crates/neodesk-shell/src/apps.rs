//! The installed apps, read once for every surface and read again (off the main loop) when GIO says they changed.
//!
//! The launcher, All applications, the dock's pins and the window switcher all show the installed apps. Each read
//! them itself, and the switcher on every opening: GIO parses every desktop file each time it lists them, 13 to 35
//! ms on the owner's machine (measured live, the switcher's "apps read"), a third of the 50 ms a key may take. Here
//! they are read once as the process starts (before it serves requests: the dock's pins need them), again on a
//! worker thread after each change ([`gio::AppInfoMonitor`]), and every surface takes the latest list
//! ([`Apps::current`]), which costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use neodesk_core::desktop_entries::{App, Catalogue, WindowApp};

/// What every surface shows of the installed apps, from one read of the desktop entries.
#[derive(Debug, Default)]
pub struct Snapshot {
    /// The apps shown in menus, sorted by name.
    pub installed: Vec<App>,
    /// Every entry under the keys a window's class can match.
    pub by_window_class: HashMap<String, WindowApp>,
}

impl Snapshot {
    fn of(catalogue: &Catalogue) -> Self {
        Self { installed: catalogue.installed(), by_window_class: catalogue.by_window_class() }
    }
}

type Listener = Box<dyn Fn(&Rc<Snapshot>)>;

struct Inner {
    current: RefCell<Rc<Snapshot>>,
    /// Reads started; a read's result is kept only if no newer one was started after it.
    started: Cell<u64>,
    listeners: RefCell<Vec<Listener>>,
    _monitor: gio::AppInfoMonitor,
}

/// The installed apps, shared by the surfaces.
#[derive(Clone)]
pub struct Apps {
    inner: Rc<Inner>,
}

impl Apps {
    /// Read the installed apps, and follow them.
    #[must_use]
    pub fn new() -> Self {
        let monitor = gio::AppInfoMonitor::get(); // kept: GIO stops telling once it is dropped
        let apps = Self {
            inner: Rc::new(Inner {
                current: RefCell::new(Rc::new(Snapshot::of(&Catalogue::read()))),
                started: Cell::new(0),
                listeners: RefCell::default(),
                _monitor: monitor.clone(),
            }),
        };
        let weak = Rc::downgrade(&apps.inner);
        monitor.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.read();
            }
        });
        apps
    }

    /// The latest list.
    #[must_use]
    pub fn current(&self) -> Rc<Snapshot> {
        Rc::clone(&self.inner.current.borrow())
    }

    /// Call `listener` with each new list (read after the apps changed).
    pub fn connect_changed(&self, listener: impl Fn(&Rc<Snapshot>) + 'static) {
        self.inner.listeners.borrow_mut().push(Box::new(listener));
    }

    fn read(&self) {
        let generation = self.inner.started.get() + 1;
        self.inner.started.set(generation);
        let reading = gio::spawn_blocking(Catalogue::read);
        let weak = Rc::downgrade(&self.inner);
        glib::spawn_future_local(async move {
            let Ok(catalogue) = reading.await else { return };
            let Some(inner) = weak.upgrade() else { return };
            if inner.started.get() != generation {
                return; // the apps changed again while this was read: the newer read follows
            }
            let snapshot = Rc::new(Snapshot::of(&catalogue));
            inner.current.replace(Rc::clone(&snapshot));
            crate::trace::startup("installed apps read again (on a worker)");
            for listener in inner.listeners.borrow().iter() {
                listener(&snapshot);
            }
        });
    }
}

impl Default for Apps {
    fn default() -> Self {
        Self::new()
    }
}
