// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The screen recording's indicator: while a recording runs (docs/native/screenshots.md), each bar shows a red dot
//! and the time recorded, first on the right; a click stops the recording.
//!
//! The desktop process writes `$XDG_RUNTIME_DIR/neodesk-recording.json` (`{"started": unix seconds}`) when a
//! recording starts and removes it when it stops; the bar follows the file (no wakeups while nothing records) and
//! counts the time once a second while it is there. A click asks the desktop process to stop
//! (`screenshot` `stop` on its socket), as the toolbar key does.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use gtk4::{gio, glib};
use neodesk_core::ipc::{self, Request};

use crate::label::BarLabel;
use crate::log;

/// The item's CSS class.
pub const CLASS: &str = "recording";
/// The dot before the time.
const DOT: &str = "\u{25cf}";
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3600;
const TICK: Duration = Duration::from_secs(1);
/// The item's look, beside the bar's own.
pub const CSS: &str = "
window.neodesk-bar label.recording { color: #8b1e2b; font-weight: bold; }
";

/// The time recorded as the indicator shows it: `m:ss`, or `h:mm:ss` from an hour.
#[must_use]
pub fn elapsed_text(seconds: u64) -> String {
    let (hours, minutes, rest) =
        (seconds / SECONDS_PER_HOUR, seconds % SECONDS_PER_HOUR / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE);
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}") } else { format!("{minutes}:{rest:02}") }
}

/// When the recording the file describes started (unix seconds), or None (no file, or not one of ours).
#[must_use]
pub fn started_of(text: &str) -> Option<f64> {
    serde_json::from_str::<serde_json::Value>(text).ok()?.get("started")?.as_f64().filter(|s| s.is_finite() && *s > 0.0)
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

struct Inner {
    file: PathBuf,
    socket: Option<PathBuf>,
    started: RefCell<Option<f64>>,
    items: RefCell<Vec<glib::WeakRef<BarLabel>>>,
    tick: RefCell<Option<glib::SourceId>>,
    _monitor: Option<gio::FileMonitor>,
}

/// Follows the recording and keeps every bar's indicator current.
#[derive(Clone)]
pub struct Recording(Rc<Inner>);

impl Recording {
    /// Follow `file` (the desktop process's recording file); a click asks `socket` to stop.
    #[must_use]
    pub fn new(file: PathBuf, socket: Option<PathBuf>) -> Self {
        let monitor = gio::File::for_path(&file).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);
        let monitor = monitor.map_err(|err| log::warn(&format!("a recording will not show in the bar: {err}"))).ok();
        let recording = Self(Rc::new(Inner {
            file,
            socket,
            started: RefCell::new(None),
            items: RefCell::default(),
            tick: RefCell::default(),
            _monitor: monitor.clone(),
        }));
        if let Some(monitor) = &monitor {
            let weak = Rc::downgrade(&recording.0);
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).read();
                }
            });
        }
        recording.read();
        recording
    }

    /// The indicator for a bar: shown only while recording.
    #[must_use]
    pub fn item(&self) -> BarLabel {
        let item = BarLabel::new("", &["item", CLASS], gtk4::AccessibleRole::Button);
        let click = gtk4::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).stop();
            }
        });
        item.add_controller(click);
        self.0.items.borrow_mut().push(item.downgrade());
        self.show(&item);
        item
    }

    /// Put the indicator first on `right` (a bar's right-hand items).
    pub fn attach(&self, right: &gtk4::Box) {
        right.prepend(&self.item());
    }

    fn read(&self) {
        let started = std::fs::read_to_string(&self.0.file).ok().as_deref().and_then(started_of);
        self.0.started.replace(started);
        if started.is_some() {
            self.start_ticking();
        } else if let Some(id) = self.0.tick.take() {
            id.remove();
        }
        self.refresh();
    }

    fn start_ticking(&self) {
        if self.0.tick.borrow().is_some() {
            return;
        }
        let weak: Weak<Inner> = Rc::downgrade(&self.0);
        let id = glib::timeout_add_local(TICK, move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            Self(inner).refresh();
            glib::ControlFlow::Continue
        });
        self.0.tick.replace(Some(id));
    }

    fn refresh(&self) {
        self.0.items.borrow_mut().retain(|weak| weak.upgrade().is_some());
        for item in self.0.items.borrow().iter().filter_map(glib::WeakRef::upgrade) {
            self.show(&item);
        }
    }

    fn show(&self, item: &BarLabel) {
        let Some(started) = *self.0.started.borrow() else {
            item.set_visible(false);
            return;
        };
        let seconds = (now() - started).max(0.0).floor();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // whole seconds since the start, not negative
        let text = elapsed_text(seconds as u64);
        item.set_label(&format!("{DOT} {text}"));
        item.update_property(&[gtk4::accessible::Property::Label(&format!("Stop recording ({text} recorded)"))]);
        item.set_visible(true);
    }

    /// Ask the desktop process to stop the recording (on a worker: the bar never waits for it).
    fn stop(&self) {
        let Some(socket) = self.0.socket.clone() else { return };
        gio::spawn_blocking(move || stop_at(&socket));
    }
}

fn stop_at(socket: &Path) {
    let request = Request::new("screenshot").with("action", "stop");
    if let Err(err) = ipc::call(socket, &request, ipc::DEFAULT_TIMEOUT) {
        log::warn(&format!("the recording could not be stopped: {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_recorded_reads_as_minutes_and_seconds_then_hours() {
        assert_eq!(elapsed_text(0), "0:00");
        assert_eq!(elapsed_text(65), "1:05");
        assert_eq!(elapsed_text(3599), "59:59");
        assert_eq!(elapsed_text(3600 + 61), "1:01:01");
    }

    #[test]
    fn only_a_start_in_the_file_is_a_recording() {
        assert_eq!(started_of(r#"{"started": 1763900000.5, "path": "/p/a.mp4"}"#), Some(1_763_900_000.5));
        assert_eq!(started_of(r#"{"started": "soon"}"#), None);
        assert_eq!(started_of("{}"), None);
        assert_eq!(started_of("not json"), None);
        assert_eq!(started_of(r#"{"started": -1}"#), None);
    }
}
