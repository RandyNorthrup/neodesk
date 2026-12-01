// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/NavigationToolbar.xaml (MIT)

//! The status center button's picture (STAT-04; Files' `NavigationToolbar.xaml`): its icon, or a `WinUI`
//! `ProgressRing` of the running operations' average progress with an `InfoBadge`, in the look of the toolbar's
//! `StatusIconStates`: while operations run the ring in `SystemFillColorAttentionBrush` on a
//! `SubtleFillColorSecondaryBrush` track and the badge counting them (`TasksOnging`, `TasksFailure`); once they have
//! all succeeded a green track and a green tick badge (`TasksSuccess`: `SuccessIconInfoBadgeStyle`); once they have
//! ended with one failed or cancelled a red track and a red cross badge (`TasksCompletionWithFailure`:
//! `CriticalIconInfoBadgeStyle`). When it is shown is the status center's to say (`ShowProgressRing`, `jobs.rs`).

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
/// The `InfoBadge`'s icon: `InfoBadgeMaxHeight` (16) less `IconInfoBadgeIconMargin` (4) above and below.
const BADGE_ICON: i32 = 8;

/// Files' `InfoBadgeState`, as the toolbar draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// Operations run (1, and 2: one failed while others run): the count.
    Running,
    /// Everything listed succeeded (0): a tick.
    Succeeded,
    /// Nothing runs and one failed or was cancelled (3): a cross.
    Failed,
}

/// What the picture shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    /// The ring and badge rather than the icon (`ShowProgressRing`).
    pub shown: bool,
    /// The running operations' average progress in whole percent (`AverageOperationProgressValue`).
    pub percent: u32,
    /// How many run (`InfoBadgeValue`).
    pub count: usize,
    /// Which of the toolbar's states.
    pub badge: Badge,
}

/// The picture.
pub struct Ring {
    /// The icon, or the ring with its badge.
    pub widget: gtk::Stack,
    track: gtk::DrawingArea,
    area: gtk::DrawingArea,
    badge: gtk::Box,
    value: gtk::Label,
    mark: gtk::Image,
    percent: std::cell::Cell<u32>,
}

fn source(area: &gtk::DrawingArea, cairo: &gtk::cairo::Context) {
    let colour = area.color();
    cairo.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        f64::from(colour.alpha()),
    );
    cairo.set_line_width(STROKE);
}

impl Ring {
    /// The icon alone: nothing is listed.
    #[must_use]
    pub fn new() -> Rc<Self> {
        let area = gtk::DrawingArea::builder()
            .content_width(SIZE)
            .content_height(SIZE)
            .accessible_role(gtk::AccessibleRole::ProgressBar)
            .build();
        area.add_css_class("explorer-status-ring");
        area.update_property(&[gtk::accessible::Property::Label(strings::STATUS_RING)]);
        // the ring's Background: the whole circle beneath its arc
        let track = gtk::DrawingArea::builder()
            .content_width(SIZE)
            .content_height(SIZE)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        track.add_css_class("explorer-status-ring-track");
        track.set_draw_func(|track, cairo, width, height| {
            source(track, cairo);
            let (width, height) = (f64::from(width), f64::from(height));
            cairo.arc(width / 2.0, height / 2.0, (width.min(height) - STROKE) / 2.0, 0.0, TAU);
            let _ = cairo.stroke(); // a frame that cannot be drawn is drawn at the next change
        });
        let value = gtk::Label::new(None);
        let mark = gtk::Image::new();
        mark.set_pixel_size(BADGE_ICON);
        mark.set_accessible_role(gtk::AccessibleRole::Presentation);
        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        badge.add_css_class("explorer-status-badge");
        badge.append(&value);
        badge.append(&mark);
        badge.set_halign(gtk::Align::Center);
        badge.set_valign(gtk::Align::Center);
        let busy = gtk::Overlay::builder().child(&track).build();
        busy.set_halign(gtk::Align::Center);
        busy.set_valign(gtk::Align::Center);
        busy.add_overlay(&area);
        busy.add_overlay(&badge);
        let widget = gtk::Stack::new();
        widget.set_hhomogeneous(false);
        widget.set_vhomogeneous(false);
        // NavigationToolbar.xaml's ThemedIcon, of the default type: in its layers (THEME-05)
        widget.add_named(&gtk::Image::from_icon_name(&icons::layered("StatusCenter")), Some(IDLE));
        widget.add_named(&busy, Some(BUSY));
        let ring = Rc::new(Self { widget, track, area, badge, value, mark, percent: std::cell::Cell::new(0) });
        let weak = Rc::downgrade(&ring);
        ring.area.set_draw_func(move |area, cairo, width, height| {
            let Some(ring) = weak.upgrade() else { return };
            // WinUI's determinate ring shows nothing at 0 %: an arc of no length would be drawn as its round cap, a dot
            let percent = ring.percent.get();
            if percent == 0 {
                return;
            }
            source(area, cairo);
            cairo.set_line_cap(gtk::cairo::LineCap::Round);
            let (width, height) = (f64::from(width), f64::from(height));
            let top = -FRAC_PI_2;
            let radius = (width.min(height) - STROKE) / 2.0;
            cairo.arc(width / 2.0, height / 2.0, radius, top, top + TAU * f64::from(percent) / PERCENT);
            let _ = cairo.stroke(); // a frame that cannot be drawn is drawn at the next change
        });
        ring
    }

    /// Show `view`.
    pub fn show(&self, view: View) {
        self.percent.set(view.percent.min(100));
        self.area.update_property(&[gtk::accessible::Property::ValueNow(f64::from(self.percent.get()))]);
        let (state, mark) = match view.badge {
            Badge::Running => ("running", None),
            Badge::Succeeded => ("succeeded", Some("glyph.checkmark")), // SymbolIconSource Accept
            Badge::Failed => ("failed", Some("glyph.cancel")),          // SymbolIconSource Cancel
        };
        for widget in [self.track.upcast_ref::<gtk::Widget>(), self.area.upcast_ref(), self.badge.upcast_ref()] {
            for class in ["running", "succeeded", "failed"] {
                if class == state {
                    widget.add_css_class(class);
                } else {
                    widget.remove_css_class(class);
                }
            }
        }
        // InfoBadge: its value when it has one (0 and up), else its icon
        self.value.set_text(&view.count.to_string());
        self.value.set_visible(view.badge == Badge::Running);
        self.mark.set_visible(mark.is_some());
        if let Some(mark) = mark {
            self.mark.set_icon_name(Some(&icons::name(mark)));
        }
        self.track.queue_draw();
        self.area.queue_draw();
        self.widget.set_visible_child_name(if view.shown { BUSY } else { IDLE });
    }
}
