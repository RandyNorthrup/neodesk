// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native monitor configuration, EDID identity parsing, and persistent layout storage
//! (`$XDG_STATE_HOME/neodesk/monitors.json`).
//!
//! `config.toml` has a fixed-key schema that cannot hold per-monitor tables, so each monitor's layout (mode,
//! position, scale, rotation, VRR, enabled state and mirroring) lives in `monitors.json` keyed by connector name
//! plus EDID identity.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::Mode;
use crate::paths;

/// Smallest monitor mode width accepted, in physical pixels.
pub const MIN_MONITOR_WIDTH: i64 = 320;
/// Smallest monitor mode height accepted, in physical pixels.
pub const MIN_MONITOR_HEIGHT: i64 = 240;
/// Largest monitor scale accepted.
pub const MAX_MONITOR_SCALE: f64 = 4.0;
/// Highest valid `wl_output` transform value (`0..=7`).
pub const MAX_TRANSFORM: i64 = 7;
/// Current `monitors.json` schema version.
pub const STORE_VERSION: u32 = 1;

const EDID_MIN_LEN: usize = 128;
const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
const EDID_DESCRIPTOR_OFFSETS: [usize; 4] = [54, 72, 90, 108];
const EDID_TAG_MONITOR_NAME: u8 = 0xFC;
const EDID_TAG_SERIAL_STRING: u8 = 0xFF;

/// Configuration applied to one monitor via [`super::Backend::configure_monitor`] and `neodesk-comp` IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorConfig {
    /// Connector name (e.g. `"eDP-1"`, `"DP-4"`).
    pub name: String,
    /// Whether the monitor should be enabled (`false` turns it off and withdraws its `wl_output`).
    pub enabled: bool,
    /// Requested video mode (`None` keeps the current or preferred mode).
    #[serde(default)]
    pub mode: Option<Mode>,
    /// Requested logical `(x, y)` position (`None` places the output automatically).
    #[serde(default)]
    pub position: Option<(i64, i64)>,
    /// Scale factor within `(0, 4]` (`None` keeps the current or default scale).
    #[serde(default)]
    pub scale: Option<f64>,
    /// `wl_output` transform `0..=7` (`None` keeps the current transform).
    #[serde(default)]
    pub transform: Option<i64>,
    /// Variable refresh rate (`None` keeps the current setting).
    #[serde(default)]
    pub vrr: Option<bool>,
    /// Output connector to mirror (`None` = show its own workspace, `Some(source)` = mirror `source`).
    #[serde(default)]
    pub mirror_of: Option<String>,
    /// Whether this monitor is explicitly marked as the primary (main) display (`None` keeps current).
    #[serde(default)]
    pub primary: Option<bool>,
}

/// Validate the field values of `config` independent of which outputs are currently connected.
///
/// # Errors
/// Returns a human-readable message naming the invalid field and constraint.
pub fn validate_monitor_config(config: &MonitorConfig) -> Result<(), String> {
    if config.name.trim().is_empty() {
        return Err("monitor name cannot be empty".to_owned());
    }
    if let Some(mode) = config.mode
        && (mode.width < MIN_MONITOR_WIDTH
            || mode.height < MIN_MONITOR_HEIGHT
            || !mode.refresh_hz.is_finite()
            || mode.refresh_hz <= 0.0)
    {
        return Err(format!(
            "invalid mode {}x{}@{:.2}: must be at least {MIN_MONITOR_WIDTH}x{MIN_MONITOR_HEIGHT} with positive refresh",
            mode.width, mode.height, mode.refresh_hz
        ));
    }
    if let Some(scale) = config.scale
        && (!scale.is_finite() || scale <= 0.0 || scale > MAX_MONITOR_SCALE)
    {
        return Err(format!("scale must be within (0, {MAX_MONITOR_SCALE}], got {scale}"));
    }
    if let Some(transform) = config.transform
        && !(0..=MAX_TRANSFORM).contains(&transform)
    {
        return Err(format!("transform must be between 0 and {MAX_TRANSFORM}, got {transform}"));
    }
    if let Some(mirror) = &config.mirror_of {
        if mirror.trim().is_empty() {
            return Err("mirror source name cannot be empty".to_owned());
        }
        if mirror == &config.name {
            return Err(format!("{} cannot mirror itself", config.name));
        }
    }
    if !config.enabled && config.primary == Some(true) {
        return Err(format!("disabled monitor {} cannot be the primary display", config.name));
    }
    Ok(())
}

/// Whether a connector name belongs to a built-in laptop or handheld display (`eDP-*`, `LVDS-*`, `DSI-*`).
#[must_use]
pub fn is_builtin_connector(name: &str) -> bool {
    name.starts_with("eDP-") || name.starts_with("LVDS-") || name.starts_with("DSI-")
}

/// Minimal output properties used by [`choose_primary_monitor`] across compositor, lock screen, and greeter.
#[derive(Debug, Clone, PartialEq)]
pub struct PrimaryCandidate {
    /// Connector name (e.g. `"eDP-1"`, `"DP-3"`).
    pub name: String,
    /// Whether the display is currently enabled.
    pub enabled: bool,
    /// Physical pixel width.
    pub width: i64,
    /// Physical pixel height.
    pub height: i64,
    /// Refresh rate in Hz.
    pub refresh_hz: f64,
    /// Whether the user explicitly configured this monitor as primary.
    pub preferred_primary: bool,
}

/// Choose the primary (main) display among connected outputs:
/// 1. Explicit user choice (`preferred_primary == true`) when enabled;
/// 2. Built-in panel (`eDP-*`, `LVDS-*`, `DSI-*`) when enabled;
/// 3. Largest enabled external display by pixel area, tie-breaking by refresh rate then connector name.
#[must_use]
pub fn choose_primary_monitor(candidates: &[PrimaryCandidate]) -> Option<String> {
    let enabled: Vec<&PrimaryCandidate> = candidates.iter().filter(|c| c.enabled && !c.name.is_empty()).collect();
    if let Some(explicit) = enabled.iter().find(|c| c.preferred_primary) {
        return Some(explicit.name.clone());
    }
    if let Some(builtin) = enabled.iter().find(|c| is_builtin_connector(&c.name)) {
        return Some(builtin.name.clone());
    }
    enabled
        .into_iter()
        .max_by(|a, b| {
            let area_a = a.width.saturating_mul(a.height);
            let area_b = b.width.saturating_mul(b.height);
            area_a.cmp(&area_b).then_with(|| a.refresh_hz.total_cmp(&b.refresh_hz)).then_with(|| b.name.cmp(&a.name))
        })
        .map(|c| c.name.clone())
}

/// Identity extracted from a monitor's VESA EDID 1.3/1.4 base block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdidInfo {
    /// Three-letter PNP manufacturer code (e.g. `"DEL"`, `"APP"`).
    pub manufacturer: String,
    /// Manufacturer product code.
    pub product_code: u16,
    /// Serial string from the `0xFF` descriptor if present, else numeric serial if non-zero.
    pub serial: Option<String>,
    /// Monitor name from the `0xFC` descriptor if present.
    pub model: Option<String>,
}

impl EdidInfo {
    /// Stable per-monitor identity key for `monitors.json`.
    #[must_use]
    pub fn id_string(&self) -> String {
        let mut id = format!("{}:{:04x}", self.manufacturer, self.product_code);
        if let Some(serial) = &self.serial {
            id.push(':');
            id.push_str(serial);
        } else if let Some(model) = &self.model {
            id.push(':');
            id.push_str(model);
        }
        id
    }

    /// Human-readable make and model for Settings > Display.
    #[must_use]
    pub fn description(&self) -> String {
        match &self.model {
            Some(model) if !model.is_empty() => format!("{} {model}", self.manufacturer),
            _ => format!("{} {:04X}", self.manufacturer, self.product_code),
        }
    }
}

/// Parse manufacturer, product code, model name and serial from a raw VESA EDID blob.
#[must_use]
pub fn parse_edid(bytes: &[u8]) -> Option<EdidInfo> {
    if bytes.len() < EDID_MIN_LEN || bytes[..8] != EDID_HEADER {
        return None;
    }
    let mfg_raw = u16::from_be_bytes([bytes[8], bytes[9]]);
    let pnp_char = |shift: u16| -> Option<char> {
        let bits = u8::try_from((mfg_raw >> shift) & 0x1F).ok()?;
        (1..=26).contains(&bits).then(|| char::from(b'A' + bits - 1))
    };
    let manufacturer = format!("{}{}{}", pnp_char(10)?, pnp_char(5)?, pnp_char(0)?);
    let product_code = u16::from_le_bytes([bytes[10], bytes[11]]);
    let numeric_serial = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    let mut model = None;
    let mut serial_str = None;
    for offset in EDID_DESCRIPTOR_OFFSETS {
        let block = &bytes[offset..offset + 18];
        if block[0] == 0 && block[1] == 0 && block[2] == 0 {
            let text = edid_descriptor_text(&block[5..18]);
            if !text.is_empty() {
                match block[3] {
                    EDID_TAG_MONITOR_NAME => model = Some(text),
                    EDID_TAG_SERIAL_STRING => serial_str = Some(text),
                    _ => {}
                }
            }
        }
    }
    let serial = serial_str.or_else(|| (numeric_serial != 0).then(|| format!("{numeric_serial:08x}")));
    Some(EdidInfo { manufacturer, product_code, serial, model })
}

fn edid_descriptor_text(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0x0A || b == 0x00).unwrap_or(raw.len());
    raw[..end]
        .iter()
        .copied()
        .filter(u8::is_ascii_graphic_or_space)
        .map(char::from)
        .collect::<String>()
        .trim()
        .to_owned()
}

trait AsciiGraphicOrSpace {
    fn is_ascii_graphic_or_space(&self) -> bool;
}

impl AsciiGraphicOrSpace for u8 {
    fn is_ascii_graphic_or_space(&self) -> bool {
        self.is_ascii_graphic() || *self == b' '
    }
}

/// One persisted monitor entry in `$XDG_STATE_HOME/neodesk/monitors.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedMonitor {
    /// Connector name where the monitor was configured (`eDP-1`, `DP-4`, ...).
    pub connector: String,
    /// Stable EDID identity when known (empty for virtual outputs or monitors without EDID).
    #[serde(default)]
    pub edid: String,
    /// Saved configuration for this monitor.
    pub config: MonitorConfig,
}

/// Persistent store of per-monitor configurations (`$XDG_STATE_HOME/neodesk/monitors.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorStore {
    /// Schema version ([`STORE_VERSION`]).
    #[serde(default = "default_store_version")]
    pub version: u32,
    /// Saved monitor configurations, keyed by `(connector, edid)`.
    #[serde(default)]
    pub monitors: Vec<SavedMonitor>,
}

const fn default_store_version() -> u32 {
    STORE_VERSION
}

impl Default for MonitorStore {
    fn default() -> Self {
        Self { version: STORE_VERSION, monitors: Vec::new() }
    }
}

impl MonitorStore {
    /// Load `monitors.json` from `path`. A missing file yields an empty store; any unreadable or malformed file
    /// returns an explicit error instead of silently falling back.
    ///
    /// # Errors
    /// Returns a descriptive error if the file exists but cannot be read, parsed, or validated.
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("could not read {}: {err}", path.display())),
        };
        let store: Self =
            serde_json::from_str(&raw).map_err(|err| format!("invalid monitor store {}: {err}", path.display()))?;
        if store.version != STORE_VERSION {
            return Err(format!("unsupported monitor store version {} in {}", store.version, path.display()));
        }
        for entry in &store.monitors {
            validate_monitor_config(&entry.config)
                .map_err(|err| format!("invalid saved monitor '{}' in {}: {err}", entry.connector, path.display()))?;
        }
        Ok(store)
    }

    /// Save this store atomically to `path`.
    ///
    /// # Errors
    /// Returns a descriptive error if serialisation or atomic replacement fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut json =
            serde_json::to_string_pretty(self).map_err(|err| format!("could not encode monitor store: {err}"))?;
        json.push('\n');
        paths::write_atomic(path, &json).map_err(|err| format!("could not write {}: {err}", path.display()))
    }

    /// Look up the saved entry for a connected monitor:
    /// 1. Exact `(connector, edid)` match when `edid` is non-empty;
    /// 2. Matching `edid` on another connector when `edid` is non-empty (same physical screen plugged into another port);
    /// 3. Matching `connector` with empty `edid` (virtual outputs or monitors without EDID).
    #[must_use]
    pub fn find(&self, connector: &str, edid: &str) -> Option<&SavedMonitor> {
        if !edid.is_empty() {
            if let Some(exact) = self.monitors.iter().find(|m| m.connector == connector && m.edid == edid) {
                return Some(exact);
            }
            if let Some(by_edid) = self.monitors.iter().find(|m| m.edid == edid) {
                return Some(by_edid);
            }
        }
        self.monitors.iter().find(|m| m.connector == connector && m.edid.is_empty())
    }

    /// Insert or update the saved entry for `(connector, edid)`.
    /// Setting `primary == Some(true)` clears `primary` on all other stored monitors so only one stays primary.
    pub fn upsert(&mut self, connector: &str, edid: &str, config: MonitorConfig) {
        if config.primary == Some(true) {
            for entry in &mut self.monitors {
                if entry.connector != connector || entry.edid != edid {
                    entry.config.primary = None;
                }
            }
        }
        if let Some(existing) = self.monitors.iter_mut().find(|m| m.connector == connector && m.edid == edid) {
            existing.config = config;
        } else {
            self.monitors.push(SavedMonitor { connector: connector.to_owned(), edid: edid.to_owned(), config });
        }
    }

    /// Return the connector name explicitly marked primary in this store, if any.
    #[must_use]
    pub fn preferred_primary(&self) -> Option<&str> {
        self.monitors.iter().find(|m| m.config.primary == Some(true)).map(|m| m.connector.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config(name: &str) -> MonitorConfig {
        MonitorConfig {
            name: name.to_owned(),
            enabled: true,
            mode: Some(Mode { width: 3440, height: 1440, refresh_hz: 100.0 }),
            position: Some((1280, 0)),
            scale: Some(1.25),
            transform: Some(0),
            vrr: Some(true),
            mirror_of: None,
            primary: None,
        }
    }

    fn sample_edid_block(mfg: [u8; 3], product: u16, model: &str, serial: &str) -> [u8; 128] {
        let mut buf = [0u8; 128];
        buf[..8].copy_from_slice(&EDID_HEADER);
        let enc = |c: u8| u16::from((c - b'A') + 1);
        let packed = (enc(mfg[0]) << 10) | (enc(mfg[1]) << 5) | enc(mfg[2]);
        buf[8..10].copy_from_slice(&packed.to_be_bytes());
        buf[10..12].copy_from_slice(&product.to_le_bytes());

        let write_desc = |buf: &mut [u8; 128], offset: usize, tag: u8, text: &str| {
            buf[offset + 3] = tag;
            let bytes = text.as_bytes();
            let len = bytes.len().min(13);
            buf[offset + 5..offset + 5 + len].copy_from_slice(&bytes[..len]);
            if len < 13 {
                buf[offset + 5 + len] = 0x0A;
            }
        };
        write_desc(&mut buf, 54, EDID_TAG_MONITOR_NAME, model);
        write_desc(&mut buf, 72, EDID_TAG_SERIAL_STRING, serial);
        buf
    }

    #[test]
    fn edid_parser_extracts_manufacturer_model_serial_and_rejects_bad_blobs() {
        let block = sample_edid_block(*b"DEL", 0x4123, "DELL U3423WE", "9XYZ123");
        let parsed = parse_edid(&block).expect("valid EDID");
        assert_eq!(parsed.manufacturer, "DEL");
        assert_eq!(parsed.product_code, 0x4123);
        assert_eq!(parsed.model.as_deref(), Some("DELL U3423WE"));
        assert_eq!(parsed.serial.as_deref(), Some("9XYZ123"));
        assert_eq!(parsed.id_string(), "DEL:4123:9XYZ123");
        assert_eq!(parsed.description(), "DEL DELL U3423WE");

        assert!(parse_edid(&block[..64]).is_none(), "truncated EDID rejected");
        let mut bad_header = block;
        bad_header[0] = 0xFF;
        assert!(parse_edid(&bad_header).is_none(), "bad header rejected");
    }

    #[test]
    fn monitor_config_validation_rejects_out_of_range_and_self_mirror() {
        assert!(validate_monitor_config(&sample_config("DP-4")).is_ok());

        let mut bad_scale = sample_config("DP-4");
        bad_scale.scale = Some(0.0);
        assert!(validate_monitor_config(&bad_scale).unwrap_err().contains("scale"));

        let mut huge_scale = sample_config("DP-4");
        huge_scale.scale = Some(4.5);
        assert!(validate_monitor_config(&huge_scale).unwrap_err().contains("scale"));

        let mut bad_transform = sample_config("DP-4");
        bad_transform.transform = Some(8);
        assert!(validate_monitor_config(&bad_transform).unwrap_err().contains("transform"));

        let mut tiny_mode = sample_config("DP-4");
        tiny_mode.mode = Some(Mode { width: 319, height: 240, refresh_hz: 60.0 });
        assert!(validate_monitor_config(&tiny_mode).unwrap_err().contains("invalid mode"));

        let mut self_mirror = sample_config("DP-4");
        self_mirror.mirror_of = Some("DP-4".to_owned());
        assert!(validate_monitor_config(&self_mirror).unwrap_err().contains("cannot mirror itself"));

        let mut disabled_primary = sample_config("DP-4");
        disabled_primary.enabled = false;
        disabled_primary.primary = Some(true);
        assert!(validate_monitor_config(&disabled_primary).unwrap_err().contains("primary"));
    }

    #[test]
    fn choose_primary_prefers_explicit_then_builtin_then_largest_external() {
        let laptop = PrimaryCandidate {
            name: "eDP-1".to_owned(),
            enabled: true,
            width: 2560,
            height: 1600,
            refresh_hz: 60.0,
            preferred_primary: false,
        };
        let touch = PrimaryCandidate {
            name: "DP-1".to_owned(),
            enabled: true,
            width: 1920,
            height: 1080,
            refresh_hz: 60.0,
            preferred_primary: false,
        };
        let ultrawide = PrimaryCandidate {
            name: "DP-3".to_owned(),
            enabled: true,
            width: 3440,
            height: 1440,
            refresh_hz: 100.0,
            preferred_primary: false,
        };
        // Default: built-in eDP-1 wins even when larger externals are connected.
        assert_eq!(
            choose_primary_monitor(&[touch.clone(), ultrawide.clone(), laptop.clone()]).as_deref(),
            Some("eDP-1")
        );
        // Explicit user choice wins over built-in eDP-1.
        let mut explicit_uw = ultrawide.clone();
        explicit_uw.preferred_primary = true;
        assert_eq!(choose_primary_monitor(&[laptop.clone(), touch.clone(), explicit_uw]).as_deref(), Some("DP-3"));
        // When built-in panel is disabled (lid closed), largest external wins.
        let mut closed_laptop = laptop;
        closed_laptop.enabled = false;
        assert_eq!(choose_primary_monitor(&[closed_laptop, touch, ultrawide]).as_deref(), Some("DP-3"));
    }

    #[test]
    fn monitor_store_persists_matches_connector_and_edid_and_rejects_corrupt_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("monitors.json");

        // Missing file -> empty store
        assert_eq!(MonitorStore::load(&path), Ok(MonitorStore::default()));

        let mut store = MonitorStore::default();
        let mut dp4 = sample_config("DP-4");
        dp4.primary = Some(true);
        store.upsert("DP-4", "DEL:4123:9XYZ123", dp4);
        assert_eq!(store.preferred_primary(), Some("DP-4"));
        let mut h1 = sample_config("HEADLESS-1");
        h1.primary = Some(true);
        store.upsert("HEADLESS-1", "", h1);
        assert_eq!(store.preferred_primary(), Some("HEADLESS-1"));
        assert_eq!(store.find("DP-4", "DEL:4123:9XYZ123").and_then(|m| m.config.primary), None);
        store.save(&path).expect("save store");

        let loaded = MonitorStore::load(&path).expect("load store");
        assert_eq!(loaded, store);

        // Exact (connector, edid) match
        assert_eq!(loaded.find("DP-4", "DEL:4123:9XYZ123").map(|m| m.connector.as_str()), Some("DP-4"));
        // Same physical screen moved to DP-2 matches by EDID
        assert_eq!(loaded.find("DP-2", "DEL:4123:9XYZ123").map(|m| m.connector.as_str()), Some("DP-4"));
        // Different screen on DP-4 does NOT pick up Dell's EDID entry
        assert!(loaded.find("DP-4", "ACR:1111:OTHER").is_none());
        // Virtual output without EDID matches by connector
        assert_eq!(loaded.find("HEADLESS-1", "").map(|m| m.connector.as_str()), Some("HEADLESS-1"));

        // Corrupt JSON is an explicit error, never an empty store
        fs::write(&path, "{ not valid json").expect("write corrupt");
        assert!(MonitorStore::load(&path).is_err());

        // Invalid monitor value inside valid JSON is rejected on load
        fs::write(&path, r#"{"version":1,"monitors":[{"connector":"DP-4","edid":"","config":{"name":"DP-4","enabled":true,"scale":9.0}}]}"#)
            .expect("write bad scale");
        assert!(MonitorStore::load(&path).unwrap_err().contains("scale"));
    }
}
