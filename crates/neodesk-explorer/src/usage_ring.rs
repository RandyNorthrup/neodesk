// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Properties/GeneralPage.xaml (MIT)

//! A drive's ring on its General page (PROP-04): `GeneralPage.xaml`'s determinate `ProgressRing` (60 by 60) with the
//! space used in percent in its middle (`{0:0}%`, semi-bold). The free part is the ring's background
//! (`ProgressRingBackgroundThemeBrush`, Files' own #c3c3c3 / #191919: the colour of the ring's box), a whole circle;
//! the used part is an arc over it in the ring's foreground (the accent: the colour of the ring itself), from the top,
//! clockwise.

use std::f64::consts::{FRAC_PI_2, TAU};

use gtk::prelude::*;
use neodesk_explorer_core::properties;

use crate::ring::STROKE;

const PERCENT: f64 = 100.0;

/// The ring and its text.
pub struct UsageRing {
    /// The ring, its percentage over it.
    pub widget: gtk::Overlay,
}

impl UsageRing {
    /// A ring showing `percent` (0 to 100) used.
    #[must_use]
    pub fn new(percent: f64) -> Self {
        let percent = percent.clamp(0.0, PERCENT);
        let area = gtk::DrawingArea::builder().accessible_role(gtk::AccessibleRole::ProgressBar).build();
        area.add_css_class("explorer-properties-ring");
        area.set_draw_func(move |area, cairo, width, height| {
            let paint = |colour: gtk::gdk::RGBA| {
                cairo.set_source_rgba(
                    f64::from(colour.red()),
                    f64::from(colour.green()),
                    f64::from(colour.blue()),
                    f64::from(colour.alpha()),
                );
            };
            let (width, height) = (f64::from(width), f64::from(height));
            let (x, y, radius) = (width / 2.0, height / 2.0, (width.min(height) - STROKE) / 2.0);
            cairo.set_line_width(STROKE);
            if let Some(free) = area.parent().map(|ring| ring.color()) {
                paint(free);
                cairo.arc(x, y, radius, 0.0, TAU);
                let _ = cairo.stroke(); // a frame that cannot be drawn is drawn at the next one
            }
            // WinUI's determinate ring shows nothing of its foreground at 0 %: an arc of no length would be a dot
            if percent <= 0.0 {
                return;
            }
            paint(area.color());
            cairo.set_line_cap(gtk::cairo::LineCap::Round);
            let top = -FRAC_PI_2;
            cairo.arc(x, y, radius, top, top + TAU * percent / PERCENT);
            let _ = cairo.stroke();
        });
        let text = properties::percent_text(percent);
        area.update_property(&[
            gtk::accessible::Property::ValueMin(0.0),
            gtk::accessible::Property::ValueMax(PERCENT),
            gtk::accessible::Property::ValueNow(percent),
            gtk::accessible::Property::ValueText(&text),
            gtk::accessible::Property::Label(&text),
        ]);
        let label = gtk::Label::new(Some(&text));
        label.add_css_class("explorer-properties-ring-text");
        label.set_halign(gtk::Align::Center);
        label.set_valign(gtk::Align::Center);
        label.set_accessible_role(gtk::AccessibleRole::Presentation);
        let widget = gtk::Overlay::builder().child(&area).build();
        widget.add_css_class("explorer-properties-ring-box");
        widget.add_overlay(&label);
        widget.set_halign(gtk::Align::Start);
        widget.set_valign(gtk::Align::Center);
        Self { widget }
    }
}
