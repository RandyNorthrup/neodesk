// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Slide-out App Menu Bar Tray (`neodesk.bar.menubar`).
//!
//! Keeps NeoDesk's 30 px top bar clean while giving any application that exports a menu bar
//! (`com.canonical.AppMenu.Registrar` + `com.canonical.dbusmenu`, or native Wayland registration via
//! `org.neodesk.Bar.MenuBar`) a bar-height (`30 px`) slide-out tray directly beneath the bar:
//!
//! - **Discreet symmetrical indicator:** a centered bottom hairline with a subtle accent glow on the top bar
//!   (shown only when the focused app has a menu bar; completely absent otherwise).
//! - **Left-aligned menus:** `File  Edit  View  Help …` inside a 30 px frosted-glass strip, reusing
//!   [`crate::traymenu::TrayMenu`] for cascading submenus, icons, check/radio marks, and shortcuts.
//! - **Stateful manual toggle:** opened and closed *only* by clicking open space on the top bar (or the
//!   indicator) or pressing the NeoDesk keybinding (`Super+Alt+M` → `neodesk bar menubar toggle`). The user's
//!   open/closed preference is persisted to `$XDG_STATE_HOME/neodesk/menubar.state` across bar restarts and
//!   app focus transitions.
//! - **Hover + Hold `Shift` 3D Flip Menu:** hovering the slide-out menu bar and pressing & holding `Shift`
//!   flips the strip with NeoDesk's signature [`FlipCard`] 3D turn (the same cosine card-flip animation as the
//!   On-Screen Keyboard) to reveal customizable global OS-wide quick actions (`Window`, `Capture`, `Clipboard`,
//!   `System`, and user-defined entries from `$XDG_CONFIG_HOME/neodesk/menubar-shift.toml`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neodesk_core::launching;
use neodesk_core::menubar::{MenuBarSavedState, ShiftMenuConfig};
use neodesk_core::paths;
use neodesk_services::flip::{FlipAxis, FlipCard};
use zbus::Connection;

use crate::dbus::{self, Subscription};
use crate::layer;
use crate::tray::{dbusmenu_about_to_show, dbusmenu_event, read_dbusmenu};
use crate::traymenu::{Entry, Hooks, TrayMenu};
use crate::window::HEIGHT_PX;

/// Well-known Canonical `AppMenu` registrar bus name (Qt, KDE, GTK `appmenu-gtk-module`, `LibreOffice`, Electron).
pub const REGISTRAR_BUS: &str = "com.canonical.AppMenu.Registrar";
/// Standard Canonical `AppMenu` registrar object path.
pub const REGISTRAR_PATH: &str = "/com/canonical/AppMenu/Registrar";
/// NeoDesk control & native Wayland menu registration bus name.
pub const NEODESK_MENUBAR_BUS: &str = "org.neodesk.Bar.MenuBar";
/// NeoDesk control & native Wayland menu registration object path.
pub const NEODESK_MENUBAR_PATH: &str = "/org/neodesk/Bar/MenuBar";
/// Layer-shell namespace and CSS class for the slide-out menu tray.
pub const TRAY_NAMESPACE: &str = "neodesk-menubar-tray";
/// Slide animation duration in milliseconds.
pub const SLIDE_DURATION_MS: u32 = 160;
const DBUSMENU_IFACE: &str = "com.canonical.dbusmenu";

/// Stylesheet for the 30 px slide-out App Menu Bar Tray (Rose Gold tokens; auto-recoloured for every theme).
pub const CSS: &str = "
window.neodesk-menubar-tray {
  background: transparent;
  border: none;
  box-shadow: none;
}
.neodesk-menubar-strip {
  min-height: 29px;
  padding: 0 10px;
  background: linear-gradient(90deg, rgba(36, 22, 26, 0.97), rgba(50, 32, 37, 0.97), rgba(36, 22, 26, 0.97));
  border-bottom: 1px solid rgba(224, 191, 184, 0.22);
  color: #f3dfd9;
}
.neodesk-menubar-strip.shift-mode {
  background: linear-gradient(90deg, rgba(58, 32, 40, 0.98), rgba(84, 46, 56, 0.98), rgba(58, 32, 40, 0.98));
  border-bottom: 1px solid rgba(224, 191, 184, 0.46);
  color: #ffffff;
}
.neodesk-menubar-strip .menubar-shift-badge {
  padding: 1px 8px;
  margin: 4px 8px 4px 0;
  border-radius: 999px;
  background: rgba(183, 110, 121, 0.56);
  border: 1px solid rgba(240, 212, 207, 0.48);
  color: #ffffff;
  font-family: \"DejaVu Sans\";
  font-size: 10px;
  font-weight: bold;
  letter-spacing: 0.6px;
}
.neodesk-menubar-strip .menubar-shift-hint {
  margin-right: 4px;
  color: rgba(240, 212, 207, 0.68);
  font-family: \"DejaVu Sans\";
  font-size: 11px;
}
.neodesk-menubar-strip button.menubar-item {
  padding: 0 10px;
  min-height: 22px;
  min-width: 0;
  margin: 3px 2px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: #f3dfd9;
  font-family: \"DejaVu Sans\";
  font-size: 12px;
  box-shadow: none;
}
.neodesk-menubar-strip.shift-mode button.menubar-item {
  color: #ffffff;
}
.neodesk-menubar-strip.shift-mode button.menubar-item.shift-custom {
  border: 1px solid rgba(240, 212, 207, 0.28);
  background: rgba(240, 212, 207, 0.08);
}
.neodesk-menubar-strip button.menubar-item:hover,
.neodesk-menubar-strip button.menubar-item.active {
  background: rgba(183, 110, 121, 0.42);
  color: #ffffff;
}
.neodesk-menubar-strip.shift-mode button.menubar-item:hover,
.neodesk-menubar-strip.shift-mode button.menubar-item.active {
  background: rgba(183, 110, 121, 0.68);
  color: #ffffff;
}
";

/// Strip DBusMenu mnemonic underscores (`"_File"` -> `"File"`, `"A__B"` -> `"A_B"`).
#[must_use]
pub fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        if c == '_' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Registered DBusMenu endpoint for an application or window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuTarget {
    /// D-Bus service name (unique or well-known).
    pub service: String,
    /// `com.canonical.dbusmenu` object path.
    pub object_path: String,
    /// Owning D-Bus sender (for automatic pruning on process exit).
    pub owner: String,
}

/// Pure, testable registry mapping X11 window IDs and Wayland `app_id`s to DBusMenu endpoints,
/// plus the user's strictly manual stateful open/closed toggle.
#[derive(Debug, Default)]
pub struct MenuRegistry {
    by_window: HashMap<u32, MenuTarget>,
    by_pid: HashMap<u32, MenuTarget>,
    by_app_id: HashMap<String, MenuTarget>,
    focused_app_id: Option<String>,
    focused_window_id: Option<u32>,
    focused_pid: Option<u32>,
    /// Output connector hosting the currently focused window (`eDP-1`, `DVI-I-1`, ...), if known.
    focused_monitor: Option<String>,
    /// Strictly manual stateful user toggle (changed ONLY by clicking open bar space or `Super+Alt+M`).
    manual_open: bool,
}

impl MenuRegistry {
    /// Construct a registry seeded with the persisted `manual_open` preference from `menubar.state`.
    #[must_use]
    pub fn with_manual_open(manual_open: bool) -> Self {
        Self { manual_open, ..Self::default() }
    }

    /// Whether the user's persisted stateful preference is open (even if the currently focused app has no menu).
    #[must_use]
    pub fn manual_open(&self) -> bool {
        self.manual_open
    }

    /// Register a window ID (`com.canonical.AppMenu.Registrar.RegisterWindow`).
    pub fn register_window(&mut self, window_id: u32, target: MenuTarget) {
        self.by_window.insert(window_id, target);
    }

    /// Associate a Unix PID with a registered menu target (enables matching XWayland/Qt/Electron
    /// apps on Wayland compositors whose `activewindow` reports PID rather than X11 XID).
    pub fn register_pid(&mut self, pid: u32, target: MenuTarget) {
        if pid > 0 {
            self.by_pid.insert(pid, target);
        }
    }

    /// Clear a registered Unix PID menu target.
    pub fn unregister_pid(&mut self, pid: u32) -> bool {
        self.by_pid.remove(&pid).is_some()
    }

    /// Remove a window ID registration.
    pub fn unregister_window(&mut self, window_id: u32) -> bool {
        self.by_window.remove(&window_id).is_some()
    }

    /// Look up the menu target registered for `window_id`.
    #[must_use]
    pub fn get_window(&self, window_id: u32) -> Option<&MenuTarget> {
        self.by_window.get(&window_id)
    }

    /// Register a native Wayland `app_id` menu (`org.neodesk.Bar.MenuBar.SetAppMenu`).
    pub fn register_app(&mut self, app_id: &str, target: MenuTarget) {
        self.by_app_id.insert(app_id.to_ascii_lowercase(), target);
    }

    /// Clear a native Wayland `app_id` menu registration.
    pub fn unregister_app(&mut self, app_id: &str) -> bool {
        self.by_app_id.remove(&app_id.to_ascii_lowercase()).is_some()
    }

    /// Drop every menu owned by a D-Bus client that disconnected (`NameOwnerChanged`).
    pub fn prune_owner(&mut self, owner: &str) -> bool {
        let before = self.by_window.len() + self.by_pid.len() + self.by_app_id.len();
        self.by_window.retain(|_, t| t.owner != owner && t.service != owner);
        self.by_pid.retain(|_, t| t.owner != owner && t.service != owner);
        self.by_app_id.retain(|_, t| t.owner != owner && t.service != owner);
        (self.by_window.len() + self.by_pid.len() + self.by_app_id.len()) != before
    }

    /// Update the currently focused window / app ID (called on compositor focus events).
    pub fn set_focus(&mut self, app_id: Option<String>, window_id: Option<u32>) {
        self.set_focus_with_context(app_id, window_id, None, None);
    }

    /// Update the currently focused window metadata including its Unix PID.
    pub fn set_focus_with_pid(&mut self, app_id: Option<String>, window_id: Option<u32>, pid: Option<u32>) {
        self.set_focus_with_context(app_id, window_id, pid, None);
    }

    /// Update the currently focused window metadata including its Unix PID and output connector name.
    pub fn set_focus_with_context(
        &mut self,
        app_id: Option<String>,
        window_id: Option<u32>,
        pid: Option<u32>,
        monitor: Option<String>,
    ) {
        self.focused_app_id = app_id.filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase());
        self.focused_window_id = window_id;
        self.focused_pid = pid.filter(|p| *p > 0);
        self.focused_monitor = monitor.filter(|m| !m.is_empty());
    }

    /// Monitor hosting the active window, if reported by the compositor.
    #[must_use]
    pub fn focused_monitor(&self) -> Option<&str> {
        self.focused_monitor.as_deref()
    }

    /// Whether `connector` should show the menu indicator/tray for the currently active window.
    #[must_use]
    pub fn applies_to_monitor(&self, connector: &str) -> bool {
        self.focused_monitor.as_deref().is_none_or(|m| m == connector)
    }

    /// Resolve the active [`MenuTarget`] strictly for the currently focused window.
    ///
    /// Never leaks a background workspace's menu onto an empty workspace or onto an active window
    /// that does not export its own menu bar.
    #[must_use]
    pub fn active_target(&self) -> Option<&MenuTarget> {
        if self.focused_app_id.is_none() && self.focused_window_id.is_none() && self.focused_pid.is_none() {
            return None;
        }
        if let Some(wid) = self.focused_window_id
            && let Some(t) = self.by_window.get(&wid)
        {
            return Some(t);
        }
        if let Some(pid) = self.focused_pid
            && let Some(t) = self.by_pid.get(&pid)
        {
            return Some(t);
        }
        if let Some(app_id) = &self.focused_app_id
            && let Some(t) = self.by_app_id.get(app_id)
        {
            return Some(t);
        }
        None
    }

    /// Whether the focused app currently exposes a menu bar.
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.active_target().is_some()
    }

    /// Whether the slide-out tray should be visibly expanded right now.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.manual_open && self.is_available()
    }

    /// Toggle manual open/closed state (only takes effect when a menu is available; returns new shown state).
    pub fn toggle_manual(&mut self) -> bool {
        if !self.is_available() {
            self.manual_open = false;
            return false;
        }
        self.manual_open = !self.manual_open;
        self.is_shown()
    }

    /// Explicitly set manual open/closed state (`Show` / `Hide`).
    pub fn set_manual(&mut self, open: bool) -> bool {
        self.manual_open = open && self.is_available();
        self.is_shown()
    }
}

/// Pure predicate deciding whether a tray surface should show the flipped Shift-hold alternate menu.
#[allow(clippy::fn_params_excessive_bools)] // five orthogonal state flags for the menu flip guard
#[must_use]
pub const fn should_show_shift_face(
    enabled: bool,
    forced: bool,
    dropdown_open: bool,
    hovered: bool,
    shift_held: bool,
) -> bool {
    enabled && (forced || dropdown_open || (hovered && shift_held))
}

/// Commands dispatched from D-Bus handlers onto GTK's main loop.
#[derive(Debug, Clone, Copy)]
enum Signal {
    Refresh,
    ApplyVisibility,
    SyncShift,
}

type SharedRegistry = Arc<Mutex<MenuRegistry>>;
type SharedShiftForced = Arc<std::sync::atomic::AtomicBool>;

mod dbus_ifaces {
    #![allow(missing_docs)] // zbus::interface generates undocumented helper methods

    use std::sync::atomic::Ordering;

    use futures_channel::mpsc;
    use zbus::zvariant::OwnedObjectPath;

    use super::{MenuTarget, SharedRegistry, SharedShiftForced, Signal};

    pub struct RegistrarInterface {
        pub bus: zbus::Connection,
        pub registry: SharedRegistry,
        pub notify: mpsc::UnboundedSender<Signal>,
    }

    #[allow(clippy::unused_self, clippy::needless_pass_by_value)] // zbus::interface requires owned D-Bus args
    #[zbus::interface(name = "com.canonical.AppMenu.Registrar")]
    impl RegistrarInterface {
        async fn register_window(
            &self,
            window_id: u32,
            menu_object_path: OwnedObjectPath,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) {
            let sender = header.sender().map_or_default(ToString::to_string);
            if sender.is_empty() {
                return;
            }
            let target = MenuTarget {
                service: sender.clone(),
                object_path: menu_object_path.to_string(),
                owner: sender.clone(),
            };
            if let Ok(mut reg) = self.registry.lock() {
                reg.register_window(window_id, target.clone());
            }
            // Resolve the registering D-Bus peer's Unix PID directly on zbus's executor so Wayland
            // compositors match XWayland/Qt/Electron windows reliably without touching GLib's thread.
            if let Ok(reply) = self
                .bus
                .call_method(
                    Some(crate::dbus::DBUS),
                    crate::dbus::DBUS_PATH,
                    Some(crate::dbus::DBUS),
                    "GetConnectionUnixProcessID",
                    &(sender.as_str(),),
                )
                .await
                && let Ok(pid) = reply.body().deserialize::<u32>()
                && let Ok(mut reg) = self.registry.lock()
            {
                reg.register_pid(pid, target);
            }
            let _ = self.notify.unbounded_send(Signal::Refresh);
        }

        fn unregister_window(&self, window_id: u32) {
            if let Ok(mut reg) = self.registry.lock() {
                reg.unregister_window(window_id);
            }
            let _ = self.notify.unbounded_send(Signal::Refresh);
        }

        fn get_menu_for_window(&self, window_id: u32) -> (String, OwnedObjectPath) {
            let fallback = OwnedObjectPath::try_from("/").unwrap_or_else(|_| unreachable!("root path is valid"));
            if let Ok(reg) = self.registry.lock()
                && let Some(target) = reg.get_window(window_id)
                && let Ok(path) = OwnedObjectPath::try_from(target.object_path.as_str())
            {
                return (target.service.clone(), path);
            }
            (String::new(), fallback)
        }
    }

    pub struct ControlInterface {
        pub registry: SharedRegistry,
        pub shift_forced: SharedShiftForced,
        pub notify: mpsc::UnboundedSender<Signal>,
    }

    #[allow(clippy::unused_self, clippy::needless_pass_by_value)] // zbus::interface requires owned D-Bus args
    #[zbus::interface(name = "org.neodesk.Bar.MenuBar")]
    impl ControlInterface {
        fn toggle(&self) -> bool {
            let shown = self.registry.lock().is_ok_and(|mut reg| reg.toggle_manual());
            let _ = self.notify.unbounded_send(Signal::ApplyVisibility);
            shown
        }

        fn show(&self) -> bool {
            let shown = self.registry.lock().is_ok_and(|mut reg| reg.set_manual(true));
            let _ = self.notify.unbounded_send(Signal::ApplyVisibility);
            shown
        }

        fn hide(&self) -> bool {
            let shown = self.registry.lock().is_ok_and(|mut reg| reg.set_manual(false));
            let _ = self.notify.unbounded_send(Signal::ApplyVisibility);
            shown
        }

        fn state(&self) -> (bool, bool) {
            self.registry.lock().map_or((false, false), |reg| (reg.is_available(), reg.is_shown()))
        }

        fn set_shift_mode(&self, enabled: bool) -> bool {
            self.shift_forced.store(enabled, Ordering::Relaxed);
            let _ = self.notify.unbounded_send(Signal::SyncShift);
            enabled
        }

        fn shift_mode(&self) -> bool {
            self.shift_forced.load(Ordering::Relaxed)
        }

        fn set_app_menu(
            &self,
            app_id: String,
            service: String,
            object_path: String,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) -> bool {
            let sender = header.sender().map_or_default(ToString::to_string);
            let svc = if service.trim().is_empty() { sender.clone() } else { service };
            if app_id.trim().is_empty() || svc.is_empty() || !object_path.starts_with('/') {
                return false;
            }
            if let Ok(mut reg) = self.registry.lock() {
                reg.register_app(&app_id, MenuTarget { service: svc, object_path, owner: sender });
            }
            let _ = self.notify.unbounded_send(Signal::Refresh);
            true
        }

        fn clear_app_menu(&self, app_id: String) -> bool {
            let removed = self.registry.lock().is_ok_and(|mut reg| reg.unregister_app(&app_id));
            let _ = self.notify.unbounded_send(Signal::Refresh);
            removed
        }

        fn set_pid_menu(
            &self,
            pid: u32,
            service: String,
            object_path: String,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) -> bool {
            let sender = header.sender().map_or_default(ToString::to_string);
            let svc = if service.trim().is_empty() { sender.clone() } else { service };
            if pid == 0 || svc.is_empty() || !object_path.starts_with('/') {
                return false;
            }
            if let Ok(mut reg) = self.registry.lock() {
                reg.register_pid(pid, MenuTarget { service: svc, object_path, owner: sender });
            }
            let _ = self.notify.unbounded_send(Signal::Refresh);
            true
        }

        fn clear_pid_menu(&self, pid: u32) -> bool {
            let removed = self.registry.lock().is_ok_and(|mut reg| reg.unregister_pid(pid));
            let _ = self.notify.unbounded_send(Signal::Refresh);
            removed
        }
    }
}

/// One monitor's 30 px slide-out App Menu Bar Tray window, featuring a 3D [`FlipCard`] between the
/// focused app's menus and the Shift-hold customizable Global Quick Actions strip.
#[derive(Clone)]
struct TraySurface {
    window: gtk4::Window,
    revealer: gtk4::Revealer,
    flip_card: FlipCard,
    items_box: gtk4::Box,
    shift_items_box: gtk4::Box,
    open_menu: Rc<RefCell<Option<(i32, bool, TrayMenu)>>>,
    active_button: Rc<RefCell<Option<gtk4::Button>>>,
    hovered: Rc<Cell<bool>>,
    on_shift_eval: Rc<dyn Fn()>,
}

impl TraySurface {
    #[allow(clippy::too_many_lines)] // constructs paired app/shift strips, FlipCard, and hover/key controllers
    fn new(monitor: &gdk::Monitor, on_shift_eval: Rc<dyn Fn()>, on_local_shift_key: &Rc<dyn Fn(bool)>) -> Self {
        let window = gtk4::Window::builder().title("App Menu Bar").decorated(false).visible(false).build();
        window.add_css_class(TRAY_NAMESPACE);
        window.set_default_size(-1, HEIGHT_PX);
        layer::init(&window, TRAY_NAMESPACE, Layer::Top, KeyboardMode::OnDemand);
        layer::anchor(&window, &[Edge::Top, Edge::Left, Edge::Right], &[]);
        window.set_exclusive_zone(0);
        layer::set_monitor(&window, monitor);

        // Front face: focused app's DBusMenu items.
        let items_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        let app_strip = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["neodesk-menubar-strip"])
            .height_request(HEIGHT_PX)
            .hexpand(true)
            .build();
        app_strip.append(&items_box);

        // Back face: Shift-hold customizable Global Quick Actions menu (revealed via 3D FlipCard).
        let shift_badge = gtk4::Label::builder()
            .label("SHIFT")
            .css_classes(["menubar-shift-badge"])
            .valign(gtk4::Align::Center)
            .build();
        let shift_items_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        let shift_hint = gtk4::Label::builder()
            .label("Global Actions")
            .css_classes(["menubar-shift-hint"])
            .halign(gtk4::Align::End)
            .valign(gtk4::Align::Center)
            .build();
        let shift_strip = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["neodesk-menubar-strip", "shift-mode"])
            .height_request(HEIGHT_PX)
            .hexpand(true)
            .build();
        shift_strip.append(&shift_badge);
        shift_strip.append(&shift_items_box);
        shift_strip.append(&shift_hint);

        let flip_card = FlipCard::new_with_axis(&app_strip, &shift_strip, FlipAxis::Vertical);
        flip_card.set_hexpand(true);

        let revealer = gtk4::Revealer::builder()
            .child(&flip_card)
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(SLIDE_DURATION_MS)
            .reveal_child(false)
            .build();

        let hovered = Rc::new(Cell::new(false));
        let motion = gtk4::EventControllerMotion::new();
        {
            let hovered = Rc::clone(&hovered);
            let eval = Rc::clone(&on_shift_eval);
            motion.connect_enter(move |_, _, _| {
                hovered.set(true);
                eval();
            });
        }
        {
            let hovered = Rc::clone(&hovered);
            let eval = Rc::clone(&on_shift_eval);
            motion.connect_leave(move |_| {
                hovered.set(false);
                eval();
            });
        }
        revealer.add_controller(motion);

        // Fallback Shift tracking via GTK keyboard events when running outside `neodesk-comp`.
        let key_ctl = gtk4::EventControllerKey::new();
        {
            let notify = Rc::clone(on_local_shift_key);
            key_ctl.connect_key_pressed(move |_, key, _, _| {
                if matches!(key, gdk::Key::Shift_L | gdk::Key::Shift_R) {
                    notify(true);
                }
                glib::Propagation::Proceed
            });
        }
        {
            let notify = Rc::clone(on_local_shift_key);
            key_ctl.connect_key_released(move |_, key, _, _| {
                if matches!(key, gdk::Key::Shift_L | gdk::Key::Shift_R) {
                    notify(false);
                }
            });
        }
        window.add_controller(key_ctl);

        window.set_child(Some(&revealer));
        let win_weak = window.downgrade();
        let card_weak = flip_card.downgrade();
        revealer.connect_child_revealed_notify(move |rev| {
            if !rev.is_child_revealed()
                && !rev.reveals_child()
                && let Some(win) = win_weak.upgrade()
            {
                if let Some(card) = card_weak.upgrade() {
                    card.show_front();
                }
                win.set_exclusive_zone(0);
                win.set_visible(false);
            }
        });

        Self {
            window,
            revealer,
            flip_card,
            items_box,
            shift_items_box,
            open_menu: Rc::new(RefCell::new(None)),
            active_button: Rc::new(RefCell::new(None)),
            hovered,
            on_shift_eval,
        }
    }

    fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    fn has_open_shift_dropdown(&self) -> bool {
        self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| *is_shift)
    }

    fn set_shift_active(&self, active: bool, reduced_motion: bool) {
        self.flip_card.set_reduced_motion(reduced_motion);
        if self.flip_card.showing_back() == active {
            return;
        }
        // Close any dropdown attached to the outgoing face before flipping away.
        let open_matches_outgoing =
            self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| *is_shift != active);
        if open_matches_outgoing {
            self.close_dropdown();
        }
        self.flip_card.flip_to(active);
    }

    fn set_open(&self, open: bool, reduced_motion: bool) {
        self.flip_card.set_reduced_motion(reduced_motion);
        self.revealer.set_transition_duration(if reduced_motion { 0 } else { SLIDE_DURATION_MS });
        if open {
            self.window.set_exclusive_zone(HEIGHT_PX);
            self.window.set_visible(true);
            self.revealer.set_reveal_child(true);
        } else {
            self.hovered.set(false);
            self.close_dropdown();
            // Release exclusive zone immediately as the slide-up begins so windows underneath
            // smoothly glide back up in synchronized 180 ms lockstep instead of jumping afterward (`H190`).
            self.window.set_exclusive_zone(0);
            self.revealer.set_reveal_child(false);
            if reduced_motion {
                self.flip_card.show_front();
                self.window.set_visible(false);
            }
        }
    }

    fn close_dropdown(&self) {
        if let Some((_, _, menu)) = self.open_menu.borrow_mut().take() {
            menu.popover().popdown();
        }
        if let Some(btn) = self.active_button.borrow_mut().take() {
            btn.remove_css_class("active");
        }
    }

    fn populate(&self, entries: &[Entry], bus: Option<&Connection>, target: Option<&MenuTarget>) {
        if self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| !*is_shift) {
            self.close_dropdown();
        }
        while let Some(child) = self.items_box.first_child() {
            self.items_box.remove(&child);
        }
        for entry in entries {
            if entry.separator || !entry.enabled {
                continue;
            }
            let title = strip_mnemonic(&entry.label);
            if title.is_empty() {
                continue;
            }
            let btn = gtk4::Button::builder().label(&title).css_classes(["menubar-item"]).build();
            btn.update_property(&[gtk4::accessible::Property::Label(&title)]);
            let children = entry.children.clone().unwrap_or_default();
            let entry_id = entry.id;
            let surface_click = self.clone();
            let bus_click = bus.cloned();
            let target_click = target.cloned();
            let btn_click = btn.clone();
            btn.connect_clicked(move |_| {
                surface_click.open_top_item(&btn_click, entry_id, &children, bus_click.as_ref(), target_click.as_ref());
            });

            // Hover-glide between top-level app menus while an app dropdown is already open.
            let motion = gtk4::EventControllerMotion::new();
            let surface_hover = self.clone();
            let bus_hover = bus.cloned();
            let target_hover = target.cloned();
            let btn_hover = btn.clone();
            let hover_children = entry.children.clone().unwrap_or_default();
            motion.connect_enter(move |_, _, _| {
                let already_open =
                    surface_hover.open_menu.borrow().as_ref().and_then(|(id, is_shift, _)| (!*is_shift).then_some(*id));
                if let Some(open_id) = already_open
                    && open_id != entry_id
                {
                    surface_hover.open_top_item(
                        &btn_hover,
                        entry_id,
                        &hover_children,
                        bus_hover.as_ref(),
                        target_hover.as_ref(),
                    );
                }
            });
            btn.add_controller(motion);
            self.items_box.append(&btn);
        }
    }

    fn populate_shift(&self, config: &ShiftMenuConfig) {
        if self.has_open_shift_dropdown() {
            self.close_dropdown();
        }
        while let Some(child) = self.shift_items_box.first_child() {
            self.shift_items_box.remove(&child);
        }
        let mut next_group_id: i32 = 10_000;
        let mut next_action_id: i32 = 20_000;

        for group in &config.groups {
            let mut entries = Vec::new();
            let mut commands: HashMap<i32, Vec<String>> = HashMap::new();
            for item in &group.items {
                if !item.enabled || item.label.trim().is_empty() || item.argv.is_empty() {
                    continue;
                }
                let id = next_action_id;
                next_action_id += 1;
                let mut entry = Entry::item(id, &item.label);
                entry.accelerator.clone_from(&item.shortcut);
                entries.push(entry);
                commands.insert(id, item.argv.clone());
            }
            if entries.is_empty() {
                continue;
            }
            let group_id = next_group_id;
            next_group_id += 1;
            let commands = Rc::new(commands);
            let btn = gtk4::Button::builder().label(&group.title).css_classes(["menubar-item"]).build();
            btn.update_property(&[gtk4::accessible::Property::Label(&group.title)]);

            let surface_click = self.clone();
            let btn_click = btn.clone();
            let click_entries = entries.clone();
            let click_cmds = Rc::clone(&commands);
            btn.connect_clicked(move |_| {
                surface_click.open_shift_group(&btn_click, group_id, &click_entries, &click_cmds);
            });

            // Hover-glide between Shift-menu groups while a Shift dropdown is open.
            let motion = gtk4::EventControllerMotion::new();
            let surface_hover = self.clone();
            let btn_hover = btn.clone();
            let hover_entries = entries;
            let hover_cmds = commands;
            motion.connect_enter(move |_, _, _| {
                let already_open =
                    surface_hover.open_menu.borrow().as_ref().and_then(|(id, is_shift, _)| (*is_shift).then_some(*id));
                if let Some(open_id) = already_open
                    && open_id != group_id
                {
                    surface_hover.open_shift_group(&btn_hover, group_id, &hover_entries, &hover_cmds);
                }
            });
            btn.add_controller(motion);
            self.shift_items_box.append(&btn);
        }

        // User-defined custom quick-action pills directly on the right of the Shift bar.
        for custom in &config.custom {
            if !custom.enabled || custom.label.trim().is_empty() || custom.argv.is_empty() {
                continue;
            }
            let btn =
                gtk4::Button::builder().label(&custom.label).css_classes(["menubar-item", "shift-custom"]).build();
            btn.update_property(&[gtk4::accessible::Property::Label(&custom.label)]);
            let argv = custom.argv.clone();
            let surface_click = self.clone();
            btn.connect_clicked(move |_| {
                surface_click.close_dropdown();
                let _ = launching::spawn(&argv, None::<&HashMap<String, String>>);
            });
            self.shift_items_box.append(&btn);
        }
    }

    fn open_shift_group(
        &self,
        button: &gtk4::Button,
        group_id: i32,
        children: &[Entry],
        commands: &Rc<HashMap<i32, Vec<String>>>,
    ) {
        if let Some((open_id, true, _)) = self.open_menu.borrow().as_ref()
            && *open_id == group_id
        {
            self.close_dropdown();
            return;
        }
        self.close_dropdown();
        let cmds = Rc::clone(commands);
        let hooks = Rc::new(Hooks {
            chosen: Box::new(move |id| {
                if let Some(argv) = cmds.get(&id) {
                    let _ = launching::spawn(argv, None::<&HashMap<String, String>>);
                }
            }),
            opened: Box::new(|_| {}),
            closed: Box::new(|_| {}),
        });
        let menu = TrayMenu::new(children, hooks);
        menu.popover().set_parent(button);
        let open_slot = Rc::clone(&self.open_menu);
        let btn_slot = Rc::clone(&self.active_button);
        let btn_ref = button.clone();
        let eval = Rc::clone(&self.on_shift_eval);
        menu.popover().connect_closed(move |popover| {
            btn_ref.remove_css_class("active");
            if btn_slot.borrow().as_ref() == Some(&btn_ref) {
                btn_slot.borrow_mut().take();
            }
            if open_slot.borrow().as_ref().is_some_and(|(id, is_shift, _)| *is_shift && *id == group_id) {
                open_slot.borrow_mut().take();
            }
            let pop = popover.clone();
            let eval_idle = Rc::clone(&eval);
            glib::idle_add_local_once(move || {
                if pop.parent().is_some() {
                    pop.unparent();
                }
                eval_idle();
            });
        });
        button.add_css_class("active");
        self.active_button.replace(Some(button.clone()));
        self.open_menu.replace(Some((group_id, true, menu.clone())));
        menu.popup_at(0.0, f64::from(button.height().max(24)));
        menu.menu().grab_focus();
    }

    fn open_top_item(
        &self,
        button: &gtk4::Button,
        item_id: i32,
        children: &[Entry],
        bus: Option<&Connection>,
        target: Option<&MenuTarget>,
    ) {
        if let Some((open_id, false, _)) = self.open_menu.borrow().as_ref()
            && *open_id == item_id
        {
            self.close_dropdown();
            return;
        }
        self.close_dropdown();
        if children.is_empty() {
            if let (Some(bus), Some(target)) = (bus, target) {
                dbusmenu_event(bus, &target.service, &target.object_path, item_id, "clicked");
            }
            return;
        }
        let hooks = {
            let (bus_c, tgt_c) = (bus.cloned(), target.cloned());
            let (bus_o, tgt_o) = (bus.cloned(), target.cloned());
            let (bus_cl, tgt_cl) = (bus.cloned(), target.cloned());
            Rc::new(Hooks {
                chosen: Box::new(move |id| {
                    if let (Some(b), Some(t)) = (&bus_c, &tgt_c) {
                        dbusmenu_event(b, &t.service, &t.object_path, id, "clicked");
                    }
                }),
                opened: Box::new(move |id| {
                    if let (Some(b), Some(t)) = (bus_o.clone(), tgt_o.clone()) {
                        dbusmenu_event(&b, &t.service, &t.object_path, id, "opened");
                        dbus::spawn(async move {
                            dbusmenu_about_to_show(&b, &t.service, &t.object_path, id).await;
                        });
                    }
                }),
                closed: Box::new(move |id| {
                    if let (Some(b), Some(t)) = (&bus_cl, &tgt_cl) {
                        dbusmenu_event(b, &t.service, &t.object_path, id, "closed");
                    }
                }),
            })
        };
        let menu = TrayMenu::new(children, hooks);
        menu.popover().set_parent(button);
        let open_slot = Rc::clone(&self.open_menu);
        let btn_slot = Rc::clone(&self.active_button);
        let btn_ref = button.clone();
        menu.popover().connect_closed(move |popover| {
            btn_ref.remove_css_class("active");
            if btn_slot.borrow().as_ref() == Some(&btn_ref) {
                btn_slot.borrow_mut().take();
            }
            if open_slot.borrow().as_ref().is_some_and(|(id, is_shift, _)| !*is_shift && *id == item_id) {
                open_slot.borrow_mut().take();
            }
            let pop = popover.clone();
            glib::idle_add_local_once(move || {
                if pop.parent().is_some() {
                    pop.unparent();
                }
            });
        });
        button.add_css_class("active");
        self.active_button.replace(Some(button.clone()));
        self.open_menu.replace(Some((item_id, false, menu.clone())));
        menu.popup_at(0.0, f64::from(button.height().max(24)));
        menu.menu().grab_focus();
    }

    fn close_window(&self) {
        self.close_dropdown();
        self.window.close();
    }
}

type IndicatorHook = Box<dyn Fn(bool, bool, Option<String>)>;

struct ManagerInner {
    bus: Option<Connection>,
    registry: SharedRegistry,
    state_path: Option<PathBuf>,
    shift_config_path: Option<PathBuf>,
    shift_config: RefCell<ShiftMenuConfig>,
    shift_config_mtime: RefCell<Option<SystemTime>>,
    shift_held: Cell<bool>,
    shift_forced: SharedShiftForced,
    surfaces: RefCell<HashMap<String, TraySurface>>,
    entries: RefCell<Vec<Entry>>,
    last_target: RefCell<Option<MenuTarget>>,
    menu_subs: RefCell<Vec<Subscription>>,
    owner_sub: RefCell<Option<Subscription>>,
    on_state: RefCell<Option<IndicatorHook>>,
    reduced_motion: Cell<bool>,
}

/// Coordinates the `AppMenu` D-Bus registrar, stateful open/closed persistence, Shift-hold 3D flip
/// alternate menu, active menu reading, bar hairline indicators, and per-monitor 30 px slide-out trays.
#[derive(Clone)]
pub struct MenuBarManager(Rc<ManagerInner>);

impl MenuBarManager {
    /// Start the menu bar manager on `session_bus` (works gracefully even without a bus).
    #[must_use]
    pub fn start(session_bus: Option<Connection>) -> Self {
        let dirs = paths::resolve().ok();
        let state_path = dirs.as_ref().map(MenuBarSavedState::path);
        let shift_config_path = dirs.as_ref().map(ShiftMenuConfig::path);
        let saved = state_path.as_deref().map(MenuBarSavedState::load_or_default).unwrap_or_default();
        let shift_config = shift_config_path.as_deref().map(ShiftMenuConfig::load_or_default).unwrap_or_default();
        let shift_config_mtime = shift_config_path.as_deref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());

        let registry = Arc::new(Mutex::new(MenuRegistry::with_manual_open(saved.manual_open)));
        let shift_forced = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let manager = Self(Rc::new(ManagerInner {
            bus: session_bus.clone(),
            registry: Arc::clone(&registry),
            state_path,
            shift_config_path,
            shift_config: RefCell::new(shift_config),
            shift_config_mtime: RefCell::new(shift_config_mtime),
            shift_held: Cell::new(false),
            shift_forced: Arc::clone(&shift_forced),
            surfaces: RefCell::new(HashMap::new()),
            entries: RefCell::new(Vec::new()),
            last_target: RefCell::new(None),
            menu_subs: RefCell::new(Vec::new()),
            owner_sub: RefCell::new(None),
            on_state: RefCell::new(None),
            reduced_motion: Cell::new(false),
        }));

        if let Some(bus) = session_bus {
            let (tx, mut rx) = mpsc::unbounded::<Signal>();
            let weak = Rc::downgrade(&manager.0);
            glib::MainContext::default().spawn_local(async move {
                while let Some(sig) = rx.next().await {
                    let Some(inner) = weak.upgrade() else { break };
                    let mgr = Self(inner);
                    match sig {
                        Signal::Refresh => mgr.sync_active_menu(),
                        Signal::ApplyVisibility => {
                            mgr.persist_state();
                            mgr.apply_visibility();
                        }
                        Signal::SyncShift => mgr.sync_shift_faces(),
                    }
                }
            });

            // Export both com.canonical.AppMenu.Registrar and org.neodesk.Bar.MenuBar on session bus.
            let reg_bus = bus.clone();
            let reg_arc = Arc::clone(&registry);
            let forced_arc = Arc::clone(&shift_forced);
            let tx_clone = tx.clone();
            dbus::spawn(async move {
                let server = reg_bus.object_server();
                let _ = server
                    .at(
                        REGISTRAR_PATH,
                        dbus_ifaces::RegistrarInterface {
                            bus: reg_bus.clone(),
                            registry: Arc::clone(&reg_arc),
                            notify: tx_clone.clone(),
                        },
                    )
                    .await;
                let _ = reg_bus.request_name(REGISTRAR_BUS).await;
                let _ = server
                    .at(
                        NEODESK_MENUBAR_PATH,
                        dbus_ifaces::ControlInterface { registry: reg_arc, shift_forced: forced_arc, notify: tx_clone },
                    )
                    .await;
                let _ = reg_bus.request_name(NEODESK_MENUBAR_BUS).await;
            });

            // Automatically prune menus when an app disconnects from D-Bus.
            let weak_owner = Rc::downgrade(&manager.0);
            let sub = dbus::subscribe(
                &bus,
                dbus::rule(Some(dbus::DBUS), Some(dbus::DBUS), Some("NameOwnerChanged"), Some(dbus::DBUS_PATH)),
                move |msg| {
                    if let Ok((name, _old, new_owner)) = msg.body().deserialize::<(String, String, String)>()
                        && new_owner.is_empty()
                        && let Some(inner) = weak_owner.upgrade()
                    {
                        let changed = inner.registry.lock().is_ok_and(|mut r| r.prune_owner(&name));
                        if changed {
                            Self(inner).sync_active_menu();
                        }
                    }
                },
                || {},
            );
            manager.0.owner_sub.replace(Some(sub));
        }

        manager
    }

    /// Register a callback fired whenever `(available, open, focused_monitor)` changes so the active
    /// monitor's bar updates its hairline indicator cleanly.
    pub fn on_state_changed(&self, callback: impl Fn(bool, bool, Option<String>) + 'static) {
        self.0.on_state.replace(Some(Box::new(callback)));
    }

    /// Set reduced-motion preference (instant reveal/hide and instant Shift-menu flip when true).
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.0.reduced_motion.set(reduced);
        for surface in self.0.surfaces.borrow().values() {
            surface.flip_card.set_reduced_motion(reduced);
        }
    }

    /// Update physical `Shift` modifier state (broadcast in < 1 ms by `neodesk-comp`).
    pub fn set_shift_pressed(&self, pressed: bool) {
        if self.0.shift_held.replace(pressed) != pressed {
            self.sync_shift_faces();
        }
    }

    /// Create a 30 px slide-out tray surface for `monitor`.
    pub fn attach_monitor(&self, connector: &str, monitor: &gdk::Monitor) {
        let weak_eval = Rc::downgrade(&self.0);
        let on_shift_eval: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(inner) = weak_eval.upgrade() {
                Self(inner).sync_shift_faces();
            }
        });
        let weak_key = Rc::downgrade(&self.0);
        let on_local_shift_key: Rc<dyn Fn(bool)> = Rc::new(move |pressed| {
            if let Some(inner) = weak_key.upgrade() {
                Self(inner).set_shift_pressed(pressed);
            }
        });

        let surface = TraySurface::new(monitor, on_shift_eval, &on_local_shift_key);
        let entries = self.0.entries.borrow().clone();
        let target = self.0.last_target.borrow().clone();
        surface.populate(&entries, self.0.bus.as_ref(), target.as_ref());
        surface.populate_shift(&self.0.shift_config.borrow());
        let (_, open, focused_monitor) = self.state_with_monitor();
        let on_this_monitor = open && focused_monitor.as_deref().is_none_or(|m| m == connector);
        surface.set_open(on_this_monitor, self.0.reduced_motion.get());
        self.0.surfaces.borrow_mut().insert(connector.to_owned(), surface);
        self.sync_shift_faces();
    }

    /// Remove the tray surface when a monitor unplugs.
    pub fn detach_monitor(&self, connector: &str) {
        if let Some(surface) = self.0.surfaces.borrow_mut().remove(connector) {
            surface.close_window();
        }
    }

    /// Update focused window metadata (from Hyprland or `neodesk-comp` active-window events).
    pub fn set_focus(&self, app_id: Option<String>, window_id: Option<u32>) {
        self.set_focus_with_pid(app_id, window_id, None);
    }

    /// Update focused window metadata including its Unix PID.
    pub fn set_focus_with_pid(&self, app_id: Option<String>, window_id: Option<u32>, pid: Option<u32>) {
        self.set_focus_with_context(app_id, window_id, pid, None);
    }

    /// Update focused window metadata including its Unix PID and output connector name.
    pub fn set_focus_with_context(
        &self,
        app_id: Option<String>,
        window_id: Option<u32>,
        pid: Option<u32>,
        monitor: Option<String>,
    ) {
        if let Ok(mut reg) = self.0.registry.lock() {
            reg.set_focus_with_context(app_id, window_id, pid, monitor);
        }
        self.sync_active_menu();
    }

    /// Current `(available, open)` state.
    #[must_use]
    pub fn state(&self) -> (bool, bool) {
        self.0.registry.lock().map_or((false, false), |r| (r.is_available(), r.is_shown()))
    }

    /// Current `(available, open, focused_monitor)` state.
    #[must_use]
    pub fn state_with_monitor(&self) -> (bool, bool, Option<String>) {
        self.0
            .registry
            .lock()
            .map_or((false, false, None), |r| (r.is_available(), r.is_shown(), r.focused_monitor().map(str::to_owned)))
    }

    /// Strictly manual stateful toggle (called ONLY by clicking open space on the top bar or `Super+Alt+M`).
    #[must_use]
    pub fn toggle(&self) -> bool {
        let shown = self.0.registry.lock().is_ok_and(|mut r| r.toggle_manual());
        self.persist_state();
        self.apply_visibility();
        shown
    }

    fn persist_state(&self) {
        let Some(path) = self.0.state_path.as_deref() else { return };
        let Ok(reg) = self.0.registry.lock() else { return };
        let _ = MenuBarSavedState { manual_open: reg.manual_open() }.save(path);
    }

    fn reload_shift_config_if_changed(&self) {
        let Some(path) = self.0.shift_config_path.as_deref() else { return };
        let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if *self.0.shift_config_mtime.borrow() == mtime {
            return;
        }
        let fresh = ShiftMenuConfig::load_or_default(path);
        self.0.shift_config_mtime.replace(mtime);
        self.0.shift_config.replace(fresh.clone());
        for surface in self.0.surfaces.borrow().values() {
            surface.populate_shift(&fresh);
        }
    }

    fn sync_shift_faces(&self) {
        let forced = self.0.shift_forced.load(std::sync::atomic::Ordering::Relaxed);
        let shift_held = self.0.shift_held.get();
        if forced || shift_held {
            self.reload_shift_config_if_changed();
        }
        let enabled = self.0.shift_config.borrow().enabled;
        let reduced = self.0.reduced_motion.get();
        for surface in self.0.surfaces.borrow().values() {
            let active = should_show_shift_face(
                enabled,
                forced,
                surface.has_open_shift_dropdown(),
                surface.is_hovered(),
                shift_held,
            );
            surface.set_shift_active(active, reduced);
        }
    }

    fn apply_visibility(&self) {
        let (available, open, focused_monitor) = self.state_with_monitor();
        let reduced = self.0.reduced_motion.get();
        for (connector, surface) in self.0.surfaces.borrow().iter() {
            let show_here = open && focused_monitor.as_deref().is_none_or(|m| m == connector);
            surface.set_open(show_here, reduced);
        }
        self.sync_shift_faces();
        if let Some(cb) = self.0.on_state.borrow().as_ref() {
            cb(available, open, focused_monitor);
        }
    }

    fn sync_active_menu(&self) {
        let target = self.0.registry.lock().ok().and_then(|r| r.active_target().cloned());
        if *self.0.last_target.borrow() == target {
            self.apply_visibility();
            return;
        }
        self.0.last_target.replace(target.clone());
        self.0.menu_subs.borrow_mut().clear();

        let Some(target) = target else {
            self.0.entries.borrow_mut().clear();
            for surface in self.0.surfaces.borrow().values() {
                surface.populate(&[], None, None);
            }
            self.apply_visibility();
            return;
        };

        let Some(bus) = self.0.bus.clone() else {
            self.apply_visibility();
            return;
        };

        // Subscribe to DBusMenu LayoutUpdated for live dynamic menus (e.g. File -> Recent Files).
        let weak_sub = Rc::downgrade(&self.0);
        let sub_target = target.clone();
        let sub = dbus::subscribe(
            &bus,
            dbus::rule(Some(&target.service), Some(DBUSMENU_IFACE), Some("LayoutUpdated"), Some(&target.object_path)),
            move |_| {
                if let Some(inner) = weak_sub.upgrade() {
                    Self(inner).fetch_layout(sub_target.clone());
                }
            },
            || {},
        );
        self.0.menu_subs.borrow_mut().push(sub);
        self.fetch_layout(target);
        self.apply_visibility();
    }

    fn fetch_layout(&self, target: MenuTarget) {
        let Some(bus) = self.0.bus.clone() else { return };
        let weak = Rc::downgrade(&self.0);
        dbus::spawn(async move {
            let Some(lines) = read_dbusmenu(&bus, &target.service, &target.object_path).await else { return };
            let Some(inner) = weak.upgrade() else { return };
            if inner.last_target.borrow().as_ref() != Some(&target) {
                return;
            }
            inner.entries.replace(lines.clone());
            for surface in inner.surfaces.borrow().values() {
                surface.populate(&lines, Some(&bus), Some(&target));
            }
            Self(inner).apply_visibility();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_target(service: &str) -> MenuTarget {
        MenuTarget { service: service.into(), object_path: "/MenuBar".into(), owner: service.into() }
    }

    #[test]
    fn strips_dbusmenu_mnemonics_cleanly() {
        assert_eq!(strip_mnemonic("_File"), "File");
        assert_eq!(strip_mnemonic("Save _As…"), "Save As…");
        assert_eq!(strip_mnemonic("A__B"), "A_B");
        assert_eq!(strip_mnemonic("Help"), "Help");
    }

    #[test]
    fn manual_toggle_never_auto_closes_and_persists_across_menu_apps() {
        let mut reg = MenuRegistry::default();
        assert!(!reg.is_available());
        assert!(!reg.toggle_manual(), "cannot open tray when no menu is available");

        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.register_app("org.gimp.GIMP", sample_target(":1.20"));
        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.is_available());
        assert!(!reg.is_shown(), "starts hidden until user clicks open bar space or presses Super+Alt+M");

        // Manual open
        assert!(reg.toggle_manual());
        assert!(reg.is_shown());

        // Switching to another app WITH a menu keeps the tray open seamlessly
        reg.set_focus(Some("org.gimp.GIMP".into()), None);
        assert!(reg.is_shown());
        assert_eq!(reg.active_target().map(|t| t.service.as_str()), Some(":1.20"));

        // Switching to an app WITHOUT a menu hides while unavailable, then restores when returning
        reg.set_focus(Some("org.neodesk.Terminal".into()), None);
        assert!(!reg.is_available());
        assert!(!reg.is_shown());

        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.is_shown(), "manual open preference persists when returning to a menu-enabled app");

        // Only explicit manual toggle closes it
        assert!(!reg.toggle_manual());
        assert!(!reg.is_shown());
    }

    #[test]
    fn persisted_manual_open_restores_automatically_when_menu_app_is_focused() {
        let mut reg = MenuRegistry::with_manual_open(true);
        assert!(reg.manual_open());
        assert!(!reg.is_shown(), "stays hidden until a menu-enabled window is focused");

        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.is_shown(), "saved open state opens automatically once focus lands on a menu app");
    }

    #[test]
    fn shift_face_activation_requires_hover_and_shift_or_open_dropdown() {
        assert!(!should_show_shift_face(true, false, false, false, false));
        assert!(!should_show_shift_face(true, false, false, true, false));
        assert!(!should_show_shift_face(true, false, false, false, true));
        assert!(should_show_shift_face(true, false, false, true, true));
        // Once a Shift dropdown is open, releasing Shift or leaving the strip keeps it open until dismissed.
        assert!(should_show_shift_face(true, false, true, false, false));
        // Programmatic D-Bus preview mode flips when enabled.
        assert!(should_show_shift_face(true, true, false, false, false));
        // Explicitly disabled config suppresses Shift mode completely.
        assert!(!should_show_shift_face(false, true, true, true, true));
    }

    #[test]
    fn prunes_registrations_when_dbus_owner_exits() {
        let mut reg = MenuRegistry::default();
        reg.register_window(42, sample_target(":1.99"));
        reg.set_focus(None, Some(42));
        assert!(reg.is_available());
        assert!(reg.prune_owner(":1.99"));
        assert!(!reg.is_available());
    }

    #[test]
    fn pid_matching_resolves_xwayland_registrar_menus_on_hyprland() {
        let mut reg = MenuRegistry::default();
        let target = sample_target(":1.99");
        reg.register_window(0x0040_0001, target.clone());
        reg.register_pid(4242, target);

        // Hyprland reports class + PID with no 32-bit X11 window ID.
        reg.set_focus_with_pid(Some("vlc".into()), None, Some(4242));
        assert!(reg.is_available());
        assert!(reg.toggle_manual());

        // Switching to a terminal without a menu hides availability cleanly.
        reg.set_focus_with_pid(Some("kitty".into()), None, Some(1001));
        assert!(!reg.is_available());
        assert!(!reg.is_shown());
    }

    #[test]
    fn empty_workspace_and_non_menu_active_windows_never_borrow_another_windows_menu() {
        let mut reg = MenuRegistry::default();
        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.register_app("*", sample_target(":1.99"));
        reg.register_window(77, sample_target(":1.77"));

        // Empty workspace / no focused window must never display a background app's menu.
        reg.set_focus_with_context(None, None, None, None);
        assert!(reg.active_target().is_none());
        assert!(!reg.is_available());
        assert!(!reg.toggle_manual());

        // Active window without its own menu must never inherit wildcard or another app's menu.
        reg.set_focus_with_context(Some("org.neodesk.Terminal".into()), None, Some(9930), Some("eDP-1".into()));
        assert!(reg.active_target().is_none());
        assert!(!reg.is_available());

        // Active window WITH a menu binds strictly to its own target and its own monitor.
        reg.set_focus_with_context(Some("org.neodesk.Edit".into()), None, Some(4040), Some("DVI-I-1".into()));
        assert_eq!(reg.active_target().map(|t| t.service.as_str()), Some(":1.10"));
        assert!(reg.toggle_manual());
        assert!(reg.is_shown());
        assert!(reg.applies_to_monitor("DVI-I-1"));
        assert!(!reg.applies_to_monitor("eDP-1"));

        // Switching to an empty workspace clears availability and hides the tray immediately.
        reg.set_focus_with_context(None, None, None, None);
        assert!(!reg.is_available());
        assert!(!reg.is_shown());
    }
}
