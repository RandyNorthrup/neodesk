//! Opt-in timing of each opening, to find where key-to-screen time goes on a real desktop.
//!
//! With `NEODESK_TRACE` set in the process's environment, a request carrying its key's start (see
//! [`crate::latency`]) begins a trace, and each step after it is logged as milliseconds since the key was pressed:
//! the request being read, the steps of the surface's opening, and the phases of the frame that shows it (the frame
//! clock's before-paint, layout, paint and after-paint). Without the variable nothing is measured or logged.
//!
//! The key's start is the kernel's record of when its `neodesk` process started, in whole clock ticks (10 ms): the
//! first step can show up to 10 ms more than was spent.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::LazyLock;

use gtk::prelude::*;

use crate::latency;

/// The environment variable that turns tracing on.
pub const VARIABLE: &str = "NEODESK_TRACE";

static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os(VARIABLE).is_some_and(|v| !v.is_empty()));

thread_local! {
    static ORIGIN: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Whether tracing is on.
#[must_use]
pub fn enabled() -> bool {
    *ENABLED
}

/// Start a trace for `what`, whose key was pressed at `started` (the boot clock, in seconds); a request without
/// a key (`stats`) leaves the current trace going.
pub fn begin(what: &str, started: Option<f64>) {
    if !enabled() || started.is_none() {
        return;
    }
    ORIGIN.with(|origin| origin.set(started));
    mark(&format!("{what}: request read"));
}

/// Log `step` with the time since the traced key was pressed.
pub fn mark(step: &str) {
    if !enabled() {
        return;
    }
    let Some(started) = ORIGIN.with(Cell::get) else { return };
    glib::g_message!("neodesk-shell", "trace +{:.1} ms {step}", (latency::now() - started) * 1000.0);
}

/// Log the phases of `window`'s next frame (the one that shows what was asked for), then stop.
pub fn frame(window: &impl IsA<gtk::Widget>) {
    if !enabled() {
        return;
    }
    let Some(clock) = window.as_ref().frame_clock() else {
        mark("frame: the surface is not realized yet");
        return;
    };
    let handlers: Rc<RefCell<Vec<glib::SignalHandlerId>>> = Rc::default();
    for (phase, signal) in [
        ("before-paint", "before-paint"),
        ("layout done", "layout"),
        ("paint done", "paint"),
        ("after-paint", "after-paint"),
    ] {
        let (done, owner) = (Rc::clone(&handlers), clock.clone());
        let id = clock.connect_local(signal, true, move |_| {
            mark(&format!("frame: {phase}"));
            if phase == "after-paint" {
                for id in done.borrow_mut().drain(..) {
                    owner.disconnect(id);
                }
            }
            None
        });
        handlers.borrow_mut().push(id);
    }
}

thread_local! {
    static STARTED: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Note that the process has started (the first thing `main` does), for [`startup`].
pub fn process_started() {
    STARTED.with(|started| started.set(Some(latency::now())));
}

/// Log a start-up `step` with the time since the process started (with tracing on).
pub fn startup(step: &str) {
    if !enabled() {
        return;
    }
    let Some(started) = STARTED.with(Cell::get) else { return };
    glib::g_message!("neodesk-shell", "start +{:.1} ms {step}", (latency::now() - started) * 1000.0);
}
