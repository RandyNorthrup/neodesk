//! Where the bar's items get their state, and how they hear about changes: no polling where there is a signal
//! (`neodesk.bar.sources`).
//!
//! Each source reads the current state and calls back whenever it may have changed. Reading never blocks for long:
//! Hyprland answers on its socket in about a millisecond and the battery is a few small kernel files.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use serde_json::Value;

use crate::log;

/// Scratchpads such as the GBA overlay; Waybar's show-special defaults to false.
pub const SPECIAL_PREFIX: &str = "special:";
/// The events after which the workspaces are read again.
pub const WORKSPACE_EVENTS: [&str; 4] = ["workspace", "monitor", "focusedmon", "activespecial"];
const MS_PER_S: i64 = 1000;
const SECONDS_PER_MINUTE: i64 = 60;
const READ_CHUNK: usize = 65536;

/// Something that changed: what a source calls.
pub type Changed = Rc<dyn Fn()>;

/// Who hears about a source's changes (the bar, and an open flyout), in the order they started listening.
#[derive(Default)]
pub struct Listeners {
    listeners: RefCell<Vec<(u64, Changed)>>,
    next: Cell<u64>,
}

impl Listeners {
    /// Start telling `listener`; the returned key stops it.
    pub fn add(&self, listener: Changed) -> u64 {
        let key = self.next.get();
        self.next.set(key + 1);
        self.listeners.borrow_mut().push((key, listener));
        key
    }

    /// Stop telling the listener `key`.
    pub fn remove(&self, key: u64) {
        self.listeners.borrow_mut().retain(|(k, _)| *k != key);
    }

    /// Whether the listener `key` is still told.
    #[must_use]
    pub fn contains(&self, key: u64) -> bool {
        self.listeners.borrow().iter().any(|(k, _)| *k == key)
    }

    /// Tell every listener (a listener may add or remove listeners while it is told).
    pub fn notify(&self) {
        let listeners: Vec<Changed> = self.listeners.borrow().iter().map(|(_, l)| Rc::clone(l)).collect();
        for listener in listeners {
            listener();
        }
    }
}

/// Calls `changed` once, from the main loop, however many times `poke` was called before it ran.
#[derive(Clone)]
pub struct Coalesce {
    changed: Changed,
    pending: Rc<Cell<bool>>,
}

impl Coalesce {
    /// Wrap `changed`.
    #[must_use]
    pub fn new(changed: Changed) -> Self {
        Self { changed, pending: Rc::new(Cell::new(false)) }
    }

    /// Ask for one call to `changed` soon.
    pub fn poke(&self) {
        if self.pending.replace(true) {
            return;
        }
        let this = self.clone();
        glib::idle_add_local_once(move || {
            this.pending.set(false);
            (this.changed)();
        });
    }
}

// Hyprland ----------------------------------------------------------------------------------------------------------

/// A workspace with a button (special workspaces, such as scratchpads, have none: Waybar hid them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// Its number.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Its monitor's connector.
    pub monitor: String,
}

/// Every numbered workspace and which one each monitor shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Workspaces {
    /// The workspaces.
    pub all: Vec<Workspace>,
    /// Each monitor's active workspace.
    pub active: HashMap<String, i64>,
}

impl Workspaces {
    /// The workspaces of `monitor`, in number order (Waybar's `all-outputs: false`).
    #[must_use]
    pub fn on(&self, monitor: &str) -> Vec<Workspace> {
        let mut found: Vec<Workspace> = self.all.iter().filter(|w| w.monitor == monitor).cloned().collect();
        found.sort_by_key(|w| w.id);
        found
    }
}

/// The running Hyprland's socket folder, or None outside Hyprland.
#[must_use]
pub fn hyprland_dir(runtime: Option<&str>, signature: Option<&str>) -> Option<PathBuf> {
    match (runtime, signature) {
        (Some(runtime), Some(signature)) if !runtime.is_empty() && !signature.is_empty() => {
            Some(Path::new(runtime).join("hypr").join(signature))
        }
        _ => None,
    }
}

/// Python's `str()` of a JSON value as `json.loads` gives it (a string as it is, anything else as Python writes it).
#[must_use]
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

/// Python's `int()` of a JSON number.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn py_int(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|f| f.trunc() as i64)).or_else(|| value.as_str()?.trim().parse().ok())
}

/// Hyprland could not be asked (`io`: its socket failed), or its answer could not be read.
#[derive(Debug)]
pub struct HyprlandError {
    /// What went wrong.
    pub message: String,
    /// The socket failed (the Python bar then showed no workspaces; an unreadable answer left them as they were).
    pub io: bool,
}

impl std::fmt::Display for HyprlandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<std::io::Error> for HyprlandError {
    fn from(err: std::io::Error) -> Self {
        Self { message: err.to_string(), io: true }
    }
}

impl From<serde_json::Error> for HyprlandError {
    fn from(err: serde_json::Error) -> Self {
        Self { message: err.to_string(), io: false }
    }
}

/// The numbered workspaces and each monitor's active one, from Hyprland's `j/workspaces` and `j/monitors`.
///
/// # Errors
/// An answer is not JSON or lacks a monitor's name or active workspace.
pub fn parse_workspaces(listed: &str, monitors: &str) -> Result<Workspaces, HyprlandError> {
    let listed: Value = serde_json::from_str(listed)?;
    let monitors: Value = serde_json::from_str(monitors)?;
    let missing = |what: &str| HyprlandError { message: format!("Hyprland's answer has no {what}"), io: false };
    let mut all = Vec::new();
    for workspace in listed.as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(id) = workspace.get("id") else { continue };
        let name = workspace.get("name").map(py_str).unwrap_or_default();
        if name.starts_with(SPECIAL_PREFIX) {
            continue;
        }
        let id = py_int(id).ok_or_else(|| missing("workspace number"))?;
        let name = workspace.get("name").map(py_str).ok_or_else(|| missing("workspace name"))?;
        let monitor = workspace.get("monitor").map(py_str).ok_or_else(|| missing("workspace monitor"))?;
        all.push(Workspace { id, name, monitor });
    }
    let mut active = HashMap::new();
    for monitor in monitors.as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = monitor.get("name").map(py_str).ok_or_else(|| missing("monitor name"))?;
        let id = monitor
            .get("activeWorkspace")
            .and_then(|w| w.get("id"))
            .and_then(py_int)
            .ok_or_else(|| missing("active workspace"))?;
        active.insert(name, id);
    }
    Ok(Workspaces { all, active })
}

type Listener = Rc<dyn Fn(&str, &str)>;

struct HyprlandInner {
    folder: PathBuf,
    events: RefCell<Option<gio::SocketConnection>>,
    listeners: RefCell<Vec<Listener>>,
}

/// Hyprland's request socket (answers in about a millisecond) and its event socket.
#[derive(Clone)]
pub struct Hyprland(Rc<HyprlandInner>);

impl Hyprland {
    /// Talk to the Hyprland whose sockets are in `folder`.
    #[must_use]
    pub fn new(folder: PathBuf) -> Self {
        Self(Rc::new(HyprlandInner { folder, events: RefCell::new(None), listeners: RefCell::new(Vec::new()) }))
    }

    /// Send one request (as `hyprctl` would) and return the answer.
    ///
    /// # Errors
    /// The socket cannot be reached or read.
    pub fn request(&self, command: &str) -> std::io::Result<String> {
        let mut conn = UnixStream::connect(self.0.folder.join(".socket.sock"))?;
        conn.write_all(command.as_bytes())?;
        let mut answer = Vec::new();
        let mut chunk = vec![0; READ_CHUNK];
        loop {
            let read = conn.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            answer.extend_from_slice(&chunk[..read]);
        }
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }

    /// The numbered workspaces and each monitor's active one.
    ///
    /// # Errors
    /// Hyprland cannot be asked, or its answer cannot be read.
    pub fn workspaces(&self) -> Result<Workspaces, HyprlandError> {
        parse_workspaces(&self.request("j/workspaces")?, &self.request("j/monitors")?)
    }

    /// Show `workspace` (what clicking a Waybar workspace button did).
    pub fn switch_to(&self, workspace: i64) {
        if let Err(err) = self.request(&format!("dispatch hl.dsp.focus({{ workspace = {workspace} }})")) {
            log::warn(&format!("could not switch to workspace {workspace}: {err}"));
        }
    }

    /// Call `handler(event, data)` for every Hyprland event (one event connection, shared).
    pub fn listen(&self, handler: Listener) {
        self.0.listeners.borrow_mut().push(handler);
        if self.0.events.borrow().is_some() {
            return;
        }
        let client = gio::SocketClient::new();
        let address = gio::UnixSocketAddress::new(&self.0.folder.join(".socket2.sock"));
        let connection = match SocketClientExt::connect(&client, &address, gio::Cancellable::NONE) {
            Ok(connection) => connection,
            Err(err) => {
                log::warn(&format!(
                    "cannot follow Hyprland's events ({}); the bar will not see workspace changes",
                    err.message()
                ));
                return;
            }
        };
        let lines = gio::DataInputStream::new(&connection.input_stream());
        self.0.events.replace(Some(connection));
        read_events(Rc::downgrade(&self.0), &lines);
    }

    /// Call `changed` (coalesced) after any event whose name contains one of `events`.
    pub fn watch(&self, changed: Changed, events: &'static [&'static str]) {
        let coalesce = Coalesce::new(changed);
        self.listen(Rc::new(move |event, _data| {
            if events.iter().any(|e| event.contains(e)) {
                coalesce.poke();
            }
        }));
    }
}

fn read_events(hyprland: std::rc::Weak<HyprlandInner>, lines: &gio::DataInputStream) {
    let stream = lines.clone();
    lines.read_line_utf8_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
        let Ok(Some(line)) = result else { return }; // an error, or Hyprland went away
        let Some(inner) = hyprland.upgrade() else { return };
        let (event, data) = line.split_once(">>").unwrap_or((line.as_str(), ""));
        let listeners: Vec<Listener> = inner.listeners.borrow().clone();
        for listener in listeners {
            listener(event, data);
        }
        read_events(hyprland, &stream);
    });
}

// Clock -------------------------------------------------------------------------------------------------------------

/// How long until the next minute starts, from a moment's seconds and microseconds (at least 1 ms).
#[must_use]
pub fn until_next_minute(second: i64, microsecond: i64) -> Duration {
    let ms = (SECONDS_PER_MINUTE - second) * MS_PER_S - microsecond.div_euclid(MS_PER_S);
    Duration::from_millis(u64::try_from(ms.max(1)).unwrap_or(1))
}

/// Call `changed` at the start of every minute (re-aligned each time, so it never drifts).
pub fn watch_minutes(changed: Changed) {
    let Ok(now) = glib::DateTime::now_local() else { return };
    let wait = until_next_minute(i64::from(now.second()), i64::from(now.microsecond()));
    glib::timeout_add_local_once(wait, move || {
        changed();
        watch_minutes(changed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_skip_special_ones_and_sort_by_number() {
        let listed = r#"[{"id": 2, "name": "2", "monitor": "eDP-1"}, {"id": -98, "name": "special:gba", "monitor": "eDP-1"},
            {"id": 1, "name": "1", "monitor": "eDP-1"}, {"id": 3, "name": "3", "monitor": "HDMI-A-1"}]"#;
        let monitors = r#"[{"name": "eDP-1", "activeWorkspace": {"id": 2}}]"#;
        let found = parse_workspaces(listed, monitors).unwrap();
        let on: Vec<i64> = found.on("eDP-1").iter().map(|w| w.id).collect();
        assert_eq!(on, [1, 2]);
        assert_eq!(found.active.get("eDP-1"), Some(&2));
        assert!(parse_workspaces("nope", "[]").is_err());
    }

    #[test]
    fn the_clock_wakes_at_the_start_of_the_minute() {
        assert_eq!(until_next_minute(59, 999_999), Duration::from_millis(1));
        assert_eq!(until_next_minute(0, 0), Duration::from_secs(60));
        assert_eq!(until_next_minute(30, 500_000), Duration::from_millis(29_500));
        assert_eq!(hyprland_dir(Some("/run/user/1"), Some("abc")), Some(PathBuf::from("/run/user/1/hypr/abc")));
        assert_eq!(hyprland_dir(Some("/run/user/1"), None), None);
    }
}
