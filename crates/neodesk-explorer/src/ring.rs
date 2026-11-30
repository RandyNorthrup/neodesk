// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The status center button's picture (STAT-04; Files' `NavigationToolbar.xaml`): its icon, and while operations run
//! a `WinUI` `ProgressRing` of their average progress with an `InfoBadge` counting them.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use gtk::prelude::*;

use crate::icons;
use crate::strings;

/// `WinUI`'s `ProgressRing`: its width and height (`ProgressRing.xaml`).
const SIZE: i32 = 32;
/// Its `ProgressRingStrokeThickness`.
pub const STROKE: f64 = 4.0;
const PERCENT: f64 = 100.0;
const BUSY: &str = "busy";
const IDLE: &str = "idle";

/// One running operation's progress, from 0 to 1.
pub type Share = Rc<Cell<f64>>;

/// The picture.
pub struct Ring {
    /// The icon, or the ring with its badge.
    pub widget: gtk::Stack,
    area: gtk::DrawingArea,
    badge: gtk::Label,
    running: RefCell<Vec<Share>>,
}

impl Ring {
    /// The icon alone: nothing runs.
    #[must_use]
    pub fn new() -> Rc<Self> {
        let area = gtk::DrawingArea::builder()
            .content_width(SIZE)
            .content_height(SIZE)
            .accessible_role(gtk::AccessibleRole::ProgressBar)
            .build();
        area.add_css_class("explorer-status-ring");
        area.update_property(&[gtk::accessible::Property::Label(strings::STATUS_RING)]);
        let badge = gtk::Label::new(None);
        badge.add_css_class("explorer-status-badge");
        badge.set_halign(gtk::Align::Center);
        badge.set_valign(gtk::Align::Center);
        let busy = gtk::Overlay::builder().child(&area).build();
        busy.set_halign(gtk::Align::Center);
        busy.set_valign(gtk::Align::Center);
        busy.add_overlay(&badge);
        let widget = gtk::Stack::new();
        widget.set_hhomogeneous(false);
        widget.set_vhomogeneous(false);
        // NavigationToolbar.xaml's ThemedIcon, of the default type: in its layers (THEME-05)
        widget.add_named(&gtk::Image::from_icon_name(&icons::layered("StatusCenter")), Some(IDLE));
        widget.add_named(&busy, Some(BUSY));
        let ring = Rc::new(Self { widget, area, badge, running: RefCell::default() });
        let weak = Rc::downgrade(&ring);
        ring.area.set_draw_func(move |area, cairo, width, height| {
            let Some(ring) = weak.upgrade() else { return };
            let colour = area.color();
            let (width, height) = (f64::from(width), f64::from(height));
            cairo.set_source_rgba(
                f64::from(colour.red()),
                f64::from(colour.green()),
                f64::from(colour.blue()),
                f64::from(colour.alpha()),
            );
            cairo.set_line_width(STROKE);
            cairo.set_line_cap(gtk::cairo::LineCap::Round);
            // WinUI's determinate ring shows nothing at 0 %: an arc of no length would be drawn as its round cap, a dot
            let percent = ring.percent();
            if percent == 0 {
                return;
            }
            let top = -FRAC_PI_2;
            let radius = (width.min(height) - STROKE) / 2.0;
            cairo.arc(width / 2.0, height / 2.0, radius, top, top + TAU * f64::from(percent) / PERCENT);
            let _ = cairo.stroke(); // a frame that cannot be drawn is drawn at the next change
        });
        ring
    }

    /// Another operation runs; its share is given back to [`Ring::progressed`] and [`Ring::ended`].
    pub fn started(&self) -> Share {
        let share = Share::default();
        self.running.borrow_mut().push(Rc::clone(&share));
        self.show();
        share
    }

    /// The operation of `share` has progressed to `fraction`.
    pub fn progressed(&self, share: &Share, fraction: f64) {
        share.set(fraction);
        self.show();
    }

    /// The operation of `share` has ended.
    pub fn ended(&self, share: &Share) {
        self.running.borrow_mut().retain(|running| !Rc::ptr_eq(running, share));
        self.show();
    }

    /// The running operations' average progress in whole percent, as Files' `AverageOperationProgressValue` (an
    /// `int`: the average, truncated).
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 100, truncated as C# casts
    fn percent(&self) -> u32 {
        let running = self.running.borrow();
        let count = u32::try_from(running.len()).unwrap_or(u32::MAX);
        if count == 0 {
            return 0;
        }
        let average = running.iter().map(|share| share.get().clamp(0.0, 1.0)).sum::<f64>() / f64::from(count);
        (average * PERCENT) as u32
    }

    fn show(&self) {
        let count = self.running.borrow().len();
        self.badge.set_text(&count.to_string());
        self.area.update_property(&[gtk::accessible::Property::ValueNow(f64::from(self.percent()))]);
        self.area.queue_draw();
        self.widget.set_visible_child_name(if count == 0 { IDLE } else { BUSY });
    }
}
