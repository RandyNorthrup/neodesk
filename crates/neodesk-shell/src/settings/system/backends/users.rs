// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Local user accounts, Guest account, Guest PIN, and per-account restrictions backend for
//! `Settings → Users & accounts` (`H283`).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use neodesk_core::restrictions::{
    AccountRestrictions, SYSTEM_RESTRICTIONS_DIR, SYSTEM_USAGE_DIR, UsageRecord, is_valid_restricted_username,
};
use neodesk_pam::pin::{self, PinKind, PinMeta};

use crate::settings::controls::{Res, SettingError};

const PASSWD_PATH: &str = "/etc/passwd";
const GROUP_PATH: &str = "/etc/group";
const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65534;

/// Runs a `neodesk-helper` action via `pkexec` without stdin.
pub type HelperPlain = Rc<dyn Fn(&[&str], &str) -> Res<()>>;
/// Runs a `neodesk-helper` action via `pkexec`, piping `stdin_bytes` on stdin (never in argv or shell).
pub type HelperStdin = Rc<dyn Fn(&[&str], &[u8], &str) -> Res<()>>;

/// A local human user account on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalUser {
    /// UNIX login name (`"alex"`).
    pub username: String,
    /// GECOS display name (falls back to `username`).
    pub display_name: String,
    /// Numeric UID.
    pub uid: u32,
    /// Home directory path.
    pub home: String,
    /// Login shell.
    pub shell: String,
    /// Whether the user belongs to `wheel` or `sudo`.
    pub is_admin: bool,
}

/// Parse `/etc/group` text and return the set of usernames belonging to `wheel` or `sudo`.
#[must_use]
pub fn parse_admin_users(group_text: &str) -> HashSet<String> {
    let mut admins = HashSet::new();
    for line in group_text.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 4 && matches!(parts[0], "wheel" | "sudo") {
            for member in parts[3].split(',').map(str::trim).filter(|m| !m.is_empty()) {
                admins.insert(member.to_owned());
            }
        }
    }
    admins
}

/// Parse `/etc/passwd` text into local human [`LocalUser`] entries (`UID >= 1000`, excluding `nobody` and nologin).
#[must_use]
pub fn parse_passwd_users<S: std::hash::BuildHasher>(passwd_text: &str, admins: &HashSet<String, S>) -> Vec<LocalUser> {
    let mut users = Vec::new();
    for line in passwd_text.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() < 7 {
            continue;
        }
        let Ok(uid) = parts[2].parse::<u32>() else { continue };
        if uid < MIN_HUMAN_UID || uid == NOBODY_UID {
            continue;
        }
        let shell = parts[6].trim();
        if shell.ends_with("/nologin") || shell.ends_with("/false") {
            continue;
        }
        let username = parts[0].trim().to_owned();
        let gecos = parts[4].split(',').next().unwrap_or("").trim();
        let display_name = if gecos.is_empty() { username.clone() } else { gecos.to_owned() };
        users.push(LocalUser {
            is_admin: admins.contains(&username),
            username,
            display_name,
            uid,
            home: parts[5].trim().to_owned(),
            shell: shell.to_owned(),
        });
    }
    users.sort_by_key(|u| u.uid);
    users
}

fn toml_escape_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_escape_string(item));
    }
    out.push(']');
    out
}

/// Render an [`AccountRestrictions`] policy as clean TOML suitable for piping to
/// `pkexec /usr/lib/neodesk/neodesk-helper set-restrictions <user>`.
#[must_use]
pub fn render_restrictions_toml(policy: &AccountRestrictions) -> String {
    let clean = policy.clone().sanitized();
    let mut out = String::from("# NeoDesk per-account restrictions policy. Managed by neodesk-helper.\n");
    let _ = writeln!(out, "enabled = {}", clean.enabled);
    let _ = writeln!(out, "app_mode = {}", toml_escape_string(clean.app_mode.as_str()));
    let _ = writeln!(out, "allowed_apps = {}", toml_string_array(&clean.allowed_apps));
    let _ = writeln!(out, "blocked_apps = {}", toml_string_array(&clean.blocked_apps));
    let _ = writeln!(out, "web_mode = {}", toml_escape_string(clean.web_mode.as_str()));
    let _ = writeln!(out, "allowed_domains = {}", toml_string_array(&clean.allowed_domains));
    let _ = writeln!(out, "blocked_domains = {}", toml_string_array(&clean.blocked_domains));
    out.push_str("\n[hardware]\n");
    let _ = writeln!(out, "allow_usb_storage = {}", clean.hardware.allow_usb_storage);
    let _ = writeln!(out, "allow_camera = {}", clean.hardware.allow_camera);
    let _ = writeln!(out, "allow_microphone = {}", clean.hardware.allow_microphone);
    let _ = writeln!(out, "allow_bluetooth = {}", clean.hardware.allow_bluetooth);
    let _ = writeln!(out, "allow_printers = {}", clean.hardware.allow_printers);
    out.push_str("\n[files]\n");
    let _ = writeln!(out, "allow_external_drives = {}", clean.files.allow_external_drives);
    let _ = writeln!(out, "read_only_files = {}", clean.files.read_only_files);
    let _ = writeln!(out, "blocked_paths = {}", toml_string_array(&clean.files.blocked_paths));
    let _ = writeln!(out, "allowed_paths = {}", toml_string_array(&clean.files.allowed_paths));
    out.push_str("\n[time]\n");
    let _ = writeln!(out, "daily_limit_minutes = {}", clean.time.daily_limit_minutes);
    let _ = writeln!(out, "session_limit_minutes = {}", clean.time.session_limit_minutes);
    let _ = writeln!(out, "schedule_enabled = {}", clean.time.schedule_enabled);
    let _ = writeln!(out, "start_hour = {}", clean.time.start_hour);
    let _ = writeln!(out, "end_hour = {}", clean.time.end_hour);
    let _ = writeln!(out, "allowed_days = {}", toml_string_array(&clean.time.allowed_days));
    out
}

/// Backend trait for `Settings → Users & accounts`.
pub trait UsersBackend {
    /// Current logged-in user.
    ///
    /// # Errors
    /// User database could not be read.
    fn current_user(&self) -> Res<LocalUser>;

    /// Every local human account on the system.
    ///
    /// # Errors
    /// User database could not be read.
    fn local_users(&self) -> Res<Vec<LocalUser>>;

    /// Whether the Guest account currently exists on this machine.
    ///
    /// # Errors
    /// User database could not be read.
    fn guest_enabled(&self) -> Res<bool> {
        Ok(self.local_users()?.iter().any(|u| u.username == "guest"))
    }

    /// Enable or disable the Guest account via `neodesk-helper` (`enable-guest` / `disable-guest`).
    ///
    /// # Errors
    /// Administrator authorisation was cancelled or the helper failed.
    fn set_guest_enabled(&self, _enabled: bool) -> Res<()> {
        Err(SettingError::new("Guest account management is not available in this backend"))
    }

    /// Non-secret metadata for the Guest account's login PIN (if configured).
    fn guest_pin_meta(&self) -> Option<PinMeta> {
        None
    }

    /// Validate and set the Guest account's login PIN via `neodesk-helper` (over stdin, never argv).
    ///
    /// # Errors
    /// PIN validation failed or the helper refused.
    fn set_guest_pin(&self, _kind: PinKind, _pin_text: &str) -> Res<()> {
        Err(SettingError::new("Guest PIN management is not available in this backend"))
    }

    /// Clear the Guest account's login PIN via `neodesk-helper`.
    ///
    /// # Errors
    /// Administrator authorisation was cancelled or the helper failed.
    fn clear_guest_pin(&self) -> Res<()> {
        Err(SettingError::new("Guest PIN management is not available in this backend"))
    }

    /// Load restriction policy for `username` (returns unrestricted default if absent).
    fn load_restrictions(&self, _username: &str) -> AccountRestrictions {
        AccountRestrictions::default()
    }

    /// Persist restriction policy for `username` via `neodesk-helper set-restrictions <user>` (TOML on stdin).
    ///
    /// # Errors
    /// Username is invalid, authorisation was cancelled, or the helper failed.
    fn save_restrictions(&self, _username: &str, _policy: &AccountRestrictions) -> Res<()> {
        Err(SettingError::new("Account restrictions are not available in this backend"))
    }

    /// Load daily screen-time usage record for `username`.
    fn load_usage(&self, _username: &str) -> UsageRecord {
        UsageRecord::default()
    }

    /// Grant extra bonus minutes to `username` for today via `neodesk-helper add-bonus-time <user> <minutes>`.
    ///
    /// # Errors
    /// Username is invalid or the helper failed.
    fn add_bonus_time(&self, _username: &str, _minutes: u32) -> Res<()> {
        Err(SettingError::new("Screen-time bonus actions are not available in this backend"))
    }

    /// Reset today's accrued screen-time counter for `username` via `neodesk-helper reset-usage <user>`.
    ///
    /// # Errors
    /// Username is invalid or the helper failed.
    fn reset_usage(&self, _username: &str) -> Res<()> {
        Err(SettingError::new("Screen-time reset is not available in this backend"))
    }
}

fn real_current_username() -> String {
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::Uid::current()) {
        return user.name;
    }
    std::env::var("USER").unwrap_or_else(|_| "user".to_owned())
}

fn default_helper_plain() -> HelperPlain {
    Rc::new(|action, what| {
        neodesk_core::helper::ask(action, what, &neodesk_core::helper::run_status).map_err(|err| SettingError(err.0))
    })
}

fn default_helper_stdin() -> HelperStdin {
    Rc::new(|action, stdin_bytes, what| {
        neodesk_core::helper::ask_with_stdin(action, stdin_bytes, what).map_err(|err| SettingError(err.0))
    })
}

/// Production backend reading `/etc/passwd`, `/etc/group`, `/etc/neodesk/pins`,
/// `/etc/neodesk/restrictions`, and `/var/lib/neodesk/usage`, invoking `neodesk-helper` via `pkexec`.
pub struct SystemUsersBackend {
    passwd_path: PathBuf,
    group_path: PathBuf,
    current_username: String,
    pins_dir: PathBuf,
    restrictions_dir: PathBuf,
    usage_dir: PathBuf,
    helper_plain: HelperPlain,
    helper_stdin: HelperStdin,
}

impl Default for SystemUsersBackend {
    fn default() -> Self {
        Self::new(Path::new(PASSWD_PATH), Path::new(GROUP_PATH), real_current_username())
    }
}

impl SystemUsersBackend {
    /// Construct a backend pointing at `passwd_path` and `group_path` (injectable for tests).
    #[must_use]
    pub fn new(passwd_path: &Path, group_path: &Path, current_username: String) -> Self {
        Self {
            passwd_path: passwd_path.to_path_buf(),
            group_path: group_path.to_path_buf(),
            current_username,
            pins_dir: PathBuf::from(pin::SYSTEM_PINS_DIR),
            restrictions_dir: PathBuf::from(SYSTEM_RESTRICTIONS_DIR),
            usage_dir: PathBuf::from(SYSTEM_USAGE_DIR),
            helper_plain: default_helper_plain(),
            helper_stdin: default_helper_stdin(),
        }
    }

    /// Construct a fully injectable backend for unit testing (custom directories + fake helpers).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn with_paths_and_helpers(
        passwd_path: &Path,
        group_path: &Path,
        current_username: String,
        pins_dir: &Path,
        restrictions_dir: &Path,
        usage_dir: &Path,
        helper_plain: HelperPlain,
        helper_stdin: HelperStdin,
    ) -> Self {
        Self {
            passwd_path: passwd_path.to_path_buf(),
            group_path: group_path.to_path_buf(),
            current_username,
            pins_dir: pins_dir.to_path_buf(),
            restrictions_dir: restrictions_dir.to_path_buf(),
            usage_dir: usage_dir.to_path_buf(),
            helper_plain,
            helper_stdin,
        }
    }
}

impl UsersBackend for SystemUsersBackend {
    fn local_users(&self) -> Res<Vec<LocalUser>> {
        let passwd = fs::read_to_string(&self.passwd_path)
            .map_err(|err| SettingError(format!("read {}: {err}", self.passwd_path.display())))?;
        let groups = fs::read_to_string(&self.group_path).unwrap_or_default();
        let admins = parse_admin_users(&groups);
        Ok(parse_passwd_users(&passwd, &admins))
    }

    fn current_user(&self) -> Res<LocalUser> {
        let users = self.local_users()?;
        if let Some(found) = users.iter().find(|u| u.username == self.current_username) {
            return Ok(found.clone());
        }
        // Never escalate admin privileges if the active UID does not match a local human entry.
        users
            .first()
            .map(|u| LocalUser { is_admin: false, ..u.clone() })
            .ok_or_else(|| SettingError::new("no local user account found"))
    }

    fn set_guest_enabled(&self, enabled: bool) -> Res<()> {
        if enabled {
            (self.helper_plain)(&["enable-guest"], "the Guest account was not enabled")
        } else {
            (self.helper_plain)(&["disable-guest"], "the Guest account was not disabled")
        }
    }

    fn guest_pin_meta(&self) -> Option<PinMeta> {
        if self.pins_dir == Path::new(pin::SYSTEM_PINS_DIR) {
            pin::read_system_pin_meta("guest")
        } else {
            pin::read_pin_meta(&self.pins_dir, "guest")
        }
    }

    fn set_guest_pin(&self, kind: PinKind, pin_text: &str) -> Res<()> {
        let trimmed = pin_text.trim_end_matches(['\r', '\n']);
        pin::validate_pin(kind, trimmed).map_err(SettingError)?;
        let payload = format!("{trimmed}\n");
        (self.helper_stdin)(&["pin-set", "guest", kind.as_str()], payload.as_bytes(), "the Guest PIN was not saved")
    }

    fn clear_guest_pin(&self) -> Res<()> {
        (self.helper_plain)(&["pin-clear", "guest"], "the Guest PIN was not cleared")
    }

    fn load_restrictions(&self, username: &str) -> AccountRestrictions {
        if self.restrictions_dir == Path::new(SYSTEM_RESTRICTIONS_DIR) {
            AccountRestrictions::load_system(username)
        } else {
            AccountRestrictions::load_from(&self.restrictions_dir, username)
        }
    }

    fn save_restrictions(&self, username: &str, policy: &AccountRestrictions) -> Res<()> {
        if !is_valid_restricted_username(username) {
            return Err(SettingError(format!("cannot configure restrictions for '{username}'")));
        }
        let body = render_restrictions_toml(policy);
        (self.helper_stdin)(&["set-restrictions", username], body.as_bytes(), "the account restrictions were not saved")
    }

    fn load_usage(&self, username: &str) -> UsageRecord {
        if self.usage_dir == Path::new(SYSTEM_USAGE_DIR) {
            UsageRecord::load_system(username)
        } else {
            UsageRecord::load_from(&self.usage_dir, username)
        }
    }

    fn add_bonus_time(&self, username: &str, minutes: u32) -> Res<()> {
        if !is_valid_restricted_username(username) {
            return Err(SettingError(format!("invalid account name '{username}'")));
        }
        if minutes == 0 {
            return Err(SettingError::new("bonus time must be at least 1 minute"));
        }
        let mins = minutes.to_string();
        (self.helper_plain)(&["add-bonus-time", username, &mins], "bonus screen time was not added")
    }

    fn reset_usage(&self, username: &str) -> Res<()> {
        if !is_valid_restricted_username(username) {
            return Err(SettingError(format!("invalid account name '{username}'")));
        }
        (self.helper_plain)(&["reset-usage", username], "today's screen-time counter was not reset")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use neodesk_core::restrictions::{
        AppRestrictionMode, FileRestrictions, HardwareRestrictions, TimeRestrictions, WebRestrictionMode,
    };

    use super::*;

    type StdinLog = Rc<RefCell<Vec<(Vec<String>, String)>>>;

    #[test]
    fn passwd_and_group_parsers_identify_human_users_and_admins() {
        let passwd = "\
root:x:0:0:root:/root:/bin/bash
daemon:x:2:2::/:/usr/bin/nologin
alex:x:1000:1000:Alex Rivera,,,:/home/alex:/bin/bash
guest:x:1001:1001::/home/guest:/bin/bash
svc:x:1002:1002:Service:/var/empty:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let groups = "wheel:x:998:alex\nusers:x:984:alex,guest\n";
        let admins = parse_admin_users(groups);
        let users = parse_passwd_users(passwd, &admins);
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].username, "alex");
        assert_eq!(users[0].display_name, "Alex Rivera");
        assert!(users[0].is_admin);
        assert_eq!(users[1].username, "guest");
        assert_eq!(users[1].display_name, "guest");
        assert!(!users[1].is_admin);
    }

    #[test]
    fn render_restrictions_toml_round_trips_losslessly_through_core_loader() {
        let dir = tempfile::tempdir().expect("tempdir");
        let original = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["firefox.desktop".to_owned(), "org.neodesk.Calculator".to_owned()],
            blocked_apps: vec!["steam".to_owned()],
            web_mode: WebRestrictionMode::Blocklist,
            allowed_domains: vec!["https://wikipedia.org/wiki/Main".to_owned()],
            blocked_domains: vec!["youtube.com".to_owned(), "reddit.com".to_owned()],
            hardware: HardwareRestrictions {
                allow_usb_storage: false,
                allow_camera: false,
                allow_microphone: true,
                allow_bluetooth: false,
                allow_printers: true,
            },
            files: FileRestrictions {
                allow_external_drives: false,
                read_only_files: true,
                blocked_paths: vec!["/home/admin".to_owned(), "/mnt/vault".to_owned()],
                allowed_paths: vec!["/home/admin/Public".to_owned()],
            },
            time: TimeRestrictions {
                daily_limit_minutes: 90,
                session_limit_minutes: 30,
                schedule_enabled: true,
                start_hour: 8,
                end_hour: 21,
                allowed_days: vec!["mon".to_owned(), "wed".to_owned(), "fri".to_owned()],
            },
        }
        .sanitized();

        let rendered = render_restrictions_toml(&original);
        fs::write(dir.path().join("guest.toml"), &rendered).expect("write toml");
        let loaded = AccountRestrictions::load_from(dir.path(), "guest");
        assert_eq!(loaded, original);
    }

    #[test]
    fn system_users_backend_invokes_expected_helper_actions_and_validates_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let passwd = dir.path().join("passwd");
        let group = dir.path().join("group");
        fs::write(
            &passwd,
            "alex:x:1000:1000:Alex:/home/alex:/bin/bash\nguest:x:1001:1001:Guest:/home/guest:/bin/bash\n",
        )
        .expect("passwd");
        fs::write(&group, "wheel:x:998:alex\n").expect("group");
        let pins = dir.path().join("pins");
        let restrictions = dir.path().join("restrictions");
        let usage = dir.path().join("usage");
        fs::create_dir_all(&pins).expect("pins");
        fs::create_dir_all(&restrictions).expect("restrictions");
        fs::create_dir_all(&usage).expect("usage");
        fs::write(pins.join("guest.meta"), pin::render_meta(PinMeta { enabled: true, kind: PinKind::Pin6 }))
            .expect("meta");

        let plain_calls: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
        let stdin_calls: StdinLog = Rc::default();
        let p_log = Rc::clone(&plain_calls);
        let s_log = Rc::clone(&stdin_calls);
        let restrictions_dir = restrictions.clone();

        let backend = SystemUsersBackend::with_paths_and_helpers(
            &passwd,
            &group,
            "alex".to_owned(),
            &pins,
            &restrictions,
            &usage,
            Rc::new(move |args, _what| {
                p_log.borrow_mut().push(args.iter().map(|s| (*s).to_owned()).collect());
                Ok(())
            }),
            Rc::new(move |args, bytes, _what| {
                let text = String::from_utf8_lossy(bytes).into_owned();
                if args.first() == Some(&"set-restrictions")
                    && let Some(user) = args.get(1)
                {
                    let _ = fs::write(restrictions_dir.join(format!("{user}.toml")), &text);
                }
                s_log.borrow_mut().push((args.iter().map(|s| (*s).to_owned()).collect(), text));
                Ok(())
            }),
        );

        assert!(backend.current_user().expect("user").is_admin);
        assert!(backend.guest_enabled().expect("guest"));
        assert_eq!(backend.guest_pin_meta(), Some(PinMeta { enabled: true, kind: PinKind::Pin6 }));

        // Invalid Guest PIN rejected locally before invoking helper.
        assert!(backend.set_guest_pin(PinKind::Pin4, "12ab").is_err());
        assert!(stdin_calls.borrow().is_empty());

        // Valid Guest PIN piped over stdin.
        backend.set_guest_pin(PinKind::Pin4, "4821").expect("set pin");
        backend.clear_guest_pin().expect("clear pin");
        backend.set_guest_enabled(true).expect("enable guest");
        backend.set_guest_enabled(false).expect("disable guest");
        backend.add_bonus_time("guest", 15).expect("bonus");
        backend.reset_usage("guest").expect("reset");

        // Reject root or traversal usernames.
        assert!(backend.save_restrictions("root", &AccountRestrictions::default()).is_err());
        assert!(backend.save_restrictions("../etc", &AccountRestrictions::default()).is_err());
        assert!(backend.add_bonus_time("root", 15).is_err());
        assert!(backend.reset_usage("root").is_err());

        // Save restrictions and reload from disk.
        let policy = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["steam".to_owned()],
            ..Default::default()
        };
        backend.save_restrictions("guest", &policy).expect("save");
        assert_eq!(backend.load_restrictions("guest"), policy.sanitized());

        assert_eq!(
            *plain_calls.borrow(),
            vec![
                vec!["pin-clear", "guest"],
                vec!["enable-guest"],
                vec!["disable-guest"],
                vec!["add-bonus-time", "guest", "15"],
                vec!["reset-usage", "guest"],
            ]
        );
        assert_eq!(stdin_calls.borrow()[0].0, vec!["pin-set", "guest", "pin4"]);
        assert_eq!(stdin_calls.borrow()[0].1, "4821\n");
        assert_eq!(stdin_calls.borrow()[1].0, vec!["set-restrictions", "guest"]);
        assert!(stdin_calls.borrow()[1].1.contains("blocked_apps = [\"steam\"]"));
    }
}
