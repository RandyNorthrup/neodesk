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
/// Reserved account ID for on-device local reminders (`H269`).
pub const LOCAL_ACCOUNT_ID: &str = "local";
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

/// Cloud calendar and reminders provider (plus `Local` for on-device reminders).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Apple iCloud (`CalDAV`).
    Apple,
    /// Google Calendar & Google Tasks.
    Google,
    /// Microsoft Outlook Calendar & Microsoft To Do.
    Microsoft,
    /// Local on-device NeoDesk reminders (no cloud account required).
    Local,
}

impl Provider {
    /// All cloud providers in UI order.
    pub const ALL: [Self; 3] = [Self::Apple, Self::Google, Self::Microsoft];

    /// Stable wire/storage key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
            Self::Microsoft => "microsoft",
            Self::Local => "local",
        }
    }

    /// Parse a provider key.
    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "apple" => Some(Self::Apple),
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            "local" => Some(Self::Local),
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
            Self::Local => "Local",
        }
    }

    /// Default HTTPS API/CalDAV endpoint for this provider.
    #[must_use]
    pub const fn default_endpoint(self) -> &'static str {
        match self {
            Self::Apple => ICLOUD_CALDAV_URL,
            Self::Google => GOOGLE_API_URL,
            Self::Microsoft => MICROSOFT_GRAPH_URL,
            Self::Local => "",
        }
    }

    /// Hint shown in the secret credential field.
    #[must_use]
    pub const fn credential_hint(self) -> &'static str {
        match self {
            Self::Apple => "App-specific password",
            Self::Google | Self::Microsoft => "OAuth access or refresh token",
            Self::Local => "Stored locally on this device",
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
    /// Inclusive end calendar date (`YYYY-MM-DD`; empty or equal to `start_date` for single-day events).
    pub end_date: String,
    /// Start wall-clock time (`HH:MM`, empty when `all_day`).
    pub start_time: String,
    /// End wall-clock time (`HH:MM`, optional).
    pub end_time: String,
    /// Location text (optional).
    pub location: String,
    /// Whether this is an all-day event.
    pub all_day: bool,
}

/// A synced or local reminder / task (`VTODO` / Google Tasks / Microsoft To Do / Local) (`H269`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    /// Provider-unique task identifier.
    pub id: String,
    /// Owning [`Account::id`] (or [`LOCAL_ACCOUNT_ID`] for on-device reminders).
    pub account_id: String,
    /// Owning provider.
    pub provider: Provider,
    /// Reminder text.
    pub title: String,
    /// Optional due date (`YYYY-MM-DD`, empty when undated).
    pub due_date: String,
    /// Optional local due time (`HH:MM`, empty when all-day/undated).
    pub due_time: String,
    /// Whether completed.
    pub completed: bool,
    /// Whether dismissed from active alerts & agenda.
    pub dismissed: bool,
    /// Unix timestamp (seconds) until which notifications are snoozed (`0` = not snoozed).
    pub snoozed_until: i64,
    /// Unix timestamp (seconds) when a desktop alert was last posted (`0` = not yet notified).
    pub notified_at: i64,
    /// List display name (e.g. `"Reminders"`, `"Tasks"`).
    pub list_name: String,
    /// Cloud list identifier (e.g. `"@default"` for Google Tasks or Microsoft To Do list ID).
    pub list_id: String,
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
                 end_date TEXT NOT NULL DEFAULT '',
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
                 due_time TEXT NOT NULL DEFAULT '',
                 completed INTEGER NOT NULL,
                 dismissed INTEGER NOT NULL DEFAULT 0,
                 snoozed_until INTEGER NOT NULL DEFAULT 0,
                 notified_at INTEGER NOT NULL DEFAULT 0,
                 list_name TEXT NOT NULL,
                 list_id TEXT NOT NULL DEFAULT '',
                 pending_completion INTEGER NOT NULL DEFAULT -1,
                 PRIMARY KEY (account_id, id)
             );
             CREATE INDEX IF NOT EXISTS idx_reminders_due ON reminders(due_date);",
        )
        .map_err(|err| CalendarError(format!("could not initialize calendar database: {err}")))?;
        // Non-destructive upgrade for pre-H269 / pre-#158 SQLite databases.
        for alter in [
            "ALTER TABLE events ADD COLUMN end_date TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE reminders ADD COLUMN due_time TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE reminders ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE reminders ADD COLUMN snoozed_until INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE reminders ADD COLUMN notified_at INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE reminders ADD COLUMN list_id TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE reminders ADD COLUMN pending_completion INTEGER NOT NULL DEFAULT -1",
        ] {
            let _ = conn.execute(alter, []);
        }
        Ok(Self { conn })
    }

    /// Open the default cache database (`$XDG_CACHE_HOME/neodesk/calendar.db`).
    ///
    /// # Errors
    /// XDG paths or SQLite failed.
    pub fn open_default() -> Result<Self, CalendarError> {
        Self::open(&Self::default_path()?)
    }

    /// All linked cloud accounts, ordered by provider then label (excludes the internal local reminders row).
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn accounts(&self) -> Result<Vec<Account>, CalendarError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, provider, label, username, endpoint, enabled, last_sync, last_error
                 FROM accounts WHERE provider != 'local' ORDER BY provider, lower(label)",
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

    /// Ensure the internal `local` account row exists so on-device reminders satisfy foreign keys (`H269`).
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn ensure_local_account(&self) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO accounts (id, provider, label, username, endpoint, enabled, last_sync, last_error)
                 VALUES (?1, 'local', 'Local Reminders', 'local', '', 1, '', '')",
                params![LOCAL_ACCOUNT_ID],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Create and store a local on-device reminder (`H269`), validating `YYYY-MM-DD` date and
    /// normalizing `H:MM`/`HH:MM` clock times so due-time comparisons always stay lexicographic.
    ///
    /// # Errors
    /// Title is empty, date/time format is invalid, or SQLite write failed.
    pub fn create_local_reminder(
        &self,
        title: &str,
        due_date: &str,
        due_time: &str,
    ) -> Result<Reminder, CalendarError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(CalendarError::new("reminder title cannot be empty"));
        }
        let due_date = validate_reminder_date(due_date)?;
        let due_time = normalize_reminder_time(due_time)?;
        self.ensure_local_account()?;
        let rem = Reminder {
            id: format!("local-{}", glib::uuid_string_random()),
            account_id: LOCAL_ACCOUNT_ID.to_owned(),
            provider: Provider::Local,
            title: title.to_owned(),
            due_date,
            due_time,
            completed: false,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: "Reminders".to_owned(),
            list_id: String::new(),
        };
        self.upsert_reminder(&rem)?;
        Ok(rem)
    }

    /// Replace all cached events and reminders for `account_id` atomically and record sync status,
    /// preserving local notification/snooze/dismiss state strictly when the remote schedule is
    /// unchanged and preserving unconfirmed local completion toggles across syncs (`H269`).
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
        let mut prev_state: HashMap<String, (String, String, bool, i64, i64, i64)> = HashMap::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT id, due_date, due_time, dismissed, snoozed_until, notified_at, pending_completion
                     FROM reminders WHERE account_id = ?1",
                )
                .map_err(|err| CalendarError(err.to_string()))?;
            let rows = stmt
                .query_map(params![account_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? != 0,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                })
                .map_err(|err| CalendarError(err.to_string()))?;
            for item in rows {
                let (id, due_date, due_time, dismissed, snoozed_until, notified_at, pending_completion) =
                    item.map_err(|err| CalendarError(err.to_string()))?;
                prev_state.insert(id, (due_date, due_time, dismissed, snoozed_until, notified_at, pending_completion));
            }
        }
        tx.execute("DELETE FROM events WHERE account_id = ?1", params![account_id])
            .map_err(|err| CalendarError(err.to_string()))?;
        tx.execute("DELETE FROM reminders WHERE account_id = ?1", params![account_id])
            .map_err(|err| CalendarError(err.to_string()))?;
        for ev in events {
            let eff_end = if ev.end_date.is_empty() { ev.start_date.as_str() } else { ev.end_date.as_str() };
            tx.execute(
                "INSERT OR REPLACE INTO events
                 (account_id, id, provider, title, start_date, end_date, start_time, end_time, location, all_day)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    account_id,
                    ev.id,
                    ev.provider.key(),
                    ev.title,
                    ev.start_date,
                    eff_end,
                    ev.start_time,
                    ev.end_time,
                    ev.location,
                    i64::from(ev.all_day)
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        }
        let baseline_date = import_overdue_cutoff_date(synced_at);
        for rem in reminders {
            let (dismissed, snoozed_until, notified_at, completed, pending_completion) =
                merge_reminder_sync_state(rem, prev_state.get(&rem.id), &baseline_date);
            tx.execute(
                "INSERT OR REPLACE INTO reminders
                 (account_id, id, provider, title, due_date, due_time, completed, dismissed, snoozed_until, notified_at, list_name, list_id, pending_completion)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    account_id,
                    rem.id,
                    rem.provider.key(),
                    rem.title,
                    rem.due_date,
                    rem.due_time,
                    i64::from(completed),
                    i64::from(dismissed),
                    snoozed_until,
                    notified_at,
                    rem.list_name,
                    rem.list_id,
                    pending_completion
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
                "SELECT e.id, e.account_id, e.provider, e.title, e.start_date, e.end_date, e.start_time, e.end_time, e.location, e.all_day
                 FROM events e
                 JOIN accounts a ON a.id = e.account_id
                 WHERE a.enabled = 1
                   AND e.start_date <= ?1
                   AND (CASE WHEN e.end_date != '' THEN e.end_date ELSE e.start_date END) >= ?1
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
                    row.get::<_, String>(8)?,
                    row.get::<_, i64>(9)? != 0,
                ))
            })
            .map_err(|err| CalendarError(err.to_string()))?;
        let mut found = Vec::new();
        for item in rows {
            let (id, account_id, provider_key, title, start_date, end_date, start_time, end_time, location, all_day) =
                item.map_err(|err| CalendarError(err.to_string()))?;
            if let Some(provider) = Provider::parse(&provider_key) {
                let eff_end = if end_date.is_empty() { start_date.clone() } else { end_date };
                found.push(CalendarEvent {
                    id,
                    account_id,
                    provider,
                    title,
                    start_date,
                    end_date: eff_end,
                    start_time,
                    end_time,
                    location,
                    all_day,
                });
            }
        }
        Ok(found)
    }

    /// Synced and local reminders due on `date` (`YYYY-MM-DD`), plus undated open reminders when `include_undated` is true.
    /// Dismissed reminders are excluded.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn reminders_for_date(&self, date: &str, include_undated: bool) -> Result<Vec<Reminder>, CalendarError> {
        let sql = if include_undated {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.due_time, r.completed, r.dismissed,
                    r.snoozed_until, r.notified_at, r.list_name, r.list_id
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND r.dismissed = 0 AND (r.due_date = ?1 OR (r.due_date = '' AND r.completed = 0))
             ORDER BY r.completed ASC, (r.due_date = '') ASC, (r.due_time = '') ASC, r.due_time ASC, lower(r.title) ASC"
        } else {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.due_time, r.completed, r.dismissed,
                    r.snoozed_until, r.notified_at, r.list_name, r.list_id
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND r.dismissed = 0 AND r.due_date = ?1
             ORDER BY r.completed ASC, (r.due_time = '') ASC, r.due_time ASC, lower(r.title) ASC"
        };
        self.query_reminders(sql, params![date])
    }

    /// All reminders across enabled accounts & local storage (`include_closed` includes completed/dismissed).
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn all_reminders(&self, include_closed: bool) -> Result<Vec<Reminder>, CalendarError> {
        let sql = if include_closed {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.due_time, r.completed, r.dismissed,
                    r.snoozed_until, r.notified_at, r.list_name, r.list_id
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1
             ORDER BY r.completed ASC, r.dismissed ASC, (r.due_date = '') ASC, r.due_date ASC, r.due_time ASC, lower(r.title) ASC"
        } else {
            "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.due_time, r.completed, r.dismissed,
                    r.snoozed_until, r.notified_at, r.list_name, r.list_id
             FROM reminders r
             JOIN accounts a ON a.id = r.account_id
             WHERE a.enabled = 1 AND r.completed = 0 AND r.dismissed = 0
             ORDER BY (r.due_date = '') ASC, r.due_date ASC, r.due_time ASC, lower(r.title) ASC"
        };
        self.query_reminders(sql, [])
    }

    /// Look up a reminder by exact `id` or `<account_id>:<id>`.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn find_reminder(&self, id: &str) -> Result<Option<Reminder>, CalendarError> {
        let needle = id.trim();
        let all = self.all_reminders(true)?;
        Ok(all.into_iter().find(|r| r.id == needle || format!("{}:{}", r.account_id, r.id) == needle))
    }

    /// Active reminders that should fire a desktop notification right now (`H269`).
    ///
    /// Fires once per due reminder (`notified_at == 0`), or again once `snoozed_until <= now_epoch`.
    /// Undated reminders never spam notifications; dated reminders without a `due_time` fire at `09:00` local time.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn due_reminders(
        &self,
        today_iso: &str,
        now_hhmm: &str,
        now_epoch: i64,
    ) -> Result<Vec<Reminder>, CalendarError> {
        let sql = "SELECT r.id, r.account_id, r.provider, r.title, r.due_date, r.due_time, r.completed, r.dismissed,
                          r.snoozed_until, r.notified_at, r.list_name, r.list_id
                   FROM reminders r
                   JOIN accounts a ON a.id = r.account_id
                   WHERE a.enabled = 1 AND r.completed = 0 AND r.dismissed = 0
                     AND (
                         (r.snoozed_until > 0 AND r.snoozed_until <= ?3)
                         OR (
                             r.snoozed_until = 0 AND r.notified_at = 0 AND r.due_date != ''
                             AND (
                                 r.due_date < ?1
                                 OR (
                                     r.due_date = ?1
                                     AND (
                                         (r.due_time != '' AND r.due_time <= ?2)
                                         OR (r.due_time = '' AND ?2 >= '09:00')
                                     )
                                 )
                             )
                         )
                     )
                   ORDER BY r.due_date ASC, r.due_time ASC, lower(r.title) ASC";
        self.query_reminders(sql, params![today_iso, now_hhmm, now_epoch])
    }

    fn query_reminders<P: rusqlite::Params>(&self, sql: &str, params: P) -> Result<Vec<Reminder>, CalendarError> {
        let mut stmt = self.conn.prepare(sql).map_err(|err| CalendarError(err.to_string()))?;
        let rows = stmt
            .query_map(params, |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)? != 0,
                    row.get::<_, i64>(7)? != 0,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                ))
            })
            .map_err(|err| CalendarError(err.to_string()))?;
        let mut found = Vec::new();
        for item in rows {
            let (
                id,
                account_id,
                provider_key,
                title,
                due_date,
                due_time,
                completed,
                dismissed,
                snoozed_until,
                notified_at,
                list_name,
                list_id,
            ) = item.map_err(|err| CalendarError(err.to_string()))?;
            if let Some(provider) = Provider::parse(&provider_key) {
                found.push(Reminder {
                    id,
                    account_id,
                    provider,
                    title,
                    due_date,
                    due_time,
                    completed,
                    dismissed,
                    snoozed_until,
                    notified_at,
                    list_name,
                    list_id,
                });
            }
        }
        Ok(found)
    }

    /// Delete a single cached calendar event.
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn delete_event(&self, account_id: &str, id: &str) -> Result<(), CalendarError> {
        let bare = id.strip_prefix(&format!("{account_id}:")).unwrap_or(id);
        self.conn
            .execute("DELETE FROM events WHERE account_id = ?1 AND (id = ?2 OR id = ?3)", params![account_id, id, bare])
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Insert or update a single calendar event (used after creating an event remotely or locally).
    ///
    /// # Errors
    /// SQLite write failed.
    pub fn upsert_event(&self, ev: &CalendarEvent) -> Result<(), CalendarError> {
        if ev.provider == Provider::Local {
            self.ensure_local_account()?;
        }
        let eff_end = if ev.end_date.is_empty() { ev.start_date.as_str() } else { ev.end_date.as_str() };
        self.conn
            .execute(
                "INSERT INTO events (account_id, id, provider, title, start_date, end_date, start_time, end_time, location, all_day)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(account_id, id) DO UPDATE SET
                    title = excluded.title,
                    start_date = excluded.start_date,
                    end_date = excluded.end_date,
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
                    eff_end,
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
        if rem.provider == Provider::Local {
            self.ensure_local_account()?;
        }
        self.conn
            .execute(
                "INSERT INTO reminders
                 (account_id, id, provider, title, due_date, due_time, completed, dismissed, snoozed_until, notified_at, list_name, list_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(account_id, id) DO UPDATE SET
                    title = excluded.title,
                    due_date = excluded.due_date,
                    due_time = excluded.due_time,
                    completed = excluded.completed,
                    dismissed = excluded.dismissed,
                    snoozed_until = excluded.snoozed_until,
                    notified_at = excluded.notified_at,
                    list_name = excluded.list_name,
                    list_id = excluded.list_id",
                params![
                    rem.account_id,
                    rem.id,
                    rem.provider.key(),
                    rem.title,
                    rem.due_date,
                    rem.due_time,
                    i64::from(rem.completed),
                    i64::from(rem.dismissed),
                    rem.snoozed_until,
                    rem.notified_at,
                    rem.list_name,
                    rem.list_id,
                ],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Mark a reminder completed (or uncompleted), clearing any pending snooze. For cloud-synced
    /// accounts, records `pending_completion` until remote sync confirms it via
    /// [`Self::clear_reminder_pending_completion`].
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn set_reminder_completed(&self, account_id: &str, id: &str, completed: bool) -> Result<(), CalendarError> {
        let pending = if account_id == LOCAL_ACCOUNT_ID { -1 } else { i64::from(completed) };
        self.conn
            .execute(
                "UPDATE reminders
                 SET completed = ?3,
                     snoozed_until = 0,
                     notified_at = CASE WHEN ?3 = 1 THEN notified_at ELSE 0 END,
                     pending_completion = ?4
                 WHERE account_id = ?1 AND id = ?2",
                params![account_id, id, i64::from(completed), pending],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Clear a reminder's `pending_completion` override once the remote cloud provider confirms it.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn clear_reminder_pending_completion(&self, account_id: &str, id: &str) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "UPDATE reminders SET pending_completion = -1 WHERE account_id = ?1 AND id = ?2",
                params![account_id, id],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Dismiss a reminder so it stops notifying and clears from the active agenda.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn dismiss_reminder(&self, account_id: &str, id: &str) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "UPDATE reminders SET dismissed = 1, snoozed_until = 0 WHERE account_id = ?1 AND id = ?2",
                params![account_id, id],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Snooze a reminder until `until_epoch` (Unix seconds) so it re-notifies when the snooze expires.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn snooze_reminder(&self, account_id: &str, id: &str, until_epoch: i64) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "UPDATE reminders SET dismissed = 0, snoozed_until = ?3, notified_at = 0 WHERE account_id = ?1 AND id = ?2",
                params![account_id, id, until_epoch],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Record that a desktop notification was posted for this reminder at `now_epoch`.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn mark_reminder_notified(&self, account_id: &str, id: &str, now_epoch: i64) -> Result<(), CalendarError> {
        self.conn
            .execute(
                "UPDATE reminders SET notified_at = ?3, snoozed_until = 0 WHERE account_id = ?1 AND id = ?2",
                params![account_id, id, now_epoch],
            )
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Permanently delete a reminder row from local SQLite storage.
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn delete_reminder(&self, account_id: &str, id: &str) -> Result<(), CalendarError> {
        self.conn
            .execute("DELETE FROM reminders WHERE account_id = ?1 AND id = ?2", params![account_id, id])
            .map_err(|err| CalendarError(err.to_string()))?;
        Ok(())
    }

    /// Return the first enabled linked account for `provider` (e.g. Microsoft for Store/OneDrive/Calendar).
    #[must_use]
    pub fn linked_account_for_provider(&self, provider: Provider) -> Option<Account> {
        self.accounts().ok()?.into_iter().find(|a| a.enabled && a.provider == provider)
    }

    /// Dates (`YYYY-MM-DD`) in `year-month` that have at least one event or open non-dismissed reminder.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn marked_dates_in_month(&self, year: i32, month: i32) -> Result<HashSet<String>, CalendarError> {
        let prefix = format!("{year:04}-{month:02}-%");
        let month_start = format!("{year:04}-{month:02}-01");
        let month_end = format!("{year:04}-{month:02}-31");
        let mut dates = HashSet::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT e.start_date, CASE WHEN e.end_date != '' THEN e.end_date ELSE e.start_date END
                     FROM events e JOIN accounts a ON a.id = e.account_id
                     WHERE a.enabled = 1
                       AND e.start_date <= ?2
                       AND (CASE WHEN e.end_date != '' THEN e.end_date ELSE e.start_date END) >= ?1",
                )
                .map_err(|err| CalendarError(err.to_string()))?;
            let rows = stmt
                .query_map(params![month_start, month_end], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|err| CalendarError(err.to_string()))?;
            for item in rows {
                let (s, e) = item.map_err(|err| CalendarError(err.to_string()))?;
                expand_dates_in_month(&s, &e, year, month, &mut dates);
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT DISTINCT r.due_date FROM reminders r JOIN accounts a ON a.id = r.account_id
                     WHERE a.enabled = 1 AND r.completed = 0 AND r.dismissed = 0 AND r.due_date LIKE ?1",
                )
                .map_err(|err| CalendarError(err.to_string()))?;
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

fn expand_dates_in_month(start: &str, end: &str, year: i32, month: i32, out: &mut HashSet<String>) {
    let parse_ymd = |s: &str| -> Option<glib::DateTime> {
        let mut p = s.split('-');
        let y = p.next()?.parse::<i32>().ok()?;
        let m = p.next()?.parse::<i32>().ok()?;
        let d = p.next()?.parse::<i32>().ok()?;
        glib::DateTime::from_utc(y, m, d, 12, 0, 0.0).ok()
    };
    let (Some(mut cur), Some(last)) = (parse_ymd(start), parse_ymd(end)) else {
        out.insert(start.to_owned());
        return;
    };
    if let Ok(first_of_month) = glib::DateTime::from_utc(year, month, 1, 12, 0, 0.0)
        && cur.difference(&first_of_month).as_seconds() < 0
    {
        cur = first_of_month;
    }
    for _ in 0..32 {
        if cur.difference(&last).as_seconds() > 0 || cur.year() != year || cur.month() != month {
            break;
        }
        if let Ok(iso) = cur.format("%Y-%m-%d") {
            out.insert(iso.to_string());
        }
        let Ok(next) = cur.add_days(1) else { break };
        cur = next;
    }
}

fn merge_reminder_sync_state(
    rem: &Reminder,
    prev: Option<&(String, String, bool, i64, i64, i64)>,
    baseline_date: &str,
) -> (bool, i64, i64, bool, i64) {
    if let Some((prev_date, prev_time, prev_dismissed, prev_snooze, prev_notified, prev_pending)) = prev {
        let same_schedule = *prev_date == rem.due_date && *prev_time == rem.due_time;
        let (eff_dismissed, eff_snooze, eff_notified) = if same_schedule {
            (
                rem.dismissed || *prev_dismissed,
                if rem.snoozed_until > 0 { rem.snoozed_until } else { *prev_snooze },
                if rem.notified_at > 0 { rem.notified_at } else { *prev_notified },
            )
        } else {
            (rem.dismissed, rem.snoozed_until, rem.notified_at)
        };
        let (eff_completed, eff_pending) = if *prev_pending >= 0 {
            let want_done = *prev_pending != 0;
            if rem.completed == want_done { (rem.completed, -1) } else { (want_done, *prev_pending) }
        } else {
            (rem.completed, -1)
        };
        (eff_dismissed, eff_snooze, eff_notified, eff_completed, eff_pending)
    } else {
        // Newly imported historical reminder already overdue before today: mark notified so first
        // sign-in / sync never floods the desktop notification drawer with old tasks.
        let already_past_day = !rem.completed
            && !rem.due_date.is_empty()
            && !baseline_date.is_empty()
            && rem.due_date.as_str() < baseline_date;
        let eff_notified = if rem.notified_at > 0 { rem.notified_at } else { i64::from(already_past_day) };
        (rem.dismissed, rem.snoozed_until, eff_notified, rem.completed, -1)
    }
}

fn validate_reminder_date(raw: &str) -> Result<String, CalendarError> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let bytes = s.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && let (Ok(y), Ok(m), Ok(d)) = (s[0..4].parse::<u32>(), s[5..7].parse::<u32>(), s[8..10].parse::<u32>())
        && (1970..=9999).contains(&y)
        && (1..=12).contains(&m)
        && (1..=31).contains(&d)
    {
        return Ok(s.to_owned());
    }
    Err(CalendarError::new("invalid reminder date (expected YYYY-MM-DD)"))
}

fn normalize_reminder_time(raw: &str) -> Result<String, CalendarError> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let Some((h_str, m_str)) = s.split_once(':') else {
        return Err(CalendarError::new("invalid reminder time (expected HH:MM)"));
    };
    if (1..=2).contains(&h_str.len())
        && m_str.len() == 2
        && let (Ok(h), Ok(m)) = (h_str.parse::<u32>(), m_str.parse::<u32>())
        && h <= 23
        && m <= 59
    {
        return Ok(format!("{h:02}:{m:02}"));
    }
    Err(CalendarError::new("invalid reminder time (expected HH:MM in 24-hour time)"))
}

fn import_overdue_cutoff_date(synced_at: &str) -> String {
    let sync_day = synced_at.get(..10).filter(|d| validate_reminder_date(d).is_ok()).map(str::to_owned);
    let local_day = glib::DateTime::now_local()
        .ok()
        .and_then(|dt| dt.format("%Y-%m-%d").ok())
        .map(|s| s.to_string())
        .filter(|d| validate_reminder_date(d).is_ok());
    match (sync_day, local_day) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => String::new(),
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
            end_date: "2026-12-03".into(),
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
            due_time: "14:30".into(),
            completed: false,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: "Reminders".into(),
            list_id: String::new(),
        };
        let rem_undated = Reminder {
            id: "rem-2".into(),
            account_id: "acc-1".into(),
            provider: Provider::Apple,
            title: "Renew passport".into(),
            due_date: String::new(),
            due_time: String::new(),
            completed: false,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: "Reminders".into(),
            list_id: String::new(),
        };
        store.replace_items("acc-1", &[ev], &[rem_dated, rem_undated], "2026-12-02T22:00:00Z").unwrap();

        assert_eq!(store.events_for_date("2026-12-03").unwrap().len(), 1);
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap().len(), 2);
        assert_eq!(store.reminders_for_date("2026-12-03", false).unwrap().len(), 1);
        assert!(store.marked_dates_in_month(2026, 12).unwrap().contains("2026-12-03"));
        assert_eq!(store.due_reminders("2026-12-03", "14:29", 1000).unwrap().len(), 0);
        assert_eq!(store.due_reminders("2026-12-03", "14:30", 1000).unwrap().len(), 1);

        store.mark_reminder_notified("acc-1", "rem-1", 1000).unwrap();
        assert_eq!(store.due_reminders("2026-12-03", "14:35", 1300).unwrap().len(), 0);
        store.snooze_reminder("acc-1", "rem-1", 1900).unwrap();
        assert_eq!(store.due_reminders("2026-12-03", "14:40", 1500).unwrap().len(), 0);
        assert_eq!(store.due_reminders("2026-12-03", "14:45", 1900).unwrap().len(), 1);
        store.dismiss_reminder("acc-1", "rem-1").unwrap();
        assert_eq!(store.due_reminders("2026-12-03", "14:46", 2000).unwrap().len(), 0);
        assert_eq!(store.reminders_for_date("2026-12-03", false).unwrap().len(), 0);

        let local = store.create_local_reminder("Take meds", "2026-12-03", "18:00").unwrap();
        assert_eq!(store.accounts().unwrap().len(), 1, "local account stays hidden from cloud accounts()");
        assert_eq!(store.reminders_for_date("2026-12-03", false).unwrap().len(), 1);
        store.set_reminder_completed(&local.account_id, &local.id, true).unwrap();
        assert!(store.find_reminder(&local.id).unwrap().unwrap().completed);
        store.delete_reminder(&local.account_id, &local.id).unwrap();

        store.remove_account("acc-1").unwrap();
        assert_eq!(store.accounts().unwrap().len(), 0);
        assert_eq!(store.events_for_date("2026-12-03").unwrap().len(), 0);
        assert_eq!(store.reminders_for_date("2026-12-03", true).unwrap().len(), 0);
        let raw_events: i64 = store.conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
        let raw_reminders: i64 = store.conn.query_row("SELECT COUNT(*) FROM reminders", [], |r| r.get(0)).unwrap();
        assert_eq!((raw_events, raw_reminders), (0, 0), "removing an account must cascade-delete cached rows");
    }

    #[test]
    fn reminder_validation_reschedule_overdue_import_and_pending_completion() {
        let td = tempfile::tempdir().unwrap();
        let mut store = CalendarStore::open(&td.path().join("cal.db")).unwrap();

        // 1. Validation & zero-padded HH:MM normalization
        assert!(store.create_local_reminder("Bad date", "2026-13-40", "").is_err());
        assert!(store.create_local_reminder("Bad time", "2026-12-27", "25:99").is_err());
        let norm = store.create_local_reminder("Morning meds", "2026-12-27", "9:30").unwrap();
        assert_eq!(norm.due_time, "09:30");
        assert_eq!(store.due_reminders("2026-12-27", "09:29", 1000).unwrap().len(), 0);
        assert_eq!(store.due_reminders("2026-12-27", "09:30", 1000).unwrap().len(), 1);
        store.delete_reminder(&norm.account_id, &norm.id).unwrap();

        // 2. First sync marks ancient overdue reminders notified, keeps current-day live
        let acc = Account {
            id: "acc-apple".into(),
            provider: Provider::Apple,
            label: "iCloud".into(),
            username: "user@icloud.com".into(),
            endpoint: "https://caldav.icloud.com".into(),
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        store.upsert_account(&acc).unwrap();
        let old_rem = Reminder {
            id: "old-1".into(),
            account_id: "acc-apple".into(),
            provider: Provider::Apple,
            title: "Ancient task".into(),
            due_date: "2025-01-01".into(),
            due_time: "09:00".into(),
            completed: false,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: "Reminders".into(),
            list_id: String::new(),
        };
        let live_rem = Reminder {
            id: "live-1".into(),
            due_date: "2026-12-27".into(),
            due_time: "10:00".into(),
            title: "Dentist".into(),
            ..old_rem.clone()
        };
        store.replace_items("acc-apple", &[], &[old_rem, live_rem.clone()], "2026-12-27T08:00:00Z").unwrap();
        let due_now = store.due_reminders("2026-12-27", "10:00", 2000).unwrap();
        assert_eq!(due_now.len(), 1, "ancient imported overdue reminder must not flood notifications");
        assert_eq!(due_now[0].id, "live-1");

        // 3. Rescheduling remotely resets notified_at/dismissed and clears due_time if removed remotely
        store.mark_reminder_notified("acc-apple", "live-1", 2000).unwrap();
        store.dismiss_reminder("acc-apple", "live-1").unwrap();
        let rescheduled = Reminder { due_time: String::new(), due_date: "2026-12-28".into(), ..live_rem };
        store.replace_items("acc-apple", &[], std::slice::from_ref(&rescheduled), "2026-12-27T08:15:00Z").unwrap();
        let fetched = store.find_reminder("live-1").unwrap().unwrap();
        assert_eq!(fetched.due_time, "", "cleared remote due_time must not be restored from previous cache");
        assert!(!fetched.dismissed, "rescheduled reminder must reset dismissed state");
        assert_eq!(fetched.notified_at, 0, "rescheduled reminder must notify again");

        // 4. Local completion on Apple (or offline cloud) survives subsequent syncs until confirmed
        store.set_reminder_completed("acc-apple", "live-1", true).unwrap();
        store.replace_items("acc-apple", &[], &[rescheduled], "2026-12-27T08:30:00Z").unwrap();
        assert!(store.find_reminder("live-1").unwrap().unwrap().completed);
    }
}
