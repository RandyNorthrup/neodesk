// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Local user accounts backend for `Settings → Users & accounts`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::settings::controls::{Res, SettingError};

const PASSWD_PATH: &str = "/etc/passwd";
const GROUP_PATH: &str = "/etc/group";
const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65534;

/// A local human user account on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalUser {
    /// UNIX login name (`"randy"`).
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
}

/// Production backend reading `/etc/passwd` and `/etc/group`.
pub struct SystemUsersBackend {
    passwd_path: std::path::PathBuf,
    group_path: std::path::PathBuf,
    current_username: String,
}

impl Default for SystemUsersBackend {
    fn default() -> Self {
        let current_username = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
        Self::new(Path::new(PASSWD_PATH), Path::new(GROUP_PATH), current_username)
    }
}

impl SystemUsersBackend {
    /// Construct a backend pointing at `passwd_path` and `group_path` (injectable for tests).
    #[must_use]
    pub fn new(passwd_path: &Path, group_path: &Path, current_username: String) -> Self {
        Self { passwd_path: passwd_path.to_path_buf(), group_path: group_path.to_path_buf(), current_username }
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
        users
            .iter()
            .find(|u| u.username == self.current_username)
            .or_else(|| users.first())
            .cloned()
            .ok_or_else(|| SettingError::new("no local user account found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwd_and_group_parsers_identify_human_users_and_admins() {
        let passwd = "\
root:x:0:0:root:/root:/bin/bash
daemon:x:2:2::/:/usr/bin/nologin
randy:x:1000:1000:Randy Northrup,,,:/home/randy:/bin/bash
guest:x:1001:1001::/home/guest:/bin/bash
svc:x:1002:1002:Service:/var/empty:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let groups = "wheel:x:998:randy\nusers:x:984:randy,guest\n";
        let admins = parse_admin_users(groups);
        let users = parse_passwd_users(passwd, &admins);
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].username, "randy");
        assert_eq!(users[0].display_name, "Randy Northrup");
        assert!(users[0].is_admin);
        assert_eq!(users[1].username, "guest");
        assert_eq!(users[1].display_name, "guest");
        assert!(!users[1].is_admin);
    }
}
