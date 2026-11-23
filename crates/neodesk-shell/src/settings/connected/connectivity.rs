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
        glib::timeout_add_local_once(REFRESH_DELAY, move || {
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
