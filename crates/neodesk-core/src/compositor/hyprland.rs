// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Hyprland backend: queries through `hyprctl -j`, changes through `hyprctl eval` (Lua config).
//!
//! The JSON is read with Python's conversions (`int()`, `float()`, `str()`, `bool()`), so the native backend accepts
//! and rejects exactly what the Python one did.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use super::{Backend, CompositorError, MINIMISED_WORKSPACE, Mode, Monitor, Window};
use crate::process::{self, RunError};
use crate::{pyrepr, pyvalue};

/// The program NeoDesk talks to Hyprland through.
pub const HYPRCTL: &str = "hyprctl";
/// Set in a Hyprland session; without it hyprctl has nothing to talk to.
pub const INSTANCE_VARIABLE: &str = "HYPRLAND_INSTANCE_SIGNATURE";
/// How long hyprctl may take.
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// Hyprland's Lua dispatcher for quitting.
pub const EXIT_DISPATCHER: &str = "hl.dsp.exit()";
const UNMANAGED_WORKSPACE: f64 = -1.0; // a window Hyprland has not put on a workspace (yet)
const UNKNOWN_FOCUS_HISTORY: i64 = 99; // a window without focusHistoryID goes after every focused one
const MONITOR_DATA: &str = "unexpected monitor data from Hyprland";
const WINDOW_DATA: &str = "unexpected window data from Hyprland";
const REFRESH_DIGITS: usize = 3;

/// Something that runs `hyprctl` with arguments and returns its output (tests pass recorded output).
pub type Hyprctl = Box<dyn Fn(&[String]) -> Result<String, CompositorError> + Send + Sync>;

/// Run `hyprctl args` and return its output; fails at once outside a Hyprland session.
///
/// # Errors
/// Not under Hyprland, hyprctl missing or slow, or a non-zero exit (with what it said).
pub fn run_hyprctl(args: &[String]) -> Result<String, CompositorError> {
    run_hyprctl_with(HYPRCTL, std::env::var_os(INSTANCE_VARIABLE).as_deref(), args)
}

/// Map `hyprctl` CLI arguments onto Hyprland's direct `.socket.sock` wire command.
fn socket_command(args: &[String]) -> Option<String> {
    let first = args.first()?.as_str();
    if first == "-j" {
        let rest = args.get(1..)?;
        if rest.is_empty() {
            return None;
        }
        return Some(format!("j/{}", rest.join(" ")));
    }
    if matches!(first, "dispatch" | "eval" | "reload" | "keyword") {
        return Some(args.join(" "));
    }
    None
}

/// Path to Hyprland's request socket for `instance` under `$XDG_RUNTIME_DIR`.
fn socket_path(instance: &OsStr) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    let mut path = PathBuf::from(runtime);
    path.push("hypr");
    path.push(instance);
    path.push(".socket.sock");
    Some(path)
}

/// Send one request directly to Hyprland's Unix socket (sub-millisecond, zero subprocess fork).
fn request_socket_at(path: &Path, command: &str, timeout: Duration) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(command.as_bytes())?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// Whether `hyprctl` on `PATH` is the real system binary (not a test stub in a temporary folder).
fn path_uses_system_hyprctl() -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return true;
    };
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(HYPRCTL);
        if candidate.is_file() {
            return candidate.starts_with("/usr/") || candidate.starts_with("/bin/");
        }
    }
    true
}

/// [`run_hyprctl`] with the program and the session's instance signature given.
///
/// # Errors
/// As [`run_hyprctl`].
pub fn run_hyprctl_with(program: &str, instance: Option<&OsStr>, args: &[String]) -> Result<String, CompositorError> {
    let Some(sig) = instance.filter(|s| !s.is_empty()) else {
        return Err(CompositorError(format!("not running under Hyprland ({INSTANCE_VARIABLE} is not set)")));
    };
    // Talk directly to Hyprland's `.socket.sock` when available (~0.25 ms vs ~7–100 ms subprocess fork).
    // Falls back to spawning `hyprctl` if the socket is absent or a test spy binary is first on `PATH`.
    if program == HYPRCTL
        && path_uses_system_hyprctl()
        && let Some(wire) = socket_command(args)
        && let Some(path) = socket_path(sig)
        && path.exists()
        && let Ok(reply) = request_socket_at(&path, &wire, TIMEOUT)
    {
        return Ok(reply);
    }
    let command: Vec<String> = std::iter::once(program.to_owned()).chain(args.iter().cloned()).collect();
    let output = process::run(&command, TIMEOUT).map_err(|err: RunError| {
        CompositorError(format!("hyprctl failed: {}", err.python_message(&command, TIMEOUT)))
    })?;
    if output.code != 0 {
        let stderr = pyrepr::strip(&output.stderr);
        let said = if stderr.is_empty() { pyrepr::strip(&output.stdout) } else { stderr };
        return Err(CompositorError(format!("hyprctl {} failed: {said}", args.join(" "))));
    }
    Ok(output.stdout)
}

/// `"2560x1600@60.00Hz"` → Mode.
///
/// # Errors
/// Any other shape.
pub fn parse_mode(text: &str) -> Result<Mode, CompositorError> {
    let bad = || CompositorError(format!("unexpected mode {}", pyrepr::string(text)));
    let parts: Vec<&str> = text.strip_suffix("Hz").unwrap_or(text).split('@').collect();
    let [size, rate] = parts[..] else { return Err(bad()) };
    let sides: Vec<&str> = size.split('x').collect();
    let [width, height] = sides[..] else { return Err(bad()) };
    let int = |s: &str| pyvalue::to_int(&Value::String(s.to_owned())).map_err(|_| bad());
    Ok(Mode {
        width: int(width)?,
        height: int(height)?,
        refresh_hz: pyvalue::to_float(&Value::String(rate.to_owned())).map_err(|_| bad())?,
    })
}

/// What parsing found wrong: Python's own exception (a `KeyError` prints as the quoted key), or the mode error.
enum Problem {
    Data(String),
    Mode(CompositorError),
}

fn key<'v>(item: &'v Map<String, Value>, name: &str) -> Result<&'v Value, Problem> {
    item.get(name).ok_or_else(|| Problem::Data(pyrepr::string(name)))
}

fn data<T>(result: Result<T, String>) -> Result<T, Problem> {
    result.map_err(Problem::Data)
}

/// The items of the decoded top level as Python's `for item in raw` sees them: a list's items, a string's
/// characters, an object's keys.
fn items(raw: &Value) -> Result<Vec<Value>, Problem> {
    match raw {
        Value::Array(items) => Ok(items.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(map) => Ok(map.keys().map(|k| Value::String(k.clone())).collect()),
        other => Err(Problem::Data(format!("'{}' object is not iterable", pyvalue::type_name(other)))),
    }
}

fn object(item: &Value) -> Result<&Map<String, Value>, Problem> {
    item.as_object()
        .ok_or_else(|| Problem::Data(format!("'{}' object has no attribute 'get'", pyvalue::type_name(item))))
}

fn modes(value: Option<&Value>) -> Result<Vec<Mode>, Problem> {
    let texts = match value {
        None => Vec::new(),
        Some(value) => items(value)?,
    };
    texts
        .iter()
        .map(|text| match text {
            Value::String(s) => parse_mode(s).map_err(Problem::Mode),
            other => {
                Err(Problem::Data(format!("'{}' object has no attribute 'removesuffix'", pyvalue::type_name(other))))
            }
        })
        .collect()
}

fn monitor(item: &Value) -> Result<Monitor, Problem> {
    let item = object(item)?;
    let mirror = item.get("mirrorOf").cloned().unwrap_or_else(|| Value::String("none".to_owned()));
    let name = pyvalue::to_str(key(item, "name")?);
    let description = item.get("description").map_or_else(String::new, pyvalue::to_str);
    let width = data(pyvalue::to_int(key(item, "width")?))?;
    let height = data(pyvalue::to_int(key(item, "height")?))?;
    let refresh = pyrepr::round_digits(data(pyvalue::to_float(key(item, "refreshRate")?))?, REFRESH_DIGITS);
    let available_modes = modes(item.get("availableModes"))?;
    let x = data(pyvalue::to_int(key(item, "x")?))?;
    let y = data(pyvalue::to_int(key(item, "y")?))?;
    let scale = data(pyvalue::to_float(key(item, "scale")?))?;
    let transform = data(pyvalue::to_int(key(item, "transform")?))?;
    let focused = pyvalue::truthy(key(item, "focused")?);
    let enabled = !item.get("disabled").is_some_and(pyvalue::truthy);
    let vrr = item.get("vrr").is_some_and(pyvalue::truthy);
    let mirror_of = match &mirror {
        Value::Array(_) | Value::Object(_) => {
            let kind = pyvalue::type_name(&mirror);
            return Err(Problem::Data(format!("cannot use '{kind}' as a set element (unhashable type: '{kind}')")));
        }
        Value::String(s) if s == "none" || s.is_empty() => None,
        other => Some(pyvalue::to_str(other)),
    };
    Ok(Monitor {
        name,
        description,
        mode: Mode { width, height, refresh_hz: refresh },
        available_modes,
        x,
        y,
        scale,
        transform,
        focused,
        enabled,
        vrr,
        mirror_of,
        primary: false,
    })
}

fn decode(text: &str) -> Result<Value, Problem> {
    serde_json::from_str(text).map_err(|err| Problem::Data(err.to_string()))
}

/// Monitors from `hyprctl -j monitors all` output.
///
/// # Errors
/// Anything that is not the list of monitors Hyprland writes.
pub fn parse_monitors(text: &str) -> Result<Vec<Monitor>, CompositorError> {
    let parsed = decode(text).and_then(|raw| items(&raw)?.iter().map(monitor).collect());
    parsed.map_err(|problem| match problem {
        Problem::Data(err) => CompositorError(format!("{MONITOR_DATA}: {err}")),
        Problem::Mode(err) => err,
    })
}

fn window(item: &Value) -> Result<Option<(i64, Window)>, Problem> {
    let item = object(item)?;
    let workspace = item.get("workspace").filter(|w| pyvalue::truthy(w)).cloned().unwrap_or(Value::Object(Map::new()));
    if !item.get("mapped").is_some_and(pyvalue::truthy) {
        return Ok(None);
    }
    let workspace = object(&workspace)?.clone();
    let unmanaged = workspace.get("id").is_some_and(|id| id.as_f64() == Some(UNMANAGED_WORKSPACE));
    if unmanaged {
        return Ok(None);
    }
    let text_or_empty =
        |name: &str| item.get(name).filter(|v| pyvalue::truthy(v)).map_or_else(String::new, pyvalue::to_str);
    let found = Window {
        address: pyvalue::to_str(key(item, "address")?),
        stable_id: text_or_empty("stableId"),
        wm_class: text_or_empty("class"),
        initial_class: text_or_empty("initialClass"),
        title: text_or_empty("title"),
        workspace: workspace.get("name").map_or_else(String::new, pyvalue::to_str),
        blocked: false,
    };
    let history = match item.get("focusHistoryID") {
        Some(value) => data(pyvalue::to_int(value))?,
        None => UNKNOWN_FOCUS_HISTORY,
    };
    Ok(Some((history, found)))
}

/// Mapped windows on a workspace from `hyprctl -j clients` output, most recently focused first.
///
/// # Errors
/// Anything that is not the list of clients Hyprland writes.
pub fn parse_windows(text: &str) -> Result<Vec<Window>, CompositorError> {
    let listed: Result<Vec<Option<(i64, Window)>>, Problem> =
        decode(text).and_then(|raw| items(&raw)?.iter().map(window).collect());
    let mut listed: Vec<(i64, Window)> = listed
        .map_err(|problem| match problem {
            Problem::Data(err) => CompositorError(format!("{WINDOW_DATA}: {err}")),
            Problem::Mode(err) => err,
        })?
        .into_iter()
        .flatten()
        .collect();
    listed.sort_by_key(|(history, _)| *history); // stable, as Python's sorted
    Ok(listed.into_iter().map(|(_, w)| w).collect())
}

fn is_address(text: &str) -> bool {
    text.strip_prefix("0x").is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Talks to the running Hyprland through hyprctl.
pub struct Hyprland {
    hyprctl: Hyprctl,
}

impl Default for Hyprland {
    fn default() -> Self {
        Self::new(Box::new(run_hyprctl))
    }
}

impl Hyprland {
    /// Use `hyprctl` to reach Hyprland (tests pass a fake).
    #[must_use]
    pub fn new(hyprctl: Hyprctl) -> Self {
        Self { hyprctl }
    }

    fn call(&self, args: &[&str]) -> Result<String, CompositorError> {
        (self.hyprctl)(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    /// Run a command whose only good answers are nothing and "ok".
    fn expect_ok(&self, args: &[&str], refused: &str) -> Result<(), CompositorError> {
        let out = self.call(args)?;
        let out = pyrepr::strip(&out);
        if !out.is_empty() && out.to_lowercase() != "ok" {
            return Err(CompositorError(format!("{refused}: {out}")));
        }
        Ok(())
    }

    /// Run Lua in Hyprland's config environment (applies a setting now, without a reload).
    ///
    /// # Errors
    /// Hyprland rejected it.
    pub fn eval_lua(&self, code: &str) -> Result<(), CompositorError> {
        self.expect_ok(&["eval", code], "Hyprland rejected the change")
    }

    /// Re-read Hyprland's configuration (key bindings and gestures take effect).
    ///
    /// # Errors
    /// Hyprland did not reload.
    pub fn reload(&self) -> Result<(), CompositorError> {
        self.expect_ok(&["reload"], "Hyprland did not reload")
    }

    /// A configuration value as the running Hyprland has it (`input:kb_layout`); None when unknown.
    #[must_use]
    pub fn option(&self, name: &str) -> Option<Value> {
        let answer: Value = serde_json::from_str(&self.call(&["-j", "getoption", name]).ok()?).ok()?;
        let answer = answer.as_object()?;
        ["str", "int", "float", "bool"].iter().find_map(|key| answer.get(*key)).map(|value| match value {
            Value::String(s) => Value::String(s.trim_matches('"').to_owned()),
            other => other.clone(),
        })
    }
}

/// A Lua string literal for `text` (Hyprland's dispatchers are Lua).
fn lua_string(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '\n' => quoted.push_str("\\n"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// How Hyprland's dispatchers name a workspace as `-j` reports it: a numbered workspace by its number, a special
/// one by its `special:` name, a named one as `name:…`.
fn workspace_selector(workspace: &Map<String, Value>) -> Option<String> {
    let name = workspace.get("name").and_then(Value::as_str)?;
    if name.starts_with("special:") {
        return Some(name.to_owned());
    }
    match workspace.get("id").and_then(Value::as_i64) {
        Some(id) if id > 0 && name == id.to_string() => Some(id.to_string()),
        _ => Some(format!("name:{name}")),
    }
}

const WORKSPACE_DATA: &str = "unexpected workspace data from Hyprland";

impl Hyprland {
    /// The client at `address` as `-j clients` lists it (None when no such window is open).
    fn client(&self, address: &str) -> Result<Option<Map<String, Value>>, CompositorError> {
        let listed: Value = serde_json::from_str(&self.call(&["-j", "clients"])?)
            .map_err(|err| CompositorError(format!("{WINDOW_DATA}: {err}")))?;
        let Value::Array(clients) = listed else {
            return Err(CompositorError(format!("{WINDOW_DATA}: not a list of clients")));
        };
        Ok(clients
            .into_iter()
            .filter_map(|client| match client {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .find(|client| client.get("address").and_then(Value::as_str) == Some(address)))
    }

    fn checked(address: &str) -> Result<(), CompositorError> {
        if is_address(address) {
            Ok(())
        } else {
            Err(CompositorError(format!("not a Hyprland window address: {}", pyrepr::string(address))))
        }
    }

    fn move_window(&self, address: &str, selector: &str) -> Result<(), CompositorError> {
        let dispatch = format!(
            "hl.dsp.window.move({{ workspace = {}, follow = false, window = \"address:{address}\" }})",
            lua_string(selector)
        );
        self.expect_ok(&["dispatch", &dispatch], "Hyprland did not move the window")
    }

    fn query(&self, what: &str) -> Result<Value, CompositorError> {
        serde_json::from_str(&self.call(&["-j", what])?)
            .map_err(|err| CompositorError(format!("{WORKSPACE_DATA}: {err}")))
    }

    /// Minimise the window at `address`: it moves to the hidden [`MINIMISED_WORKSPACE`] without the view following
    /// it, and stops drawing. A window already minimised stays as it is.
    ///
    /// # Errors
    /// Not a window address, no such window, or Hyprland refused.
    pub fn minimise(&self, address: &str) -> Result<(), CompositorError> {
        Self::checked(address)?;
        let client = self.client(address)?.ok_or_else(|| CompositorError(format!("no window {address} is open")))?;
        let Some(workspace) = client.get("workspace").and_then(Value::as_object).and_then(workspace_selector) else {
            return Err(CompositorError(format!("{WINDOW_DATA}: window {address} has no workspace")));
        };
        if workspace == MINIMISED_WORKSPACE {
            return Ok(());
        }
        self.move_window(address, MINIMISED_WORKSPACE)
    }

    /// Bring the window at `address` to the user and give it the keyboard: a minimised one comes back onto the
    /// active workspace (the one shown on the focused output, wherever it was minimised from; owner, 2026-11-29);
    /// one that is not minimised stays where it is.
    ///
    /// # Errors
    /// Not a window address, no such window, or Hyprland refused.
    pub fn restore(&self, address: &str) -> Result<(), CompositorError> {
        Self::checked(address)?;
        let client = self.client(address)?.ok_or_else(|| CompositorError(format!("no window {address} is open")))?;
        let workspace = client.get("workspace").and_then(Value::as_object).and_then(workspace_selector);
        if workspace.as_deref() == Some(MINIMISED_WORKSPACE) {
            let active = self.query("activeworkspace")?;
            let target = active
                .as_object()
                .and_then(workspace_selector)
                .ok_or_else(|| CompositorError(WORKSPACE_DATA.to_owned()))?;
            self.move_window(address, &target)?;
        }
        let focus = format!("hl.dsp.focus({{ window = \"address:{address}\" }})");
        self.expect_ok(&["dispatch", &focus], "Hyprland did not focus the window")
    }

    /// The currently active window's address and floating state (None when no window is active).
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn active_window_state(&self) -> Result<Option<(String, bool)>, CompositorError> {
        let value = self.query("activewindow")?;
        let Some(obj) = value.as_object() else { return Ok(None) };
        let Some(address) = obj.get("address").and_then(Value::as_str).filter(|a| is_address(a)) else {
            return Ok(None);
        };
        let floating = obj.get("floating").and_then(Value::as_bool).unwrap_or(false);
        Ok(Some((address.to_owned(), floating)))
    }

    /// Snap window `address` to exact logical pixel rectangle `(x, y, width, height)`, floating it first if tiled.
    ///
    /// # Errors
    /// Invalid window address, non-positive size, or Hyprland refused a dispatcher call.
    pub fn snap_window(
        &self,
        address: &str,
        already_floating: bool,
        x: i64,
        y: i64,
        width: i64,
        height: i64,
    ) -> Result<(), CompositorError> {
        Self::checked(address)?;
        if width <= 0 || height <= 0 {
            return Err(CompositorError(format!("snap size must be positive ({width}x{height})")));
        }
        if !already_floating {
            let float_cmd = format!("hl.dsp.window.float({{ action = \"toggle\", window = \"address:{address}\" }})");
            self.expect_ok(&["dispatch", &float_cmd], "Hyprland did not float the window")?;
        }
        let resize_cmd = format!(
            "hl.dsp.window.resize({{ x = {width}, y = {height}, relative = false, window = \"address:{address}\" }})"
        );
        self.expect_ok(&["dispatch", &resize_cmd], "Hyprland did not resize the window")?;
        let move_cmd =
            format!("hl.dsp.window.move({{ x = {x}, y = {y}, relative = false, window = \"address:{address}\" }})");
        self.expect_ok(&["dispatch", &move_cmd], "Hyprland did not move the window")
    }
}

/// Default starting position for NeoDesk's On-Screen Keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OskStartPosition {
    /// Tiled full-width across the bottom of the active workspace (default).
    #[default]
    Bottom,
    /// Tiled full-width across the top of the active workspace.
    Top,
    /// Tiled full-height along the left side of the active workspace.
    Left,
    /// Tiled full-height along the right side of the active workspace.
    Right,
    /// Floating window opened straight at its bottom-spanned position.
    Floating,
}

impl OskStartPosition {
    /// Every supported starting position in UI menu order.
    pub const ALL: [Self; 5] = [Self::Bottom, Self::Top, Self::Left, Self::Right, Self::Floating];

    /// Stable lowercase identifier for CLI, IPC, and state persistence.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::Left => "left",
            Self::Right => "right",
            Self::Floating => "floating",
        }
    }

    /// Title-Case display label shown in the On-Screen Keyboard chrome.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bottom => "Bottom",
            Self::Top => "Top",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Floating => "Floating",
        }
    }

    /// Parse a persisted or CLI position name (`bottom`, `top`, `left`, `right`, `floating`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "floating" => Some(Self::Floating),
            _ => None,
        }
    }

    /// Whether this starting position tiles the keyboard into the Hyprland workspace.
    #[must_use]
    pub const fn is_tiled(self) -> bool {
        !matches!(self, Self::Floating)
    }

    /// Hyprland `dwindle` `preselect` direction token (`d`, `u`, `l`, `r`) for tiled positions.
    #[must_use]
    pub const fn preselect_dir(self) -> Option<&'static str> {
        match self {
            Self::Bottom => Some("d"),
            Self::Top => Some("u"),
            Self::Left => Some("l"),
            Self::Right => Some("r"),
            Self::Floating => None,
        }
    }
}

/// Pure calculation of Hyprland `dwindle.default_split_ratio` (in `[0.1, 1.9]`, representing `2 * first_child_fraction`)
/// so a freshly opened tiled On-Screen Keyboard opens straight to `pos` at its target size on the very first frame.
#[must_use]
pub fn compute_tiled_default_split_ratio(
    pos: OskStartPosition,
    mon_w: i64,
    mon_h: i64,
    target_w: i64,
    target_h: i64,
) -> f64 {
    if mon_w <= 0 || mon_h <= 0 || target_w <= 0 || target_h <= 0 {
        return 1.0;
    }
    #[allow(clippy::cast_precision_loss)]
    match pos {
        OskStartPosition::Bottom => {
            // Subtract ~40 px for the top bar so workspace split ratio matches usable tiled height closely.
            let usable_h = (mon_h - 40).max(240) as f64;
            let frac = (target_h as f64 / usable_h).clamp(0.28, 0.48);
            (2.0 * (1.0 - frac)).clamp(0.4, 1.6)
        }
        OskStartPosition::Top => {
            let usable_h = (mon_h - 40).max(240) as f64;
            let frac = (target_h as f64 / usable_h).clamp(0.28, 0.48);
            (2.0 * frac).clamp(0.4, 1.6)
        }
        OskStartPosition::Left => {
            let frac = (target_w as f64 / mon_w as f64).clamp(0.35, 0.50);
            (2.0 * frac).clamp(0.4, 1.6)
        }
        OskStartPosition::Right => {
            let frac = (target_w as f64 / mon_w as f64).clamp(0.35, 0.50);
            (2.0 * (1.0 - frac)).clamp(0.4, 1.6)
        }
        OskStartPosition::Floating => 1.0,
    }
}

/// Whether `geom` is already tiled at the requested `pos` edge of monitor `(mon_x, mon_y, mon_w, mon_h)`.
#[must_use]
pub const fn is_at_tiled_position(
    pos: OskStartPosition,
    geom: &WindowGeometry,
    mon_x: i64,
    mon_y: i64,
    mon_w: i64,
    mon_h: i64,
) -> bool {
    match pos {
        OskStartPosition::Bottom => !geom.floating && geom.width >= (mon_w * 3) / 4 && geom.y >= mon_y + (mon_h / 3),
        OskStartPosition::Top => !geom.floating && geom.width >= (mon_w * 3) / 4 && geom.y < mon_y + (mon_h / 3),
        OskStartPosition::Left => !geom.floating && geom.height >= (mon_h * 2) / 3 && geom.x < mon_x + (mon_w / 3),
        OskStartPosition::Right => !geom.floating && geom.height >= (mon_h * 2) / 3 && geom.x >= mon_x + (mon_w / 3),
        OskStartPosition::Floating => geom.floating,
    }
}

impl Hyprland {
    /// Register or update the Hyprland Lua window rule for NeoDesk's On-Screen Keyboard so it opens straight into
    /// `pos` (`float = false` for tiled edges, or `float = true` with exact `size` and `move` for `Floating`) with
    /// `no_initial_focus = true` and `no_blur = false`.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua rule evaluation.
    pub fn ensure_osk_window_rule_for_position(
        &self,
        title: &str,
        pos: OskStartPosition,
        float_rect: Option<(i64, i64, i64, i64)>,
    ) -> Result<(), CompositorError> {
        let escaped_title = escape_lua_regex(title);
        let (sig, rule_name, rule_fields) = match (pos, float_rect) {
            (OskStartPosition::Floating, Some((x, y, w, h))) if w > 0 && h > 0 => (
                format!("float:{x},{y},{w},{h}"),
                format!("neodesk-keyboard-float-{x}-{y}-{w}-{h}"),
                format!(
                    "float = true, no_blur = false, no_initial_focus = true, size = \"{w} {h}\", move = \"{x} {y}\""
                ),
            ),
            (OskStartPosition::Floating, _) => (
                "float".to_owned(),
                "neodesk-keyboard-float".to_owned(),
                "float = true, no_blur = false, no_initial_focus = true".to_owned(),
            ),
            _ => (
                "tiled".to_owned(),
                "neodesk-keyboard-tiled".to_owned(),
                "float = false, no_blur = false, no_initial_focus = true".to_owned(),
            ),
        };
        let code = format!(
            "if _G.__neodesk_osk_rule then _G.__neodesk_osk_rule:set_enabled(false) end \
             if _G.__neodesk_osk_rule_tiled then _G.__neodesk_osk_rule_tiled:set_enabled(false) end \
             if _G.__neodesk_osk_rule_sig ~= \"{sig}\" then \
                 _G.__neodesk_osk_rules = _G.__neodesk_osk_rules or {{}} \
                 for k, r in pairs(_G.__neodesk_osk_rules) do \
                     if k ~= \"{sig}\" then r:set_enabled(false) end \
                 end \
                 local cur = _G.__neodesk_osk_rules[\"{sig}\"] \
                 if cur then \
                     cur:set_enabled(true) \
                 else \
                     _G.__neodesk_osk_rules[\"{sig}\"] = hl.window_rule({{ \
                         name = \"{rule_name}\", \
                         match = {{ title = \"^{escaped_title}$\" }}, \
                         {rule_fields} \
                     }}) \
                 end \
                 _G.__neodesk_osk_rule_sig = \"{sig}\" \
             end"
        );
        self.call(&["eval", &code]).map(|_| ())
    }

    /// Register the idempotent Hyprland Lua window rule for NeoDesk's On-Screen Keyboard in tiled mode.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua rule evaluation.
    pub fn ensure_osk_window_rule(&self, title: &str) -> Result<(), CompositorError> {
        self.ensure_osk_window_rule_for_position(title, OskStartPosition::Bottom, None)
    }

    /// Ensure a Hyprland floating, centered frosted-glass preview window rule is registered for `class_name` (such as
    /// `"org.neodesk.ImageViewer"`) at logical size `(width, height)`.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua call.
    pub fn ensure_centered_preview_rule(
        &self,
        class_name: &str,
        width: i64,
        height: i64,
    ) -> Result<(), CompositorError> {
        let escaped = escape_lua_regex(class_name);
        let w = width.clamp(320, 3840);
        let h = height.clamp(240, 2160);
        let sig = format!("{class_name}:{w}x{h}");
        let rule_name = format!("neodesk-preview-{w}x{h}");
        let code = format!(
            "if _G.__neodesk_preview_rule_sig ~= \"{sig}\" then \
                 if _G.__neodesk_preview_rule then _G.__neodesk_preview_rule:set_enabled(false) end \
                 _G.__neodesk_preview_rule = hl.window_rule({{ \
                     name = \"{rule_name}\", \
                     match = {{ class = \"^{escaped}$\" }}, \
                     float = true, \
                     center = true, \
                     no_blur = false, \
                     size = \"{w} {h}\", \
                 }}) \
                 _G.__neodesk_preview_rule_sig = \"{sig}\" \
             end"
        );
        self.call(&["eval", &code]).map(|_| ())
    }

    /// Prepare Hyprland's `dwindle` layout BEFORE presenting the On-Screen Keyboard so it opens straight to `pos` at
    /// `default_split_ratio` on the very first frame (never flashing on the right side first).
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua or layout dispatcher call.
    pub fn prepare_osk_open(&self, pos: OskStartPosition, default_split_ratio: f64) -> Result<(), CompositorError> {
        let Some(dir) = pos.preselect_dir() else {
            return Ok(());
        };
        let ratio = default_split_ratio.clamp(0.4, 1.6);
        let setup_lua = format!(
            "if _G.__neodesk_osk_prev_preserve_split == nil then \
                 _G.__neodesk_osk_prev_preserve_split = hl.get_config(\"dwindle.preserve_split\") or false \
             end \
             if _G.__neodesk_osk_prev_split_ratio == nil then \
                 _G.__neodesk_osk_prev_split_ratio = hl.get_config(\"dwindle.default_split_ratio\") or 1.0 \
             end \
             hl.config({{ dwindle = {{ preserve_split = true, default_split_ratio = {ratio:.2} }} }})"
        );
        self.call(&["eval", &setup_lua])?;
        let preselect_cmd = format!("hl.dsp.layout(\"preselect {dir}\")");
        self.call(&["dispatch", &preselect_cmd]).map(|_| ())
    }

    /// Ask Hyprland's `dwindle` layout to open the next tiled window below (`d`) the currently focused window.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the layout dispatcher.
    pub fn preselect_split_down(&self) -> Result<(), CompositorError> {
        self.call(&["dispatch", "hl.dsp.layout(\"preselect d\")"]).map(|_| ())
    }

    /// Restore `dwindle.default_split_ratio` as soon as the On-Screen Keyboard has mapped so other windows opened
    /// while the keyboard is open keep the user's normal split ratio.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua evaluation.
    pub fn restore_dwindle_split_ratio(&self) -> Result<(), CompositorError> {
        const LUA: &str = "\
            if _G.__neodesk_osk_prev_split_ratio ~= nil then \
                hl.config({ dwindle = { default_split_ratio = _G.__neodesk_osk_prev_split_ratio } }) \
                _G.__neodesk_osk_prev_split_ratio = nil \
            end";
        self.call(&["eval", LUA]).map(|_| ())
    }

    /// Restore `dwindle.preserve_split` and `dwindle.default_split_ratio` to the values saved before opening the
    /// tiled On-Screen Keyboard.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua evaluation.
    pub fn restore_dwindle_preserve_split(&self) -> Result<(), CompositorError> {
        const LUA: &str = "\
            if _G.__neodesk_osk_prev_split_ratio ~= nil then \
                hl.config({ dwindle = { default_split_ratio = _G.__neodesk_osk_prev_split_ratio } }) \
                _G.__neodesk_osk_prev_split_ratio = nil \
            end \
            if _G.__neodesk_osk_prev_preserve_split ~= nil then \
                hl.config({ dwindle = { preserve_split = _G.__neodesk_osk_prev_preserve_split } }) \
                _G.__neodesk_osk_prev_preserve_split = nil \
            end";
        self.call(&["eval", LUA]).map(|_| ())
    }
}

/// Pure calculation of Hyprland `dwindle` `splitratio` delta to size a freshly bottom-tiled window from
/// `current_h` to `target_h` inside a workspace split of `2 * current_h` (capped cleanly to `[28%, 48%]`).
#[must_use]
pub fn compute_bottom_split_ratio_delta(current_h: i64, target_h: i64, total_h: i64) -> f64 {
    if current_h <= 0 || target_h <= 0 || total_h <= 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let (cur, tgt, tot) = (current_h as f64, target_h as f64, total_h as f64);
    let desired_bottom_frac = (tgt / tot).clamp(0.28, 0.48);
    let current_bottom_frac = (cur / tot).clamp(0.10, 0.90);
    // In Hyprland dwindle, ratio is in [0.1, 1.9] representing 2 * top_fraction (1.0 == 50/50).
    let desired_ratio = 2.0 * (1.0 - desired_bottom_frac);
    let current_ratio = 2.0 * (1.0 - current_bottom_frac);
    (desired_ratio - current_ratio).clamp(-0.6, 0.6)
}

/// Compute the Hyprland `dwindle` `splitratio` delta for any tiled edge (`Bottom`, `Top`, `Left`, `Right`).
#[must_use]
pub fn compute_edge_split_ratio_delta(
    pos: OskStartPosition,
    geom: &WindowGeometry,
    mon_w: i64,
    mon_h: i64,
    target_w: i64,
    target_h: i64,
) -> f64 {
    match pos {
        OskStartPosition::Bottom => compute_bottom_split_ratio_delta(geom.height, target_h, mon_h),
        OskStartPosition::Top => -compute_bottom_split_ratio_delta(geom.height, target_h, mon_h),
        OskStartPosition::Right => {
            if geom.width <= 0 || target_w <= 0 || mon_w <= 0 {
                return 0.0;
            }
            #[allow(clippy::cast_precision_loss)]
            let (cur, tgt, tot) = (geom.width as f64, target_w as f64, mon_w as f64);
            let desired_frac = (tgt / tot).clamp(0.35, 0.50);
            let current_frac = (cur / tot).clamp(0.10, 0.90);
            (2.0 * (1.0 - desired_frac) - 2.0 * (1.0 - current_frac)).clamp(-0.6, 0.6)
        }
        OskStartPosition::Left => {
            if geom.width <= 0 || target_w <= 0 || mon_w <= 0 {
                return 0.0;
            }
            #[allow(clippy::cast_precision_loss)]
            let (cur, tgt, tot) = (geom.width as f64, target_w as f64, mon_w as f64);
            let desired_frac = (tgt / tot).clamp(0.35, 0.50);
            let current_frac = (cur / tot).clamp(0.10, 0.90);
            (2.0 * desired_frac - 2.0 * current_frac).clamp(-0.6, 0.6)
        }
        OskStartPosition::Floating => 0.0,
    }
}

/// Target placement specification for positioning NeoDesk's On-Screen Keyboard on a Hyprland workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OskPlacementSpec {
    /// Target starting edge or floating mode.
    pub position: OskStartPosition,
    /// Active monitor origin X in logical pixels.
    pub mon_x: i64,
    /// Active monitor origin Y in logical pixels.
    pub mon_y: i64,
    /// Active monitor width in logical pixels.
    pub mon_w: i64,
    /// Active monitor height in logical pixels.
    pub mon_h: i64,
    /// Preferred keyboard width in logical pixels (for Left/Right splits).
    pub target_w: i64,
    /// Preferred keyboard height in logical pixels (for Top/Bottom splits).
    pub target_h: i64,
    /// Preferred floating `(x, y, w, h)` logical rectangle (for Floating mode).
    pub float_rect: (i64, i64, i64, i64),
}

/// Logical geometry and state of a mapped Hyprland window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowGeometry {
    /// Hyprland hex window address (`0x…`).
    pub address: String,
    /// Top-left X coordinate in logical pixels.
    pub x: i64,
    /// Top-left Y coordinate in logical pixels.
    pub y: i64,
    /// Width in logical pixels.
    pub width: i64,
    /// Height in logical pixels.
    pub height: i64,
    /// Whether the window is currently floating.
    pub floating: bool,
    /// Numeric workspace id (`0` if unavailable).
    pub workspace_id: i64,
}

impl Hyprland {
    /// Move the floating window at `address` directly to exact logical coordinates `(x, y)`.
    ///
    /// # Errors
    /// Invalid window address or Hyprland refused the move dispatcher.
    pub fn move_window_by_address(&self, address: &str, x: i64, y: i64) -> Result<(), CompositorError> {
        Self::checked(address)?;
        let move_cmd =
            format!("hl.dsp.window.move({{ x = {x}, y = {y}, relative = false, window = \"address:{address}\" }})");
        self.expect_ok(&["dispatch", &move_cmd], "Hyprland did not move the window")
    }

    /// Current pointer coordinates `(x, y)` in global logical pixels from `hyprctl -j cursorpos`.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn cursor_pos(&self) -> Result<(i64, i64), CompositorError> {
        let value = self.query("cursorpos")?;
        let Some(obj) = value.as_object() else {
            return Err(CompositorError("unexpected cursorpos data from Hyprland".to_owned()));
        };
        let x = obj.get("x").and_then(Value::as_i64);
        let y = obj.get("y").and_then(Value::as_i64);
        match (x, y) {
            (Some(x), Some(y)) => Ok((x, y)),
            _ => Err(CompositorError("cursorpos missing integer x/y".to_owned())),
        }
    }

    /// Find the first open Hyprland client matching `title` and return its [`WindowGeometry`].
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn window_geometry_by_title(&self, title: &str) -> Result<Option<WindowGeometry>, CompositorError> {
        let clients = self.query("clients")?;
        let Some(list) = clients.as_array() else { return Ok(None) };
        for client in list {
            let Some(obj) = client.as_object() else { continue };
            if obj.get("title").and_then(Value::as_str) != Some(title) {
                continue;
            }
            if let Some(address) = obj.get("address").and_then(Value::as_str).filter(|a| is_address(a)) {
                let floating = obj.get("floating").and_then(Value::as_bool).unwrap_or(false);
                let at = obj.get("at").and_then(Value::as_array);
                let size = obj.get("size").and_then(Value::as_array);
                let x = at.and_then(|a| a.first()).and_then(Value::as_i64).unwrap_or(0);
                let y = at.and_then(|a| a.get(1)).and_then(Value::as_i64).unwrap_or(0);
                let width = size.and_then(|s| s.first()).and_then(Value::as_i64).unwrap_or(0);
                let height = size.and_then(|s| s.get(1)).and_then(Value::as_i64).unwrap_or(0);
                let workspace_id = obj
                    .get("workspace")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("id"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                return Ok(Some(WindowGeometry {
                    address: address.to_owned(),
                    x,
                    y,
                    width,
                    height,
                    floating,
                    workspace_id,
                }));
            }
        }
        Ok(None)
    }

    /// Find the first open Hyprland client matching `title` and return `(address, floating)`.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn window_state_by_title(&self, title: &str) -> Result<Option<(String, bool)>, CompositorError> {
        Ok(self.window_geometry_by_title(title)?.map(|g| (g.address, g.floating)))
    }

    /// Move and resize the Hyprland window with exact `title` to logical rect `(x, y, width, height)`.
    ///
    /// Returns `Ok(true)` if the window was found and positioned, or `Ok(false)` if not yet mapped.
    ///
    /// # Errors
    /// Invalid size or Hyprland refused the query/dispatch.
    pub fn position_window_by_title(
        &self,
        title: &str,
        x: i64,
        y: i64,
        width: i64,
        height: i64,
    ) -> Result<bool, CompositorError> {
        let Some((address, floating)) = self.window_state_by_title(title)? else {
            return Ok(false);
        };
        self.snap_window(&address, floating, x, y, width, height)?;
        Ok(true)
    }

    /// Subscribe Hyprland's Lua `input.keyboard.key` hook to forward transient physical key press/release evdev
    /// scancodes onto `socket2.sock` (`custom>>neodesk-osk-key:<evdev>:<0|1>`) while the On-Screen Keyboard is open
    /// as a live visual typing aide. Hyprland pushes `(xkb_keycode, time_ms, state)` where `xkb_keycode = evdev + 8`.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua evaluation.
    pub fn enable_osk_key_highlights(&self) -> Result<(), CompositorError> {
        const LUA: &str = "\
            if _G.__neodesk_osk_keymon then _G.__neodesk_osk_keymon:remove() end \
            _G.__neodesk_osk_keymon = hl.on(\"input.keyboard.key\", function(xkb_code, _ts, state) \
                if type(xkb_code) == \"number\" and xkb_code >= 8 then \
                    local evdev = xkb_code - 8 \
                    local down = (state ~= 0) and 1 or 0 \
                    hl.dispatch(hl.dsp.event(\"neodesk-osk-key:\" .. tostring(evdev) .. \":\" .. tostring(down))) \
                end \
            end)";
        self.call(&["eval", LUA]).map(|_| ())
    }

    /// Remove the Hyprland Lua `input.keyboard.key` highlight hook when the On-Screen Keyboard closes.
    ///
    /// # Errors
    /// Hyprland is unavailable or rejected the Lua evaluation.
    pub fn disable_osk_key_highlights(&self) -> Result<(), CompositorError> {
        const LUA: &str = "\
            if _G.__neodesk_osk_keymon then \
                _G.__neodesk_osk_keymon:remove() \
                _G.__neodesk_osk_keymon = nil \
            end";
        self.call(&["eval", LUA]).map(|_| ())
    }

    /// Toggle Hyprland's floating state for the window matching `title`, returning the new floating state (`true` =
    /// floating, `false` = tiled on workspace), or `Ok(None)` if the window is not mapped.
    ///
    /// # Errors
    /// Hyprland refused the query or dispatcher call.
    pub fn toggle_float_by_title(&self, title: &str) -> Result<Option<bool>, CompositorError> {
        let Some((address, was_floating)) = self.window_state_by_title(title)? else {
            return Ok(None);
        };
        let float_cmd = format!("hl.dsp.window.float({{ action = \"toggle\", window = \"address:{address}\" }})");
        self.expect_ok(&["dispatch", &float_cmd], "Hyprland did not toggle window float")?;
        Ok(Some(!was_floating))
    }

    /// Verify or snap the window matching `title` into `spec.position` (`Bottom`, `Top`, `Left`, `Right`, or
    /// `Floating`) on its current Hyprland workspace, restoring `dwindle.default_split_ratio` as soon as the window
    /// is mapped.
    ///
    /// When `prepare_osk_open` already landed the window directly at `spec.position` on the first frame, this returns
    /// `Ok(true)` without issuing any move/split/focus dispatches.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn tile_window_to_position_by_title(
        &self,
        title: &str,
        spec: OskPlacementSpec,
        restore_focus: Option<&str>,
    ) -> Result<bool, CompositorError> {
        const ENABLE_PRESERVE: &str = "\
            if _G.__neodesk_osk_prev_preserve_split == nil then \
                _G.__neodesk_osk_prev_preserve_split = hl.get_config(\"dwindle.preserve_split\") or false \
            end \
            hl.config({ dwindle = { preserve_split = true } })";

        let pos = spec.position;
        let (mon_x, mon_y, mon_w, mon_h) = (spec.mon_x, spec.mon_y, spec.mon_w, spec.mon_h);
        let (target_w, target_h) = (spec.target_w, spec.target_h);

        let Some(mut geom) = self.window_geometry_by_title(title)? else {
            return Ok(false);
        };
        let _ = self.restore_dwindle_split_ratio();

        if pos == OskStartPosition::Floating {
            if !geom.floating {
                let (fx, fy, fw, fh) = spec.float_rect;
                let _ = self.snap_window(&geom.address, false, fx, fy, fw, fh);
            }
            return Ok(true);
        }

        // Fast path: preselect + default_split_ratio already opened the window straight at the target edge & size.
        if is_at_tiled_position(pos, &geom, mon_x, mon_y, mon_w, mon_h) {
            let delta = compute_edge_split_ratio_delta(pos, &geom, mon_w, mon_h, target_w, target_h);
            if delta.abs() < 0.08 {
                return Ok(true);
            }
        }

        if geom.floating {
            let float_cmd =
                format!("hl.dsp.window.float({{ action = \"toggle\", window = \"address:{}\" }})", geom.address);
            let _ = self.call(&["dispatch", &float_cmd]);
            if let Some(updated) = self.window_geometry_by_title(title)? {
                geom = updated;
            }
        }
        // Only split/resize when at least one other tiled window shares this workspace.
        let other_tiled = self.count_other_tiled_on_workspace(geom.workspace_id, &geom.address)?;
        if other_tiled == 0 {
            return Ok(true);
        }

        let _ = self.call(&["eval", ENABLE_PRESERVE]);
        let focus_osk = format!("hl.dsp.focus({{ window = \"address:{}\" }})", geom.address);
        let _ = self.call(&["dispatch", &focus_osk]);

        let needs_horizontal_span = matches!(pos, OskStartPosition::Bottom | OskStartPosition::Top);
        let wrong_axis = |g: &WindowGeometry| {
            if needs_horizontal_span { g.width < (mon_w * 3) / 4 } else { g.height < (mon_h * 2) / 3 }
        };
        let wrong_side = |g: &WindowGeometry| match pos {
            OskStartPosition::Bottom => g.y < mon_y + (mon_h / 3),
            OskStartPosition::Top => g.y >= mon_y + (mon_h / 3),
            OskStartPosition::Left => g.x >= mon_x + (mon_w / 3),
            OskStartPosition::Right => g.x < mon_x + (mon_w / 3),
            OskStartPosition::Floating => false,
        };

        if wrong_axis(&geom) {
            let _ = self.call(&["dispatch", "hl.dsp.layout(\"movetoroot\")"]);
            if let Some(updated) = self.window_geometry_by_title(title)? {
                geom = updated;
            }
        }
        if wrong_axis(&geom) {
            let _ = self.call(&["dispatch", "hl.dsp.layout(\"togglesplit\")"]);
            if let Some(updated) = self.window_geometry_by_title(title)? {
                geom = updated;
            }
        }
        if wrong_side(&geom) {
            let _ = self.call(&["dispatch", "hl.dsp.layout(\"swapsplit\")"]);
            if let Some(updated) = self.window_geometry_by_title(title)? {
                geom = updated;
            }
        }

        let delta = compute_edge_split_ratio_delta(pos, &geom, mon_w, mon_h, target_w, target_h);
        if delta.abs() >= 0.02 {
            let ratio_cmd = format!("hl.dsp.layout(\"splitratio {delta:+.2}\")");
            let _ = self.call(&["dispatch", &ratio_cmd]);
        }

        if let Some(prev) = restore_focus.filter(|a| is_address(a) && *a != geom.address) {
            let refocus = format!("hl.dsp.focus({{ window = \"address:{prev}\" }})");
            let _ = self.call(&["dispatch", &refocus]);
        }
        Ok(true)
    }

    /// Snap the window matching `title` into a full-width bottom tiled split on its current Hyprland workspace.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn tile_window_bottom_by_title(
        &self,
        title: &str,
        mon_y: i64,
        mon_w: i64,
        mon_h: i64,
        target_h: i64,
        restore_focus: Option<&str>,
    ) -> Result<bool, CompositorError> {
        self.tile_window_to_position_by_title(
            title,
            OskPlacementSpec {
                position: OskStartPosition::Bottom,
                mon_x: 0,
                mon_y,
                mon_w,
                mon_h,
                target_w: mon_w,
                target_h,
                float_rect: (0, mon_y + (mon_h - target_h).max(0), mon_w, target_h),
            },
            restore_focus,
        )
    }

    fn count_other_tiled_on_workspace(&self, workspace_id: i64, self_address: &str) -> Result<usize, CompositorError> {
        let clients = self.query("clients")?;
        let Some(list) = clients.as_array() else { return Ok(0) };
        let count = list
            .iter()
            .filter_map(Value::as_object)
            .filter(|obj| {
                let addr = obj.get("address").and_then(Value::as_str).unwrap_or("");
                let ws = obj
                    .get("workspace")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("id"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let floating = obj.get("floating").and_then(Value::as_bool).unwrap_or(false);
                let mapped = obj.get("mapped").and_then(Value::as_bool).unwrap_or(true);
                let hidden = obj.get("hidden").and_then(Value::as_bool).unwrap_or(false);
                addr != self_address && ws == workspace_id && !floating && mapped && !hidden
            })
            .count();
        Ok(count)
    }

    /// Return the currently focused window's address if its title is not `excluded_title`.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn active_non_title_window(&self, excluded_title: &str) -> Result<Option<String>, CompositorError> {
        let value = self.query("activewindow")?;
        let Some(obj) = value.as_object() else { return Ok(None) };
        if obj.get("title").and_then(Value::as_str) == Some(excluded_title) {
            return Ok(None);
        }
        Ok(obj.get("address").and_then(Value::as_str).filter(|a| is_address(a)).map(str::to_owned))
    }

    /// Ensure keyboard focus is on a non-OSK window before emitting a virtual keystroke.
    ///
    /// If the currently focused window already has a title other than `excluded_title`, returns its address with zero
    /// focus change. Otherwise focuses the most recently focused visible non-OSK window on the same workspace (or
    /// `preferred` if still open), returning the focused target address.
    ///
    /// # Errors
    /// Hyprland did not answer or returned malformed JSON.
    pub fn focus_last_non_title_window(
        &self,
        excluded_title: &str,
        preferred: Option<&str>,
    ) -> Result<Option<String>, CompositorError> {
        let active = self.query("activewindow")?;
        if let Some(obj) = active.as_object() {
            let active_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
            if !active_title.is_empty()
                && active_title != excluded_title
                && let Some(addr) = obj.get("address").and_then(Value::as_str).filter(|a| is_address(a))
            {
                return Ok(Some(addr.to_owned()));
            }
        }

        let clients = self.query("clients")?;
        let Some(list) = clients.as_array() else { return Ok(None) };
        let osk_ws = list
            .iter()
            .filter_map(Value::as_object)
            .find(|obj| obj.get("title").and_then(Value::as_str) == Some(excluded_title))
            .and_then(|obj| obj.get("workspace"))
            .and_then(Value::as_object)
            .and_then(|w| w.get("id"))
            .and_then(Value::as_i64);

        let mut best: Option<(bool, i64, String)> = None;
        for obj in list.iter().filter_map(Value::as_object) {
            if obj.get("title").and_then(Value::as_str) == Some(excluded_title) {
                continue;
            }
            if !obj.get("mapped").and_then(Value::as_bool).unwrap_or(true)
                || obj.get("hidden").and_then(Value::as_bool).unwrap_or(false)
            {
                continue;
            }
            let Some(addr) = obj.get("address").and_then(Value::as_str).filter(|a| is_address(a)) else {
                continue;
            };
            let ws = obj.get("workspace").and_then(Value::as_object).and_then(|w| w.get("id")).and_then(Value::as_i64);
            let same_ws = osk_ws.is_some() && ws == osk_ws;
            let hist = obj.get("focusHistoryID").and_then(Value::as_i64).unwrap_or(i64::MAX);
            let replace = match &best {
                None => true,
                Some((best_same_ws, best_hist, _)) => {
                    (same_ws && !best_same_ws) || (same_ws == *best_same_ws && hist < *best_hist)
                }
            };
            if replace {
                best = Some((same_ws, hist, addr.to_owned()));
            }
        }

        let target = best.map(|(_, _, addr)| addr).or_else(|| preferred.filter(|a| is_address(a)).map(str::to_owned));
        if let Some(ref addr) = target {
            let focus = format!("hl.dsp.focus({{ window = \"address:{addr}\" }})");
            let _ = self.call(&["dispatch", &focus]);
        }
        Ok(target)
    }

    /// Toggle Hyprland's sticky `pin` state (visible across all workspaces) for the window matching `title`.
    ///
    /// Returns `Ok(true)` if the window was found and toggled, or `Ok(false)` if not yet mapped.
    ///
    /// # Errors
    /// Hyprland refused the query or dispatcher call.
    pub fn toggle_pin_by_title(&self, title: &str) -> Result<bool, CompositorError> {
        let Some((address, _)) = self.window_state_by_title(title)? else {
            return Ok(false);
        };
        let pin_cmd = format!("hl.dsp.window.pin({{ window = \"address:{address}\" }})");
        self.expect_ok(&["dispatch", &pin_cmd], "Hyprland did not toggle window pin")?;
        Ok(true)
    }
}

fn escape_lua_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        if matches!(ch, '\\' | '"' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}') {
            out.push('\\');
            if ch == '\\' || ch == '"' {
                out.push(ch);
            } else {
                out.push('\\');
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parse a Hyprland `socket2.sock` line emitted by [`Hyprland::enable_osk_key_highlights`]
/// (`custom>>neodesk-osk-key:<evdev>:<0|1>`) into `(evdev_code, pressed)`.
#[must_use]
pub fn parse_osk_key_event(line: &str) -> Option<(u32, bool)> {
    let payload = line.trim().strip_prefix("custom>>neodesk-osk-key:")?;
    let (code_str, state_str) = payload.split_once(':')?;
    let code: u32 = code_str.parse().ok()?;
    let pressed = match state_str {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    Some((code, pressed))
}

/// Hyprland's event when a client asks for a window to be minimised (`minimized>>ADDRESS,1`): an X11 app's own
/// minimise, or a taskbar's over wlr-foreign-toplevel-management. Hyprland 0.57.1 reports nothing for a Wayland app's
/// own request (xdg-toplevel `set_minimized`; it does not offer minimising to Wayland apps).
pub const MINIMISE_EVENT: &str = "minimized";

/// The window a Hyprland event asks to minimise, by its address as [`Window::address`] has it (`0x…`); None for
/// any other event, a request to show the window again (`,0`) or data that is not an address.
#[must_use]
pub fn minimise_requested(event: &str, data: &str) -> Option<String> {
    if event != MINIMISE_EVENT {
        return None;
    }
    let (hex, wanted) = data.split_once(',')?;
    let address = format!("0x{hex}");
    (wanted == "1" && is_address(&address)).then_some(address)
}

impl Backend for Hyprland {
    fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
        parse_monitors(&self.call(&["-j", "monitors", "all"])?)
    }

    fn exit_session(&self) -> Result<(), CompositorError> {
        self.expect_ok(&["dispatch", EXIT_DISPATCHER], "Hyprland did not exit")
    }

    fn windows(&self) -> Result<Vec<Window>, CompositorError> {
        parse_windows(&self.call(&["-j", "clients"])?)
    }

    fn focus_window(&self, window: &Window) -> Result<(), CompositorError> {
        if !is_address(&window.address) {
            return Err(CompositorError(format!("not a Hyprland window address: {}", pyrepr::string(&window.address))));
        }
        let dispatch = format!("hl.dsp.focus({{ window = \"address:{}\" }})", window.address);
        self.expect_ok(&["dispatch", &dispatch], "Hyprland did not focus the window")
    }

    fn minimise_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.minimise(&window.address)
    }

    fn restore_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.restore(&window.address)
    }

    fn close_window(&self, window: &Window) -> Result<(), CompositorError> {
        Self::checked(&window.address)?;
        let dispatch = format!("hl.dsp.window.close({{ window = \"address:{}\" }})", window.address);
        self.expect_ok(&["dispatch", &dispatch], "Hyprland did not close the window")
    }

    fn switch_workspace(&self, workspace: &str) -> Result<(), CompositorError> {
        let trimmed = workspace.trim();
        if trimmed.is_empty() {
            return Err(CompositorError("workspace name cannot be empty".to_owned()));
        }
        let target = if let Ok(num) = trimmed.parse::<u32>()
            && num > 0
        {
            num.to_string()
        } else {
            lua_string(&format!("name:{trimmed}"))
        };
        let dispatch = format!("hl.dsp.focus({{ workspace = {target} }})");
        self.expect_ok(&["dispatch", &dispatch], "Hyprland did not switch workspace")
    }

    fn move_window_to_workspace(&self, window: &Window, workspace: &str) -> Result<(), CompositorError> {
        Self::checked(&window.address)?;
        let trimmed = workspace.trim();
        if trimmed.is_empty() {
            return Err(CompositorError("workspace name cannot be empty".to_owned()));
        }
        let selector =
            if trimmed.parse::<u32>().is_ok_and(|n| n > 0) { trimmed.to_owned() } else { format!("name:{trimmed}") };
        self.move_window(&window.address, &selector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    use std::sync::{Arc, Mutex};

    const ADDRESS: &str = "0x55d1c0a0";
    const CLIENTS: &str = r#"[
        {"address": "0x11", "mapped": true, "workspace": {"id": 1, "name": "1"}},
        {"address": "0x55d1c0a0", "mapped": true, "workspace": {"id": 3, "name": "3"}},
        {"address": "0x22", "mapped": true, "workspace": {"id": -1337, "name": "notes"}},
        {"address": "0x33", "mapped": true, "workspace": {"id": -98, "name": "special:minimized"}}
    ]"#;

    type Calls = Arc<Mutex<Vec<Vec<String>>>>;

    /// A Hyprland whose hyprctl answers queries from `answers` (by their last word) and records every call.
    fn recording(answers: Vec<(&'static str, &'static str)>) -> (Hyprland, Calls) {
        let calls: Calls = Arc::default();
        let seen = Arc::clone(&calls);
        let backend = Hyprland::new(Box::new(move |args: &[String]| {
            seen.lock().unwrap().push(args.to_vec());
            if matches!(args.first().map(String::as_str), Some("dispatch" | "eval")) {
                return Ok("ok".to_owned());
            }
            let asked = args.last().cloned().unwrap_or_default();
            answers
                .iter()
                .find(|(query, _)| *query == asked)
                .map(|(_, answer)| (*answer).to_owned())
                .ok_or_else(|| CompositorError(format!("unexpected query {asked}")))
        }));
        (backend, calls)
    }

    fn dispatched(calls: &Calls) -> Vec<String> {
        calls.lock().unwrap().iter().filter(|c| c[0] == "dispatch").map(|c| c[1].clone()).collect()
    }

    #[test]
    fn minimising_moves_the_window_to_the_hidden_workspace() {
        let (hyprland, calls) = recording(vec![("clients", CLIENTS)]);
        assert_eq!(hyprland.minimise(ADDRESS), Ok(()));
        assert_eq!(hyprland.minimise("0x22"), Ok(()), "from a named workspace too");
        assert_eq!(
            dispatched(&calls),
            vec![
                r#"hl.dsp.window.move({ workspace = "special:minimized", follow = false, window = "address:0x55d1c0a0" })"#,
                r#"hl.dsp.window.move({ workspace = "special:minimized", follow = false, window = "address:0x22" })"#,
            ]
        );
    }

    #[test]
    fn minimising_refuses_what_it_cannot_do_and_leaves_a_minimised_window_be() {
        let (hyprland, calls) = recording(vec![("clients", CLIENTS)]);
        assert_eq!(hyprland.minimise("0x33"), Ok(()), "already minimised: nothing to do");
        assert_eq!(hyprland.minimise("0x99"), Err(CompositorError("no window 0x99 is open".to_owned())));
        let hostile = r#"0x1" }) hl.dsp.exit() --"#;
        assert_eq!(
            hyprland.minimise(hostile),
            Err(CompositorError(format!("not a Hyprland window address: '{hostile}'")))
        );
        assert_eq!(dispatched(&calls), Vec::<String>::new());
    }

    #[test]
    fn restoring_brings_a_minimised_window_onto_the_active_workspace_and_focuses_it() {
        let active = r#"{"id": 2, "name": "2"}"#;
        let (hyprland, calls) = recording(vec![("clients", CLIENTS), ("activeworkspace", active)]);
        assert_eq!(hyprland.restore("0x33"), Ok(()));
        assert_eq!(
            dispatched(&calls),
            vec![
                r#"hl.dsp.window.move({ workspace = "2", follow = false, window = "address:0x33" })"#.to_owned(),
                r#"hl.dsp.focus({ window = "address:0x33" })"#.to_owned(),
            ],
            "the workspace shown now, not the one it was minimised from"
        );
        let named = r#"{"id": -1337, "name": "notes"}"#;
        let (hyprland, calls) = recording(vec![("clients", CLIENTS), ("activeworkspace", named)]);
        assert_eq!(hyprland.restore("0x33"), Ok(()));
        assert_eq!(
            dispatched(&calls)[0],
            r#"hl.dsp.window.move({ workspace = "name:notes", follow = false, window = "address:0x33" })"#,
            "a named workspace by its name"
        );
    }

    #[test]
    fn restoring_a_window_that_is_not_minimised_only_focuses_it() {
        let (hyprland, calls) = recording(vec![("clients", CLIENTS)]);
        assert_eq!(hyprland.restore(ADDRESS), Ok(()));
        assert_eq!(dispatched(&calls), vec![r#"hl.dsp.focus({ window = "address:0x55d1c0a0" })"#.to_owned()]);
    }

    #[test]
    fn a_window_that_vanished_is_not_restored() {
        let (hyprland, calls) = recording(vec![("clients", "[]")]);
        assert_eq!(hyprland.restore(ADDRESS), Err(CompositorError("no window 0x55d1c0a0 is open".to_owned())));
        assert_eq!(dispatched(&calls), Vec::<String>::new());
        let (broken, _) = recording(vec![("clients", "{}")]);
        assert_eq!(
            broken.restore(ADDRESS),
            Err(CompositorError("unexpected window data from Hyprland: not a list of clients".to_owned()))
        );
        let (lost, calls) = recording(vec![("clients", CLIENTS), ("activeworkspace", "[]")]);
        assert_eq!(lost.restore("0x33"), Err(CompositorError(WORKSPACE_DATA.to_owned())), "no active workspace");
        assert_eq!(dispatched(&calls), Vec::<String>::new());
    }

    #[test]
    fn a_minimise_request_names_its_window() {
        assert_eq!(minimise_requested("minimized", "55d1c0a0,1"), Some(ADDRESS.to_owned()));
        assert_eq!(minimise_requested("minimized", "55d1c0a0,0"), None, "a request to show it again");
        assert_eq!(minimise_requested("openwindow", "55d1c0a0,1"), None);
        assert_eq!(minimise_requested("minimized", "55d1c0a0"), None);
        assert_eq!(minimise_requested("minimized", ",1"), None);
        assert_eq!(minimise_requested("minimized", "zz\" }),1"), None);
    }

    #[test]
    fn lua_strings_are_quoted() {
        assert_eq!(lua_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(lua_string("x\ny"), r#""x\ny""#);
    }

    #[test]
    fn minimised_windows_are_known_by_their_workspace() {
        let window = |workspace: &str| Window {
            address: ADDRESS.to_owned(),
            stable_id: String::new(),
            wm_class: String::new(),
            initial_class: String::new(),
            title: String::new(),
            workspace: workspace.to_owned(),
            blocked: false,
        };
        assert!(crate::compositor::is_minimised(&window("special:minimized")));
        assert!(!crate::compositor::is_minimised(&window("special:scratch")));
        assert!(!crate::compositor::is_minimised(&window("3")));
    }

    #[test]
    fn outside_hyprland_fails_at_once() {
        for instance in [None, Some(OsStr::new(""))] {
            assert_eq!(
                run_hyprctl_with("hyprctl", instance, &args(&["version"])),
                Err(CompositorError("not running under Hyprland (HYPRLAND_INSTANCE_SIGNATURE is not set)".to_owned()))
            );
        }
    }

    #[test]
    fn hyprctl_failures_become_compositor_errors() {
        let signature = Some(OsStr::new("test"));
        assert_eq!(
            run_hyprctl_with("/nonexistent/hyprctl", signature, &args(&["version"])),
            Err(CompositorError(
                "hyprctl failed: [Errno 2] No such file or directory: '/nonexistent/hyprctl'".to_owned()
            ))
        );
        assert_eq!(
            run_hyprctl_with("sh", signature, &args(&["-c", "echo said; echo why >&2; exit 1"])),
            Err(CompositorError("hyprctl -c echo said; echo why >&2; exit 1 failed: why".to_owned()))
        );
        assert_eq!(
            run_hyprctl_with("sh", signature, &args(&["-c", "echo '  said  '; exit 1"])),
            Err(CompositorError("hyprctl -c echo '  said  '; exit 1 failed: said".to_owned()))
        );
        assert_eq!(run_hyprctl_with("echo", signature, &args(&["-j", "x"])), Ok("-j x\n".to_owned()));
    }

    #[test]
    fn close_window_dispatches_close_and_rejects_bad_addresses() {
        let (hypr, calls) = recording(vec![("dispatch", "ok")]);
        let win = |address: &str| Window {
            address: address.to_owned(),
            stable_id: String::new(),
            wm_class: String::new(),
            initial_class: String::new(),
            title: String::new(),
            workspace: "1".to_owned(),
            blocked: false,
        };
        assert!(hypr.close_window(&win(ADDRESS)).is_ok());
        assert_eq!(
            *calls.lock().unwrap(),
            vec![args(&["dispatch", &format!("hl.dsp.window.close({{ window = \"address:{ADDRESS}\" }})")])]
        );
        assert!(hypr.close_window(&win("not-an-address")).is_err());
    }

    #[test]
    fn snap_window_floats_resizes_and_moves_valid_windows() {
        let (hypr, calls) = recording(vec![("dispatch", "ok"), ("dispatch", "ok"), ("dispatch", "ok")]);
        assert!(hypr.snap_window(ADDRESS, false, 12, 48, 622, 740).is_ok());
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                args(&[
                    "dispatch",
                    &format!("hl.dsp.window.float({{ action = \"toggle\", window = \"address:{ADDRESS}\" }})")
                ]),
                args(&[
                    "dispatch",
                    &format!(
                        "hl.dsp.window.resize({{ x = 622, y = 740, relative = false, window = \"address:{ADDRESS}\" }})"
                    )
                ]),
                args(&[
                    "dispatch",
                    &format!(
                        "hl.dsp.window.move({{ x = 12, y = 48, relative = false, window = \"address:{ADDRESS}\" }})"
                    )
                ]),
            ]
        );

        let (hypr2, calls2) = recording(vec![("dispatch", "ok"), ("dispatch", "ok")]);
        assert!(hypr2.snap_window(ADDRESS, true, 646, 48, 622, 740).is_ok());
        assert_eq!(calls2.lock().unwrap().len(), 2, "already-floating windows skip float toggle");

        assert!(hypr2.snap_window("bad", false, 0, 0, 100, 100).is_err());
        assert!(hypr2.snap_window(ADDRESS, true, 0, 0, 0, 100).is_err());
    }

    #[test]
    fn osk_window_rule_position_and_pin_emit_expected_hyprctl_calls() {
        const CLIENTS_JSON: &str = r#"[{"address": "0x55d1c0a0", "title": "NeoDesk On-Screen Keyboard", "floating": false, "workspace": {"id": 1}}]"#;
        let (hypr, calls) = recording(vec![("clients", CLIENTS_JSON)]);
        assert!(hypr.ensure_osk_window_rule("NeoDesk On-Screen Keyboard").is_ok());
        assert_eq!(hypr.toggle_float_by_title("NeoDesk On-Screen Keyboard"), Ok(Some(true)));
        assert_eq!(hypr.toggle_pin_by_title("NeoDesk On-Screen Keyboard"), Ok(true));

        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0][0], "eval");
        assert!(recorded[0][1].contains("neodesk-keyboard"));
        assert!(recorded[0][1].contains("float = false"));
        assert!(recorded[0][1].contains("no_initial_focus = true"));
        assert!(recorded[0][1].contains("no_blur = false"));
        assert!(recorded[2][1].contains("hl.dsp.window.float"));
        assert!(recorded[4][1].contains("hl.dsp.window.pin"));
    }

    #[test]
    fn centered_preview_window_rule_floats_and_centers_image_viewer() {
        let (hypr, calls) = recording(vec![]);
        assert!(hypr.ensure_centered_preview_rule("org.neodesk.ImageViewer", 1040, 660).is_ok());
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0][0], "eval");
        assert!(recorded[0][1].contains("neodesk-preview-1040x660"));
        assert!(recorded[0][1].contains("float = true"));
        assert!(recorded[0][1].contains("center = true"));
        assert!(recorded[0][1].contains("size = \"1040 660\""));
    }

    #[test]
    fn window_geometry_cursor_pos_and_direct_move_work_and_validate() {
        const CLIENTS_JSON: &str = r#"[{"address": "0x55d1c0a0", "title": "NeoDesk On-Screen Keyboard", "at": [12, 482], "size": [1256, 318], "floating": true, "workspace": {"id": 2}}]"#;
        const CURSOR_JSON: &str = r#"{"x": 640, "y": 510}"#;
        let (hypr, calls) = recording(vec![("clients", CLIENTS_JSON), ("cursorpos", CURSOR_JSON)]);
        let geom = hypr.window_geometry_by_title("NeoDesk On-Screen Keyboard").unwrap().unwrap();
        assert_eq!(
            geom,
            WindowGeometry {
                address: "0x55d1c0a0".to_owned(),
                x: 12,
                y: 482,
                width: 1256,
                height: 318,
                floating: true,
                workspace_id: 2,
            }
        );
        assert_eq!(hypr.cursor_pos(), Ok((640, 510)));
        assert!(hypr.move_window_by_address("0x55d1c0a0", 40, 460).is_ok());
        assert!(hypr.move_window_by_address("bad", 0, 0).is_err());

        let recorded = calls.lock().unwrap();
        assert!(recorded[2][1].contains("hl.dsp.window.move"));
        assert!(recorded[2][1].contains("x = 40, y = 460"));
    }

    #[test]
    fn tiled_bottom_split_ratio_and_focus_last_non_osk_window_work() {
        const ACTIVE_OSK: &str = r#"{"address": "0x55d1c0a0", "title": "NeoDesk On-Screen Keyboard"}"#;
        const CLIENTS: &str = r#"[
            {"address": "0x55d1c0a0", "title": "NeoDesk On-Screen Keyboard", "workspace": {"id": 1}, "mapped": true, "hidden": false, "focusHistoryID": 0},
            {"address": "0x55d1c0b1", "title": "kitty", "workspace": {"id": 1}, "mapped": true, "hidden": false, "focusHistoryID": 1},
            {"address": "0x55d1c0c2", "title": "Chrome", "workspace": {"id": 2}, "mapped": true, "hidden": false, "focusHistoryID": 2}
        ]"#;

        // 50/50 split (375 px out of 750 px) targeting 300 px (40%) shifts top share from 50% to 60% -> +0.20 delta.
        let delta = compute_bottom_split_ratio_delta(375, 300, 750);
        assert!((delta - 0.20).abs() < 0.01, "expected +0.20 delta, got {delta}");

        // Already at target height produces near-zero delta.
        assert!(compute_bottom_split_ratio_delta(300, 300, 750).abs() < 0.01);

        let (hypr, calls) = recording(vec![("activewindow", ACTIVE_OSK), ("clients", CLIENTS)]);
        assert_eq!(
            hypr.focus_last_non_title_window("NeoDesk On-Screen Keyboard", None),
            Ok(Some("0x55d1c0b1".to_owned()))
        );
        let recorded = calls.lock().unwrap();
        assert!(recorded.iter().any(|c| c.len() >= 2 && c[1].contains("address:0x55d1c0b1")));
    }

    #[test]
    fn osk_physical_key_highlight_hook_and_socket2_parser_work() {
        let (hypr, calls) = recording(vec![]);
        assert!(hypr.enable_osk_key_highlights().is_ok());
        assert!(hypr.disable_osk_key_highlights().is_ok());
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0][0], "eval");
        assert!(recorded[0][1].contains("input.keyboard.key"));
        assert!(recorded[0][1].contains("xkb_code - 8"));
        assert!(recorded[0][1].contains("neodesk-osk-key:"));
        assert_eq!(recorded[1][0], "eval");
        assert!(recorded[1][1].contains("__neodesk_osk_keymon:remove()"));

        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:30:1\n"), Some((30, true)));
        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:42:0"), Some((42, false)));
        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:30:2"), None);
        assert_eq!(parse_osk_key_event("activewindow>>foo,bar"), None);
    }

    #[test]
    fn osk_start_position_pre_map_setup_and_fast_path_avoid_post_open_movement() {
        const MAPPED_BOTTOM: &str = r#"[{"address": "0x55d1c0a0", "title": "NeoDesk On-Screen Keyboard", "at": [10, 478], "size": [1260, 312], "floating": false, "workspace": {"id": 1}}]"#;

        assert_eq!(OskStartPosition::parse("Bottom"), Some(OskStartPosition::Bottom));
        assert_eq!(OskStartPosition::parse("top"), Some(OskStartPosition::Top));
        assert_eq!(OskStartPosition::parse("LEFT"), Some(OskStartPosition::Left));
        assert_eq!(OskStartPosition::parse("right"), Some(OskStartPosition::Right));
        assert_eq!(OskStartPosition::parse("floating"), Some(OskStartPosition::Floating));
        assert_eq!(OskStartPosition::parse("center"), None);

        // Bottom split ratio is > 1.0 (top child larger), Top split ratio is < 1.0 (top child smaller).
        let bottom_ratio = compute_tiled_default_split_ratio(OskStartPosition::Bottom, 1280, 800, 580, 318);
        let top_ratio = compute_tiled_default_split_ratio(OskStartPosition::Top, 1280, 800, 580, 318);
        assert!(bottom_ratio > 1.1 && bottom_ratio < 1.25, "unexpected bottom ratio {bottom_ratio}");
        assert!(top_ratio > 0.75 && top_ratio < 0.90, "unexpected top ratio {top_ratio}");

        // prepare_osk_open enables preserve_split + default_split_ratio BEFORE preselect <dir>.
        let (hypr, calls) = recording(vec![]);
        assert!(hypr.prepare_osk_open(OskStartPosition::Bottom, bottom_ratio).is_ok());
        assert!(hypr.prepare_osk_open(OskStartPosition::Top, top_ratio).is_ok());
        assert!(
            hypr.ensure_osk_window_rule_for_position(
                "NeoDesk On-Screen Keyboard",
                OskStartPosition::Floating,
                Some((10, 472, 1260, 318))
            )
            .is_ok()
        );
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0][0], "eval");
        assert!(recorded[0][1].contains("preserve_split = true"));
        assert!(recorded[0][1].contains("default_split_ratio ="));
        assert_eq!(recorded[1], args(&["dispatch", "hl.dsp.layout(\"preselect d\")"]));
        assert_eq!(recorded[3], args(&["dispatch", "hl.dsp.layout(\"preselect u\")"]));
        assert!(recorded[4][1].contains("neodesk-keyboard-float-10-472-1260-318"));
        assert!(recorded[4][1].contains("float = true"));
        assert!(recorded[4][1].contains("size = \"1260 318\""));
        assert!(recorded[4][1].contains("move = \"10 472\""));

        // When preselect + default_split_ratio already placed the window at the target edge & size,
        // tile_window_to_position_by_title restores default_split_ratio and emits ZERO layout/focus moves!
        let (hypr2, calls2) = recording(vec![("clients", MAPPED_BOTTOM)]);
        assert_eq!(
            hypr2.tile_window_to_position_by_title(
                "NeoDesk On-Screen Keyboard",
                OskPlacementSpec {
                    position: OskStartPosition::Bottom,
                    mon_x: 0,
                    mon_y: 0,
                    mon_w: 1280,
                    mon_h: 800,
                    target_w: 580,
                    target_h: 318,
                    float_rect: (10, 472, 1260, 318),
                },
                Some("0x55d1c0b1"),
            ),
            Ok(true)
        );
        let recorded2 = calls2.lock().unwrap();
        assert_eq!(recorded2.len(), 2, "expected only clients query + restore_dwindle_split_ratio, got {recorded2:?}");
        assert!(recorded2[1][1].contains("__neodesk_osk_prev_split_ratio"));
    }

    #[test]
    fn socket_command_maps_hyprctl_args_and_roundtrips_over_unix_socket() {
        assert_eq!(socket_command(&args(&["-j", "clients"])).as_deref(), Some("j/clients"));
        assert_eq!(socket_command(&args(&["-j", "monitors", "all"])).as_deref(), Some("j/monitors all"));
        assert_eq!(socket_command(&args(&["dispatch", "hl.dsp.exit()"])).as_deref(), Some("dispatch hl.dsp.exit()"));
        assert_eq!(socket_command(&args(&["eval", "local x = 1"])).as_deref(), Some("eval local x = 1"));
        assert_eq!(socket_command(&args(&["reload"])).as_deref(), Some("reload"));
        assert_eq!(socket_command(&args(&["-j"])), None);
        assert_eq!(socket_command(&args(&["version"])), None);

        let dir = std::env::temp_dir().join(format!("neodesk-hypr-sock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let sock = dir.join(".socket.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).expect("bind socket");
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 64];
            let n = conn.read(&mut buf).expect("read");
            assert_eq!(&buf[..n], b"j/clients");
            conn.write_all(b"[]").expect("write");
        });
        let reply = request_socket_at(&sock, "j/clients", Duration::from_secs(2)).expect("socket reply");
        assert_eq!(reply, "[]");
        server.join().expect("server thread");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn osk_tiling_focus_pin_float_and_workspace_dispatches_cover_all_edges() {
        const TWO_TILED_WRONG_AXIS: &str = r#"[
            {"address":"0x55d1c0b1","title":"Editor","mapped":true,"hidden":false,"floating":false,"at":[0,0],"size":[640,800],"workspace":{"id":1,"name":"1"},"focusHistoryID":0},
            {"address":"0x55d1c0b2","title":"NeoDesk On-Screen Keyboard","mapped":true,"hidden":false,"floating":false,"at":[640,0],"size":[640,800],"workspace":{"id":1,"name":"1"},"focusHistoryID":1}
        ]"#;
        const FLOATING_OSK: &str = r#"[
            {"address":"0x55d1c0b2","title":"NeoDesk On-Screen Keyboard","mapped":true,"hidden":false,"floating":true,"at":[10,472],"size":[1260,318],"workspace":{"id":1,"name":"1"},"focusHistoryID":0}
        ]"#;
        const ACTIVE_OSK: &str = r#"{"address":"0x55d1c0b2","title":"NeoDesk On-Screen Keyboard"}"#;
        const ACTIVE_EDITOR: &str = r#"{"address":"0x55d1c0b1","title":"Editor"}"#;

        // Wrong axis + wrong side -> exercises movetoroot, togglesplit, swapsplit, splitratio, restore_focus.
        let (hypr, calls) = recording(vec![("clients", TWO_TILED_WRONG_AXIS)]);
        assert_eq!(
            hypr.tile_window_bottom_by_title("NeoDesk On-Screen Keyboard", 0, 1280, 800, 300, Some("0x55d1c0b1")),
            Ok(true)
        );
        let rec = calls.lock().unwrap();
        assert!(rec.iter().any(|c| c.iter().any(|a| a.contains("movetoroot"))));
        assert!(rec.iter().any(|c| c.iter().any(|a| a.contains("togglesplit"))));
        assert!(rec.iter().any(|c| c.iter().any(|a| a.contains("swapsplit"))));
        assert!(rec.iter().any(|c| c.iter().any(|a| a.contains("0x55d1c0b1"))));

        // Floating OSK requested to tile on a workspace with no other tiled windows -> untiles & returns Ok(true).
        let (hypr_float, _) = recording(vec![("clients", FLOATING_OSK)]);
        assert_eq!(
            hypr_float.tile_window_to_position_by_title(
                "NeoDesk On-Screen Keyboard",
                OskPlacementSpec {
                    position: OskStartPosition::Floating,
                    mon_x: 0,
                    mon_y: 0,
                    mon_w: 1280,
                    mon_h: 800,
                    target_w: 580,
                    target_h: 318,
                    float_rect: (10, 472, 1260, 318),
                },
                None,
            ),
            Ok(true)
        );
        assert_eq!(hypr_float.position_window_by_title("NeoDesk On-Screen Keyboard", 10, 472, 1260, 318), Ok(true));
        assert_eq!(hypr_float.position_window_by_title("Missing", 0, 0, 100, 100), Ok(false));
        assert_eq!(hypr_float.toggle_float_by_title("NeoDesk On-Screen Keyboard"), Ok(Some(false)));
        assert_eq!(hypr_float.toggle_float_by_title("Missing"), Ok(None));
        assert_eq!(hypr_float.toggle_pin_by_title("NeoDesk On-Screen Keyboard"), Ok(true));
        assert_eq!(hypr_float.toggle_pin_by_title("Missing"), Ok(false));
        hypr_float.enable_osk_key_highlights().unwrap();
        hypr_float.disable_osk_key_highlights().unwrap();

        // active_non_title_window & focus_last_non_title_window (both when OSK is focused and when Editor is focused).
        let (hypr_focus, _) = recording(vec![("activewindow", ACTIVE_OSK), ("clients", TWO_TILED_WRONG_AXIS)]);
        assert_eq!(hypr_focus.active_non_title_window("NeoDesk On-Screen Keyboard"), Ok(None));
        assert_eq!(
            hypr_focus.focus_last_non_title_window("NeoDesk On-Screen Keyboard", None),
            Ok(Some("0x55d1c0b1".to_owned()))
        );
        let (hypr_ed, _) = recording(vec![("activewindow", ACTIVE_EDITOR), ("clients", TWO_TILED_WRONG_AXIS)]);
        assert_eq!(hypr_ed.active_non_title_window("NeoDesk On-Screen Keyboard"), Ok(Some("0x55d1c0b1".to_owned())));
        assert_eq!(
            hypr_ed.focus_last_non_title_window("NeoDesk On-Screen Keyboard", None),
            Ok(Some("0x55d1c0b1".to_owned()))
        );

        // Workspace switch, move_window_to_workspace, parse_osk_key_event, escape_lua_regex.
        let win = Window {
            address: "0x55d1c0b1".into(),
            stable_id: String::new(),
            wm_class: "Ed".into(),
            initial_class: "Ed".into(),
            title: "Editor".into(),
            workspace: "1".into(),
            blocked: false,
        };
        hypr_ed.switch_workspace("2").unwrap();
        hypr_ed.switch_workspace("media").unwrap();
        assert!(hypr_ed.switch_workspace("  ").is_err());
        hypr_ed.move_window_to_workspace(&win, "3").unwrap();
        hypr_ed.move_window_to_workspace(&win, "media").unwrap();
        assert!(hypr_ed.move_window_to_workspace(&win, "").is_err());
        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:28:1"), Some((28, true)));
        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:28:0"), Some((28, false)));
        assert_eq!(parse_osk_key_event("custom>>neodesk-osk-key:28:2"), None);
        assert_eq!(parse_osk_key_event("other>>foo"), None);
        assert!(escape_lua_regex("NeoDesk (v1.0) \"test\"").contains("\\\""));
    }

    #[test]
    fn socket_wire_helpers_and_direct_unix_request_roundtrip() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(socket_command(&s(&["-j", "clients"])).as_deref(), Some("j/clients"));
        assert_eq!(socket_command(&s(&["-j"])), None);
        assert_eq!(socket_command(&s(&["dispatch", "exit"])).as_deref(), Some("dispatch exit"));
        assert_eq!(socket_command(&s(&["eval", "hl.dsp.exit()"])).as_deref(), Some("eval hl.dsp.exit()"));
        assert_eq!(socket_command(&s(&["reload"])).as_deref(), Some("reload"));
        assert_eq!(socket_command(&s(&["keyword", "a", "b"])).as_deref(), Some("keyword a b"));
        assert_eq!(socket_command(&s(&["version"])), None);
        assert_eq!(socket_command(&[]), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join(".socket.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).expect("bind unix socket");
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 64];
            let n = conn.read(&mut buf).expect("read");
            let req = String::from_utf8_lossy(&buf[..n]);
            conn.write_all(format!("reply:{req}").as_bytes()).expect("write");
        });
        let reply = request_socket_at(&sock_path, "j/activewindow", Duration::from_secs(2)).expect("socket reply");
        assert_eq!(reply, "reply:j/activewindow");
        server.join().expect("server thread");
        let _ = path_uses_system_hyprctl();
    }

    #[test]
    fn active_window_state_snap_window_and_osk_geometry_math() {
        let (hypr, calls) = recording(vec![("activewindow", r#"{"address":"0x55a1","floating":false}"#)]);
        assert_eq!(hypr.active_window_state(), Ok(Some(("0x55a1".to_owned(), false))));
        hypr.snap_window("0x55a1", false, 10, 20, 640, 480).expect("snap tiled");
        hypr.snap_window("0x55a1", true, 30, 40, 800, 600).expect("snap floating");
        assert!(hypr.snap_window("0x55a1", true, 0, 0, 0, 400).is_err());
        assert!(hypr.snap_window("0x55a1", true, 0, 0, 400, -1).is_err());
        let rec = calls.lock().unwrap();
        assert_eq!(rec.iter().filter(|c| c.iter().any(|a| a.contains("window.float"))).count(), 1);
        assert_eq!(rec.iter().filter(|c| c.iter().any(|a| a.contains("window.resize"))).count(), 2);
        assert_eq!(rec.iter().filter(|c| c.iter().any(|a| a.contains("window.move"))).count(), 2);

        let (hypr_empty, _) = recording(vec![("activewindow", "{}")]);
        assert_eq!(hypr_empty.active_window_state(), Ok(None));

        for pos in OskStartPosition::ALL {
            assert_eq!(OskStartPosition::parse(pos.as_str()), Some(pos));
            assert_eq!(OskStartPosition::parse(&pos.label().to_uppercase()), Some(pos));
            assert_eq!(pos.is_tiled(), pos.preselect_dir().is_some());
            let r = compute_tiled_default_split_ratio(pos, 1920, 1080, 640, 320);
            assert!((0.4..=1.6).contains(&r));
        }
        assert_eq!(OskStartPosition::parse("center"), None);
        assert!((compute_tiled_default_split_ratio(OskStartPosition::Bottom, 0, 1080, 640, 320) - 1.0).abs() < 1e-6);

        let geom = WindowGeometry {
            address: "0x1".into(),
            x: 0,
            y: 700,
            width: 1920,
            height: 380,
            floating: false,
            workspace_id: 1,
        };
        assert!(is_at_tiled_position(OskStartPosition::Bottom, &geom, 0, 0, 1920, 1080));
        assert!(!is_at_tiled_position(OskStartPosition::Floating, &geom, 0, 0, 1920, 1080));
        for pos in OskStartPosition::ALL {
            let delta = compute_edge_split_ratio_delta(pos, &geom, 1920, 1080, 640, 320);
            assert!((-0.6..=0.6).contains(&delta));
        }
        assert!(compute_edge_split_ratio_delta(OskStartPosition::Right, &geom, 0, 1080, 640, 320).abs() < 1e-6);
        assert!(compute_edge_split_ratio_delta(OskStartPosition::Left, &geom, 1920, 1080, 0, 320).abs() < 1e-6);
        assert!(compute_bottom_split_ratio_delta(0, 300, 1080).abs() < 1e-6);
    }
}
