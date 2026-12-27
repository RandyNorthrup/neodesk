// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Wayland session discovery, local human user discovery, and `/etc/neodesk/greeter.toml` config.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// System-wide greeter configuration file.
pub const SYSTEM_CONFIG: &str = "/etc/neodesk/greeter.toml";
const PLYMOUTH_CONFIG: &str = "/etc/plymouth/plymouthd.conf";
const WAYLAND_SESSIONS_DIR: &str = "/usr/share/wayland-sessions";
const PASSWD_PATH: &str = "/etc/passwd";
const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65534;

/// Configuration loaded from `/etc/neodesk/greeter.toml` (all fields optional with safe defaults).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GreeterConfig {
    /// Active NeoDesk built-in glass theme name (`"rose-gold"`, `"obsidian"`, ...).
    pub theme: String,
    /// Optional wallpaper image path rendered behind the glass card.
    pub wallpaper: String,
    /// Preferred session name (e.g. `"NeoDesk"`).
    pub default_session: String,
    /// Explicit primary display connector name (empty = automatic: built-in panel, else largest external).
    pub primary_monitor: String,
    /// Hide the user list and show a manual username entry instead.
    pub hide_users: bool,
    /// Whether to display a 24-hour clock (`false` = 12-hour clock).
    pub clock_24h: bool,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        Self {
            theme: "slate".to_owned(),
            wallpaper: String::new(),
            default_session: "NeoDesk".to_owned(),
            primary_monitor: String::new(),
            hide_users: false,
            clock_24h: false,
        }
    }
}

/// Extract a built-in NeoDesk theme key from `plymouthd.conf` (`Theme=neodesk-<key>`).
#[must_use]
pub fn plymouth_theme_from(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Theme=")
            && let Some(key) = rest.trim().strip_prefix("neodesk-")
            && neodesk_core::theme::model::builtin(key).is_ok()
        {
            return Some(key.to_owned());
        }
    }
    None
}

impl GreeterConfig {
    /// Load config from `path`, falling back cleanly to Plymouth's active NeoDesk theme (if any)
    /// and then [`GreeterConfig::default()`] when `path` is absent or invalid.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        Self::load_with_plymouth(path, Path::new(PLYMOUTH_CONFIG))
    }

    /// Load config from `path`, falling back to `plymouth_path` (`Theme=neodesk-<key>`) when `path` is absent.
    #[must_use]
    pub fn load_with_plymouth(path: &Path, plymouth_path: &Path) -> Self {
        if let Ok(raw) = fs::read_to_string(path)
            && let Ok(cfg) = toml::from_str::<Self>(&raw)
        {
            return cfg;
        }
        let mut fallback = Self::default();
        if let Some(theme) = plymouth_theme_from(plymouth_path) {
            fallback.theme = theme;
        }
        fallback
    }

    /// Resolve the effective login wallpaper: explicit custom `wallpaper`, else the built-in NeoDesk wallpaper for
    /// `self.theme` searched across `dirs`.
    #[must_use]
    pub fn resolved_wallpaper_in(&self, dirs: &[PathBuf]) -> Option<PathBuf> {
        let trimmed = self.wallpaper.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                if neodesk_core::theme::is_builtin_theme_wallpaper(&path)
                    && let Some(themed) = neodesk_core::theme::builtin_wallpaper_in(&self.theme, dirs)
                {
                    return Some(themed);
                }
                return Some(path);
            }
        }
        neodesk_core::theme::builtin_wallpaper_in(&self.theme, dirs)
    }

    /// Resolve the effective login wallpaper using NeoDesk's standard built-in wallpaper search paths.
    #[must_use]
    pub fn resolved_wallpaper(&self) -> Option<PathBuf> {
        self.resolved_wallpaper_in(&neodesk_core::theme::builtin_wallpaper_dirs())
    }
}

/// A launchable Wayland desktop session parsed from `.desktop` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    /// Display name (`"NeoDesk"`).
    pub name: String,
    /// Parsed argv (`["neodesk-comp", "--auto"]`, `["Hyprland"]`, ...).
    pub cmd: Vec<String>,
    /// Session desktop identifier (file stem).
    pub desktop_name: String,
}

/// A local human login account parsed from `/etc/passwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAccount {
    /// UNIX login name.
    pub username: String,
    /// Human display name (falls back to `username`).
    pub display_name: String,
    /// Numeric UID.
    pub uid: u32,
}

/// Discover Wayland sessions from `/usr/share/wayland-sessions` (fallback: `NeoDesk`).
#[must_use]
pub fn discover_system_sessions() -> Vec<SessionEntry> {
    let found = discover_sessions_in(Path::new(WAYLAND_SESSIONS_DIR));
    if found.is_empty() {
        vec![SessionEntry {
            name: "NeoDesk".to_owned(),
            cmd: vec!["/usr/bin/neodesk-comp".to_owned(), "--auto".to_owned(), "--quiet".to_owned()],
            desktop_name: "neodesk".to_owned(),
        }]
    } else {
        found
    }
}

fn session_priority_rank(name: &str) -> u8 {
    if name.eq_ignore_ascii_case("neodesk") {
        0
    } else if name.eq_ignore_ascii_case("hyprland") {
        1
    } else {
        2
    }
}

/// Parse every `.desktop` file inside `dir`, skipping `Hidden=true`/`NoDisplay=true`, prioritizing NeoDesk first.
#[must_use]
pub fn discover_sessions_in(dir: &Path) -> Vec<SessionEntry> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .collect();
    paths.sort();

    let mut sessions = Vec::new();
    for path in paths {
        let Ok(raw) = fs::read_to_string(&path) else { continue };
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("wayland").to_owned();
        if let Some(entry) = parse_desktop_session(&raw, &stem) {
            sessions.push(entry);
        }
    }
    sessions.sort_by(|a, b| {
        session_priority_rank(&a.name)
            .cmp(&session_priority_rank(&b.name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    sessions
}

/// Parse a single `[Desktop Entry]` session file into a [`SessionEntry`].
#[must_use]
pub fn parse_desktop_session(content: &str, stem: &str) -> Option<SessionEntry> {
    let mut in_entry = false;
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut hidden = false;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" => name = Some(val.trim().to_owned()),
            "Exec" => exec = Some(val.trim().to_owned()),
            "Hidden" | "NoDisplay" if val.trim().eq_ignore_ascii_case("true") => hidden = true,
            _ => {}
        }
    }
    if hidden {
        return None;
    }
    let name = name.filter(|n| !n.is_empty())?;
    let cmd = split_exec(&exec?)?;
    Some(SessionEntry { name, cmd, desktop_name: stem.to_owned() })
}

/// Split a desktop `Exec=` string into an argv vector without invoking a shell, stripping `%` field codes.
#[must_use]
pub fn split_exec(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = exec.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == '\\' && q == '"' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                if cur.starts_with('%') {
                    cur.clear();
                } else {
                    args.push(std::mem::take(&mut cur));
                }
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() && !cur.starts_with('%') {
        args.push(cur);
    }
    if args.is_empty() { None } else { Some(args) }
}

/// Discover interactive local human accounts from `/etc/passwd`.
#[must_use]
pub fn discover_system_users() -> Vec<UserAccount> {
    fs::read_to_string(PASSWD_PATH).map_or_else(|_| Vec::new(), |raw| parse_passwd_users(&raw))
}

/// Parse `/etc/passwd` text into interactive human accounts (`UID >= 1000`, excluding `nobody` and nologin).
#[must_use]
pub fn parse_passwd_users(passwd: &str) -> Vec<UserAccount> {
    let mut users = Vec::new();
    for line in passwd.lines() {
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
        if username.is_empty() {
            continue;
        }
        let gecos = parts[4].split(',').next().unwrap_or("").trim();
        let display_name = if gecos.is_empty() { username.clone() } else { gecos.to_owned() };
        users.push(UserAccount { username, display_name, uid });
    }
    users.sort_by_key(|u| u.uid);
    users
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_skip_hidden_and_prioritize_neodesk() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("sway.desktop"), "[Desktop Entry]\nName=Sway\nExec=sway\nType=Application\n")
            .expect("sway");
        fs::write(
            dir.path().join("hyprland.desktop"),
            "[Desktop Entry]\nName=Hyprland\nExec=start-hyprland --flag %u\nType=Application\n",
        )
        .expect("hypr");
        fs::write(
            dir.path().join("neodesk.desktop"),
            "[Desktop Entry]\nName=NeoDesk\nExec=neodesk-comp --auto\nType=Application\n",
        )
        .expect("neodesk");
        fs::write(dir.path().join("hidden.desktop"), "[Desktop Entry]\nName=Hidden\nExec=bad\nHidden=true\n")
            .expect("hidden");

        let sessions = discover_sessions_in(dir.path());
        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0].name, "NeoDesk");
        assert_eq!(sessions[0].cmd, vec!["neodesk-comp", "--auto"]);
        assert_eq!(sessions[1].name, "Hyprland");
        assert_eq!(sessions[1].cmd, vec!["start-hyprland", "--flag"]);
        assert_eq!(sessions[2].name, "Sway");
    }

    #[test]
    fn missing_greeter_toml_inherits_active_plymouth_theme() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("greeter.toml");
        let ply = dir.path().join("plymouthd.conf");
        fs::write(&ply, "[Daemon]\nTheme=neodesk-rose-gold\nShowDelay=0\n").expect("plymouth");
        let cfg = GreeterConfig::load_with_plymouth(&missing, &ply);
        assert_eq!(cfg.theme, "rose-gold");

        // Explicit greeter.toml always overrides Plymouth fallback.
        fs::write(&missing, "theme = \"powder-blue\"\n").expect("greeter");
        let explicit = GreeterConfig::load_with_plymouth(&missing, &ply);
        assert_eq!(explicit.theme, "powder-blue");
    }

    #[test]
    fn passwd_skips_system_and_nologin_accounts() {
        let raw = "\
root:x:0:0:root:/root:/bin/bash
greeter:x:968:968:greetd:/var/lib/greetd:/usr/bin/nologin
alice:x:1000:1000:Alice Smith,,,:/home/alice:/bin/bash
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let users = parse_passwd_users(raw);
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].username, "alice");
        assert_eq!(users[0].display_name, "Alice Smith");
    }

    #[test]
    fn greeter_wallpaper_switches_with_theme_unless_custom_is_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rose = dir.path().join("neodesk-rose-gold.png");
        let sand = dir.path().join("neodesk-sand.png");
        let custom = dir.path().join("custom.png");
        for path in [&rose, &sand, &custom] {
            fs::write(path, b"png").expect("write");
        }
        let dirs = vec![dir.path().to_path_buf()];

        let mut cfg = GreeterConfig { theme: "rose-gold".to_owned(), wallpaper: String::new(), ..Default::default() };
        assert_eq!(cfg.resolved_wallpaper_in(&dirs), Some(rose.clone()));

        cfg.theme = "sand".to_owned();
        assert_eq!(cfg.resolved_wallpaper_in(&dirs), Some(sand.clone()));

        cfg.wallpaper = rose.display().to_string();
        assert_eq!(cfg.resolved_wallpaper_in(&dirs), Some(sand), "built-in wallpaper tracks active theme");

        cfg.wallpaper = custom.display().to_string();
        assert_eq!(cfg.resolved_wallpaper_in(&dirs), Some(custom), "custom wallpaper is never overridden");
    }
}
