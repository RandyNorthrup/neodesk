// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure, defensive parsers for Apple iCloud `CalDAV` (iCalendar RFC 5545), Google Calendar/Tasks JSON,
//! and Microsoft Graph Calendar/To Do JSON.

use serde_json::Value;

use super::{CalendarEvent, Provider, Reminder};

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

/// Parse an iCalendar date/datetime (`20261203` or `20261203T143000Z`) into `(YYYY-MM-DD, HH:MM, all_day)`.
fn parse_ics_datetime(raw: &str) -> Option<(String, String, bool)> {
    let clean = raw.trim();
    if clean.len() < 8 || !clean[..8].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = format!("{}-{}-{}", &clean[0..4], &clean[4..6], &clean[6..8]);
    if let Some(time_part) = clean.get(8..).and_then(|s| s.strip_prefix('T'))
        && time_part.len() >= 4
        && time_part[..4].bytes().all(|b| b.is_ascii_digit())
    {
        let hhmm = format!("{}:{}", &time_part[0..2], &time_part[2..4]);
        return Some((date, hhmm, false));
    }
    Some((date, String::new(), true))
}

/// Extract `<calendar-data>...</calendar-data>` blocks from a `CalDAV` XML `REPORT` response.
#[must_use]
pub fn extract_caldav_ics(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("calendar-data") {
        let tag_pos = cursor + rel_start;
        // Ensure we are inside an opening XML tag (`<...calendar-data...>`), not a closing tag.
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

/// Parse an iCalendar (`.ics`) document into events (`VEVENT`) and reminders (`VTODO`).
#[must_use]
pub fn parse_ics(ics: &str, account_id: &str, provider: Provider) -> (Vec<CalendarEvent>, Vec<Reminder>) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        None,
        Event,
        Todo,
    }
    let mut events = Vec::new();
    let mut reminders = Vec::new();
    let mut kind = Kind::None;
    let (mut uid, mut summary, mut location, mut dtstart, mut dtend, mut due, mut status) =
        (String::new(), String::new(), String::new(), String::new(), String::new(), String::new(), String::new());
    let mut seq = 0_usize;

    for line in unfold_ics(ics) {
        let trimmed = line.trim();
        match trimmed {
            "BEGIN:VEVENT" => {
                kind = Kind::Event;
                uid.clear();
                summary.clear();
                location.clear();
                dtstart.clear();
                dtend.clear();
                continue;
            }
            "BEGIN:VTODO" => {
                kind = Kind::Todo;
                uid.clear();
                summary.clear();
                due.clear();
                status.clear();
                continue;
            }
            "END:VEVENT" if kind == Kind::Event => {
                kind = Kind::None;
                if let Some((start_date, start_time, all_day)) = parse_ics_datetime(&dtstart)
                    && !summary.is_empty()
                {
                    seq += 1;
                    let end_time = parse_ics_datetime(&dtend).map_or_default(|(_, t, _)| t);
                    let id = if uid.is_empty() { format!("ev-{seq}") } else { uid.clone() };
                    events.push(CalendarEvent {
                        id,
                        account_id: account_id.to_owned(),
                        provider,
                        title: summary.clone(),
                        start_date,
                        start_time,
                        end_time,
                        location: location.clone(),
                        all_day,
                    });
                }
                continue;
            }
            "END:VTODO" if kind == Kind::Todo => {
                kind = Kind::None;
                if !summary.is_empty() {
                    seq += 1;
                    let (due_date, due_time) =
                        parse_ics_datetime(&due).map_or_else(Default::default, |(d, t, _)| (d, t));
                    let id = if uid.is_empty() { format!("todo-{seq}") } else { uid.clone() };
                    reminders.push(Reminder {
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
            _ => {}
        }
        if kind == Kind::None {
            continue;
        }
        let Some((key_part, value)) = trimmed.split_once(':') else { continue };
        let key = key_part.split(';').next().unwrap_or(key_part).to_ascii_uppercase();
        match key.as_str() {
            "UID" => value.trim().clone_into(&mut uid),
            "SUMMARY" => summary = unescape_ics_text(value),
            "LOCATION" => location = unescape_ics_text(value),
            "DTSTART" => value.trim().clone_into(&mut dtstart),
            "DTEND" => value.trim().clone_into(&mut dtend),
            "DUE" => value.trim().clone_into(&mut due),
            "STATUS" => value.trim().clone_into(&mut status),
            _ => {}
        }
    }
    (events, reminders)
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
        let end_time = item
            .get("end")
            .and_then(|e| e.get("dateTime"))
            .and_then(Value::as_str)
            .and_then(parse_iso_date_time)
            .map_or_default(|(_, t, _)| t);
        let id = item.get("id").and_then(Value::as_str).map_or_else(|| format!("g-{idx}"), str::to_owned);
        let location = item.get("location").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        events.push(CalendarEvent {
            id,
            account_id: account_id.to_owned(),
            provider: Provider::Google,
            title: title.to_owned(),
            start_date,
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
        let end_time = if all_day {
            String::new()
        } else {
            item.get("end")
                .and_then(|e| e.get("dateTime"))
                .and_then(Value::as_str)
                .and_then(parse_iso_date_time)
                .map_or_default(|(_, t, _)| t)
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
/// the timestamp carries a non-midnight clock time. Microsoft To Do encodes date-only `dueDateTime`
/// values as `YYYY-MM-DDT00:00:00` in UTC; keeping midnight date-only values unconverted prevents
/// west-of-UTC time zones from shifting the due date backward by one day.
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
        && let Ok(local) = utc.to_local()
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
    fn apple_caldav_xml_and_ics_parse_events_and_reminders() {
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
        let (events, reminders) = parse_ics(&blocks[0], "acc-a", Provider::Apple);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Team Standup, Daily");
        assert_eq!(events[0].start_date, "2026-12-03");
        assert_eq!(events[0].start_time, "09:30");
        assert_eq!(events[0].end_time, "10:00");
        assert_eq!(events[0].location, "Room 4B");
        assert!(!events[0].all_day);

        assert_eq!(reminders.len(), 1);
        assert_eq!(reminders[0].title, "Pay electric bill");
        assert_eq!(reminders[0].due_date, "2026-12-03");
        assert!(!reminders[0].completed);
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
            (events[1].title.as_str(), events[1].start_date.as_str(), events[1].all_day),
            ("Holiday", "2026-12-25", true)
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
    }
}
