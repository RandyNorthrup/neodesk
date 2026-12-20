// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Key-to-screen latency: from the key press to the first frame of the surface it opens.
//!
//! A key runs a `neodesk` command; the command sends the moment its process started (the kernel's record, on the
//! boot clock) with its request. When the surface's first frame after the request is painted, the desktop process
//! records the difference. That is the latency the owner feels, process start-up included; `neodesk stats` reports
//! it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk::prelude::*;
use nix::time::{ClockId, clock_gettime};
use serde_json::{Map, Value, json};

/// Kept per surface: enough for a percentile, bounded so the process never grows.
pub const SAMPLES_KEPT: usize = 500;
const PERCENT: usize = 100;
const P95: usize = 95;

/// The boot clock, as process start times are given (it keeps counting through suspend, as they do).
#[must_use]
pub fn now() -> f64 {
    clock_gettime(ClockId::CLOCK_BOOTTIME).map_or(0.0, |t| {
        #[allow(clippy::cast_precision_loss)] // seconds since boot
        let seconds = t.tv_sec() as f64 + t.tv_nsec() as f64 / 1e9;
        seconds
    })
}

/// The `started` time a request carries (None when it has none or it is not a number).
#[must_use]
pub fn started_of(args: &Map<String, Value>) -> Option<f64> {
    match args.get("started") {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// A queued request older than this (seconds, boot clock) is stale: acting on it replays clicks from before a
/// freeze, so toggles cancel out and the desktop looks broken. Fresh requests arrive in well under a second.
pub const STALE_REQUEST_S: f64 = 10.0;

/// Whether a request that started at `started` is stale at `at` (requests without a start are never stale).
#[must_use]
pub fn is_stale(started: Option<f64>, at: f64) -> bool {
    started.is_some_and(|started| at - started > STALE_REQUEST_S)
}

/// Python's `round(value, 1)`.
fn round1(value: f64) -> f64 {
    neodesk_core::pyrepr::round_digits(value, 1)
}

/// Recent key-to-screen times per surface, in milliseconds.
#[derive(Debug, Default, Clone)]
pub struct Latency {
    samples: Rc<RefCell<Vec<Samples>>>,
}

/// One surface's recent times.
type Samples = (String, VecDeque<f64>);

impl Latency {
    /// Keep one measurement.
    pub fn record(&self, kind: &str, milliseconds: f64) {
        let mut samples = self.samples.borrow_mut();
        let index = samples.iter().position(|(k, _)| k == kind).unwrap_or_else(|| {
            samples.push((kind.to_owned(), VecDeque::with_capacity(SAMPLES_KEPT)));
            samples.len() - 1
        });
        let kept = &mut samples[index].1;
        if kept.len() == SAMPLES_KEPT {
            kept.pop_front();
        }
        kept.push_back(milliseconds);
    }

    /// Record `kind` when `window` paints its next frame (nothing when the request carried no start).
    pub fn watch(&self, kind: &str, window: &impl IsA<gtk::Widget>, started: Option<f64>) {
        let Some(started) = started else { return };
        let window = window.as_ref().clone();
        let Some(clock) = window.frame_clock() else {
            // Not realized yet: it realizes when shown, then paints. The handler goes with its first call.
            let this = self.clone();
            let kind = kind.to_owned();
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
            let once = Rc::clone(&handler);
            let id = window.connect_realize(move |realized| {
                if let Some(id) = once.borrow_mut().take() {
                    realized.disconnect(id);
                }
                this.watch(&kind, realized, Some(started));
            });
            handler.replace(Some(id));
            return;
        };
        crate::trace::mark(&format!("{kind}: shown, waiting for its frame"));
        crate::trace::frame(&window);
        let this = self.clone();
        let kind = kind.to_owned();
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let once = Rc::clone(&handler);
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = once.borrow_mut().take() {
                clock.disconnect(id);
            }
            this.record(&kind, (now() - started) * 1000.0);
        });
        handler.replace(Some(id));
    }

    /// Count, median, 95th percentile and worst per surface.
    #[must_use]
    pub fn stats(&self) -> Map<String, Value> {
        let mut found = Map::new();
        for (kind, values) in self.samples.borrow().iter() {
            let mut ordered: Vec<f64> = values.iter().copied().collect();
            ordered.sort_by(f64::total_cmp);
            let n = ordered.len();
            found.insert(
                kind.clone(),
                json!({
                    "count": n,
                    "median_ms": round1(ordered[n / 2]),
                    "p95_ms": round1(ordered[(n - 1).min(n * P95 / PERCENT)]),
                    "worst_ms": round1(ordered[n - 1]),
                }),
            );
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Every kind's sample count (for tests of the bookkeeping).
    fn counts(stats: &Map<String, Value>) -> HashMap<String, u64> {
        stats.iter().map(|(k, v)| (k.clone(), v.get("count").and_then(Value::as_u64).unwrap_or(0))).collect()
    }

    #[test]
    fn figures_are_count_median_p95_and_worst_rounded_to_a_tenth() {
        let latency = Latency::default();
        for ms in [30.04, 10.0, 20.06, 40.0] {
            latency.record("launcher", ms);
        }
        let stats = latency.stats();
        assert_eq!(stats["launcher"], json!({"count": 4, "median_ms": 30.0, "p95_ms": 40.0, "worst_ms": 40.0}));
        assert_eq!(counts(&stats)["launcher"], 4);
        for i in 0..SAMPLES_KEPT + 3 {
            latency.record("dock", f64::from(u32::try_from(i).unwrap()));
        }
        assert_eq!(counts(&latency.stats())["dock"], SAMPLES_KEPT as u64);
    }

    #[test]
    fn stale_requests_are_old_ones_with_a_start() {
        assert!(!is_stale(None, 100.0));
        assert!(!is_stale(Some(95.0), 100.0));
        assert!(is_stale(Some(80.0), 100.0));
    }

    #[test]
    fn a_start_must_be_a_number() {
        let args = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(started_of(&args(json!({"started": 12.5}))), Some(12.5));
        assert_eq!(started_of(&args(json!({"started": 3}))), Some(3.0));
        assert_eq!(started_of(&args(json!({"started": true}))), None);
        assert_eq!(started_of(&args(json!({"started": "3"}))), None);
        assert_eq!(started_of(&args(json!({}))), None);
    }
}
