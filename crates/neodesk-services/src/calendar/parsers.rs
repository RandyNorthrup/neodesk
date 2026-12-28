// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure, defensive parsers for Apple iCloud `CalDAV` (iCalendar RFC 5545), Google Calendar/Tasks JSON,
//! and Microsoft Graph Calendar/To Do JSON.
//!
//! Converts `Z` (UTC), IANA `TZID`, Windows Outlook `TZID`, and embedded `VTIMEZONE` timestamps into the
//! user's local timezone, computes inclusive multi-day `end_date` ranges, parses `DURATION` & `RRULE`,
//! isolates nested `VALARM` blocks, and preserves `METHOD:CANCEL` / `STATUS:CANCELLED` (`#158`).

use std::collections::HashMap;

use serde_json::Value;

use super::{CalendarEvent, Provider, Reminder};

/// Extra iCalendar metadata for one parsed `VEVENT` (used by the `.ics` invitation viewer, `#158`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IcsEventMeta {
    /// True when the event carries `STATUS:CANCELLED` or the calendar carries `METHOD:CANCEL`.
    pub canceled: bool,
    /// Raw RFC 5545 `RRULE` string (e.g. `"FREQ=WEEKLY;COUNT=10"`), empty if non-recurring.
    pub rrule: String,
    /// Human-readable recurrence summary (e.g. `"Repeats weekly, 10 times"`), empty if non-recurring.
    pub repeat_summary: String,
}

/// Complete parsed iCalendar (`.ics`) document including events, per-event metadata, reminders, and `METHOD`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedIcsDocument {
    /// Calendar-level `METHOD` (e.g. `"REQUEST"`, `"CANCEL"`, `"PUBLISH"`), uppercase or empty.
    pub method: String,
    /// Parsed `VEVENT` records (in local time).
    pub events: Vec<CalendarEvent>,
    /// Per-event metadata parallel to `events`.
    pub event_meta: Vec<IcsEventMeta>,
    /// Parsed `VTODO` reminders.
    pub reminders: Vec<Reminder>,
}

/// Resolve the active local timezone, honoring `TZ` environment variable changes dynamically (for tests & desktop).
#[must_use]
pub fn resolve_local_timezone() -> glib::TimeZone {
    if let Ok(raw) = std::env::var("TZ") {
        let clean = raw.trim().trim_start_matches(':');
        if !clean.is_empty()
            && let Some(tz) = glib::TimeZone::from_identifier(Some(clean))
        {
            return tz;
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some((_, zone)) = s.split_once("zoneinfo/")
            && !zone.is_empty()
            && let Some(tz) = glib::TimeZone::from_identifier(Some(zone))
        {
            return tz;
        }
    }
    glib::TimeZone::local()
}

/// Map common Microsoft Windows / Outlook `TZID` names to canonical IANA timezone identifiers.
#[must_use]
pub fn windows_tz_to_iana(name: &str) -> Option<&'static str> {
    match name.trim().trim_matches('"') {
        "UTC" | "Coordinated Universal Time" | "GMT" => Some("UTC"),
        "Pacific Standard Time" | "Pacific Daylight Time" => Some("America/Los_Angeles"),
        "Mountain Standard Time" | "Mountain Daylight Time" => Some("America/Denver"),
        "US Mountain Standard Time" => Some("America/Phoenix"),
        "Central Standard Time" | "Central Daylight Time" => Some("America/Chicago"),
        "Eastern Standard Time" | "Eastern Daylight Time" | "US Eastern Standard Time" => Some("America/New_York"),
        "Atlantic Standard Time" => Some("America/Halifax"),
        "Alaskan Standard Time" => Some("America/Anchorage"),
        "Hawaiian Standard Time" => Some("Pacific/Honolulu"),
        "GMT Standard Time" | "Greenwich Standard Time" => Some("Europe/London"),
        "W. Europe Standard Time" => Some("Europe/Berlin"),
        "Romance Standard Time" => Some("Europe/Paris"),
        "Central Europe Standard Time" => Some("Europe/Budapest"),
        "Central European Standard Time" => Some("Europe/Warsaw"),
        "E. Europe Standard Time" => Some("Europe/Chisinau"),
        "FLE Standard Time" => Some("Europe/Kiev"),
        "GTB Standard Time" => Some("Europe/Athens"),
        "Russian Standard Time" => Some("Europe/Moscow"),
        "Israel Standard Time" => Some("Asia/Jerusalem"),
        "Arabian Standard Time" => Some("Asia/Dubai"),
        "India Standard Time" => Some("Asia/Kolkata"),
        "China Standard Time" => Some("Asia/Shanghai"),
        "Singapore Standard Time" => Some("Asia/Singapore"),
        "Tokyo Standard Time" => Some("Asia/Tokyo"),
        "Korea Standard Time" => Some("Asia/Seoul"),
        "AUS Eastern Standard Time" => Some("Australia/Sydney"),
        "E. Australia Standard Time" => Some("Australia/Brisbane"),
        "New Zealand Standard Time" => Some("Pacific/Auckland"),
        "E. South America Standard Time" => Some("America/Sao_Paulo"),
        "SA Pacific Standard Time" => Some("America/Bogota"),
        _ => None,
    }
}

/// Unfold RFC 5545 iCalendar lines (CRLF or LF followed by a single space or tab).
#[must_use]
pub fn unfold_ics(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in raw.replace("\r\n", "\n").split('\n') {
        if let Some(rest) = part.strip_prefix(' ').or_else(|| part.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else {
            lines.push(part.to_owned());
        }
    }
    lines
}

/// Unescape iCalendar text values (`\,`, `\;`, `\n`, `\\`).
fn unescape_ics_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

/// Extract a named parameter (e.g. `TZID`, `VALUE`) from an RFC 5545 property header (`DTSTART;TZID=Europe/Berlin`).
fn extract_ics_param(key_part: &str, wanted: &str) -> Option<String> {
    for param in key_part.split(';').skip(1) {
        if let Some((k, v)) = param.split_once('=')
            && k.trim().eq_ignore_ascii_case(wanted)
        {
            let clean = v.trim().trim_matches('"').trim();
            if !clean.is_empty() {
                return Some(clean.to_owned());
            }
        }
    }
    None
}

/// Resolve an iCalendar `TZID` string to a `glib::TimeZone`, trying IANA, Windows TZ mapping, and embedded `VTIMEZONE` offset.
fn resolve_source_tz(tzid: &str, vtimezones: &HashMap<String, String>) -> Option<glib::TimeZone> {
    let clean = tzid.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    if let Some(iana) = windows_tz_to_iana(clean)
        && let Some(tz) = glib::TimeZone::from_identifier(Some(iana))
    {
        return Some(tz);
    }
    // Check explicit IANA zone on disk (avoid glib silently treating unknown identifiers as UTC).
    let zoneinfo_path = std::path::Path::new("/usr/share/zoneinfo").join(clean);
    if !clean.contains("..")
        && zoneinfo_path.is_file()
        && let Some(tz) = glib::TimeZone::from_identifier(Some(clean))
    {
        return Some(tz);
    }
    // Fallback to fixed offset from embedded `VTIMEZONE` (e.g. `TZOFFSETTO:+0100` -> `+01:00`).
    if let Some(offset) = vtimezones.get(clean)
        && let Some(tz) = parse_offset_timezone(offset)
    {
        return Some(tz);
    }
    // Final try for standard ISO offsets directly in TZID (e.g. `UTC`, `+02:00`).
    if clean.eq_ignore_ascii_case("UTC") || clean.eq_ignore_ascii_case("GMT") {
        return Some(glib::TimeZone::utc());
    }
    parse_offset_timezone(clean)
}

fn parse_offset_timezone(raw: &str) -> Option<glib::TimeZone> {
    let s = raw.trim();
    let sign = s.as_bytes().first().copied()?;
    if sign != b'+' && sign != b'-' {
        return None;
    }
    let digits: String = s[1..].chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    let iso = format!("{}{}:{}", char::from(sign), &digits[0..2], &digits[2..4]);
    glib::TimeZone::from_identifier(Some(&iso))
}

/// Subtract one calendar day from an ISO `YYYY-MM-DD` date (for exclusive RFC 5545 all-day `DTEND`).
fn prev_iso_date(date: &str) -> String {
    let mut parts = date.split('-');
    if let (Some(y), Some(m), Some(d)) = (
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
    ) && let Ok(dt) = glib::DateTime::from_utc(y, m, d, 12, 0, 0.0)
        && let Ok(prev) = dt.add_days(-1)
        && let Ok(fmt) = prev.format("%Y-%m-%d")
    {
        return fmt.to_string();
    }
    date.to_owned()
}

/// Parsed timestamp with optional resolved `glib::DateTime` in `target_tz`.
struct ParsedIcsTime {
    date: String,
    time: String,
    all_day: bool,
    dt: Option<glib::DateTime>,
}

/// Parse an iCalendar date/datetime (`20270105`, `20270105T180000Z`, or `DTSTART;TZID=Europe/Berlin:20270105T180000`)
/// and convert UTC / `TZID` timestamps into `target_tz`.
fn parse_ics_datetime_tz(
    raw: &str,
    tzid: Option<&str>,
    force_date_only: bool,
    vtimezones: &HashMap<String, String>,
    target_tz: &glib::TimeZone,
) -> Option<ParsedIcsTime> {
    let clean = raw.trim();
    if clean.len() < 8 || !clean[..8].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i32 = clean[0..4].parse().ok()?;
    let mo: i32 = clean[4..6].parse().ok()?;
    let d: i32 = clean[6..8].parse().ok()?;
    let date_only = format!("{y:04}-{mo:02}-{d:02}");

    if !force_date_only
        && let Some(time_part) = clean.get(8..).and_then(|s| s.strip_prefix('T'))
        && time_part.len() >= 4
        && time_part[..4].bytes().all(|b| b.is_ascii_digit())
    {
        let h: i32 = time_part[0..2].parse().ok()?;
        let mi: i32 = time_part[2..4].parse().ok()?;
        let sec: f64 = time_part
            .get(4..6)
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let is_utc = time_part.ends_with('Z') || time_part.ends_with('z');

        let source_tz = if is_utc {
            Some(glib::TimeZone::utc())
        } else if let Some(tz_name) = tzid {
            resolve_source_tz(tz_name, vtimezones)
        } else {
            None
        };

        if let Some(src_tz) = source_tz
            && let Ok(src_dt) = glib::DateTime::new(&src_tz, y, mo, d, h, mi, sec)
            && let Ok(local_dt) = src_dt.to_timezone(target_tz)
            && let (Ok(ld), Ok(lt)) = (local_dt.format("%Y-%m-%d"), local_dt.format("%H:%M"))
        {
            return Some(ParsedIcsTime {
                date: ld.to_string(),
                time: lt.to_string(),
                all_day: false,
                dt: Some(local_dt),
            });
        }

        // Floating timestamp (no Z, no TZID): keep wall-clock time as-is in target_tz.
        let dt = glib::DateTime::new(target_tz, y, mo, d, h, mi, sec).ok();
        return Some(ParsedIcsTime { date: date_only, time: format!("{h:02}:{mi:02}"), all_day: false, dt });
    }

    let dt = glib::DateTime::from_utc(y, mo, d, 0, 0, 0.0).ok();
    Some(ParsedIcsTime { date: date_only, time: String::new(), all_day: true, dt })
}

/// Parse an RFC 5545 `DURATION` (e.g. `PT1H`, `PT30M`, `P1DT2H30M`, `P2W`) into total seconds.
#[must_use]
pub fn parse_ics_duration_secs(raw: &str) -> Option<i64> {
    let mut s = raw.trim();
    let neg = if let Some(rest) = s.strip_prefix('-') {
        s = rest;
        true
    } else {
        s = s.strip_prefix('+').unwrap_or(s);
        false
    };
    let rest = s.strip_prefix('P')?;
    let mut in_time = false;
    let mut num_buf = String::new();
    let mut total: i64 = 0;
    let mut any = false;
    for ch in rest.chars() {
        if ch == 'T' {
            in_time = true;
            continue;
        }
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        let val: i64 = num_buf.parse().ok()?;
        num_buf.clear();
        any = true;
        match (in_time, ch) {
            (false, 'W') => total = total.saturating_add(val.saturating_mul(7 * 86_400)),
            (false, 'D') => total = total.saturating_add(val.saturating_mul(86_400)),
            (true, 'H') => total = total.saturating_add(val.saturating_mul(3600)),
            (true, 'M') => total = total.saturating_add(val.saturating_mul(60)),
            (true, 'S') => total = total.saturating_add(val),
            _ => return None,
        }
    }
    if !any {
        return None;
    }
    Some(if neg { -total } else { total })
}

/// Format an RFC 5545 `RRULE` (e.g. `FREQ=WEEKLY;COUNT=10`) into plain English (`"Repeats weekly, 10 times"`).
#[must_use]
pub fn format_rrule_summary(rrule: &str) -> String {
    let mut freq = "";
    let mut interval: u32 = 1;
    let mut count: Option<u32> = None;
    let mut until: Option<String> = None;

    for part in rrule.split(';') {
        let Some((k, v)) = part.split_once('=') else { continue };
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = v.trim(),
            "INTERVAL" => interval = v.trim().parse().unwrap_or(1).max(1),
            "COUNT" => count = v.trim().parse().ok(),
            "UNTIL" => {
                let raw = v.trim();
                if raw.len() >= 8 && raw[..8].bytes().all(|b| b.is_ascii_digit()) {
                    until = Some(format!("{}-{}-{}", &raw[0..4], &raw[4..6], &raw[6..8]));
                }
            }
            _ => {}
        }
    }
    if freq.is_empty() {
        return String::new();
    }
    let cadence = match (freq.to_ascii_uppercase().as_str(), interval) {
        ("DAILY", 1) => "Repeats daily".to_owned(),
        ("DAILY", n) => format!("Repeats every {n} days"),
        ("WEEKLY", 1) => "Repeats weekly".to_owned(),
        ("WEEKLY", n) => format!("Repeats every {n} weeks"),
        ("MONTHLY", 1) => "Repeats monthly".to_owned(),
        ("MONTHLY", n) => format!("Repeats every {n} months"),
        ("YEARLY", 1) => "Repeats yearly".to_owned(),
        ("YEARLY", n) => format!("Repeats every {n} years"),
        (other, _) => format!("Repeats ({})", other.to_ascii_lowercase()),
    };
    if let Some(c) = count {
        format!("{cadence}, {c} {}", if c == 1 { "time" } else { "times" })
    } else if let Some(u) = until {
        format!("{cadence} until {u}")
    } else {
        cadence
    }
}

/// Extract `<calendar-data>...</calendar-data>` blocks from a `CalDAV` XML `REPORT` response.
#[must_use]
pub fn extract_caldav_ics(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("calendar-data") {
        let tag_pos = cursor + rel_start;
        let Some(open_bracket) = xml[..tag_pos].rfind('<') else {
            cursor = tag_pos + 13;
            continue;
        };
        if xml[open_bracket..tag_pos].contains('/') {
            cursor = tag_pos + 13;
            continue;
        }
        let Some(rel_end_open) = xml[tag_pos..].find('>') else { break };
        let content_start = tag_pos + rel_end_open + 1;
        let Some(rel_close) = lower[content_start..].find("calendar-data>") else { break };
        let close_tag_name = content_start + rel_close;
        let Some(content_end) = xml[content_start..close_tag_name].rfind('<') else { break };
        let raw = &xml[content_start..content_start + content_end];
        let decoded = raw
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#13;", "\r")
            .replace("&#xD;", "\r")
            .replace("&amp;", "&");
        if decoded.contains("BEGIN:VCALENDAR") || decoded.contains("BEGIN:VEVENT") || decoded.contains("BEGIN:VTODO") {
            found.push(decoded);
        }
        cursor = close_tag_name + 14;
    }
    found
}

/// First pass over unfolded lines: collect `VTIMEZONE` `TZID -> TZOFFSETTO` fallbacks for non-IANA timezones.
fn collect_vtimezones(lines: &[String]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cur_tzid = String::new();
    let mut cur_offset = String::new();

    for line in lines {
        let trimmed = line.trim();
        if let Some(comp) = trimmed.strip_prefix("BEGIN:") {
            let up = comp.trim().to_ascii_uppercase();
            if up == "VTIMEZONE" {
                cur_tzid.clear();
                cur_offset.clear();
            }
            stack.push(up);
            continue;
        }
        if let Some(comp) = trimmed.strip_prefix("END:") {
            let up = comp.trim().to_ascii_uppercase();
            if up == "VTIMEZONE" && !cur_tzid.is_empty() && !cur_offset.is_empty() {
                map.entry(cur_tzid.clone()).or_insert_with(|| cur_offset.clone());
            }
            if stack.last().is_some_and(|s| s == &up) {
                stack.pop();
            }
            continue;
        }
        let Some((key_part, value)) = trimmed.split_once(':') else { continue };
        let key = key_part.split(';').next().unwrap_or(key_part).trim().to_ascii_uppercase();
        let top = stack.last().map_or("", String::as_str);
        if top == "VTIMEZONE" && key == "TZID" {
            value.trim().trim_matches('"').clone_into(&mut cur_tzid);
        } else if matches!(top, "STANDARD" | "DAYLIGHT")
            && key == "TZOFFSETTO"
            && (top == "STANDARD" || cur_offset.is_empty())
        {
            value.trim().clone_into(&mut cur_offset);
        }
    }
    map
}

#[derive(Default)]
struct RawProp {
    value: String,
    tzid: Option<String>,
    value_is_date: bool,
}

impl RawProp {
    fn clear(&mut self) {
        self.value.clear();
        self.tzid = None;
        self.value_is_date = false;
    }

    fn set(&mut self, key_part: &str, value: &str) {
        value.trim().clone_into(&mut self.value);
        self.tzid = extract_ics_param(key_part, "TZID");
        self.value_is_date = extract_ics_param(key_part, "VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
    }
}

/// Parse an iCalendar (`.ics`) document into full events, per-event metadata (`canceled`, `rrule`), and reminders,
/// converting timestamps into `target_tz`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn parse_ics_document_with_tz(
    ics: &str,
    account_id: &str,
    provider: Provider,
    target_tz: &glib::TimeZone,
) -> ParsedIcsDocument {
    let lines = unfold_ics(ics);
    let vtimezones = collect_vtimezones(&lines);
    let mut doc = ParsedIcsDocument::default();
    let mut stack: Vec<String> = Vec::new();

    let (mut uid, mut summary, mut location, mut status, mut rrule, mut duration) =
        (String::new(), String::new(), String::new(), String::new(), String::new(), String::new());
    let mut dtstart = RawProp::default();
    let mut dtend = RawProp::default();
    let mut due = RawProp::default();
    let mut seq = 0_usize;

    for line in &lines {
        let trimmed = line.trim();
        if let Some(comp) = trimmed.strip_prefix("BEGIN:") {
            let up = comp.trim().to_ascii_uppercase();
            let inside_event_or_todo = stack.iter().any(|c| c == "VEVENT" || c == "VTODO");
            if !inside_event_or_todo && (up == "VEVENT" || up == "VTODO") {
                uid.clear();
                summary.clear();
                location.clear();
                status.clear();
                rrule.clear();
                duration.clear();
                dtstart.clear();
                dtend.clear();
                due.clear();
            }
            stack.push(up);
            continue;
        }
        if let Some(comp) = trimmed.strip_prefix("END:") {
            let up = comp.trim().to_ascii_uppercase();
            let top_is_match = stack.last().is_some_and(|s| s == &up);
            if top_is_match && up == "VEVENT" {
                stack.pop();
                if let Some(start) = parse_ics_datetime_tz(
                    &dtstart.value,
                    dtstart.tzid.as_deref(),
                    dtstart.value_is_date,
                    &vtimezones,
                    target_tz,
                ) && !summary.is_empty()
                {
                    seq += 1;
                    let (end_date, end_time) = compute_event_end(&start, &dtend, &duration, &vtimezones, target_tz);
                    let id = if uid.is_empty() { format!("ev-{seq}") } else { uid.clone() };
                    let canceled =
                        doc.method.eq_ignore_ascii_case("CANCEL") || status.eq_ignore_ascii_case("CANCELLED");
                    let repeat_summary = format_rrule_summary(&rrule);
                    doc.events.push(CalendarEvent {
                        id,
                        account_id: account_id.to_owned(),
                        provider,
                        title: summary.clone(),
                        start_date: start.date,
                        end_date,
                        start_time: start.time,
                        end_time,
                        location: location.clone(),
                        all_day: start.all_day,
                    });
                    doc.event_meta.push(IcsEventMeta { canceled, rrule: rrule.clone(), repeat_summary });
                }
                continue;
            }
            if top_is_match && up == "VTODO" {
                stack.pop();
                if !summary.is_empty() {
                    seq += 1;
                    let (due_date, due_time) = parse_ics_datetime_tz(
                        &due.value,
                        due.tzid.as_deref(),
                        due.value_is_date,
                        &vtimezones,
                        target_tz,
                    )
                    .map_or_else(Default::default, |p| (p.date, p.time));
                    let id = if uid.is_empty() { format!("todo-{seq}") } else { uid.clone() };
                    doc.reminders.push(Reminder {
                        id,
                        account_id: account_id.to_owned(),
                        provider,
                        title: summary.clone(),
                        due_date,
                        due_time,
                        completed: status.eq_ignore_ascii_case("COMPLETED"),
                        dismissed: false,
                        snoozed_until: 0,
                        notified_at: 0,
                        list_name: "Reminders".to_owned(),
                        list_id: String::new(),
                    });
                }
                continue;
            }
            if top_is_match {
                stack.pop();
            }
            continue;
        }

        let Some((key_part, value)) = trimmed.split_once(':') else { continue };
        let key = key_part.split(';').next().unwrap_or(key_part).trim().to_ascii_uppercase();
        let top = stack.last().map_or("", String::as_str);
        if top == "VCALENDAR" && key == "METHOD" {
            doc.method = value.trim().to_ascii_uppercase();
            continue;
        }
        // Strictly ignore nested blocks such as `VALARM` so alarm SUMMARY/DURATION never overwrite VEVENT fields.
        if top != "VEVENT" && top != "VTODO" {
            continue;
        }
        match key.as_str() {
            "UID" => value.trim().clone_into(&mut uid),
            "SUMMARY" => summary = unescape_ics_text(value),
            "LOCATION" => location = unescape_ics_text(value),
            "DTSTART" => dtstart.set(key_part, value),
            "DTEND" => dtend.set(key_part, value),
            "DURATION" => value.trim().clone_into(&mut duration),
            "RRULE" => value.trim().clone_into(&mut rrule),
            "DUE" => due.set(key_part, value),
            "STATUS" => value.trim().clone_into(&mut status),
            _ => {}
        }
    }
    doc
}

fn compute_event_end(
    start: &ParsedIcsTime,
    dtend: &RawProp,
    duration: &str,
    vtimezones: &HashMap<String, String>,
    target_tz: &glib::TimeZone,
) -> (String, String) {
    if !dtend.value.is_empty()
        && let Some(end) = parse_ics_datetime_tz(
            &dtend.value,
            dtend.tzid.as_deref(),
            dtend.value_is_date || start.all_day,
            vtimezones,
            target_tz,
        )
    {
        if start.all_day {
            // RFC 5545 DTEND for VALUE=DATE is exclusive (20270105..20270109 = Jan 5 to Jan 8).
            let inclusive = if end.date > start.date { prev_iso_date(&end.date) } else { start.date.clone() };
            return (inclusive, String::new());
        }
        return (end.date, end.time);
    }

    if !duration.is_empty()
        && let Some(secs) = parse_ics_duration_secs(duration)
        && secs > 0
        && let Some(start_dt) = &start.dt
    {
        if start.all_day {
            let days = i32::try_from((secs / 86_400).max(1)).unwrap_or(1);
            let inclusive = start_dt
                .add_days(days - 1)
                .ok()
                .and_then(|d| d.format("%Y-%m-%d").ok())
                .map_or_else(|| start.date.clone(), |s| s.to_string());
            return (inclusive, String::new());
        }
        #[allow(clippy::cast_precision_loss)]
        if let Ok(end_dt) = start_dt.add_seconds(secs as f64)
            && let (Ok(ed), Ok(et)) = (end_dt.format("%Y-%m-%d"), end_dt.format("%H:%M"))
        {
            return (ed.to_string(), et.to_string());
        }
    }
    (start.date.clone(), String::new())
}

/// Parse an iCalendar (`.ics`) document into full metadata using the host's local timezone.
#[must_use]
pub fn parse_ics_document(ics: &str, account_id: &str, provider: Provider) -> ParsedIcsDocument {
    parse_ics_document_with_tz(ics, account_id, provider, &resolve_local_timezone())
}

/// Parse an iCalendar (`.ics`) document into non-canceled events (`VEVENT`) and reminders (`VTODO`) in local time.
#[must_use]
pub fn parse_ics(ics: &str, account_id: &str, provider: Provider) -> (Vec<CalendarEvent>, Vec<Reminder>) {
    let doc = parse_ics_document(ics, account_id, provider);
    let events =
        doc.events.into_iter().zip(doc.event_meta).filter(|(_, meta)| !meta.canceled).map(|(ev, _)| ev).collect();
    (events, doc.reminders)
}

/// Extract `(YYYY-MM-DD, HH:MM)` from an ISO-8601 date or datetime string (`2026-12-03T14:30:00Z` or `2026-12-03`).
fn parse_iso_date_time(raw: &str) -> Option<(String, String, bool)> {
    let clean = raw.trim();
    if clean.len() < 10 {
        return None;
    }
    let date = &clean[..10];
    let bytes = date.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if let Some(rest) = clean.get(10..).and_then(|s| s.strip_prefix('T'))
        && rest.len() >= 5
        && rest.as_bytes()[2] == b':'
    {
        return Some((date.to_owned(), rest[..5].to_owned(), false));
    }
    Some((date.to_owned(), String::new(), true))
}

/// Parse a Google Calendar v3 `/calendars/primary/events` JSON response.
#[must_use]
pub fn parse_google_events(json_text: &str, account_id: &str) -> Vec<CalendarEvent> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return Vec::new() };
    let Some(items) = root.get("items").and_then(Value::as_array) else { return Vec::new() };
    let mut events = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if item.get("status").and_then(Value::as_str) == Some("cancelled") {
            continue;
        }
        let title = item.get("summary").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let start = item.get("start");
        let start_dt = start.and_then(|s| s.get("dateTime")).and_then(Value::as_str);
        let start_d = start.and_then(|s| s.get("date")).and_then(Value::as_str);
        let Some((start_date, start_time, all_day)) =
            start_dt.and_then(parse_iso_date_time).or_else(|| start_d.and_then(parse_iso_date_time))
        else {
            continue;
        };
        let end_obj = item.get("end");
        let end_parsed = end_obj
            .and_then(|e| e.get("dateTime"))
            .and_then(Value::as_str)
            .and_then(parse_iso_date_time)
            .or_else(|| end_obj.and_then(|e| e.get("date")).and_then(Value::as_str).and_then(parse_iso_date_time));
        let (end_date, end_time) = match end_parsed {
            Some((ed, _, _)) if all_day => {
                let inclusive = if ed > start_date { prev_iso_date(&ed) } else { start_date.clone() };
                (inclusive, String::new())
            }
            Some((ed, et, _)) => (ed, et),
            None => (start_date.clone(), String::new()),
        };
        let id = item.get("id").and_then(Value::as_str).map_or_else(|| format!("g-{idx}"), str::to_owned);
        let location = item.get("location").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        events.push(CalendarEvent {
            id,
            account_id: account_id.to_owned(),
            provider: Provider::Google,
            title: title.to_owned(),
            start_date,
            end_date,
            start_time,
            end_time,
            location,
            all_day,
        });
    }
    events
}

/// Extract optional `due_time=HH:MM` tag stored in Google Tasks `notes` (since Google Tasks strips time-of-day from `due`).
fn parse_notes_due_time(notes: &str) -> String {
    for line in notes.lines() {
        if let Some(rest) = line.trim().strip_prefix("due_time=") {
            let t = rest.trim();
            if t.len() == 5
                && t.as_bytes()[2] == b':'
                && t[..2].bytes().all(|b| b.is_ascii_digit())
                && t[3..].bytes().all(|b| b.is_ascii_digit())
            {
                return t.to_owned();
            }
        }
    }
    String::new()
}

/// Parse a Google Tasks v1 `/lists/@default/tasks` JSON response.
#[must_use]
pub fn parse_google_tasks(json_text: &str, account_id: &str, list_name: &str) -> Vec<Reminder> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return Vec::new() };
    let Some(items) = root.get("items").and_then(Value::as_array) else { return Vec::new() };
    let mut found = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let id = item.get("id").and_then(Value::as_str).map_or_else(|| format!("gt-{idx}"), str::to_owned);
        let due_date =
            item.get("due").and_then(Value::as_str).and_then(parse_iso_date_time).map_or_default(|(d, _, _)| d);
        let due_time = item.get("notes").and_then(Value::as_str).map_or_default(parse_notes_due_time);
        let completed = item.get("status").and_then(Value::as_str) == Some("completed");
        found.push(Reminder {
            id,
            account_id: account_id.to_owned(),
            provider: Provider::Google,
            title: title.to_owned(),
            due_date,
            due_time,
            completed,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: list_name.to_owned(),
            list_id: "@default".to_owned(),
        });
    }
    found
}

/// Parse a Microsoft Graph `/v1.0/me/calendarView` JSON response.
#[must_use]
pub fn parse_microsoft_events(json_text: &str, account_id: &str) -> Vec<CalendarEvent> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return Vec::new() };
    let Some(items) = root.get("value").and_then(Value::as_array) else { return Vec::new() };
    let mut events = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if item.get("isCancelled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let title = item.get("subject").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let start_raw = item.get("start").and_then(|s| s.get("dateTime")).and_then(Value::as_str);
        let Some((start_date, parsed_time, parsed_all_day)) = start_raw.and_then(parse_iso_date_time) else {
            continue;
        };
        let all_day = item.get("isAllDay").and_then(Value::as_bool).unwrap_or(parsed_all_day);
        let start_time = if all_day { String::new() } else { parsed_time };
        let end_parsed =
            item.get("end").and_then(|e| e.get("dateTime")).and_then(Value::as_str).and_then(parse_iso_date_time);
        let (end_date, end_time) = match end_parsed {
            Some((ed, _, _)) if all_day => {
                let inclusive = if ed > start_date { prev_iso_date(&ed) } else { start_date.clone() };
                (inclusive, String::new())
            }
            Some((ed, et, _)) => (ed, et),
            None => (start_date.clone(), String::new()),
        };
        let id = item.get("id").and_then(Value::as_str).map_or_else(|| format!("ms-{idx}"), str::to_owned);
        let location = item
            .get("location")
            .and_then(|l| l.get("displayName"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        events.push(CalendarEvent {
            id,
            account_id: account_id.to_owned(),
            provider: Provider::Microsoft,
            title: title.to_owned(),
            start_date,
            end_date,
            start_time,
            end_time,
            location,
            all_day,
        });
    }
    events
}

/// Parse a Microsoft Graph `dateTimeTimeZone` object (`{"dateTime": "...", "timeZone": "UTC"}`),
/// converting UTC timestamps to the system local timezone when `convert_midnight` is true or when
/// the timestamp carries a non-midnight clock time.
fn parse_ms_datetime_tz(obj: &Value, convert_midnight: bool) -> Option<(String, String, bool)> {
    let raw = obj.get("dateTime").and_then(Value::as_str)?;
    let (date, time, all_day) = parse_iso_date_time(raw)?;
    if !convert_midnight && (all_day || time.is_empty() || time == "00:00") {
        return Some((date, String::new(), true));
    }
    let tz = obj.get("timeZone").and_then(Value::as_str).unwrap_or("");
    if tz.eq_ignore_ascii_case("UTC")
        && !all_day
        && let Ok(utc) = glib::DateTime::from_iso8601(&format!("{date}T{time}:00Z"), None)
        && let Ok(local) = utc.to_timezone(&resolve_local_timezone())
        && let (Ok(ld), Ok(lt)) = (local.format("%Y-%m-%d"), local.format("%H:%M"))
    {
        return Some((ld.to_string(), lt.to_string(), false));
    }
    Some((date, time, all_day))
}

/// Parse a Microsoft Graph `/v1.0/me/todo/lists/{id}/tasks` JSON response.
#[must_use]
pub fn parse_microsoft_tasks(json_text: &str, account_id: &str, list_name: &str, list_id: &str) -> Vec<Reminder> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return Vec::new() };
    let Some(items) = root.get("value").and_then(Value::as_array) else { return Vec::new() };
    let mut found = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let id = item.get("id").and_then(Value::as_str).map_or_else(|| format!("mst-{idx}"), str::to_owned);
        let reminder_dt = item
            .get("isReminderOn")
            .and_then(Value::as_bool)
            .filter(|on| *on)
            .and_then(|_| item.get("reminderDateTime"))
            .and_then(|v| parse_ms_datetime_tz(v, true));
        let due_dt = item.get("dueDateTime").and_then(|v| parse_ms_datetime_tz(v, false));
        let due_date = reminder_dt
            .as_ref()
            .map(|(d, _, _)| d.clone())
            .or_else(|| due_dt.as_ref().map(|(d, _, _)| d.clone()))
            .unwrap_or_default();
        let due_time = reminder_dt
            .map(|(_, t, _)| t)
            .or_else(|| due_dt.and_then(|(_, t, all_day)| (!all_day && !t.is_empty() && t != "00:00").then_some(t)))
            .unwrap_or_default();
        let completed = item.get("status").and_then(Value::as_str) == Some("completed");
        found.push(Reminder {
            id,
            account_id: account_id.to_owned(),
            provider: Provider::Microsoft,
            title: title.to_owned(),
            due_date,
            due_time,
            completed,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: list_name.to_owned(),
            list_id: list_id.to_owned(),
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_caldav_xml_and_ics_parse_events_and_reminders_in_explicit_timezones() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<multistatus xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <response>
    <propstat>
      <prop>
        <C:calendar-data>BEGIN:VCALENDAR
BEGIN:VEVENT
UID:apple-1
SUMMARY:Team Standup\, Daily
DTSTART;TZID=America/Los_Angeles:20261203T093000
DTEND;TZID=America/Los_Angeles:20261203T100000
LOCATION:Room 4B
END:VEVENT
BEGIN:VTODO
UID:todo-1
SUMMARY:Pay electric
  bill
DUE;VALUE=DATE:20261203
STATUS:NEEDS-ACTION
END:VTODO
END:VCALENDAR</C:calendar-data>
      </prop>
    </propstat>
  </response>
</multistatus>"#;
        let blocks = extract_caldav_ics(xml);
        assert_eq!(blocks.len(), 1);
        let la = glib::TimeZone::from_identifier(Some("America/Los_Angeles")).expect("LA tz");
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin")).expect("Berlin tz");

        let doc_la = parse_ics_document_with_tz(&blocks[0], "acc-a", Provider::Apple, &la);
        assert_eq!(doc_la.events.len(), 1);
        assert_eq!(doc_la.events[0].title, "Team Standup, Daily");
        assert_eq!(doc_la.events[0].start_date, "2026-12-03");
        assert_eq!(doc_la.events[0].end_date, "2026-12-03");
        assert_eq!(doc_la.events[0].start_time, "09:30");
        assert_eq!(doc_la.events[0].end_time, "10:00");
        assert_eq!(doc_la.events[0].location, "Room 4B");
        assert!(!doc_la.events[0].all_day);

        let doc_berlin = parse_ics_document_with_tz(&blocks[0], "acc-a", Provider::Apple, &berlin);
        assert_eq!(doc_berlin.events[0].start_time, "18:30");
        assert_eq!(doc_berlin.events[0].end_time, "19:00");

        assert_eq!(doc_la.reminders.len(), 1);
        assert_eq!(doc_la.reminders[0].title, "Pay electric bill");
        assert_eq!(doc_la.reminders[0].due_date, "2026-12-03");
        assert!(!doc_la.reminders[0].completed);
    }

    #[test]
    fn ics_issue_158_five_scenarios_convert_tz_multiday_duration_valarm_rrule_and_cancel() {
        let la = glib::TimeZone::from_identifier(Some("America/Los_Angeles")).expect("LA tz");
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin")).expect("Berlin tz");

        // 1. utc.ics: 18:00Z -> 10:00-11:00 in LA, 19:00-20:00 in Berlin
        let utc_ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:qa-utc\r\nDTSTART:20270105T180000Z\r\nDTEND:20270105T190000Z\r\nSUMMARY:UTC meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_utc_la = parse_ics_document_with_tz(utc_ics, "local", Provider::Local, &la);
        assert_eq!(
            (
                d_utc_la.events[0].start_date.as_str(),
                d_utc_la.events[0].start_time.as_str(),
                d_utc_la.events[0].end_time.as_str()
            ),
            ("2027-01-05", "10:00", "11:00")
        );
        let d_utc_be = parse_ics_document_with_tz(utc_ics, "local", Provider::Local, &berlin);
        assert_eq!((d_utc_be.events[0].start_time.as_str(), d_utc_be.events[0].end_time.as_str()), ("19:00", "20:00"));

        // 2. tzid.ics: Europe/Berlin 18:00 -> 09:00-10:00 in LA, 18:00-19:00 in Berlin
        let tzid_ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:qa-tz\r\nDTSTART;TZID=Europe/Berlin:20270105T180000\r\nDTEND;TZID=Europe/Berlin:20270105T190000\r\nSUMMARY:Berlin meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_tz_la = parse_ics_document_with_tz(tzid_ics, "local", Provider::Local, &la);
        assert_eq!(
            (
                d_tz_la.events[0].start_date.as_str(),
                d_tz_la.events[0].start_time.as_str(),
                d_tz_la.events[0].end_time.as_str()
            ),
            ("2027-01-05", "09:00", "10:00")
        );
        let d_tz_be = parse_ics_document_with_tz(tzid_ics, "local", Provider::Local, &berlin);
        assert_eq!((d_tz_be.events[0].start_time.as_str(), d_tz_be.events[0].end_time.as_str()), ("18:00", "19:00"));

        // Windows TZID name (Outlook) + custom VTIMEZONE fallback
        let win_ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:w1\r\nDTSTART;TZID=\"Eastern Standard Time\":20270105T120000\r\nDURATION:PT45M\r\nSUMMARY:Outlook call\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_win_la = parse_ics_document_with_tz(win_ics, "local", Provider::Local, &la);
        assert_eq!((d_win_la.events[0].start_time.as_str(), d_win_la.events[0].end_time.as_str()), ("09:00", "09:45"));

        // 3. days.ics: VALUE=DATE 20270105..20270109 -> inclusive Jan 5 to Jan 8
        let days_ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:qa-days\r\nDTSTART;VALUE=DATE:20270105\r\nDTEND;VALUE=DATE:20270109\r\nSUMMARY:Trip from Jan 5 to Jan 8\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_days = parse_ics_document_with_tz(days_ics, "local", Provider::Local, &la);
        assert!(d_days.events[0].all_day);
        assert_eq!(
            (d_days.events[0].start_date.as_str(), d_days.events[0].end_date.as_str()),
            ("2027-01-05", "2027-01-08")
        );

        // 4. weekly.ics: floating 09:00 + DURATION:PT1H + RRULE + nested VALARM SUMMARY ignored
        let weekly_ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:qa-week\r\nDTSTART:20270105T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=WEEKLY;COUNT=10\r\nSUMMARY:Weekly call, 10 times\r\nBEGIN:VALARM\r\nACTION:EMAIL\r\nSUMMARY:Alarm mail subject\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_week = parse_ics_document_with_tz(weekly_ics, "local", Provider::Local, &la);
        assert_eq!(d_week.events[0].title, "Weekly call, 10 times");
        assert_eq!((d_week.events[0].start_time.as_str(), d_week.events[0].end_time.as_str()), ("09:00", "10:00"));
        assert_eq!(d_week.event_meta[0].repeat_summary, "Repeats weekly, 10 times");
        assert!(!d_week.event_meta[0].canceled);

        // 5. cancel.ics: METHOD:CANCEL + STATUS:CANCELLED
        let cancel_ics = "BEGIN:VCALENDAR\r\nMETHOD:CANCEL\r\nBEGIN:VEVENT\r\nUID:qa-utc\r\nDTSTART:20270105T180000Z\r\nSTATUS:CANCELLED\r\nSUMMARY:Canceled meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let d_cancel = parse_ics_document_with_tz(cancel_ics, "local", Provider::Local, &la);
        assert_eq!(d_cancel.method, "CANCEL");
        assert!(d_cancel.event_meta[0].canceled);
        assert_eq!(d_cancel.events[0].start_time, "10:00");
    }

    #[test]
    fn google_events_and_tasks_parse_and_skip_cancelled() {
        let ev_json = r#"{
            "items": [
                {"id": "1", "summary": "Flight", "start": {"dateTime": "2026-12-04T16:15:00-08:00"}, "end": {"dateTime": "2026-12-04T19:00:00-08:00"}, "location": "SFO"},
                {"id": "2", "summary": "Holiday", "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}},
                {"id": "3", "summary": "Cancelled", "status": "cancelled", "start": {"date": "2026-12-05"}}
            ]
        }"#;
        let events = parse_google_events(ev_json, "acc-g");
        assert_eq!(events.len(), 2);
        assert_eq!(
            (events[0].title.as_str(), events[0].start_time.as_str(), events[0].all_day),
            ("Flight", "16:15", false)
        );
        assert_eq!(
            (events[1].title.as_str(), events[1].start_date.as_str(), events[1].end_date.as_str(), events[1].all_day),
            ("Holiday", "2026-12-25", "2026-12-25", true)
        );

        let tasks_json = r#"{
            "items": [
                {"id": "t1", "title": "Submit taxes", "due": "2026-12-04T00:00:00.000Z", "status": "needsAction"},
                {"id": "t2", "title": "Done item", "status": "completed"}
            ]
        }"#;
        let tasks = parse_google_tasks(tasks_json, "acc-g", "My Tasks");
        assert_eq!(tasks.len(), 2);
        assert_eq!((tasks[0].due_date.as_str(), tasks[0].completed), ("2026-12-04", false));
        assert!(tasks[1].completed);
    }

    #[test]
    fn microsoft_events_and_todo_tasks_parse_cleanly() {
        let ev_json = r#"{
            "value": [
                {"id": "m1", "subject": "1:1 Sync", "isAllDay": false, "start": {"dateTime": "2026-12-03T11:00:00.0000000"}, "end": {"dateTime": "2026-12-03T11:30:00.0000000"}, "location": {"displayName": "Teams"}},
                {"id": "m2", "subject": "Cancelled", "isCancelled": true, "start": {"dateTime": "2026-12-03T12:00:00"}}
            ]
        }"#;
        let events = parse_microsoft_events(ev_json, "acc-m");
        assert_eq!(events.len(), 1);
        assert_eq!(
            (events[0].title.as_str(), events[0].start_time.as_str(), events[0].location.as_str()),
            ("1:1 Sync", "11:00", "Teams")
        );

        let todo_json = r#"{
            "value": [
                {"id": "mt1", "title": "Call contractor", "dueDateTime": {"dateTime": "2026-12-03T00:00:00.0000000", "timeZone": "UTC"}, "status": "notStarted"}
            ]
        }"#;
        let tasks = parse_microsoft_tasks(todo_json, "acc-m", "Tasks", "list-1");
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            (tasks[0].title.as_str(), tasks[0].due_date.as_str(), tasks[0].due_time.as_str(), tasks[0].completed),
            ("Call contractor", "2026-12-03", "", false)
        );
    }

    #[test]
    fn malformed_inputs_return_empty_never_panic() {
        assert_eq!(parse_google_events("not json", "a").len(), 0);
        assert_eq!(parse_google_tasks("{", "a", "Tasks").len(), 0);
        assert_eq!(parse_microsoft_events("null", "a").len(), 0);
        assert_eq!(parse_microsoft_tasks("[]", "a", "Tasks", "l1").len(), 0);
        assert_eq!(extract_caldav_ics("<broken><calendar-data>").len(), 0);
        assert_eq!(parse_ics_duration_secs("PT1H30M"), Some(5400));
        assert_eq!(parse_ics_duration_secs("P2D"), Some(172_800));
        assert_eq!(parse_ics_duration_secs("bad"), None);
    }
}
