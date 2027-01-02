// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The bar's status icons (docs/native/bar-icons.md, the owner's design of 2026-11-22): the battery, the volume, the
//! network and Bluetooth drawn as macOS menu-bar icons.
//!
//! NeoDesk's own vector drawings in that style (Apple's SF Symbols are licensed for Apple platforms only, so none is
//! copied): thin even strokes, rounded caps and joins, filled shapes knocked out of each other with a clear halo, the
//! proportions of macOS's status icons. They are drawn with cairo at the output's scale, so they are crisp at 1x and
//! 2x; their colour is the item's CSS colour (the theme's, recoloured with the rest of the bar), dimmed for what is
//! off, with red for a battery at 20 % or below.

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use neodesk_services::notifications::StateSnapshot;

use crate::text::{BatteryKind, BatterySnapshot, BluetoothState, Link, NetworkState, VolumeState};

/// At or below this charge the battery's fill turns red (and it is not charging).
pub const LOW_PERCENT: i64 = 20;
/// How strongly what is off (dim arcs, Bluetooth off, the empty fan) is drawn.
const DIM: f64 = 0.32;
/// How strongly the battery's terminal is drawn (macOS draws it lighter than the outline).
const NUB: f64 = 0.45;
/// The low battery's red: fixed (no theme has a warning colour of its own), dark enough on every theme's bar.
const RED: (f64, f64, f64) = (0.773, 0.157, 0.157);
/// Every icon's height, in logical pixels: the bar's 12 px text's height.
const HEIGHT: f64 = 12.0;
/// Strokes.
const STROKE: f64 = 1.2;
/// The chevron's stroke: heavier than an icon's, since two short lines are all there is of it.
const CHEVRON_STROKE: f64 = 1.5;
/// The clear gap knocked out around a shape drawn over another (a bolt over the fill, a slash over the speaker).
const HALO: f64 = 1.2;
const FULL: i64 = 100;

/// What an icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Glyph {
    /// Nothing (the item is hidden).
    #[default]
    None,
    /// The battery.
    Battery {
        /// Its charge, 0-100.
        percent: i64,
        /// Whether it is charging (a bolt).
        charging: bool,
        /// Whether it is on the charger and not charging (a plug).
        plugged: bool,
    },
    /// The speaker.
    Volume {
        /// The volume, 0-100 (its waves).
        percent: i64,
        /// Whether it is muted (a slash).
        muted: bool,
    },
    /// The Wi-Fi fan.
    Wifi {
        /// The signal, 0-100 (its lit bands).
        signal: i64,
        /// Whether a VPN is up (a lock).
        vpn: bool,
    },
    /// A cable.
    Wired {
        /// Whether a VPN is up (a lock).
        vpn: bool,
    },
    /// Not online: the empty fan.
    Offline,
    /// The Bluetooth rune.
    Bluetooth {
        /// Whether the adapter is on (else dimmed).
        on: bool,
        /// Whether a device is connected (a dot).
        connected: bool,
    },
    /// The Notification Centre bell.
    Notifications {
        /// Whether there are unread notifications (a badge dot).
        unread: bool,
        /// Whether Do Not Disturb is active (dimmed bell with a slash).
        dnd: bool,
    },
    /// The chevron of the button for hidden tray icons. It says where the drawer moves; an icon theme's "back" and
    /// "forward" mean another thing, and some themes draw them as arrows with a shaft (#480).
    Chevron {
        /// Whether it points to the right (else to the left).
        right: bool,
    },
}

impl Glyph {
    /// Its size in logical pixels.
    #[must_use]
    pub fn size(self) -> (f64, f64) {
        let width = match self {
            Glyph::None => 0.0,
            Glyph::Battery { .. } => 25.0,
            Glyph::Volume { .. } => 18.0,
            Glyph::Wifi { .. } | Glyph::Wired { .. } | Glyph::Offline => 17.0,
            Glyph::Bluetooth { .. } => 11.0,
            Glyph::Notifications { .. } => 13.0,
            Glyph::Chevron { .. } => 7.0,
        };
        (width, if width > 0.0 { HEIGHT } else { 0.0 })
    }
}

type Rgba = (f64, f64, f64, f64);

fn set(cr: &cairo::Context, (r, g, b, a): Rgba, alpha: f64) {
    cr.set_source_rgba(r, g, b, a * alpha);
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0);
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + width - radius, y + height - radius, radius, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + radius, y + height - radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + radius, y + radius, radius, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

/// Draw `glyph` at the origin in `color` (the item's CSS colour).
///
/// # Errors
/// cairo could not draw (out of memory, a broken surface).
pub fn draw(cr: &cairo::Context, glyph: Glyph, color: Rgba) -> Result<(), cairo::Error> {
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_width(STROKE);
    match glyph {
        Glyph::None => Ok(()),
        Glyph::Battery { percent, charging, plugged } => draw_battery(cr, color, percent, charging, plugged),
        Glyph::Volume { percent, muted } => draw_volume(cr, color, percent, muted),
        Glyph::Wifi { signal, vpn } => fan(cr, color, Some(signal), vpn),
        Glyph::Offline => fan(cr, color, None, false),
        Glyph::Wired { vpn } => wired(cr, color, vpn),
        Glyph::Bluetooth { on, connected } => draw_bluetooth(cr, color, on, connected),
        Glyph::Notifications { unread, dnd } => draw_notifications(cr, color, unread, dnd),
        Glyph::Chevron { right } => draw_chevron(cr, color, right),
    }
}

fn draw_chevron(cr: &cairo::Context, color: Rgba, right: bool) -> Result<(), cairo::Error> {
    let (tip, ends) = if right { (5.5, 1.5) } else { (1.5, 5.5) };
    set(cr, color, 1.0);
    cr.set_line_width(CHEVRON_STROKE);
    cr.move_to(ends, 2.0);
    cr.line_to(tip, 6.0);
    cr.line_to(ends, 10.0);
    cr.stroke()
}

fn draw_notifications(cr: &cairo::Context, color: Rgba, unread: bool, dnd: bool) -> Result<(), cairo::Error> {
    cr.push_group();
    let alpha = if dnd { DIM } else { 1.0 };
    // Bell dome and flared rim.
    cr.new_sub_path();
    cr.arc(6.0, 4.6, 3.2, std::f64::consts::PI, 0.0);
    cr.line_to(9.6, 8.2);
    cr.line_to(10.6, 9.2);
    cr.line_to(1.4, 9.2);
    cr.line_to(2.4, 8.2);
    cr.close_path();
    set(cr, color, alpha);
    cr.stroke_preserve()?;
    cr.fill()?;
    // Top stem and bottom clapper.
    cr.move_to(6.0, 0.8);
    cr.line_to(6.0, 1.5);
    cr.stroke()?;
    cr.new_sub_path();
    cr.arc(6.0, 10.1, 1.15, 0.0, std::f64::consts::PI);
    cr.stroke()?;
    if dnd {
        let slash = |cr: &cairo::Context| {
            cr.move_to(1.2, 1.0);
            cr.line_to(11.4, 11.0);
        };
        cr.save()?;
        slash(cr);
        cr.set_operator(cairo::Operator::Clear);
        cr.set_line_width(STROKE + HALO);
        cr.stroke()?;
        cr.restore()?;
        slash(cr);
        set(cr, color, 1.0);
        cr.stroke()?;
    } else if unread {
        cr.save()?;
        cr.new_sub_path();
        cr.arc(10.4, 2.6, 2.8, 0.0, std::f64::consts::TAU);
        cr.set_operator(cairo::Operator::Clear);
        cr.fill()?;
        cr.restore()?;
        cr.new_sub_path();
        cr.arc(10.4, 2.6, 2.0, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(RED.0, RED.1, RED.2, color.3);
        cr.fill()?;
    }
    cr.pop_group_to_source()?;
    cr.paint()
}

/// Knock `shape` out of what is drawn so far (with a clear halo), then fill it: a mark over a filled shape.
fn knocked(cr: &cairo::Context, color: Rgba, shape: impl Fn(&cairo::Context)) {
    cr.save().ok();
    shape(cr);
    cr.set_operator(cairo::Operator::Clear);
    cr.set_line_width(HALO * 2.0);
    let _ = cr.stroke_preserve();
    let _ = cr.fill();
    cr.restore().ok();
    shape(cr);
    set(cr, color, 1.0);
    let _ = cr.fill();
}

fn bolt(cr: &cairo::Context) {
    cr.move_to(12.6, 1.4);
    cr.line_to(7.4, 6.9);
    cr.line_to(10.4, 6.9);
    cr.line_to(9.4, 10.6);
    cr.line_to(14.6, 5.1);
    cr.line_to(11.6, 5.1);
    cr.close_path();
}

fn plug(cr: &cairo::Context) {
    rounded(cr, 8.5, 4.0, 5.0, 3.5, 1.0);
    cr.rectangle(9.5, 2.0, 1.0, 2.0);
    cr.rectangle(11.5, 2.0, 1.0, 2.0);
    cr.rectangle(10.5, 7.5, 1.0, 2.5);
}

fn draw_battery(
    cr: &cairo::Context,
    color: Rgba,
    percent: i64,
    charging: bool,
    plugged: bool,
) -> Result<(), cairo::Error> {
    cr.push_group();
    rounded(cr, 0.5, 0.5, 21.0, 11.0, 3.0); // on the pixel grid at 1x: a crisp 1 px outline
    set(cr, color, 1.0);
    cr.set_line_width(1.0);
    cr.stroke()?;
    rounded(cr, 22.5, 4.0, 2.0, 4.0, 1.0);
    set(cr, color, NUB);
    cr.fill()?;
    #[allow(clippy::cast_precision_loss)] // a percentage: exact as a float
    let share = percent.clamp(0, FULL) as f64 / 100.0;
    if share > 0.0 {
        rounded(cr, 2.0, 2.0, (18.0 * share).max(1.5), 8.0, 1.5);
        let low = percent <= LOW_PERCENT && !charging && !plugged;
        if low {
            cr.set_source_rgba(RED.0, RED.1, RED.2, color.3);
        } else {
            set(cr, color, 1.0);
        }
        cr.fill()?;
    }
    if charging {
        knocked(cr, color, bolt);
    } else if plugged {
        knocked(cr, color, plug);
    }
    cr.pop_group_to_source()?;
    cr.paint()
}

fn speaker(cr: &cairo::Context) {
    cr.move_to(0.8, 4.2);
    cr.line_to(3.6, 4.2);
    cr.line_to(7.2, 1.0);
    cr.line_to(7.2, 11.0);
    cr.line_to(3.6, 7.8);
    cr.line_to(0.8, 7.8);
    cr.close_path();
}

fn draw_volume(cr: &cairo::Context, color: Rgba, percent: i64, muted: bool) -> Result<(), cairo::Error> {
    cr.push_group();
    speaker(cr);
    set(cr, color, 1.0);
    cr.stroke_preserve()?;
    cr.fill()?;
    if muted {
        // speaker.slash's diagonal: from above the speaker's back to below where the waves would be
        let slash = |cr: &cairo::Context| {
            cr.move_to(1.0, 0.8);
            cr.line_to(12.5, 11.2);
        };
        cr.save()?;
        slash(cr);
        cr.set_operator(cairo::Operator::Clear);
        cr.set_line_width(STROKE + HALO);
        cr.stroke()?;
        cr.restore()?;
        slash(cr);
        set(cr, color, 1.0);
        cr.stroke()?;
    } else {
        let waves = match percent {
            p if p <= 0 => 0,
            p if p < 34 => 1,
            p if p < 67 => 2,
            _ => 3,
        };
        for (index, radius) in [3.4, 6.0, 8.6].into_iter().enumerate() {
            cr.new_sub_path();
            cr.arc(7.6, 6.0, radius, -0.85, 0.85);
            set(cr, color, if index < waves { 1.0 } else { DIM });
            cr.stroke()?;
        }
    }
    cr.pop_group_to_source()?;
    cr.paint()
}

/// One band of the Wi-Fi fan: the ring between `inner` and `outer` over the fan's quarter, its ends rounded.
fn band(cr: &cairo::Context, inner: f64, outer: f64) {
    let (centre_x, centre_y) = (8.5, 11.2);
    let (start, end) = (-0.75 * std::f64::consts::PI, -0.25 * std::f64::consts::PI);
    cr.new_sub_path();
    cr.arc(centre_x, centre_y, outer, start, end);
    if inner > 0.0 {
        cr.arc_negative(centre_x, centre_y, inner, end, start);
    } else {
        cr.line_to(centre_x, centre_y);
    }
    cr.close_path();
}

fn lock(cr: &cairo::Context) {
    rounded(cr, 11.6, 7.4, 5.0, 4.2, 0.8);
    cr.new_sub_path();
    cr.arc(14.1, 7.4, 1.5, std::f64::consts::PI, 0.0);
    cr.line_to(15.6, 7.6);
    cr.line_to(12.6, 7.6);
    cr.close_path();
}

fn fan(cr: &cairo::Context, color: Rgba, signal: Option<i64>, vpn: bool) -> Result<(), cairo::Error> {
    let lit = match signal {
        None => 0,
        Some(s) if s >= 67 => 3,
        Some(s) if s >= 34 => 2,
        Some(_) => 1,
    };
    cr.push_group();
    cr.set_line_width(0.8); // softens the bands' corners
    for (index, (inner, outer)) in [(0.0, 3.2), (4.6, 7.0), (8.4, 10.8)].into_iter().enumerate() {
        band(cr, inner, outer);
        set(cr, color, if index < lit { 1.0 } else { DIM });
        cr.stroke_preserve()?;
        cr.fill()?;
    }
    if vpn {
        knocked(cr, color, lock);
    }
    cr.pop_group_to_source()?;
    cr.paint()
}

fn wired(cr: &cairo::Context, color: Rgba, vpn: bool) -> Result<(), cairo::Error> {
    cr.push_group();
    set(cr, color, 1.0);
    rounded(cr, 6.3, 0.6, 4.4, 3.6, 0.9);
    rounded(cr, 1.3, 7.8, 4.4, 3.6, 0.9);
    rounded(cr, 11.3, 7.8, 4.4, 3.6, 0.9);
    cr.fill()?;
    cr.move_to(8.5, 4.2);
    cr.line_to(8.5, 6.0);
    cr.move_to(3.5, 7.8);
    cr.line_to(3.5, 6.0);
    cr.line_to(13.5, 6.0);
    cr.line_to(13.5, 7.8);
    cr.stroke()?;
    if vpn {
        knocked(cr, color, lock);
    }
    cr.pop_group_to_source()?;
    cr.paint()
}

fn draw_bluetooth(cr: &cairo::Context, color: Rgba, on: bool, connected: bool) -> Result<(), cairo::Error> {
    set(cr, color, if on { 1.0 } else { DIM });
    cr.set_line_width(1.0); // the stem on the pixel grid at 1x
    cr.move_to(1.5, 3.5);
    cr.line_to(7.5, 8.5);
    cr.line_to(4.5, 11.5);
    cr.line_to(4.5, 0.5);
    cr.line_to(7.5, 3.5);
    cr.line_to(1.5, 8.5);
    cr.stroke()?;
    if on && connected {
        cr.new_sub_path();
        cr.arc(9.6, 10.4, 1.2, 0.0, 2.0 * std::f64::consts::PI);
        cr.fill()?;
    }
    Ok(())
}

mod status_icon {
    use std::cell::RefCell;

    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{gdk, glib, graphene};

    use super::{Glyph, draw};

    #[derive(Default)]
    pub struct StatusIcon {
        pub glyph: RefCell<Glyph>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for StatusIcon {
        const NAME: &'static str = "NeodeskStatusIcon";
        type Type = super::StatusIcon;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("statusicon");
        }
    }

    impl ObjectImpl for StatusIcon {}

    impl WidgetImpl for StatusIcon {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (width, height) = self.glyph.borrow().size();
            #[allow(clippy::cast_possible_truncation)] // a few pixels, whole already
            let size = if orientation == gtk4::Orientation::Horizontal { width } else { height }.ceil() as i32;
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let glyph = *self.glyph.borrow();
            let (width, height) = glyph.size();
            if width <= 0.0 {
                return;
            }
            let widget = self.obj();
            #[allow(clippy::cast_precision_loss)] // pixel sizes: exact as floats
            let top = ((f64::from(widget.height()) - height) / 2.0).round();
            #[allow(clippy::cast_possible_truncation)] // a few pixels
            let bounds = graphene::Rect::new(0.0, top as f32, width as f32, height as f32);
            let cr = snapshot.append_cairo(&bounds);
            cr.translate(0.0, top);
            let color: gdk::RGBA = widget.color();
            let rgba =
                (f64::from(color.red()), f64::from(color.green()), f64::from(color.blue()), f64::from(color.alpha()));
            let _ = draw(&cr, glyph, rgba);
        }
    }
}

glib::wrapper! {
    /// A status icon: one [`Glyph`], drawn in the widget's CSS colour.
    pub struct StatusIcon(ObjectSubclass<status_icon::StatusIcon>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for StatusIcon {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusIcon {
    /// An icon showing nothing yet.
    #[must_use]
    pub fn new() -> Self {
        glib::Object::builder().property("accessible-role", gtk4::AccessibleRole::Presentation).build()
    }

    /// Show `glyph` (nothing is redone when it is the same).
    pub fn set_glyph(&self, glyph: Glyph) {
        if *self.imp().glyph.borrow() == glyph {
            return;
        }
        let resized = self.imp().glyph.borrow().size() != glyph.size();
        self.imp().glyph.replace(glyph);
        if resized {
            self.queue_resize();
        }
        self.queue_draw();
    }

    /// What it shows.
    #[must_use]
    pub fn glyph(&self) -> Glyph {
        *self.imp().glyph.borrow()
    }
}

/// The gap between a status item's percentage and its icon.
pub const GAP_PX: i32 = 4;

/// What a status item shows: its icon, its percentage ("" for none, dimmed when muted), and what a screen reader says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    /// The icon.
    pub glyph: Glyph,
    /// The percentage left of it ("" for none).
    pub percent: String,
    /// Whether the percentage is dimmed (a muted volume).
    pub dim_percent: bool,
    /// The item's accessible name: its state in words.
    pub spoken: String,
}

/// The battery item: "85%" and the battery (hidden without a battery).
#[must_use]
pub fn battery(state: Option<&BatterySnapshot>) -> Shown {
    let Some(state) = state else { return Shown::default() };
    let capacity = i64::from(state.whole_percent());
    let charging = state.kind == BatteryKind::Charging;
    let plugged = !charging
        && (state.plugged_in == Some(true)
            || (state.plugged_in.is_none() && matches!(state.kind, BatteryKind::Full | BatteryKind::NotCharging)));
    let status = state.status_text();
    let mut chars = status.chars();
    let mut how = match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(status.len());
            out.extend(first.to_lowercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    };
    if !charging && !plugged && capacity <= LOW_PERCENT {
        how.push_str(", low");
    }
    Shown {
        glyph: Glyph::Battery { percent: capacity, charging, plugged },
        percent: format!("{capacity}%"),
        dim_percent: false,
        spoken: format!("Battery {capacity} %, {how}"),
    }
}

/// The volume item: the speaker icon only (its waves by level, or a slash when muted; no percentage text on the bar).
#[must_use]
pub fn volume(state: Option<&VolumeState>) -> Shown {
    match state {
        None => Shown {
            glyph: Glyph::Volume { percent: 0, muted: true },
            percent: String::new(),
            dim_percent: false,
            spoken: "Volume muted".to_owned(),
        },
        Some(state) => Shown {
            glyph: Glyph::Volume { percent: state.percent, muted: state.muted },
            percent: String::new(),
            dim_percent: false,
            spoken: format!("Volume {} %{}", state.percent, if state.muted { ", muted" } else { "" }),
        },
    }
}

/// The network item: the icon only (the name is in its tooltip).
#[must_use]
pub fn network(state: &NetworkState) -> Shown {
    let vpn = if state.vpn { ", VPN on" } else { "" };
    let (glyph, spoken) = match state.link {
        Link::Wifi => (
            Glyph::Wifi { signal: state.signal, vpn: state.vpn },
            format!("Wi-Fi {}, signal {} %{vpn}", state.essid, state.signal),
        ),
        Link::Ethernet => (Glyph::Wired { vpn: state.vpn }, format!("Ethernet{vpn}")),
        Link::Offline => (Glyph::Offline, "Offline".to_owned()),
    };
    Shown { glyph, percent: String::new(), dim_percent: false, spoken }
}

/// The Bluetooth item: the rune only (the device is in its tooltip).
#[must_use]
pub fn bluetooth(state: Option<&BluetoothState>) -> Shown {
    let on = state.is_some_and(|s| s.powered);
    let connected = on && state.is_some_and(|s| !s.device.is_empty());
    let spoken = match state {
        Some(s) if connected => format!("Bluetooth on, {} connected", s.device),
        _ if on => "Bluetooth on".to_owned(),
        _ => "Bluetooth off".to_owned(),
    };
    Shown { glyph: Glyph::Bluetooth { on, connected }, percent: String::new(), dim_percent: false, spoken }
}

/// The Bluetooth item's tooltip: the connected device and its battery, else whether Bluetooth is on.
#[must_use]
pub fn bluetooth_tooltip(state: Option<&BluetoothState>) -> String {
    match state {
        Some(s) if s.powered && !s.device.is_empty() => match s.battery {
            Some(battery) => format!("{} ({battery}%)", s.device),
            None => s.device.clone(),
        },
        Some(s) if s.powered => "Bluetooth on".to_owned(),
        _ => "Bluetooth off".to_owned(),
    }
}

/// The Notification Centre bell item (hidden when NeoDesk's notification daemon is not on the bus).
#[must_use]
pub fn notifications(state: Option<&StateSnapshot>) -> Shown {
    let Some(state) = state else { return Shown::default() };
    let unread = state.unread > 0;
    let spoken = if state.dnd {
        if unread {
            format!("Notifications, do not disturb, {} unread", state.unread)
        } else {
            "Notifications, do not disturb".to_owned()
        }
    } else if unread {
        format!("Notifications, {} unread", state.unread)
    } else {
        "Notifications".to_owned()
    };
    Shown { glyph: Glyph::Notifications { unread, dnd: state.dnd }, percent: String::new(), dim_percent: false, spoken }
}

/// Tooltip for the Notification Centre bell item.
#[must_use]
pub fn notifications_tooltip(state: Option<&StateSnapshot>) -> String {
    let Some(state) = state else { return String::new() };
    if state.dnd {
        if state.unread > 0 { format!("Do not disturb ({} unread)", state.unread) } else { "Do not disturb".to_owned() }
    } else if state.unread > 0 {
        format!("{} unread notification{}", state.unread, if state.unread == 1 { "" } else { "s" })
    } else {
        "No new notifications".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first and last column with ink in each of the glyph's rows.
    fn rows(glyph: Glyph) -> Vec<Option<(usize, usize)>> {
        const ALPHA: usize = 3; // a pixel's fourth byte
        const INKED: u8 = 100;
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 7, 12).unwrap();
        draw(&cairo::Context::new(&surface).unwrap(), glyph, (0.0, 0.0, 0.0, 1.0)).unwrap();
        let stride = usize::try_from(surface.stride()).unwrap();
        let data = surface.data().unwrap();
        data.chunks(stride)
            .map(|row| {
                let inked = |x: &usize| row[x * 4 + ALPHA] >= INKED;
                Some(((0..7).find(inked)?, (0..7).rfind(inked)?))
            })
            .collect()
    }

    #[test]
    fn a_chevron_is_two_lines_that_meet_where_it_points() {
        let left = rows(Glyph::Chevron { right: false });
        let right = rows(Glyph::Chevron { right: true });
        assert!(left[2].unwrap().0 >= 4 && left[9].unwrap().0 >= 4, "its ends are on the right: {left:?}");
        assert!(
            left[5].unwrap().1 <= 3 && left[6].unwrap().1 <= 3,
            "its tip is on the left, without a shaft: {left:?}"
        );
        let mirrored: Vec<_> = right.iter().map(|row| row.map(|(first, last)| (6 - last, 6 - first))).collect();
        assert_eq!(left, mirrored, "both are the same mark");
    }

    fn charge(
        capacity: f64,
        kind: BatteryKind,
        plugged_in: Option<bool>,
        seconds_left: Option<f64>,
    ) -> BatterySnapshot {
        BatterySnapshot {
            percentage: capacity,
            kind,
            plugged_in,
            seconds_left,
            power_watts: None,
            health_percent: None,
            charge_cycles: None,
        }
    }

    #[test]
    fn the_battery_shows_its_charge_left_of_the_icon_and_says_its_state() {
        let shown = battery(Some(&charge(85.0, BatteryKind::Charging, Some(true), None)));
        assert_eq!(shown.percent, "85%");
        assert_eq!(shown.glyph, Glyph::Battery { percent: 85, charging: true, plugged: false });
        assert_eq!(shown.spoken, "Battery 85 %, charging");
        assert_eq!(
            battery(Some(&charge(100.0, BatteryKind::Full, Some(true), None))).spoken,
            "Battery 100 %, plugged in, fully charged"
        );
        assert_eq!(
            battery(Some(&charge(80.0, BatteryKind::NotCharging, Some(true), None))).spoken,
            "Battery 80 %, plugged in, not charging"
        );
        assert_eq!(
            battery(Some(&charge(50.0, BatteryKind::Discharging, Some(true), None))).spoken,
            "Battery 50 %, plugged in, but still using the battery"
        );
        assert_eq!(
            battery(Some(&charge(99.0, BatteryKind::Charging, Some(true), Some(30.0)))).spoken,
            "Battery 99 %, charging, almost full"
        );
        assert_eq!(
            battery(Some(&charge(20.0, BatteryKind::Discharging, Some(false), None))).spoken,
            "Battery 20 %, on battery, low"
        );
        assert_eq!(battery(None).glyph, Glyph::None); // no battery: the item is hidden, as Waybar's
    }

    #[test]
    fn volume_is_icon_only_and_speaks_its_state() {
        let active = volume(Some(&VolumeState { percent: 65, muted: false }));
        assert_eq!(active.percent, "");
        assert_eq!(active.glyph, Glyph::Volume { percent: 65, muted: false });
        assert_eq!(active.spoken, "Volume 65 %");
        let muted = volume(Some(&VolumeState { percent: 40, muted: true }));
        assert_eq!(muted.percent, "");
        assert_eq!(muted.glyph, Glyph::Volume { percent: 40, muted: true });
        assert_eq!(muted.spoken, "Volume 40 %, muted");
        assert_eq!(volume(None).spoken, "Volume muted");
    }

    #[test]
    fn the_network_and_bluetooth_are_icons_named_in_words() {
        let wifi = NetworkState { link: Link::Wifi, essid: "Home".to_owned(), signal: 70, vpn: true };
        assert_eq!(network(&wifi).glyph, Glyph::Wifi { signal: 70, vpn: true });
        assert_eq!(network(&wifi).spoken, "Wi-Fi Home, signal 70 %, VPN on");
        assert_eq!(network(&NetworkState::offline()).spoken, "Offline");
        let connected = BluetoothState { powered: true, device: "K380".to_owned(), battery: Some(60) };
        assert_eq!(bluetooth(Some(&connected)).glyph, Glyph::Bluetooth { on: true, connected: true });
        assert_eq!(bluetooth_tooltip(Some(&connected)), "K380 (60%)");
        assert_eq!(bluetooth(None).spoken, "Bluetooth off");
    }

    #[test]
    fn notifications_bell_reflects_unread_and_dnd() {
        assert_eq!(notifications(None).glyph, Glyph::None);
        assert_eq!(notifications_tooltip(None), "");
        let idle = StateSnapshot { dnd: false, unread: 0, active: Vec::new(), history: Vec::new() };
        assert_eq!(notifications(Some(&idle)).glyph, Glyph::Notifications { unread: false, dnd: false });
        assert_eq!(notifications_tooltip(Some(&idle)), "No new notifications");
        let unread = StateSnapshot { dnd: false, unread: 2, active: Vec::new(), history: Vec::new() };
        assert_eq!(notifications(Some(&unread)).glyph, Glyph::Notifications { unread: true, dnd: false });
        assert_eq!(notifications_tooltip(Some(&unread)), "2 unread notifications");
        let dnd = StateSnapshot { dnd: true, unread: 1, active: Vec::new(), history: Vec::new() };
        assert_eq!(notifications(Some(&dnd)).glyph, Glyph::Notifications { unread: true, dnd: true });
        assert_eq!(notifications_tooltip(Some(&dnd)), "Do not disturb (1 unread)");
    }
}
