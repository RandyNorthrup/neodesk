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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::*;

    #[test]
    fn os_error_formats_errno_and_custom_errors() {
        let missing = fs::read_to_string("/nonexistent/neodesk-watch-test.toml").unwrap_err();
        let formatted = os_error(&missing, Path::new("/tmp/missing.toml"));
        assert!(formatted.starts_with("[Errno "), "unexpected: {formatted}");
        assert!(formatted.contains("'/tmp/missing.toml'"));

        let custom = io::Error::other("synthetic failure");
        assert_eq!(os_error(&custom, Path::new("/tmp/x")), "synthetic failure");
    }

    #[test]
    fn read_applies_valid_config_and_ignores_invalid_or_missing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");

        let applied = Rc::new(Cell::new(0usize));
        let applied_clone = Rc::clone(&applied);
        let apply: Apply = Box::new(move |cfg| {
            assert_eq!(cfg.appearance.theme, "slate");
            applied_clone.set(applied_clone.get() + 1);
        });

        // Missing file does not call apply.
        read(&path, "test-watch", &apply);
        assert_eq!(applied.get(), 0);

        // Invalid TOML does not call apply.
        fs::write(&path, "appearance = [unclosed").unwrap();
        read(&path, "test-watch", &apply);
        assert_eq!(applied.get(), 0);

        // Valid TOML calls apply.
        fs::write(&path, "[appearance]\ntheme = \"slate\"\n").unwrap();
        read(&path, "test-watch", &apply);
        assert_eq!(applied.get(), 1);
    }

    #[test]
    fn follow_watches_file_changes_debounces_and_cancels() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        fs::write(&path, "[appearance]\ntheme = \"slate\"\n").unwrap();

        let ctx = glib::MainContext::default();
        let _owner = loop {
            if let Ok(guard) = ctx.acquire() {
                break guard;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen_cb = Rc::clone(&seen);

        let follow = Follow::new(
            &path,
            "test-follow",
            Box::new(move |cfg| {
                seen_cb.borrow_mut().push(cfg.appearance.theme);
            }),
        )
        .expect("follow monitor");

        // Trigger two rapid atomic saves to exercise debounce cancellation of the first pending timer.
        crate::paths::write_atomic(&path, "[appearance]\ntheme = \"sand\"\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_millis(50);
        while std::time::Instant::now() < deadline {
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        crate::paths::write_atomic(&path, "[appearance]\ntheme = \"powder-blue\"\n").unwrap();

        let deadline = std::time::Instant::now() + Duration::from_millis(2000);
        while std::time::Instant::now() < deadline && seen.borrow().is_empty() {
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }

        follow.cancel();
        // Drain any remaining queued callbacks before releasing the default MainContext.
        while ctx.iteration(false) {}
        assert!(
            seen.borrow().iter().any(|t| t == "powder-blue"),
            "expected powder-blue update from atomic config save, got {:?}",
            seen.borrow()
        );
    }
}
