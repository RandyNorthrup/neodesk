// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Per-account OS restrictions & parental controls for Guest and Standard user accounts (`H283`).
//!
//! Policy files live under [`SYSTEM_RESTRICTIONS_DIR`] (`/etc/neodesk/restrictions/<username>.toml`,
//! mode `0644 root:root`, writable strictly by root via `neodesk-helper`). Daily screen-time usage
//! counters live under [`SYSTEM_USAGE_DIR`] (`/var/lib/neodesk/usage/<username>.toml`, mode `0644`).
//!
//! Designed with zero GTK dependencies so `neodesk-helper`, `neodesk-shell`, `neodesk-greeter`,
//! `neodesk-compat`, and `neodesk-explorer` share one exact policy parser and evaluator.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Directory storing per-user restriction TOML policies (`<username>.toml`).
pub const SYSTEM_RESTRICTIONS_DIR: &str = "/etc/neodesk/restrictions";
/// Directory storing per-user daily screen-time usage counters (`<username>.toml`).
pub const SYSTEM_USAGE_DIR: &str = "/var/lib/neodesk/usage";
/// Local TCP port where `neodesk-helper restrictions-proxy` serves the per-UID domain filter.
pub const RESTRICTIONS_PROXY_PORT: u16 = 3129;

/// How application execution filtering is applied to a restricted user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRestrictionMode {
    /// All installed applications are allowed.
    #[default]
    All,
    /// Only desktop IDs / executable stems listed in `allowed_apps` may run (core desktop excluded).
    Allowlist,
    /// All applications may run except those listed in `blocked_apps`.
    Blocklist,
}

impl AppRestrictionMode {
    /// Stable serialized string key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Allowlist => "allowlist",
            Self::Blocklist => "blocklist",
        }
    }

    /// Parse from a settings/CLI key.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "unrestricted" => Some(Self::All),
            "allowlist" | "allow" | "only_allowed" => Some(Self::Allowlist),
            "blocklist" | "block" | "deny" => Some(Self::Blocklist),
            _ => None,
        }
    }
}

/// How website / domain filtering is applied to a restricted user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebRestrictionMode {
    /// Unrestricted web access.
    #[default]
    Unrestricted,
    /// Only domains (and their subdomains) listed in `allowed_domains` are reachable.
    Allowlist,
    /// All websites are reachable except domains listed in `blocked_domains`.
    Blocklist,
    /// All outbound web browsing (HTTP/HTTPS/DoH) is blocked.
    BlockAll,
}

impl WebRestrictionMode {
    /// Stable serialized string key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::Allowlist => "allowlist",
            Self::Blocklist => "blocklist",
            Self::BlockAll => "block_all",
        }
    }

    /// Parse from a settings/CLI key.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unrestricted" | "all" | "off" => Some(Self::Unrestricted),
            "allowlist" | "allow" | "only_allowed" => Some(Self::Allowlist),
            "blocklist" | "block" | "deny" => Some(Self::Blocklist),
            "block_all" | "none" | "offline" => Some(Self::BlockAll),
            _ => None,
        }
    }
}

/// Per-user hardware & peripheral access controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)] // independent hardware subsystem access permissions
pub struct HardwareRestrictions {
    /// Allow mounting USB flash drives, SD cards, and external storage (`udisks2`).
    pub allow_usb_storage: bool,
    /// Allow webcam / V4L2 video capture devices (`/dev/video*`).
    pub allow_camera: bool,
    /// Allow microphone / audio capture sources (PipeWire / WirePlumber).
    pub allow_microphone: bool,
    /// Allow Bluetooth pairing, audio, and file transfer (`org.bluez`).
    pub allow_bluetooth: bool,
    /// Allow printing and printer management (`CUPS`).
    pub allow_printers: bool,
}

impl Default for HardwareRestrictions {
    fn default() -> Self {
        Self {
            allow_usb_storage: true,
            allow_camera: true,
            allow_microphone: true,
            allow_bluetooth: true,
            allow_printers: true,
        }
    }
}

/// Per-user filesystem & removable-drive access controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileRestrictions {
    /// Allow browsing and accessing external/removable drives in File Explorer and udisks2.
    pub allow_external_drives: bool,
    /// Mount/enforce read-only access on the user's shared documents/downloads folders.
    pub read_only_files: bool,
    /// Absolute directory paths explicitly denied to this user (enforced via POSIX ACL + Explorer).
    pub blocked_paths: Vec<String>,
    /// Absolute directory paths explicitly permitted (for shared family/public folders).
    pub allowed_paths: Vec<String>,
}

impl Default for FileRestrictions {
    fn default() -> Self {
        Self {
            allow_external_drives: true,
            read_only_files: false,
            blocked_paths: Vec::new(),
            allowed_paths: Vec::new(),
        }
    }
}

/// Per-user daily screen-time limits and allowed login/usage schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeRestrictions {
    /// Maximum active usage minutes per calendar day (`0` = unlimited).
    pub daily_limit_minutes: u32,
    /// Maximum continuous session minutes (`0` = unlimited).
    pub session_limit_minutes: u32,
    /// Enforce allowed clock hours (`start_hour..end_hour`) and `allowed_days`.
    pub schedule_enabled: bool,
    /// Earliest allowed local hour (0–23, inclusive).
    pub start_hour: u8,
    /// Latest allowed local hour (1–24, exclusive; e.g. `20` = until 20:00).
    pub end_hour: u8,
    /// Allowed days of week (`"mon"`, `"tue"`, `"wed"`, `"thu"`, `"fri"`, `"sat"`, `"sun"`).
    pub allowed_days: Vec<String>,
}

impl Default for TimeRestrictions {
    fn default() -> Self {
        Self {
            daily_limit_minutes: 0,
            session_limit_minutes: 0,
            schedule_enabled: false,
            start_hour: 8,
            end_hour: 20,
            allowed_days: vec![
                "mon".to_owned(),
                "tue".to_owned(),
                "wed".to_owned(),
                "thu".to_owned(),
                "fri".to_owned(),
                "sat".to_owned(),
                "sun".to_owned(),
            ],
        }
    }
}

/// Complete per-account restriction policy stored at `/etc/neodesk/restrictions/<username>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountRestrictions {
    /// Master enable switch for this account's restrictions (`false` = fully unrestricted).
    pub enabled: bool,
    /// Application filtering mode (`all`, `allowlist`, `blocklist`).
    pub app_mode: AppRestrictionMode,
    /// Allowed app desktop IDs or binary stems when `app_mode == Allowlist`.
    pub allowed_apps: Vec<String>,
    /// Blocked app desktop IDs or binary stems when `app_mode == Blocklist`.
    pub blocked_apps: Vec<String>,
    /// Website filtering mode (`unrestricted`, `allowlist`, `blocklist`, `block_all`).
    pub web_mode: WebRestrictionMode,
    /// Allowed hostnames/domains (matches exact domain and subdomains) when `web_mode == Allowlist`.
    pub allowed_domains: Vec<String>,
    /// Blocked hostnames/domains (matches exact domain and subdomains) when `web_mode == Blocklist`.
    pub blocked_domains: Vec<String>,
    /// Hardware & peripheral access controls.
    pub hardware: HardwareRestrictions,
    /// Filesystem & drive access controls.
    pub files: FileRestrictions,
    /// Screen-time limits and schedule restrictions.
    pub time: TimeRestrictions,
}

/// Daily screen-time usage record stored at `/var/lib/neodesk/usage/<username>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageRecord {
    /// Local calendar date (`YYYY-MM-DD`).
    pub date: String,
    /// Active logged-in minutes accrued today.
    pub used_minutes: u32,
    /// Extra bonus minutes granted by an administrator for today.
    pub bonus_minutes: u32,
    /// Current continuous session minutes (reset on logout).
    pub session_minutes: u32,
}

/// Outcome of evaluating whether a user may log in or remain logged in at a given local time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeAccessDecision {
    /// User is allowed to log in / keep using the device.
    Allowed {
        /// Remaining daily minutes if a daily limit is configured.
        remaining_daily_minutes: Option<u32>,
    },
    /// Access is currently denied, with a human-readable explanation for greeter/notifications.
    Denied(String),
}

/// Validate a POSIX username safely (`[a-z_][a-z0-9_-]{0,31}`), refusing `root` and path traversal.
#[must_use]
pub fn is_valid_restricted_username(username: &str) -> bool {
    let bytes = username.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 || matches!(username, "root" | "greeter" | "nobody" | "daemon") {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0] == b'_';
    first_ok && bytes[1..].iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Normalize and validate a domain name (strips scheme, path, port, leading `*.` / `.`, lowercases).
#[must_use]
pub fn normalize_domain(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
        }
    }
    if let Some((host, _)) = s.split_once('/') {
        s = host.to_owned();
    }
    if let Some((host, _)) = s.split_once(':') {
        s = host.to_owned();
    }
    while let Some(rest) = s.strip_prefix("*.") {
        s = rest.to_owned();
    }
    s = s.trim_matches('.').to_owned();
    if s.is_empty() || s.len() > 253 || !s.contains('.') {
        return None;
    }
    if s.split('.').any(|label| {
        label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return None;
    }
    Some(s)
}

/// True when `host` is an IP literal in standard dotted/IPv6 form (with or without `%` zone ID)
/// OR integer/hex/octal shorthand (e.g. `16843009`, `0x01010101`, `0177.0.0.1`, `1.1`) that must
/// never bypass domain filters (`H2`).
fn is_ip_like_host(lower: &str) -> bool {
    let trimmed = lower.trim_end_matches('.');
    let stripped = trimmed.trim_start_matches('[').trim_end_matches(']');
    let without_zone = stripped.split('%').next().unwrap_or(stripped);
    if without_zone.is_empty() || without_zone.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // Per RFC 1123 / ICANN, no valid public DNS TLD is purely numeric or `0x...` hex.
    let last_label = without_zone.rsplit('.').next().unwrap_or(without_zone);
    let all_digits = last_label.bytes().all(|b| b.is_ascii_digit());
    let hex_int = last_label
        .strip_prefix("0x")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()));
    all_digits || hex_int
}

/// True when `host` matches `domain` exactly or is a subdomain of `domain`.
#[must_use]
pub fn domain_matches(host: &str, domain: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = domain.trim().trim_start_matches("*.").trim_matches('.').to_ascii_lowercase();
    if h.is_empty() || d.is_empty() {
        return false;
    }
    h == d || h.strip_suffix(&d).is_some_and(|prefix| prefix.ends_with('.'))
}

/// Normalize an app identifier (lowercase desktop ID stem without `.desktop`, or binary basename).
#[must_use]
pub fn normalize_app_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = Path::new(trimmed).file_name().and_then(|n| n.to_str()).unwrap_or(trimmed);
    base.strip_suffix(".desktop").unwrap_or(base).to_ascii_lowercase()
}

/// Policy file path for `username` inside `dir`.
#[must_use]
pub fn policy_path(dir: &Path, username: &str) -> Option<PathBuf> {
    is_valid_restricted_username(username).then(|| dir.join(format!("{username}.toml")))
}

/// Usage file path for `username` inside `dir`.
#[must_use]
pub fn usage_path(dir: &Path, username: &str) -> Option<PathBuf> {
    is_valid_restricted_username(username).then(|| dir.join(format!("{username}.toml")))
}

/// Return the current UNIX username from the kernel real UID (`/etc/passwd`),
/// never trusting spoofable environment variables when a kernel UID match exists.
#[must_use]
pub fn current_username() -> String {
    let uid = nix::unistd::Uid::current().as_raw();
    if let Ok(passwd) = fs::read_to_string("/etc/passwd") {
        for line in passwd.lines() {
            let mut fields = line.split(':');
            let Some(name) = fields.next() else { continue };
            let _pw = fields.next();
            if fields.next().and_then(|u| u.parse::<u32>().ok()) == Some(uid) {
                return name.to_owned();
            }
        }
    }
    std::env::var("USER").ok().map_or_default(|s| s.trim().to_owned())
}

/// Validate a path entry for `blocked_paths` / `allowed_paths` (must be absolute, no NUL/newline/..).
#[must_use]
pub fn sanitize_policy_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') || trimmed.contains('\0') || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let p = Path::new(trimmed);
    if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    Some(trimmed.trim_end_matches('/').to_owned()).filter(|s| !s.is_empty()).or_else(|| Some("/".to_owned()))
}

impl AccountRestrictions {
    /// Load restrictions for `username` from `dir`, returning default unrestricted policy when absent.
    #[must_use]
    pub fn load_from(dir: &Path, username: &str) -> Self {
        let Some(path) = policy_path(dir, username) else {
            return Self::default();
        };
        fs::read_to_string(path).ok().and_then(|raw| toml::from_str::<Self>(&raw).ok()).unwrap_or_default()
    }

    /// Load restrictions for `username` from [`SYSTEM_RESTRICTIONS_DIR`].
    #[must_use]
    pub fn load_system(username: &str) -> Self {
        Self::load_from(Path::new(SYSTEM_RESTRICTIONS_DIR), username)
    }

    /// Load restrictions for the currently running UNIX user from [`SYSTEM_RESTRICTIONS_DIR`].
    #[must_use]
    pub fn load_current_user() -> Self {
        let user = current_username();
        if user.is_empty() { Self::default() } else { Self::load_system(&user) }
    }

    /// Sanitize all list fields cleanly before persisting to disk.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.allowed_apps =
            self.allowed_apps.into_iter().map(|a| normalize_app_id(&a)).filter(|a| !a.is_empty()).collect();
        self.allowed_apps.sort();
        self.allowed_apps.dedup();

        self.blocked_apps =
            self.blocked_apps.into_iter().map(|a| normalize_app_id(&a)).filter(|a| !a.is_empty()).collect();
        self.blocked_apps.sort();
        self.blocked_apps.dedup();

        self.allowed_domains = self.allowed_domains.into_iter().filter_map(|d| normalize_domain(&d)).collect();
        self.allowed_domains.sort();
        self.allowed_domains.dedup();

        self.blocked_domains = self.blocked_domains.into_iter().filter_map(|d| normalize_domain(&d)).collect();
        self.blocked_domains.sort();
        self.blocked_domains.dedup();

        self.files.blocked_paths =
            self.files.blocked_paths.into_iter().filter_map(|p| sanitize_policy_path(&p)).collect();
        self.files.blocked_paths.sort();
        self.files.blocked_paths.dedup();

        self.files.allowed_paths =
            self.files.allowed_paths.into_iter().filter_map(|p| sanitize_policy_path(&p)).collect();
        self.files.allowed_paths.sort();
        self.files.allowed_paths.dedup();

        self.time.start_hour = self.time.start_hour.min(23);
        self.time.end_hour = self.time.end_hour.clamp(1, 24);
        let valid_days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
        self.time.allowed_days = self
            .time
            .allowed_days
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| valid_days.contains(&d.as_str()))
            .collect();
        self.time.allowed_days.sort();
        self.time.allowed_days.dedup();
        self
    }

    /// True when this policy has active web filtering requiring proxy + nftables enforcement.
    #[must_use]
    pub const fn web_filter_active(&self) -> bool {
        self.enabled && !matches!(self.web_mode, WebRestrictionMode::Unrestricted)
    }

    /// Evaluate whether an application (`desktop_id` and/or `exec_name`) is permitted for this user.
    #[must_use]
    pub fn is_app_allowed(&self, desktop_id: &str, exec_name: Option<&str>) -> bool {
        if !self.enabled {
            return true;
        }
        let id_norm = normalize_app_id(desktop_id);
        let exec_norm = exec_name.map(normalize_app_id);
        let matches_entry = |entry: &str| {
            let e = normalize_app_id(entry);
            !e.is_empty() && (e == id_norm || exec_norm.as_deref() == Some(e.as_str()))
        };
        match self.app_mode {
            AppRestrictionMode::All => true,
            AppRestrictionMode::Allowlist => self.allowed_apps.iter().any(|a| matches_entry(a)),
            AppRestrictionMode::Blocklist => !self.blocked_apps.iter().any(|b| matches_entry(b)),
        }
    }

    /// Evaluate whether outbound access to `host` is permitted under this policy.
    #[must_use]
    pub fn is_domain_allowed(&self, host: &str) -> bool {
        if !self.enabled {
            return true;
        }
        // Always allow loopback traffic so local IPC/services never break.
        let lower = host.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1") {
            return true;
        }
        let is_ip_literal = is_ip_like_host(&lower);
        match self.web_mode {
            WebRestrictionMode::Unrestricted => true,
            WebRestrictionMode::BlockAll => false,
            WebRestrictionMode::Allowlist => {
                !is_ip_literal && self.allowed_domains.iter().any(|d| domain_matches(&lower, d))
            }
            WebRestrictionMode::Blocklist => {
                !is_ip_literal && !self.blocked_domains.iter().any(|d| domain_matches(&lower, d))
            }
        }
    }

    /// Evaluate whether `path` may be accessed/browsed under this policy's file restrictions.
    #[must_use]
    pub fn is_path_allowed(&self, path: &Path) -> bool {
        if !self.enabled {
            return true;
        }
        if !self.files.allow_external_drives
            && (path.starts_with("/run/media") || path.starts_with("/media") || path.starts_with("/mnt"))
        {
            return false;
        }
        // Explicit allowlist overrides broader blocked parent directories.
        if self.files.allowed_paths.iter().any(|allowed| path.starts_with(allowed)) {
            return true;
        }
        !self.files.blocked_paths.iter().any(|blocked| path.starts_with(blocked))
    }

    /// Evaluate whether login/usage is allowed at local `(weekday_3letter, hour_0_to_23, today_date)`
    /// given `usage`.
    #[must_use]
    pub fn check_time_access(&self, weekday: &str, hour: u8, today: &str, usage: &UsageRecord) -> TimeAccessDecision {
        if !self.enabled {
            return TimeAccessDecision::Allowed { remaining_daily_minutes: None };
        }
        if self.time.schedule_enabled {
            let day = weekday.trim().to_ascii_lowercase();
            if !self.time.allowed_days.is_empty() && !self.time.allowed_days.iter().any(|d| d == &day) {
                return TimeAccessDecision::Denied(format!(
                    "This account is not scheduled for access on {}.",
                    day.to_ascii_uppercase()
                ));
            }
            let in_window = if self.time.start_hour < self.time.end_hour {
                hour >= self.time.start_hour && hour < self.time.end_hour
            } else {
                hour >= self.time.start_hour || hour < self.time.end_hour
            };
            if !in_window {
                return TimeAccessDecision::Denied(format!(
                    "Account access is allowed between {:02}:00 and {:02}:00.",
                    self.time.start_hour, self.time.end_hour
                ));
            }
        }
        let used_today = if usage.date == today { usage.used_minutes } else { 0 };
        let bonus_today = if usage.date == today { usage.bonus_minutes } else { 0 };
        let session_used = if usage.date == today { usage.session_minutes } else { 0 };
        let daily_rem = if self.time.daily_limit_minutes > 0 {
            let effective_limit = self.time.daily_limit_minutes.saturating_add(bonus_today);
            if used_today >= effective_limit {
                return TimeAccessDecision::Denied(format!(
                    "Daily screen-time limit reached ({used_today} / {effective_limit} min). Ask an administrator for more time."
                ));
            }
            Some(effective_limit.saturating_sub(used_today))
        } else {
            None
        };
        let session_rem = if self.time.session_limit_minutes > 0 {
            if session_used >= self.time.session_limit_minutes {
                return TimeAccessDecision::Denied(format!(
                    "Session time limit reached ({} min).",
                    self.time.session_limit_minutes
                ));
            }
            Some(self.time.session_limit_minutes.saturating_sub(session_used))
        } else {
            None
        };
        let tighter_rem = match (daily_rem, session_rem) {
            (Some(d), Some(s)) => Some(d.min(s)),
            (Some(d), None) => Some(d),
            (None, Some(s)) => Some(s),
            (None, None) => None,
        };
        TimeAccessDecision::Allowed { remaining_daily_minutes: tighter_rem }
    }
}

impl UsageRecord {
    /// Load today's usage record for `username` from `dir`.
    #[must_use]
    pub fn load_from(dir: &Path, username: &str) -> Self {
        let Some(path) = usage_path(dir, username) else {
            return Self::default();
        };
        fs::read_to_string(path).ok().and_then(|raw| toml::from_str::<Self>(&raw).ok()).unwrap_or_default()
    }

    /// Load today's usage record for `username` from [`SYSTEM_USAGE_DIR`].
    #[must_use]
    pub fn load_system(username: &str) -> Self {
        Self::load_from(Path::new(SYSTEM_USAGE_DIR), username)
    }
}

/// Return current local `(weekday_3letter, hour_0_to_23, YYYY-MM-DD)` via GLib/libc local time.
#[must_use]
pub fn current_local_clock() -> (String, u8, String) {
    let dt = glib::DateTime::now_local().or_else(|_| glib::DateTime::now_utc());
    let Ok(dt) = dt else {
        return ("mon".to_owned(), 12, "1970-01-01".to_owned());
    };
    let day = match dt.day_of_week() {
        1 => "mon",
        2 => "tue",
        3 => "wed",
        4 => "thu",
        5 => "fri",
        6 => "sat",
        _ => "sun",
    };
    let hour = u8::try_from(dt.hour().clamp(0, 23)).unwrap_or(0);
    let date = format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day_of_month());
    (day.to_owned(), hour, date)
}

/// Evaluate whether `username` is allowed to log in right now according to system restriction policy.
#[must_use]
pub fn check_system_login_allowed(username: &str) -> TimeAccessDecision {
    let policy = AccountRestrictions::load_system(username);
    if !policy.enabled {
        return TimeAccessDecision::Allowed { remaining_daily_minutes: None };
    }
    let usage = UsageRecord::load_system(username);
    let (day, hour, today) = current_local_clock();
    policy.check_time_access(&day, hour, &today, &usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_matching_handles_exact_and_subdomains_safely() {
        assert_eq!(normalize_domain("https://*.Wikipedia.org/wiki/Test"), Some("wikipedia.org".to_owned()));
        assert_eq!(normalize_domain("localhost"), None);
        assert!(domain_matches("en.wikipedia.org", "wikipedia.org"));
        assert!(domain_matches("wikipedia.org", "wikipedia.org"));
        assert!(!domain_matches("notwikipedia.org", "wikipedia.org"));
    }

    #[test]
    fn app_web_file_and_time_policies_enforce_expected_boundaries() {
        let policy = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["firefox.desktop".to_owned(), "org.neodesk.Calculator".to_owned()],
            web_mode: WebRestrictionMode::Allowlist,
            allowed_domains: vec!["khanacademy.org".to_owned()],
            files: FileRestrictions {
                allow_external_drives: false,
                read_only_files: true,
                blocked_paths: vec!["/home/admin".to_owned()],
                allowed_paths: vec!["/home/admin/Public".to_owned()],
            },
            time: TimeRestrictions {
                daily_limit_minutes: 60,
                session_limit_minutes: 0,
                schedule_enabled: true,
                start_hour: 9,
                end_hour: 20,
                allowed_days: vec!["mon".to_owned(), "tue".to_owned()],
            },
            ..Default::default()
        }
        .sanitized();

        assert!(policy.is_app_allowed("firefox.desktop", Some("/usr/bin/firefox")));
        assert!(policy.is_app_allowed("org.neodesk.Calculator.desktop", None));
        assert!(!policy.is_app_allowed("steam.desktop", Some("steam")));

        assert!(policy.is_domain_allowed("www.khanacademy.org"));
        assert!(policy.is_domain_allowed("localhost"));
        assert!(!policy.is_domain_allowed("youtube.com"));

        assert!(!policy.is_path_allowed(Path::new("/run/media/guest/USB")));
        assert!(!policy.is_path_allowed(Path::new("/home/admin/Documents")));
        assert!(policy.is_path_allowed(Path::new("/home/admin/Public/Homework.pdf")));

        let usage =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 45, bonus_minutes: 0, session_minutes: 10 };
        assert_eq!(
            policy.check_time_access("mon", 14, "2026-12-27", &usage),
            TimeAccessDecision::Allowed { remaining_daily_minutes: Some(15) }
        );
        assert!(matches!(policy.check_time_access("mon", 21, "2026-12-27", &usage), TimeAccessDecision::Denied(_)));
        assert!(matches!(policy.check_time_access("sun", 14, "2026-12-27", &usage), TimeAccessDecision::Denied(_)));

        let maxed =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 60, bonus_minutes: 0, session_minutes: 60 };
        assert!(matches!(policy.check_time_access("mon", 14, "2026-12-27", &maxed), TimeAccessDecision::Denied(_)));
        let with_bonus = UsageRecord { bonus_minutes: 15, ..maxed };
        assert_eq!(
            policy.check_time_access("mon", 14, "2026-12-27", &with_bonus),
            TimeAccessDecision::Allowed { remaining_daily_minutes: Some(15) }
        );

        // Session limit MUST still deny when daily limit is also configured (`H4`).
        let mut both_limits = policy.clone();
        both_limits.time.daily_limit_minutes = 120;
        both_limits.time.session_limit_minutes = 30;
        let mid_session =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 25, bonus_minutes: 0, session_minutes: 25 };
        assert_eq!(
            both_limits.check_time_access("mon", 14, "2026-12-27", &mid_session),
            TimeAccessDecision::Allowed { remaining_daily_minutes: Some(5) }
        );
        let session_hit =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 30, bonus_minutes: 0, session_minutes: 30 };
        assert!(matches!(
            both_limits.check_time_access("mon", 14, "2026-12-27", &session_hit),
            TimeAccessDecision::Denied(_)
        ));

        // Blocklist mode MUST deny raw public IP literals to prevent domain-filter bypass (`H2`).
        let blocklist = AccountRestrictions {
            enabled: true,
            web_mode: WebRestrictionMode::Blocklist,
            blocked_domains: vec!["badsite.com".to_owned()],
            ..Default::default()
        }
        .sanitized();
        assert!(blocklist.is_domain_allowed("goodsite.org"));
        assert!(!blocklist.is_domain_allowed("badsite.com"));
        assert!(!blocklist.is_domain_allowed("1.2.3.4"));
        assert!(!blocklist.is_domain_allowed("[2606:4700:4700::1111]"));
        assert!(!blocklist.is_domain_allowed("16843009"));
        assert!(!blocklist.is_domain_allowed("0x01010101"));
        assert!(!blocklist.is_domain_allowed("0177.0.0.1"));
        assert!(!blocklist.is_domain_allowed("[::ffff:1.1.1.1%1]"));
        assert!(!blocklist.is_domain_allowed("fe80::1%eth0"));
    }

    #[test]
    fn username_and_path_sanitizers_reject_traversal_and_root() {
        assert!(!is_valid_restricted_username("root"));
        assert!(!is_valid_restricted_username("../etc"));
        assert!(is_valid_restricted_username("guest"));
        assert!(is_valid_restricted_username("kid_1"));
        assert_eq!(sanitize_policy_path("/home/kid/../root"), None);
        assert_eq!(sanitize_policy_path("relative/path"), None);
        assert_eq!(sanitize_policy_path("/home/shared/"), Some("/home/shared".to_owned()));
        assert_eq!(sanitize_policy_path("/"), Some("/".to_owned()));
        assert_eq!(sanitize_policy_path("/bad\0path"), None);
        assert_eq!(sanitize_policy_path("/bad\npath"), None);
        assert!(!is_valid_restricted_username(""));
        assert!(!is_valid_restricted_username("greeter"));
        assert!(!is_valid_restricted_username("Upper"));
        assert!(!is_valid_restricted_username(&"a".repeat(33)));
    }

    #[test]
    fn restriction_mode_parsers_and_string_keys_roundtrip() {
        for (mode, key, aliases) in [
            (AppRestrictionMode::All, "all", &["all", "unrestricted", " ALL "][..]),
            (AppRestrictionMode::Allowlist, "allowlist", &["allowlist", "allow", "only_allowed"][..]),
            (AppRestrictionMode::Blocklist, "blocklist", &["blocklist", "block", "deny"][..]),
        ] {
            assert_eq!(mode.as_str(), key);
            assert_eq!(AppRestrictionMode::parse(mode.as_str()), Some(mode));
            for alias in aliases {
                assert_eq!(AppRestrictionMode::parse(alias), Some(mode));
            }
        }
        assert_eq!(AppRestrictionMode::parse("invalid"), None);

        for (mode, key, aliases) in [
            (WebRestrictionMode::Unrestricted, "unrestricted", &["unrestricted", "all", "off"][..]),
            (WebRestrictionMode::Allowlist, "allowlist", &["allowlist", "allow", "only_allowed"][..]),
            (WebRestrictionMode::Blocklist, "blocklist", &["blocklist", "block", "deny"][..]),
            (WebRestrictionMode::BlockAll, "block_all", &["block_all", "none", "offline"][..]),
        ] {
            assert_eq!(mode.as_str(), key);
            assert_eq!(WebRestrictionMode::parse(mode.as_str()), Some(mode));
            for alias in aliases {
                assert_eq!(WebRestrictionMode::parse(alias), Some(mode));
            }
        }
        assert_eq!(WebRestrictionMode::parse("nope"), None);
    }

    #[test]
    fn domain_normalization_and_matching_cover_ports_bad_labels_and_empty_inputs() {
        assert_eq!(normalize_domain("http://Sub.Example.ORG:8080/page"), Some("sub.example.org".to_owned()));
        assert_eq!(normalize_domain("example.com:443"), Some("example.com".to_owned()));
        assert_eq!(normalize_domain("-leading.example.com"), None);
        assert_eq!(normalize_domain("trailing-.example.com"), None);
        assert_eq!(normalize_domain("double..dot.com"), None);
        assert_eq!(normalize_domain("bad_char.example.com"), None);
        assert_eq!(normalize_domain(&format!("{}.com", "a".repeat(64))), None);
        assert_eq!(normalize_domain(""), None);

        assert!(!domain_matches("", "example.com"));
        assert!(!domain_matches("example.com", ""));
        assert!(!domain_matches("example.com", "."));
    }

    #[test]
    fn disabled_unrestricted_block_all_overnight_schedule_and_session_only_limits() {
        // Disabled policy allows everything regardless of configured blocklists or limits.
        let disabled = AccountRestrictions {
            enabled: false,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["firefox".to_owned()],
            web_mode: WebRestrictionMode::BlockAll,
            files: FileRestrictions {
                allow_external_drives: false,
                blocked_paths: vec!["/srv/secret".to_owned()],
                ..Default::default()
            },
            time: TimeRestrictions { daily_limit_minutes: 1, ..Default::default() },
            ..Default::default()
        };
        assert!(!disabled.web_filter_active());
        assert!(disabled.is_app_allowed("firefox.desktop", Some("firefox")));
        assert!(disabled.is_domain_allowed("example.com"));
        assert!(disabled.is_path_allowed(Path::new("/run/media/guest/usb")));
        assert!(disabled.is_path_allowed(Path::new("/srv/secret/file")));
        assert_eq!(
            disabled.check_time_access("mon", 12, "2026-12-27", &UsageRecord::default()),
            TimeAccessDecision::Allowed { remaining_daily_minutes: None }
        );

        // Enabled with AppRestrictionMode::All and WebRestrictionMode::Unrestricted vs BlockAll.
        let mut enabled = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::All,
            web_mode: WebRestrictionMode::Unrestricted,
            ..Default::default()
        };
        assert!(!enabled.web_filter_active());
        assert!(enabled.is_app_allowed("anything.desktop", None));
        assert!(enabled.is_domain_allowed("example.com"));

        enabled.web_mode = WebRestrictionMode::BlockAll;
        assert!(enabled.web_filter_active());
        assert!(!enabled.is_domain_allowed("example.com"));
        assert!(enabled.is_domain_allowed("127.0.0.1"));
        assert!(enabled.is_domain_allowed("::1"));

        enabled.app_mode = AppRestrictionMode::Blocklist;
        enabled.blocked_apps = vec!["steam".to_owned()];
        assert!(enabled.is_app_allowed("firefox.desktop", Some("firefox")));
        assert!(!enabled.is_app_allowed("com.valvesoftware.Steam.desktop", Some("/usr/bin/steam")));

        // Overnight schedule window (start_hour > end_hour, e.g. 22:00..06:00).
        enabled.time.schedule_enabled = true;
        enabled.time.start_hour = 22;
        enabled.time.end_hour = 6;
        let empty_usage = UsageRecord::default();
        assert_eq!(
            enabled.check_time_access("mon", 23, "2026-12-27", &empty_usage),
            TimeAccessDecision::Allowed { remaining_daily_minutes: None }
        );
        assert_eq!(
            enabled.check_time_access("mon", 3, "2026-12-27", &empty_usage),
            TimeAccessDecision::Allowed { remaining_daily_minutes: None }
        );
        assert!(matches!(
            enabled.check_time_access("mon", 12, "2026-12-27", &empty_usage),
            TimeAccessDecision::Denied(_)
        ));

        // Session-only limit (daily_limit_minutes == 0) and date rollover reset.
        enabled.time.schedule_enabled = false;
        enabled.time.daily_limit_minutes = 0;
        enabled.time.session_limit_minutes = 45;
        let active_usage =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 15, bonus_minutes: 0, session_minutes: 15 };
        assert_eq!(
            enabled.check_time_access("mon", 12, "2026-12-27", &active_usage),
            TimeAccessDecision::Allowed { remaining_daily_minutes: Some(30) }
        );
        // Different calendar day resets session_used to 0.
        let stale_usage =
            UsageRecord { date: "2026-12-26".to_owned(), used_minutes: 999, bonus_minutes: 0, session_minutes: 999 };
        assert_eq!(
            enabled.check_time_access("mon", 12, "2026-12-27", &stale_usage),
            TimeAccessDecision::Allowed { remaining_daily_minutes: Some(45) }
        );
    }

    #[test]
    fn load_from_usage_paths_clock_and_system_login_defaults_work() {
        let tmp = tempfile::tempdir().expect("tempdir");

        assert_eq!(policy_path(tmp.path(), "root"), None);
        assert_eq!(usage_path(tmp.path(), "root"), None);
        assert_eq!(usage_path(tmp.path(), "kid_1"), Some(tmp.path().join("kid_1.toml")));

        // Invalid usernames safely return defaults.
        assert!(!AccountRestrictions::load_from(tmp.path(), "root").enabled);
        assert_eq!(UsageRecord::load_from(tmp.path(), "root"), UsageRecord::default());

        // Valid policy & usage TOML roundtrip on disk.
        let policy =
            AccountRestrictions { enabled: true, web_mode: WebRestrictionMode::BlockAll, ..Default::default() };
        let policy_toml = toml::to_string(&policy).expect("serialize policy");
        fs::write(tmp.path().join("kid_1.toml"), policy_toml).expect("write policy");
        let loaded_policy = AccountRestrictions::load_from(tmp.path(), "kid_1");
        assert!(loaded_policy.enabled);
        assert_eq!(loaded_policy.web_mode, WebRestrictionMode::BlockAll);

        let usage_dir = tmp.path().join("usage");
        fs::create_dir_all(&usage_dir).expect("mkdir usage");
        let rec =
            UsageRecord { date: "2026-12-27".to_owned(), used_minutes: 20, bonus_minutes: 10, session_minutes: 5 };
        fs::write(usage_dir.join("kid_1.toml"), toml::to_string(&rec).expect("serialize usage")).expect("write usage");
        assert_eq!(UsageRecord::load_from(&usage_dir, "kid_1"), rec);

        // Missing system user records fall back to unrestricted / zero usage.
        assert_eq!(UsageRecord::load_system("nonexistent_neodesk_test_u"), UsageRecord::default());
        assert_eq!(
            check_system_login_allowed("nonexistent_neodesk_test_u"),
            TimeAccessDecision::Allowed { remaining_daily_minutes: None }
        );

        let (day, hour, date) = current_local_clock();
        assert!(["mon", "tue", "wed", "thu", "fri", "sat", "sun"].contains(&day.as_str()));
        assert!(hour < 24);
        assert_eq!(date.len(), 10);
        assert_ne!(current_username(), "");
    }
}
