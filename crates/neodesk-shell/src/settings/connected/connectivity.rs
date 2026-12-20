// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Session services for networking and Bluetooth: live refresh of Settings and login pages (`neodesk.connectivity`).
//!
//! NetworkManager and BlueZ change many properties at once; Settings is refreshed once, 300 ms after the first
//! change. When NetworkManager detects a login page (a captive portal), the browser opens the portal page once.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use neodesk_services::nm::Event;

use super::backends::network::PORTAL_PAGE;
use super::pages::network::Opener;

/// NetworkManager and BlueZ change many properties at once; refresh once.
pub const REFRESH_DELAY: Duration = Duration::from_millis(300);
/// The NetworkManager properties whose changes refresh Settings (libnm's `notify::connectivity`,
/// `notify::wireless-enabled`, `notify::active-connections`, and `device-added`/`-removed` as the device list).
pub const MANAGER_PROPERTIES: [&str; 4] = ["Connectivity", "WirelessEnabled", "ActiveConnections", "Devices"];

/// Whether a NetworkManager change is one the Python services followed (the manager's properties above, a
/// connection added or removed, an access point added or removed on any Wi-Fi adapter).
#[must_use]
pub fn relevant(event: &Event) -> bool {
    match event {
        Event::Manager(names) => names.iter().any(|n| MANAGER_PROPERTIES.contains(&n.as_str())),
        Event::ConnectionAdded(_) | Event::ConnectionRemoved(_) | Event::AccessPoints(_) => true,
        Event::Device(..) | Event::AccessPoint(..) | Event::DeviceState(..) => false,
    }
}

/// Tells Settings when network or Bluetooth state changes, and opens a network's login page once.
pub struct Connectivity {
    portal: Rc<dyn Fn() -> bool>,
    open_login_pages: Rc<dyn Fn() -> bool>,
    open: Opener,
    report: Rc<dyn Fn(&str)>,
    changed: Rc<dyn Fn()>,
    pending: Cell<bool>,
    portal_opened: Cell<bool>,
}

impl Connectivity {
    /// `portal` says whether NetworkManager sees a login page (false without NetworkManager); `open_login_pages`
    /// reads the setting; `open` opens the portal page (a failure goes to `report`); `changed` refreshes Settings.
    #[must_use]
    pub fn new(
        portal: Rc<dyn Fn() -> bool>,
        open_login_pages: Rc<dyn Fn() -> bool>,
        open: Opener,
        report: Rc<dyn Fn(&str)>,
        changed: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        Rc::new(Self {
            portal,
            open_login_pages,
            open,
            report,
            changed,
            pending: Cell::new(false),
            portal_opened: Cell::new(false),
        })
    }

    /// Something changed: refresh once, [`REFRESH_DELAY`] after the first change.
    pub fn schedule(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        // On this thread's own context (Settings' thread): `timeout_add_local` would attach to the default context,
        // which GTK's thread owns.
        glib::MainContext::ref_thread_default().spawn_local(async move {
            glib::timeout_future(REFRESH_DELAY).await;
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
    }

    fn refresh(&self) {
        self.pending.set(false);
        let portal = (self.portal)();
        if portal && !self.portal_opened.get() && (self.open_login_pages)() {
            // the network redirects it to its sign-in page
            if let Err(err) = (self.open)(PORTAL_PAGE) {
                (self.report)(&format!("the login page could not be opened: {err}"));
            }
        }
        self.portal_opened.set(portal);
        (self.changed)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(5);

    struct Seen {
        opened: RefCell<Vec<String>>,
        reported: RefCell<Vec<String>>,
        changes: Cell<u32>,
    }

    /// A Connectivity whose portal is `portal`, whose setting is `wanted`, whose browser `opens` (or fails).
    fn services(portal: Rc<Cell<bool>>, wanted: Rc<dyn Fn() -> bool>, opens: bool) -> (Rc<Connectivity>, Rc<Seen>) {
        let seen = Rc::new(Seen {
            opened: RefCell::new(Vec::new()),
            reported: RefCell::new(Vec::new()),
            changes: Cell::new(0),
        });
        let (opening, reporting, changing) = (Rc::clone(&seen), Rc::clone(&seen), Rc::clone(&seen));
        let found = Connectivity::new(
            Rc::new(move || portal.get()),
            wanted,
            Rc::new(move |target: &str| {
                if !opens {
                    return Err(std::io::Error::other("no browser"));
                }
                opening.opened.borrow_mut().push(target.to_owned());
                Ok(())
            }),
            Rc::new(move |message: &str| reporting.reported.borrow_mut().push(message.to_owned())),
            Rc::new(move || changing.changes.set(changing.changes.get() + 1)),
        );
        (found, seen)
    }

    /// Run `context` until `seen` has `changes` refreshes (false after [`WAIT`]).
    fn refreshed(context: &glib::MainContext, seen: &Seen, changes: u32) -> bool {
        let deadline = Instant::now() + WAIT;
        while seen.changes.get() < changes {
            if Instant::now() > deadline {
                return false;
            }
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5)); // the refresh timeout has not fired yet
            }
        }
        true
    }

    fn on_own_context(test: impl FnOnce(&glib::MainContext)) {
        let context = glib::MainContext::new();
        context.with_thread_default(|| test(&context)).unwrap();
    }

    #[test]
    fn the_changes_python_followed_refresh_and_others_do_not() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(relevant(&Event::Manager(names(&["State", "Connectivity"]))));
        assert!(relevant(&Event::Manager(names(&["Devices"]))));
        assert!(!relevant(&Event::Manager(names(&["State", "PrimaryConnection"]))));
        assert!(relevant(&Event::ConnectionAdded("/c/1".into())));
        assert!(relevant(&Event::ConnectionRemoved("/c/1".into())));
        assert!(relevant(&Event::AccessPoints("/d/1".into())), "on any Wi-Fi adapter, also one plugged in later");
        assert!(!relevant(&Event::AccessPoint("/ap/1".into(), names(&["Strength"]))));
        assert!(!relevant(&Event::DeviceState("/d/1".into(), 100, 30, 0)));
    }

    #[test]
    fn many_changes_refresh_once_and_a_login_page_opens_once() {
        on_own_context(|context| {
            let portal = Rc::new(Cell::new(false));
            let (found, seen) = services(Rc::clone(&portal), Rc::new(|| true), true);
            for _ in 0..3 {
                found.schedule();
            }
            assert!(refreshed(context, &seen, 1));
            assert!(!refreshed_more(context, &seen), "three changes, one refresh");
            assert!(seen.opened.borrow().is_empty());
            portal.set(true);
            found.schedule();
            assert!(refreshed(context, &seen, 2));
            found.schedule();
            assert!(refreshed(context, &seen, 3));
            assert_eq!(*seen.opened.borrow(), [PORTAL_PAGE], "opened once while the portal lasts");
            portal.set(false);
            found.schedule();
            assert!(refreshed(context, &seen, 4));
            portal.set(true);
            found.schedule();
            assert!(refreshed(context, &seen, 5));
            assert_eq!(*seen.opened.borrow(), [PORTAL_PAGE, PORTAL_PAGE], "a new portal opens again");
        });
    }

    /// Whether another refresh comes within twice the delay.
    fn refreshed_more(context: &glib::MainContext, seen: &Seen) -> bool {
        let (before, deadline) = (seen.changes.get(), Instant::now() + REFRESH_DELAY * 2);
        while Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        seen.changes.get() > before
    }

    #[test]
    fn without_the_setting_or_a_readable_config_nothing_opens_but_settings_refreshes() {
        on_own_context(|context| {
            let (found, seen) = services(Rc::new(Cell::new(true)), Rc::new(|| false), true);
            found.schedule();
            assert!(refreshed(context, &seen, 1));
            assert!(seen.opened.borrow().is_empty());
        });
    }

    #[test]
    fn a_login_page_that_cannot_open_is_reported_and_settings_refreshes() {
        on_own_context(|context| {
            let (found, seen) = services(Rc::new(Cell::new(true)), Rc::new(|| true), false);
            found.schedule();
            assert!(refreshed(context, &seen, 1));
            assert_eq!(*seen.reported.borrow(), ["the login page could not be opened: no browser"]);
        });
    }
}
