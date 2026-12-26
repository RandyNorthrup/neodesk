// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live telemetry, storage, network, power, media, and weather data providers for the slide-out smart widget bar.
//!
//! All local telemetry reads directly from `/proc` and `/sys` with sub-millisecond cost and zero subprocess spawns.
//! Slow or I/O-bound probes (external drive `statvfs`, MPRIS2 D-Bus queries, and zero-key Open-Meteo weather HTTP
//! requests) are designed to run on background threads and never stall the GTK main thread.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use nix::sys::statvfs::statvfs;
use serde::{Deserialize, Serialize};
use soup::prelude::*;

use crate::players::{MediaState, Players};

/// Cached weather validity window on disk (45 minutes) so restarts show conditions immediately.
const WEATHER_CACHE_MAX_AGE_SECS: u64 = 45 * 60;
const WEATHER_HTTP_TIMEOUT_S: u32 = 6;

/// Instantaneous system monitor metrics sampled from `/proc` and `/sys`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SysSnapshot {
    /// Whole-percent CPU utilization (`0..=100`) over the sampling interval.
    pub cpu_percent: u8,
    /// RAM currently used (`MemTotal - MemAvailable`), in GiB.
    pub ram_used_gib: f64,
    /// Total physical RAM, in GiB.
    pub ram_total_gib: f64,
    /// Whole-percent RAM utilization (`0..=100`).
    pub ram_percent: u8,
    /// CPU package or primary thermal zone temperature in degrees Celsius, if readable.
    pub temp_c: Option<f64>,
    /// 1-minute kernel load average.
    pub load_1m: f64,
    /// System uptime in whole seconds.
    pub uptime_secs: u64,
}

/// Stateful `/proc/stat` delta CPU & system sampler.
#[derive(Debug, Default)]
pub struct SysSampler {
    prev_total: u64,
    prev_idle: u64,
    has_prev: bool,
}

impl SysSampler {
    /// Read a fresh [`SysSnapshot`] from Linux `/proc` and `/sys`.
    pub fn sample(&mut self) -> SysSnapshot {
        let cpu_percent = self.sample_cpu();
        let (ram_used_gib, ram_total_gib, ram_percent) = read_meminfo();
        let temp_c = read_cpu_temp_c();
        let load_1m = read_load_1m();
        let uptime_secs = read_uptime_secs();
        SysSnapshot { cpu_percent, ram_used_gib, ram_total_gib, ram_percent, temp_c, load_1m, uptime_secs }
    }

    fn sample_cpu(&mut self) -> u8 {
        let Ok(raw) = fs::read_to_string("/proc/stat") else { return 0 };
        let Some((total, idle)) = parse_proc_stat_cpu(&raw) else { return 0 };
        let pct = if self.has_prev {
            let dt = total.saturating_sub(self.prev_total);
            let di = idle.saturating_sub(self.prev_idle);
            if dt == 0 {
                0
            } else {
                let busy = dt.saturating_sub(di);
                u8::try_from(((busy.saturating_mul(100)) + (dt / 2)) / dt).unwrap_or(100).min(100)
            }
        } else {
            0
        };
        self.prev_total = total;
        self.prev_idle = idle;
        self.has_prev = true;
        pct
    }
}

/// Parse the aggregate `cpu ...` line of `/proc/stat` into `(total_jiffies, idle_jiffies)`.
#[must_use]
pub fn parse_proc_stat_cpu(content: &str) -> Option<(u64, u64)> {
    let line = content.lines().find(|l| l.starts_with("cpu "))?;
    let nums: Vec<u64> = line.split_whitespace().skip(1).filter_map(|t| t.parse::<u64>().ok()).collect();
    if nums.len() < 4 {
        return None;
    }
    let total: u64 = nums.iter().copied().sum();
    let idle = nums[3].saturating_add(nums.get(4).copied().unwrap_or(0));
    Some((total, idle))
}

/// Parse `/proc/meminfo` text into `(used_gib, total_gib, percent_used)`.
#[must_use]
pub fn parse_meminfo(content: &str) -> (f64, f64, u8) {
    let mut total_kib: u64 = 0;
    let mut avail_kib: Option<u64> = None;
    let mut free_kib: u64 = 0;
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else { continue };
        match key {
            "MemTotal:" => total_kib = val,
            "MemAvailable:" => avail_kib = Some(val),
            "MemFree:" => free_kib = val,
            _ => {}
        }
    }
    if total_kib == 0 {
        return (0.0, 0.0, 0);
    }
    let available = avail_kib.unwrap_or(free_kib).min(total_kib);
    let used = total_kib.saturating_sub(available);
    let kib_per_gib = 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let mem_total_gib = total_kib as f64 / kib_per_gib;
    #[allow(clippy::cast_precision_loss)]
    let mem_used_gib = used as f64 / kib_per_gib;
    let pct = u8::try_from(((used.saturating_mul(100)) + (total_kib / 2)) / total_kib).unwrap_or(100).min(100);
    (mem_used_gib, mem_total_gib, pct)
}

fn read_meminfo() -> (f64, f64, u8) {
    fs::read_to_string("/proc/meminfo").map_or((0.0, 0.0, 0), |raw| parse_meminfo(&raw))
}

fn read_load_1m() -> f64 {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|raw| raw.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn read_uptime_secs() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|raw| raw.split_whitespace().next()?.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(0, |v| v as u64)
}

/// Read the best available CPU package temperature in °C from `/sys/class/hwmon` or `/sys/class/thermal`.
#[must_use]
pub fn read_cpu_temp_c() -> Option<f64> {
    // Prefer known CPU package hwmon drivers first.
    const PREFERRED_HWMON: [&str; 5] = ["coretemp", "k10temp", "zenpower", "thinkpad", "acpitz"];
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        let mut dirs: Vec<(usize, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = fs::read_to_string(path.join("name")).unwrap_or_default().trim().to_ascii_lowercase();
            let rank = PREFERRED_HWMON.iter().position(|&p| p == name).unwrap_or(PREFERRED_HWMON.len());
            if rank < PREFERRED_HWMON.len() {
                dirs.push((rank, path));
            }
        }
        dirs.sort_by_key(|(rank, _)| *rank);
        for (_, dir) in dirs {
            if let Some(temp) = read_millidegree(&dir.join("temp1_input")) {
                return Some(temp);
            }
        }
    }
    // Fallback to ACPI / x86_pkg_temp thermal zones.
    let mut fallback: Option<f64> = None;
    if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
        for entry in entries.flatten() {
            let path = entry.path();
            let kind = fs::read_to_string(path.join("type")).unwrap_or_default().trim().to_ascii_lowercase();
            if let Some(temp) = read_millidegree(&path.join("temp")) {
                if kind.contains("x86_pkg_temp") || kind.contains("cpu") {
                    return Some(temp);
                }
                if fallback.is_none() {
                    fallback = Some(temp);
                }
            }
        }
    }
    fallback
}

fn read_millidegree(path: &Path) -> Option<f64> {
    let raw = fs::read_to_string(path).ok()?;
    let milli: f64 = raw.trim().parse().ok()?;
    let c = milli / 1000.0;
    (5.0..=125.0).contains(&c).then_some(c)
}

/// Usage summary for one mounted volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeUsage {
    /// Short display name (`"System"` for `/`, or mount folder name for external drives).
    pub label: String,
    /// Mount path.
    pub mount_point: PathBuf,
    /// Total capacity in bytes.
    pub total_bytes: u64,
    /// Free bytes available to non-root users.
    pub free_bytes: u64,
    /// Used percentage (`0..=100`).
    pub percent_used: u8,
}

/// Root and mounted external storage snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageSnapshot {
    /// Root filesystem (`/`) usage, if readable.
    pub root: Option<VolumeUsage>,
    /// Additional mounted user media volumes under `/run/media/<user>/*`.
    pub extra: Vec<VolumeUsage>,
}

/// Probe a single mount point via `statvfs(2)`.
#[must_use]
pub fn statvfs_volume(label: &str, mount_point: &Path) -> Option<VolumeUsage> {
    let st = statvfs(mount_point).ok()?;
    let frag = st.fragment_size();
    let total = st.blocks().saturating_mul(frag);
    let free = st.blocks_available().saturating_mul(frag);
    if total == 0 {
        return None;
    }
    let used = total.saturating_sub(free);
    let pct = u8::try_from(((used.saturating_mul(100)) + (total / 2)) / total).unwrap_or(100).min(100);
    Some(VolumeUsage {
        label: label.to_owned(),
        mount_point: mount_point.to_path_buf(),
        total_bytes: total,
        free_bytes: free,
        percent_used: pct,
    })
}

/// Probe `/` and any user-mounted drives under `/run/media/$USER/*` (call on a background thread).
#[must_use]
pub fn read_storage_blocking() -> StorageSnapshot {
    let root = statvfs_volume("System", Path::new("/"));
    let mut extra = Vec::new();
    if let Ok(user) = std::env::var("USER")
        && !user.is_empty()
    {
        let media_dir = Path::new("/run/media").join(user);
        if let Ok(entries) = fs::read_dir(&media_dir) {
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            paths.sort();
            for mp in paths.into_iter().take(4) {
                if let Some(name) = mp.file_name().and_then(|n| n.to_str())
                    && let Some(vol) = statvfs_volume(name, &mp)
                {
                    extra.push(vol);
                }
            }
        }
    }
    StorageSnapshot { root, extra }
}

/// Live network throughput snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkSnapshot {
    /// Active non-loopback interface name (e.g. `wlan0`, `enp0s31f6`), if any.
    pub interface: String,
    /// Download throughput in bytes/sec.
    pub rx_bytes_per_sec: u64,
    /// Upload throughput in bytes/sec.
    pub tx_bytes_per_sec: u64,
    /// Whether an active non-loopback interface with carrier/traffic was detected.
    pub online: bool,
}

/// Stateful `/proc/net/dev` throughput sampler.
#[derive(Debug, Default)]
pub struct NetSampler {
    last_rx: u64,
    last_tx: u64,
    sampled_at: Option<Instant>,
}

impl NetSampler {
    /// Sample current aggregate non-loopback network throughput.
    pub fn sample(&mut self) -> NetworkSnapshot {
        let Ok(raw) = fs::read_to_string("/proc/net/dev") else { return NetworkSnapshot::default() };
        let (iface, rx, tx, online) = parse_proc_net_dev(&raw);
        let now = Instant::now();
        let (rx_rate, tx_rate) = if let Some(prev) = self.sampled_at {
            let dt = now.duration_since(prev).as_secs_f64();
            if dt >= 0.15 {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
                let r = (rx.saturating_sub(self.last_rx) as f64 / dt).round().max(0.0) as u64;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
                let t = (tx.saturating_sub(self.last_tx) as f64 / dt).round().max(0.0) as u64;
                (r, t)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };
        self.last_rx = rx;
        self.last_tx = tx;
        self.sampled_at = Some(now);
        NetworkSnapshot { interface: iface, rx_bytes_per_sec: rx_rate, tx_bytes_per_sec: tx_rate, online }
    }
}

/// Parse `/proc/net/dev` summing physical/VPN interfaces (ignoring loopback and container virtual bridges).
#[must_use]
pub fn parse_proc_net_dev(content: &str) -> (String, u64, u64, bool) {
    let mut best_iface = String::new();
    let mut best_bytes: u64 = 0;
    let mut total_rx: u64 = 0;
    let mut total_tx: u64 = 0;
    let mut any_up = false;

    for line in content.lines().skip(2) {
        let Some((name_raw, rest)) = line.split_once(':') else { continue };
        let name = name_raw.trim();
        if name == "lo"
            || name.starts_with("docker")
            || name.starts_with("veth")
            || name.starts_with("virbr")
            || name.starts_with("br-")
            || name.starts_with("waydroid")
        {
            continue;
        }
        let cols: Vec<u64> = rest.split_whitespace().filter_map(|c| c.parse::<u64>().ok()).collect();
        if cols.len() < 9 {
            continue;
        }
        let rx = cols[0];
        let tx = cols[8];
        let oper_up = fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
            .is_ok_and(|s| matches!(s.trim(), "up" | "unknown"));
        let combined = rx.saturating_add(tx);
        if oper_up || combined > 0 {
            total_rx = total_rx.saturating_add(rx);
            total_tx = total_tx.saturating_add(tx);
            if oper_up {
                any_up = true;
            }
            if combined >= best_bytes && (oper_up || best_iface.is_empty()) {
                best_bytes = combined;
                name.clone_into(&mut best_iface);
            }
        }
    }
    (best_iface, total_rx, total_tx, any_up || best_bytes > 0)
}

/// Live power & battery snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PowerSnapshot {
    /// Whether a battery is present.
    pub has_battery: bool,
    /// Battery charge percentage (`0..=100`).
    pub percent: u8,
    /// `Charging`, `Discharging`, `Full`, `Not charging`, or `AC`.
    pub status: String,
    /// Live power draw/charge in Watts, when exposed by hardware.
    pub watts: Option<f64>,
}

/// Read battery wattage and charge from `/sys/class/power_supply`.
#[must_use]
pub fn read_power() -> PowerSnapshot {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return PowerSnapshot { status: "AC".to_owned(), ..PowerSnapshot::default() };
    };
    let mut bats: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| fs::read_to_string(p.join("type")).is_ok_and(|t| t.trim() == "Battery"))
        .collect();
    bats.sort();
    let Some(bat) = bats.first() else {
        return PowerSnapshot { status: "AC".to_owned(), ..PowerSnapshot::default() };
    };
    let percent =
        fs::read_to_string(bat.join("capacity")).ok().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(0).min(100);
    let status = fs::read_to_string(bat.join("status")).ok().map_or_else(|| "AC".to_owned(), |s| s.trim().to_owned());
    let watts = fs::read_to_string(bat.join("power_now"))
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|uw| uw.abs() / 1_000_000.0)
        .or_else(|| {
            let current_ua: f64 = fs::read_to_string(bat.join("current_now")).ok()?.trim().parse().ok()?;
            let voltage_uv: f64 = fs::read_to_string(bat.join("voltage_now")).ok()?.trim().parse().ok()?;
            Some((current_ua.abs() * voltage_uv.abs()) / 1_000_000_000_000.0)
        })
        .filter(|w| w.is_finite() && *w > 0.05 && *w < 500.0);
    PowerSnapshot { has_battery: true, percent, status, watts }
}

/// Live weather reading fetched from Open-Meteo (zero API keys required).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherSnapshot {
    /// Current air temperature in °C.
    pub temp_c: f64,
    /// Apparent / feels-like temperature in °C.
    pub feels_like_c: f64,
    /// Relative humidity (`0..=100`).
    pub humidity: u8,
    /// Wind speed in km/h.
    pub wind_kmh: f64,
    /// WMO weather interpretation code (`0..=99`).
    pub weather_code: u16,
    /// Whether it is currently daytime at the location.
    pub is_day: bool,
    /// Display city name.
    pub city: String,
    /// Location key (`""` for auto, or configured city) this cache entry matches.
    #[serde(default)]
    pub location_key: String,
    /// Unix timestamp in seconds when fetched.
    pub fetched_unix: u64,
}

impl WeatherSnapshot {
    /// Temperature converted to Fahrenheit or Celsius according to `fahrenheit`.
    #[must_use]
    pub fn display_temp(&self, fahrenheit: bool) -> i32 {
        #[allow(clippy::cast_possible_truncation)]
        let val = if fahrenheit { self.temp_c * 9.0 / 5.0 + 32.0 } else { self.temp_c };
        #[allow(clippy::cast_possible_truncation)]
        {
            val.round() as i32
        }
    }

    /// Feels-like temperature converted to Fahrenheit or Celsius according to `fahrenheit`.
    #[must_use]
    pub fn display_feels_like(&self, fahrenheit: bool) -> i32 {
        let val = if fahrenheit { self.feels_like_c * 9.0 / 5.0 + 32.0 } else { self.feels_like_c };
        #[allow(clippy::cast_possible_truncation)]
        {
            val.round() as i32
        }
    }

    /// Short weather glyph + condition label for this reading.
    #[must_use]
    pub const fn condition(&self) -> (&'static str, &'static str) {
        wmo_condition(self.weather_code, self.is_day)
    }
}

/// Map a WMO weather code and day/night flag to `(glyph, human_label)`.
#[must_use]
pub const fn wmo_condition(code: u16, is_day: bool) -> (&'static str, &'static str) {
    match code {
        0 => (if is_day { "\u{2600}" } else { "\u{263d}" }, "Clear"),
        1 => (if is_day { "\u{1f324}" } else { "\u{263d}" }, "Mostly Clear"),
        2 => (if is_day { "\u{26c5}" } else { "\u{2601}" }, "Partly Cloudy"),
        3 => ("\u{2601}", "Overcast"),
        45 | 48 => ("\u{1f32b}", "Fog"),
        51..=57 => ("\u{1f326}", "Drizzle"),
        61..=67 | 80..=82 => ("\u{1f327}", "Rain"),
        71..=77 | 85..=86 => ("\u{2744}", "Snow"),
        95..=99 => ("\u{26c8}", "Thunderstorm"),
        _ => ("\u{2601}", "Cloudy"),
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Load a fresh cached [`WeatherSnapshot`] from `cache_path` if it matches `location_key` and is recent.
#[must_use]
pub fn load_cached_weather(cache_path: &Path, location_key: &str) -> Option<WeatherSnapshot> {
    let raw = fs::read_to_string(cache_path).ok()?;
    let snap: WeatherSnapshot = serde_json::from_str(&raw).ok()?;
    if snap.location_key.eq_ignore_ascii_case(location_key.trim())
        && unix_now_secs().saturating_sub(snap.fetched_unix) <= WEATHER_CACHE_MAX_AGE_SECS
    {
        Some(snap)
    } else {
        None
    }
}

fn save_cached_weather(cache_path: &Path, snap: &WeatherSnapshot) {
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(snap) {
        let tmp = cache_path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, cache_path);
        }
    }
}

fn url_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else if byte == b' ' {
            out.push_str("%20");
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn http_get_json(session: &soup::Session, url: &str) -> Option<serde_json::Value> {
    let msg = soup::Message::new("GET", url).ok()?;
    if let Some(headers) = msg.request_headers() {
        headers.append("User-Agent", concat!("NeoDesk-Bar/", env!("CARGO_PKG_VERSION")));
    }
    let bytes = session.send_and_read(&msg, gio::Cancellable::NONE).ok()?;
    if !(200..300).contains(&msg.status_code()) {
        return None;
    }
    serde_json::from_slice(bytes.as_ref()).ok()
}

fn geocode_city(session: &soup::Session, city: &str) -> Option<(f64, f64, String)> {
    let encoded = url_encode_query(city.trim());
    if encoded.is_empty() {
        return None;
    }
    let url = format!("https://geocoding-api.open-meteo.com/v1/search?name={encoded}&count=1&language=en&format=json");
    let json = http_get_json(session, &url)?;
    let first = json.get("results")?.as_array()?.first()?;
    let lat = first.get("latitude")?.as_f64()?;
    let lon = first.get("longitude")?.as_f64()?;
    let name = first.get("name").and_then(serde_json::Value::as_str).unwrap_or(city.trim()).to_owned();
    Some((lat, lon, name))
}

fn detect_location_auto(session: &soup::Session) -> Option<(f64, f64, String)> {
    // Primary: fast zero-key GeoJS lookup.
    if let Some(json) = http_get_json(session, "https://get.geojs.io/v1/ip/geo.json")
        && let Some(lat) = json.get("latitude").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
        && let Some(lon) = json.get("longitude").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    {
        let city = json.get("city").and_then(serde_json::Value::as_str).unwrap_or("Local").to_owned();
        return Some((lat, lon, city));
    }
    // Fallback: resolve city name from system timezone (`/etc/localtime` -> `America/Los_Angeles` -> `Los Angeles`).
    if let Ok(link) = fs::read_link("/etc/localtime")
        && let Some(city_raw) = link.file_name().and_then(|s| s.to_str())
    {
        let city = city_raw.replace('_', " ");
        if let Some(found) = geocode_city(session, &city) {
            return Some(found);
        }
    }
    None
}

/// Fetch live weather on a worker thread (returns `None` when offline) and update `cache_path`.
#[must_use]
pub fn fetch_weather_blocking(location: &str, cache_path: Option<&Path>) -> Option<WeatherSnapshot> {
    let session = soup::Session::builder().timeout(WEATHER_HTTP_TIMEOUT_S).build();
    let loc_trimmed = location.trim();
    let (lat, lon, city) =
        if loc_trimmed.is_empty() { detect_location_auto(&session)? } else { geocode_city(&session, loc_trimmed)? };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,apparent_temperature,relative_humidity_2m,is_day,weather_code,wind_speed_10m&timezone=auto"
    );
    let json = http_get_json(&session, &url)?;
    let cur = json.get("current")?;
    let temp_c = cur.get("temperature_2m")?.as_f64()?;
    let feels_like_c = cur.get("apparent_temperature").and_then(serde_json::Value::as_f64).unwrap_or(temp_c);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let humidity =
        cur.get("relative_humidity_2m").and_then(serde_json::Value::as_f64).unwrap_or(0.0).clamp(0.0, 100.0) as u8;
    let wind_kmh = cur.get("wind_speed_10m").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let weather_code =
        cur.get("weather_code").and_then(serde_json::Value::as_u64).unwrap_or(0).min(u64::from(u16::MAX)) as u16;
    let is_day = cur.get("is_day").and_then(serde_json::Value::as_u64).unwrap_or(1) != 0;

    let snap = WeatherSnapshot {
        temp_c,
        feels_like_c,
        humidity,
        wind_kmh,
        weather_code,
        is_day,
        city,
        location_key: loc_trimmed.to_owned(),
        fetched_unix: unix_now_secs(),
    };
    if let Some(path) = cache_path {
        save_cached_weather(path, &snap);
    }
    Some(snap)
}

/// Query the active MPRIS2 media player state synchronously (call on a background thread).
#[must_use]
pub fn read_media_blocking() -> Option<MediaState> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let players = Players::new(bus);
    let name = players.current().ok()??;
    Some(players.state(&name))
}

/// Dispatch an MPRIS2 media control command (`"play-pause"`, `"next"`, or `"previous"`) off-thread.
pub fn control_media_blocking(action: &str) {
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        let players = Players::new(bus);
        let _ = players.control(action);
    }
}

/// Compact human-friendly byte size (`148 GB`, `1.4 TB`, `512 MB`).
#[must_use]
pub fn format_bytes_compact(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1} TB", b / TIB)
    } else if b >= 100.0 * GIB {
        format!("{:.0} GB", b / GIB)
    } else if b >= GIB {
        format!("{:.1} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.0} MB", b / MIB)
    } else {
        format!("{:.0} KB", (b / KIB).max(0.0))
    }
}

/// Compact network throughput rate (`1.4 MB/s`, `128 KB/s`, `0 KB/s`).
#[must_use]
pub fn format_rate_compact(bytes_per_sec: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let b = bytes_per_sec as f64;
    if b >= GIB {
        format!("{:.1} GB/s", b / GIB)
    } else if b >= 10.0 * MIB {
        format!("{:.0} MB/s", b / MIB)
    } else if b >= MIB {
        format!("{:.1} MB/s", b / MIB)
    } else {
        format!("{:.0} KB/s", b / KIB)
    }
}

/// Compact system uptime (`3d 4h`, `4h 12m`, `18m`).
#[must_use]
pub fn format_uptime_compact(secs: u64) -> String {
    let mins = secs / 60;
    let hours = mins / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{days}d {}h", hours % 24)
    } else if hours > 0 {
        format!("{hours}h {}m", mins % 60)
    } else {
        format!("{mins}m")
    }
}

/// Ellipsize a label to at most `max_chars` Unicode characters.
#[must_use]
pub fn ellipsize(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut trimmed: String = taken.chars().take(max_chars - 1).collect();
        trimmed.push('\u{2026}');
        trimmed
    } else {
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_and_meminfo_accurately() {
        let stat = "cpu  100 20 80 700 100 0 0 0 0 0\ncpu0 50 10 40 350 50 0 0 0 0 0\n";
        assert_eq!(parse_proc_stat_cpu(stat), Some((1000, 800)));

        let mem = "MemTotal:       16777216 kB\nMemFree:         2097152 kB\nMemAvailable:   12582912 kB\n";
        let (used, total, pct) = parse_meminfo(mem);
        assert!((total - 16.0).abs() < 1e-6);
        assert!((used - 4.0).abs() < 1e-6);
        assert_eq!(pct, 25);
    }

    #[test]
    fn formats_bytes_rates_uptime_and_weather_cleanly() {
        assert_eq!(format_bytes_compact(148 * 1024 * 1024 * 1024), "148 GB");
        assert_eq!(format_bytes_compact(2_500_000_000_000), "2.3 TB");
        assert_eq!(format_rate_compact(0), "0 KB/s");
        assert_eq!(format_rate_compact(128 * 1024), "128 KB/s");
        assert_eq!(format_rate_compact(2 * 1024 * 1024), "2.0 MB/s");
        assert_eq!(format_uptime_compact(4 * 3600 + 12 * 60), "4h 12m");
        assert_eq!(format_uptime_compact(2 * 86_400 + 5 * 3600), "2d 5h");
        assert_eq!(ellipsize("Short", 10), "Short");
        assert_eq!(ellipsize("A Very Long Track Name", 10), "A Very Lo\u{2026}");

        let snap = WeatherSnapshot {
            temp_c: 20.0,
            feels_like_c: 19.0,
            humidity: 50,
            wind_kmh: 12.0,
            weather_code: 0,
            is_day: true,
            city: "Los Angeles".into(),
            location_key: String::new(),
            fetched_unix: unix_now_secs(),
        };
        assert_eq!(snap.display_temp(true), 68);
        assert_eq!(snap.display_temp(false), 20);
        assert_eq!(snap.condition(), ("\u{2600}", "Clear"));
        assert_eq!(wmo_condition(63, true), ("\u{1f327}", "Rain"));
        assert_eq!(wmo_condition(95, false), ("\u{26c8}", "Thunderstorm"));
    }

    #[test]
    fn statvfs_reads_root_volume_and_weather_cache_round_trips() {
        let root = statvfs_volume("System", Path::new("/")).unwrap();
        assert!(root.total_bytes > 0);
        assert!(root.free_bytes <= root.total_bytes);
        assert!(root.percent_used <= 100);

        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("weather.json");
        let snap = WeatherSnapshot {
            temp_c: 15.5,
            feels_like_c: 14.0,
            humidity: 60,
            wind_kmh: 8.0,
            weather_code: 2,
            is_day: true,
            city: "Seattle".into(),
            location_key: "Seattle".into(),
            fetched_unix: unix_now_secs(),
        };
        save_cached_weather(&cache, &snap);
        assert_eq!(load_cached_weather(&cache, "seattle"), Some(snap));
        assert_eq!(load_cached_weather(&cache, "Boston"), None);
    }
}
