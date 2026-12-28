// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Network sync engine for Apple iCloud `CalDAV`, Google Calendar/Tasks, and Microsoft Graph using `libsoup3`.
//!
//! All network endpoints must use HTTPS (except `http://127.0.0.1:` / `http://[::1]:` for local mock testing).
//! Credentials are read exclusively from the provided [`Keyring`] and never logged.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use soup::prelude::*;

use super::parsers::{
    extract_caldav_ics, parse_google_events, parse_google_tasks, parse_ics, parse_microsoft_events,
    parse_microsoft_tasks,
};
use super::{Account, CalendarError, CalendarEvent, CalendarStore, Keyring, Provider, Reminder, SyncOutcome};

const REQUEST_TIMEOUT_S: u32 = 15;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024; // 4 MiB safety cap
const SYNC_WINDOW_DAYS: i32 = 60;

const CALDAV_REPORT_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:prop>
    <D:getetag/>
    <C:calendar-data/>
  </D:prop>
  <C:filter>
    <C:comp-filter name="VCALENDAR"/>
  </C:filter>
</C:calendar-query>"#;

/// Validate that a provider endpoint uses HTTPS (allowing loopback HTTP only for local tests).
///
/// # Errors
/// The URL is empty, malformed, or uses unencrypted HTTP for a non-loopback host.
pub fn validate_endpoint(url: &str) -> Result<String, CalendarError> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(CalendarError::new("calendar endpoint URL must not be empty"));
    }
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://127.0.0.1:")
        || trimmed.starts_with("http://[::1]:")
    {
        return Ok(trimmed.to_owned());
    }
    Err(CalendarError::new("calendar endpoint must use https://"))
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    out
}

/// Perform one synchronous HTTP request through `libsoup3`, enforcing a timeout and response size limit.
fn http_request(
    session: &soup::Session,
    method: &str,
    url: &str,
    auth_header: &str,
    extra_headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<String, CalendarError> {
    let msg =
        soup::Message::new(method, url).map_err(|err| CalendarError(format!("invalid calendar URL {url}: {err}")))?;
    if let Some(headers) = msg.request_headers() {
        headers.append("Authorization", auth_header);
        headers.append("Accept", "application/json, application/xml, text/calendar");
        for (name, value) in extra_headers {
            headers.append(name, value);
        }
    }
    if let Some((content_type, payload)) = body {
        let bytes = glib::Bytes::from(payload.as_bytes());
        msg.set_request_body_from_bytes(Some(content_type), Some(&bytes));
    }
    let bytes = session
        .send_and_read(&msg, gio::Cancellable::NONE)
        .map_err(|err| CalendarError(format!("calendar request failed: {err}")))?;
    let status = msg.status_code();
    if !(200..300).contains(&status) {
        return Err(CalendarError(format!("calendar server returned HTTP {status}")));
    }
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(CalendarError::new("calendar response exceeded size limit"));
    }
    Ok(String::from_utf8_lossy(bytes.as_ref()).into_owned())
}

/// Resolved OAuth bearer token plus optional updated credential JSON bundle to persist back into `libsecret`
/// when a token refresh rotated `access_token` / `refresh_token` / `expires_at`.
struct ResolvedToken {
    access_token: String,
    updated_bundle: Option<String>,
}

/// Resolve a raw OAuth token or JSON refresh bundle into a valid bearer token, reusing a non-expired
/// cached `access_token` and capturing rotated refresh tokens for persistence back into `libsecret`.
fn resolve_oauth_token(
    session: &soup::Session,
    secret: &str,
    default_token_url: &str,
) -> Result<ResolvedToken, CalendarError> {
    let trimmed = secret.trim();
    if !trimmed.starts_with('{') {
        return Ok(ResolvedToken { access_token: trimmed.to_owned(), updated_bundle: None });
    }
    let mut parsed: Value =
        serde_json::from_str(trimmed).map_err(|err| CalendarError(format!("invalid OAuth credential JSON: {err}")))?;
    let now_s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Some(access) = parsed.get("access_token").and_then(Value::as_str).filter(|s| !s.is_empty())
        && let Some(exp) = parsed.get("expires_at").and_then(Value::as_u64)
        && exp > now_s.saturating_add(120)
    {
        return Ok(ResolvedToken { access_token: access.to_owned(), updated_bundle: None });
    }
    if let Some(refresh) = parsed.get("refresh_token").and_then(Value::as_str).filter(|s| !s.is_empty())
        && let Some(client_id) = parsed.get("client_id").and_then(Value::as_str).filter(|s| !s.is_empty())
    {
        let token_url = parsed.get("token_url").and_then(Value::as_str).unwrap_or(default_token_url);
        let validated = validate_endpoint(token_url)?;
        let mut form = format!(
            "grant_type=refresh_token&client_id={}&refresh_token={}",
            glib::Uri::escape_string(client_id, None, false),
            glib::Uri::escape_string(refresh, None, false),
        );
        if let Some(client_secret) = parsed.get("client_secret").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            form.push_str("&client_secret=");
            form.push_str(&glib::Uri::escape_string(client_secret, None, false));
        }
        let msg = soup::Message::new("POST", &validated)
            .map_err(|err| CalendarError(format!("invalid OAuth token URL: {err}")))?;
        let bytes = glib::Bytes::from(form.as_bytes());
        msg.set_request_body_from_bytes(Some("application/x-www-form-urlencoded"), Some(&bytes));
        let reply = session
            .send_and_read(&msg, gio::Cancellable::NONE)
            .map_err(|err| CalendarError(format!("OAuth token refresh failed: {err}")))?;
        let status = msg.status_code();
        if !(200..300).contains(&status) {
            return Err(CalendarError(format!("OAuth token refresh returned HTTP {status}")));
        }
        let reply_json: Value = serde_json::from_slice(reply.as_ref())
            .map_err(|err| CalendarError(format!("invalid OAuth token reply: {err}")))?;
        let access = reply_json
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CalendarError::new("OAuth token reply omitted access_token"))?
            .to_owned();
        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("access_token".to_owned(), Value::String(access.clone()));
            if let Some(new_refresh) = reply_json.get("refresh_token").and_then(Value::as_str).filter(|s| !s.is_empty())
            {
                obj.insert("refresh_token".to_owned(), Value::String(new_refresh.to_owned()));
            }
            let expires_in = reply_json.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
            obj.insert("expires_at".to_owned(), Value::from(now_s.saturating_add(expires_in)));
        }
        let updated = serde_json::to_string(&parsed).ok();
        return Ok(ResolvedToken { access_token: access, updated_bundle: updated });
    }
    parsed
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| ResolvedToken { access_token: s.to_owned(), updated_bundle: None })
        .ok_or_else(|| CalendarError::new("OAuth credential JSON needs access_token or refresh_token + client_id"))
}

/// Request payload for creating a new calendar event on a linked Google or Microsoft account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCalendarEvent {
    /// Event title / subject.
    pub title: String,
    /// ISO date (`YYYY-MM-DD`).
    pub date: String,
    /// Optional start time (`HH:MM`, 24-hour local/UTC); empty for all-day events.
    pub start_time: String,
    /// Optional end time (`HH:MM`, 24-hour); defaults to 1 hour after `start_time` when empty.
    pub end_time: String,
    /// Optional location.
    pub location: String,
    /// Whether this is an all-day event.
    pub all_day: bool,
}

/// Detect the local system IANA timezone (e.g. `America/Los_Angeles`), falling back to `UTC` (`H1`).
#[must_use]
pub fn local_iana_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let clean = tz.trim().trim_start_matches(':');
        if !clean.is_empty() && !clean.contains('"') && !clean.contains('\n') {
            return clean.to_owned();
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some((_, zone)) = s.split_once("zoneinfo/")
            && !zone.is_empty()
            && !zone.contains('"')
        {
            return zone.to_owned();
        }
    }
    "UTC".to_owned()
}

/// Compute the exclusive next ISO calendar date (`YYYY-MM-DD` + 1 day) required by Google Calendar & Microsoft Graph
/// for all-day events (`M2`).
#[must_use]
pub fn next_iso_date(date: &str) -> String {
    let mut parts = date.split('-');
    if let (Some(y), Some(m), Some(d)) = (
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
    ) && let Ok(dt) = glib::DateTime::from_utc(y, m, d, 12, 0, 0.0)
        && let Ok(next) = dt.add_days(1)
        && let Ok(fmt) = next.format("%Y-%m-%d")
    {
        return fmt.to_string();
    }
    date.to_owned()
}

/// Compute default end time (`start + 1 hour`, clamped to `23:59`) when the user leaves end time blank (`M3`).
#[must_use]
pub fn default_end_time(start: &str) -> String {
    let mut parts = start.split(':');
    if let (Some(h), Some(m)) =
        (parts.next().and_then(|s| s.parse::<u32>().ok()), parts.next().and_then(|s| s.parse::<u32>().ok()))
        && h < 24
        && m < 60
    {
        if h >= 23 {
            return "23:59".to_owned();
        }
        return format!("{:02}:{:02}", h + 1, m);
    }
    "10:00".to_owned()
}

fn is_valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn is_valid_hhmm(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[0..2].iter().all(u8::is_ascii_digit)
        && b[3..5].iter().all(u8::is_ascii_digit)
        && s[0..2].parse::<u8>().is_ok_and(|h| h < 24)
        && s[3..5].parse::<u8>().is_ok_and(|m| m < 60)
}

/// Create a calendar event directly on the user's linked Google Calendar or Microsoft Outlook Calendar
/// in the user's local IANA timezone and persist any rotated OAuth refresh token back into `keyring`.
///
/// # Errors
/// Returns an error if credentials are missing, the provider rejects the request, or the endpoint is invalid.
#[allow(clippy::too_many_lines)]
pub fn create_remote_event(
    account: &Account,
    keyring: &dyn Keyring,
    input: &NewCalendarEvent,
) -> Result<CalendarEvent, CalendarError> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(CalendarError::new("event title must not be empty"));
    }
    if !is_valid_iso_date(input.date.trim()) {
        return Err(CalendarError(format!("invalid date '{}' (expected YYYY-MM-DD)", input.date)));
    }
    if !input.all_day && !input.start_time.trim().is_empty() && !is_valid_hhmm(input.start_time.trim()) {
        return Err(CalendarError(format!("invalid start time '{}' (expected HH:MM)", input.start_time)));
    }
    if !input.all_day && !input.end_time.trim().is_empty() && !is_valid_hhmm(input.end_time.trim()) {
        return Err(CalendarError(format!("invalid end time '{}' (expected HH:MM)", input.end_time)));
    }
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let tz = local_iana_timezone();
    let start_t = if input.all_day || input.start_time.trim().is_empty() {
        "09:00".to_owned()
    } else {
        input.start_time.trim().to_owned()
    };
    let end_t = if input.all_day {
        "00:00".to_owned()
    } else if input.end_time.trim().is_empty() {
        default_end_time(&start_t)
    } else {
        input.end_time.trim().to_owned()
    };
    let next_day = next_iso_date(&input.date);

    match account.provider {
        Provider::Google => {
            let resolved = resolve_oauth_token(&session, &secret, "https://oauth2.googleapis.com/token")?;
            if let Some(updated) = &resolved.updated_bundle {
                let _ = keyring.store(&account.id, account.provider, &account.username, updated);
            }
            let payload = if input.all_day {
                json!({
                    "summary": title,
                    "location": input.location.trim(),
                    "start": { "date": input.date },
                    "end": { "date": next_day },
                })
            } else {
                json!({
                    "summary": title,
                    "location": input.location.trim(),
                    "start": { "dateTime": format!("{}T{start_t}:00", input.date), "timeZone": tz },
                    "end": { "dateTime": format!("{}T{end_t}:00", input.date), "timeZone": tz },
                })
            };
            let url = format!("{base}/calendar/v3/calendars/primary/events");
            let reply = http_request(
                &session,
                "POST",
                &url,
                &format!("Bearer {}", resolved.access_token),
                &[],
                Some(("application/json", &payload.to_string())),
            )?;
            let parsed: Value = serde_json::from_str(&reply)
                .map_err(|err| CalendarError(format!("invalid Google Calendar event reply: {err}")))?;
            let remote_id = parsed
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CalendarError::new("Google Calendar create response omitted event id"))?
                .to_owned();
            Ok(CalendarEvent {
                id: format!("{}:{remote_id}", account.id),
                account_id: account.id.clone(),
                provider: Provider::Google,
                title: title.to_owned(),
                start_date: input.date.clone(),
                end_date: input.date.clone(),
                start_time: if input.all_day { String::new() } else { start_t },
                end_time: if input.all_day { String::new() } else { end_t },
                location: input.location.trim().to_owned(),
                all_day: input.all_day,
            })
        }
        Provider::Microsoft => {
            let resolved =
                resolve_oauth_token(&session, &secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
            if let Some(updated) = &resolved.updated_bundle {
                let _ = keyring.store(&account.id, account.provider, &account.username, updated);
            }
            let payload = if input.all_day {
                json!({
                    "subject": title,
                    "isAllDay": true,
                    "location": { "displayName": input.location.trim() },
                    "start": { "dateTime": format!("{}T00:00:00", input.date), "timeZone": tz },
                    "end": { "dateTime": format!("{next_day}T00:00:00"), "timeZone": tz },
                })
            } else {
                json!({
                    "subject": title,
                    "isAllDay": false,
                    "location": { "displayName": input.location.trim() },
                    "start": { "dateTime": format!("{}T{start_t}:00", input.date), "timeZone": tz },
                    "end": { "dateTime": format!("{}T{end_t}:00", input.date), "timeZone": tz },
                })
            };
            let url = format!("{base}/me/events");
            let reply = http_request(
                &session,
                "POST",
                &url,
                &format!("Bearer {}", resolved.access_token),
                &[],
                Some(("application/json", &payload.to_string())),
            )?;
            let parsed: Value = serde_json::from_str(&reply)
                .map_err(|err| CalendarError(format!("invalid Microsoft Calendar event reply: {err}")))?;
            let remote_id = parsed
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CalendarError::new("Microsoft Graph create response omitted event id"))?
                .to_owned();
            Ok(CalendarEvent {
                id: format!("{}:{remote_id}", account.id),
                account_id: account.id.clone(),
                provider: Provider::Microsoft,
                title: title.to_owned(),
                start_date: input.date.clone(),
                end_date: input.date.clone(),
                start_time: if input.all_day { String::new() } else { start_t },
                end_time: if input.all_day { String::new() } else { end_t },
                location: input.location.trim().to_owned(),
                all_day: input.all_day,
            })
        }
        Provider::Apple | Provider::Local => {
            Err(CalendarError::new("remote event creation currently supports Google & Microsoft OAuth accounts"))
        }
    }
}

/// Parameters for creating a new synced or local reminder (`H269`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReminder {
    /// Reminder title / task text.
    pub title: String,
    /// Optional due date (`YYYY-MM-DD`, empty for undated).
    pub due_date: String,
    /// Optional local due time (`HH:MM`, empty for anytime/all-day).
    pub due_time: String,
}

/// Create a remote reminder/task on a linked Google Tasks or Microsoft To Do account (`H269`).
///
/// # Errors
/// Returns an error if validation fails, credentials are missing, or the remote API rejects creation.
pub fn create_remote_reminder(
    account: &Account,
    keyring: &dyn Keyring,
    input: &NewReminder,
) -> Result<Reminder, CalendarError> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(CalendarError::new("reminder title cannot be empty"));
    }
    let due_date = input.due_date.trim();
    if !due_date.is_empty() && !is_valid_iso_date(due_date) {
        return Err(CalendarError::new("reminder date must be YYYY-MM-DD"));
    }
    let due_time = input.due_time.trim();
    if !due_time.is_empty() && !is_valid_hhmm(due_time) {
        return Err(CalendarError::new("reminder time must be HH:MM (24-hour)"));
    }
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();

    match account.provider {
        Provider::Google => {
            create_google_reminder(account, keyring, &session, &base, &secret, title, due_date, due_time)
        }
        Provider::Microsoft => {
            create_microsoft_reminder(account, keyring, &session, &base, &secret, title, due_date, due_time)
        }
        Provider::Apple => create_apple_reminder(account, &session, &base, &secret, title, due_date, due_time),
        Provider::Local => {
            Err(CalendarError::new("remote reminder creation requires a synced Google, Microsoft, or Apple account"))
        }
    }
}

fn escape_ics_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn current_ics_utc_stamp() -> String {
    glib::DateTime::now_utc()
        .ok()
        .and_then(|d| d.format("%Y%m%dT%H%M%SZ").ok())
        .map_or_else(|| "20260101T000000Z".to_owned(), |s| s.to_string())
}

fn render_caldav_vtodo(uid: &str, title: &str, due_date: &str, due_time: &str, completed: bool) -> String {
    let stamp = current_ics_utc_stamp();
    let mut ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//NeoDesk OS//Calendar//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:{stamp}\r\nSUMMARY:{}\r\n",
        escape_ics_text(title)
    );
    if !due_date.is_empty() {
        let compact_date = due_date.replace('-', "");
        if due_time.is_empty() {
            let _ = write!(ics, "DUE;VALUE=DATE:{compact_date}\r\n");
        } else {
            let compact_time = due_time.replace(':', "");
            let _ = write!(ics, "DUE:{compact_date}T{compact_time}00Z\r\n");
        }
    }
    if completed {
        ics.push_str("STATUS:COMPLETED\r\nPERCENT-COMPLETE:100\r\n");
        let _ = write!(ics, "COMPLETED:{stamp}\r\n");
    } else {
        ics.push_str("STATUS:NEEDS-ACTION\r\nPERCENT-COMPLETE:0\r\n");
    }
    ics.push_str("END:VTODO\r\nEND:VCALENDAR\r\n");
    ics
}

fn caldav_vtodo_url(base: &str, uid: &str) -> String {
    let escaped = glib::Uri::escape_string(uid, None, false);
    format!("{base}/{escaped}.ics")
}

fn create_apple_reminder(
    account: &Account,
    session: &soup::Session,
    base: &str,
    secret: &str,
    title: &str,
    due_date: &str,
    due_time: &str,
) -> Result<Reminder, CalendarError> {
    let uid = format!("neodesk-{}", glib::uuid_string_random());
    let auth = format!("Basic {}", base64_encode(format!("{}:{}", account.username, secret).as_bytes()));
    let ics = render_caldav_vtodo(&uid, title, due_date, due_time, false);
    let url = caldav_vtodo_url(base, &uid);
    let _ = http_request(
        session,
        "PUT",
        &url,
        &auth,
        &[("If-None-Match", "*")],
        Some(("text/calendar; charset=utf-8", &ics)),
    )?;
    Ok(Reminder {
        id: uid,
        account_id: account.id.clone(),
        provider: Provider::Apple,
        title: title.to_owned(),
        due_date: due_date.to_owned(),
        due_time: due_time.to_owned(),
        completed: false,
        dismissed: false,
        snoozed_until: 0,
        notified_at: 0,
        list_name: "iCloud Reminders".to_owned(),
        list_id: String::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn create_google_reminder(
    account: &Account,
    keyring: &dyn Keyring,
    session: &soup::Session,
    base: &str,
    secret: &str,
    title: &str,
    due_date: &str,
    due_time: &str,
) -> Result<Reminder, CalendarError> {
    let resolved = resolve_oauth_token(session, secret, "https://oauth2.googleapis.com/token")?;
    if let Some(updated) = &resolved.updated_bundle {
        let _ = keyring.store(&account.id, account.provider, &account.username, updated);
    }
    let mut body = serde_json::Map::new();
    body.insert("title".to_owned(), Value::String(title.to_owned()));
    if !due_date.is_empty() {
        body.insert("due".to_owned(), Value::String(format!("{due_date}T00:00:00.000Z")));
    }
    if !due_time.is_empty() {
        body.insert("notes".to_owned(), Value::String(format!("due_time={due_time}")));
    }
    let url = format!("{base}/tasks/v1/lists/@default/tasks");
    let reply = http_request(
        session,
        "POST",
        &url,
        &format!("Bearer {}", resolved.access_token),
        &[],
        Some(("application/json", &Value::Object(body).to_string())),
    )?;
    let parsed: Value = serde_json::from_str(&reply)
        .map_err(|err| CalendarError(format!("invalid Google Tasks create reply: {err}")))?;
    let remote_id = parsed
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CalendarError::new("Google Tasks create response omitted task id"))?
        .to_owned();
    Ok(Reminder {
        id: remote_id,
        account_id: account.id.clone(),
        provider: Provider::Google,
        title: title.to_owned(),
        due_date: due_date.to_owned(),
        due_time: due_time.to_owned(),
        completed: false,
        dismissed: false,
        snoozed_until: 0,
        notified_at: 0,
        list_name: "Google Tasks".to_owned(),
        list_id: "@default".to_owned(),
    })
}

#[allow(clippy::too_many_arguments)]
fn create_microsoft_reminder(
    account: &Account,
    keyring: &dyn Keyring,
    session: &soup::Session,
    base: &str,
    secret: &str,
    title: &str,
    due_date: &str,
    due_time: &str,
) -> Result<Reminder, CalendarError> {
    let resolved = resolve_oauth_token(session, secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
    if let Some(updated) = &resolved.updated_bundle {
        let _ = keyring.store(&account.id, account.provider, &account.username, updated);
    }
    let auth = format!("Bearer {}", resolved.access_token);
    let (list_id, list_name) = resolve_microsoft_default_list(session, base, &auth)?;
    let tz = local_iana_timezone();
    let mut body = serde_json::Map::new();
    body.insert("title".to_owned(), Value::String(title.to_owned()));
    if !due_date.is_empty() {
        let t = if due_time.is_empty() { "09:00" } else { due_time };
        body.insert(
            "dueDateTime".to_owned(),
            serde_json::json!({ "dateTime": format!("{due_date}T{t}:00"), "timeZone": tz }),
        );
        body.insert("isReminderOn".to_owned(), Value::Bool(true));
        body.insert(
            "reminderDateTime".to_owned(),
            serde_json::json!({ "dateTime": format!("{due_date}T{t}:00"), "timeZone": tz }),
        );
    }
    let url = format!("{base}/me/todo/lists/{}/tasks", glib::Uri::escape_string(&list_id, None, false));
    let reply =
        http_request(session, "POST", &url, &auth, &[], Some(("application/json", &Value::Object(body).to_string())))?;
    let parsed: Value = serde_json::from_str(&reply)
        .map_err(|err| CalendarError(format!("invalid Microsoft To Do create reply: {err}")))?;
    let remote_id = parsed
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CalendarError::new("Microsoft To Do create response omitted task id"))?
        .to_owned();
    Ok(Reminder {
        id: remote_id,
        account_id: account.id.clone(),
        provider: Provider::Microsoft,
        title: title.to_owned(),
        due_date: due_date.to_owned(),
        due_time: due_time.to_owned(),
        completed: false,
        dismissed: false,
        snoozed_until: 0,
        notified_at: 0,
        list_name,
        list_id,
    })
}

fn resolve_microsoft_default_list(
    session: &soup::Session,
    base: &str,
    auth: &str,
) -> Result<(String, String), CalendarError> {
    let lists_url = format!("{base}/me/todo/lists");
    let body = http_request(session, "GET", &lists_url, auth, &[], None)?;
    let parsed: Value = serde_json::from_str(&body)
        .map_err(|err| CalendarError(format!("invalid Microsoft To Do lists JSON: {err}")))?;
    let lists = parsed
        .get("value")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| CalendarError::new("no Microsoft To Do task list found on this account"))?;
    let chosen = lists
        .iter()
        .find(|l| l.get("wellknownListName").and_then(Value::as_str) == Some("defaultList"))
        .unwrap_or(&lists[0]);
    let list_id = chosen
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CalendarError::new("Microsoft To Do list missing id"))?
        .to_owned();
    let list_name = chosen.get("displayName").and_then(Value::as_str).unwrap_or("Tasks").to_owned();
    Ok((list_id, list_name))
}

/// Update completion status of a remote Google Tasks or Microsoft To Do reminder (`H269`).
///
/// # Errors
/// Returns an error if credentials are missing or the remote API rejects the update.
pub fn complete_remote_reminder(
    account: &Account,
    keyring: &dyn Keyring,
    reminder: &Reminder,
    completed: bool,
) -> Result<(), CalendarError> {
    let task_id = reminder.id.trim();
    if task_id.is_empty() || task_id.contains('/') || task_id.contains("..") {
        return Err(CalendarError::new("invalid reminder ID"));
    }
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let escaped_task = glib::Uri::escape_string(task_id, None, false);

    match account.provider {
        Provider::Google => {
            let resolved = resolve_oauth_token(&session, &secret, "https://oauth2.googleapis.com/token")?;
            if let Some(updated) = &resolved.updated_bundle {
                let _ = keyring.store(&account.id, account.provider, &account.username, updated);
            }
            let list = if reminder.list_id.is_empty() { "@default" } else { reminder.list_id.as_str() };
            let url =
                format!("{base}/tasks/v1/lists/{}/tasks/{escaped_task}", glib::Uri::escape_string(list, None, false));
            let payload = serde_json::json!({ "status": if completed { "completed" } else { "needsAction" } });
            let _ = http_request(
                &session,
                "PATCH",
                &url,
                &format!("Bearer {}", resolved.access_token),
                &[],
                Some(("application/json", &payload.to_string())),
            )?;
            Ok(())
        }
        Provider::Microsoft => {
            let resolved =
                resolve_oauth_token(&session, &secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
            if let Some(updated) = &resolved.updated_bundle {
                let _ = keyring.store(&account.id, account.provider, &account.username, updated);
            }
            let auth = format!("Bearer {}", resolved.access_token);
            let list_id = if reminder.list_id.is_empty() {
                resolve_microsoft_default_list(&session, &base, &auth)?.0
            } else {
                reminder.list_id.clone()
            };
            let url = format!(
                "{base}/me/todo/lists/{}/tasks/{escaped_task}",
                glib::Uri::escape_string(&list_id, None, false)
            );
            let payload = serde_json::json!({ "status": if completed { "completed" } else { "notStarted" } });
            let _ =
                http_request(&session, "PATCH", &url, &auth, &[], Some(("application/json", &payload.to_string())))?;
            Ok(())
        }
        Provider::Apple => {
            let auth = format!("Basic {}", base64_encode(format!("{}:{}", account.username, secret).as_bytes()));
            let url = caldav_vtodo_url(&base, task_id);
            let ics = render_caldav_vtodo(task_id, &reminder.title, &reminder.due_date, &reminder.due_time, completed);
            let _ = http_request(&session, "PUT", &url, &auth, &[], Some(("text/calendar; charset=utf-8", &ics)))?;
            Ok(())
        }
        Provider::Local => Ok(()),
    }
}

/// Delete a remote Google Tasks or Microsoft To Do reminder (`H269`).
///
/// # Errors
/// Returns an error if credentials are missing or the remote API rejects deletion.
pub fn delete_remote_reminder(
    account: &Account,
    keyring: &dyn Keyring,
    reminder: &Reminder,
) -> Result<(), CalendarError> {
    let task_id = reminder.id.trim();
    if task_id.is_empty() || task_id.contains('/') || task_id.contains("..") {
        return Err(CalendarError::new("invalid reminder ID"));
    }
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let escaped_task = glib::Uri::escape_string(task_id, None, false);

    let (token_url, delete_url) = match account.provider {
        Provider::Google => {
            let list = if reminder.list_id.is_empty() { "@default" } else { reminder.list_id.as_str() };
            (
                "https://oauth2.googleapis.com/token",
                format!("{base}/tasks/v1/lists/{}/tasks/{escaped_task}", glib::Uri::escape_string(list, None, false)),
            )
        }
        Provider::Microsoft => {
            let resolved =
                resolve_oauth_token(&session, &secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
            if let Some(updated) = &resolved.updated_bundle {
                let _ = keyring.store(&account.id, account.provider, &account.username, updated);
            }
            let auth = format!("Bearer {}", resolved.access_token);
            let list_id = if reminder.list_id.is_empty() {
                resolve_microsoft_default_list(&session, &base, &auth)?.0
            } else {
                reminder.list_id.clone()
            };
            let url = format!(
                "{base}/me/todo/lists/{}/tasks/{escaped_task}",
                glib::Uri::escape_string(&list_id, None, false)
            );
            let msg = soup::Message::new("DELETE", &url)
                .map_err(|err| CalendarError(format!("invalid delete URL: {err}")))?;
            if let Some(headers) = msg.request_headers() {
                headers.replace("Authorization", &auth);
            }
            let _ = session
                .send_and_read(&msg, gio::Cancellable::NONE)
                .map_err(|err| CalendarError(format!("delete reminder request failed: {err}")))?;
            let status = msg.status_code();
            return if (200..300).contains(&status) || status == 404 {
                Ok(())
            } else {
                Err(CalendarError(format!("reminder server returned HTTP {status} on delete")))
            };
        }
        Provider::Apple => {
            let auth = format!("Basic {}", base64_encode(format!("{}:{}", account.username, secret).as_bytes()));
            let url = caldav_vtodo_url(&base, task_id);
            let msg = soup::Message::new("DELETE", &url)
                .map_err(|err| CalendarError(format!("invalid CalDAV delete URL: {err}")))?;
            if let Some(headers) = msg.request_headers() {
                headers.replace("Authorization", &auth);
            }
            let _ = session
                .send_and_read(&msg, gio::Cancellable::NONE)
                .map_err(|err| CalendarError(format!("CalDAV delete reminder request failed: {err}")))?;
            let status = msg.status_code();
            return if (200..300).contains(&status) || status == 404 {
                Ok(())
            } else {
                Err(CalendarError(format!("CalDAV server returned HTTP {status} on reminder delete")))
            };
        }
        Provider::Local => return Ok(()),
    };
    let resolved = resolve_oauth_token(&session, &secret, token_url)?;
    if let Some(updated) = &resolved.updated_bundle {
        let _ = keyring.store(&account.id, account.provider, &account.username, updated);
    }
    let msg =
        soup::Message::new("DELETE", &delete_url).map_err(|err| CalendarError(format!("invalid delete URL: {err}")))?;
    if let Some(headers) = msg.request_headers() {
        headers.replace("Authorization", &format!("Bearer {}", resolved.access_token));
    }
    let _ = session
        .send_and_read(&msg, gio::Cancellable::NONE)
        .map_err(|err| CalendarError(format!("delete reminder request failed: {err}")))?;
    let status = msg.status_code();
    if (200..300).contains(&status) || status == 404 {
        Ok(())
    } else {
        Err(CalendarError(format!("reminder server returned HTTP {status} on delete")))
    }
}

/// Delete a remote calendar event by ID (accepts either raw remote ID or `<account_id>:<remote_id>`)
/// from a linked Google Calendar or Microsoft Outlook Calendar (`H265`).
///
/// # Errors
/// Returns an error if credentials are missing or the calendar server rejects the deletion.
pub fn delete_remote_event(account: &Account, keyring: &dyn Keyring, event_id: &str) -> Result<(), CalendarError> {
    let raw = event_id.trim();
    let remote_id = raw.strip_prefix(&format!("{}:", account.id)).unwrap_or(raw).trim();
    if remote_id.is_empty() || remote_id.contains('/') || remote_id.contains("..") {
        return Err(CalendarError::new("invalid calendar event ID"));
    }
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let escaped = glib::Uri::escape_string(remote_id, None, false);

    let (token_url, delete_url) = match account.provider {
        Provider::Google => {
            ("https://oauth2.googleapis.com/token", format!("{base}/calendar/v3/calendars/primary/events/{escaped}"))
        }
        Provider::Microsoft => {
            ("https://login.microsoftonline.com/common/oauth2/v2.0/token", format!("{base}/me/events/{escaped}"))
        }
        Provider::Apple | Provider::Local => {
            return Err(CalendarError::new(
                "remote event deletion currently supports Google & Microsoft OAuth accounts",
            ));
        }
    };
    let resolved = resolve_oauth_token(&session, &secret, token_url)?;
    if let Some(updated) = &resolved.updated_bundle {
        let _ = keyring.store(&account.id, account.provider, &account.username, updated);
    }
    let msg =
        soup::Message::new("DELETE", &delete_url).map_err(|err| CalendarError(format!("invalid delete URL: {err}")))?;
    if let Some(headers) = msg.request_headers() {
        headers.replace("Authorization", &format!("Bearer {}", resolved.access_token));
    }
    let _ = session
        .send_and_read(&msg, gio::Cancellable::NONE)
        .map_err(|err| CalendarError(format!("delete event request failed: {err}")))?;
    let status = msg.status_code();
    if (200..300).contains(&status) || status == 404 {
        Ok(())
    } else {
        Err(CalendarError(format!("calendar server returned HTTP {status} on delete")))
    }
}

/// Obtain a valid bearer token for `account`, refreshing via `refresh_token` if expired and persisting
/// any rotated token bundle back into `keyring`. Used by OS apps (Calendar, Store, `OneDrive`).
///
/// # Errors
/// Returns an error if the account has no stored credential or token refresh fails.
pub fn active_bearer_token(account: &Account, keyring: &dyn Keyring) -> Result<String, CalendarError> {
    let secret = keyring
        .lookup(&account.id, account.provider)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CalendarError::new("no credential stored in the login keyring"))?;
    let default_url = match account.provider {
        Provider::Google => "https://oauth2.googleapis.com/token",
        Provider::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        Provider::Apple | Provider::Local => {
            return Err(CalendarError::new("this provider does not use OAuth bearer tokens"));
        }
    };
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let resolved = resolve_oauth_token(&session, &secret, default_url)?;
    if let Some(updated) = &resolved.updated_bundle {
        let _ = keyring.store(&account.id, account.provider, &account.username, updated);
    }
    Ok(resolved.access_token)
}

fn sync_window_iso() -> (String, String) {
    let now = glib::DateTime::now_utc().ok();
    let start = now
        .as_ref()
        .and_then(|d| d.add_days(-7).ok())
        .and_then(|d| d.format("%Y-%m-%dT00:00:00Z").ok())
        .map_or_else(|| "2026-01-01T00:00:00Z".to_owned(), |s| s.to_string());
    let end = now
        .as_ref()
        .and_then(|d| d.add_days(SYNC_WINDOW_DAYS).ok())
        .and_then(|d| d.format("%Y-%m-%dT23:59:59Z").ok())
        .map_or_else(|| "2026-12-31T23:59:59Z".to_owned(), |s| s.to_string());
    (start, end)
}

type SyncWithRotation = (Vec<CalendarEvent>, Vec<Reminder>, Option<String>);

/// Sync a single account using `secret` from the keyring and return parsed `(events, reminders)` plus
/// an optional rotated OAuth credential JSON bundle to persist back into `libsecret`.
fn sync_account_with_rotation(account: &Account, secret: &str) -> Result<SyncWithRotation, CalendarError> {
    let base = validate_endpoint(&account.endpoint)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();
    let (start_iso, end_iso) = sync_window_iso();

    match account.provider {
        Provider::Apple => {
            let auth = format!("Basic {}", base64_encode(format!("{}:{}", account.username, secret).as_bytes()));
            let xml = http_request(
                &session,
                "REPORT",
                &base,
                &auth,
                &[("Depth", "1")],
                Some(("application/xml; charset=utf-8", CALDAV_REPORT_BODY)),
            )?;
            let mut all_events = Vec::new();
            let mut all_reminders = Vec::new();
            let blocks = extract_caldav_ics(&xml);
            if blocks.is_empty() && xml.contains("BEGIN:VCALENDAR") {
                let (ev, rem) = parse_ics(&xml, &account.id, Provider::Apple);
                all_events.extend(ev);
                all_reminders.extend(rem);
            } else {
                for ics in blocks {
                    let (ev, rem) = parse_ics(&ics, &account.id, Provider::Apple);
                    all_events.extend(ev);
                    all_reminders.extend(rem);
                }
            }
            Ok((all_events, all_reminders, None))
        }
        Provider::Google => {
            let resolved = resolve_oauth_token(&session, secret, "https://oauth2.googleapis.com/token")?;
            let auth = format!("Bearer {}", resolved.access_token);
            let cal_url = format!(
                "{base}/calendar/v3/calendars/primary/events?singleEvents=true&orderBy=startTime&timeMin={start_iso}&timeMax={end_iso}"
            );
            let ev_body = http_request(&session, "GET", &cal_url, &auth, &[], None)?;
            let events = parse_google_events(&ev_body, &account.id);
            let tasks_url = format!("{base}/tasks/v1/lists/@default/tasks?showCompleted=false");
            let reminders = http_request(&session, "GET", &tasks_url, &auth, &[], None)
                .map_or_else(|_| Vec::new(), |body| parse_google_tasks(&body, &account.id, "Google Tasks"));
            Ok((events, reminders, resolved.updated_bundle))
        }
        Provider::Microsoft => {
            let resolved =
                resolve_oauth_token(&session, secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
            let auth = format!("Bearer {}", resolved.access_token);
            let prefer_tz = format!("outlook.timezone=\"{}\"", local_iana_timezone());
            let cal_url = format!("{base}/me/calendarView?startDateTime={start_iso}&endDateTime={end_iso}&$top=100");
            let ev_body = http_request(&session, "GET", &cal_url, &auth, &[("Prefer", &prefer_tz)], None)?;
            let events = parse_microsoft_events(&ev_body, &account.id);
            let lists_url = format!("{base}/me/todo/lists");
            let mut reminders = Vec::new();
            if let Ok(lists_body) = http_request(&session, "GET", &lists_url, &auth, &[], None)
                && let Ok(parsed) = serde_json::from_str::<Value>(&lists_body)
                && let Some(lists) = parsed.get("value").and_then(Value::as_array)
            {
                for list in lists.iter().take(5) {
                    let Some(list_id) = list.get("id").and_then(Value::as_str) else { continue };
                    let list_name = list.get("displayName").and_then(Value::as_str).unwrap_or("To Do");
                    let tasks_url = format!(
                        "{base}/me/todo/lists/{}/tasks?$top=100",
                        glib::Uri::escape_string(list_id, None, false)
                    );
                    if let Ok(task_body) = http_request(&session, "GET", &tasks_url, &auth, &[], None) {
                        reminders.extend(parse_microsoft_tasks(&task_body, &account.id, list_name, list_id));
                    }
                }
            }
            Ok((events, reminders, resolved.updated_bundle))
        }
        Provider::Local => Ok((Vec::new(), Vec::new(), None)),
    }
}

/// Sync a single account using `secret` from the keyring and return parsed `(events, reminders)`.
///
/// # Errors
/// Endpoint validation, network I/O, authentication, or response size limits failed.
pub fn sync_account(account: &Account, secret: &str) -> Result<(Vec<CalendarEvent>, Vec<Reminder>), CalendarError> {
    let (events, reminders, _) = sync_account_with_rotation(account, secret)?;
    Ok((events, reminders))
}

/// Sync all enabled accounts in `store` using credentials from `keyring`.
pub fn sync_all(store: &mut CalendarStore, keyring: &dyn Keyring) -> Vec<SyncOutcome> {
    let accounts = store.accounts().unwrap_or_default();
    let now_utc = glib::DateTime::now_utc()
        .ok()
        .and_then(|d| d.format("%Y-%m-%dT%H:%M:%SZ").ok())
        .map_or_else(|| "1970-01-01T00:00:00Z".to_owned(), |s| s.to_string());
    let mut outcomes = Vec::new();
    for account in accounts {
        if !account.enabled {
            continue;
        }
        let outcome = match keyring.lookup(&account.id, account.provider) {
            Ok(Some(secret)) if !secret.trim().is_empty() => match sync_account_with_rotation(&account, &secret) {
                Ok((events, reminders, rotated)) => {
                    if let Some(updated_secret) = rotated {
                        let _ = keyring.store(&account.id, account.provider, &account.username, &updated_secret);
                    }
                    let (ev_count, rem_count) = (events.len(), reminders.len());
                    match store.replace_items(&account.id, &events, &reminders, &now_utc) {
                        Ok(()) => SyncOutcome {
                            account_id: account.id,
                            label: account.label,
                            events: ev_count,
                            reminders: rem_count,
                            error: None,
                        },
                        Err(err) => SyncOutcome {
                            account_id: account.id,
                            label: account.label,
                            events: 0,
                            reminders: 0,
                            error: Some(err.0),
                        },
                    }
                }
                Err(err) => {
                    let _ = store.record_error(&account.id, &err.0);
                    SyncOutcome {
                        account_id: account.id,
                        label: account.label,
                        events: 0,
                        reminders: 0,
                        error: Some(err.0),
                    }
                }
            },
            Ok(_) => {
                let msg = "No credential stored in the login keyring".to_owned();
                let _ = store.record_error(&account.id, &msg);
                SyncOutcome { account_id: account.id, label: account.label, events: 0, reminders: 0, error: Some(msg) }
            }
            Err(err) => {
                let _ = store.record_error(&account.id, &err.0);
                SyncOutcome {
                    account_id: account.id,
                    label: account.label,
                    events: 0,
                    reminders: 0,
                    error: Some(err.0),
                }
            }
        };
        outcomes.push(outcome);
    }
    outcomes
}

/// How often background sync refreshes linked calendars.
pub const SYNC_INTERVAL: Duration = Duration::from_mins(15);

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    struct MemKeyring(std::cell::RefCell<std::collections::HashMap<(String, Provider), String>>);

    impl Keyring for MemKeyring {
        fn store(&self, id: &str, p: Provider, _l: &str, secret: &str) -> Result<(), CalendarError> {
            self.0.borrow_mut().insert((id.to_owned(), p), secret.to_owned());
            Ok(())
        }
        fn lookup(&self, id: &str, p: Provider) -> Result<Option<String>, CalendarError> {
            Ok(self.0.borrow().get(&(id.to_owned(), p)).cloned())
        }
        fn clear(&self, id: &str, p: Provider) -> Result<(), CalendarError> {
            self.0.borrow_mut().remove(&(id.to_owned(), p));
            Ok(())
        }
    }

    #[test]
    fn endpoint_validation_rejects_plain_http_except_loopback() {
        assert!(validate_endpoint("https://caldav.icloud.com/").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:8080/cal").is_ok());
        assert!(validate_endpoint("http://example.com/cal").is_err());
        assert!(validate_endpoint("ftp://caldav.icloud.com").is_err());
        assert!(validate_endpoint("   ").is_err());
    }

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }

    #[test]
    fn sync_all_syncs_apple_caldav_over_loopback_http_and_stores_results() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("REPORT "));
            assert!(req.contains("Authorization: Basic "));
            let body = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:loop-1\r\nSUMMARY:Coffee\r\nDTSTART:20261203T080000Z\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nUID:loop-t1\r\nSUMMARY:Ship NeoDesk\r\nDUE:20261203\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let mut store = CalendarStore::open(&dir.path().join("calendar.db")).unwrap();
        store
            .upsert_account(&Account {
                id: "apple-1".into(),
                provider: Provider::Apple,
                label: "Alex iCloud".into(),
                username: "alex@icloud.com".into(),
                endpoint: format!("http://{addr}/cal"),
                enabled: true,
                last_sync: String::new(),
                last_error: String::new(),
            })
            .unwrap();
        let keyring = MemKeyring(std::cell::RefCell::new(std::collections::HashMap::new()));
        keyring.store("apple-1", Provider::Apple, "Alex iCloud", "abcd-efgh-ijkl-mnop").unwrap();

        let outcomes = sync_all(&mut store, &keyring);
        server.join().unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].error, None);
        assert_eq!((outcomes[0].events, outcomes[0].reminders), (1, 1));
        assert_eq!(store.events_for_date("2026-12-03").unwrap()[0].title, "Coffee");
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap()[0].title, "Ship NeoDesk");
    }

    #[test]
    fn oauth_refresh_rotates_token_into_keyring_and_creates_remote_events() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // Request 1: refresh_token POST
            let (mut s1, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 4096];
            let n = s1.read(&mut buf).unwrap();
            let req1 = String::from_utf8_lossy(&buf[..n]);
            assert!(req1.starts_with("POST /token"), "expected token POST, got: {req1}");
            let body1 = r#"{"access_token":"fresh_tok_2","refresh_token":"rot_ref_2","expires_in":3600}"#;
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body1}",
                body1.len()
            );
            s1.write_all(resp1.as_bytes()).unwrap();

            // Request 2: Microsoft Graph POST /me/events using the freshly rotated access token
            let (mut s2, _) = listener.accept().unwrap();
            let n2 = s2.read(&mut buf).unwrap();
            let req2 = String::from_utf8_lossy(&buf[..n2]);
            assert!(req2.starts_with("POST /me/events"), "expected /me/events POST, got: {req2}");
            assert!(req2.contains("Authorization: Bearer fresh_tok_2"), "missing rotated bearer: {req2}");
            let body2 = r#"{"id":"evt-ms-99","subject":"Design Review"}"#;
            let resp2 = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body2}",
                body2.len()
            );
            s2.write_all(resp2.as_bytes()).unwrap();
        });

        let account = Account {
            id: "ms-1".into(),
            provider: Provider::Microsoft,
            label: "alex@contoso.com".into(),
            username: "alex@contoso.com".into(),
            endpoint: format!("http://{addr}"),
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        let keyring = MemKeyring(std::cell::RefCell::new(std::collections::HashMap::new()));
        // Expired access token (expires_at = 100) must trigger refresh_token rotation.
        let expired_bundle = serde_json::json!({
            "access_token": "stale_tok_1",
            "refresh_token": "old_ref_1",
            "expires_at": 100,
            "client_id": "d64fe278-ba9b-491e-957c-eba07a121294",
            "token_url": format!("http://{addr}/token"),
        })
        .to_string();
        keyring.store("ms-1", Provider::Microsoft, "alex@contoso.com", &expired_bundle).unwrap();

        let created = create_remote_event(
            &account,
            &keyring,
            &NewCalendarEvent {
                title: "Design Review".into(),
                date: "2026-12-27".into(),
                start_time: "14:00".into(),
                end_time: "15:00".into(),
                location: "Studio A".into(),
                all_day: false,
            },
        )
        .unwrap();
        server.join().unwrap();

        assert_eq!(created.id, "ms-1:evt-ms-99");
        assert_eq!(created.title, "Design Review");
        assert_eq!(created.start_date, "2026-12-27");
        assert_eq!(created.start_time, "14:00");
        assert_eq!(created.end_time, "15:00");
        assert_eq!(created.location, "Studio A");

        // Verify rotated refresh_token + new access_token were persisted back into keyring!
        let stored = keyring.lookup("ms-1", Provider::Microsoft).unwrap().unwrap();
        let stored_json: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(stored_json["access_token"], "fresh_tok_2");
        assert_eq!(stored_json["refresh_token"], "rot_ref_2");
        assert!(stored_json["expires_at"].as_u64().unwrap_or(0) > 1_700_000_000);

        // Second active_bearer_token call must reuse the cached unexpired token without hitting the network!
        assert_eq!(active_bearer_token(&account, &keyring).unwrap(), "fresh_tok_2");

        // Verify local date math and smart default end times (`H1`, `M2`, `M3`).
        assert_eq!(next_iso_date("2026-12-31"), "2027-01-01");
        assert_eq!(default_end_time("14:00"), "15:00");
        assert_eq!(default_end_time("23:30"), "23:59");
        assert!(is_valid_iso_date("2026-12-27"));
        assert!(!is_valid_iso_date("--provider"));
        assert!(is_valid_hhmm("14:30"));
        assert!(!is_valid_hhmm("25:99"));
    }

    fn read_full_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut raw = Vec::new();
        let mut chunk = [0_u8; 4096];
        let mut header_end: Option<usize> = None;
        let mut content_len: usize = 0;
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let hdrs = String::from_utf8_lossy(&raw[..pos]);
                for line in hdrs.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && raw.len() >= end + content_len
            {
                break;
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    #[test]
    fn apple_caldav_vtodo_create_complete_and_delete_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // 1. PUT create
            let (mut s1, _) = listener.accept().unwrap();
            let r1 = read_full_http_request(&mut s1);
            assert!(r1.starts_with("PUT /cal/neodesk-"), "expected CalDAV PUT create: {r1}");
            assert!(r1.contains("BEGIN:VTODO") && r1.contains("SUMMARY:Buy milk"), "got: {r1}");
            s1.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();

            // 2. PUT complete
            let (mut s2, _) = listener.accept().unwrap();
            let r2 = read_full_http_request(&mut s2);
            assert!(r2.starts_with("PUT /cal/neodesk-"), "expected CalDAV PUT complete: {r2}");
            assert!(r2.contains("STATUS:COMPLETED"), "got: {r2}");
            s2.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();

            // 3. DELETE
            let (mut s3, _) = listener.accept().unwrap();
            let r3 = read_full_http_request(&mut s3);
            assert!(r3.starts_with("DELETE /cal/neodesk-"), "expected CalDAV DELETE: {r3}");
            s3.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });

        let account = Account {
            id: "apple-rt".into(),
            provider: Provider::Apple,
            label: "iCloud".into(),
            username: "alex@icloud.com".into(),
            endpoint: format!("http://{addr}/cal"),
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        let keyring = MemKeyring(std::cell::RefCell::new(std::collections::HashMap::new()));
        keyring.store("apple-rt", Provider::Apple, "iCloud", "app-pass").unwrap();

        let created = create_remote_reminder(
            &account,
            &keyring,
            &NewReminder { title: "Buy milk".into(), due_date: "2026-12-28".into(), due_time: "15:30".into() },
        )
        .unwrap();
        assert!(created.id.starts_with("neodesk-"));
        complete_remote_reminder(&account, &keyring, &created, true).unwrap();
        delete_remote_reminder(&account, &keyring, &created).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn remote_create_errors_when_server_omits_id() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 4096];
            let _ = s.read(&mut buf);
            let body = r#"{"title":"Missing id"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).unwrap();
        });

        let account = Account {
            id: "g-1".into(),
            provider: Provider::Google,
            label: "Google".into(),
            username: "alex@gmail.com".into(),
            endpoint: format!("http://{addr}"),
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        let keyring = MemKeyring(std::cell::RefCell::new(std::collections::HashMap::new()));
        keyring.store("g-1", Provider::Google, "Google", "tok-123").unwrap();

        let err = create_remote_reminder(
            &account,
            &keyring,
            &NewReminder { title: "Missing id".into(), due_date: String::new(), due_time: String::new() },
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(err.0.contains("omitted task id"), "{err:?}");
    }
}
