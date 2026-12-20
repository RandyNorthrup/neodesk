// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Following the config file: the running process applies hand edits (and other processes' saves, Settings' among
//! them) at once.
//!
//! A save is several file events (NeoDesk itself writes a finished copy and renames it over the file), so the file is
//! read once they have settled. A file that does not parse (half-edited, or wrong) is reported and ignored: the
//! process keeps the settings it has.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use neodesk_core::config::{self, Config};

/// A save is several file events: the file is read once they have settled for this long.
pub const SETTLE: Duration = Duration::from_millis(100);

/// Calls `apply` with the config each time the file changes and still parses.
pub struct Follow {
    _monitor: gio::FileMonitor,
    _pending: Rc<RefCell<Option<glib::SourceId>>>,
}

fn read(path: &Path, who: &str) -> Option<Config> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            glib::g_warning!("neodesk-shell", "{who} keeps its settings: {}", config::strerror(&err));
            return None;
        }
    };
    match config::parse(&text, path) {
        Ok(settings) => Some(settings),
        Err(err) => {
            glib::g_warning!("neodesk-shell", "{who} keeps its settings: {err}"); // a half-edited file must not take it down
            None
        }
    }
}

impl Follow {
    /// Watch `path`; `who` names the process in the warning about a file that does not parse.
    ///
    /// # Errors
    /// The file cannot be watched.
    pub fn new(path: PathBuf, who: &str, apply: impl Fn(Config) + 'static) -> Result<Self, glib::Error> {
        let monitor =
            gio::File::for_path(&path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)?;
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        let apply = Rc::new(apply);
        let who = who.to_owned();
        let waiting = Rc::clone(&pending);
        monitor.connect_changed(move |_, _, _, event| {
            if !matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::Renamed
            ) {
                return;
            }
            if let Some(source) = waiting.borrow_mut().take() {
                source.remove();
            }
            let (path, who, apply, done) = (path.clone(), who.clone(), Rc::clone(&apply), Rc::clone(&waiting));
            let source = glib::timeout_add_local_once(SETTLE, move || {
                done.borrow_mut().take();
                if let Some(settings) = read(&path, &who) {
                    apply(settings);
                }
            });
            waiting.borrow_mut().replace(source);
        });
        Ok(Self { _monitor: monitor, _pending: pending })
    }
}
