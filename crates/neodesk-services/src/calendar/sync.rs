// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Network sync engine for Apple iCloud `CalDAV`, Google Calendar/Tasks, and Microsoft Graph using `libsoup3`.
//!
//! All network endpoints must use HTTPS (except `http://127.0.0.1:` / `http://[::1]:` for local mock testing).
//! Credentials are read exclusively from the provided [`Keyring`] and never logged.

use std::time::Duration;

use serde_json::Value;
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

/// Resolve a raw OAuth token or JSON refresh bundle (`{"refresh_token", "client_id", "token_url"}`) into a bearer token.
fn resolve_oauth_token(
    session: &soup::Session,
    secret: &str,
    default_token_url: &str,
) -> Result<String, CalendarError> {
    let trimmed = secret.trim();
    if !trimmed.starts_with('{') {
        return Ok(trimmed.to_owned());
    }
    let parsed: Value =
        serde_json::from_str(trimmed).map_err(|err| CalendarError(format!("invalid OAuth credential JSON: {err}")))?;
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
        let json: Value = serde_json::from_slice(reply.as_ref())
            .map_err(|err| CalendarError(format!("invalid OAuth token reply: {err}")))?;
        let access = json
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CalendarError::new("OAuth token reply omitted access_token"))?;
        return Ok(access.to_owned());
    }
    parsed
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| CalendarError::new("OAuth credential JSON needs access_token or refresh_token + client_id"))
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

/// Sync a single account using `secret` from the keyring and return parsed `(events, reminders)`.
///
/// # Errors
/// Endpoint validation, network I/O, authentication, or response size limits failed.
pub fn sync_account(account: &Account, secret: &str) -> Result<(Vec<CalendarEvent>, Vec<Reminder>), CalendarError> {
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
            Ok((all_events, all_reminders))
        }
        Provider::Google => {
            let token = resolve_oauth_token(&session, secret, "https://oauth2.googleapis.com/token")?;
            let auth = format!("Bearer {token}");
            let cal_url = format!(
                "{base}/calendar/v3/calendars/primary/events?singleEvents=true&orderBy=startTime&timeMin={start_iso}&timeMax={end_iso}"
            );
            let ev_body = http_request(&session, "GET", &cal_url, &auth, &[], None)?;
            let events = parse_google_events(&ev_body, &account.id);
            let tasks_url = format!("{base}/tasks/v1/lists/@default/tasks?showCompleted=false");
            let reminders = http_request(&session, "GET", &tasks_url, &auth, &[], None)
                .map_or_else(|_| Vec::new(), |body| parse_google_tasks(&body, &account.id, "Google Tasks"));
            Ok((events, reminders))
        }
        Provider::Microsoft => {
            let token =
                resolve_oauth_token(&session, secret, "https://login.microsoftonline.com/common/oauth2/v2.0/token")?;
            let auth = format!("Bearer {token}");
            let cal_url = format!("{base}/me/calendarView?startDateTime={start_iso}&endDateTime={end_iso}&$top=100");
            let ev_body = http_request(&session, "GET", &cal_url, &auth, &[], None)?;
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
                        reminders.extend(parse_microsoft_tasks(&task_body, &account.id, list_name));
                    }
                }
            }
            Ok((events, reminders))
        }
    }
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
            Ok(Some(secret)) if !secret.trim().is_empty() => match sync_account(&account, &secret) {
                Ok((events, reminders)) => {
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
                label: "Randy iCloud".into(),
                username: "randy@icloud.com".into(),
                endpoint: format!("http://{addr}/cal"),
                enabled: true,
                last_sync: String::new(),
                last_error: String::new(),
            })
            .unwrap();
        let keyring = MemKeyring(std::cell::RefCell::new(std::collections::HashMap::new()));
        keyring.store("apple-1", Provider::Apple, "Randy iCloud", "abcd-efgh-ijkl-mnop").unwrap();

        let outcomes = sync_all(&mut store, &keyring);
        server.join().unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].error, None);
        assert_eq!((outcomes[0].events, outcomes[0].reminders), (1, 1));
        assert_eq!(store.events_for_date("2026-12-03").unwrap()[0].title, "Coffee");
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap()[0].title, "Ship NeoDesk");
    }
}
