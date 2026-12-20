// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The battery as Waybar's battery module reads it (`neodesk.bar.sources`, after Waybar's src/modules/battery.cpp at
//! tag 0.16.0): the capacity, the state and the time estimate.
//!
//! Values are the kernel's: µA, µAh, µV, µW, µWh and seconds. Waybar adds them up over every battery in C integers,
//! then works out the estimate in C floats; the Python reference does the integer part in Python integers (floor
//! division), reproduced here in 128-bit integers.

use std::fs;
use std::path::{Path, PathBuf};

use crate::text::{BatteryState, Power, f32_of};

/// Where the kernel lists the power supplies.
pub const POWER_SUPPLY: &str = "/sys/class/power_supply";
const MICRO: i128 = 1_000_000;
const PERCENT: i128 = 100;
const SECONDS_PER_HOUR: f64 = 3600.0;
/// Waybar's totals are unsigned 32-bit: a negative difference wraps around.
const UINT32: i128 = 1 << 32;
/// `status_gt`: the earlier, the "greater".
const STATUS_ORDER: [&str; 4] = ["Unknown", "Full", "Not charging", "Discharging"];

/// One battery's attributes as Waybar reads them (None: missing or not a number).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    /// The battery's state ("" when it has none).
    pub status: String,
    /// `current_now`, else `current_avg`; made positive.
    pub current_now: Option<i128>,
    /// `time_to_empty_now`.
    pub time_to_empty_now: Option<i128>,
    /// `time_to_full_now`.
    pub time_to_full_now: Option<i128>,
    /// `voltage_now`, else `voltage_avg`.
    pub voltage_now: Option<i128>,
    /// `charge_full`.
    pub charge_full: Option<i128>,
    /// `charge_full_design`.
    pub charge_full_design: Option<i128>,
    /// `charge_now`.
    pub charge_now: Option<i128>,
    /// `power_now`, made positive.
    pub power_now: Option<i128>,
    /// `energy_now`.
    pub energy_now: Option<i128>,
    /// `energy_full`.
    pub energy_full: Option<i128>,
    /// `energy_full_design`.
    pub energy_full_design: Option<i128>,
    /// The kernel's capacity, used only when neither charge nor energy gives one.
    pub capacity: Option<i128>,
}

/// What Waybar takes for the charger: the last power supply listed with an `online` or `status` file.
///
/// Waybar does not check its type, so on a machine that lists the battery after the charger (the owner's MacBook:
/// ADP1, BAT0) it is the battery, which has no `online`; a missing `online` is false.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// Whether it says it is online.
    pub online: bool,
    /// Its own state.
    pub status: String,
}

fn status_greater(a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    for (rank, name) in STATUS_ORDER.iter().enumerate() {
        if a == *name {
            return !STATUS_ORDER[..rank].contains(&b);
        }
    }
    false
}

/// Python's `int()` of one word: an optional sign, then digits (single underscores between them allowed).
fn python_int(word: &str) -> Option<i128> {
    let digits = word.strip_prefix(['+', '-']).unwrap_or(word);
    let valid = !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
    if !valid {
        return None;
    }
    let value: i128 = digits.replace('_', "").parse().ok()?;
    Some(if word.starts_with('-') { -value } else { value })
}

fn read_text(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The integer at the start of a kernel attribute (`std::ifstream >> n`), or None.
fn number(path: &Path) -> Option<i128> {
    read_text(path)?.split_whitespace().next().and_then(python_int)
}

/// The first line of an attribute (`std::getline`), or None when it is missing or empty.
fn line(path: &Path) -> Option<String> {
    let text = read_text(path)?;
    if text.is_empty() {
        return None;
    }
    Some(text.split_inclusive('\n').next().unwrap_or("").trim_end_matches('\n').to_owned())
}

/// The first word of an attribute (`std::ifstream >> s`), "" when there is none.
fn word(path: &Path) -> String {
    line(path).unwrap_or_default().split_whitespace().next().unwrap_or("").to_owned()
}

/// A battery's attributes, read as Waybar reads them (without a status of its own, the charger's).
#[must_use]
pub fn read_cell(folder: &Path, adapter: Option<&Path>) -> Cell {
    let mut status = line(&folder.join("status"));
    if status.is_none()
        && let Some(adapter) = adapter
    {
        status = line(&adapter.join("status"));
    }
    let attribute = |name: &str| number(&folder.join(name));
    Cell {
        status: status.unwrap_or_default(),
        current_now: attribute("current_now").or_else(|| attribute("current_avg")).map(i128::abs),
        time_to_empty_now: attribute("time_to_empty_now"),
        time_to_full_now: attribute("time_to_full_now"),
        voltage_now: attribute("voltage_now").or_else(|| attribute("voltage_avg")),
        charge_full: attribute("charge_full"),
        charge_full_design: attribute("charge_full_design"),
        charge_now: attribute("charge_now"),
        power_now: attribute("power_now").map(i128::abs),
        energy_now: attribute("energy_now"),
        energy_full: attribute("energy_full"),
        energy_full_design: attribute("energy_full_design"),
        capacity: attribute("capacity"),
    }
}

/// Waybar's test: capacity or `charge_now`, uevent and status, of type Battery, and not a device's own battery.
fn is_battery(folder: &Path) -> bool {
    if !(folder.join("capacity").exists() || folder.join("charge_now").exists()) {
        return false;
    }
    if !(folder.join("uevent").exists() && folder.join("status").exists()) {
        return false;
    }
    word(&folder.join("type")) == "Battery" && word(&folder.join("scope")).to_lowercase() != "device"
}

/// Python's floor division.
fn div(a: i128, b: i128) -> i128 {
    let quotient = a / b;
    if a % b != 0 && ((a < 0) != (b < 0)) { quotient - 1 } else { quotient }
}

/// C's `round` and `lround` as the reference writes them: `int(value + 0.5)`.
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
fn round_half(value: f64) -> i128 {
    (value + 0.5).trunc() as i128
}

#[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
fn float(value: i128) -> f64 {
    value as f64
}

/// One battery's values while Waybar works out the missing ones from the others (None: not known).
#[derive(Debug, Clone, Default)]
struct Values {
    current: Option<i128>,
    voltage: Option<i128>,
    power: Option<i128>,
    charge_now: Option<i128>,
    charge_full: Option<i128>,
    energy: Option<i128>,
    energy_full: Option<i128>,
    capacity: Option<i128>,
}

fn nonzero(value: Option<i128>) -> Option<i128> {
    value.filter(|v| *v != 0)
}

/// From charge, else energy, else the kernel's own figure.
fn capacity_of(cell: &Cell) -> Option<i128> {
    if let (Some(now), Some(full)) = (cell.charge_now, nonzero(cell.charge_full)) {
        return Some(round_half(float(PERCENT * now) / float(full)));
    }
    if let (Some(now), Some(full)) = (cell.energy_now, nonzero(cell.energy_full)) {
        return Some(round_half(float(PERCENT * now) / float(full)));
    }
    cell.capacity
}

fn voltage_from_energy(v: &mut Values) {
    let Some(energy) = v.energy else { return };
    if let Some(charge_now) = nonzero(v.charge_now) {
        v.voltage = Some(div(MICRO * energy, charge_now));
    } else if let (Some(capacity), Some(charge_full)) = (v.capacity, v.charge_full) {
        v.charge_now = Some(div(charge_full * capacity, PERCENT));
        if charge_full != 0 && capacity != 0 {
            v.voltage = Some(div(div(MICRO * energy * PERCENT, charge_full), capacity));
        }
    }
}

fn voltage_from_energy_full(v: &mut Values) {
    let Some(energy_full) = v.energy_full else { return };
    if let Some(charge_full) = nonzero(v.charge_full) {
        v.voltage = Some(div(MICRO * energy_full, charge_full));
    } else if let (Some(charge_now), Some(capacity)) = (v.charge_now, v.capacity) {
        if capacity != 0 {
            v.charge_full = Some(div(PERCENT * charge_now, capacity));
        }
        if charge_now != 0 {
            v.voltage = Some(div(PERCENT * PERCENT * energy_full * capacity, charge_now));
        }
    }
}

/// Without a voltage: from power and current, the design figures, or energy and charge.
fn voltage(v: &mut Values, cell: &Cell) {
    if v.voltage.is_some() {
        return;
    }
    if let (Some(power), Some(current)) = (v.power, nonzero(v.current)) {
        v.voltage = Some(div(MICRO * power, current));
    } else if let (Some(design), Some(charge_design)) = (cell.energy_full_design, nonzero(cell.charge_full_design)) {
        v.voltage = Some(div(MICRO * design, charge_design));
    } else if v.energy.is_some() {
        voltage_from_energy(v);
    } else {
        voltage_from_energy_full(v);
    }
}

/// Without a capacity: from charge and energy.
fn missing_capacity(v: &mut Values, voltage: i128) {
    if let (Some(charge_now), Some(energy_full)) = (v.charge_now, v.energy_full) {
        if energy_full != 0 {
            v.capacity = Some(div(div(charge_now * voltage, PERCENT * PERCENT), energy_full));
        }
    } else if let (Some(charge_full), Some(energy)) = (v.charge_full, v.energy) {
        if v.charge_now.is_none() && voltage != 0 {
            v.charge_now = Some(div(MICRO * energy, voltage));
        }
        if voltage != 0 && charge_full != 0 {
            v.capacity = Some(div(div(PERCENT * MICRO * energy, voltage), charge_full));
        }
    }
}

/// Without energy figures: from charge and voltage, or the capacity.
fn energies(v: &mut Values, voltage: i128) {
    if v.energy.is_none() {
        if let Some(charge_now) = v.charge_now {
            v.energy = Some(div(charge_now * voltage, MICRO));
        } else if let (Some(capacity), Some(charge_full)) = (v.capacity, v.charge_full) {
            v.energy = Some(div(div(voltage * capacity * charge_full, MICRO), PERCENT));
        } else if let (Some(capacity), Some(energy_full)) = (v.capacity, nonzero(v.energy_full)) {
            v.energy = Some(div(capacity * energy_full, PERCENT));
        }
    }
    if v.energy_full.is_none() {
        if let Some(charge_full) = v.charge_full {
            v.energy_full = Some(div(charge_full * voltage, MICRO));
        } else if let (Some(charge_now), Some(capacity)) = (v.charge_now, nonzero(v.capacity)) {
            v.energy_full = Some(div(div(charge_now * voltage, capacity), PERCENT * PERCENT));
        } else if let (Some(capacity), Some(energy)) = (nonzero(v.capacity), nonzero(v.energy)) {
            v.energy_full = Some(div(PERCENT * energy, capacity));
        }
    }
}

/// Work out what the battery does not report, step for step as Waybar's `getInfos`.
fn derive(cell: &Cell) -> Values {
    let mut v = Values {
        current: cell.current_now,
        voltage: cell.voltage_now,
        power: cell.power_now,
        charge_now: cell.charge_now,
        charge_full: cell.charge_full,
        energy: cell.energy_now,
        energy_full: cell.energy_full,
        capacity: capacity_of(cell),
    };
    voltage(&mut v, cell);
    if let Some(volts) = v.voltage {
        if v.capacity.is_none() {
            missing_capacity(&mut v, volts);
        }
        energies(&mut v, volts);
        if v.power.is_none()
            && let Some(current) = v.current
        {
            v.power = Some(div(volts * current, MICRO));
        }
    }
    v
}

/// Every battery's values added up (None: no battery had one).
struct Totals {
    capacity: Option<i128>,
    power: Option<i128>,
    energy: Option<i128>,
    energy_full: Option<i128>,
}

fn total(values: impl Iterator<Item = Option<i128>>) -> Option<i128> {
    let present: Vec<i128> = values.flatten().collect();
    (!present.is_empty()).then(|| present.iter().sum::<i128>().rem_euclid(UINT32))
}

fn totals(cells: &[Cell]) -> Totals {
    let derived: Vec<Values> = cells.iter().map(derive).collect();
    Totals {
        capacity: total(derived.iter().map(|d| d.capacity)),
        power: total(derived.iter().map(|d| d.power)),
        energy: total(derived.iter().map(|d| d.energy)),
        energy_full: total(derived.iter().map(|d| d.energy_full)),
    }
}

/// Waybar's `time_remaining`: hours to empty (> 0) or to full (< 0), 0 without an estimate.
fn hours(status: &str, cells: &[Cell], totals: &Totals) -> f64 {
    let to_empty = cells.iter().filter_map(|c| c.time_to_empty_now).next_back();
    let to_full = cells.iter().filter_map(|c| c.time_to_full_now).next_back();
    let (power, energy, energy_full) = (totals.power, totals.energy, totals.energy_full);
    if status == Power::Discharging.name() {
        if let Some(seconds) = to_empty {
            return if seconds == 0 { 0.0 } else { f32_of(f32_of(float(seconds)) / SECONDS_PER_HOUR) };
        }
        if let (Some(power), Some(energy)) = (power, energy) {
            return if power == 0 { 0.0 } else { f32_of(f32_of(float(energy)) / float(power)) };
        }
    }
    if status == Power::Charging.name() {
        if let Some(seconds) = to_full {
            return if seconds == 0 { 0.0 } else { (-f32_of(f32_of(float(seconds)) / SECONDS_PER_HOUR)).min(0.0) };
        }
        if let (Some(energy), Some(energy_full), Some(power)) = (energy, energy_full, nonzero(power)) {
            let missing = f32_of(float((energy_full - energy).rem_euclid(UINT32)));
            return f32_of(-missing / f32_of(float(power))).min(0.0);
        }
    }
    0.0
}

/// The capacity shown: the batteries' average (C float), else energy over full energy, rounded, at most 100.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // C float arithmetic, as Waybar's
fn percent(totals: &Totals, batteries: usize) -> i64 {
    let mut shown = 0.0;
    if let Some(capacity) = totals.capacity {
        if capacity > 0 {
            shown = f32_of(f32_of(float(capacity)) / batteries as f64);
        } else if let (Some(full), Some(energy)) = (nonzero(totals.energy_full), totals.energy) {
            shown = f32_of(f32_of(f32_of(float(energy)) * 100.0) / f32_of(float(full)));
        }
    }
    round_half(shown.min(100.0)) as i64
}

/// The "smallest" battery state, Plugged when the charger is online and does not itself say discharging.
fn reported_status(cells: &[Cell], adapter: Option<&Adapter>) -> String {
    let mut status = Power::Unknown.name().to_owned();
    for cell in cells {
        if status_greater(&status, &cell.status) {
            status.clone_from(&cell.status);
        }
    }
    if let Some(adapter) = adapter
        && (status == Power::Discharging.name() || status == Power::NotCharging.name())
        && adapter.online
    {
        return if adapter.status == Power::Discharging.name() { status } else { Power::Plugged.name().to_owned() };
    }
    status
}

/// Waybar's `getAdapterStatus`, for a battery whose state is unknown.
fn adapter_status(capacity: i64, adapter: &Adapter) -> &'static str {
    if capacity == 100 {
        Power::Full.name()
    } else if adapter.online && adapter.status != Power::Discharging.name() {
        Power::Plugged.name()
    } else {
        Power::Discharging.name()
    }
}

/// What Waybar's battery module shows for `cells` and the charger (None: no battery, the item is hidden).
#[must_use]
pub fn battery_state(cells: &[Cell], adapter: Option<&Adapter>) -> Option<BatteryState> {
    if cells.is_empty() {
        return None;
    }
    let mut status = reported_status(cells, adapter);
    let totals = totals(cells);
    let hours = hours(&status, cells, &totals);
    let capacity = percent(&totals, cells.len());
    // "some batteries can stay stuck reporting they're charging"
    if capacity == 100 && status == Power::Charging.name() {
        Power::Full.name().clone_into(&mut status);
    }
    if status == Power::Unknown.name()
        && let Some(adapter) = adapter
    {
        adapter_status(capacity, adapter).clone_into(&mut status);
    }
    let power = Power::from_name(&status).unwrap_or(Power::Unknown);
    Some(BatteryState { capacity, power, hours })
}

/// The folders in `folder` in the order the kernel lists them (Waybar's `directory_iterator`).
fn listed(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            found.push(path);
        }
    }
    Ok(found)
}

/// The batteries and the charger as Waybar's battery module reads them, or None with no battery.
///
/// The order the power supplies are listed in decides which one Waybar takes for the charger.
#[must_use]
pub fn read(supply: &Path) -> Option<BatteryState> {
    let folders = listed(supply).ok()?;
    let charger = folders.iter().rfind(|f| f.join("online").exists() || f.join("status").exists());
    let adapter = charger.map(|charger| Adapter {
        online: number(&charger.join("online")).is_some_and(|n| n != 0),
        status: line(&charger.join("status")).unwrap_or_default(),
    });
    let mut batteries: Vec<&PathBuf> = folders.iter().filter(|f| is_battery(f)).collect();
    batteries.sort();
    let cells: Vec<Cell> = batteries.iter().map(|folder| read_cell(folder, charger.map(PathBuf::as_path))).collect();
    battery_state(&cells, adapter.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(folder: &Path, files: &[(&str, &str)]) {
        fs::create_dir_all(folder).unwrap();
        for (name, text) in files {
            fs::write(folder.join(name), text).unwrap();
        }
    }

    #[test]
    fn a_discharging_battery_gives_its_estimate() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("ADP1"), &[("online", "0\n"), ("type", "Mains\n")]);
        write(
            &root.path().join("BAT0"),
            &[
                ("type", "Battery\n"),
                ("uevent", ""),
                ("status", "Discharging\n"),
                ("capacity", "57\n"),
                ("energy_now", "28500000\n"),
                ("energy_full", "50000000\n"),
                ("power_now", "9500000\n"),
            ],
        );
        let state = read(root.path()).unwrap();
        assert_eq!((state.capacity, state.power), (57, Power::Discharging));
        assert_eq!(crate::text::battery_tooltip(Some(&state)), "Empty in 3 h 0 min");
    }

    #[test]
    fn no_battery_hides_the_item() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("ADP1"), &[("online", "1\n")]);
        assert_eq!(read(root.path()), None);
        assert_eq!(read(&root.path().join("missing")), None);
    }

    #[test]
    fn python_int_takes_what_python_takes() {
        assert_eq!(python_int("+5"), Some(5));
        assert_eq!(python_int("-1_000"), Some(-1000));
        assert_eq!(python_int("1__0"), None);
        assert_eq!(python_int("x"), None);
        assert_eq!(div(-7, 2), -4);
    }
}
