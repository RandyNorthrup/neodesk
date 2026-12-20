// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Backlights (the screen, the keyboard): read from sysfs, set through logind, no root needed at the seat
//! (`neodesk.settings.backends.backlight`).

use std::fs;
use std::path::{Path, PathBuf};

use glib::Variant;
use glib::prelude::*;

use crate::players::{Bus, plain};

/// logind's bus name.
pub const LOGIND: &str = "org.freedesktop.login1";
/// This session's object.
pub const SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";
const PERCENT: i64 = 100;
/// The screens.
pub const SCREENS: &str = "/sys/class/backlight";
/// The LEDs (keyboard backlights among them).
pub const LEDS: &str = "/sys/class/leds";
/// The part of a keyboard backlight's LED name every driver uses.
pub const KEYBOARD_LIGHT: &str = "kbd_backlight";

/// The system bus, reached when a light is set (as the reference's `Backlight` without a bus): a process started
/// without one still runs, and only a key that needs logind says it cannot reach it. GIO keeps the connection once
/// made, so a call reuses it.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemBus;

impl Bus for SystemBus {
    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
        reply: Option<&glib::VariantTy>,
    ) -> Result<Variant, glib::Error> {
        let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)?;
        Bus::call(&bus, name, path, interface, method, args, reply)
    }
}

/// A light that cannot be read or set; the message says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklightError(pub String);

impl std::fmt::Display for BacklightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BacklightError {}

/// The raw level `steps` steps from `current`, a step being `step_percent` of `top` (at least one unit).
///
/// The result stays between `lowest` and `top`: a screen keeps a little light (it is never fully dark), a keyboard
/// may go off. This is desktop-osd's arithmetic, so a key press moves the light as it always did.
#[must_use]
pub fn stepped(current: i64, top: i64, steps: i64, step_percent: i64, lowest: i64) -> i64 {
    lowest.max(top.min(current + steps * 1.max((top * step_percent).div_euclid(PERCENT))))
}

/// Python's `round(x)`: halves to even.
#[allow(clippy::cast_possible_truncation)] // percentages and raw levels are small
fn round_half_even(value: f64) -> i64 {
    value.round_ties_even() as i64
}

#[allow(clippy::cast_precision_loss)] // raw levels are small
fn percent_of(now: i64, top: i64) -> i64 {
    round_half_even(now as f64 * PERCENT as f64 / top as f64)
}

/// The first device in `root` whose name contains `matching` (subsystem "backlight" or "leds").
pub struct Backlight<B: Bus> {
    subsystem: String,
    root: PathBuf,
    matching: String,
    bus: B,
    minimum: i64,
}

impl<B: Bus> Backlight<B> {
    /// `minimum` percent keeps a screen from going fully dark; keyboards may go to 0. `bus` is the system bus.
    pub fn new(subsystem: &str, root: &Path, matching: &str, bus: B, minimum: i64) -> Self {
        Self { subsystem: subsystem.to_owned(), root: root.to_path_buf(), matching: matching.to_owned(), bus, minimum }
    }

    /// The device folder, or None when there is no adjustable light.
    #[must_use]
    pub fn device(&self) -> Option<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(&self.root)
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.join("max_brightness").exists())
            .filter(|path| path.file_name().is_some_and(|n| n.to_string_lossy().contains(&self.matching)))
            .collect();
        found.sort();
        found.into_iter().next()
    }

    /// The level in percent (None: no adjustable light).
    ///
    /// On desktop PCs without an internal laptop `/sys/class/backlight`, falls through automatically to DDC/CI
    /// hardware brightness on the first external monitor (`crate::ddc`).
    #[must_use]
    pub fn percent(&self) -> Option<i64> {
        if let Some(device) = self.device() {
            let (now, top) = levels(&device).ok()?;
            return Some(percent_of(now, top));
        }
        if self.uses_ddc() {
            let monitors = crate::ddc::list_displays().ok()?;
            let first = monitors.first()?;
            let pct = crate::ddc::get_brightness(first.display_num).ok()?;
            return Some(i64::from(pct));
        }
        None
    }

    /// Move the light `steps` steps (see [`stepped`]) through logind (or DDC/CI on external desktop monitors); the
    /// level in percent afterwards.
    ///
    /// The level is read back from the device after the change, so it is what the light is now.
    ///
    /// # Errors
    /// There is no adjustable light, it cannot be read, or logind/DDC did not change it.
    pub fn step(&self, steps: i64, step_percent: i64, lowest: i64) -> Result<i64, BacklightError> {
        if let Some(device) = self.device() {
            let (mut now, mut top) = levels(&device)?;
            let value = stepped(now, top, steps, step_percent, lowest);
            if value != now {
                self.set_raw(&device, value)?;
                (now, top) = levels(&device)?;
            }
            return Ok(percent_of(now, top));
        }
        if self.uses_ddc() {
            let monitors = crate::ddc::list_displays().map_err(BacklightError)?;
            let first = monitors.first().ok_or_else(|| BacklightError("this light cannot be adjusted".to_owned()))?;
            let current = i64::from(crate::ddc::get_brightness(first.display_num).map_err(BacklightError)?);
            let next = (current + steps * step_percent).clamp(self.minimum.max(lowest), PERCENT);
            let next_u8 = u8::try_from(next).unwrap_or(100);
            crate::ddc::set_brightness(first.display_num, next_u8).map_err(BacklightError)?;
            return Ok(i64::from(next_u8));
        }
        Err(BacklightError("this light cannot be adjusted".to_owned()))
    }

    /// Set the level through logind's `SetBrightness` (or DDC/CI on external desktop monitors).
    ///
    /// # Errors
    /// There is no adjustable light, the level is out of range, or logind/DDC did not change it.
    pub fn set_percent(&self, percent: f64) -> Result<(), BacklightError> {
        #[allow(clippy::cast_precision_loss)] // 0 to 100
        if !(self.minimum as f64 <= percent && percent <= PERCENT as f64) {
            return Err(BacklightError(format!("the level is {} to {PERCENT} %", self.minimum)));
        }
        if let Some(device) = self.device() {
            let top: i64 = fs::read_to_string(device.join("max_brightness"))
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .ok_or_else(|| BacklightError(format!("{} could not be read", name(&device))))?;
            #[allow(clippy::cast_precision_loss)] // raw levels are small
            let mut value = round_half_even(top as f64 * percent / PERCENT as f64);
            if self.minimum != 0 {
                value = value.max(1);
            }
            return self.set_raw(&device, value);
        }
        if self.uses_ddc() {
            let monitors = crate::ddc::list_displays().map_err(BacklightError)?;
            let first = monitors.first().ok_or_else(|| BacklightError("this light cannot be adjusted".to_owned()))?;
            let pct_u8 = u8::try_from(round_half_even(percent).clamp(0, PERCENT)).unwrap_or(100);
            return crate::ddc::set_brightness(first.display_num, pct_u8).map_err(BacklightError);
        }
        Err(BacklightError("this light cannot be adjusted".to_owned()))
    }

    fn uses_ddc(&self) -> bool {
        self.subsystem == "backlight" && self.root == Path::new(SCREENS)
    }

    fn set_raw(&self, device: &Path, value: i64) -> Result<(), BacklightError> {
        let raw = u32::try_from(value).unwrap_or(0);
        let args: Variant = (self.subsystem.as_str(), name(device).as_str(), raw).to_variant();
        self.bus
            .call(LOGIND, SESSION_PATH, SESSION, "SetBrightness", Some(&args), None)
            .map(drop)
            .map_err(|err| BacklightError(format!("the level was not changed: {}", plain(&err))))
    }
}

fn name(device: &Path) -> String {
    device.file_name().map_or_default(|n| n.to_string_lossy().into_owned())
}

/// (`brightness`, `max_brightness`) of a device folder; an error when they cannot be read or there is no range.
fn levels(device: &Path) -> Result<(i64, i64), BacklightError> {
    let read = |file: &str| -> Result<i64, BacklightError> {
        let path = device.join(file);
        let text = fs::read_to_string(&path).map_err(|err| {
            BacklightError(format!(
                "{} could not be read: {}",
                name(device),
                neodesk_core::config_watch::os_error(&err, &path)
            ))
        })?;
        text.trim().parse::<i64>().map_err(|_| {
            BacklightError(format!(
                "{} could not be read: invalid literal for int() with base 10: {}",
                name(device),
                neodesk_core::pyrepr::string(&text)
            ))
        })
    };
    let now = read("brightness")?;
    let top = read("max_brightness")?;
    if top <= 0 {
        return Err(BacklightError(format!("{} reports no brightness range", name(device))));
    }
    Ok((now, top))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_a_share_of_the_range_and_stays_inside_it() {
        assert_eq!(stepped(480, 960, 1, 5, 2), 528);
        assert_eq!(stepped(3, 7, -1, 5, 2), 2);
        assert_eq!(stepped(0, 255, 1, 10, 0), 25);
    }

    #[test]
    fn rounding_is_pythons() {
        assert_eq!(round_half_even(2.5), 2);
        assert_eq!(round_half_even(3.5), 4);
        assert_eq!(round_half_even(42.857), 43);
    }
}
