// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/StatusCenter/SpeedGraph.cs (MIT)

//! A status center card's speed graph (STAT-04; Files' `SpeedGraph`): an area chart of the speed at each point of
//! the progress, straight segments from the bottom left, the tinted background and the area cut off at the progress
//! so far, and a line across at the latest speed. The line and the cut move to their new place over 72 ms, linearly,
//! as Files' composition animations do (at once when animations are off: THEME-08, A11Y-04). Files draws it with
//! Windows' composition visuals; here it is one drawing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

/// How long the line and the cut take to move (`SpeedGraph.UpdateGraph`'s `TimeSpan.FromMilliseconds(72)`).
const MOVE: Duration = Duration::from_millis(72);
/// The room left above the highest speed (`YValue`'s `height - 48`) and below the lowest (`- 4`).
const ABOVE: f64 = 48.0;
const BELOW: f64 = 4.0;
/// The graph reaches this far past its grid on every side (StatusCenter.xaml: `Padding="-2,-2,-2,-2"`).
const BLEED: f64 = 2.0;
/// The line at the latest speed (`line.Size = new(width, 1.5f)`).
const LINE: f64 = 1.5;
/// The area's outline (`graphShape.StrokeThickness = 1f`).
const OUTLINE: f64 = 1.0;
/// "A little extra part so that steep lines don't get cut off" (`CreatePathFromPoints`).
const EXTRA: f64 = 2.0;
/// The accent's alpha for the background and the bottom of the fill (`veryLightColor`: `A = 0x0f`), and the top of
/// the fill (`slightlyDarkerColor`: 0x55 light, 0x7f dark).
const VERY_LIGHT: f64 = 15.0 / 255.0;
const DARKER_LIGHT: f64 = 85.0 / 255.0;
const DARKER_DARK: f64 = 127.0 / 255.0;
const PERCENT: f64 = 100.0;
/// A new point only once the progress has moved this much (StatusCenterItem.cs: "'debounce' updates a bit").
pub const STEP: f64 = 0.5;

/// A value moving from `from` to `to` since `start` (microseconds of the frame clock).
#[derive(Clone, Copy, Default)]
struct Motion {
    from: f64,
    to: f64,
    start: i64,
}

impl Motion {
    fn at(self, now: i64, moving: bool) -> f64 {
        let length = i64::try_from(MOVE.as_micros()).unwrap_or(i64::MAX);
        if !moving || now >= self.start + length {
            return self.to;
        }
        #[allow(clippy::cast_precision_loss)] // microseconds within 72 ms
        let done = (now - self.start).max(0) as f64 / length as f64;
        self.from + (self.to - self.from) * done
    }
}

/// The graph.
pub struct SpeedGraph {
    /// Its drawing.
    pub area: gtk::DrawingArea,
    /// (percent done, speed), as Files' `SpeedGraphValues`.
    points: RefCell<Vec<(f64, f64)>>,
    /// `highestValue`.
    highest: Cell<f64>,
    /// The line's speed, and the cut's percent.
    line: Cell<Motion>,
    cut: Cell<Motion>,
}

impl SpeedGraph {
    /// An empty graph.
    #[must_use]
    pub fn new() -> Rc<Self> {
        let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).can_target(false).build();
        area.add_css_class("explorer-speed-graph");
        area.set_accessible_role(gtk::AccessibleRole::Presentation);
        let graph = Rc::new(Self {
            area,
            points: RefCell::default(),
            highest: Cell::new(0.0),
            line: Cell::default(),
            cut: Cell::default(),
        });
        let weak = Rc::downgrade(&graph);
        graph.area.set_draw_func(move |area, cairo, width, height| {
            if let Some(graph) = weak.upgrade() {
                graph.draw(area, cairo, f64::from(width), f64::from(height));
            }
        });
        graph
    }

    /// The last point's percent, if there is one.
    #[must_use]
    pub fn last_percent(&self) -> Option<f64> {
        self.points.borrow().last().map(|p| p.0)
    }

    /// Add the point (`percent` done, `speed`) unless the progress has not moved [`STEP`] since the last one.
    pub fn add(&self, percent: f64, speed: f64) {
        if self.last_percent().is_some_and(|last| percent - last <= STEP) {
            return;
        }
        self.points.borrow_mut().push((percent, speed));
        if speed > self.highest.get() {
            self.highest.set(speed);
        }
        let now = self.area.frame_clock().map_or(0, |clock| clock.frame_time());
        let moving = self.area.is_mapped() && self.area.settings().is_gtk_enable_animations();
        for (motion, to) in [(&self.line, speed), (&self.cut, percent)] {
            let from = motion.get().at(now, moving);
            motion.set(Motion { from, to, start: now });
        }
        self.area.queue_draw();
        if moving {
            // a frame each until the motion has ended
            let length = i64::try_from(MOVE.as_micros()).unwrap_or(i64::MAX);
            self.area.add_tick_callback(move |area, clock| {
                area.queue_draw();
                if clock.frame_time() >= now + length { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
            });
        }
    }

    /// `YValue`: where `speed` is drawn in a graph `height` high.
    fn y(&self, speed: f64, height: f64) -> f64 {
        let highest = self.highest.get();
        let share = if highest > 0.0 { speed / highest } else { 0.0 };
        height - share * (height - ABOVE) - BELOW
    }

    fn draw(&self, area: &gtk::DrawingArea, cairo: &gtk::cairo::Context, width: f64, height: f64) {
        let points = self.points.borrow();
        let Some(&(last_percent, last_speed)) = points.last() else { return };
        let colour = area.color();
        let (red, green, blue) = (f64::from(colour.red()), f64::from(colour.green()), f64::from(colour.blue()));
        let light = area.root().is_some_and(|root| root.has_css_class(crate::services::Palette::Light.class()));
        let darker = if light { DARKER_LIGHT } else { DARKER_DARK };
        // the graph is the grid's size and its bleed on every side
        cairo.translate(-BLEED, -BLEED);
        let (width, height) = (width + 2.0 * BLEED, height + 2.0 * BLEED);
        let now = area.frame_clock().map_or(0, |clock| clock.frame_time());
        let moving = area.settings().is_gtk_enable_animations();
        // the container (the background and the area) is cut at the progress: `graphClip.RightInset`
        let cut = width * self.cut.get().at(now, moving) / PERCENT + 1.0;
        let _ = cairo.save();
        cairo.rectangle(0.0, 0.0, cut.min(width), height);
        cairo.clip();
        cairo.set_source_rgba(red, green, blue, VERY_LIGHT);
        let _ = cairo.paint();
        cairo.move_to(0.0, height);
        for &(percent, speed) in points.iter() {
            cairo.line_to(width * percent / PERCENT, self.y(speed, height));
        }
        let end = width * last_percent / PERCENT + EXTRA;
        cairo.line_to(end, self.y(last_speed, height));
        cairo.line_to(end, height);
        cairo.close_path();
        let fill = gtk::cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
        fill.add_color_stop_rgba(0.0, red, green, blue, darker);
        fill.add_color_stop_rgba(1.0, red, green, blue, VERY_LIGHT);
        let _ = cairo.set_source(&fill);
        let _ = cairo.fill_preserve();
        cairo.set_source_rgb(red, green, blue);
        cairo.set_line_width(OUTLINE);
        let _ = cairo.stroke();
        let _ = cairo.restore();
        // the line at the latest speed, across the whole graph
        let at = self.y(self.line.get().at(now, moving), height);
        cairo.set_source_rgb(red, green, blue);
        cairo.rectangle(0.0, at, width, LINE);
        let _ = cairo.fill(); // a frame that cannot be drawn is drawn at the next change
    }
}
