//! Native Wayland Night Light (`wlr-gamma-control-unstable-v1`), replacing `hyprsunset`.
//!
//! Computes smooth 16-bit RGB gamma ramps from Kelvin colour temperature (`1500..=6500` K), applies them to every
//! connected (and hot-plugged) `wl_output` via `zwlr_gamma_control_manager_v1` over an anonymous `memfd`, and
//! resets hardware gamma cleanly by destroying the gamma controls when Night Light is disabled or outside its
//! `[start, end)` daily schedule.

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;
use std::rc::Rc;

use neodesk_core::pyrepr;
use nix::sys::memfd::{MFdFlags, memfd_create};
use serde::Deserialize;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

use crate::log;

/// Native Night Light configuration filename under `$XDG_CONFIG_HOME/neodesk/`.
pub const CONFIG_FILE: &str = "night-light.toml";
/// Minimum supported colour temperature (Kelvin).
pub const MIN_KELVIN: i64 = 1500;
/// Maximum (daylight identity) colour temperature (Kelvin).
pub const MAX_KELVIN: i64 = 6500;
/// Default night-time colour temperature (Kelvin).
pub const DEFAULT_KELVIN: i64 = 4000;
/// Default schedule start (`HH:MM`).
pub const DEFAULT_START: &str = "20:00";
/// Default schedule end (`HH:MM`).
pub const DEFAULT_END: &str = "07:00";

const MINUTES_PER_DAY: u16 = 24 * 60;
/// `wl_output` version bound: the first with `release`, which an unplugged output needs.
const OUTPUT_VERSION: u32 = wl_output::REQ_RELEASE_SINCE;
const GAMMA_MANAGER_VERSION: u32 = 1;
const HEADER: &str = "# Written by NeoDesk Settings (Display > Night light). Change it there.";

/// Night light configuration stored in `$XDG_CONFIG_HOME/neodesk/night-light.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightLightConfig {
    /// Whether Night Light is enabled.
    pub enabled: bool,
    /// Target warm colour temperature in Kelvin (`1500..=6500`).
    pub temperature: i64,
    /// Schedule start time in 24-hour `"HH:MM"` format.
    pub start: String,
    /// Schedule end time in 24-hour `"HH:MM"` format.
    pub end: String,
}

impl Default for NightLightConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            temperature: DEFAULT_KELVIN,
            start: DEFAULT_START.to_owned(),
            end: DEFAULT_END.to_owned(),
        }
    }
}

/// Parse a 24-hour `"H:MM"` or `"HH:MM"` timestamp into minutes since midnight (`0..1440`).
///
/// # Errors
/// Returns an error matching Settings' message when not `"HH:MM"` with `0..=23` and `00..=59`.
pub fn parse_hhmm(value: &str) -> Result<u16, String> {
    let bad = || format!("{} is not a time like 21:30", pyrepr::string(value));
    let Some((h_str, m_str)) = value.split_once(':') else { return Err(bad()) };
    if !(1..=2).contains(&h_str.len())
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let hours: u16 = h_str.parse().map_err(|_| bad())?;
    let minutes: u16 = m_str.parse().map_err(|_| bad())?;
    if hours > 23 || minutes > 59 {
        return Err(bad());
    }
    Ok(hours * 60 + minutes)
}

impl NightLightConfig {
    /// Validate temperature range and `"HH:MM"` schedule timestamps.
    ///
    /// # Errors
    /// Temperature is outside `1500..=6500` K or either time is not valid `"HH:MM"`.
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_KELVIN..=MAX_KELVIN).contains(&self.temperature) {
            return Err(format!("colour temperature is {MIN_KELVIN} to {MAX_KELVIN} K"));
        }
        parse_hhmm(&self.start)?;
        parse_hhmm(&self.end)?;
        Ok(())
    }

    /// Render deterministic TOML.
    #[must_use]
    pub fn render_toml(&self) -> String {
        format!(
            "{HEADER}\nenabled = {}\ntemperature = {}\nstart = \"{}\"\nend = \"{}\"\n",
            self.enabled, self.temperature, self.start, self.end
        )
    }

    /// Parse `night-light.toml` strictly (rejecting unknown keys or out-of-range values).
    ///
    /// # Errors
    /// Invalid TOML, unknown keys, or validation failure.
    pub fn parse_toml(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            #[serde(default)]
            enabled: bool,
            #[serde(default = "default_kelvin")]
            temperature: i64,
            #[serde(default = "default_start")]
            start: String,
            #[serde(default = "default_end")]
            end: String,
        }
        let raw: Raw = toml::from_str(text).map_err(|err| format!("invalid night light configuration: {err}"))?;
        let cfg = Self { enabled: raw.enabled, temperature: raw.temperature, start: raw.start, end: raw.end };
        cfg.validate()?;
        Ok(cfg)
    }

    /// Read `night-light.toml` (missing file returns [`NightLightConfig::default`]).
    ///
    /// # Errors
    /// File exists but is unreadable, non-UTF-8, or invalid TOML.
    pub fn read_file(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", path.display()))?;
                Self::parse_toml(&text)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("could not read {}: {err}", path.display())),
        }
    }

    /// Validate and atomically write `night-light.toml`.
    ///
    /// # Errors
    /// Validation fails or file cannot be written.
    pub fn write_file(path: &Path, config: &Self) -> Result<(), String> {
        config.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, config.render_toml()).map_err(|err| format!("could not write {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("could not replace {}: {err}", path.display())
        })
    }
}

const fn default_kelvin() -> i64 {
    DEFAULT_KELVIN
}

fn default_start() -> String {
    DEFAULT_START.to_owned()
}

fn default_end() -> String {
    DEFAULT_END.to_owned()
}

/// Effective target colour temperature at `now_minute` (`0..1440`), or `None` when Night Light is off / daytime.
#[must_use]
pub fn effective_kelvin(cfg: &NightLightConfig, now_minute: u16) -> Option<i64> {
    if !cfg.enabled {
        return None;
    }
    let Ok(start) = parse_hhmm(&cfg.start) else { return None };
    let Ok(end) = parse_hhmm(&cfg.end) else { return None };
    let active = match start.cmp(&end) {
        std::cmp::Ordering::Equal => true,
        std::cmp::Ordering::Less => now_minute >= start && now_minute < end,
        std::cmp::Ordering::Greater => now_minute >= start || now_minute < end,
    };
    active.then_some(cfg.temperature.clamp(MIN_KELVIN, MAX_KELVIN))
}

/// Seconds until the next `start` or `end` schedule transition (minimum `1` s; `None` if disabled or always-on).
#[must_use]
pub fn seconds_until_next_boundary(cfg: &NightLightConfig, now_minute: u16, now_second: u16) -> Option<u64> {
    if !cfg.enabled {
        return None;
    }
    let start = parse_hhmm(&cfg.start).ok()?;
    let end = parse_hhmm(&cfg.end).ok()?;
    if start == end {
        return None;
    }
    let now_sec = u64::from(now_minute.min(MINUTES_PER_DAY - 1)) * 60 + u64::from(now_second.min(59));
    let day_sec = u64::from(MINUTES_PER_DAY) * 60;
    let delta = |target_minute: u16| -> u64 {
        let target_sec = u64::from(target_minute) * 60;
        if target_sec > now_sec { target_sec - now_sec } else { day_sec - now_sec + target_sec }
    };
    Some(delta(start).min(delta(end)).max(1))
}

/// Compute normalized `(r, g, b)` channel multipliers (`0.0..=1.0`) for `kelvin` (`1500..=6500` K).
///
/// Uses Tanner Helland's blackbody approximation normalized to `(1.0, 1.0, 1.0)` at `6500 K`.
#[must_use]
#[allow(clippy::cast_precision_loss)] // kelvin in 1500..=6500 is exact in f64
pub fn kelvin_multipliers(kelvin: i64) -> (f64, f64, f64) {
    let k = kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
    if k >= MAX_KELVIN {
        return (1.0, 1.0, 1.0);
    }
    let temp = (k as f64) / 100.0;
    let g_raw = 99.470_802_586_1 * temp.ln() - 161.119_568_166_1;
    let b_raw = if temp <= 19.0 { 0.0 } else { 138.517_731_223_1 * (temp - 10.0).ln() - 305.044_792_730_7 };
    // Normalize relative to 6500 K reference so 6500 K transitions smoothly to (1.0, 1.0, 1.0).
    let g_ref = 99.470_802_586_1 * 65.0_f64.ln() - 161.119_568_166_1;
    let b_ref = 138.517_731_223_1 * 55.0_f64.ln() - 305.044_792_730_7;
    let g = (g_raw / g_ref).clamp(0.0, 1.0);
    let b = (b_raw / b_ref).clamp(0.0, 1.0);
    (1.0, g, b)
}

/// Build the native-endian 16-bit RGB gamma LUT payload (`[R..., G..., B...]`, `size * 6` bytes) for
/// `zwlr_gamma_control_v1::set_gamma`.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn build_gamma_lut(size: usize, kelvin: i64) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let (mr, mg, mb) = kelvin_multipliers(kelvin);
    let denom = (size.saturating_sub(1)).max(1) as f64;
    let mut bytes = Vec::with_capacity(size * 6);
    for mult in [mr, mg, mb] {
        for i in 0..size {
            let linear = (i as f64) / denom;
            let sample = (linear * mult * f64::from(u16::MAX)).round().clamp(0.0, f64::from(u16::MAX)) as u16;
            bytes.extend_from_slice(&sample.to_ne_bytes());
        }
    }
    bytes
}

/// Wayland `wlr-gamma-control-unstable-v1` client applying Night Light across all outputs.
#[derive(Clone)]
pub struct WaylandGamma(Rc<GammaInner>);

struct GammaInner {
    wayland: RefCell<Option<(Connection, EventQueue<GammaState>)>>,
    state: RefCell<GammaState>,
    watch: RefCell<Option<glib::SourceId>>,
}

#[derive(Default)]
struct GammaState {
    manager: Option<ZwlrGammaControlManagerV1>,
    outputs: Vec<OutputGamma>,
    target_kelvin: Option<i64>,
}

struct OutputGamma {
    global: u32,
    proxy: wl_output::WlOutput,
    control: Option<ZwlrGammaControlV1>,
    gamma_size: Option<usize>,
}

impl GammaState {
    fn sync_controls(&mut self, handle: &QueueHandle<Self>) {
        if let Some(kelvin) = self.target_kelvin {
            let Some(manager) = self.manager.clone() else { return };
            for out in &mut self.outputs {
                if out.control.is_none() {
                    out.gamma_size = None;
                    out.control = Some(manager.get_gamma_control(&out.proxy, handle, out.global));
                } else if let (Some(control), Some(size)) = (&out.control, out.gamma_size) {
                    apply_lut(control, size, kelvin);
                }
            }
        } else {
            for out in &mut self.outputs {
                if let Some(control) = out.control.take() {
                    control.destroy();
                }
                out.gamma_size = None;
            }
        }
    }
}

fn apply_lut(control: &ZwlrGammaControlV1, size: usize, kelvin: i64) {
    let payload = build_gamma_lut(size, kelvin);
    if payload.is_empty() {
        return;
    }
    let Ok(fd) = memfd_create("neodesk-gamma-lut", MFdFlags::MFD_CLOEXEC) else {
        log::warn("night light could not allocate gamma LUT memfd");
        return;
    };
    let mut file = fs::File::from(fd);
    if let Err(err) = file.write_all(&payload) {
        log::warn(&format!("night light could not write gamma LUT: {err}"));
        return;
    }
    control.set_gamma(file.as_fd());
}

impl WaylandGamma {
    /// Connect to `WAYLAND_DISPLAY`, bind outputs & `zwlr_gamma_control_manager_v1`, and watch on the GLib loop.
    #[must_use]
    pub fn connect() -> Self {
        let client = Self(Rc::new(GammaInner {
            wayland: RefCell::new(None),
            state: RefCell::new(GammaState::default()),
            watch: RefCell::new(None),
        }));
        client.start();
        client
    }

    /// Apply `Some(kelvin)` to all outputs, or `None` to restore hardware identity gamma.
    pub fn set_temperature(&self, kelvin: Option<i64>) {
        let mut wayland = self.0.wayland.borrow_mut();
        let Some((connection, queue)) = wayland.as_mut() else { return };
        let mut state = self.0.state.borrow_mut();
        state.target_kelvin = kelvin;
        state.sync_controls(&queue.handle());
        if let Err(err) = connection.flush() {
            log::warn(&format!("night light could not flush Wayland gamma state: {err}"));
        }
    }

    fn start(&self) {
        let made = Connection::connect_to_env().map_err(|err| err.to_string()).and_then(|connection| {
            let mut queue = connection.new_event_queue::<GammaState>();
            connection.display().get_registry(&queue.handle(), ());
            let mut state = self.0.state.borrow_mut();
            queue.roundtrip(&mut *state).map_err(|err| err.to_string())?;
            Ok((connection, queue))
        });
        let (connection, queue) = match made {
            Ok(made) => made,
            Err(problem) => {
                log::warn(&format!("night light could not connect to Wayland: {problem}"));
                return;
            }
        };
        let fd = connection.as_fd().as_raw_fd();
        self.0.wayland.replace(Some((connection, queue)));
        let weak = Rc::downgrade(&self.0);
        let condition = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
        let source = glib_unix::unix_fd_add_local(fd, condition, move |_, condition| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            Self(inner).read(condition)
        });
        self.0.watch.replace(Some(source));
    }

    fn read(&self, condition: glib::IOCondition) -> glib::ControlFlow {
        let going = {
            let mut wayland = self.0.wayland.borrow_mut();
            let Some((connection, queue)) = wayland.as_mut() else { return glib::ControlFlow::Break };
            let mut state = self.0.state.borrow_mut();
            let read = queue.prepare_read().map_or(Ok(0), wayland_client::backend::ReadEventsGuard::read);
            let read = match read {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(0),
                other => other,
            };
            let dispatched = read.and_then(|_| {
                queue.dispatch_pending(&mut *state).map_err(|err| match err {
                    wayland_client::DispatchError::Backend(backend) => backend,
                    wayland_client::DispatchError::BadMessage { .. } => {
                        WaylandError::Io(std::io::Error::other(err.to_string()))
                    }
                })
            });
            let flushed = dispatched.and_then(|_| match connection.flush() {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                other => other,
            });
            match flushed {
                Ok(()) if !condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) => true,
                Ok(()) => false,
                Err(problem) => {
                    log::warn(&format!("night light lost its Wayland connection: {problem}"));
                    false
                }
            }
        };
        if !going {
            self.0.wayland.replace(None);
            self.0.watch.replace(None);
        }
        if going { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for GammaState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_output" => {
                    let proxy = registry.bind(name, version.min(OUTPUT_VERSION), handle, ());
                    state.outputs.push(OutputGamma { global: name, proxy, control: None, gamma_size: None });
                    state.sync_controls(handle);
                }
                "zwlr_gamma_control_manager_v1" if state.manager.is_none() => {
                    state.manager = Some(registry.bind(name, version.min(GAMMA_MANAGER_VERSION), handle, ()));
                    state.sync_controls(handle);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(idx) = state.outputs.iter().position(|o| o.global == name) {
                    let out = state.outputs.remove(idx);
                    if let Some(control) = out.control {
                        control.destroy();
                    }
                    // An output bound below version 3 has no `release`; the protocol only lets it be dropped.
                    if out.proxy.version() >= wl_output::REQ_RELEASE_SINCE {
                        out.proxy.release();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for GammaState {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for GammaState {
    fn event(
        _: &mut Self,
        _: &ZwlrGammaControlManagerV1,
        _: <ZwlrGammaControlManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for GammaState {
    fn event(
        state: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.outputs.iter_mut().find(|o| o.global == *global) else { return };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                let len = usize::try_from(size).unwrap_or(0);
                out.gamma_size = Some(len);
                if let Some(kelvin) = state.target_kelvin {
                    apply_lut(control, len, kelvin);
                }
            }
            zwlr_gamma_control_v1::Event::Failed => {
                log::warn("night light gamma control failed for an output (another client may control gamma)");
                out.control = None;
                out.gamma_size = None;
                control.destroy();
            }
            _ => {}
        }
    }
}

/// Default twilight smooth-transition duration in minutes.
pub const DEFAULT_RAMP_MINUTES: u16 = 30;

/// Compute local `(sunrise_min, sunset_min)` (`0..1440`) using offline NOAA solar equations.
///
/// Returns `None` during polar day/night where the sun never crosses `-0.833°` solar zenith.
#[must_use]
pub fn solar_schedule_minutes(
    day_of_year: u16,
    lat_deg: f64,
    lon_deg: f64,
    tz_offset_hours: f64,
) -> Option<(u16, u16)> {
    let day = f64::from(day_of_year.clamp(1, 366));
    let gamma = 2.0 * std::f64::consts::PI / 365.0 * (day - 1.0);
    let eqtime = 229.18
        * (0.000_075 + 0.001_868 * gamma.cos()
            - 0.032_077 * gamma.sin()
            - 0.014_615 * (2.0 * gamma).cos()
            - 0.040_849 * (2.0 * gamma).sin());
    let decl = 0.006_918 - 0.399_912 * gamma.cos() + 0.070_257 * gamma.sin() - 0.006_758 * (2.0 * gamma).cos()
        + 0.000_907 * (2.0 * gamma).sin()
        - 0.002_697 * (3.0 * gamma).cos()
        + 0.001_48 * (3.0 * gamma).sin();
    let lat = lat_deg.clamp(-89.9, 89.9).to_radians();
    let zenith = 90.833_f64.to_radians();
    let cos_ha = zenith.cos() / (lat.cos() * decl.cos()) - lat.tan() * decl.tan();
    if !(-1.0..=1.0).contains(&cos_ha) {
        return None;
    }
    let ha_deg = cos_ha.acos().to_degrees();
    let solar_noon = 720.0 - 4.0 * lon_deg - eqtime + tz_offset_hours * 60.0;
    let wrap = |m: f64| -> u16 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // wrapped to 0..1440
        let v = m.rem_euclid(f64::from(MINUTES_PER_DAY)).round() as u16;
        v % MINUTES_PER_DAY
    };
    Some((wrap(solar_noon - 4.0 * ha_deg), wrap(solar_noon + 4.0 * ha_deg)))
}

/// Format minutes since midnight (`0..1440`) as `"HH:MM"`.
#[must_use]
pub fn format_hhmm(minutes: u16) -> String {
    let m = minutes % MINUTES_PER_DAY;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Compute smooth twilight-ramped Kelvin temperature (`MAX_KELVIN` during day, easing smoothly into `night_kelvin`
/// over `ramp_minutes` after `start_min` and easing back to `MAX_KELVIN` over `ramp_minutes` before `end_min`).
#[must_use]
pub fn effective_kelvin_smooth(
    now_min: u16,
    start_min: u16,
    end_min: u16,
    night_kelvin: i64,
    ramp_minutes: u16,
) -> Option<i64> {
    let target = night_kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
    if start_min == end_min {
        return Some(target);
    }
    let span = (end_min + MINUTES_PER_DAY - start_min) % MINUTES_PER_DAY;
    let elapsed = (now_min + MINUTES_PER_DAY - start_min) % MINUTES_PER_DAY;
    if elapsed >= span {
        return None;
    }
    let ramp = ramp_minutes.min(span / 2);
    if ramp == 0 {
        return Some(target);
    }
    let factor = if elapsed < ramp {
        f64::from(elapsed) / f64::from(ramp)
    } else if span - elapsed < ramp {
        f64::from(span - elapsed) / f64::from(ramp)
    } else {
        1.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // kelvin in 1500..=6500
    let k = (MAX_KELVIN as f64 - factor * (MAX_KELVIN - target) as f64).round() as i64;
    Some(k.clamp(MIN_KELVIN, MAX_KELVIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip_and_validation() {
        let cfg =
            NightLightConfig { enabled: true, temperature: 3500, start: "20:30".to_owned(), end: "06:45".to_owned() };
        assert_eq!(NightLightConfig::parse_toml(&cfg.render_toml()), Ok(cfg.clone()));

        assert!(NightLightConfig { temperature: MIN_KELVIN - 1, ..cfg.clone() }.validate().is_err());
        assert!(NightLightConfig { temperature: MAX_KELVIN + 1, ..cfg.clone() }.validate().is_err());
        assert!(NightLightConfig { start: "24:00".to_owned(), ..cfg.clone() }.validate().is_err());
        assert!(NightLightConfig { end: "12:60".to_owned(), ..cfg }.validate().is_err());
        assert!(NightLightConfig::parse_toml("extra = 1\n").is_err());
    }

    #[test]
    fn overnight_and_same_day_schedules_evaluate_correctly() {
        let overnight =
            NightLightConfig { enabled: true, temperature: 4000, start: "20:00".to_owned(), end: "07:00".to_owned() };
        assert_eq!(effective_kelvin(&overnight, 19 * 60 + 59), None);
        assert_eq!(effective_kelvin(&overnight, 20 * 60), Some(4000));
        assert_eq!(effective_kelvin(&overnight, 2 * 60), Some(4000));
        assert_eq!(effective_kelvin(&overnight, 6 * 60 + 59), Some(4000));
        assert_eq!(effective_kelvin(&overnight, 7 * 60), None);

        let disabled = NightLightConfig { enabled: false, ..overnight.clone() };
        assert_eq!(effective_kelvin(&disabled, 22 * 60), None);

        let same_day =
            NightLightConfig { enabled: true, temperature: 3200, start: "09:00".to_owned(), end: "17:00".to_owned() };
        assert_eq!(effective_kelvin(&same_day, 8 * 60 + 59), None);
        assert_eq!(effective_kelvin(&same_day, 12 * 60), Some(3200));
        assert_eq!(effective_kelvin(&same_day, 17 * 60), None);

        let always =
            NightLightConfig { enabled: true, temperature: 3000, start: "20:00".to_owned(), end: "20:00".to_owned() };
        assert_eq!(effective_kelvin(&always, 12 * 60), Some(3000));
        assert_eq!(seconds_until_next_boundary(&always, 12 * 60, 0), None);
        assert_eq!(seconds_until_next_boundary(&overnight, 19 * 60 + 59, 30), Some(30));
    }

    #[test]
    fn warm_kelvin_reduces_blue_more_than_green_and_6500_is_identity() {
        let (r65, g65, b65) = kelvin_multipliers(6500);
        assert!((r65 - 1.0).abs() < 1e-6 && (g65 - 1.0).abs() < 1e-6 && (b65 - 1.0).abs() < 1e-6);

        let (r30, g30, b30) = kelvin_multipliers(3000);
        assert!((r30 - 1.0).abs() < 1e-6);
        assert!(g30 < 0.9 && g30 > 0.6);
        assert!(b30 < g30 && b30 < 0.5);

        let lut = build_gamma_lut(256, 3000);
        assert_eq!(lut.len(), 256 * 6);
        let sample = |ch: usize, idx: usize| {
            let off = (ch * 256 + idx) * 2;
            u16::from_ne_bytes([lut[off], lut[off + 1]])
        };
        assert_eq!(sample(0, 0), 0);
        assert_eq!(sample(0, 255), u16::MAX);
        assert!(sample(1, 255) < sample(0, 255));
        assert!(sample(2, 255) < sample(1, 255));
    }

    #[test]
    fn solar_schedule_and_smooth_twilight_ramp_behave_accurately() {
        // Spring equinox near San Francisco (37.77 N, -122.42 W, UTC-7 PDT): sunrise ~07:10, sunset ~19:20.
        let (sunrise, sunset) = solar_schedule_minutes(80, 37.77, -122.42, -7.0).expect("equinox solar times");
        assert!((6 * 60 + 30..=7 * 60 + 45).contains(&sunrise), "sunrise={}", format_hhmm(sunrise));
        assert!((18 * 60 + 45..=19 * 60 + 55).contains(&sunset), "sunset={}", format_hhmm(sunset));

        // Smooth 30-min twilight ramp into 3500K from 20:00 to 07:00.
        assert_eq!(effective_kelvin_smooth(19 * 60 + 59, 20 * 60, 7 * 60, 3500, 30), None);
        assert_eq!(effective_kelvin_smooth(20 * 60, 20 * 60, 7 * 60, 3500, 30), Some(6500));
        assert_eq!(effective_kelvin_smooth(20 * 60 + 15, 20 * 60, 7 * 60, 3500, 30), Some(5000));
        assert_eq!(effective_kelvin_smooth(22 * 60, 20 * 60, 7 * 60, 3500, 30), Some(3500));
        assert_eq!(effective_kelvin_smooth(6 * 60 + 45, 20 * 60, 7 * 60, 3500, 30), Some(5000));
        assert_eq!(effective_kelvin_smooth(7 * 60, 20 * 60, 7 * 60, 3500, 30), None);
    }
}
