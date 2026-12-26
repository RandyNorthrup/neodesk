// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Slide-out Top Bar Tray (`neodesk.bar.menubar`).
//!
//! Keeps NeoDesk's 30 px top bar clean while providing an always-available 30 px slide-out bar
//! directly beneath it:
//!
//! - **Discreet symmetrical indicator:** a centered bottom hairline with a subtle accent glow on the top bar
//!   signalling the slide-out drawer.
//! - **App Menu Bar (front face):** when the focused app exports a menu bar
//!   (`com.canonical.AppMenu.Registrar` + `com.canonical.dbusmenu`, or native Wayland registration via
//!   `org.neodesk.Bar.MenuBar`), displays `File  Edit  View  Help …` reusing [`crate::traymenu::TrayMenu`].
//! - **Customizable Smart Widget & Action Bar (secondary face):** when the focused window has no menu bar
//!   (or on an empty workspace), the slide-out defaults directly to the customizable secondary strip with
//!   smart widgets (`Media`, `Weather`, `System Monitor`, `Storage`, `Network`, `Power`, `Uptime`,
//!   `Quick Actions`), Left/Center/Right arrangement, and a right-side Settings Gear customizer. When an
//!   app menu is active, hovering the slide-out and holding `Shift` performs NeoDesk's 3D [`FlipCard`]
//!   turn to flip seamlessly to the secondary widget strip.
//! - **Stateful manual toggle:** opened and closed *only* by clicking open space on the top bar (or the
//!   indicator) or pressing `Super+Alt+M` (`neodesk bar menubar toggle`), persisted to
//!   `$XDG_STATE_HOME/neodesk/menubar.state`.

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
use crate::menubar_widgets::{SecondaryStrip, StripTelemetry};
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
.neodesk-menubar-strip button.menubar-item:hover,
.neodesk-menubar-strip button.menubar-item.active {
  background: rgba(183, 110, 121, 0.42);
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

    /// Whether the focused app currently exposes its own DBusMenu bar (when `false`, the slide-out
    /// tray defaults cleanly to the customizable secondary widget & actions strip).
    #[must_use]
    pub fn has_app_menu(&self) -> bool {
        self.active_target().is_some()
    }

    /// Whether the slide-out tray can be opened right now (always `true` so windows without a menu
    /// bar and empty workspaces still get the customizable secondary widget strip).
    #[must_use]
    pub const fn is_available(&self) -> bool {
        true
    }

    /// Whether the slide-out tray should be visibly expanded right now.
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        self.manual_open
    }

    /// Toggle manual open/closed state (always available; returns the new shown state).
    pub fn toggle_manual(&mut self) -> bool {
        self.manual_open = !self.manual_open;
        self.is_shown()
    }

    /// Explicitly set manual open/closed state (`Show` / `Hide`).
    pub fn set_manual(&mut self, open: bool) -> bool {
        self.manual_open = open;
        self.is_shown()
    }
}

/// Pure predicate deciding whether a tray surface should display the secondary smart-widget &
/// actions face: always shown by default when the focused window has no app menu, or when hovering
/// an app menu bar while holding `Shift` (or keeping an open secondary dropdown / Settings popover).
#[allow(clippy::fn_params_excessive_bools)] // six orthogonal state flags for the menu flip guard
#[must_use]
pub const fn should_show_secondary_face(
    has_app_menu: bool,
    shift_enabled: bool,
    forced: bool,
    popover_open: bool,
    hovered: bool,
    shift_held: bool,
) -> bool {
    !has_app_menu || (shift_enabled && (forced || popover_open || (hovered && shift_held)))
}

/// Legacy Shift-flip guard when an app menu is active (`has_app_menu == true`).
#[allow(clippy::fn_params_excessive_bools)]
#[must_use]
pub const fn should_show_shift_face(
    enabled: bool,
    forced: bool,
    dropdown_open: bool,
    hovered: bool,
    shift_held: bool,
) -> bool {
    should_show_secondary_face(true, enabled, forced, dropdown_open, hovered, shift_held)
}

/// Commands dispatched from D-Bus handlers onto GTK's main loop.
#[derive(Debug, Clone, Copy)]
enum Signal {
    Refresh,
    ApplyVisibility,
    SyncShift,
    OpenCustomizer,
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

        fn open_customizer(&self) -> bool {
            if let Ok(mut reg) = self.registry.lock() {
                reg.set_manual(true);
            }
            let _ = self.notify.unbounded_send(Signal::OpenCustomizer);
            true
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

type OpenMenuSlot = Rc<RefCell<Option<(i32, bool, TrayMenu)>>>;

/// One monitor's 30 px slide-out Top Bar Tray window, featuring a 3D [`FlipCard`] between the
/// focused app's menus and the customizable Secondary Smart Widget & Quick Actions Strip.
#[derive(Clone)]
struct TraySurface {
    window: gtk4::Window,
    revealer: gtk4::Revealer,
    flip_card: FlipCard,
    items_box: gtk4::Box,
    secondary: SecondaryStrip,
    open_menu: OpenMenuSlot,
    active_button: Rc<RefCell<Option<gtk4::Button>>>,
    hovered: Rc<Cell<bool>>,
}

impl TraySurface {
    #[allow(clippy::too_many_lines)] // constructs paired app/secondary strips, FlipCard, and hover/key controllers
    fn new(
        monitor: &gdk::Monitor,
        telemetry: &StripTelemetry,
        initial_config: &ShiftMenuConfig,
        on_shift_eval: &Rc<dyn Fn()>,
        on_local_shift_key: &Rc<dyn Fn(bool)>,
        on_config_changed: Rc<dyn Fn(ShiftMenuConfig)>,
    ) -> Self {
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

        let open_menu: OpenMenuSlot = Rc::new(RefCell::new(None));
        let active_button: Rc<RefCell<Option<gtk4::Button>>> = Rc::new(RefCell::new(None));
        let hovered = Rc::new(Cell::new(false));

        let open_menu_group = Rc::clone(&open_menu);
        let active_btn_group = Rc::clone(&active_button);
        let eval_group = Rc::clone(on_shift_eval);
        let open_group_fn = Rc::new(
            move |button: &gtk4::Button,
                  group_id: i32,
                  children: &[Entry],
                  commands: &Rc<HashMap<i32, Vec<String>>>| {
                open_secondary_group_menu(
                    &open_menu_group,
                    &active_btn_group,
                    &eval_group,
                    button,
                    group_id,
                    children,
                    commands,
                );
            },
        );

        let open_menu_hover = Rc::clone(&open_menu);
        let active_btn_hover = Rc::clone(&active_button);
        let eval_hover = Rc::clone(on_shift_eval);
        let hover_group_fn = Rc::new(
            move |button: &gtk4::Button,
                  group_id: i32,
                  children: &[Entry],
                  commands: &Rc<HashMap<i32, Vec<String>>>| {
                let already_open =
                    open_menu_hover.borrow().as_ref().and_then(|(id, is_shift, _)| (*is_shift).then_some(*id));
                if let Some(open_id) = already_open
                    && open_id != group_id
                {
                    open_secondary_group_menu(
                        &open_menu_hover,
                        &active_btn_hover,
                        &eval_hover,
                        button,
                        group_id,
                        children,
                        commands,
                    );
                }
            },
        );

        let open_menu_close = Rc::clone(&open_menu);
        let active_btn_close = Rc::clone(&active_button);
        let close_menus_fn = Rc::new(move || {
            close_dropdown_slots(&open_menu_close, &active_btn_close);
        });

        // Back face: Customizable Smart Widget & Quick Actions Strip (with right-side Settings Gear).
        let secondary = SecondaryStrip::new(
            telemetry,
            initial_config.clone(),
            Rc::clone(on_shift_eval),
            on_config_changed,
            open_group_fn,
            hover_group_fn,
            close_menus_fn,
        );
        let secondary_widget = secondary.widget();

        let flip_card = FlipCard::new_with_axis(&app_strip, &secondary_widget, FlipAxis::Vertical);
        flip_card.set_hexpand(true);

        let revealer = gtk4::Revealer::builder()
            .child(&flip_card)
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(SLIDE_DURATION_MS)
            .reveal_child(false)
            .build();

        let motion = gtk4::EventControllerMotion::new();
        {
            let hovered = Rc::clone(&hovered);
            let eval = Rc::clone(on_shift_eval);
            motion.connect_enter(move |_, _, _| {
                hovered.set(true);
                eval();
            });
        }
        {
            let hovered = Rc::clone(&hovered);
            let eval = Rc::clone(on_shift_eval);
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
        revealer.connect_child_revealed_notify(move |rev| {
            if !rev.is_child_revealed()
                && !rev.reveals_child()
                && let Some(win) = win_weak.upgrade()
            {
                win.set_exclusive_zone(0);
                win.set_visible(false);
            }
        });

        Self { window, revealer, flip_card, items_box, secondary, open_menu, active_button, hovered }
    }

    fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    fn has_open_shift_dropdown(&self) -> bool {
        self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| *is_shift) || self.secondary.has_open_popover()
    }

    fn set_shift_active(&self, active: bool, reduced_motion: bool) {
        self.flip_card.set_reduced_motion(reduced_motion);
        if self.flip_card.showing_back() == active {
            return;
        }
        // Close any dropdown/popover attached to the outgoing face before flipping away.
        let open_matches_outgoing =
            self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| *is_shift != active);
        if open_matches_outgoing {
            self.close_dropdown();
        }
        if !active {
            self.secondary.close_popover();
        }
        self.flip_card.flip_to(active);
    }

    fn set_open(&self, open: bool, default_secondary: bool, reduced_motion: bool) {
        self.flip_card.set_reduced_motion(reduced_motion);
        self.revealer.set_transition_duration(if reduced_motion { 0 } else { SLIDE_DURATION_MS });
        if open {
            if !self.window.is_visible() {
                if default_secondary {
                    self.flip_card.show_back();
                } else {
                    self.flip_card.show_front();
                }
            }
            self.window.set_exclusive_zone(HEIGHT_PX);
            if reduced_motion {
                self.revealer.set_reveal_child(true);
                self.window.set_visible(true);
                self.window.present();
            } else {
                self.window.set_visible(true);
                self.revealer.set_reveal_child(true);
                self.window.present();
            }
        } else {
            self.hovered.set(false);
            self.close_dropdown();
            self.secondary.close_popover();
            // Release exclusive zone immediately as the slide-up begins so windows underneath
            // smoothly glide back up in synchronized 180 ms lockstep instead of jumping afterward (`H190`).
            self.window.set_exclusive_zone(0);
            self.revealer.set_reveal_child(false);
            if reduced_motion {
                self.window.set_visible(false);
            }
        }
    }

    fn close_dropdown(&self) {
        close_dropdown_slots(&self.open_menu, &self.active_button);
    }

    fn open_customizer(&self) {
        self.flip_card.show_back();
        self.secondary.open_customizer();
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
            btn.connect_clicked(move |btn_click| {
                surface_click.open_top_item(btn_click, entry_id, &children, bus_click.as_ref(), target_click.as_ref());
            });

            // Hover-glide between top-level app menus while an app dropdown is already open.
            let motion = gtk4::EventControllerMotion::new();
            let surface_hover = self.clone();
            let bus_hover = bus.cloned();
            let target_hover = target.cloned();
            let btn_hover = btn.downgrade();
            let hover_children = entry.children.clone().unwrap_or_default();
            motion.connect_enter(move |_, _, _| {
                let Some(btn_hover) = btn_hover.upgrade() else { return };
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
        if self.open_menu.borrow().as_ref().is_some_and(|(_, is_shift, _)| *is_shift) {
            self.close_dropdown();
        }
        self.secondary.apply_config(config);
    }

    fn open_top_item(
        &self,
        button: &gtk4::Button,
        item_id: i32,
        children: &[Entry],
        bus: Option<&Connection>,
        target: Option<&MenuTarget>,
    ) {
        let is_same =
            self.open_menu.borrow().as_ref().is_some_and(|(open_id, is_shift, _)| !*is_shift && *open_id == item_id);
        if is_same {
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
            let same_btn = btn_slot.borrow().as_ref() == Some(&btn_ref);
            if same_btn {
                btn_slot.borrow_mut().take();
            }
            let same_open = open_slot.borrow().as_ref().is_some_and(|(id, is_shift, _)| !*is_shift && *id == item_id);
            if same_open {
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
        // Clear menu buttons on monitor unplug so click/motion closures release `TraySurface` (`H13`).
        while let Some(child) = self.items_box.first_child() {
            self.items_box.remove(&child);
        }
        self.secondary.teardown();
        self.window.close();
    }
}

fn close_dropdown_slots(open_menu: &OpenMenuSlot, active_button: &Rc<RefCell<Option<gtk4::Button>>>) {
    let taken_menu = open_menu.borrow_mut().take();
    if let Some((_, _, menu)) = taken_menu {
        menu.popover().popdown();
    }
    let taken_btn = active_button.borrow_mut().take();
    if let Some(btn) = taken_btn {
        btn.remove_css_class("active");
    }
}

fn open_secondary_group_menu(
    open_menu: &OpenMenuSlot,
    active_button: &Rc<RefCell<Option<gtk4::Button>>>,
    on_shift_eval: &Rc<dyn Fn()>,
    button: &gtk4::Button,
    group_id: i32,
    children: &[Entry],
    commands: &Rc<HashMap<i32, Vec<String>>>,
) {
    let is_same = open_menu.borrow().as_ref().is_some_and(|(open_id, is_shift, _)| *is_shift && *open_id == group_id);
    if is_same {
        close_dropdown_slots(open_menu, active_button);
        return;
    }
    close_dropdown_slots(open_menu, active_button);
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
    let open_slot = Rc::clone(open_menu);
    let btn_slot = Rc::clone(active_button);
    let btn_ref = button.clone();
    let eval = Rc::clone(on_shift_eval);
    menu.popover().connect_closed(move |popover| {
        btn_ref.remove_css_class("active");
        let same_btn = btn_slot.borrow().as_ref() == Some(&btn_ref);
        if same_btn {
            btn_slot.borrow_mut().take();
        }
        let same_open = open_slot.borrow().as_ref().is_some_and(|(id, is_shift, _)| *is_shift && *id == group_id);
        if same_open {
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
    active_button.replace(Some(button.clone()));
    open_menu.replace(Some((group_id, true, menu.clone())));
    menu.popup_at(0.0, f64::from(button.height().max(24)));
    menu.menu().grab_focus();
}

type IndicatorHook = Box<dyn Fn(bool, bool, Option<String>)>;

struct ManagerInner {
    bus: Option<Connection>,
    registry: SharedRegistry,
    state_path: Option<PathBuf>,
    shift_config_path: Option<PathBuf>,
    shift_config: RefCell<ShiftMenuConfig>,
    shift_config_mtime: RefCell<Option<SystemTime>>,
    telemetry: StripTelemetry,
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
        let saved = state_path.as_deref().map_or_default(MenuBarSavedState::load_or_default);
        let shift_config = shift_config_path.as_deref().map_or_default(ShiftMenuConfig::load_or_default);
        let shift_config_mtime = shift_config_path.as_deref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());

        let telemetry = StripTelemetry::new(&shift_config.widget_settings.weather_location);
        let registry = Arc::new(Mutex::new(MenuRegistry::with_manual_open(saved.manual_open)));
        let shift_forced = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let manager = Self(Rc::new(ManagerInner {
            bus: session_bus.clone(),
            registry: Arc::clone(&registry),
            state_path,
            shift_config_path,
            shift_config: RefCell::new(shift_config),
            shift_config_mtime: RefCell::new(shift_config_mtime),
            telemetry,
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
                        Signal::OpenCustomizer => {
                            mgr.persist_state();
                            mgr.apply_visibility();
                            mgr.open_customizer_popover();
                        }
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

        let weak_cfg = Rc::downgrade(&self.0);
        let on_config_changed: Rc<dyn Fn(ShiftMenuConfig)> = Rc::new(move |updated| {
            if let Some(inner) = weak_cfg.upgrade() {
                Self(inner).save_and_apply_shift_config(&updated);
            }
        });

        let initial_cfg = self.0.shift_config.borrow().clone();
        let surface = TraySurface::new(
            monitor,
            &self.0.telemetry,
            &initial_cfg,
            &on_shift_eval,
            &on_local_shift_key,
            on_config_changed,
        );
        let entries = self.0.entries.borrow().clone();
        let target = self.0.last_target.borrow().clone();
        surface.populate(&entries, self.0.bus.as_ref(), target.as_ref());
        let (_, open, focused_monitor) = self.state_with_monitor();
        let has_app_menu = self.has_app_menu();
        let on_this_monitor = open && focused_monitor.as_deref().is_none_or(|m| m == connector);
        let reduced = self.0.reduced_motion.get();
        self.0.surfaces.borrow_mut().insert(connector.to_owned(), surface.clone());
        self.0.telemetry.set_active(open);
        self.sync_shift_faces();
        if on_this_monitor {
            // Defer initial cold-start reveal briefly so the top bar's 30 px exclusive zone commits first.
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                surface.set_open(true, !has_app_menu, reduced);
            });
        } else {
            surface.set_open(false, !has_app_menu, reduced);
        }
    }

    /// Remove the tray surface when a monitor unplugs.
    pub fn detach_monitor(&self, connector: &str) {
        let surface = self.0.surfaces.borrow_mut().remove(connector);
        if let Some(surface) = surface {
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

    /// Whether the currently focused window exports an app menu bar.
    #[must_use]
    pub fn has_app_menu(&self) -> bool {
        self.0.registry.lock().is_ok_and(|r| r.has_app_menu())
    }

    fn save_and_apply_shift_config(&self, updated: &ShiftMenuConfig) {
        if let Some(path) = self.0.shift_config_path.as_deref() {
            let _ = updated.save(path);
            let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
            self.0.shift_config_mtime.replace(mtime);
        }
        self.0.telemetry.set_weather_location(&updated.widget_settings.weather_location);
        self.0.shift_config.replace(updated.clone());
        for surface in self.0.surfaces.borrow().values() {
            surface.populate_shift(updated);
        }
    }

    fn open_customizer_popover(&self) {
        let focused = self.state_with_monitor().2;
        let surfaces = self.0.surfaces.borrow();
        let target = focused.as_deref().and_then(|mon| surfaces.get(mon)).or_else(|| surfaces.values().next()).cloned();
        drop(surfaces);
        if let Some(surface) = target {
            glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
                surface.open_customizer();
            });
        }
    }

    fn reload_shift_config_if_changed(&self) {
        let Some(path) = self.0.shift_config_path.as_deref() else { return };
        let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if *self.0.shift_config_mtime.borrow() == mtime {
            return;
        }
        let fresh = ShiftMenuConfig::load_or_default(path);
        self.0.shift_config_mtime.replace(mtime);
        self.0.telemetry.set_weather_location(&fresh.widget_settings.weather_location);
        self.0.shift_config.replace(fresh.clone());
        for surface in self.0.surfaces.borrow().values() {
            surface.populate_shift(&fresh);
        }
    }

    fn sync_shift_faces(&self) {
        let forced = self.0.shift_forced.load(std::sync::atomic::Ordering::Relaxed);
        let shift_held = self.0.shift_held.get();
        let has_app_menu = self.has_app_menu();
        if !has_app_menu || forced || shift_held {
            self.reload_shift_config_if_changed();
        }
        let enabled = self.0.shift_config.borrow().enabled;
        let reduced = self.0.reduced_motion.get();
        for surface in self.0.surfaces.borrow().values() {
            let active = should_show_secondary_face(
                has_app_menu,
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
        let has_app_menu = self.has_app_menu();
        let reduced = self.0.reduced_motion.get();
        self.0.telemetry.set_active(open);
        for (connector, surface) in self.0.surfaces.borrow().iter() {
            let show_here = open && focused_monitor.as_deref().is_none_or(|m| m == connector);
            surface.set_open(show_here, !has_app_menu, reduced);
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
        assert!(reg.is_available(), "slide-out bar is always available, defaulting to secondary widgets");
        assert!(!reg.has_app_menu());
        assert!(!reg.is_shown(), "starts hidden until user clicks open bar space or presses Super+Alt+M");

        // Can open even when no app menu is present (defaults to secondary widget strip).
        assert!(reg.toggle_manual());
        assert!(reg.is_shown());
        assert!(!reg.toggle_manual());

        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.register_app("org.gimp.GIMP", sample_target(":1.20"));
        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.has_app_menu());
        assert!(!reg.is_shown());

        // Manual open
        assert!(reg.toggle_manual());
        assert!(reg.is_shown());

        // Switching to another app WITH a menu keeps the tray open seamlessly
        reg.set_focus(Some("org.gimp.GIMP".into()), None);
        assert!(reg.is_shown());
        assert!(reg.has_app_menu());
        assert_eq!(reg.active_target().map(|t| t.service.as_str()), Some(":1.20"));

        // Switching to an app WITHOUT a menu keeps the slide-out open and switches cleanly to secondary face
        reg.set_focus(Some("org.neodesk.Terminal".into()), None);
        assert!(reg.is_available());
        assert!(!reg.has_app_menu());
        assert!(reg.is_shown(), "stays open showing the secondary widget strip for apps without a menu bar");

        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.is_shown(), "manual open preference persists when returning to a menu-enabled app");
        assert!(reg.has_app_menu());

        // Only explicit manual toggle closes it
        assert!(!reg.toggle_manual());
        assert!(!reg.is_shown());
    }

    #[test]
    fn persisted_manual_open_restores_automatically_when_menu_app_is_focused() {
        let mut reg = MenuRegistry::with_manual_open(true);
        assert!(reg.manual_open());
        assert!(reg.is_shown(), "saved open state opens immediately in secondary widget mode");
        assert!(!reg.has_app_menu());

        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.set_focus(Some("org.neodesk.Edit".into()), None);
        assert!(reg.is_shown());
        assert!(reg.has_app_menu());
    }

    #[test]
    fn shift_face_activation_requires_hover_and_shift_or_open_dropdown() {
        // Without an app menu, the secondary widget face is ALWAYS the default.
        assert!(should_show_secondary_face(false, true, false, false, false, false));
        assert!(should_show_secondary_face(false, false, false, false, false, false));
        // With an app menu, hovering + Shift (or open dropdown / forced preview) flips to the secondary face.
        assert!(!should_show_shift_face(true, false, false, false, false));
        assert!(!should_show_shift_face(true, false, false, true, false));
        assert!(!should_show_shift_face(true, false, false, false, true));
        assert!(should_show_shift_face(true, false, false, true, true));
        // Once a secondary dropdown/customizer is open, releasing Shift keeps it open until dismissed.
        assert!(should_show_shift_face(true, false, true, false, false));
        // Programmatic D-Bus preview mode flips when enabled.
        assert!(should_show_shift_face(true, true, false, false, false));
        // Explicitly disabled config suppresses Shift-flip over app menus (while still defaulting to secondary when no app menu).
        assert!(!should_show_shift_face(false, true, true, true, true));
    }

    #[test]
    fn prunes_registrations_when_dbus_owner_exits() {
        let mut reg = MenuRegistry::default();
        reg.register_window(42, sample_target(":1.99"));
        reg.set_focus(None, Some(42));
        assert!(reg.has_app_menu());
        assert!(reg.prune_owner(":1.99"));
        assert!(!reg.has_app_menu());
        assert!(reg.is_available());
    }

    #[test]
    fn pid_matching_resolves_xwayland_registrar_menus_on_hyprland() {
        let mut reg = MenuRegistry::default();
        let target = sample_target(":1.99");
        reg.register_window(0x0040_0001, target.clone());
        reg.register_pid(4242, target);

        // Hyprland reports class + PID with no 32-bit X11 window ID.
        reg.set_focus_with_pid(Some("vlc".into()), None, Some(4242));
        assert!(reg.has_app_menu());
        assert!(reg.toggle_manual());

        // Switching to a terminal without a menu switches to secondary mode while keeping tray open.
        reg.set_focus_with_pid(Some("kitty".into()), None, Some(1001));
        assert!(!reg.has_app_menu());
        assert!(reg.is_available());
        assert!(reg.is_shown());
    }

    #[test]
    fn empty_workspace_and_non_menu_active_windows_never_borrow_another_windows_menu() {
        let mut reg = MenuRegistry::default();
        reg.register_app("org.neodesk.Edit", sample_target(":1.10"));
        reg.register_app("*", sample_target(":1.99"));
        reg.register_window(77, sample_target(":1.77"));

        // Empty workspace / no focused window must never borrow a background app's menu (defaults to secondary).
        reg.set_focus_with_context(None, None, None, None);
        assert!(reg.active_target().is_none());
        assert!(!reg.has_app_menu());
        assert!(reg.is_available());

        // Active window without its own menu must never inherit wildcard or another app's menu.
        reg.set_focus_with_context(Some("org.neodesk.Terminal".into()), None, Some(9930), Some("eDP-1".into()));
        assert!(reg.active_target().is_none());
        assert!(!reg.has_app_menu());

        // Active window WITH a menu binds strictly to its own target and its own monitor.
        reg.set_focus_with_context(Some("org.neodesk.Edit".into()), None, Some(4040), Some("DVI-I-1".into()));
        assert_eq!(reg.active_target().map(|t| t.service.as_str()), Some(":1.10"));
        assert!(reg.has_app_menu());
        assert!(reg.toggle_manual());
        assert!(reg.is_shown());
        assert!(reg.applies_to_monitor("DVI-I-1"));
        assert!(!reg.applies_to_monitor("eDP-1"));

        // Switching to an empty workspace drops the app menu target and defaults cleanly to secondary widgets.
        reg.set_focus_with_context(None, None, None, None);
        assert!(!reg.has_app_menu());
        assert!(reg.is_shown());
    }
}
