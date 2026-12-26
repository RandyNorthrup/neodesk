// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persistent Alarms and live Countdown Timers engine for the NeoDesk Clock flyout.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Quick countdown presets offered in the Timers tab (`(label, seconds)`).
pub const TIMER_PRESETS: &[(&str, u64)] = &[("1m", 60), ("5m", 300), ("10m", 600), ("15m", 900), ("30m", 1800)];

/// Default snooze duration in minutes.
pub const DEFAULT_SNOOZE_MINUTES: i64 = 5;

const DAY_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// A named countdown timer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountdownTimer {
    /// Unique identifier within this session.
    pub id: u64,
    /// User-facing label (e.g. `"Tea"`, `"5m Timer"`).
    pub label: String,
    /// Original configured duration in seconds.
    pub total_secs: u64,
    /// Remaining seconds (`0` when completed/ringing).
    pub remaining_secs: u64,
    /// Whether the timer is actively counting down.
    pub running: bool,
    /// Whether the timer has reached zero and is alerting until dismissed.
    pub ringing: bool,
}

impl CountdownTimer {
    /// Format `secs` as `MM:SS` (under 1 hour) or `HH:MM:SS`.
    #[must_use]
    pub fn format_duration(secs: u64) -> String {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem = secs % 60;
        if hours > 0 { format!("{hours:02}:{mins:02}:{rem:02}") } else { format!("{mins:02}:{rem:02}") }
    }
}

/// A recurring or one-shot alarm persisted across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alarm {
    /// Unique identifier.
    pub id: u64,
    /// Local hour (`0..=23`).
    pub hour: u8,
    /// Local minute (`0..=59`).
    pub minute: u8,
    /// Optional title (e.g. `"Wake up"`).
    pub label: String,
    /// Repeat days (`[Mon, Tue, Wed, Thu, Fri, Sat, Sun]`). All `false` means one-shot.
    pub days: [bool; 7],
    /// Whether the alarm is active.
    pub enabled: bool,
    /// Runtime alerting flag (not persisted).
    #[serde(skip)]
    pub ringing: bool,
    /// Runtime snooze target in epoch minutes (not persisted).
    #[serde(skip)]
    pub snooze_until_minute: Option<i64>,
}

impl Alarm {
    /// Human-readable 12-hour time (`"7:30 AM"`, `"12:05 PM"`).
    #[must_use]
    pub fn formatted_time(&self) -> String {
        let (h12, period) = match self.hour {
            0 => (12, "AM"),
            1..=11 => (self.hour, "AM"),
            12 => (12, "PM"),
            h => (h - 12, "PM"),
        };
        format!("{h12}:{:02} {period}", self.minute)
    }

    /// Short human summary of repeat days (`"Once"`, `"Every day"`, `"Weekdays"`, `"Weekends"`, or day list).
    #[must_use]
    pub fn repeat_summary(&self) -> String {
        if self.days.iter().all(|&d| !d) {
            return "Once".to_owned();
        }
        if self.days.iter().all(|&d| d) {
            return "Every day".to_owned();
        }
        if self.days[..5].iter().all(|&d| d) && !self.days[5] && !self.days[6] {
            return "Weekdays".to_owned();
        }
        if self.days[..5].iter().all(|&d| !d) && self.days[5] && self.days[6] {
            return "Weekends".to_owned();
        }
        let mut names = Vec::new();
        for (idx, &on) in self.days.iter().enumerate() {
            if on {
                names.push(DAY_SHORT[idx]);
            }
        }
        names.join(", ")
    }

    /// Whether this alarm is scheduled to fire at `(hour, minute, weekday_mon0)`.
    #[must_use]
    pub fn matches_schedule(&self, hour: u8, minute: u8, weekday_mon0: usize) -> bool {
        if !self.enabled || self.hour != hour || self.minute != minute {
            return false;
        }
        if self.days.iter().all(|&d| !d) {
            return true;
        }
        self.days.get(weekday_mon0).copied().unwrap_or(false)
    }
}

/// Manages active timers and persistent alarms for the Clock flyout.
#[derive(Debug, Clone)]
pub struct ClockTools {
    alarms_path: PathBuf,
    next_id: u64,
    timers: Vec<CountdownTimer>,
    alarms: Vec<Alarm>,
    last_fired_minute: HashMap<u64, i64>,
}

impl ClockTools {
    /// Load persisted alarms from `state_dir/clock-alarms.json`.
    #[must_use]
    pub fn load(state_dir: &Path) -> Self {
        let alarms_path = state_dir.join("clock-alarms.json");
        let alarms: Vec<Alarm> =
            fs::read_to_string(&alarms_path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        let next_id = alarms.iter().map(|a| a.id).max().unwrap_or(0).saturating_add(1);
        Self { alarms_path, next_id, timers: Vec::new(), alarms, last_fired_minute: HashMap::new() }
    }

    /// All configured timers.
    #[must_use]
    pub fn timers(&self) -> &[CountdownTimer] {
        &self.timers
    }

    /// All configured alarms.
    #[must_use]
    pub fn alarms(&self) -> &[Alarm] {
        &self.alarms
    }

    /// Whether any background second-tick is needed (a running timer or an enabled/snoozed alarm).
    #[must_use]
    pub fn needs_background_tick(&self) -> bool {
        self.timers.iter().any(|t| t.running)
            || self.alarms.iter().any(|a| a.enabled || a.snooze_until_minute.is_some())
    }

    /// Whether any timer or alarm is actively running or ringing (for footer icon dot indicator).
    #[must_use]
    pub fn has_active_timer(&self) -> bool {
        self.timers.iter().any(|t| t.running || t.ringing)
    }

    /// Whether any alarm is enabled or ringing.
    #[must_use]
    pub fn has_active_alarm(&self) -> bool {
        self.alarms.iter().any(|a| a.enabled || a.ringing)
    }

    /// Add and immediately start a countdown timer (`secs > 0`).
    pub fn add_timer(&mut self, label: &str, secs: u64) -> Option<u64> {
        if secs == 0 {
            return None;
        }
        let id = self.alloc_id();
        let clean = if label.trim().is_empty() {
            format!("{} Timer", CountdownTimer::format_duration(secs))
        } else {
            label.trim().to_owned()
        };
        self.timers.push(CountdownTimer {
            id,
            label: clean,
            total_secs: secs,
            remaining_secs: secs,
            running: true,
            ringing: false,
        });
        Some(id)
    }

    /// Toggle play/pause on timer `id`.
    pub fn toggle_timer(&mut self, id: u64) {
        if let Some(t) = self.timers.iter_mut().find(|t| t.id == id) {
            if t.ringing {
                t.ringing = false;
                t.remaining_secs = t.total_secs;
                t.running = true;
            } else if t.remaining_secs > 0 {
                t.running = !t.running;
            }
        }
    }

    /// Reset timer `id` back to its full configured duration and pause it.
    pub fn reset_timer(&mut self, id: u64) {
        if let Some(t) = self.timers.iter_mut().find(|t| t.id == id) {
            t.remaining_secs = t.total_secs;
            t.running = false;
            t.ringing = false;
        }
    }

    /// Dismiss a ringing timer.
    pub fn dismiss_timer(&mut self, id: u64) {
        if let Some(t) = self.timers.iter_mut().find(|t| t.id == id) {
            t.ringing = false;
            t.running = false;
        }
    }

    /// Delete timer `id`.
    pub fn delete_timer(&mut self, id: u64) {
        self.timers.retain(|t| t.id != id);
    }

    /// Advance all running timers by `elapsed_secs`, returning `(id, label)` for timers that just hit zero.
    pub fn tick_timers(&mut self, elapsed_secs: u64) -> Vec<(u64, String)> {
        let mut completed = Vec::new();
        for timer in &mut self.timers {
            if !timer.running {
                continue;
            }
            timer.remaining_secs = timer.remaining_secs.saturating_sub(elapsed_secs);
            if timer.remaining_secs == 0 {
                timer.running = false;
                timer.ringing = true;
                completed.push((timer.id, timer.label.clone()));
            }
        }
        completed
    }

    /// Add a new alarm (`hour <= 23`, `minute <= 59`) and persist to disk.
    pub fn add_alarm(&mut self, hour: u8, minute: u8, label: &str, days: [bool; 7]) -> Option<u64> {
        if hour > 23 || minute > 59 {
            return None;
        }
        let id = self.alloc_id();
        let clean = if label.trim().is_empty() { "Alarm".to_owned() } else { label.trim().to_owned() };
        self.alarms.push(Alarm {
            id,
            hour,
            minute,
            label: clean,
            days,
            enabled: true,
            ringing: false,
            snooze_until_minute: None,
        });
        self.alarms.sort_by_key(|a| (a.hour, a.minute, a.id));
        self.save_alarms();
        Some(id)
    }

    /// Enable or disable alarm `id` and persist.
    pub fn set_alarm_enabled(&mut self, id: u64, enabled: bool) {
        if let Some(alarm) = self.alarms.iter_mut().find(|a| a.id == id) {
            alarm.enabled = enabled;
            if !enabled {
                alarm.ringing = false;
                alarm.snooze_until_minute = None;
            }
            self.save_alarms();
        }
    }

    /// Snooze a ringing alarm by `minutes` from `now_epoch_minute`.
    pub fn snooze_alarm(&mut self, id: u64, now_epoch_minute: i64, minutes: i64) {
        if let Some(alarm) = self.alarms.iter_mut().find(|a| a.id == id) {
            alarm.ringing = false;
            alarm.snooze_until_minute = Some(now_epoch_minute.saturating_add(minutes.max(1)));
        }
    }

    /// Dismiss a ringing alarm without snoozing.
    pub fn dismiss_alarm(&mut self, id: u64) {
        if let Some(alarm) = self.alarms.iter_mut().find(|a| a.id == id) {
            alarm.ringing = false;
            alarm.snooze_until_minute = None;
        }
    }

    /// Delete alarm `id` and persist.
    pub fn delete_alarm(&mut self, id: u64) {
        self.alarms.retain(|a| a.id != id);
        self.last_fired_minute.remove(&id);
        self.save_alarms();
    }

    /// Evaluate alarms at local `(hour, minute, weekday_mon0)` and `epoch_minute`.
    /// Each due alarm fires at most once per `epoch_minute`; one-shot alarms disable themselves after firing.
    pub fn check_alarms(&mut self, hour: u8, minute: u8, weekday_mon0: usize, epoch_minute: i64) -> Vec<(u64, String)> {
        let mut fired = Vec::new();
        let mut changed = false;
        for alarm in &mut self.alarms {
            if self.last_fired_minute.get(&alarm.id) == Some(&epoch_minute) {
                continue;
            }
            let snooze_due = alarm.snooze_until_minute.is_some_and(|target| epoch_minute >= target);
            let schedule_due = alarm.matches_schedule(hour, minute, weekday_mon0);
            if snooze_due || schedule_due {
                alarm.ringing = true;
                alarm.snooze_until_minute = None;
                self.last_fired_minute.insert(alarm.id, epoch_minute);
                if schedule_due && alarm.days.iter().all(|&d| !d) {
                    alarm.enabled = false;
                    changed = true;
                }
                fired.push((alarm.id, format!("{} — {}", alarm.formatted_time(), alarm.label)));
            }
        }
        if changed {
            self.save_alarms();
        }
        fired
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn save_alarms(&self) {
        use std::io::Write as _;

        if let Some(parent) = self.alarms_path.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            let _ = writeln!(
                std::io::stderr(),
                "neodesk-services: could not create alarm directory {}: {err}",
                parent.display()
            );
            return;
        }
        match serde_json::to_string_pretty(&self.alarms) {
            Ok(json) => {
                let tmp = self.alarms_path.with_extension("json.tmp");
                if let Err(err) = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, &self.alarms_path)) {
                    let _ = fs::remove_file(&tmp);
                    let _ = writeln!(
                        std::io::stderr(),
                        "neodesk-services: could not save alarms to {}: {err}",
                        self.alarms_path.display()
                    );
                }
            }
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "neodesk-services: could not serialize alarms: {err}");
            }
        }
    }
}

/// Dispatch a critical notification through `org.freedesktop.Notifications` (NeoDesk's native daemon).
pub fn notify_alert(summary: &str, body: &str) {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    let hints = glib::VariantDict::new(None);
    hints.insert("urgency", 2_u8);
    let actions: Vec<&str> = Vec::new();
    let params = glib::Variant::tuple_from_iter([
        glib::Variant::from("NeoDesk Clock"),
        glib::Variant::from(0_u32),
        glib::Variant::from("alarm-symbolic"),
        glib::Variant::from(summary),
        glib::Variant::from(body),
        glib::Variant::from(actions),
        hints.end(),
        glib::Variant::from(0_i32),
    ]);
    let _ = bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&params),
        None,
        gio::DBusCallFlags::NONE,
        1500,
        gio::Cancellable::NONE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_counts_down_rings_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = ClockTools::load(dir.path());
        let id = tools.add_timer("Tea", 3).unwrap();
        assert!(tools.needs_background_tick());
        assert_eq!(CountdownTimer::format_duration(3661), "01:01:01");
        assert_eq!(CountdownTimer::format_duration(125), "02:05");

        assert_eq!(tools.tick_timers(2), Vec::new());
        assert_eq!(tools.timers()[0].remaining_secs, 1);

        let done = tools.tick_timers(1);
        assert_eq!(done, vec![(id, "Tea".to_owned())]);
        assert!(tools.timers()[0].ringing);
        assert!(!tools.timers()[0].running);

        tools.reset_timer(id);
        assert_eq!(tools.timers()[0].remaining_secs, 3);
        assert!(!tools.timers()[0].ringing);
    }

    #[test]
    fn alarm_schedule_matches_weekdays_snoozes_and_deduplicates_minute() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = ClockTools::load(dir.path());
        let weekdays = [true, true, true, true, true, false, false];
        let id = tools.add_alarm(7, 30, "Standup", weekdays).unwrap();
        assert_eq!(tools.alarms()[0].formatted_time(), "7:30 AM");
        assert_eq!(tools.alarms()[0].repeat_summary(), "Weekdays");

        // Saturday (weekday_mon0 = 5) must NOT fire.
        assert_eq!(tools.check_alarms(7, 30, 5, 10_000), Vec::new());

        // Monday (0) fires once and does NOT double-fire in the same epoch_minute.
        let first = tools.check_alarms(7, 30, 0, 10_001);
        assert_eq!(first.len(), 1);
        assert!(tools.alarms()[0].ringing);
        assert_eq!(tools.check_alarms(7, 30, 0, 10_001), Vec::new());

        // Snooze 5 minutes -> fires at epoch_minute 10_006.
        tools.snooze_alarm(id, 10_001, 5);
        assert!(!tools.alarms()[0].ringing);
        assert_eq!(tools.check_alarms(7, 34, 0, 10_005), Vec::new());
        assert_eq!(tools.check_alarms(7, 35, 0, 10_006).len(), 1);

        // Persisted alarm reloads cleanly from disk.
        let reloaded = ClockTools::load(dir.path());
        assert_eq!(reloaded.alarms().len(), 1);
        assert_eq!(reloaded.alarms()[0].label, "Standup");
    }
}
