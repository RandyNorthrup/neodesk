//! The Hyprland backend: queries through `hyprctl -j`, changes through `hyprctl eval` (Lua config).
//!
//! The JSON is read with Python's conversions (`int()`, `float()`, `str()`, `bool()`), so the native backend accepts
//! and rejects exactly what the Python one did.

use std::ffi::OsStr;
use std::time::Duration;

use serde_json::{Map, Value};

use super::{Backend, CompositorError, Mode, Monitor, Window};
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

/// [`run_hyprctl`] with the program and the session's instance signature given.
///
/// # Errors
/// As [`run_hyprctl`].
pub fn run_hyprctl_with(program: &str, instance: Option<&OsStr>, args: &[String]) -> Result<String, CompositorError> {
    if instance.is_none_or(OsStr::is_empty) {
        return Err(CompositorError(format!("not running under Hyprland ({INSTANCE_VARIABLE} is not set)")));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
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
}
