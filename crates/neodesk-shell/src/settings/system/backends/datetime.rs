// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Date and time: time zone, automatic and manual time, time servers, clock style, date format
//! (`neodesk.settings.backends.datetime_backend`).
//!
//! Time zone and time go through timedated, time servers through the helper (timesyncd), the 12/24-hour clock to
//! GTK's setting, and the date format and first weekday to `LC_TIME` for the programs Hyprland starts.

use std::cell::RefCell;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;
use neodesk_core::compositor::hyprland_settings::Store;
use neodesk_core::{pyrepr, pyvalue};
use serde_json::Value;
use wait_timeout::ChildExt;

use super::localtime::Zone;
use super::power::shown;
use super::{LazyBus, effective, inner, millis};
use crate::settings::controls::{Res, SettingError};
use crate::settings::interface::Interface;
use crate::settings::tools::{self, Helper};

/// timedated's bus name and interface.
pub const TIMEDATE: &str = "org.freedesktop.timedate1";
/// timedated's object.
pub const TIMEDATE_PATH: &str = "/org/freedesktop/timedate1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The user may be typing the administrator password.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// timesyncd's configuration, in reading order.
pub const TIMESYNCD_CONFIGS: [&str; 2] = ["/etc/systemd/timesyncd.conf", "/etc/systemd/timesyncd.conf.d"];
/// How long `locale` and `localectl` may take.
pub const LOCALE_TIMEOUT: Duration = Duration::from_secs(5);
/// The days of the week, from Sunday (glibc's first weekday 1).
pub const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
/// The example date each format is shown with: 2026-12-31 21:30 (only formatted, never compared).
pub const SAMPLE: (i32, i32, i32, i32, i32) = (2026, 12, 31, 21, 30);
const US_PER_S: i64 = 1_000_000;
/// `locale` itself.
pub const LOCALE: &str = "/usr/bin/locale";
/// `localectl`.
pub const LOCALECTL: &str = "/usr/bin/localectl";
const LOCALE_PATH: &str = "/usr/bin";
/// The session's locale when nothing names one.
pub const DEFAULT_LOCALE: &str = "C.UTF-8";
/// The two clock styles.
pub const CLOCKS: [&str; 2] = ["12h", "24h"];

/// (example date, first weekday) of a locale, or None when it is not installed.
pub type LocaleFacts = Rc<dyn Fn(&str) -> Option<(String, String)>>;

/// What `locale -k LC_TIME` said in locale `name`: the example date and the first weekday (None: not installed).
#[must_use]
pub fn facts_from(stdout: &str, stderr: &str, success: bool) -> Option<(String, String)> {
    let mut facts: Vec<(&str, &str)> = Vec::new();
    for line in pyrepr::splitlines(stdout) {
        if let Some((key, value)) = line.split_once('=') {
            match facts.iter_mut().find(|(k, _)| *k == key) {
                Some(entry) => entry.1 = value,
                None => facts.push((key, value)),
            }
        }
    }
    let fact = |key: &str| facts.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    let d_fmt = fact("d_fmt")?;
    if !success || stderr.contains("Cannot set") {
        return None;
    }
    let first = pyvalue::to_int(&Value::String(fact("first_weekday").unwrap_or("1").to_owned())).ok()? - 1;
    let weekday = WEEKDAYS[usize::try_from(first.rem_euclid(7)).unwrap_or_default()];
    Some((sample_date(d_fmt.trim_matches('"')), weekday.to_owned()))
}

/// [`SAMPLE`] written with a `strftime` format, as Python's `datetime.strftime` writes a naive date (`%z` and `%Z`
/// empty, `%f` zero microseconds; the rest in this process's locale).
#[must_use]
pub fn sample_date(format: &str) -> String {
    let mut prepared = String::with_capacity(format.len());
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            prepared.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('z' | 'Z') => {
                chars.next();
            }
            Some(':') => {
                chars.next();
                if chars.peek() == Some(&'z') {
                    chars.next();
                } else {
                    prepared.push_str("%:");
                }
            }
            Some('f') => {
                chars.next();
                prepared.push_str("000000");
            }
            Some(next) => {
                chars.next();
                prepared.push('%');
                prepared.push(next);
            }
            None => prepared.push('%'),
        }
    }
    let (year, month, day, hour, minute) = SAMPLE;
    glib::DateTime::from_utc(year, month, day, hour, minute, 0.0)
        .and_then(|date| date.format(&prepared))
        .map_or_else(|_| prepared.clone(), |text| text.to_string())
}

/// Run `argv` (with `env` only, when given) and give (stdout, stderr, success); None when it cannot run in time.
fn capture(argv: &[&str], env: Option<&[(&str, &str)]>) -> Option<(String, String, bool)> {
    let (program, rest) = argv.split_first()?;
    let mut command = Command::new(program);
    command.args(rest).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(env) = env {
        command.env_clear().envs(env.iter().copied());
    }
    let mut child = command.spawn().ok()?;
    let (mut out, mut err) = (child.stdout.take()?, child.stderr.take()?);
    let read_out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let read_err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = err.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let Ok(Some(status)) = child.wait_timeout(LOCALE_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    Some((read_out.join().ok()?, read_err.join().ok()?, status.success()))
}

/// (example date, first weekday) in locale `name` (None: not installed).
#[must_use]
pub fn locale_facts(name: &str) -> Option<(String, String)> {
    let (stdout, stderr, success) =
        capture(&[LOCALE, "-k", "LC_TIME"], Some(&[("LC_ALL", name), ("PATH", LOCALE_PATH)]))?;
    facts_from(&stdout, &stderr, success)
}

/// Locales generated on this system (`localectl list-locales`).
#[must_use]
pub fn installed_locales() -> Vec<String> {
    let Some((stdout, _, _)) = capture(&[LOCALECTL, "list-locales"], None) else { return Vec::new() };
    pyrepr::splitlines(&stdout).into_iter().map(pyrepr::strip).filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

/// What the Date & time page reads and changes (tests pass a fake).
pub trait DateTimeBackend {
    /// The time zone (e.g. Europe/Berlin).
    ///
    /// # Errors
    /// timedated did not answer.
    fn timezone(&self) -> Res<String>;
    /// Every time zone the system knows.
    ///
    /// # Errors
    /// timedated did not answer.
    fn timezones(&self) -> Res<Vec<String>>;
    /// Change the time zone.
    ///
    /// # Errors
    /// Not a time zone, or timedated refused.
    fn set_timezone(&self, zone: &str) -> Res<()>;
    /// Whether the time is set from the network.
    ///
    /// # Errors
    /// timedated did not answer.
    fn automatic(&self) -> Res<bool>;
    /// Set the time from the network, or not.
    ///
    /// # Errors
    /// No network time service, or timedated refused.
    fn set_automatic(&self, on: bool) -> Res<()>;
    /// Set the clock to `seconds` since 1970 (only when automatic time is off).
    ///
    /// # Errors
    /// Automatic time is on, or timedated refused.
    fn set_time(&self, seconds: i64) -> Res<()>;
    /// The NTP servers in use ("" means the distribution's defaults).
    fn time_servers(&self) -> String;
    /// Use these servers.
    ///
    /// # Errors
    /// The helper refused.
    fn set_time_servers(&self, servers: &str) -> Res<()>;
    /// 12h or 24h.
    ///
    /// # Errors
    /// GTK's settings are not installed.
    fn clock_format(&self) -> Res<String>;
    /// Use a 12- or 24-hour clock.
    ///
    /// # Errors
    /// Not 12h or 24h, or the setting is locked.
    fn set_clock_format(&self, value: &str) -> Res<()>;
    /// The locale for dates (`LC_TIME`).
    fn time_locale(&self) -> String;
    /// Format dates as `name` does, for programs started from now on.
    ///
    /// # Errors
    /// Not installed, or Hyprland refused.
    fn set_time_locale(&self, name: &str) -> Res<()>;
}

/// Date and time for Settings.
pub struct DateTime {
    interface: Interface,
    hypr: Rc<RefCell<Store>>,
    bus: LazyBus,
    helper: Helper,
    timesyncd: Vec<PathBuf>,
    facts: LocaleFacts,
}

impl DateTime {
    /// `hypr` sets Hyprland's environment (NeoDesk's Hyprland settings); `facts` tells whether a locale exists.
    #[must_use]
    pub fn new(
        interface: Interface,
        hypr: Rc<RefCell<Store>>,
        bus: LazyBus,
        helper: Helper,
        timesyncd: Vec<PathBuf>,
        facts: LocaleFacts,
    ) -> Self {
        Self { interface, hypr, bus, helper, timesyncd, facts }
    }

    fn get(&self, key: &str) -> Res<Variant> {
        let reply = self
            .bus
            .get()?
            .call_sync(
                Some(TIMEDATE),
                TIMEDATE_PATH,
                PROPERTIES,
                "Get",
                Some(&(TIMEDATE, key).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                millis(CALL_TIMEOUT),
                gio::Cancellable::NONE,
            )
            .map_err(|err| SettingError(format!("timedated did not answer: {}", tools::message(&err))))?;
        Ok(inner(&reply))
    }

    fn call(&self, method: &str, args: &Variant, what: &str) -> Res<()> {
        self.bus
            .get()?
            .call_sync(
                Some(TIMEDATE),
                TIMEDATE_PATH,
                TIMEDATE,
                method,
                Some(args),
                None,
                gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                millis(CALL_TIMEOUT),
                gio::Cancellable::NONE,
            )
            .map(drop)
            .map_err(|err| SettingError(format!("{what}: {}", tools::plain(&err))))
    }

    fn flag(&self, key: &str) -> Res<bool> {
        let value = self.get(key)?;
        Ok(value.get::<bool>().unwrap_or_else(|| value.n_children() > 0))
    }
}

impl DateTimeBackend for DateTime {
    fn timezone(&self) -> Res<String> {
        Ok(shown(&self.get("Timezone")?))
    }

    fn timezones(&self) -> Res<Vec<String>> {
        let reply = self.bus.get()?.call_sync(
            Some(TIMEDATE),
            TIMEDATE_PATH,
            TIMEDATE,
            "ListTimezones",
            None,
            None,
            gio::DBusCallFlags::NONE,
            millis(CALL_TIMEOUT),
            gio::Cancellable::NONE,
        );
        match reply {
            Ok(reply) => Ok(reply.child_value(0).get::<Vec<String>>().unwrap_or_default()),
            Err(_) => Ok(vec![self.timezone()?]),
        }
    }

    fn set_timezone(&self, zone: &str) -> Res<()> {
        if !self.timezones()?.iter().any(|z| z == zone) {
            return Err(SettingError(format!("{} is not a time zone", pyrepr::string(zone))));
        }
        self.call("SetTimezone", &(zone, true).to_variant(), "the time zone was not changed")
    }

    fn automatic(&self) -> Res<bool> {
        self.flag("NTP")
    }

    fn set_automatic(&self, on: bool) -> Res<()> {
        if on && !self.flag("CanNTP")? {
            return Err(SettingError::new("no network time service is installed (systemd-timesyncd)"));
        }
        self.call("SetNTP", &(on, true).to_variant(), "automatic time was not changed")
    }

    fn set_time(&self, seconds: i64) -> Res<()> {
        if self.automatic()? {
            return Err(SettingError::new("turn automatic time off first"));
        }
        self.call("SetTime", &(seconds * US_PER_S, false, true).to_variant(), "the time was not changed")
    }

    fn time_servers(&self) -> String {
        effective(&self.timesyncd, "NTP").unwrap_or_default()
    }

    fn set_time_servers(&self, servers: &str) -> Res<()> {
        let joined = pyrepr::split_whitespace(servers).join(" ");
        tools::ask_helper(&self.helper, &["time-servers", &joined], "the time servers were not changed")
    }

    fn clock_format(&self) -> Res<String> {
        self.interface.get("clock-format")
    }

    fn set_clock_format(&self, value: &str) -> Res<()> {
        if !CLOCKS.contains(&value) {
            return Err(SettingError::new("the clock is 12h or 24h"));
        }
        self.interface.set("clock-format", value)
    }

    fn time_locale(&self) -> String {
        let mine = self.hypr.borrow().settings.env.get("LC_TIME").cloned().filter(|v| !v.is_empty());
        mine.or_else(|| std::env::var("LC_TIME").ok().filter(|v| !v.is_empty()))
            .or_else(|| std::env::var("LANG").ok())
            .unwrap_or_else(|| DEFAULT_LOCALE.to_owned())
    }

    fn set_time_locale(&self, name: &str) -> Res<()> {
        if (self.facts)(name).is_none() {
            return Err(SettingError(format!("{name} is not installed on this system")));
        }
        self.hypr.borrow_mut().set_env("LC_TIME", name).map_err(|err| SettingError(err.to_string()))
    }
}

// Local time as Python's `datetime.astimezone()` reads a naive time (CPython's `local_to_seconds`) ---------------

const MIN_YEAR: i32 = 1;
const MAX_YEAR: i32 = 9999;
const SECONDS_PER_DAY: i64 = 86_400;
/// The most a time zone's offset changes at once (`max_fold_seconds`).
const MAX_FOLD_SECONDS: i64 = SECONDS_PER_DAY;
/// 1970-01-01 in `CPython`'s seconds from 0001-01-01 (day 1).
const EPOCH: i64 = 719_163 * SECONDS_PER_DAY;
const DAYS_BEFORE_MONTH: [i64; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const DAYS_IN_MONTH: [i32; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// A wall-clock time: year, month, day, hour, minute, second.
pub type Wall = (i32, i32, i32, i32, i32, i32);

fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days in `month` of `year`.
#[must_use]
pub fn days_in_month(year: i32, month: i32) -> i32 {
    if month == 2 && is_leap(year) {
        return DAYS_IN_MONTH[2] + 1;
    }
    usize::try_from(month).ok().and_then(|m| DAYS_IN_MONTH.get(m)).copied().unwrap_or_default()
}

/// `CPython`'s `utc_to_seconds`: seconds from 0001-01-01 counting it as day 1 (None: the year is out of range).
fn utc_to_seconds(wall: Wall) -> Option<i64> {
    let (year, month, day, hour, minute, second) = wall;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    let y = i64::from(year) - 1;
    let mut days = y * 365 + y / 4 - y / 100 + y / 400;
    days += DAYS_BEFORE_MONTH[usize::try_from(month).ok()?.min(12)];
    if month > 2 && is_leap(year) {
        days += 1;
    }
    days += i64::from(day);
    Some(((days * 24 + i64::from(hour)) * 60 + i64::from(minute)) * 60 + i64::from(second))
}

/// The offset from UTC in `zone` at `u` (seconds from 0001-01-01), as `localtime`'s `tm_gmtoff`.
fn offset_at(u: i64, zone: &Zone) -> i64 {
    zone.offset(u - EPOCH)
}

/// `CPython`'s `local(u)`: the wall-clock time at `u` in `zone`, in seconds from 0001-01-01 (None: its year is
/// out of range).
fn local(u: i64, zone: &Zone) -> Option<i64> {
    let first = utc_to_seconds((MIN_YEAR, 1, 1, 0, 0, 0))?;
    let last = utc_to_seconds((MAX_YEAR, 12, 31, 23, 59, 59))?;
    Some(u + offset_at(u, zone)).filter(|t| (first..=last).contains(t))
}

/// `CPython`'s `local_to_seconds`.
fn local_to_seconds(wall: Wall, fold: bool, zone: &Zone) -> Option<i64> {
    let t = utc_to_seconds(wall)?;
    let a = local(t, zone)? - t;
    let u1 = t - a;
    let t1 = local(u1, zone)?;
    let b = if t1 == t {
        let u2 = if fold { u1 + MAX_FOLD_SECONDS } else { u1 - MAX_FOLD_SECONDS };
        let b = local(u2, zone)? - u2;
        if a == b {
            return Some(u1);
        }
        b
    } else {
        t1 - u1
    };
    let u2 = t - b;
    let t2 = local(u2, zone)?;
    if t2 == t {
        return Some(u2);
    }
    if t1 == t {
        return Some(u1);
    }
    // Both offsets are known but neither gives t: t is in the gap.
    Some(if fold { u1.min(u2) } else { u1.max(u2) })
}

/// The instant (seconds since 1970) a naive local time `wall` is in `zone`, as `datetime.astimezone().timestamp()`
/// gives it (the earlier one when the clock went back; across a gap, the offset before it). None where Python
/// raised `ValueError` (too near the ends of the years it can show).
#[must_use]
pub fn local_seconds(wall: Wall, zone: &Zone) -> Option<i64> {
    let mut seconds = local_to_seconds(wall, false, zone)?;
    let other = local_to_seconds(wall, true, zone)?;
    if other != seconds && other < seconds {
        seconds = other; // a gap
    }
    Some(utc_to_seconds(wall)? - offset_at(seconds, zone) - EPOCH)
}
