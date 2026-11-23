//! Sound through PipeWire: devices, volumes, mute, balance, profiles, per-app volume, priority and an input meter
//! (`neodesk.settings.backends.sound`).
//!
//! State is read from one `pw-dump` snapshot (JSON) per refresh; changes go through `wpctl` (volume, mute, default
//! device, profile) and `pactl` (per-channel volume for balance, which wpctl cannot set). Volumes are shown on the
//! same cubic scale as wpctl and pactl: 100 % is the device's nominal level.

use std::cell::RefCell;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use neodesk_core::{pyjson, pyvalue};
use serde_json::Value;
use wait_timeout::ChildExt;

use crate::settings::controls::{Level, Res, SettingError, round_to};
use crate::settings::tools::{self, Runner};

/// 150 %, as far as GNOME and KDE let a slider go.
pub const MAX_VOLUME: f64 = 1.5;
/// An output.
pub const OUTPUT: &str = "Audio/Sink";
/// An input.
pub const INPUT: &str = "Audio/Source";
/// An app playing sound.
pub const APP_STREAM: &str = "Stream/Output/Audio";
/// The default-device metadata keys, by kind.
pub const DEFAULT_KEYS: [(&str, &str); 2] = [(OUTPUT, "default.audio.sink"), (INPUT, "default.audio.source")];
/// WirePlumber rules NeoDesk owns.
pub const PRIORITY_FILE: &str = "51-neodesk-priority.conf";
/// Above WirePlumber's own device priorities (at most ~1100).
pub const PRIORITY_BASE: i64 = 2000;
/// Between two preferred devices.
pub const PRIORITY_STEP: i64 = 10;
/// The order line's start.
pub const ORDER_MARKER: &str = "# neodesk-order: ";
/// The meter's sample rate.
pub const METER_RATE: u32 = 16_000;
/// How long the meter's recorder has to stop.
pub const METER_STOP: Duration = Duration::from_secs(5);
/// 50 ms of 16-bit mono.
pub const METER_CHUNK_BYTES: usize = 1_600;
/// The loudest 16-bit sample.
pub const SAMPLE_MAX: f64 = 32_768.0;
/// The `pactl subscribe` events that change what the Sound page shows.
pub const WATCHED: [&str; 5] = [" on sink", " on source", " on sink-input", " on card", " on server"];
/// What a pw-dump that cannot be read says.
pub const UNREADABLE: &str = "PipeWire returned something unreadable";
const STEREO: usize = 2;
const PERCENT: f64 = 100.0;

/// An output (sink) or input (source).
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// Its node id.
    pub id: i64,
    /// `node.name`, stable across restarts.
    pub name: String,
    /// What people read.
    pub description: String,
    /// [`OUTPUT`] or [`INPUT`].
    pub kind: String,
    /// Linear per-channel volumes.
    pub channels: Vec<f64>,
    /// Muted.
    pub muted: bool,
    /// The default of its kind.
    pub default: bool,
    /// Its card's id.
    pub card: Option<i64>,
}

/// Python's `round(x)`: to the nearest whole number, a tie to the even one.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // volumes in percent
pub fn py_round(value: f64) -> i64 {
    value.round_ties_even() as i64
}

fn cubic(channels: &[f64]) -> f64 {
    channels
        .iter()
        .copied()
        .fold(None, |best: Option<f64>, c| Some(best.map_or(c, |b| if c > b { c } else { b })))
        .unwrap_or(0.0)
        .cbrt()
}

impl Device {
    /// The loudest channel on the cubic scale wpctl shows (1.0 = 100 %).
    #[must_use]
    pub fn volume(&self) -> f64 {
        round_to(cubic(&self.channels), 2)
    }

    /// -1 (all left) to 1 (all right); 0 for mono or centred.
    #[must_use]
    pub fn balance(&self) -> f64 {
        let [left, right] = self.channels[..] else { return 0.0 };
        let (left, right) = (left.cbrt(), right.cbrt());
        let loudest = if right > left { right } else { left };
        if loudest == 0.0 { 0.0 } else { round_to((right - left) / loudest, 2) }
    }
}

/// An app playing sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    /// Its node id.
    pub id: i64,
    /// The app's name.
    pub app: String,
    /// Its volume (cubic, 1.0 = 100 %).
    pub volume: f64,
    /// Muted.
    pub muted: bool,
}

/// One profile of a card (e.g. `HiFi`, `a2dp-sink-aac`, `headset-head-unit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its index.
    pub index: i64,
    /// Its name.
    pub name: String,
    /// What people read.
    pub description: String,
    /// It can be used now.
    pub available: bool,
}

/// A sound card or Bluetooth audio device and its profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Its device id.
    pub id: i64,
    /// What people read.
    pub description: String,
    /// A Bluetooth device.
    pub bluetooth: bool,
    /// Its profiles.
    pub profiles: Vec<Profile>,
    /// The active profile's index.
    pub active: Option<i64>,
}

/// Everything the Sound page shows, from one pw-dump.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// Outputs and inputs.
    pub devices: Vec<Device>,
    /// Apps playing sound, by name.
    pub streams: Vec<Stream>,
    /// Cards.
    pub cards: Vec<Card>,
}

fn unreadable() -> SettingError {
    SettingError::new(UNREADABLE)
}

fn object(value: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// `info.props` (empty when missing).
fn props(obj: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    object(object(obj.get("info")).and_then(|i| i.get("props"))).cloned().unwrap_or_default()
}

/// `info.params[name]`'s dictionaries.
fn params<'a>(obj: &'a serde_json::Map<String, Value>, name: &str) -> Vec<&'a serde_json::Map<String, Value>> {
    object(object(obj.get("info")).and_then(|i| i.get("params")))
        .and_then(|p| p.get(name))
        .and_then(Value::as_array)
        .map(|found| found.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// Python's `isinstance(value, int)` (a bool is one) as the integer.
fn py_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(n) if !n.is_f64() => n.as_i64().or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        _ => None,
    }
}

/// `str(d.get(key, ""))`.
fn text(map: &serde_json::Map<String, Value>, key: &str) -> String {
    map.get(key).map(pyvalue::to_str).unwrap_or_default()
}

/// `str(d.get(key) or fallback)`.
fn text_or(map: &serde_json::Map<String, Value>, key: &str, fallback: &str) -> String {
    match map.get(key) {
        Some(value) if pyvalue::truthy(value) => pyvalue::to_str(value),
        _ => fallback.to_owned(),
    }
}

fn truthy(map: &serde_json::Map<String, Value>, key: &str) -> bool {
    map.get(key).is_some_and(pyvalue::truthy)
}

/// The first `Props` param with channel volumes: (volumes, muted).
fn volumes(obj: &serde_json::Map<String, Value>) -> (Vec<f64>, bool) {
    for props in params(obj, "Props") {
        if let Some(channels) = props.get("channelVolumes").and_then(Value::as_array) {
            let found = channels
                .iter()
                .filter_map(|c| match c {
                    Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
                    Value::Number(n) => n.as_f64(),
                    _ => None,
                })
                .collect();
            return (found, truthy(props, "mute"));
        }
    }
    (Vec::new(), false)
}

/// The `default` metadata: key → node name.
fn defaults(objects: &[&serde_json::Map<String, Value>]) -> Res<Vec<(String, String)>> {
    for obj in objects {
        let Some(props) = object(obj.get("props")) else { continue };
        if !text(obj, "type").ends_with("Metadata") {
            continue;
        }
        if props.get("metadata.name").and_then(Value::as_str) != Some("default") {
            continue;
        }
        let mut found: Vec<(String, String)> = Vec::new();
        for entry in obj.get("metadata").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            let value = object(Some(entry)).and_then(|e| object(e.get("value")));
            if let Some(name) = value.and_then(|v| v.get("name")).and_then(Value::as_str) {
                let key = object(Some(entry)).and_then(|e| e.get("key")).ok_or_else(unreadable)?;
                let key = pyvalue::to_str(key);
                found.retain(|(k, _)| *k != key);
                found.push((key, name.to_owned()));
            }
        }
        return Ok(found);
    }
    Ok(Vec::new())
}

fn profiles(obj: &serde_json::Map<String, Value>) -> Vec<Profile> {
    params(obj, "EnumProfile")
        .into_iter()
        .filter_map(|param| {
            let index = py_int(param.get("index"))?;
            let name = text(param, "name");
            Some(Profile {
                index,
                description: text_or(param, "description", &name),
                available: param.get("available").and_then(Value::as_str) != Some("no"),
                name,
            })
        })
        .collect()
}

fn id_of(obj: &serde_json::Map<String, Value>) -> Res<i64> {
    pyvalue::to_int(obj.get("id").ok_or_else(unreadable)?).map_err(|_| unreadable())
}

/// The devices, app streams and cards in `pw-dump` output.
///
/// # Errors
/// It is not JSON, not a list, or an object lacks what every PipeWire object has (an id; a key for metadata).
pub fn parse(dump: &str) -> Res<Snapshot> {
    let decoded: Value = serde_json::from_str(dump).map_err(|_| unreadable())?;
    let Some(list) = decoded.as_array() else { return Err(unreadable()) };
    let objects: Vec<&serde_json::Map<String, Value>> = list.iter().filter_map(Value::as_object).collect();
    let defaults = defaults(&objects)?;
    let mut snapshot = Snapshot::default();
    for obj in objects {
        let kind_text = text(obj, "type");
        let kind = kind_text.rsplit(':').next().unwrap_or_default();
        let props = props(obj);
        let media = text(&props, "media.class");
        if kind == "Node"
            && let Some((_, key)) = DEFAULT_KEYS.iter().find(|(m, _)| *m == media)
        {
            let (channels, muted) = volumes(obj);
            let name = text(&props, "node.name");
            snapshot.devices.push(Device {
                id: id_of(obj)?,
                description: text_or(&props, "node.description", &name),
                kind: media.clone(),
                channels,
                muted,
                default: defaults.iter().any(|(k, v)| k == key && *v == name),
                card: py_int(props.get("device.id")),
                name,
            });
        } else if kind == "Node" && media == APP_STREAM {
            let (channels, muted) = volumes(obj);
            let app = match (props.get("application.name"), props.get("node.name")) {
                (Some(app), _) if pyvalue::truthy(app) => pyvalue::to_str(app),
                (_, Some(node)) if pyvalue::truthy(node) => pyvalue::to_str(node),
                _ => "Unknown app".to_owned(),
            };
            snapshot.streams.push(Stream { id: id_of(obj)?, app, volume: round_to(cubic(&channels), 2), muted });
        } else if kind == "Device" && media == "Audio/Device" {
            let active = params(obj, "Profile").first().and_then(|p| py_int(p.get("index")));
            let description = match props.get("device.description") {
                Some(d) if pyvalue::truthy(d) => pyvalue::to_str(d),
                _ => text(&props, "device.name"),
            };
            snapshot.cards.push(Card {
                id: id_of(obj)?,
                description,
                bluetooth: props.get("device.api").and_then(Value::as_str) == Some("bluez5"),
                profiles: profiles(obj),
                active,
            });
        }
    }
    snapshot.streams.sort_by_key(|s| s.app.to_lowercase());
    Ok(snapshot)
}

fn check_volume(volume: f64) -> Res<f64> {
    if !(0.0..=MAX_VOLUME).contains(&volume) {
        return Err(SettingError(format!("volume is 0 to {} %", py_round(MAX_VOLUME * PERCENT))));
    }
    Ok(volume)
}

/// Python's `str.splitlines()` (every line boundary Python knows).
fn python_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if matches!(
            c,
            '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(&text[start..at]);
            let mut end = at + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// The preference order an order line holds (`priority()` reading a file's text).
#[must_use]
pub fn order_from(text: &str) -> Vec<String> {
    let Some(line) = python_lines(text).into_iter().find(|line| line.starts_with(ORDER_MARKER)) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&line[ORDER_MARKER.len()..]) {
        Ok(Value::Array(names)) => names.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

/// The WirePlumber rules file that prefers `names` in this order (byte for byte the Python page's).
#[must_use]
pub fn priority_text(names: &[String]) -> String {
    let rules: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(position, name)| {
            let weight = PRIORITY_BASE - i64::try_from(position).unwrap_or(i64::MAX / PRIORITY_STEP) * PRIORITY_STEP;
            format!(
                "  {{ matches = [ {{ node.name = {} }} ]\n    actions = {{ update-props = {{ priority.session = \
                 {weight}, priority.driver = {weight} }} }} }}",
                pyjson::string(name)
            )
        })
        .collect();
    let order = Value::Array(names.iter().map(|n| Value::String(n.clone())).collect());
    format!(
        "# Written by NeoDesk Settings (Sound > Device priority). Do not edit: change the order in Settings.\n\
         {ORDER_MARKER}{}\nmonitor.alsa.rules = [\n{}\n]\nmonitor.bluez.rules = [\n{}\n]\n",
        pyjson::dumps(&order, pyjson::Style::default()),
        rules.join("\n"),
        rules.join("\n")
    )
}

/// The `pactl` call that sets a stereo device's balance (`set_balance`).
///
/// # Errors
/// Out of range, or not a stereo device.
pub fn balance_command(device: &Device, balance: f64) -> Res<Vec<String>> {
    if !(-1.0..=1.0).contains(&balance) {
        return Err(SettingError::new("balance is -1 (left) to 1 (right)"));
    }
    if device.channels.len() != STEREO {
        return Err(SettingError(format!("{} is not a stereo device", device.description)));
    }
    let left = device.volume() * (1.0 - balance).min(1.0);
    let right = device.volume() * (1.0 + balance).min(1.0);
    let command = if device.kind == OUTPUT { "set-sink-volume" } else { "set-source-volume" };
    Ok(vec![
        "pactl".to_owned(),
        command.to_owned(),
        device.name.clone(),
        format!("{}%", py_round(left * PERCENT)),
        format!("{}%", py_round(right * PERCENT)),
    ])
}

/// PipeWire for Settings.
pub struct Sound {
    config_home: PathBuf,
    run: Runner,
}

impl Sound {
    /// `run` executes tools (tests pass a recorder); the priority rules go under `config_home`.
    #[must_use]
    pub fn new(config_home: &Path, run: Runner) -> Self {
        Self { config_home: config_home.to_owned(), run }
    }

    fn run(&self, args: &[&str]) -> Res<String> {
        (self.run)(args)
    }

    /// The current state.
    ///
    /// # Errors
    /// pw-dump failed or printed something unreadable.
    pub fn snapshot(&self) -> Res<Snapshot> {
        parse(&self.run(&["pw-dump"])?)
    }

    /// Make a device the default output or input.
    ///
    /// # Errors
    /// wpctl failed.
    pub fn set_default(&self, device_id: i64) -> Res<()> {
        self.run(&["wpctl", "set-default", &device_id.to_string()]).map(|_| ())
    }

    /// Set a device's or app's volume (1.0 = 100 %), keeping its balance.
    ///
    /// # Errors
    /// Out of range, or wpctl failed.
    pub fn set_volume(&self, node_id: i64, volume: f64) -> Res<()> {
        let volume = format!("{:.2}", check_volume(volume)?);
        self.run(&["wpctl", "set-volume", &node_id.to_string(), &volume]).map(|_| ())
    }

    /// Mute or unmute a device or app.
    ///
    /// # Errors
    /// wpctl failed.
    pub fn set_mute(&self, node_id: i64, muted: bool) -> Res<()> {
        self.run(&["wpctl", "set-mute", &node_id.to_string(), if muted { "1" } else { "0" }]).map(|_| ())
    }

    /// Shift a stereo device's volume left (-1) or right (1) without changing its loudness.
    ///
    /// # Errors
    /// Out of range, not stereo, or pactl failed.
    pub fn set_balance(&self, device: &Device, balance: f64) -> Res<()> {
        let command = balance_command(device, balance)?;
        let args: Vec<&str> = command.iter().map(String::as_str).collect();
        self.run(&args).map(|_| ())
    }

    /// Switch a card or Bluetooth device to one of its profiles.
    ///
    /// # Errors
    /// The profile is gone or not available, or wpctl failed.
    pub fn set_profile(&self, card_id: i64, index: i64) -> Res<()> {
        let snapshot = self.snapshot()?;
        let card = snapshot.cards.iter().find(|c| c.id == card_id);
        let Some(profile) = card.and_then(|c| c.profiles.iter().find(|p| p.index == index)) else {
            return Err(SettingError::new("that profile no longer exists"));
        };
        if !profile.available {
            return Err(SettingError::new("that profile is not available right now (is the device connected?)"));
        }
        self.run(&["wpctl", "set-profile", &card_id.to_string(), &index.to_string()]).map(|_| ())
    }

    /// WirePlumber rules NeoDesk owns.
    #[must_use]
    pub fn priority_path(&self) -> PathBuf {
        self.config_home.join("wireplumber").join("wireplumber.conf.d").join(PRIORITY_FILE)
    }

    /// Device names in the order the user prefers them (first = default when connected).
    #[must_use]
    pub fn priority(&self) -> Vec<String> {
        let Ok(bytes) = std::fs::read(self.priority_path()) else { return Vec::new() };
        String::from_utf8(bytes).map(|text| order_from(&text)).unwrap_or_default()
    }

    /// Prefer devices in this order; WirePlumber is restarted so it applies now (sound blips once).
    ///
    /// # Errors
    /// The rules cannot be written, or systemctl failed.
    pub fn set_priority(&self, names: &[String]) -> Res<String> {
        let path = self.priority_path();
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| neodesk_core::paths::write_atomic(&path, &priority_text(names)));
        written.map_err(|err| {
            SettingError(format!("{} cannot be written: {}", path.display(), neodesk_core::config::strerror(&err)))
        })?;
        self.run(&["systemctl", "--user", "restart", "wireplumber.service"])?;
        Ok("Device priority saved".to_owned())
    }
}

/// The input level, measured while the Sound page is on screen (tests pass a fake).
pub trait InputMeter {
    /// Where the level is (0 to 1).
    fn level(&self) -> Level;
    /// Start listening to `target` (a node name; "": the default input).
    fn start(&self, target: &str);
    /// Stop listening.
    fn stop(&self);
}

/// The input level, read from `pw-record` while the Sound page is open: the peak of the last 50 ms.
pub struct Meter {
    program: String,
    stop_within: Duration,
    level: Level,
    process: RefCell<Option<Child>>,
}

impl Default for Meter {
    fn default() -> Self {
        Self::new("pw-record", METER_STOP)
    }
}

impl Meter {
    /// A meter recording with `program` (a name looked up on `PATH`, or a path), which has `stop_within` to stop
    /// when asked (tests pass their own).
    #[must_use]
    pub fn new(program: &str, stop_within: Duration) -> Self {
        Self { program: program.to_owned(), stop_within, level: Level::default(), process: RefCell::new(None) }
    }
}

/// The peak of 16-bit native-endian samples, 0 to 1 (None without a whole sample).
#[must_use]
pub fn peak(samples: &[u8]) -> Option<f64> {
    let (pairs, _odd) = samples.as_chunks::<2>();
    pairs
        .iter()
        .map(|pair| f64::from(i16::from_ne_bytes(*pair)).abs())
        .fold(None, |best: Option<f64>, s| Some(best.map_or(s, |b| b.max(s))))
        .map(|loudest| (loudest / SAMPLE_MAX).min(1.0))
}

fn read_levels(mut stream: std::process::ChildStdout, level: &Level) {
    let mut carry: Vec<u8> = Vec::new(); // a sample split between two reads
    let mut chunk = vec![0_u8; METER_CHUNK_BYTES];
    while let Ok(read) = stream.read(&mut chunk) {
        if read == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..read]);
        let whole = carry.len() - carry.len() % 2;
        if let Some(loudest) = peak(&carry[..whole]) {
            level.set(loudest);
        }
        carry.drain(..whole);
    }
    level.set(0.0);
}

impl InputMeter for Meter {
    fn level(&self) -> Level {
        self.level.clone()
    }

    fn start(&self, target: &str) {
        self.stop();
        let Some(tool) = tools::which(&self.program) else { return };
        let mut command = Command::new(tool);
        command.args(["--rate", &METER_RATE.to_string(), "--channels", "1", "--format", "s16"]);
        if !target.is_empty() {
            command.args(["--target", target]);
        }
        command.arg("-").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let Ok(mut child) = command.spawn() else { return };
        if let Some(stream) = child.stdout.take() {
            let level = self.level.clone();
            let _ =
                std::thread::Builder::new().name("neodesk-meter".to_owned()).spawn(move || read_levels(stream, &level));
        }
        self.process.replace(Some(child));
    }

    fn stop(&self) {
        if let Some(mut child) = self.process.take() {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap_or(0)),
                nix::sys::signal::Signal::SIGTERM,
            );
            if !matches!(child.wait_timeout(self.stop_within), Ok(Some(_))) {
                let _ = child.kill(); // it did not stop: the Python meter raised here
                let _ = child.wait();
            }
        }
        self.level.set(0.0);
    }
}

/// Calls `changed` when PipeWire's devices, volumes or streams change (`pactl subscribe`, read asynchronously).
pub struct Watch {
    process: Option<gio::Subprocess>,
}

impl Watch {
    /// Start following PipeWire; does nothing when pactl is missing.
    #[must_use]
    pub fn new(changed: Rc<dyn Fn()>) -> Self {
        Self::following("pactl", changed)
    }

    /// Follow `pactl` (a name looked up on `PATH`, or a path: tests pass their own).
    #[must_use]
    pub fn following(pactl: &str, changed: Rc<dyn Fn()>) -> Self {
        let process = tools::follow_lines(&[pactl, "subscribe"], move |line| {
            if WATCHED.iter().any(|kind| line.contains(kind)) {
                changed();
            }
        });
        Self { process }
    }

    /// Whether it follows PipeWire (pactl was found).
    #[must_use]
    pub fn is_following(&self) -> bool {
        self.process.is_some()
    }

    /// Stop following.
    pub fn stop(&mut self) {
        if let Some(process) = self.process.take() {
            process.force_exit();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::connected::fakes::{Recorder, pipewire_dump};
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(5);

    fn tool(folder: &Path, name: &str, script: &str) -> String {
        let path = folder.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    /// Until `done` or [`WAIT`] (true when done).
    fn until(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + WAIT;
        while !done() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    #[test]
    fn devices_streams_and_cards_are_read() {
        let snapshot = parse(&pipewire_dump()).unwrap();
        let wired = snapshot.devices.iter().find(|d| d.description == "Wired headphones").unwrap();
        assert_eq!((wired.volume(), wired.balance(), wired.muted), (0.5, -0.4, true));
        let apps: Vec<(&str, f64, bool)> =
            snapshot.streams.iter().map(|s| (s.app.as_str(), s.volume, s.muted)).collect();
        assert_eq!(apps, [("Firefox", 1.0, false), ("Firefox", 0.6, true), ("mpv", 0.8, false)]);
    }

    #[test]
    fn unreadable_and_malformed_state_is_reported() {
        let node = r#"[{"type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink"}}}]"#;
        let named =
            r#"[{"id": "sixty", "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink"}}}]"#;
        let keyless = r#"[{"type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "default"},
            "metadata": [{"value": {"name": "alsa_output.speaker"}}]}]"#;
        for dump in ["{not json", r#"{"a": 1}"#, node, named, keyless] {
            assert_eq!(parse(dump), Err(SettingError::new(UNREADABLE)), "{dump}");
        }
    }

    #[test]
    fn priority_is_written_as_wireplumber_rules_and_read_back() {
        let home = tempfile::tempdir().unwrap();
        let recorder = Recorder::new("[]");
        let sound = Sound::new(home.path(), recorder.runner());
        assert_eq!(sound.priority(), Vec::<String>::new());
        let names = vec!["bluez_output.headphones".to_owned(), "odd \"name\"".to_owned()];
        assert_eq!(sound.set_priority(&names), Ok("Device priority saved".to_owned()));
        let text = std::fs::read_to_string(sound.priority_path()).unwrap();
        assert!(text.contains("node.name = \"odd \\\"name\\\"\""), "quoted, so a name cannot break out of the rule");
        assert!(text.contains("priority.session = 1990"));
        assert_eq!(sound.priority(), names);
        assert_eq!(recorder.calls(), [vec!["systemctl", "--user", "restart", "wireplumber.service"]]);
        for broken in ["# neodesk-order: {broken\n", "# neodesk-order: 5\n", "# neodesk-order: \"ab\"\n"] {
            std::fs::write(sound.priority_path(), broken).unwrap();
            assert!(sound.priority().is_empty(), "{broken}");
        }
        std::fs::write(sound.priority_path(), b"# neodesk-order: [\"\xff\"]\n").unwrap();
        assert!(sound.priority().is_empty(), "not UTF-8");
    }

    #[test]
    fn an_unwritable_priority_file_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        std::fs::write(&config, "a file where the folder goes").unwrap();
        let recorder = Recorder::new("[]");
        let refused = Sound::new(&config, recorder.runner()).set_priority(&["alsa_output.speaker".to_owned()]);
        let path = config.join("wireplumber/wireplumber.conf.d").join(PRIORITY_FILE);
        assert_eq!(refused, Err(SettingError(format!("{} cannot be written: Not a directory", path.display()))));
        assert_eq!(recorder.calls(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn the_meter_reads_the_peak_level() {
        let folder = tempfile::tempdir().unwrap();
        // 800 silent samples, then one odd byte and the rest of a half-scale sample (0x4000) in a later write
        let script = "printf '%01601d' 0 | tr 0 '\\000'; /usr/bin/sleep 0.2; printf '\\100'; exec /usr/bin/sleep 30";
        let meter = Meter::new(&tool(folder.path(), "pw-record", script), METER_STOP);
        meter.start("alsa_input.mic");
        let level = meter.level();
        assert!(until(|| level.get() > 0.0));
        assert!((level.get() - 0.5).abs() < 1e-9);
        meter.stop();
        assert!(level.get().abs() < f64::EPSILON);
        let missing = Meter::new(&folder.path().join("none").display().to_string(), METER_STOP);
        missing.start("");
        assert!(missing.level().get().abs() < f64::EPSILON, "no recorder: the meter stays at zero");
    }

    #[test]
    fn a_recorder_that_ignores_stop_is_killed() {
        let folder = tempfile::tempdir().unwrap();
        let script = "trap '' TERM; printf '\\000\\100'; exec /usr/bin/sleep 30";
        let meter = Meter::new(&tool(folder.path(), "pw-record", script), Duration::from_millis(200));
        meter.start("");
        let level = meter.level();
        assert!(until(|| level.get() > 0.0), "the trap is set once the sample arrives");
        let started = Instant::now();
        meter.stop();
        assert!(started.elapsed() < WAIT, "stopped (killed) instead of waiting for ever");
        assert!(meter.process.borrow().is_none());
        assert!(level.get().abs() < f64::EPSILON);
    }

    #[test]
    fn the_watch_reports_relevant_changes_only() {
        let folder = tempfile::tempdir().unwrap();
        let script = "echo \"Event 'change' on client #5\"; echo \"Event 'new' on sink-input #9\"; \
                      echo \"Event 'change' on sink #1\"";
        let pactl = tool(folder.path(), "pactl", script);
        let context = glib::MainContext::new();
        let changes = Rc::new(std::cell::Cell::new(0));
        context
            .with_thread_default(|| {
                let counted = Rc::clone(&changes);
                let watch = Watch::following(&pactl, Rc::new(move || counted.set(counted.get() + 1)));
                assert!(watch.is_following());
                let deadline = Instant::now() + WAIT;
                while changes.get() < 2 && Instant::now() < deadline {
                    if !context.iteration(false) {
                        std::thread::sleep(Duration::from_millis(10)); // nothing to dispatch yet
                    }
                }
            })
            .unwrap();
        assert_eq!(changes.get(), 2, "the sink-input and the sink, not the client");
        let missing = Watch::following(&folder.path().join("none").display().to_string(), Rc::new(|| {}));
        assert!(!missing.is_following());
    }
}
