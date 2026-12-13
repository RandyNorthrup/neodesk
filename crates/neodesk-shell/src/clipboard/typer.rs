// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native `Super+Ctrl+V` clipboard-to-keystrokes typer (`neodesk clipboard type` / `stop`).
//!
//! Types the live Wayland clipboard text directly into the focused window via
//! [`crate::keyboard::virtual_kb::VirtualKeyboard`] (`zwp_virtual_keyboard_v1`):
//! - Line breaks (`\r\n`, `\n`, `\r`) are emitted as Enter (`KEY_ENTER`), tabs as Tab (`KEY_TAB`).
//! - Printable ASCII uses US hardware evdev scancodes on NeoDesk's dedicated US virtual keyboard;
//!   characters outside the US layout (accented letters, currency symbols, emoji, CJK, etc.) use
//!   direct XKB `Uxxxx` injection so the clipboard is never modified.
//! - Never runs while the session is locked (`AC-CLIPTYPE-3`).
//! - Aborts immediately on physical `Esc` (`Event::EscapePressed`), focus leaving the starting
//!   window (`Event::ActiveWindowChanged`), session lock (`Event::LockChanged`), or `neodesk clipboard stop`.
//! - Sends a desktop notification when the clipboard is empty or holds non-text data (`AC-CLIPTYPE-2`).

use std::io::{BufRead as _, BufReader};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use neodesk_core::compositor::neodesk::{Event as CompEvent, NeoDeskComp, Reply, Request};

use crate::keyboard::layout::MOD_SHIFT;
use crate::keyboard::virtual_kb::VirtualKeyboard;

const WL_PASTE: &str = "/usr/bin/wl-paste";
const NOTIFY_BUS: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

const KEY_TAB: u32 = 15;
const KEY_ENTER: u32 = 28;
const KEY_SPACE: u32 = 57;

/// Brief pause after `Super+Ctrl+V` so physical modifier keys settle before typing starts.
const START_SETTLE_STEP: Duration = Duration::from_millis(5);
const START_SETTLE_TICKS: usize = 9;
/// Inter-keystroke pacing (~250 chars/s): reliable across terminals/VMs and responsive to Esc cancel.
const KEY_PACE: Duration = Duration::from_millis(4);
/// Event socket read poll timeout so the watcher exits cleanly right after typing finishes.
const EVENT_READ_TIMEOUT: Duration = Duration::from_millis(50);

/// Result of reading the live Wayland clipboard without mutating it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardSnapshot {
    /// Non-empty UTF-8 text ready to type.
    Text(String),
    /// Clipboard is empty or has no active selection.
    Empty,
    /// Clipboard holds non-text content (such as `image/png`).
    NonText(String),
}

/// One atomic keystroke emitted by the clipboard typer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeStep {
    /// US hardware Linux evdev keycode with optional Shift modifier (`KEY_ENTER`, `KEY_TAB`, ASCII).
    Evdev {
        /// Linux evdev scancode.
        code: u32,
        /// Whether XKB Shift (`MOD_SHIFT`) is held for this tap.
        shift: bool,
    },
    /// Any printable Unicode scalar outside standard US ASCII, injected via `Uxxxx` XKB keymap.
    Unicode(char),
}

/// Pick the best UTF-8 text MIME type from `wl-paste --list-types` lines, or classify as empty/non-text.
///
/// # Errors
/// Returns [`ClipboardSnapshot::Empty`] when no MIME types are advertised, or
/// [`ClipboardSnapshot::NonText`] with the first advertised MIME type when no text type exists.
pub fn classify_mime_types(lines: &[String]) -> Result<String, ClipboardSnapshot> {
    let cleaned: Vec<&str> = lines.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if cleaned.is_empty() {
        return Err(ClipboardSnapshot::Empty);
    }
    for preferred in
        ["text/plain;charset=utf-8", "text/plain; charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"]
    {
        if let Some(&found) = cleaned.iter().find(|m| m.eq_ignore_ascii_case(preferred)) {
            return Ok(found.to_owned());
        }
    }
    if let Some(&any_text) = cleaned.iter().find(|m| m.to_ascii_lowercase().starts_with("text/")) {
        return Ok(any_text.to_owned());
    }
    Err(ClipboardSnapshot::NonText(cleaned[0].to_owned()))
}

/// Read the current live Wayland clipboard text without modifying the clipboard.
#[must_use]
pub fn read_live_clipboard() -> ClipboardSnapshot {
    let Ok(list_out) = Command::new(WL_PASTE).arg("--list-types").stdin(Stdio::null()).stderr(Stdio::null()).output()
    else {
        return ClipboardSnapshot::Empty;
    };
    if !list_out.status.success() {
        return ClipboardSnapshot::Empty;
    }
    let lines: Vec<String> = String::from_utf8_lossy(&list_out.stdout).lines().map(str::to_owned).collect();
    let mime = match classify_mime_types(&lines) {
        Ok(m) => m,
        Err(snap) => return snap,
    };
    let Ok(data_out) = Command::new(WL_PASTE)
        .args(["--no-newline", "--type", &mime])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return ClipboardSnapshot::Empty;
    };
    if !data_out.status.success() {
        return ClipboardSnapshot::Empty;
    }
    let text = String::from_utf8_lossy(&data_out.stdout).into_owned();
    if text.is_empty() { ClipboardSnapshot::Empty } else { ClipboardSnapshot::Text(text) }
}

/// Map a US ASCII character to `(evdev_code, needs_shift)`.
#[must_use]
const fn ascii_to_us_evdev(ch: char) -> Option<(u32, bool)> {
    match ch {
        'a' => Some((30, false)),
        'b' => Some((48, false)),
        'c' => Some((46, false)),
        'd' => Some((32, false)),
        'e' => Some((18, false)),
        'f' => Some((33, false)),
        'g' => Some((34, false)),
        'h' => Some((35, false)),
        'i' => Some((23, false)),
        'j' => Some((36, false)),
        'k' => Some((37, false)),
        'l' => Some((38, false)),
        'm' => Some((50, false)),
        'n' => Some((49, false)),
        'o' => Some((24, false)),
        'p' => Some((25, false)),
        'q' => Some((16, false)),
        'r' => Some((19, false)),
        's' => Some((31, false)),
        't' => Some((20, false)),
        'u' => Some((22, false)),
        'v' => Some((47, false)),
        'w' => Some((17, false)),
        'x' => Some((45, false)),
        'y' => Some((21, false)),
        'z' => Some((44, false)),
        'A' => Some((30, true)),
        'B' => Some((48, true)),
        'C' => Some((46, true)),
        'D' => Some((32, true)),
        'E' => Some((18, true)),
        'F' => Some((33, true)),
        'G' => Some((34, true)),
        'H' => Some((35, true)),
        'I' => Some((23, true)),
        'J' => Some((36, true)),
        'K' => Some((37, true)),
        'L' => Some((38, true)),
        'M' => Some((50, true)),
        'N' => Some((49, true)),
        'O' => Some((24, true)),
        'P' => Some((25, true)),
        'Q' => Some((16, true)),
        'R' => Some((19, true)),
        'S' => Some((31, true)),
        'T' => Some((20, true)),
        'U' => Some((22, true)),
        'V' => Some((47, true)),
        'W' => Some((17, true)),
        'X' => Some((45, true)),
        'Y' => Some((21, true)),
        'Z' => Some((44, true)),
        '1' => Some((2, false)),
        '2' => Some((3, false)),
        '3' => Some((4, false)),
        '4' => Some((5, false)),
        '5' => Some((6, false)),
        '6' => Some((7, false)),
        '7' => Some((8, false)),
        '8' => Some((9, false)),
        '9' => Some((10, false)),
        '0' => Some((11, false)),
        '!' => Some((2, true)),
        '@' => Some((3, true)),
        '#' => Some((4, true)),
        '$' => Some((5, true)),
        '%' => Some((6, true)),
        '^' => Some((7, true)),
        '&' => Some((8, true)),
        '*' => Some((9, true)),
        '(' => Some((10, true)),
        ')' => Some((11, true)),
        '-' => Some((12, false)),
        '_' => Some((12, true)),
        '=' => Some((13, false)),
        '+' => Some((13, true)),
        '[' => Some((26, false)),
        '{' => Some((26, true)),
        ']' => Some((27, false)),
        '}' => Some((27, true)),
        ';' => Some((39, false)),
        ':' => Some((39, true)),
        '\'' => Some((40, false)),
        '"' => Some((40, true)),
        '`' => Some((41, false)),
        '~' => Some((41, true)),
        '\\' => Some((43, false)),
        '|' => Some((43, true)),
        ',' => Some((51, false)),
        '<' => Some((51, true)),
        '.' => Some((52, false)),
        '>' => Some((52, true)),
        '/' => Some((53, false)),
        '?' => Some((53, true)),
        ' ' => Some((KEY_SPACE, false)),
        _ => None,
    }
}

/// Convert `text` into an ordered list of [`TypeStep`] keystrokes, normalizing `\r\n`/`\r`/`\n`
/// to Enter (`KEY_ENTER`), `\t` to Tab (`KEY_TAB`), US ASCII to evdev scancodes, and non-ASCII
/// printable Unicode to direct XKB `Uxxxx` steps.
#[must_use]
pub fn tokenize_for_typing(text: &str) -> Vec<TypeStep> {
    let mut steps = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                steps.push(TypeStep::Evdev { code: KEY_ENTER, shift: false });
            }
            '\n' => steps.push(TypeStep::Evdev { code: KEY_ENTER, shift: false }),
            '\t' => steps.push(TypeStep::Evdev { code: KEY_TAB, shift: false }),
            c if c.is_control() => {}
            c => {
                if let Some((code, shift)) = ascii_to_us_evdev(c) {
                    steps.push(TypeStep::Evdev { code, shift });
                } else {
                    steps.push(TypeStep::Unicode(c));
                }
            }
        }
    }
    steps
}

/// Whether a live compositor event requires aborting clipboard typing immediately (`AC-CLIPTYPE-3`).
#[must_use]
pub fn should_abort_on_event(event: &CompEvent, start_window: Option<&str>) -> bool {
    match event {
        CompEvent::EscapePressed | CompEvent::LockChanged { locked: true } => true,
        CompEvent::ActiveWindowChanged { address, .. } => start_window.is_some() && address.as_deref() != start_window,
        _ => false,
    }
}

/// Execute `steps` through `emit`, checking `cancel` before every keystroke. Returns how many steps ran.
pub fn run_typing_steps(
    steps: &[TypeStep],
    cancel: &AtomicBool,
    pace: Duration,
    mut emit: impl FnMut(TypeStep) -> Result<(), String>,
) -> usize {
    let mut typed = 0;
    for &step in steps {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        if emit(step).is_err() {
            break;
        }
        typed += 1;
        if !pace.is_zero() {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(pace);
        }
    }
    typed
}

/// Stateful controller owning any active background clipboard-typing job inside `neodesk-shell`.
#[derive(Clone, Default)]
pub struct ClipboardTyper {
    active: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

impl ClipboardTyper {
    /// Construct an idle clipboard typer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Abort any in-progress typing immediately.
    #[must_use]
    pub fn stop(&self) -> bool {
        let was_active = self.active.load(Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        was_active
    }

    /// Read the live clipboard and begin typing it into the focused window (`Super+Ctrl+V`).
    ///
    /// - Refuses while the session is locked (`AC-CLIPTYPE-3`).
    /// - If already typing, stops immediately (`AC-CLIPTYPE-3`).
    /// - Notifies the user if the clipboard is empty or non-text (`AC-CLIPTYPE-2`).
    ///
    /// # Errors
    /// Returns an error only if the virtual keyboard cannot be initialized synchronously (rare).
    pub fn trigger(&self) -> Result<serde_json::Value, String> {
        if compositor_is_locked() {
            return Ok(serde_json::json!({"typed": false, "reason": "locked"}));
        }
        if self.active.load(Ordering::SeqCst) {
            self.cancel.store(true, Ordering::SeqCst);
            return Ok(serde_json::json!({"typed": false, "stopped": true}));
        }

        let text = match read_live_clipboard() {
            ClipboardSnapshot::Text(t) => t,
            ClipboardSnapshot::Empty => {
                send_notification("Clipboard Empty", "Nothing to type — your clipboard is empty.");
                return Ok(serde_json::json!({"typed": false, "reason": "empty"}));
            }
            ClipboardSnapshot::NonText(mime) => {
                let body = if mime.starts_with("image/") {
                    "Nothing to type — your clipboard holds an image, not text.".to_owned()
                } else {
                    format!("Nothing to type — your clipboard holds non-text data ({mime}).")
                };
                send_notification("Clipboard Has No Text", &body);
                return Ok(serde_json::json!({"typed": false, "reason": "non-text", "mime": mime}));
            }
        };

        let steps = tokenize_for_typing(&text);
        if steps.is_empty() {
            send_notification("Clipboard Empty", "Nothing to type — your clipboard has no printable text.");
            return Ok(serde_json::json!({"typed": false, "reason": "empty"}));
        }

        let start_window = active_window_address();
        let total = steps.len();
        self.cancel.store(false, Ordering::SeqCst);
        self.active.store(true, Ordering::SeqCst);

        let active_flag = Arc::clone(&self.active);
        let cancel_flag = Arc::clone(&self.cancel);
        let watch_done = Arc::new(AtomicBool::new(false));
        spawn_abort_watcher(Arc::clone(&cancel_flag), Arc::clone(&watch_done), start_window);

        thread::spawn(move || {
            // Brief settle so held Super+Ctrl+V keys release cleanly without interfering with typed keys.
            for _ in 0..START_SETTLE_TICKS {
                if cancel_flag.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(START_SETTLE_STEP);
            }
            if !cancel_flag.load(Ordering::SeqCst) {
                match VirtualKeyboard::connect() {
                    Ok(mut kb) => {
                        kb.clear_modifiers();
                        let _ = run_typing_steps(&steps, &cancel_flag, KEY_PACE, |step| match step {
                            TypeStep::Evdev { code, shift } => {
                                kb.tap(code, if shift { MOD_SHIFT } else { 0 });
                                Ok(())
                            }
                            TypeStep::Unicode(ch) => {
                                let mut buf = [0_u8; 4];
                                kb.type_unicode_str(ch.encode_utf8(&mut buf))
                            }
                        });
                    }
                    Err(err) => {
                        send_notification("Could Not Type Clipboard", &err);
                    }
                }
            }
            watch_done.store(true, Ordering::SeqCst);
            active_flag.store(false, Ordering::SeqCst);
        });

        Ok(serde_json::json!({"typed": true, "steps": total}))
    }
}

fn compositor_is_locked() -> bool {
    let Some(comp) = NeoDeskComp::from_env() else {
        return false;
    };
    matches!(comp.send(&Request::LockState), Ok(Reply::LockState { locked: true, .. }))
}

fn active_window_address() -> Option<String> {
    NeoDeskComp::from_env()?.active_window().ok().flatten().map(|w| w.address)
}

fn spawn_abort_watcher(cancel: Arc<AtomicBool>, done: Arc<AtomicBool>, start_window: Option<String>) {
    let Some(comp) = NeoDeskComp::from_env() else {
        return;
    };
    let events_path = comp.events_socket_path();
    let Ok(stream) = UnixStream::connect(&events_path) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(EVENT_READ_TIMEOUT));
    thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while !done.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Ok(event) = serde_json::from_str::<CompEvent>(line.trim())
                        && should_abort_on_event(&event, start_window.as_deref())
                    {
                        cancel.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                Err(err) if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
        }
    });
}

fn send_notification(summary: &str, body: &str) {
    // Dispatch off the GTK main thread: `neodesk-shell` itself owns `org.freedesktop.Notifications`,
    // so a synchronous D-Bus call on the main thread would self-deadlock until timeout.
    let summary = summary.to_owned();
    let body = body.to_owned();
    let _ = thread::Builder::new().name("clipboard-notify".to_owned()).spawn(move || {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return;
        };
        let hints = glib::VariantDict::new(None);
        let actions: Vec<String> = Vec::new();
        let params = glib::Variant::tuple_from_iter([
            glib::Variant::from("NeoDesk Clipboard"),
            glib::Variant::from(0_u32),
            glib::Variant::from("edit-paste-symbolic"),
            glib::Variant::from(summary.as_str()),
            glib::Variant::from(body.as_str()),
            glib::Variant::from(actions),
            hints.end(),
            glib::Variant::from(4000_i32),
        ]);
        let _ = bus.call_sync(
            Some(NOTIFY_BUS),
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "Notify",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            1500,
            gio::Cancellable::NONE,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_handles_ascii_symbols_crlf_lf_tab_and_unicode() {
        let steps = tokenize_for_typing("Hi!\r\nCafé €\t2\n");
        assert_eq!(
            steps,
            vec![
                TypeStep::Evdev { code: 35, shift: true },  // H
                TypeStep::Evdev { code: 23, shift: false }, // i
                TypeStep::Evdev { code: 2, shift: true },   // !
                TypeStep::Evdev { code: KEY_ENTER, shift: false },
                TypeStep::Evdev { code: 46, shift: true },  // C
                TypeStep::Evdev { code: 30, shift: false }, // a
                TypeStep::Evdev { code: 33, shift: false }, // f
                TypeStep::Unicode('é'),
                TypeStep::Evdev { code: KEY_SPACE, shift: false },
                TypeStep::Unicode('€'),
                TypeStep::Evdev { code: KEY_TAB, shift: false },
                TypeStep::Evdev { code: 3, shift: false }, // 2
                TypeStep::Evdev { code: KEY_ENTER, shift: false },
            ]
        );
    }

    #[test]
    fn classify_mime_types_handles_empty_image_and_utf8_text() {
        assert_eq!(classify_mime_types(&[]), Err(ClipboardSnapshot::Empty));
        assert_eq!(
            classify_mime_types(&["image/png".to_owned(), "image/jpeg".to_owned()]),
            Err(ClipboardSnapshot::NonText("image/png".to_owned()))
        );
        assert_eq!(
            classify_mime_types(&["STRING".to_owned(), "text/plain;charset=utf-8".to_owned()]),
            Ok("text/plain;charset=utf-8".to_owned())
        );
    }

    #[test]
    fn should_abort_on_escape_lock_or_focus_change() {
        assert!(should_abort_on_event(&CompEvent::EscapePressed, Some("0x1")));
        assert!(should_abort_on_event(&CompEvent::LockChanged { locked: true }, Some("0x1")));
        assert!(!should_abort_on_event(&CompEvent::LockChanged { locked: false }, Some("0x1")));
        assert!(should_abort_on_event(
            &CompEvent::ActiveWindowChanged { address: Some("0x2".to_owned()), wm_class: None, title: None, pid: None },
            Some("0x1"),
        ));
        assert!(!should_abort_on_event(
            &CompEvent::ActiveWindowChanged { address: Some("0x1".to_owned()), wm_class: None, title: None, pid: None },
            Some("0x1"),
        ));
    }

    #[test]
    fn run_typing_steps_stops_immediately_when_cancelled() {
        let steps = tokenize_for_typing("abcdef");
        let cancel = AtomicBool::new(false);
        let mut emitted = Vec::new();
        let count = run_typing_steps(&steps, &cancel, Duration::ZERO, |step| {
            emitted.push(step);
            if emitted.len() == 2 {
                cancel.store(true, Ordering::SeqCst);
            }
            Ok(())
        });
        assert_eq!(count, 2);
        assert_eq!(emitted.len(), 2);
    }
}
