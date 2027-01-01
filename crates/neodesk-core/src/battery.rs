// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified Linux `power_supply` sysfs battery & charger reader and human-readable status formatting.
//!
//! Used directly by the lock screen (`neodesk-lock`), sign-in screen (`neodesk-greeter`), live wallpaper,
//! strip widget, cluster AC check, and installer, and as the sysfs fallback + shared status wording for
//! `neodesk-bar` (top bar item, tooltip, screen-reader label, and Power flyout).

use std::fs;
use std::path::{Path, PathBuf};

/// Kernel sysfs directory exposing batteries and external power supplies.
pub const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";

const MICRO_W: f64 = 1e6;
const MICRO_VA: f64 = 1e12;
const FULL_PERCENT: f64 = 100.0;
const SECONDS_PER_MINUTE: f64 = 60.0;
const SECONDS_PER_HOUR: f64 = 3600.0;
const MINUTES_PER_HOUR: i64 = 60;
const MIN_RATE_W: f64 = 0.05;

/// Semantic battery state shared across sysfs and UPower readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryKind {
    /// Actively charging.
    Charging,
    /// Actively discharging.
    Discharging,
    /// Fully charged.
    Full,
    /// Connected to power, neither charging nor discharging (e.g. charge-limit threshold reached).
    NotCharging,
    /// Unknown or unspecified state.
    Unknown,
}

/// Combined reading of all present system-powering batteries and external chargers.
#[derive(Debug, Clone, PartialEq)]
pub struct BatterySnapshot {
    /// Combined charge percentage (`0.0..=100.0`).
    pub percentage: f64,
    /// Combined charging/discharging state.
    pub kind: BatteryKind,
    /// Whether an external power source (`Mains`, `USB*`, `Wireless`, `BrickID`) is online (`None` if unknown).
    pub plugged_in: Option<bool>,
    /// Positive estimated seconds until full (`Charging`) or until empty (`Discharging`/on battery).
    pub seconds_left: Option<f64>,
    /// Combined positive charge or discharge power in Watts.
    pub power_watts: Option<f64>,
    /// Combined battery health (`full / design * 100.0`).
    pub health_percent: Option<f64>,
    /// Charge cycle count (reported only for a single battery where unambiguous).
    pub charge_cycles: Option<i64>,
}

impl BatterySnapshot {
    /// Whole percent rounded down (matching kernel `capacity` and UPower display: `91.6` → `91`).
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn whole_percent(&self) -> u8 {
        if !self.percentage.is_finite() {
            return 0;
        }
        (self.percentage.clamp(0.0, FULL_PERCENT).trunc() as i64).clamp(0, 100) as u8
    }

    /// Unified human-readable status string shared by the top bar, tooltip, screen readers, and Power flyout.
    #[must_use]
    pub fn status_text(&self) -> String {
        status_text(self.plugged_in, self.kind, self.seconds_left)
    }

    /// Compact pill text for lock and sign-in screens (`"84%"` or `"⚡ 84%"` when charging).
    #[must_use]
    pub fn pill_text(&self) -> String {
        let pct = self.whole_percent();
        if self.kind == BatteryKind::Charging { format!("\u{26a1} {pct}%") } else { format!("{pct}%") }
    }
}

fn read_trimmed(path: &Path) -> String {
    fs::read_to_string(path).map_or_default(|s| s.trim().to_owned())
}

fn read_i64(path: &Path) -> Option<i64> {
    let raw = read_trimmed(path);
    let digits = raw.strip_prefix('-').unwrap_or(&raw);
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then(|| raw.parse().ok()).flatten()
}

/// Whether a Linux `power_supply` `type` string names an external charger supply (AC barrel, USB-C/PD, wireless).
#[must_use]
pub fn is_charger_type(supply_type: &str) -> bool {
    let trimmed = supply_type.trim();
    trimmed.eq_ignore_ascii_case("mains")
        || trimmed.eq_ignore_ascii_case("wireless")
        || trimmed.eq_ignore_ascii_case("brickid")
        || trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("usb")
}

/// Whether any non-device external charger in `supplies` (`/sys/class/power_supply`) reports `online == 1`.
///
/// Returns `Some(true)` if at least one external charger is online, `Some(false)` if external charger entries
/// exist and none is online, or `None` if no external charger entries exist at all.
#[must_use]
pub fn external_power_online(supplies: &Path) -> Option<bool> {
    let entries = fs::read_dir(supplies).ok()?;
    let mut saw_charger = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if read_trimmed(&path.join("scope")).eq_ignore_ascii_case("device") {
            continue;
        }
        if !is_charger_type(&read_trimmed(&path.join("type"))) {
            continue;
        }
        saw_charger = true;
        if read_trimmed(&path.join("online")) == "1" {
            return Some(true);
        }
    }
    saw_charger.then_some(false)
}

/// Whether the machine is currently running on external power (or is a desktop without any system battery).
///
/// Recognizes `Mains`, `USB*` (USB-C / USB-PD), `Wireless`, and `BrickID` chargers while ignoring peripheral
/// `scope=Device` supplies (mice, headsets, styluses, keyboards, controllers).
#[must_use]
pub fn is_on_external_power(supplies: &Path) -> bool {
    if let Some(online) = external_power_online(supplies) {
        return online;
    }
    let Ok(entries) = fs::read_dir(supplies) else {
        return true;
    };
    let has_system_battery = entries.flatten().any(|entry| {
        let path = entry.path();
        read_trimmed(&path.join("type")).eq_ignore_ascii_case("battery")
            && !read_trimmed(&path.join("scope")).eq_ignore_ascii_case("device")
            && read_trimmed(&path.join("present")) != "0"
    });
    !has_system_battery
}

/// Discover every present system-powering battery directory under `supplies` (`/sys/class/power_supply`),
/// excluding peripheral device batteries (`scope=Device`) and empty bays (`present=0`).
#[must_use]
pub fn sysfs_batteries(supplies: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(supplies) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            read_trimmed(&path.join("type")).eq_ignore_ascii_case("battery")
                && !read_trimmed(&path.join("scope")).eq_ignore_ascii_case("device")
                && read_trimmed(&path.join("present")) != "0"
                && (path.join("capacity").exists()
                    || path.join("charge_now").exists()
                    || path.join("energy_now").exists())
        })
        .collect();
    found.sort();
    found
}

struct CellReading {
    kind: BatteryKind,
    percentage: Option<f64>,
    energy_now_wh: Option<f64>,
    energy_full_wh: Option<f64>,
    energy_design_wh: Option<f64>,
    charge_now_uah: Option<f64>,
    charge_full_uah: Option<f64>,
    current_ua: Option<f64>,
    power_w: Option<f64>,
    health_pct: Option<f64>,
    time_to_empty_s: Option<f64>,
    time_to_full_s: Option<f64>,
    cycles: Option<i64>,
}

#[allow(clippy::cast_precision_loss)]
fn read_cell(battery: &Path) -> CellReading {
    let kind = match read_trimmed(&battery.join("status")).as_str() {
        "Charging" => BatteryKind::Charging,
        "Discharging" => BatteryKind::Discharging,
        "Full" => BatteryKind::Full,
        "Not charging" => BatteryKind::NotCharging,
        _ => BatteryKind::Unknown,
    };

    let voltage_uv = read_i64(&battery.join("voltage_now"))
        .filter(|v| *v > 0)
        .or_else(|| read_i64(&battery.join("voltage_avg")).filter(|v| *v > 0))
        .or_else(|| read_i64(&battery.join("voltage_min_design")).filter(|v| *v > 0))
        .map(|v| v as f64);

    let current_ua = read_i64(&battery.join("current_now"))
        .or_else(|| read_i64(&battery.join("current_avg")))
        .filter(|a| *a != 0)
        .map(|a| a.abs() as f64);

    let power_w =
        read_i64(&battery.join("power_now")).filter(|p| *p != 0).map(|p| p.abs() as f64 / MICRO_W).or_else(|| {
            match (voltage_uv, current_ua) {
                (Some(v), Some(a)) => Some(v * a / MICRO_VA),
                _ => None,
            }
        });

    let energy_wh = |energy_file: &str, charge_file: &str, allow_zero: bool| -> Option<f64> {
        if let Some(uwh) = read_i64(&battery.join(energy_file))
            && (uwh > 0 || (allow_zero && uwh == 0))
        {
            return Some(uwh as f64 / MICRO_W);
        }
        let uah = read_i64(&battery.join(charge_file))?;
        if uah < 0 || (!allow_zero && uah == 0) {
            return None;
        }
        let uv = voltage_uv?;
        Some(uah as f64 * uv / MICRO_VA)
    };

    let energy_now_wh = energy_wh("energy_now", "charge_now", true);
    let energy_full_wh = energy_wh("energy_full", "charge_full", false);
    let energy_design_wh = energy_wh("energy_full_design", "charge_full_design", false);
    let charge_now_uah = read_i64(&battery.join("charge_now")).filter(|v| *v >= 0).map(|v| v as f64);
    let charge_full_uah = read_i64(&battery.join("charge_full")).filter(|v| *v > 0).map(|v| v as f64);

    let percentage = read_i64(&battery.join("capacity"))
        .map(|c| (c as f64).clamp(0.0, FULL_PERCENT))
        .or_else(|| match (energy_now_wh, energy_full_wh) {
            (Some(now), Some(full)) if full > 0.0 => Some((FULL_PERCENT * now / full).clamp(0.0, FULL_PERCENT)),
            _ => None,
        })
        .or_else(|| match (charge_now_uah, charge_full_uah) {
            (Some(now), Some(full)) if full > 0.0 => Some((FULL_PERCENT * now / full).clamp(0.0, FULL_PERCENT)),
            _ => None,
        });

    let full_raw = read_i64(&battery.join("charge_full"))
        .filter(|v| *v > 0)
        .or_else(|| read_i64(&battery.join("energy_full")).filter(|v| *v > 0));
    let design_raw = read_i64(&battery.join("charge_full_design"))
        .filter(|v| *v > 0)
        .or_else(|| read_i64(&battery.join("energy_full_design")).filter(|v| *v > 0));
    let health_pct = match (full_raw, design_raw) {
        (Some(full), Some(design)) => Some(FULL_PERCENT * full as f64 / design as f64),
        _ => None,
    };

    let time_to_empty_s = read_i64(&battery.join("time_to_empty_now")).filter(|v| *v > 0).map(|v| v as f64);
    let time_to_full_s = read_i64(&battery.join("time_to_full_now")).filter(|v| *v > 0).map(|v| v as f64);
    let cycles = read_i64(&battery.join("cycle_count")).filter(|v| *v >= 0);

    CellReading {
        kind,
        percentage,
        energy_now_wh,
        energy_full_wh,
        energy_design_wh,
        charge_now_uah,
        charge_full_uah,
        current_ua,
        power_w,
        health_pct,
        time_to_empty_s,
        time_to_full_s,
        cycles,
    }
}

fn single_cell_seconds_left(cell: &CellReading) -> Option<f64> {
    match cell.kind {
        BatteryKind::Charging => cell
            .time_to_full_s
            .or_else(|| {
                let (now, full, rate) = (cell.energy_now_wh?, cell.energy_full_wh?, cell.power_w?);
                (full > now && rate > MIN_RATE_W).then_some((full - now) / rate * SECONDS_PER_HOUR)
            })
            .or_else(|| {
                let (now, full, cur) = (cell.charge_now_uah?, cell.charge_full_uah?, cell.current_ua?);
                (full > now && cur > 0.0).then_some((full - now) / cur * SECONDS_PER_HOUR)
            }),
        BatteryKind::Discharging => cell
            .time_to_empty_s
            .or_else(|| {
                let (now, rate) = (cell.energy_now_wh?, cell.power_w?);
                (now > 0.0 && rate > MIN_RATE_W).then_some(now / rate * SECONDS_PER_HOUR)
            })
            .or_else(|| {
                let (now, cur) = (cell.charge_now_uah?, cell.current_ua?);
                (now > 0.0 && cur > 0.0).then_some(now / cur * SECONDS_PER_HOUR)
            }),
        _ => None,
    }
}

fn combine_multi_state_and_power(cells: &[CellReading]) -> (BatteryKind, Option<f64>) {
    let has_charging = cells.iter().any(|c| c.kind == BatteryKind::Charging);
    let has_discharging = cells.iter().any(|c| c.kind == BatteryKind::Discharging);
    if has_charging && has_discharging {
        let charging_w: f64 = cells.iter().filter(|c| c.kind == BatteryKind::Charging).filter_map(|c| c.power_w).sum();
        let discharging_w: f64 =
            cells.iter().filter(|c| c.kind == BatteryKind::Discharging).filter_map(|c| c.power_w).sum();
        if charging_w > 0.0 || discharging_w > 0.0 {
            let net = charging_w - discharging_w;
            if net > 0.0 {
                return (BatteryKind::Charging, Some(net));
            }
            if net < 0.0 {
                return (BatteryKind::Discharging, Some(-net));
            }
            return (BatteryKind::Charging, None);
        }
        return (BatteryKind::Charging, None);
    }
    let kind = if has_charging {
        BatteryKind::Charging
    } else if has_discharging {
        BatteryKind::Discharging
    } else if cells.iter().any(|c| c.kind == BatteryKind::NotCharging) {
        BatteryKind::NotCharging
    } else if cells.iter().all(|c| c.kind == BatteryKind::Full) {
        BatteryKind::Full
    } else {
        BatteryKind::Unknown
    };
    let total_w: f64 = cells.iter().filter_map(|c| c.power_w).sum();
    (kind, (total_w > 0.0).then_some(total_w))
}

/// Read and aggregate all present system batteries and external chargers under `supplies` (`/sys/class/power_supply`).
///
/// Returns `None` when no present system battery exists (e.g. a desktop, or a machine with only wireless
/// peripheral batteries marked `scope=Device`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn read_sysfs(supplies: &Path) -> Option<BatterySnapshot> {
    let paths = sysfs_batteries(supplies);
    if paths.is_empty() {
        return None;
    }
    let plugged_in = external_power_online(supplies);
    let cells: Vec<CellReading> = paths.iter().map(|p| read_cell(p)).collect();

    if cells.len() == 1 {
        let cell = &cells[0];
        return Some(BatterySnapshot {
            percentage: cell.percentage?,
            kind: cell.kind,
            plugged_in,
            seconds_left: single_cell_seconds_left(cell),
            power_watts: cell.power_w,
            health_percent: cell.health_pct,
            charge_cycles: cell.cycles,
        });
    }

    let (percentage, total_energy_now, total_energy_full) = if cells.iter().all(|c| c.energy_full_wh.is_some()) {
        let mut energy_now = 0.0;
        let mut energy_full = 0.0;
        for c in &cells {
            let full = c.energy_full_wh.unwrap_or(0.0);
            let now = match (c.energy_now_wh, c.percentage) {
                (Some(e), Some(pct)) if ((e / full) * FULL_PERCENT - pct).abs() <= 1.0 => e,
                (_, Some(pct)) => full * (pct / FULL_PERCENT),
                (Some(e), None) => e,
                (None, None) => 0.0,
            };
            energy_now += now;
            energy_full += full;
        }
        let pct = (FULL_PERCENT * energy_now / energy_full).clamp(0.0, FULL_PERCENT);
        (pct, Some(energy_now), Some(energy_full))
    } else if cells.iter().all(|c| c.charge_full_uah.is_some()) {
        let mut charge_now = 0.0;
        let mut charge_full = 0.0;
        for c in &cells {
            let full = c.charge_full_uah.unwrap_or(0.0);
            let now = match (c.charge_now_uah, c.percentage) {
                (Some(q), Some(pct)) if ((q / full) * FULL_PERCENT - pct).abs() <= 1.0 => q,
                (_, Some(pct)) => full * (pct / FULL_PERCENT),
                (Some(q), None) => q,
                (None, None) => 0.0,
            };
            charge_now += now;
            charge_full += full;
        }
        ((FULL_PERCENT * charge_now / charge_full).clamp(0.0, FULL_PERCENT), None, None)
    } else {
        let pcts: Vec<f64> = cells.iter().filter_map(|c| c.percentage).collect();
        if pcts.is_empty() {
            return None;
        }
        let mean = pcts.iter().sum::<f64>() / pcts.len() as f64;
        (mean.clamp(0.0, FULL_PERCENT), None, None)
    };

    let (kind, power_watts) = combine_multi_state_and_power(&cells);
    let seconds_left = match (kind, total_energy_now, total_energy_full, power_watts) {
        (BatteryKind::Discharging, Some(now), _, Some(rate)) if now > 0.0 && rate > MIN_RATE_W => {
            Some(now / rate * SECONDS_PER_HOUR)
        }
        (BatteryKind::Charging, Some(now), Some(full), Some(rate)) if full > now && rate > MIN_RATE_W => {
            Some((full - now) / rate * SECONDS_PER_HOUR)
        }
        _ => None,
    };

    let mut design_full = 0.0;
    let mut design_cap = 0.0;
    for c in &cells {
        if let (Some(full), Some(design)) = (c.energy_full_wh, c.energy_design_wh) {
            design_full += full;
            design_cap += design;
        }
    }
    let health_percent = if design_cap > 0.0 {
        Some(FULL_PERCENT * design_full / design_cap)
    } else {
        let healths: Vec<f64> = cells.iter().filter_map(|c| c.health_pct).collect();
        (!healths.is_empty()).then(|| healths.iter().sum::<f64>() / healths.len() as f64)
    };

    Some(BatterySnapshot {
        percentage,
        kind,
        plugged_in,
        seconds_left,
        power_watts,
        health_percent,
        charge_cycles: None,
    })
}

/// Read compact battery pill text (`"84%"` or `"⚡ 84%"`) from `supplies` (`/sys/class/power_supply`).
#[must_use]
pub fn read_pill(supplies: &Path) -> Option<String> {
    read_sysfs(supplies).map(|snap| snap.pill_text())
}

/// Format a remaining duration of at least one minute as `"2 h 5 min"` or `"45 min"`.
///
/// Returns `None` when `seconds` is non-finite, non-positive, or under one minute.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn format_duration(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds < SECONDS_PER_MINUTE {
        return None;
    }
    let minutes = (seconds / SECONDS_PER_MINUTE).floor() as i64;
    if minutes >= MINUTES_PER_HOUR {
        Some(format!("{} h {} min", minutes.div_euclid(MINUTES_PER_HOUR), minutes.rem_euclid(MINUTES_PER_HOUR)))
    } else {
        Some(format!("{minutes} min"))
    }
}

fn discharging_status(base: &str, seconds_left: Option<f64>) -> String {
    match seconds_left.filter(|s| s.is_finite() && *s > 0.0) {
        Some(seconds) => match format_duration(seconds) {
            Some(dur) => format!("{base}, {dur} left"),
            None => format!("{base}, less than 1 min left"),
        },
        None => base.to_owned(),
    }
}

/// Single source of truth for battery status wording across the Power flyout, top-bar tooltip, and screen readers.
///
/// - `plugged_in`: `Some(true)` when external power is connected (`OnBattery == false` or charger `online == 1`),
///   `Some(false)` when running on battery (`OnBattery == true`), `None` when charger presence is unknown.
/// - `kind`: combined battery cell state (`Charging`, `Discharging`, `Full`, `NotCharging`, `Unknown`).
/// - `seconds_left`: positive seconds until full (`Charging`) or until empty (`Discharging`/on battery).
#[must_use]
pub fn status_text(plugged_in: Option<bool>, kind: BatteryKind, seconds_left: Option<f64>) -> String {
    match kind {
        BatteryKind::Charging => match seconds_left.filter(|s| s.is_finite() && *s > 0.0) {
            Some(seconds) => match format_duration(seconds) {
                Some(dur) => format!("Charging, full in {dur}"),
                None => "Charging, almost full".to_owned(),
            },
            None => "Charging".to_owned(),
        },
        BatteryKind::Discharging => {
            let base = if plugged_in == Some(true) { "Plugged in, but still using the battery" } else { "On battery" };
            discharging_status(base, seconds_left)
        }
        BatteryKind::Full => {
            if plugged_in == Some(false) {
                discharging_status("On battery", seconds_left)
            } else {
                "Plugged in, fully charged".to_owned()
            }
        }
        BatteryKind::NotCharging | BatteryKind::Unknown => {
            if plugged_in == Some(false) {
                discharging_status("On battery", seconds_left)
            } else {
                "Plugged in, not charging".to_owned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).expect("create supply dir");
        for (k, v) in files {
            fs::write(dir.join(k), format!("{v}\n")).expect("write supply file");
        }
    }

    #[test]
    fn status_text_covers_all_unified_cases() {
        assert_eq!(status_text(Some(true), BatteryKind::Charging, Some(30.0)), "Charging, almost full");
        assert_eq!(status_text(Some(true), BatteryKind::Charging, Some(5400.0)), "Charging, full in 1 h 30 min");
        assert_eq!(status_text(Some(true), BatteryKind::Charging, None), "Charging");
        assert_eq!(status_text(Some(true), BatteryKind::Discharging, None), "Plugged in, but still using the battery");
        assert_eq!(
            status_text(Some(true), BatteryKind::Discharging, Some(9000.0)),
            "Plugged in, but still using the battery, 2 h 30 min left"
        );
        assert_eq!(status_text(Some(false), BatteryKind::Discharging, Some(45.0)), "On battery, less than 1 min left");
        assert_eq!(status_text(Some(true), BatteryKind::Full, None), "Plugged in, fully charged");
        assert_eq!(status_text(Some(false), BatteryKind::Full, None), "On battery");
        assert_eq!(status_text(Some(true), BatteryKind::NotCharging, None), "Plugged in, not charging");
        assert_eq!(status_text(Some(true), BatteryKind::Unknown, None), "Plugged in, not charging");
        assert_eq!(status_text(Some(false), BatteryKind::Unknown, Some(3600.0)), "On battery, 1 h 0 min left");
    }

    #[test]
    fn recognizes_usb_c_and_mains_chargers_and_skips_device_peripherals() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Desktop with only a wireless mouse battery -> no system battery, considered on external power.
        write_supply(
            tmp.path(),
            "hidpp_battery_0",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "15"), ("status", "Discharging")],
        );
        assert_eq!(read_sysfs(tmp.path()), None);
        assert_eq!(read_pill(tmp.path()), None);
        assert!(is_on_external_power(tmp.path()));

        // Add laptop battery + USB-C PD charger (no Mains directory, as on USB-C-only laptops).
        write_supply(
            tmp.path(),
            "macsmc-battery",
            &[("type", "Battery"), ("present", "1"), ("capacity", "50"), ("status", "Discharging")],
        );
        write_supply(tmp.path(), "ucsi-source-psy-1", &[("type", "USB_PD"), ("scope", "System"), ("online", "1")]);
        // Peripheral USB device charger entry must not fool system charger check when system charger goes offline.
        write_supply(tmp.path(), "hid-usb-mouse", &[("type", "USB"), ("scope", "Device"), ("online", "1")]);

        assert_eq!(external_power_online(tmp.path()), Some(true));
        assert!(is_on_external_power(tmp.path()));
        let snap = read_sysfs(tmp.path()).expect("system battery");
        assert_eq!(snap.whole_percent(), 50);
        assert_eq!(snap.status_text(), "Plugged in, but still using the battery");

        // Unplug USB-C charger: peripheral Device entry is ignored, so laptop is now on battery.
        fs::write(tmp.path().join("ucsi-source-psy-1/online"), "0\n").expect("unplug");
        assert_eq!(external_power_online(tmp.path()), Some(false));
        assert!(!is_on_external_power(tmp.path()));
        let unplugged = read_sysfs(tmp.path()).expect("system battery");
        assert_eq!(unplugged.status_text(), "On battery");
    }

    #[test]
    fn aggregates_multiple_batteries_and_skips_peripheral_in_pill() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Put a peripheral headset battery alphabetically BEFORE system batteries to prove it is skipped.
        write_supply(
            tmp.path(),
            "00_headset",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "10"), ("status", "Discharging")],
        );
        write_supply(
            tmp.path(),
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("capacity", "50"),
                ("status", "Discharging"),
                ("energy_now", "25000000"),
                ("energy_full", "50000000"),
                ("energy_full_design", "55000000"),
                ("power_now", "10000000"),
            ],
        );
        write_supply(
            tmp.path(),
            "BAT1",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("capacity", "100"),
                ("status", "Full"),
                ("energy_now", "150000000"),
                ("energy_full", "150000000"),
                ("energy_full_design", "150000000"),
                ("power_now", "5000000"),
            ],
        );
        write_supply(tmp.path(), "AC", &[("type", "Mains"), ("online", "0")]);

        // Weighted: (25 + 150) / (50 + 150) = 87.5% -> 87%, draw = 15 W, tte = 175/15 h = 11 h 40 min.
        let snap = read_sysfs(tmp.path()).expect("combined snapshot");
        assert_eq!(snap.whole_percent(), 87);
        assert_eq!(snap.status_text(), "On battery, 11 h 40 min left");
        assert_eq!(read_pill(tmp.path()).as_deref(), Some("87%"));
        assert!((snap.power_watts.expect("watts") - 15.0).abs() < 1e-6);
        assert!((snap.health_percent.expect("health") - 97.560_975_6).abs() < 0.01);
        assert_eq!(snap.charge_cycles, None);
    }
}
