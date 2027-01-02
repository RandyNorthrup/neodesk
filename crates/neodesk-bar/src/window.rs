// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The bar surface: one per monitor, 30 px at the top, the owner's Waybar recreated (`neodesk.bar.window`).
//!
//! Look (`~/.config/waybar/style.css`): DejaVu Sans 12 px; a rose gold gradient (#b76e79, #e0bfb8, #b76e79) with
//! #2b1a1e text; workspace buttons 0 8 px, #5c3a40, the active one white on rgba(43, 26, 30, 0.35); every other item
//! padded 0 10 px. Layout: workspaces on the left, the clock in the middle, Bluetooth, network, volume, battery and the
//! tray on the right.
//!
//! Hovering an item shows Waybar's tooltip for it (tooltip.rs): none on the clock or on Bluetooth, the text on the
//! network item, the output's name on the volume item and the time estimate on the battery item (text.rs).
//!
//! An item with a command configured runs it, as Waybar's `on-click` (or `on-click-right`) did, with
//! `DROPDOWN_ANCHOR` set to where the item is so a flyout program can hang from it. Without one, a left click opens
//! the item's flyout built into the bar (bars.rs).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_core::config::BarConfig;
use neodesk_services::notifications::StateSnapshot;

use crate::flyouts::frame::Anchor;
use crate::icons::{self, StatusIcon};
use crate::label::BarLabel;
use crate::sources::{Workspace, Workspaces};
use crate::text::{self, BatterySnapshot, BluetoothState, NetworkState, VolumeState};
use crate::thumbnails::{Preview, Store};
use crate::tooltip::{self, Browse, Query, Tooltip, py_round};
use crate::{layer, log, theming, tray};

/// The bar's height.
pub const HEIGHT_PX: i32 = 30;
/// The bar's layer namespace and CSS class.
pub const NAMESPACE: &str = "neodesk-bar";
const LEFT_BUTTON: u32 = 1;
const RIGHT_BUTTON: u32 = 3;
const SHELL: &str = "/bin/sh";
/// Read by the flyouts' dropdown.py: `x,width,bar_width` of the clicked item.
pub const ANCHOR_ENV: &str = "DROPDOWN_ANCHOR";
/// NeoDesk's own preload must not reach the commands it starts.
const DROPPED_ENV: [&str; 1] = ["LD_PRELOAD"];
/// The items on the right, in order.
pub const RIGHT_ITEMS: [&str; 5] = ["bluetooth", "network", "volume", "battery", "notifications"];
const CSS: &str = "
window.neodesk-bar { background: linear-gradient(90deg, #b76e79, #e0bfb8, #b76e79); color: #2b1a1e; }
window.neodesk-bar label { font-size: 12px; }
window.neodesk-bar .workspaces button {
  padding: 0 8px; color: #5c3a40; background: transparent; border: none; box-shadow: none; outline: none;
  text-shadow: none; min-height: 0;
  min-width: 16px; border-radius: 5px;  /* what GTK 3's theme gave Waybar's buttons: 32 px wide, rounded */
}
window.neodesk-bar .workspaces button.active {
  color: #ffffff; background: rgba(43, 26, 30, 0.38);
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.22);
}
window.neodesk-bar .workspaces button.other-monitor {
  color: #2b1a1e; background: rgba(43, 26, 30, 0.14);
  box-shadow: inset 0 0 0 1px rgba(43, 26, 30, 0.22);
}
@keyframes neodesk-ws-attention {
  0%, 100% {
    color: #ffffff;
    background: rgba(183, 110, 121, 0.82);
    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.72), 0 0 8px rgba(240, 212, 207, 0.85);
  }
  50% {
    color: #2b1a1e;
    background: rgba(240, 212, 207, 0.96);
    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.98), 0 0 14px rgba(255, 255, 255, 0.92);
  }
}
window.neodesk-bar .workspaces button.urgent {
  font-weight: bold;
  animation: neodesk-ws-attention 1.4s ease-in-out infinite;
}
window.neodesk-bar .item { padding: 0 10px; }
window.neodesk-bar .status { padding: 0 8px; }
window.neodesk-bar .status label.off { color: rgba(43, 26, 30, 0.45); }
window.neodesk-bar .menubar-indicator {
  min-width: 44px;
  min-height: 2px;
  border-radius: 2px;
  background: rgba(255, 240, 243, 0.72);
  box-shadow: 0 0 6px rgba(255, 224, 230, 0.65), 0 0 2px rgba(43, 26, 30, 0.35);
  transition: min-width 150ms ease, background-color 150ms ease, box-shadow 150ms ease;
}
window.neodesk-bar .menubar-indicator.open {
  min-width: 68px;
  background: rgba(255, 250, 251, 0.96);
  box-shadow: 0 0 10px rgba(255, 232, 238, 0.92), 0 0 3px rgba(183, 110, 121, 0.75);
}
";

/// What clicking each item runs (empty: the built-in flyout, where the item has one), from `[bar]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Commands {
    /// Left clicks.
    pub left: HashMap<&'static str, String>,
    /// Right clicks.
    pub right: HashMap<&'static str, String>,
}

impl Commands {
    /// The commands configured in `settings`.
    #[must_use]
    pub fn of(settings: &BarConfig) -> Self {
        Self {
            left: HashMap::from([
                ("clock", settings.clock_click.clone()),
                ("bluetooth", settings.bluetooth_click.clone()),
                ("network", settings.network_click.clone()),
                ("volume", settings.volume_click.clone()),
                ("battery", settings.battery_click.clone()),
            ]),
            right: HashMap::from([
                ("bluetooth", settings.bluetooth_right_click.clone()),
                ("network", settings.network_right_click.clone()),
            ]),
        }
    }
}

/// Run a configured `on-click` command through `sh -c` (as Waybar did), with the item's place, in its own systemd
/// scope (a terminal opened from the bar stays open when the bar restarts).
pub fn run_command(command: &str, anchor: &str) {
    let mut env: HashMap<String, String> =
        std::env::vars().filter(|(key, _)| !DROPPED_ENV.contains(&key.as_str())).collect();
    env.insert(ANCHOR_ENV.to_owned(), anchor.to_owned());
    let argv = [SHELL.to_owned(), "-c".to_owned(), command.to_owned()];
    if let Err(err) = neodesk_core::launching::spawn(&argv, Some(&env)) {
        log::warn(&format!("{command} could not be started: {err}"));
    }
}

/// Runs a click command (the command, the item's place).
pub type Run = Rc<dyn Fn(&str, &str)>;

/// Switches or swaps a workspace on one monitor (`(connector, workspace_id)`).
pub type SwitchWorkspace = Rc<dyn Fn(&str, i64)>;

/// Opens an item's built-in flyout under it (false: it has none).
pub type OpenFlyout = Rc<dyn Fn(&str, Anchor) -> bool>;

/// What a bar's items do: their click commands, switching workspaces, and the hover thumbnails.
#[derive(Clone)]
pub struct Wiring {
    /// The click commands.
    pub commands: Commands,
    /// Show or swap a workspace on the clicked bar's monitor `(connector, workspace_id)`.
    pub switch_to: SwitchWorkspace,
    /// Run a click command (the command, the item's place).
    pub run: Run,
    /// The thumbnails.
    pub previews: Option<Rc<Store>>,
    /// The built-in flyouts.
    pub flyout: Option<OpenFlyout>,
    /// Close the open flyout (a click on the bar but not on an item with a flyout); returns `true` if one was open.
    pub close_flyout: Option<Rc<dyn Fn() -> bool>>,
    /// Toggle the slide-out App Menu Bar Tray when open space on the bar is left-clicked.
    pub toggle_menubar: Option<Rc<dyn Fn()>>,
    /// GTK 3's tooltip browsing, shared by the bars.
    pub browse: Rc<Browse>,
}

/// Everything the bars show, shared by every monitor's bar.
#[derive(Debug, Clone)]
pub struct State {
    /// The workspaces.
    pub workspaces: Workspaces,
    /// The time (None only when GLib cannot tell it).
    pub now: Option<glib::DateTime>,
    /// Bluetooth (None until BlueZ has answered, or without an adapter).
    pub bluetooth: Option<BluetoothState>,
    /// The network.
    pub network: NetworkState,
    /// The shown output's volume.
    pub volume: Option<VolumeState>,
    /// The battery.
    pub battery: Option<BatterySnapshot>,
    /// The Notification Centre bell (`None` when the notification daemon is not on the bus).
    pub notifications: Option<StateSnapshot>,
    /// The default output's description ("" without one).
    pub output: String,
}

/// Each item's tooltip, as Waybar's ("": none).
#[must_use]
pub fn tooltips(state: &State) -> HashMap<&'static str, String> {
    HashMap::from([
        ("clock", String::new()), // "tooltip": false
        ("bluetooth", icons::bluetooth_tooltip(state.bluetooth.as_ref())),
        ("network", text::network_tooltip(&state.network)),
        ("volume", text::volume_tooltip(&state.output)),
        ("battery", text::battery_tooltip(state.battery.as_ref())),
        ("notifications", icons::notifications_tooltip(state.notifications.as_ref())),
    ])
}

struct BarInner {
    connector: String,
    monitor: gdk::Monitor,
    window: gtk4::Window,
    workspace_box: gtk4::Box,
    tooltip: Tooltip,
    tips: RefCell<HashMap<&'static str, String>>,
    items: RefCell<HashMap<&'static str, gtk4::Widget>>,
    status: RefCell<HashMap<&'static str, (BarLabel, StatusIcon)>>,
    tray: gtk4::Box,
    workspace_buttons: RefCell<Vec<(i64, gtk4::Button)>>,
    preview: Option<Rc<Preview>>,
    commands: RefCell<Commands>,
    run: Run,
    switch_to: SwitchWorkspace,
    flyout: Option<OpenFlyout>,
    close_flyout: Option<Rc<dyn Fn() -> bool>>,
    toggle_menubar: Option<Rc<dyn Fn()>>,
    menubar_indicator: gtk4::Box,
}

/// One monitor's bar.
#[derive(Clone)]
pub struct Bar(Rc<BarInner>);

impl Bar {
    /// A bar for `monitor` (named `connector`, e.g. eDP-1), doing what `wiring` says.
    #[must_use]
    pub fn new(monitor: &gdk::Monitor, connector: &str, wiring: &Wiring) -> Self {
        let window = gtk4::Window::builder().title("Bar").decorated(false).build();
        window.add_css_class(NAMESPACE);
        window.set_default_size(-1, HEIGHT_PX);
        layer::init(&window, NAMESPACE, Layer::Top, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Top, Edge::Left, Edge::Right], &[]);
        layer::reserve_space(&window);
        layer::set_monitor(&window, monitor);
        let bar_motion = gtk4::EventControllerMotion::new();
        bar_motion.connect_enter(|_, _, _| crate::flyouts::frame::set_bar_hovered(true));
        bar_motion.connect_leave(|_| crate::flyouts::frame::set_bar_hovered(false));
        window.add_controller(bar_motion);
        let workspace_box = gtk4::Box::builder().css_classes(["workspaces"]).build();
        let tooltip = Tooltip::new(monitor, &window, Rc::clone(&wiring.browse));
        let tray_box = gtk4::Box::builder().css_classes(["item", "tray"]).spacing(tray::SPACING_PX).build();
        let menubar_indicator = gtk4::Box::builder()
            .css_classes(["menubar-indicator"])
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::End)
            .margin_bottom(1)
            .visible(false)
            .can_target(false)
            .build();
        let mon_geo = monitor.geometry();
        let bar = Self(Rc::new(BarInner {
            connector: connector.to_owned(),
            monitor: monitor.clone(),
            window: window.clone(),
            workspace_box: workspace_box.clone(),
            preview: wiring
                .previews
                .as_ref()
                .map(|store| Preview::with_monitor_size(store, tooltip.clone(), (mon_geo.width(), mon_geo.height()))),
            tooltip,
            tips: RefCell::new(HashMap::new()),
            items: RefCell::new(HashMap::new()),
            status: RefCell::new(HashMap::new()),
            tray: tray_box.clone(),
            workspace_buttons: RefCell::new(Vec::new()),
            commands: RefCell::new(wiring.commands.clone()),
            run: Rc::clone(&wiring.run),
            switch_to: Rc::clone(&wiring.switch_to),
            flyout: wiring.flyout.clone(),
            close_flyout: wiring.close_flyout.clone(),
            toggle_menubar: wiring.toggle_menubar.clone(),
            menubar_indicator: menubar_indicator.clone(),
        }));
        let right = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        right.append(&tray_box);
        for name in RIGHT_ITEMS {
            right.append(&bar.status_item(name));
        }
        let layout = gtk4::CenterBox::builder().height_request(HEIGHT_PX).build();
        layout.set_start_widget(Some(&workspace_box));
        layout.set_center_widget(Some(&bar.item("clock")));
        layout.set_end_widget(Some(&right));
        let overlay = gtk4::Overlay::builder().child(&layout).height_request(HEIGHT_PX).build();
        overlay.add_overlay(&menubar_indicator);
        window.set_child(Some(&overlay));
        bar.close_on_other_clicks();
        bar
    }

    /// Enlarge or restore workspace hover previews when `Shift` is held (`H186`).
    pub fn set_preview_zoom(&self, zoomed: bool) {
        if let Some(preview) = &self.0.preview {
            preview.set_zoomed(zoomed);
        }
    }

    /// Show or hide the discreet centered symmetrical menu-bar hairline indicator (with glow state).
    pub fn set_menubar_indicator(&self, available: bool, open: bool) {
        self.0.menubar_indicator.set_visible(available);
        if open {
            self.0.menubar_indicator.add_css_class("open");
        } else {
            self.0.menubar_indicator.remove_css_class("open");
        }
    }

    /// A click on the bar that is not on an item with a flyout (a workspace, the tray, the bar itself) closes the open
    /// flyout, as a click anywhere else does; a left click on open bar space also toggles the slide-out App Menu Tray.
    fn close_on_other_clicks(&self) {
        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let weak = Rc::downgrade(&self.0);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(inner) = weak.upgrade() else { return };
            let picked = inner.window.pick(x, y, gtk4::PickFlags::DEFAULT);
            let items: Vec<gtk4::Widget> = inner.items.borrow().values().cloned().collect();
            let on_item = picked.as_ref().is_some_and(|p| items.iter().any(|item| p == item || p.is_ancestor(item)));
            let on_workspaces =
                picked.as_ref().is_some_and(|p| p == &inner.workspace_box || p.is_ancestor(&inner.workspace_box));
            let on_tray = picked.as_ref().is_some_and(|p| p == &inner.tray || p.is_ancestor(&inner.tray));
            let closed_flyout = !on_item && inner.close_flyout.as_ref().is_some_and(|close| close());
            if !on_item
                && !on_workspaces
                && !on_tray
                && !closed_flyout
                && gesture.current_button() == LEFT_BUTTON
                && let Some(toggle) = &inner.toggle_menubar
            {
                toggle();
            }
        });
        self.0.window.add_controller(click);
    }

    /// A status item (docs/native/bar-icons.md): its percentage, if it shows one, left of its icon.
    fn status_item(&self, name: &'static str) -> gtk4::Widget {
        let item = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(icons::GAP_PX)
            .css_classes(["item", "status", name])
            .accessible_role(gtk4::AccessibleRole::Button) // a click opens its flyout
            .build();
        let percent = BarLabel::new("", &["percent"], gtk4::AccessibleRole::Presentation);
        let icon = StatusIcon::new();
        icon.set_valign(gtk4::Align::Center);
        item.append(&percent);
        item.append(&icon);
        self.0.status.borrow_mut().insert(name, (percent, icon));
        self.wire(name, item.upcast())
    }

    fn item(&self, name: &'static str) -> gtk4::Widget {
        let item = BarLabel::new("", &["item", name], gtk4::AccessibleRole::Button); // a click opens its flyout
        self.wire(name, item.upcast())
    }

    /// The item's clicks, hover and tooltip.
    fn wire(&self, name: &'static str, item: gtk4::Widget) -> gtk4::Widget {
        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let (weak, clicked) = (Rc::downgrade(&self.0), item.downgrade());
        click.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if let (Some(inner), Some(item)) = (weak.upgrade(), clicked.upgrade()) {
                Bar(inner).clicked(name, &item, gesture.current_button());
            }
        });
        item.add_controller(click);
        let motion = gtk4::EventControllerMotion::new();
        let hover = {
            let (weak, hovered) = (Rc::downgrade(&self.0), item.downgrade());
            move |x: f64| {
                if let (Some(inner), Some(item)) = (weak.upgrade(), hovered.upgrade()) {
                    let bar = Bar(inner);
                    let query = bar.tip_query(name);
                    bar.0.tooltip.hover(&item, x, query);
                }
            }
        };
        let on_enter = hover.clone();
        motion.connect_enter(move |_, x, _| on_enter(x));
        motion.connect_motion(move |_, x, _| hover(x));
        let (weak, left) = (Rc::downgrade(&self.0), item.downgrade());
        motion.connect_leave(move |_| {
            if let (Some(inner), Some(item)) = (weak.upgrade(), left.upgrade()) {
                inner.tooltip.leave(&item);
            }
        });
        item.add_controller(motion);
        self.0.items.borrow_mut().insert(name, item.clone());
        item
    }

    fn tip_query(&self, name: &'static str) -> Query {
        let weak = Rc::downgrade(&self.0);
        Rc::new(move || {
            let inner = weak.upgrade()?;
            let shown = inner.tips.borrow().get(name).cloned().unwrap_or_default();
            inner.tooltip.text(&shown)
        })
    }

    fn clicked(&self, name: &str, item: &gtk4::Widget, button: u32) {
        self.0.tooltip.dismiss(item); // a press hides the tooltip, as it hid Waybar's
        let command = {
            let commands = self.0.commands.borrow();
            let set = match button {
                LEFT_BUTTON => Some(&commands.left),
                RIGHT_BUTTON => Some(&commands.right),
                _ => None,
            };
            set.and_then(|s| s.get(name)).cloned().unwrap_or_default()
        };
        if !command.is_empty() {
            // a configured command takes the place of the built-in flyout, as Waybar's on-click did
            self.close_flyout();
            (self.0.run)(&command, &self.anchor(item));
        } else if button == LEFT_BUTTON
            && let Some(flyout) = &self.0.flyout
        {
            flyout(name, self.place(item)); // its own flyout opens or closes; another item's gives way to it
        } else {
            self.close_flyout();
        }
    }

    fn close_flyout(&self) {
        if let Some(close) = &self.0.close_flyout {
            let _ = close();
        }
    }

    fn bounds(&self, widget: &gtk4::Widget) -> (i32, i32) {
        let [x, _, width, _] = tooltip::bounds_in(widget, &self.0.window);
        (py_round(x), py_round(width))
    }

    /// Where `widget` is, for a flyout to hang from it.
    #[must_use]
    pub fn place(&self, widget: &gtk4::Widget) -> Anchor {
        let (x, width) = self.bounds(widget);
        Anchor { monitor: self.0.monitor.clone(), x, width, bar_width: self.0.window.width() }
    }

    /// Where `widget` is on the bar: `x,width,bar_width` (what the flyouts read from Waybar before).
    #[must_use]
    pub fn anchor(&self, widget: &gtk4::Widget) -> String {
        let (x, width) = self.bounds(widget);
        format!("{x},{width},{}", self.0.window.width())
    }

    /// The bar's window.
    #[must_use]
    pub fn window(&self) -> &gtk4::Window {
        &self.0.window
    }

    /// The tray's row of icons.
    #[must_use]
    pub fn tray(&self) -> &gtk4::Box {
        &self.0.tray
    }

    /// The bar's monitor's connector.
    #[must_use]
    pub fn connector(&self) -> &str {
        &self.0.connector
    }

    /// An item by name.
    #[must_use]
    pub fn item_named(&self, name: &str) -> Option<gtk4::Widget> {
        self.0.items.borrow().get(name).cloned()
    }

    /// The bar's tooltip.
    #[must_use]
    pub fn tooltip(&self) -> &Tooltip {
        &self.0.tooltip
    }

    /// New click commands.
    pub fn set_commands(&self, commands: Commands) {
        self.0.commands.replace(commands);
    }

    /// Put the bar on screen.
    pub fn show(&self) {
        self.0.window.present();
    }

    /// Take the bar away (its monitor went away).
    pub fn close(&self) {
        if let Some(preview) = &self.0.preview {
            preview.close();
        }
        self.0.tooltip.close();
        self.0.window.destroy();
    }

    /// Show `state`.
    pub fn update(&self, state: &State) {
        self.update_workspaces(&state.workspaces);
        self.set("clock", &state.now.as_ref().map_or_default(text::clock));
        self.show_status("bluetooth", &icons::bluetooth(state.bluetooth.as_ref()));
        self.show_status("network", &icons::network(&state.network));
        self.show_status("volume", &icons::volume(state.volume.as_ref()));
        self.show_status("battery", &icons::battery(state.battery.as_ref()));
        self.show_status("notifications", &icons::notifications(state.notifications.as_ref()));
        let new = tooltips(state);
        let old = self.0.tips.replace(new.clone());
        for (name, shown) in &new {
            if old.get(name) != Some(shown)
                && let Some(item) = self.item_named(name)
            {
                self.0.tooltip.refresh(&item, &self.tip_query(name));
            }
        }
    }

    fn set(&self, name: &str, shown: &str) {
        if let Some(item) = self.item_named(name).and_then(|item| item.downcast::<BarLabel>().ok()) {
            item.set_label(shown); // names itself for screen readers; nothing is redone when the text is the same
            item.set_visible(!shown.is_empty());
        }
    }

    fn show_status(&self, name: &str, shown: &icons::Shown) {
        let Some(item) = self.item_named(name) else { return };
        if let Some((percent, icon)) = self.0.status.borrow().get(name) {
            percent.set_label(&shown.percent);
            percent.set_visible(!shown.percent.is_empty());
            if shown.dim_percent {
                percent.add_css_class("off");
            } else {
                percent.remove_css_class("off");
            }
            icon.set_glyph(shown.glyph);
        }
        item.update_property(&[gtk4::accessible::Property::Label(&shown.spoken)]);
        item.set_visible(shown.glyph != icons::Glyph::None);
    }

    fn workspace_button(&self, workspace: &Workspace) -> gtk4::Button {
        let button = gtk4::Button::builder()
            .child(&BarLabel::new(&workspace.name, &[], gtk4::AccessibleRole::Label))
            .focus_on_click(false)
            .build();
        let (weak, clicked_button, number) = (Rc::downgrade(&self.0), button.downgrade(), workspace.id);
        button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                if let Some(btn) = clicked_button.upgrade() {
                    inner.tooltip.dismiss(btn.upcast_ref()); // a click hides a tooltip, as it hid Waybar's
                } else {
                    inner.tooltip.hide();
                }
                (inner.switch_to)(&inner.connector, number);
            }
        });
        self.hover_preview(&button, &workspace.name);
        button
    }

    fn update_workspaces(&self, workspaces: &Workspaces) {
        let wanted = workspaces.all_sorted();
        let current: Vec<i64> = self.0.workspace_buttons.borrow().iter().map(|(id, _)| *id).collect();
        if wanted.iter().map(|w| w.id).collect::<Vec<_>>() != current {
            // A button stays as long as its workspace: the pointer may be on it, and a new one would start its preview.
            let mut kept = self.0.workspace_buttons.take();
            let mut buttons: Vec<(i64, gtk4::Button)> = Vec::with_capacity(wanted.len());
            for workspace in &wanted {
                let before = buttons.last().map(|(_, button)| button.clone());
                let button = if let Some(at) = kept.iter().position(|(id, _)| *id == workspace.id) {
                    let (_, button) = kept.remove(at);
                    self.0.workspace_box.reorder_child_after(&button, before.as_ref());
                    button
                } else {
                    let button = self.workspace_button(workspace);
                    self.0.workspace_box.insert_child_after(&button, before.as_ref());
                    button
                };
                buttons.push((workspace.id, button));
            }
            for (_, gone) in kept {
                self.0.tooltip.leave(gone.upcast_ref());
                self.0.workspace_box.remove(&gone);
            }
            self.0.workspace_buttons.replace(buttons);
        }
        let active = workspaces.active.get(&self.0.connector);
        for (number, button) in self.0.workspace_buttons.borrow().iter() {
            let is_active_here = Some(number) == active;
            let is_on_other = !is_active_here && workspaces.shown_on_other(&self.0.connector, *number);
            let is_urgent = !is_active_here && wanted.iter().any(|w| w.id == *number && w.urgent);
            if is_active_here {
                button.add_css_class("active");
            } else {
                button.remove_css_class("active");
            }
            if is_on_other {
                button.add_css_class("other-monitor");
            } else {
                button.remove_css_class("other-monitor");
            }
            if is_urgent {
                button.add_css_class("urgent");
            } else {
                button.remove_css_class("urgent");
            }
        }
    }

    fn hover_preview(&self, button: &gtk4::Button, name: &str) {
        let Some(preview) = &self.0.preview else { return };
        let motion = gtk4::EventControllerMotion::new();
        let hover = {
            let (preview, hovered, name) = (Rc::downgrade(preview), button.downgrade(), name.to_owned());
            move |x: f64| {
                if let (Some(preview), Some(button)) = (preview.upgrade(), hovered.upgrade()) {
                    preview.hover(&name, button.upcast_ref(), x);
                }
            }
        };
        let on_enter = hover.clone();
        motion.connect_enter(move |_, x, _| on_enter(x));
        motion.connect_motion(move |_, x, _| hover(x));
        let (weak, left) = (Rc::downgrade(&self.0), button.downgrade());
        motion.connect_leave(move |_| {
            if let (Some(inner), Some(button)) = (weak.upgrade(), left.upgrade()) {
                inner.tooltip.leave(button.upcast_ref());
            }
        });
        button.add_controller(motion);
    }
}

/// The bar's look and its tooltips', in the bar's theme (above NeoDesk's theme, which styles buttons).
pub fn install_css(display: &gdk::Display) {
    tooltip::install_css(display);
    theming::install(display, "bar", CSS, theming::ABOVE_APPLICATION);
}
