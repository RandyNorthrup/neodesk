// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Calendar and reminders cloud sync shared by Settings (`neodesk-shell`) and the Clock flyout (`neodesk-bar`).
//!
//! Supported providers:
//! - **Apple iCloud** (`CalDAV` `VEVENT` + `VTODO` using an Apple ID and app-specific password)
//! - **Google** (Google Calendar v3 + Google Tasks v1 using an OAuth 2.0 access/refresh token)
//! - **Microsoft** (Microsoft Graph `/me/calendarView` + `/me/todo` using an OAuth 2.0 access/refresh token)
//!
//! Credentials and OAuth tokens live exclusively in the system login keyring (`libsecret`, schema
//! [`KEYRING_SCHEMA`]) and are never written to SQLite, `config.toml`, or logs. Non-secret account metadata and
//! synced events/reminders are cached in `$XDG_CACHE_HOME/neodesk/calendar.db` (mode `0600`).

pub mod oauth;
pub mod parsers;
pub mod sync;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use libsecret::SchemaAttributeType;
use rusqlite::{Connection, params};

/// Secret Service schema for calendar account credentials (app passwords & OAuth tokens).
pub const KEYRING_SCHEMA: &str = "org.neodesk.CalendarAccount";
/// File name of the local SQLite calendar cache inside `$XDG_CACHE_HOME/neodesk/`.
pub const CACHE_DB_NAME: &str = "calendar.db";
/// Default Apple iCloud `CalDAV` base URL.
pub const ICLOUD_CALDAV_URL: &str = "https://caldav.icloud.com";
/// Default Google Calendar API base URL.
pub const GOOGLE_API_URL: &str = "https://www.googleapis.com";
/// Default Microsoft Graph API base URL.
pub const MICROSOFT_GRAPH_URL: &str = "https://graph.microsoft.com/v1.0";

/// An error reading, storing, or syncing calendar data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarError(pub String);

impl CalendarError {
    /// Create a new error message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CalendarError {}

/// Cloud calendar and reminders provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Apple iCloud (`CalDAV`).
    Apple,
    /// Google Calendar & Google Tasks.
    Google,
    /// Microsoft Outlook Calendar & Microsoft To Do.
    Microsoft,
}

impl Provider {
    /// All supported providers in UI order.
    pub const ALL: [Self; 3] = [Self::Apple, Self::Google, Self::Microsoft];

    /// Stable wire/storage key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
            Self::Microsoft => "microsoft",
        }
    }

    /// Parse a provider key.
    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "apple" => Some(Self::Apple),
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    /// Human-readable provider label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Apple => "Apple iCloud",
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
        }
    }

    /// Default HTTPS API/CalDAV endpoint for this provider.
    #[must_use]
    pub const fn default_endpoint(self) -> &'static str {
        match self {
            Self::Apple => ICLOUD_CALDAV_URL,
            Self::Google => GOOGLE_API_URL,
            Self::Microsoft => MICROSOFT_GRAPH_URL,
        }
    }

    /// Hint shown in the secret credential field.
    #[must_use]
    pub const fn credential_hint(self) -> &'static str {
        match self {
            Self::Apple => "App-specific password",
            Self::Google | Self::Microsoft => "OAuth access or refresh token",
        }
    }
}

/// Non-secret metadata for a linked calendar/reminders account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Stable identifier (UUID).
    pub id: String,
    /// Cloud provider.
    pub provider: Provider,
    /// Display name / email shown in Settings and the Clock flyout.
    pub label: String,
    /// Account username (Apple ID email for `CalDAV` Basic Auth; email/label for OAuth).
    pub username: String,
    /// Base HTTPS endpoint (defaults to [`Provider::default_endpoint`]).
    pub endpoint: String,
    /// Whether this account is included in syncs.
    pub enabled: bool,
    /// Last successful sync timestamp (ISO-8601 UTC), empty if never synced.
    pub last_sync: String,
    /// Last sync error message, empty when healthy.
    pub last_error: String,
}

/// A synced calendar event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    /// Provider-unique event identifier.
    pub id: String,
    /// Owning [`Account::id`].
    pub account_id: String,
    /// Owning provider.
    pub provider: Provider,
    /// Event title (`SUMMARY` / `summary` / `subject`).
    pub title: String,
    /// Start calendar date (`YYYY-MM-DD`).
    pub start_date: String,
    /// Start wall-clock time (`HH:MM`, empty when `all_day`).
    pub start_time: String,
    /// End wall-clock time (`HH:MM`, optional).
    pub end_time: String,
    /// Location text (optional).
    pub location: String,
    /// Whether this is an all-day event.
    pub all_day: bool,
}

/// A synced reminder / task (`VTODO` / Google Tasks / Microsoft To Do).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    /// Provider-unique task identifier.
    pub id: String,
    /// Owning [`Account::id`].
    pub account_id: String,
    /// Owning provider.
    pub provider: Provider,
    /// Reminder text.
    pub title: String,
    /// Optional due date (`YYYY-MM-DD`, empty when undated).
    pub due_date: String,
    /// Whether completed.
    pub completed: bool,
    /// List name (e.g. "Reminders", "Tasks").
    pub list_name: String,
}

/// Summary of syncing one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    /// Account id.
    pub account_id: String,
    /// Account label.
    pub label: String,
    /// Number of events stored.
    pub events: usize,
    /// Number of reminders stored.
    pub reminders: usize,
    /// Error message when sync failed (`None` on success).
    pub error: Option<String>,
}

/// Keyring storage for calendar credentials (mockable in tests; real implementation uses `libsecret`).
pub trait Keyring {
    /// Store `secret` for `account_id` + `provider` in the login keyring.
    ///
    /// # Errors
    /// The keyring is locked or unavailable.
    fn store(&self, account_id: &str, provider: Provider, label: &str, secret: &str) -> Result<(), CalendarError>;

    /// Look up the stored credential for `account_id` + `provider`.
    ///
    /// # Errors
    /// The keyring could not be queried.
    fn lookup(&self, account_id: &str, provider: Provider) -> Result<Option<String>, CalendarError>;

    /// Remove the stored credential for `account_id` + `provider`.
    ///
    /// # Errors
    /// The keyring could not be updated.
    fn clear(&self, account_id: &str, provider: Provider) -> Result<(), CalendarError>;
}

/// Production keyring backed by the system Secret Service (`libsecret`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SecretServiceKeyring;

impl SecretServiceKeyring {
    fn schema() -> libsecret::Schema {
        let attrs =
            HashMap::from([("account_id", SchemaAttributeType::String), ("provider", SchemaAttributeType::String)]);
        libsecret::Schema::new(KEYRING_SCHEMA, libsecret::SchemaFlags::NONE, attrs)
    }
}

impl Keyring for SecretServiceKeyring {
    fn store(&self, account_id: &str, provider: Provider, label: &str, secret: &str) -> Result<(), CalendarError> {
        let schema = Self::schema();
        let attrs = HashMap::from([("account_id", account_id), ("provider", provider.key())]);
        let item_label = format!("NeoDesk Calendar ({} · {label})", provider.label());
        libsecret::password_store_sync(
            Some(&schema),
            attrs,
            Some(libsecret::COLLECTION_DEFAULT),
            &item_label,
            secret,
            gio::Cancellable::NONE,
        )
        .map_err(|err| CalendarError(format!("could not save credential in login keyring: {err}")))
    }

    fn lookup(&self, account_id: &str, provider: Provider) -> Result<Option<String>, CalendarError> {
        let schema = Self::schema();
        let attrs = HashMap::from([("account_id", account_id), ("provider", provider.key())]);
        let found = libsecret::password_lookup_sync(Some(&schema), attrs, gio::Cancellable::NONE)
            .map_err(|err| CalendarError(format!("could not read credential from login keyring: {err}")))?;
        Ok(found.map(|s| s.to_string()))
    }

    fn clear(&self, account_id: &str, provider: Provider) -> Result<(), CalendarError> {
        let schema = Self::schema();
        let attrs = HashMap::from([("account_id", account_id), ("provider", provider.key())]);
        libsecret::password_clear_sync(Some(&schema), attrs, gio::Cancellable::NONE)
            .map_err(|err| CalendarError(format!("could not remove credential from login keyring: {err}")))?;
        Ok(())
    }
}

/// Local SQLite cache of linked accounts (non-secret metadata), synced events, and reminders.
pub struct CalendarStore {
    conn: Connection,
}

impl CalendarStore {
    /// Default cache database path (`$XDG_CACHE_HOME/neodesk/calendar.db`).
    ///
    /// # Errors
    /// XDG directories cannot be resolved.
    pub fn default_path() -> Result<PathBuf, CalendarError> {
        let dirs = neodesk_core::paths::resolve().map_err(|err| CalendarError(err.to_string()))?;
        Ok(dirs.cache_dir().join(CACHE_DB_NAME))
    }

    /// Open (and initialize if needed) the calendar cache at `path` with mode `0600`.
    ///
    /// # Errors
    /// The folder or database cannot be opened or initialized.
    pub fn open(path: &Path) -> Result<Self, CalendarError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| CalendarError(format!("{}: {err}", parent.display())))?;
        }
        let conn = Connection::open(path).map_err(|err| CalendarError(format!("{}: {err}", path.display())))?;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS accounts (
                 id TEXT PRIMARY KEY,
                 provider TEXT NOT NULL,
                 label TEXT NOT NULL,
                 username TEXT NOT NULL,
                 endpoint TEXT NOT NULL,
                 enabled INTEGER NOT NULL DEFAULT 1,
                 last_sync TEXT NOT NULL DEFAULT '',
                 last_error TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS events (
                 account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                 id TEXT NOT NULL,
                 provider TEXT NOT NULL,
                 title TEXT NOT NULL,
                 start_date TEXT NOT NULL,
                 start_time TEXT NOT NULL,
                 end_time TEXT NOT NULL,
                 location TEXT NOT NULL,
                 all_day INTEGER NOT NULL,
                 PRIMARY KEY (account_id, id)
             );
             CREATE INDEX IF NOT EXISTS idx_events_date ON events(start_date);
             CREATE TABLE IF NOT EXISTS reminders (
                 account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                 id TEXT NOT NULL,
                 provider TEXT NOT NULL,
                 title TEXT NOT NULL,
                 due_date TEXT NOT NULL,
                 completed INTEGER NOT NULL,
                 list_name TEXT NOT NULL,
                 PRIMARY KEY (account_id, id)
             );
             CREATE INDEX IF NOT EXISTS idx_reminders_due ON reminders(due_date);",
        )
        .map_err(|err| CalendarError(format!("could not initialize calendar database: {err}")))?;
        Ok(Self { conn })
    }

    /// Open the default cache database (`$XDG_CACHE_HOME/neodesk/calendar.db`).
    ///
    /// # Errors
    /// XDG paths or SQLite failed.
    pub fn open_default() -> Result<Self, CalendarError> {
        Self::open(&Self::default_path()?)
    }

    /// All linked accounts, ordered by provider then label.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn accounts(&self) -> Result<Vec<Account>, CalendarError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, provider, label, username, endpoint, enabled, last_sync, last_error
                 FROM accounts ORDER BY provider, lower(label)",
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let provider_key: String = row.get(1)?;
                Ok((
                    row.get::<_, String>(0)?,
                    provider_key,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)? != 0,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .map_err(|err| CalendarError(err.to_string()))?;
        let mut found = Vec::new();
        for item in rows {
            let (id, provider_key, label, username, endpoint, enabled, last_sync, last_error) =
                item.map_err(|err| CalendarError(err.to_string()))?;
            if let Some(provider) = Provider::parse(&provider_key) {
                found.push(Account { id, provider, label, username, endpoint, enabled, last_sync, last_error });
            }
        }
        Ok(found)
    }

    /// Insert or update an account's non-secret metadata.
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn upsert_account(&self, account: &Account) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "INSERT INTO accounts (id, provider, label, username, endpoint, enabled, last_sync, last_error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                     provider = excluded.provider,
                     label = excluded.label,
                     username = excluded.username,
                     endpoint = excluded.endpoint,
                     enabled = excluded.enabled,
                     last_sync = excluded.last_sync,
                     last_error = excluded.last_error",
                params![
                    account.id,
                    account.provider.key(),
                    account.label,
                    account.username,
                    account.endpoint,
                    i64::from(account.enabled),
                    account.last_sync,
                    account.last_error
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Delete an account and all its cached events and reminders.
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn remove_account(&self, account_id: &str) -> Result<(), CalendarError> {
        self.conn
            .execute("DELETE FROM accounts WHERE id = ?1", params![account_id])
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Replace all cached events and reminders for `account_id` atomically and record sync status.
    ///
    /// # Errors
    /// SQLite transaction failed.
    pub fn replace_items(
        &mut self,
        account_id: &str,
        events: &[CalendarEvent],
        reminders: &[Reminder],
        synced_at: &str,
    ) -> Result<(), CalendarError> {
        let tx = self.conn.transaction().map_err(|err| CalendarError(err.to_string()))?;
        tx.execute("DELETE FROM events WHERE account_id = ?1", params![account_id])
            .map_err(|err| CalendarError(err.to_string()))?;
        tx.execute("DELETE FROM reminders WHERE account_id = ?1", params![account_id])
            .map_err(|err| CalendarError(err.to_string()))?;
        for ev in events {
            tx.execute(
                "INSERT OR REPLACE INTO events
                 (account_id, id, provider, title, start_date, start_time, end_time, location, all_day)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    account_id,
                    ev.id,
                    ev.provider.key(),
                    ev.title,
                    ev.start_date,
                    ev.start_time,
                    ev.end_time,
                    ev.location,
                    i64::from(ev.all_day)
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        }
        for rem in reminders {
            tx.execute(
                "INSERT OR REPLACE INTO reminders
                 (account_id, id, provider, title, due_date, completed, list_name)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    account_id,
                    rem.id,
                    rem.provider.key(),
                    rem.title,
                    rem.due_date,
                    i64::from(rem.completed),
                    rem.list_name
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        }
        tx.execute("UPDATE accounts SET last_sync = ?2, last_error = '' WHERE id = ?1", params![account_id, synced_at])
            .map_err(|err| CalendarError(err.to_string()))?;
        tx.commit().map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Record a sync failure on `account_id` while keeping its previously cached events intact.
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn record_error(&self, account_id: &str, error: &str) -> Result<(), CalendarError> {
        self.conn
            .execute("UPDATE accounts SET last_error = ?2 WHERE id = ?1", params![account_id, error])
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Synced events on `date` (`YYYY-MM-DD`), all-day first then chronological.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn events_for_date(&self, date: &str) -> Result<Vec<CalendarEvent>, CalendarError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT e.id, e.account_id, e.provider, e.title, e.start_date, e.start_time, e.end_time, e.location, e.all_day
                 FROM events e
                 JOIN accounts a ON a.id = e.account_id
                 WHERE a.enabled = 1 AND e.start_date = ?1
                 ORDER BY e.all_day DESC, e.start_time ASC, lower(e.title) ASC",
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        let rows = stmt
            .query_map(params![date], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)? != 0,
                ))
            })
            .map_err(|err| CalendarError(err.to_string()))?;
        let mut found = Vec::new();
        for item in rows {
            let (id, account_id, provider_key, title, start_date, start_time, end_time, location, all_day) =
                item.map_err(|err| CalendarError(err.to_string()))?;
            if let Some(provider) = Provider::parse(&provider_key) {
                found.push(CalendarEvent {
                    id,
                    account_id,
                    provider,
                    title,
                    start_date,
                    start_time,
                    end_time,
                    location,
                    all_day,
                });
            }
        }
        Ok(found)
    }

    /// Synced reminders due on `date` (`YYYY-MM-DD`), plus undated open reminders when `include_undated` is true.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn reminders_for_date(&self, date: &str, include_undated: bool) -> Result<Vec<Reminder>, CalendarError> {
        let sql = if include_undated {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.completed, r.list_name
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND (r.due_date = ?1 OR (r.due_date = '' AND r.completed = 0))
             ORDER BY r.completed ASC, (r.due_date = '') ASC, lower(r.title) ASC"
        } else {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.completed, r.list_name
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND r.due_date = ?1
             ORDER BY r.completed ASC, lower(r.title) ASC"
        };
        let mut stmt = self.conn.prepare(sql).map_err(|err| CalendarError(err.to_string()))?;
        let rows = stmt
            .query_map(params![date], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)? != 0,
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(|err| CalendarError(err.to_string()))?;
        let mut found = Vec::new();
        for item in rows {
            let (id, account_id, provider_key, title, due_date, completed, list_name) =
                item.map_err(|err| CalendarError(err.to_string()))?;
            if let Some(provider) = Provider::parse(&provider_key) {
                found.push(Reminder { id, account_id, provider, title, due_date, completed, list_name });
            }
        }
        Ok(found)
    }

    /// Insert or update a single calendar event (used after creating an event remotely or locally).
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn upsert_event(&self, ev: &CalendarEvent) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "INSERT INTO events (account_id, id, provider, title, start_date, start_time, end_time, location, all_day)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(account_id, id) DO UPDATE SET
                    title = excluded.title,
                    start_date = excluded.start_date,
                    start_time = excluded.start_time,
                    end_time = excluded.end_time,
                    location = excluded.location,
                    all_day = excluded.all_day",
                params![
                    ev.account_id,
                    ev.id,
                    ev.provider.key(),
                    ev.title,
                    ev.start_date,
                    ev.start_time,
                    ev.end_time,
                    ev.location,
                    i64::from(ev.all_day),
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Insert or update a single reminder/task.
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn upsert_reminder(&self, rem: &Reminder) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "INSERT INTO reminders (account_id, id, provider, title, due_date, completed, list_name)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(account_id, id) DO UPDATE SET
                    title = excluded.title,
                    due_date = excluded.due_date,
                    completed = excluded.completed,
                    list_name = excluded.list_name",
                params![
                    rem.account_id,
                    rem.id,
                    rem.provider.key(),
                    rem.title,
                    rem.due_date,
                    i64::from(rem.completed),
                    rem.list_name,
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Return the first enabled linked account for `provider` (e.g. Microsoft for Store/OneDrive/Calendar).
    #[must_use]
    pub fn linked_account_for_provider(&self, provider: Provider) -> Option<Account> {
        self.accounts().ok()?.into_iter().find(|a| a.enabled && a.provider == provider)
    }

    /// Dates (`YYYY-MM-DD`) in `year-month` that have at least one event or open reminder.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn marked_dates_in_month(&self, year: i32, month: i32) -> Result<HashSet<String>, CalendarError> {
        let prefix = format!("{year:04}-{month:02}-%");
        let mut dates = HashSet::new();
        for sql in [
            "SELECT DISTINCT e.start_date FROM events e JOIN accounts a ON a.id = e.account_id
             WHERE a.enabled = 1 AND e.start_date LIKE ?1",
            "SELECT DISTINCT r.due_date FROM reminders r JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND r.completed = 0 AND r.due_date LIKE ?1",
        ] {
            let mut stmt = self.conn.prepare(sql).map_err(|err| CalendarError(err.to_string()))?;
            let rows = stmt
                .query_map(params![prefix], |row| row.get::<_, String>(0))
                .map_err(|err| CalendarError(err.to_string()))?;
            for item in rows {
                dates.insert(item.map_err(|err| CalendarError(err.to_string()))?);
            }
        }
        Ok(dates)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_store_round_trips_accounts_events_reminders_and_cascades() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("calendar.db");
        let mut store = CalendarStore::open(&db).unwrap();
        assert_eq!(fs::metadata(&db).unwrap().permissions().mode() & 0o777, 0o600);

        let acc = Account {
            id: "acc-1".into(),
            provider: Provider::Apple,
            label: "alex@icloud.com".into(),
            username: "alex@icloud.com".into(),
            endpoint: ICLOUD_CALDAV_URL.into(),
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        store.upsert_account(&acc).unwrap();
        assert_eq!(store.accounts().unwrap().len(), 1);

        let ev = CalendarEvent {
            id: "ev-1".into(),
            account_id: "acc-1".into(),
            provider: Provider::Apple,
            title: "Dentist".into(),
            start_date: "2026-12-03".into(),
            start_time: "14:00".into(),
            end_time: "15:00".into(),
            location: "Downtown".into(),
            all_day: false,
        };
        let rem_dated = Reminder {
            id: "rem-1".into(),
            account_id: "acc-1".into(),
            provider: Provider::Apple,
            title: "Buy milk".into(),
            due_date: "2026-12-03".into(),
            completed: false,
            list_name: "Reminders".into(),
        };
        let rem_undated = Reminder {
            id: "rem-2".into(),
            account_id: "acc-1".into(),
            provider: Provider::Apple,
            title: "Renew passport".into(),
            due_date: String::new(),
            completed: false,
            list_name: "Reminders".into(),
        };
        store.replace_items("acc-1", &[ev], &[rem_dated, rem_undated], "2026-12-02T22:00:00Z").unwrap();

        assert_eq!(store.events_for_date("2026-12-03").unwrap().len(), 1);
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap().len(), 2);
        assert_eq!(store.reminders_for_date("2026-12-03", false).unwrap().len(), 1);
        assert!(store.marked_dates_in_month(2026, 12).unwrap().contains("2026-12-03"));

        store.remove_account("acc-1").unwrap();
        assert_eq!(store.accounts().unwrap().len(), 0);
        assert_eq!(store.events_for_date("2026-12-03").unwrap().len(), 0);
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap().len(), 0);
        let raw_events: i64 = store.conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
        let raw_reminders: i64 = store.conn.query_row("SELECT COUNT(*) FROM reminders", [], |r| r.get(0)).unwrap();
        assert_eq!((raw_events, raw_reminders), (0, 0), "removing an account must cascade-delete cached rows");
    }
}
