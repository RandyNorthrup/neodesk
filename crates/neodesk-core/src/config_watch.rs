// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Following the config file: a running process applies hand edits (and other processes' saves) at once
//! (`neodesk.config_watch`).
//!
//! A save is several file events (NeoDesk itself writes a finished copy and renames it over the file), so the file is
//! read once they have settled. A file that does not parse (half-edited, or wrong) is reported and ignored: the
//! process keeps the settings it has.

use std::cell::RefCell;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;

use crate::config::{self, Config};
use crate::pyrepr;

/// A save is several file events: the file is read once they have settled.
pub const SETTLE: Duration = Duration::from_millis(100);

/// What a change of the file calls with the new settings.
pub type Apply = Box<dyn Fn(Config)>;

/// Calls its `apply` with the config each time the file changes and still parses (for as long as it is kept).
pub struct Follow {
    monitor: gio::FileMonitor,
}

impl Follow {
    /// Watch `path`; `who` names the process in the warning about a file that does not parse.
    ///
    /// # Errors
    /// The file's folder cannot be watched.
    pub fn new(path: &Path, who: &str, apply: Apply) -> Result<Self, glib::Error> {
        let monitor =
            gio::File::for_path(path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)?;
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let apply: Rc<Apply> = Rc::new(apply);
        let (path, who) = (path.to_path_buf(), who.to_owned());
        monitor.connect_changed(move |_monitor, _file, _other, event| {
            if !matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::Renamed
            ) {
                return;
            }
            if let Some(source) = pending.borrow_mut().take() {
                source.remove();
            }
            let (pending_inner, apply, path, who) = (Rc::clone(&pending), Rc::clone(&apply), path.clone(), who.clone());
            let source = glib::timeout_add_local_once(SETTLE, move || {
                pending_inner.borrow_mut().take();
                read(&path, &who, &apply);
            });
            pending.borrow_mut().replace(source);
        });
        Ok(Self { monitor })
    }

    /// Stop following the file.
    pub fn cancel(&self) {
        self.monitor.cancel();
    }
}

/// An I/O error as Python's `str(OSError)` words it: `[Errno 2] No such file or directory: '/path'`.
#[must_use]
pub fn os_error(err: &io::Error, path: &Path) -> String {
    match err.raw_os_error() {
        Some(errno) => {
            format!("[Errno {errno}] {}: {}", config::strerror(err), pyrepr::string(&path.display().to_string()))
        }
        None => err.to_string(),
    }
}

fn read(path: &PathBuf, who: &str, apply: &Apply) {
    let settings = fs::read_to_string(path)
        .map_err(|err| os_error(&err, path))
        .and_then(|text| config::parse(&text, path).map_err(|err| err.to_string()));
    match settings {
        Ok(settings) => apply(settings),
        Err(message) => {
            // A half-edited file must not take the process down.
            let mut err = io::stderr().lock();
            let _ = writeln!(err, "{who} keeps its settings: {message}");
        }
    }
}
