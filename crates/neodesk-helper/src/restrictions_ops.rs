// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged OS-level enforcement backend for Admin Account Restrictions (`H283`).
//!
//! Manages per-account policies for `guest` and Standard (non-`wheel`) accounts stored at
//! `/etc/neodesk/restrictions/<username>.toml` and daily screen-time counters stored at
//! `/var/lib/neodesk/usage/<username>.toml`.
//!
//! Administrator (`root` and `wheel` group) accounts are strictly refused and never restricted.
//!
//! Subcommands wired into `neodesk-helper`:
//! - `set-restrictions <username>` — parse/validate stdin `TOML` (<= 64 KiB), write atomically `0644`, and enforce
//! - `clear-restrictions <username>` — remove policy file and re-enforce all remaining accounts
//! - `enable-guest` / `disable-guest` — provision/unlock or lock/remove the ephemeral `guest` account
//! - `reset-guest-home` — safely wipe (including dotfiles) and re-seed `/home/guest` from `/etc/skel`
//! - `add-bonus-time <username> <minutes>` — grant 1..=240 bonus minutes for today
//! - `reset-usage <username>` — reset today's `used_minutes` and `session_minutes` to 0
//! - `enforce-restrictions` — idempotently regenerate `nftables`, Polkit, profile, `udev`, `WirePlumber`, and ACLs
//! - `enforce-time` — 60-second screen-time accounting, 5-min/1-min warnings, and session termination
//! - `check-time [username]` — PAM account check enforcing schedule, daily, and session screen-time limits
//! - `restrictions-proxy` — pure-Rust multi-threaded per-UID HTTP/HTTPS `CONNECT` domain filter on `127.0.0.1:3129`

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use neodesk_core::restrictions::{
    AccountRestrictions, AppRestrictionMode, RESTRICTIONS_PROXY_PORT, SYSTEM_RESTRICTIONS_DIR, TimeAccessDecision,
    UsageRecord, WebRestrictionMode, current_local_clock, is_valid_restricted_username, policy_path,
    sanitize_policy_path, usage_path,
};
use rustix::fs::{
    AtFlags, FileType, FlockOperation, Gid, Mode, OFlags, Stat, Uid, chownat, fchmod, fchown, flock, fstat, mkdirat,
    open, openat, symlinkat,
};

use crate::{Environment, HelperError, SYSTEMCTL};

const MAX_POLICY_STDIN_BYTES: u64 = 65_536;
const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65_534;
const MAX_BONUS_MINUTES: u32 = 240;
const MAX_PROXY_HEADER_BYTES: usize = 16_384;
const MAX_PROXY_CONCURRENT_CONNS: usize = 128;
const MAX_CONNS_PER_UID: usize = 32;
const PROXY_IO_TIMEOUT: Duration = Duration::from_secs(15);
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PROXY_TUNNEL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

const POLKIT_RULES_FILE: &str = "55-neodesk-restrictions.rules";
const UDEV_RULES_FILE: &str = "85-neodesk-restrictions.rules";
const WIREPLUMBER_DROPIN_FILE: &str = "90-neodesk-restrictions.conf";
const PROFILE_SCRIPT_FILE: &str = "neodesk-restrictions.sh";
const GUEST_TMPFILES_FILE: &str = "neodesk-guest.conf";
const GUEST_RESET_SERVICE: &str = "neodesk-guest-reset.service";

const SETFACL: &str = "/usr/bin/setfacl";
const UDEVADM: &str = "/usr/bin/udevadm";
const NFT: &str = "/usr/bin/nft";
const LOGINCTL: &str = "/usr/bin/loginctl";
const USERADD: &str = "/usr/bin/useradd";
const USERMOD: &str = "/usr/bin/usermod";
const USERDEL: &str = "/usr/bin/userdel";
const PASSWD: &str = "/usr/bin/passwd";
const NOTIFY_SEND: &str = "/usr/bin/notify-send";

static ATOMIC_TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Critical OS directories that must never receive restrictive user ACLs.
const PROTECTED_ACL_PATHS: &[&str] = &[
    "/", "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/root", "/run", "/sbin", "/sys", "/tmp", "/usr",
    "/var",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct PasswdEntry {
    username: String,
    uid: u32,
    gid: u32,
    home: PathBuf,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct AclState {
    paths: BTreeSet<String>,
    ancestor_paths: BTreeSet<String>,
    allowed_dirs: BTreeSet<String>,
    read_only_dirs: BTreeSet<String>,
    camera_blocked: bool,
}

/// Parsed HTTP or HTTPS `CONNECT` request received by `restrictions-proxy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyRequest {
    /// `CONNECT host:port HTTP/1.x` tunneling request.
    Connect {
        /// Target host (normalized lowercase, brackets stripped for IPv6).
        host: String,
        /// Target TCP port.
        port: u16,
    },
    /// Plain HTTP request (`GET http://host/path HTTP/1.1`, etc.).
    Http {
        /// HTTP method (`GET`, `POST`, etc.).
        method: String,
        /// Target host (normalized lowercase).
        host: String,
        /// Target TCP port.
        port: u16,
        /// Rewritten origin-form path + query (e.g. `/index.html?a=1`).
        origin_target: String,
        /// HTTP version (`HTTP/1.1` or `HTTP/1.0`).
        version: String,
        /// Sanitized headers ready for upstream forwarding (with `Connection: close`).
        headers: Vec<(String, String)>,
    },
}

// ---------------------------------------------------------------------------
// Passwd / wheel group / atomic file helpers
// ---------------------------------------------------------------------------

fn load_passwd_entries(passwd_file: &Path) -> Vec<PasswdEntry> {
    let Ok(text) = fs::read_to_string(passwd_file) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for line in text.lines() {
        let mut parts = line.split(':');
        let Some(name) = parts.next() else { continue };
        let _pw = parts.next();
        let Some(uid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(gid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let _gecos = parts.next();
        let Some(home) = parts.next() else { continue };
        entries.push(PasswdEntry { username: name.to_owned(), uid, gid, home: PathBuf::from(home) });
    }
    entries
}

fn find_passwd_by_name(passwd_file: &Path, username: &str) -> Option<PasswdEntry> {
    load_passwd_entries(passwd_file).into_iter().find(|e| e.username == username)
}

fn find_passwd_by_uid(passwd_file: &Path, uid: u32) -> Option<PasswdEntry> {
    load_passwd_entries(passwd_file).into_iter().find(|e| e.uid == uid)
}

/// Return `true` if `username` is `root`, UID `0`, or belongs to the `wheel` or `sudo` administrator group
/// (either as a supplementary member in `/etc/group` or via primary GID in `/etc/passwd`).
pub(crate) fn is_admin_or_wheel(group_file: &Path, passwd_file: &Path, username: &str) -> Result<bool, HelperError> {
    if username == "root" {
        return Ok(true);
    }
    let group_text = fs::read_to_string(group_file)
        .map_err(|err| HelperError::Failed(format!("cannot read {}: {err}", group_file.display())))?;
    let mut admin_gids: Vec<u32> = Vec::new();
    for line in group_text.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 4 && matches!(parts[0], "wheel" | "sudo") {
            if let Ok(gid) = parts[2].parse::<u32>() {
                admin_gids.push(gid);
            }
            if parts[3].split(',').any(|member| member.trim() == username) {
                return Ok(true);
            }
        }
    }
    if let Some(entry) = find_passwd_by_name(passwd_file, username)
        && (entry.uid == 0 || admin_gids.contains(&entry.gid))
    {
        return Ok(true);
    }
    Ok(false)
}

fn ensure_restrictable_user(username: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    if username == "root" || !is_valid_restricted_username(username) {
        return Err(HelperError::Refused(format!("invalid or protected username {username:?}")));
    }
    if is_admin_or_wheel(&env.group_file, &env.passwd_file, username)? {
        return Err(HelperError::Refused(format!(
            "cannot apply restrictions to administrator account {username:?} (wheel group)"
        )));
    }
    if let Some(entry) = find_passwd_by_name(&env.passwd_file, username)
        && (entry.uid < MIN_HUMAN_UID || entry.uid == NOBODY_UID)
    {
        return Err(HelperError::Refused(format!("cannot apply restrictions to system account {username:?}")));
    }
    Ok(())
}

fn write_atomic_0644(path: &Path, content: &str) -> Result<(), HelperError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let fname = path.file_name().map_or_else(|| "tmp".to_owned(), |n| n.to_string_lossy().into_owned());
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{fname}.neodesk-tmp-{}-{seq}", std::process::id()));
    let fd = open(
        &tmp,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(io::Error::from)?;
    let mut file = fs::File::from(fd);
    let write_res = (|| -> io::Result<()> {
        file.write_all(content.as_bytes())?;
        fchmod(&file, Mode::from_raw_mode(0o644)).map_err(io::Error::from)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(HelperError::from(err));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(HelperError::from(err));
    }
    Ok(())
}

fn ensure_dir_0755(dir: &Path) -> Result<(), HelperError> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn acquire_usage_lock(usage_dir: &Path, username: &str) -> Result<fs::File, HelperError> {
    if !is_valid_restricted_username(username) {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    }
    fs::create_dir_all(usage_dir)?;
    let lock_path = usage_dir.join(format!(".{username}.lock"));
    let fd =
        open(&lock_path, OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)
            .map_err(io::Error::from)?;
    let file = fs::File::from(fd);
    flock(&file, FlockOperation::LockExclusive).map_err(io::Error::from)?;
    Ok(file)
}

fn warn_restriction(subsystem: &str, msg: &str) {
    let _ = writeln!(io::stderr(), "neodesk-helper: restrictions ({subsystem}) warning: {msg}");
}

fn current_effective_uid() -> u32 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let rest = s.lines().find_map(|line| line.strip_prefix("Uid:"))?;
            let mut cols = rest.split_whitespace();
            let real = cols.next();
            cols.next().or(real).and_then(|num| num.parse::<u32>().ok())
        })
        .unwrap_or(0)
}

/// Walk `path` component-by-component from `/` using `openat` with `O_NOFOLLOW`, rejecting any
/// symbolic link in any intermediate directory or at the final leaf component.
fn open_no_symlink_abs_fd(path: &Path) -> Option<(OwnedFd, Stat)> {
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::RootDir => has_root = true,
            Component::Normal(seg) => parts.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    if !has_root {
        return None;
    }
    let mut cur = open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).ok()?;
    let Some((leaf, dirs)) = parts.split_last() else {
        let st = fstat(&cur).ok()?;
        return Some((cur, st));
    };
    for seg in dirs {
        let next =
            openat(&cur, *seg, OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
                .ok()?;
        let st = fstat(&next).ok()?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
            return None;
        }
        cur = next;
    }
    let leaf_fd = openat(&cur, *leaf, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).ok()?;
    let st = fstat(&leaf_fd).ok()?;
    if FileType::from_raw_mode(st.st_mode) == FileType::Symlink {
        return None;
    }
    Some((leaf_fd, st))
}

fn verify_no_symlink_abs(path: &Path) -> Option<Stat> {
    open_no_symlink_abs_fd(path).map(|(_, st)| st)
}

fn remove_if_exists(path: &Path) -> Result<(), HelperError> {
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn run_with_stdin(program: &str, args: &[&str], input: &[u8]) -> Result<i32, HelperError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| HelperError::Failed(format!("failed to start {program}: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    let out =
        child.wait_with_output().map_err(|err| HelperError::Failed(format!("failed waiting on {program}: {err}")))?;
    Ok(out.status.code().unwrap_or(1))
}

fn read_policy_stdin(env: &mut Environment<'_>) -> Result<String, HelperError> {
    let raw = if let Some(preset) = env.pin_stdin.take() {
        preset
    } else {
        let mut buf = String::new();
        io::stdin().take(MAX_POLICY_STDIN_BYTES + 1).read_to_string(&mut buf)?;
        buf
    };
    if raw.len() as u64 > MAX_POLICY_STDIN_BYTES {
        return Err(HelperError::Refused(format!(
            "restriction policy exceeds maximum allowed size ({MAX_POLICY_STDIN_BYTES} bytes)"
        )));
    }
    Ok(raw)
}

// ---------------------------------------------------------------------------
// Strict TOML parser & canonical renderer for AccountRestrictions & UsageRecord
// ---------------------------------------------------------------------------

fn escape_toml_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_toml_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&escape_toml_string(item));
    }
    out.push(']');
    out
}

/// Serialize `AccountRestrictions` to canonical `TOML` compatible with `AccountRestrictions::load_from`.
#[must_use]
pub(crate) fn render_policy_toml(policy: &AccountRestrictions) -> String {
    let mut out = String::from("# Managed by NeoDesk OS Account Restrictions (H283).\n");
    let _ = writeln!(out, "enabled = {}", policy.enabled);
    let _ = writeln!(out, "app_mode = {}", escape_toml_string(policy.app_mode.as_str()));
    let _ = writeln!(out, "allowed_apps = {}", render_toml_string_array(&policy.allowed_apps));
    let _ = writeln!(out, "blocked_apps = {}", render_toml_string_array(&policy.blocked_apps));
    let _ = writeln!(out, "web_mode = {}", escape_toml_string(policy.web_mode.as_str()));
    let _ = writeln!(out, "allowed_domains = {}", render_toml_string_array(&policy.allowed_domains));
    let _ = writeln!(out, "blocked_domains = {}", render_toml_string_array(&policy.blocked_domains));
    out.push_str("\n[hardware]\n");
    let _ = writeln!(out, "allow_usb_storage = {}", policy.hardware.allow_usb_storage);
    let _ = writeln!(out, "allow_camera = {}", policy.hardware.allow_camera);
    let _ = writeln!(out, "allow_microphone = {}", policy.hardware.allow_microphone);
    let _ = writeln!(out, "allow_bluetooth = {}", policy.hardware.allow_bluetooth);
    let _ = writeln!(out, "allow_printers = {}", policy.hardware.allow_printers);
    out.push_str("\n[files]\n");
    let _ = writeln!(out, "allow_external_drives = {}", policy.files.allow_external_drives);
    let _ = writeln!(out, "read_only_files = {}", policy.files.read_only_files);
    let _ = writeln!(out, "blocked_paths = {}", render_toml_string_array(&policy.files.blocked_paths));
    let _ = writeln!(out, "allowed_paths = {}", render_toml_string_array(&policy.files.allowed_paths));
    out.push_str("\n[time]\n");
    let _ = writeln!(out, "daily_limit_minutes = {}", policy.time.daily_limit_minutes);
    let _ = writeln!(out, "session_limit_minutes = {}", policy.time.session_limit_minutes);
    let _ = writeln!(out, "schedule_enabled = {}", policy.time.schedule_enabled);
    let _ = writeln!(out, "start_hour = {}", policy.time.start_hour);
    let _ = writeln!(out, "end_hour = {}", policy.time.end_hour);
    let _ = writeln!(out, "allowed_days = {}", render_toml_string_array(&policy.time.allowed_days));
    out
}

/// Serialize `UsageRecord` to canonical `TOML` compatible with `UsageRecord::load_from`.
#[must_use]
pub(crate) fn render_usage_toml(usage: &UsageRecord) -> String {
    let mut out = String::from("# Managed by NeoDesk OS Account Screen-Time Enforcement (H283).\n");
    let _ = writeln!(out, "date = {}", escape_toml_string(&usage.date));
    let _ = writeln!(out, "used_minutes = {}", usage.used_minutes);
    let _ = writeln!(out, "bonus_minutes = {}", usage.bonus_minutes);
    let _ = writeln!(out, "session_minutes = {}", usage.session_minutes);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TomlVal {
    Bool(bool),
    Int(u64),
    Str(String),
    Array(Vec<String>),
    InlineTable(Vec<(String, TomlVal)>),
}

struct TomlCursor<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> TomlCursor<'a> {
    fn new(input: &'a str) -> Self {
        let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self { src: stripped.as_bytes(), pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws_inline(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                self.pos += 1;
            }
            if self.peek() == Some(b'#') {
                while let Some(b) = self.bump() {
                    if b == b'\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn skip_line_tail(&mut self) -> Result<(), String> {
        self.skip_ws_inline();
        if self.peek() == Some(b'#') {
            while let Some(b) = self.bump() {
                if b == b'\n' {
                    return Ok(());
                }
            }
            return Ok(());
        }
        match self.peek() {
            None => Ok(()),
            Some(b'\n') => {
                self.pos += 1;
                Ok(())
            }
            Some(b'\r') => {
                self.pos += 1;
                if self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
                Ok(())
            }
            Some(other) => Err(format!("unexpected trailing character '{}' at byte {}", char::from(other), self.pos)),
        }
    }

    fn parse_bare_key(&mut self) -> Result<String, String> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-')) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!("expected TOML key at byte {}", self.pos));
        }
        std::str::from_utf8(&self.src[start..self.pos])
            .map(str::to_owned)
            .map_err(|_| "invalid UTF-8 in key".to_owned())
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, String> {
        let mut parts = vec![self.parse_bare_key()?];
        loop {
            self.skip_ws_inline();
            if self.peek() == Some(b'.') {
                self.pos += 1;
                self.skip_ws_inline();
                parts.push(self.parse_bare_key()?);
            } else {
                break;
            }
        }
        Ok(parts)
    }

    fn parse_unicode_escape(&mut self, digits: usize) -> Result<char, String> {
        if self.pos + digits > self.src.len() {
            return Err("truncated unicode escape in TOML string".to_owned());
        }
        let hex = std::str::from_utf8(&self.src[self.pos..self.pos + digits])
            .map_err(|_| "invalid UTF-8 in unicode escape".to_owned())?;
        let code = u32::from_str_radix(hex, 16).map_err(|_| format!("invalid unicode escape \\u{hex}"))?;
        self.pos += digits;
        char::from_u32(code).ok_or_else(|| format!("invalid unicode scalar U+{code:X}"))
    }

    fn parse_basic_string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'"') {
            return Err("expected '\"'".to_owned());
        }
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\n' || b == b'\r' {
                return Err("unterminated TOML string literal".to_owned());
            }
            if b == b'\\' {
                self.pos += 1;
                match self.bump() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000C}'),
                    Some(b'u') => out.push(self.parse_unicode_escape(4)?),
                    Some(b'U') => out.push(self.parse_unicode_escape(8)?),
                    other => return Err(format!("invalid escape sequence {other:?}")),
                }
                continue;
            }
            let rest = std::str::from_utf8(&self.src[self.pos..]).map_err(|_| "invalid UTF-8 in string".to_owned())?;
            let Some(ch) = rest.chars().next() else {
                return Err("unterminated TOML string".to_owned());
            };
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        Err("unterminated TOML string".to_owned())
    }

    fn parse_literal_string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'\'') {
            return Err("expected \"'\"".to_owned());
        }
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'\'' {
                let s = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| "invalid UTF-8 in literal string".to_owned())?;
                self.pos += 1;
                return Ok(s.to_owned());
            }
            if b == b'\n' || b == b'\r' {
                return Err("unterminated TOML literal string".to_owned());
            }
            self.pos += 1;
        }
        Err("unterminated TOML literal string".to_owned())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            _ => Err(format!("expected TOML string at byte {}", self.pos)),
        }
    }

    fn parse_string_array(&mut self) -> Result<Vec<String>, String> {
        if self.bump() != Some(b'[') {
            return Err("expected '['".to_owned());
        }
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(items);
            }
            items.push(self.parse_string()?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(items);
                }
                _ => return Err(format!("expected ',' or ']' in TOML array at byte {}", self.pos)),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Vec<(String, TomlVal)>, String> {
        if self.bump() != Some(b'{') {
            return Err("expected '{'".to_owned());
        }
        let mut entries = Vec::new();
        loop {
            self.skip_ws_inline();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(entries);
            }
            let key = self.parse_bare_key()?;
            self.skip_ws_inline();
            if self.bump() != Some(b'=') {
                return Err(format!("expected '=' in inline table for key {key:?}"));
            }
            self.skip_ws_inline();
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws_inline();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(entries);
                }
                _ => return Err(format!("expected ',' or '}}' in inline table at byte {}", self.pos)),
            }
        }
    }

    fn parse_value(&mut self) -> Result<TomlVal, String> {
        self.skip_ws_inline();
        match self.peek() {
            Some(b'"' | b'\'') => Ok(TomlVal::Str(self.parse_string()?)),
            Some(b'[') => Ok(TomlVal::Array(self.parse_string_array()?)),
            Some(b'{') => Ok(TomlVal::InlineTable(self.parse_inline_table()?)),
            Some(b't') if self.src[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(TomlVal::Bool(true))
            }
            Some(b'f') if self.src[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(TomlVal::Bool(false))
            }
            Some(b'0'..=b'9') => {
                let start = self.pos;
                while matches!(self.peek(), Some(b'0'..=b'9' | b'_')) {
                    self.pos += 1;
                }
                let raw = std::str::from_utf8(&self.src[start..self.pos]).map_err(|_| "invalid integer".to_owned())?;
                if raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
                    return Err(format!("invalid integer literal {raw:?}"));
                }
                let digits = raw.replace('_', "");
                let num = digits.parse::<u64>().map_err(|_| format!("invalid integer {raw:?}"))?;
                Ok(TomlVal::Int(num))
            }
            _ => Err(format!("unexpected TOML value at byte {}", self.pos)),
        }
    }
}

fn expect_bool(key: &str, val: &TomlVal) -> Result<bool, String> {
    match val {
        TomlVal::Bool(b) => Ok(*b),
        _ => Err(format!("key {key:?} expects a boolean")),
    }
}

fn expect_u32(key: &str, val: &TomlVal) -> Result<u32, String> {
    match val {
        TomlVal::Int(n) => u32::try_from(*n).map_err(|_| format!("key {key:?} exceeds u32 range")),
        _ => Err(format!("key {key:?} expects a non-negative integer")),
    }
}

fn expect_u8(key: &str, val: &TomlVal) -> Result<u8, String> {
    match val {
        TomlVal::Int(n) => u8::try_from(*n).map_err(|_| format!("key {key:?} exceeds u8 range")),
        _ => Err(format!("key {key:?} expects a small non-negative integer")),
    }
}

fn expect_str(key: &str, val: TomlVal) -> Result<String, String> {
    match val {
        TomlVal::Str(s) => Ok(s),
        _ => Err(format!("key {key:?} expects a string")),
    }
}

fn expect_str_array(key: &str, val: TomlVal) -> Result<Vec<String>, String> {
    match val {
        TomlVal::Array(arr) => Ok(arr),
        _ => Err(format!("key {key:?} expects an array of strings")),
    }
}

fn apply_policy_field(
    policy: &mut AccountRestrictions,
    section: Option<&str>,
    key: &str,
    val: TomlVal,
) -> Result<(), String> {
    match (section, key) {
        (None, "enabled") => policy.enabled = expect_bool(key, &val)?,
        (None, "app_mode") => {
            let s = expect_str(key, val)?;
            policy.app_mode = AppRestrictionMode::parse(&s).ok_or_else(|| format!("invalid app_mode {s:?}"))?;
        }
        (None, "allowed_apps") => policy.allowed_apps = expect_str_array(key, val)?,
        (None, "blocked_apps") => policy.blocked_apps = expect_str_array(key, val)?,
        (None, "web_mode") => {
            let s = expect_str(key, val)?;
            policy.web_mode = WebRestrictionMode::parse(&s).ok_or_else(|| format!("invalid web_mode {s:?}"))?;
        }
        (None, "allowed_domains") => policy.allowed_domains = expect_str_array(key, val)?,
        (None, "blocked_domains") => policy.blocked_domains = expect_str_array(key, val)?,
        (None, "hardware" | "files" | "time") => {
            let TomlVal::InlineTable(entries) = val else {
                return Err(format!("key {key:?} expects an inline table"));
            };
            for (sub_k, sub_v) in entries {
                apply_policy_field(policy, Some(key), &sub_k, sub_v)?;
            }
        }
        (Some("hardware"), "allow_usb_storage") => policy.hardware.allow_usb_storage = expect_bool(key, &val)?,
        (Some("hardware"), "allow_camera") => policy.hardware.allow_camera = expect_bool(key, &val)?,
        (Some("hardware"), "allow_microphone") => policy.hardware.allow_microphone = expect_bool(key, &val)?,
        (Some("hardware"), "allow_bluetooth") => policy.hardware.allow_bluetooth = expect_bool(key, &val)?,
        (Some("hardware"), "allow_printers") => policy.hardware.allow_printers = expect_bool(key, &val)?,
        (Some("files"), "allow_external_drives") => policy.files.allow_external_drives = expect_bool(key, &val)?,
        (Some("files"), "read_only_files") => policy.files.read_only_files = expect_bool(key, &val)?,
        (Some("files"), "blocked_paths") => policy.files.blocked_paths = expect_str_array(key, val)?,
        (Some("files"), "allowed_paths") => policy.files.allowed_paths = expect_str_array(key, val)?,
        (Some("time"), "daily_limit_minutes") => policy.time.daily_limit_minutes = expect_u32(key, &val)?,
        (Some("time"), "session_limit_minutes") => policy.time.session_limit_minutes = expect_u32(key, &val)?,
        (Some("time"), "schedule_enabled") => policy.time.schedule_enabled = expect_bool(key, &val)?,
        (Some("time"), "start_hour") => policy.time.start_hour = expect_u8(key, &val)?,
        (Some("time"), "end_hour") => policy.time.end_hour = expect_u8(key, &val)?,
        (Some("time"), "allowed_days") => policy.time.allowed_days = expect_str_array(key, val)?,
        (sec, k) => return Err(format!("unknown restriction policy key {sec:?}.{k:?}")),
    }
    Ok(())
}

/// Strictly parse an `AccountRestrictions` `TOML` document and return its `.sanitized()` form.
pub(crate) fn parse_policy_toml(input: &str) -> Result<AccountRestrictions, String> {
    let mut cur = TomlCursor::new(input);
    let mut policy = AccountRestrictions::default();
    let mut section: Option<String> = None;

    loop {
        cur.skip_ws_and_comments();
        let Some(b) = cur.peek() else {
            break;
        };
        if b == b'[' {
            cur.pos += 1;
            cur.skip_ws_inline();
            let sec_name = cur.parse_bare_key()?;
            cur.skip_ws_inline();
            if cur.bump() != Some(b']') {
                return Err(format!("expected ']' after table header [{sec_name}]"));
            }
            if !matches!(sec_name.as_str(), "hardware" | "files" | "time") {
                return Err(format!("unknown TOML table [{sec_name}]"));
            }
            cur.skip_line_tail()?;
            section = Some(sec_name);
            continue;
        }

        let key_path = cur.parse_key_path()?;
        cur.skip_ws_inline();
        if cur.bump() != Some(b'=') {
            return Err(format!("expected '=' after key {:?}", key_path.join(".")));
        }
        let val = cur.parse_value()?;
        cur.skip_line_tail()?;

        match key_path.as_slice() {
            [k] => apply_policy_field(&mut policy, section.as_deref(), k, val)?,
            [tbl, k] if section.is_none() => apply_policy_field(&mut policy, Some(tbl.as_str()), k, val)?,
            _ => return Err(format!("unsupported dotted key {:?}", key_path.join("."))),
        }
    }

    Ok(policy.sanitized())
}

// ---------------------------------------------------------------------------
// Policy enumeration & OS rule renderers (pure functions for unit testing)
// ---------------------------------------------------------------------------

fn collect_restricted_policies(env: &Environment<'_>) -> Vec<(String, AccountRestrictions)> {
    let Ok(entries) = fs::read_dir(&env.restrictions_dir) else {
        return Vec::new();
    };
    let mut policies = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_restricted_username(stem) {
            continue;
        }
        if is_admin_or_wheel(&env.group_file, &env.passwd_file, stem).unwrap_or(true) {
            continue;
        }
        let policy = AccountRestrictions::load_from(&env.restrictions_dir, stem).sanitized();
        policies.push((stem.to_owned(), policy));
    }
    policies.sort_by(|a, b| a.0.cmp(&b.0));
    policies
}

fn format_js_user_map(users: &[&str]) -> String {
    if users.is_empty() {
        return "{}".to_owned();
    }
    let mut out = String::from("{\n");
    for (idx, user) in users.iter().enumerate() {
        let comma = if idx + 1 < users.len() { "," } else { "" };
        let _ = writeln!(out, "    \"{user}\": true{comma}");
    }
    out.push('}');
    out
}

/// Render `/etc/polkit-1/rules.d/55-neodesk-restrictions.rules` for all active restricted accounts.
/// Returns `None` when no account has Polkit-enforced peripheral restrictions.
#[must_use]
pub(crate) fn render_polkit_rules(policies: &[(String, AccountRestrictions)]) -> Option<String> {
    let mut storage_blocked: Vec<&str> = Vec::new();
    let mut bluetooth_blocked: Vec<&str> = Vec::new();
    let mut printers_blocked: Vec<&str> = Vec::new();

    for (user, policy) in policies {
        if !policy.enabled || !is_valid_restricted_username(user) {
            continue;
        }
        if !policy.hardware.allow_usb_storage || !policy.files.allow_external_drives {
            storage_blocked.push(user.as_str());
        }
        if !policy.hardware.allow_bluetooth {
            bluetooth_blocked.push(user.as_str());
        }
        if !policy.hardware.allow_printers {
            printers_blocked.push(user.as_str());
        }
    }

    if storage_blocked.is_empty() && bluetooth_blocked.is_empty() && printers_blocked.is_empty() {
        return None;
    }

    let storage_map = format_js_user_map(&storage_blocked);
    let bluetooth_map = format_js_user_map(&bluetooth_blocked);
    let printers_map = format_js_user_map(&printers_blocked);

    Some(format!(
        "// Managed by NeoDesk OS Account Restrictions (H283). Do not edit manually.\n\
         // Shared with 50-neodesk-trusted.rules so storage-restricted accounts never receive\n\
         // prompt-free udisks2 mount privileges.\n\
         polkit._neodeskStorageBlocked = {storage_map};\n\n\
         polkit.addRule(function(action, subject) {{\n\
             if (!subject || !subject.user || subject.isInGroup(\"wheel\")) {{\n\
                 return;\n\
             }}\n\
             var user = subject.user;\n\
             var bluetoothBlocked = {bluetooth_map};\n\
             var printersBlocked = {printers_map};\n\
             if (polkit._neodeskStorageBlocked[user] && action.id.indexOf(\"org.freedesktop.udisks2.\") === 0) {{\n\
                 return polkit.Result.NO;\n\
             }}\n\
             if (bluetoothBlocked[user] && action.id.indexOf(\"org.bluez.\") === 0) {{\n\
                 return polkit.Result.NO;\n\
             }}\n\
             if (printersBlocked[user] && (action.id.indexOf(\"org.opensuse.cupspkhelper.\") === 0 || action.id.indexOf(\"org.freedesktop.cups.\") === 0)) {{\n\
                 return polkit.Result.NO;\n\
             }}\n\
         }});\n"
    ))
}

/// Render `/etc/udev/rules.d/85-neodesk-restrictions.rules` blocking `/dev/video*` via explicit
/// POSIX ACLs while removing `uaccess` so VT switches cannot restore camera access to blocked users.
/// Returns `None` when no account blocks camera access.
#[must_use]
pub(crate) fn render_udev_rules(policies: &[(String, AccountRestrictions)], human_users: &[String]) -> Option<String> {
    let blocked: BTreeSet<&str> = policies
        .iter()
        .filter(|(user, p)| p.enabled && !p.hardware.allow_camera && is_valid_restricted_username(user))
        .map(|(user, _)| user.as_str())
        .collect();
    if blocked.is_empty() {
        return None;
    }

    let allowed: BTreeSet<&str> = human_users
        .iter()
        .map(String::as_str)
        .filter(|user| is_valid_restricted_username(user) && !blocked.contains(user))
        .collect();

    let mut acl_specs = Vec::with_capacity(1 + allowed.len() + blocked.len());
    acl_specs.push("g:wheel:rw-".to_owned());
    for user in allowed {
        acl_specs.push(format!("u:{user}:rw-"));
    }
    for user in blocked {
        acl_specs.push(format!("u:{user}:---"));
    }
    let acl_spec = acl_specs.join(",");

    Some(format!(
        "# Managed by NeoDesk OS Account Restrictions (H283). Do not edit manually.\n\
         # Removes uaccess from V4L2 camera devices while camera blocks are active so VT switches\n\
         # cannot restore access to blocked accounts, while wheel admins and unrestricted users\n\
         # retain rw access via explicit POSIX ACLs.\n\
         SUBSYSTEM==\"video4linux\", KERNEL==\"video[0-9]*\", ACTION==\"add|change\", TAG-=\"uaccess\", MODE=\"0660\", RUN+=\"{SETFACL} -m {acl_spec} %N\"\n"
    ))
}

/// Render a per-user root-owned `WirePlumber` drop-in (`90-neodesk-restrictions.conf`) disabling
/// audio capture sources (and optionally camera nodes) for that restricted user only.
#[must_use]
pub(crate) fn render_wireplumber_user_conf(policy: &AccountRestrictions) -> Option<String> {
    if !policy.enabled || (policy.hardware.allow_microphone && policy.hardware.allow_camera) {
        return None;
    }
    let mut out = String::from("# Managed by NeoDesk OS Account Restrictions (H283). Do not edit manually.\n");
    if !policy.hardware.allow_microphone {
        out.push_str(
            "monitor.alsa.rules = [\n\
             \x20 {\n\
             \x20   matches = [\n\
             \x20     { media.class = \"Audio/Source\" }\n\
             \x20     { media.class = \"Audio/Source/Virtual\" }\n\
             \x20     { node.name = \"~alsa_input\\\\..*\" }\n\
             \x20   ]\n\
             \x20   actions = {\n\
             \x20     update-props = {\n\
             \x20       node.disabled = true\n\
             \x20     }\n\
             \x20   }\n\
             \x20 }\n\
             ]\n\
             monitor.bluez.rules = [\n\
             \x20 {\n\
             \x20   matches = [\n\
             \x20     { media.class = \"Audio/Source\" }\n\
             \x20     { node.name = \"~bluez_input\\\\..*\" }\n\
             \x20   ]\n\
             \x20   actions = {\n\
             \x20     update-props = {\n\
             \x20       node.disabled = true\n\
             \x20     }\n\
             \x20   }\n\
             \x20 }\n\
             ]\n",
        );
    }
    if !policy.hardware.allow_camera {
        out.push_str(
            "monitor.v4l2.rules = [\n\
             \x20 {\n\
             \x20   matches = [\n\
             \x20     { node.name = \"~v4l2_input\\\\..*\" }\n\
             \x20   ]\n\
             \x20   actions = {\n\
             \x20     update-props = {\n\
             \x20       node.disabled = true\n\
             \x20     }\n\
             \x20   }\n\
             \x20 }\n\
             ]\n\
             monitor.libcamera.rules = [\n\
             \x20 {\n\
             \x20   matches = [\n\
             \x20     { node.name = \"~libcamera_input\\\\..*\" }\n\
             \x20   ]\n\
             \x20   actions = {\n\
             \x20     update-props = {\n\
             \x20       node.disabled = true\n\
             \x20     }\n\
             \x20   }\n\
             \x20 }\n\
             ]\n",
        );
    }
    Some(out)
}

/// Render the root-owned `systemd` drop-in for `user@<uid>.service.d/90-neodesk-restrictions.conf`
/// pointing `WirePlumber` at `/var/lib/neodesk/wireplumber/<uid>`.
#[must_use]
pub(crate) fn render_wireplumber_systemd_dropin(uid_config_dir: &Path) -> String {
    format!("[Service]\nEnvironment=WIREPLUMBER_CONFIG_DIR={}\n", uid_config_dir.display())
}

/// Render an atomic `nft -f -` script for table `inet neodesk_restrictions`.
/// Enforces full egress confinement for filtered UIDs (permitting only loopback proxy + loopback DNS
/// stub) and cleanly tears down the table when `restricted_uids` is empty.
#[must_use]
pub(crate) fn render_nftables_ruleset(restricted_uids: &[u32]) -> String {
    let mut uids: Vec<u32> =
        restricted_uids.iter().copied().filter(|&u| u >= MIN_HUMAN_UID && u != NOBODY_UID).collect();
    uids.sort_unstable();
    uids.dedup();

    let mut out = String::from("destroy table inet neodesk_restrictions\n");
    if uids.is_empty() {
        return out;
    }
    let uid_set = uids.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    out.push_str("\ntable inet neodesk_restrictions {\n");
    out.push_str("    chain output {\n");
    out.push_str("        type filter hook output priority 0; policy accept;\n");
    let _ = writeln!(
        out,
        "        meta skuid {{ {uid_set} }} oifname \"lo\" ip daddr 127.0.0.1 tcp dport {RESTRICTIONS_PROXY_PORT} accept"
    );
    let _ = writeln!(
        out,
        "        meta skuid {{ {uid_set} }} oifname \"lo\" meta l4proto {{ tcp, udp }} th dport 53 accept"
    );
    let _ = writeln!(out, "        meta skuid {{ {uid_set} }} reject with icmpx type admin-prohibited");
    out.push_str("    }\n}\n");
    out
}

/// Render `/etc/profile.d/neodesk-restrictions.sh` (identical to `data/os/profile/neodesk-restrictions.sh`).
#[must_use]
pub(crate) fn render_profile_script() -> String {
    format!(
        "# Copyright (c) 2026 Randy Northrup\n\
         # SPDX-License-Identifier: MIT\n\
         # Managed by NeoDesk OS Account Restrictions (H283).\n\
         # Routes HTTP/HTTPS traffic through the local per-UID domain filter proxy\n\
         # (127.0.0.1:{RESTRICTIONS_PROXY_PORT}) ONLY when the current non-root user has web filtering active.\n\n\
         __neodesk_restrictions_apply_proxy() {{\n\
         \x20   [ \"$(id -u 2>/dev/null || echo 0)\" -eq 0 ] && return 0\n\
         \x20   _nd_user=\"$(id -un 2>/dev/null || printf '%s' \"${{USER:-}}\")\"\n\
         \x20   [ -n \"$_nd_user\" ] || return 0\n\
         \x20   _nd_policy=\"{SYSTEM_RESTRICTIONS_DIR}/${{_nd_user}}.toml\"\n\
         \x20   [ -r \"$_nd_policy\" ] || return 0\n\n\
         \x20   if grep -Eq '^[[:space:]]*enabled[[:space:]]*=[[:space:]]*true([[:space:]]*(#.*)?)?$' \"$_nd_policy\" \\\n\
         \x20       && grep -Eq '^[[:space:]]*web_mode[[:space:]]*=[[:space:]]*\"(allowlist|blocklist|block_all)\"([[:space:]]*(#.*)?)?$' \"$_nd_policy\"; then\n\
         \x20       export HTTP_PROXY=\"http://127.0.0.1:{RESTRICTIONS_PROXY_PORT}\"\n\
         \x20       export HTTPS_PROXY=\"http://127.0.0.1:{RESTRICTIONS_PROXY_PORT}\"\n\
         \x20       export http_proxy=\"http://127.0.0.1:{RESTRICTIONS_PROXY_PORT}\"\n\
         \x20       export https_proxy=\"http://127.0.0.1:{RESTRICTIONS_PROXY_PORT}\"\n\
         \x20       export NO_PROXY=\"localhost,127.0.0.1,::1\"\n\
         \x20       export no_proxy=\"localhost,127.0.0.1,::1\"\n\
         \x20   fi\n\
         \x20   unset _nd_user _nd_policy\n\
         }}\n\n\
         __neodesk_restrictions_apply_proxy\n\
         unset -f __neodesk_restrictions_apply_proxy\n"
    )
}

// ---------------------------------------------------------------------------
// ACL state persistence & device/file ACL application
// ---------------------------------------------------------------------------

fn acl_state_path(usage_dir: &Path, username: &str) -> PathBuf {
    usage_dir.join(format!(".{username}.acl-state"))
}

fn load_acl_state(usage_dir: &Path, username: &str) -> AclState {
    let mut state = AclState::default();
    let Ok(raw) = fs::read_to_string(acl_state_path(usage_dir, username)) else {
        return state;
    };
    for line in raw.lines() {
        if let Some(p) = line.strip_prefix("path:") {
            state.paths.insert(p.to_owned());
        } else if let Some(a) = line.strip_prefix("ancestor:") {
            state.ancestor_paths.insert(a.to_owned());
        } else if let Some(d) = line.strip_prefix("allowed-dir:") {
            state.allowed_dirs.insert(d.to_owned());
        } else if let Some(d) = line.strip_prefix("ro:") {
            state.read_only_dirs.insert(d.to_owned());
        } else if line == "camera:blocked" {
            state.camera_blocked = true;
        }
    }
    state
}

fn save_acl_state(usage_dir: &Path, username: &str, state: &AclState) -> Result<(), HelperError> {
    let path = acl_state_path(usage_dir, username);
    if state.paths.is_empty()
        && state.ancestor_paths.is_empty()
        && state.allowed_dirs.is_empty()
        && state.read_only_dirs.is_empty()
        && !state.camera_blocked
    {
        return remove_if_exists(&path);
    }
    let mut body = String::new();
    if state.camera_blocked {
        body.push_str("camera:blocked\n");
    }
    for p in &state.paths {
        let _ = writeln!(body, "path:{p}");
    }
    for a in &state.ancestor_paths {
        let _ = writeln!(body, "ancestor:{a}");
    }
    for d in &state.allowed_dirs {
        let _ = writeln!(body, "allowed-dir:{d}");
    }
    for d in &state.read_only_dirs {
        let _ = writeln!(body, "ro:{d}");
    }
    write_atomic_0644(&path, &body)
}

fn tracked_acl_users(usage_dir: &Path) -> BTreeSet<String> {
    let mut users = BTreeSet::new();
    let Ok(entries) = fs::read_dir(usage_dir) else {
        return users;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if let Some(rest) = name_str.strip_prefix('.').and_then(|s| s.strip_suffix(".acl-state"))
            && is_valid_restricted_username(rest)
        {
            users.insert(rest.to_owned());
        }
    }
    users
}

fn video_devices_in(dev_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dev_dir) else {
        return Vec::new();
    };
    let mut devs: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_str()?;
            let suffix = s.strip_prefix("video")?;
            (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())).then(|| e.path())
        })
        .collect();
    devs.sort();
    devs
}

/// Verify that `path_str` is a sanitized non-protected path with ZERO symlinks in any component
/// (walking from `/` with `openat(O_NOFOLLOW)`), returning its verified `Stat`.
fn verify_no_symlink_target(path_str: &str) -> Option<Stat> {
    let clean = sanitize_policy_path(path_str)?;
    if PROTECTED_ACL_PATHS.contains(&clean.as_str()) {
        return None;
    }
    verify_no_symlink_abs(Path::new(&clean))
}

/// Compute blocked ancestor directories between every `blocked_paths` entry and any strictly nested
/// `allowed_paths` entry so traverse-only (`--x`) ACLs can unlock access to the nested allowed tree.
#[must_use]
pub(crate) fn compute_ancestor_traverse_dirs(blocked_paths: &[String], allowed_paths: &[String]) -> BTreeSet<String> {
    let mut ancestors = BTreeSet::new();
    for allowed in allowed_paths {
        let allowed_p = Path::new(allowed);
        for blocked in blocked_paths {
            let blocked_p = Path::new(blocked);
            if allowed_p != blocked_p && allowed_p.starts_with(blocked_p) {
                let mut cur = allowed_p.parent();
                while let Some(dir) = cur {
                    if !dir.starts_with(blocked_p) {
                        break;
                    }
                    ancestors.insert(dir.to_string_lossy().into_owned());
                    if dir == blocked_p {
                        break;
                    }
                    cur = dir.parent();
                }
            }
        }
    }
    ancestors
}

struct PlannedUserFileAcls {
    blocked: Vec<String>,
    ancestors: Vec<String>,
    allowed: Vec<(String, bool)>,
    read_only_dirs: Vec<String>,
}

fn plan_user_active_file_acls(
    policy: &AccountRestrictions,
    entry: &PasswdEntry,
    next: &mut AclState,
) -> PlannedUserFileAcls {
    let ancestors = compute_ancestor_traverse_dirs(&policy.files.blocked_paths, &policy.files.allowed_paths);
    let mut blocked_targets = Vec::new();
    for path_str in &policy.files.blocked_paths {
        if ancestors.contains(path_str) {
            continue;
        }
        if let Some(st) = verify_no_symlink_target(path_str)
            && st.st_uid != entry.uid
        {
            next.paths.insert(path_str.clone());
            blocked_targets.push(path_str.clone());
        }
    }

    let mut ancestor_targets = Vec::new();
    for anc in ancestors {
        if let Some(st) = verify_no_symlink_target(&anc)
            && FileType::from_raw_mode(st.st_mode) == FileType::Directory
            && st.st_uid != entry.uid
        {
            next.ancestor_paths.insert(anc.clone());
            ancestor_targets.push(anc);
        }
    }

    let mut allowed_targets = Vec::new();
    for path_str in &policy.files.allowed_paths {
        if let Some(st) = verify_no_symlink_target(path_str) {
            let is_dir = FileType::from_raw_mode(st.st_mode) == FileType::Directory;
            if is_dir {
                next.allowed_dirs.insert(path_str.clone());
            } else {
                next.paths.insert(path_str.clone());
            }
            allowed_targets.push((path_str.clone(), is_dir));
        }
    }

    let mut ro_targets = Vec::new();
    if policy.files.read_only_files {
        for folder in ["Documents", "Downloads"] {
            let dir = entry.home.join(folder);
            if let Some(st) = verify_no_symlink_abs(&dir)
                && FileType::from_raw_mode(st.st_mode) == FileType::Directory
            {
                let dir_str = dir.to_string_lossy().into_owned();
                next.read_only_dirs.insert(dir_str.clone());
                ro_targets.push(dir_str);
            }
        }
    }
    PlannedUserFileAcls {
        blocked: blocked_targets,
        ancestors: ancestor_targets,
        allowed: allowed_targets,
        read_only_dirs: ro_targets,
    }
}

fn apply_planned_user_file_acls(
    username: &str,
    read_only_files: bool,
    planned: &PlannedUserFileAcls,
    env: &mut Environment<'_>,
) {
    let deny_spec = format!("u:{username}:---");
    for path_str in &planned.blocked {
        let _ = (env.run)(&[SETFACL, "-P", "-m", &deny_spec, "--", path_str]);
    }
    let traverse_spec = format!("u:{username}:--x");
    for anc in &planned.ancestors {
        let _ = (env.run)(&[SETFACL, "-P", "-m", &traverse_spec, "--", anc]);
    }
    let allow_mode = if read_only_files { "r-X" } else { "rwX" };
    let allow_dir_spec = format!("u:{username}:{allow_mode},d:u:{username}:{allow_mode}");
    let allow_file_spec = format!("u:{username}:{allow_mode}");
    for (path_str, is_dir) in &planned.allowed {
        if *is_dir {
            let _ = (env.run)(&[SETFACL, "-P", "-R", "-m", &allow_dir_spec, "--", path_str]);
        } else {
            let _ = (env.run)(&[SETFACL, "-P", "-m", &allow_file_spec, "--", path_str]);
        }
    }
    let ro_spec = format!("u::r-X,u:{username}:r-X");
    for dir_str in &planned.read_only_dirs {
        let _ = (env.run)(&[SETFACL, "-P", "-R", "-m", &ro_spec, "--", dir_str]);
    }
}

fn cleanup_stale_user_acls(username: &str, prev: &AclState, next: &AclState, env: &mut Environment<'_>) {
    let remove_spec = format!("u:{username}");
    let remove_dir_spec = format!("u:{username},d:u:{username}");

    for stale in prev.paths.difference(&next.paths) {
        if !next.ancestor_paths.contains(stale)
            && !next.allowed_dirs.contains(stale)
            && verify_no_symlink_target(stale).is_some()
        {
            let _ = (env.run)(&[SETFACL, "-P", "-x", &remove_spec, "--", stale]);
        }
    }
    for stale_anc in prev.ancestor_paths.difference(&next.ancestor_paths) {
        if !next.paths.contains(stale_anc)
            && !next.allowed_dirs.contains(stale_anc)
            && verify_no_symlink_target(stale_anc).is_some()
        {
            let _ = (env.run)(&[SETFACL, "-P", "-x", &remove_spec, "--", stale_anc]);
        }
    }
    for stale_allowed in prev.allowed_dirs.difference(&next.allowed_dirs) {
        if let Some(st) = verify_no_symlink_target(stale_allowed)
            && FileType::from_raw_mode(st.st_mode) == FileType::Directory
        {
            let _ = (env.run)(&[SETFACL, "-P", "-R", "-x", &remove_dir_spec, "--", stale_allowed]);
        }
    }
    for stale_ro in prev.read_only_dirs.difference(&next.read_only_dirs) {
        if let Some(st) = verify_no_symlink_abs(Path::new(stale_ro))
            && FileType::from_raw_mode(st.st_mode) == FileType::Directory
        {
            let _ = (env.run)(&[SETFACL, "-P", "-R", "-m", "u::rwX", "-x", &remove_spec, "--", stale_ro]);
        }
    }
}

fn apply_user_acls(
    username: &str,
    policy_map: &BTreeMap<&str, &AccountRestrictions>,
    passwd_map: &BTreeMap<String, PasswdEntry>,
    video_devs: &[PathBuf],
    env: &mut Environment<'_>,
) -> Result<bool, HelperError> {
    let is_admin = is_admin_or_wheel(&env.group_file, &env.passwd_file, username)?;
    let prev = load_acl_state(&env.usage_dir, username);
    let mut next = AclState::default();
    let active_policy = if is_admin { None } else { policy_map.get(username).copied().filter(|p| p.enabled) };
    let user_entry = passwd_map.get(username);
    let mut needs_udev_reload = false;

    // Camera /dev/video* immediate ACL enforcement / cleanup.
    let block_camera = active_policy.is_some_and(|p| !p.hardware.allow_camera);
    if block_camera && user_entry.is_some() {
        next.camera_blocked = true;
        let spec = format!("u:{username}:---");
        for dev in video_devs {
            let dev_str = dev.to_string_lossy().into_owned();
            let _ = (env.run)(&[SETFACL, "-P", "-m", &spec, "--", &dev_str]);
        }
    } else if prev.camera_blocked {
        let spec = format!("u:{username}");
        for dev in video_devs {
            let dev_str = dev.to_string_lossy().into_owned();
            let _ = (env.run)(&[SETFACL, "-P", "-x", &spec, "--", &dev_str]);
        }
        needs_udev_reload = true;
    }

    // Plan desired ACL state first, clean up stale ACLs BEFORE applying new ACLs so moving a
    // path from allowed -> blocked or narrowing `/srv/a` -> `/srv/a/b` never strips new ACLs (`M8`).
    let planned = active_policy
        .zip(user_entry)
        .map(|(policy, entry)| (policy.files.read_only_files, plan_user_active_file_acls(policy, entry, &mut next)));

    cleanup_stale_user_acls(username, &prev, &next, env);

    if let Some((read_only_files, planned_acls)) = planned {
        apply_planned_user_file_acls(username, read_only_files, &planned_acls, env);
    }

    save_acl_state(&env.usage_dir, username, &next)?;
    Ok(needs_udev_reload)
}

fn apply_camera_and_file_acls(
    policies: &[(String, AccountRestrictions)],
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &mut Environment<'_>,
) {
    let policy_map: BTreeMap<&str, &AccountRestrictions> = policies.iter().map(|(u, p)| (u.as_str(), p)).collect();
    let mut all_users: BTreeSet<String> = tracked_acl_users(&env.usage_dir);
    for (u, _) in policies {
        all_users.insert(u.clone());
    }

    let video_devs = video_devices_in(&env.dev_dir);
    let mut needs_udev_reload = false;

    for username in all_users {
        match apply_user_acls(&username, &policy_map, passwd_map, &video_devs, env) {
            Ok(reloaded) => needs_udev_reload |= reloaded,
            Err(err) => warn_restriction("acl", &format!("failed for user {username:?}: {err:?}")),
        }
    }

    if needs_udev_reload && (env.use_mock_stdin_exec || Path::new(UDEVADM).is_file()) {
        let _ = (env.run)(&[UDEVADM, "trigger", "--subsystem-match=video4linux", "--action=change"]);
    }
}

fn collect_wireplumber_candidate_uids(
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &Environment<'_>,
) -> BTreeSet<u32> {
    let mut uids = BTreeSet::new();
    for entry in passwd_map.values() {
        if entry.uid >= MIN_HUMAN_UID && entry.uid != NOBODY_UID {
            uids.insert(entry.uid);
        }
    }
    if let Ok(entries) = fs::read_dir(&env.wireplumber_state_dir) {
        for entry in entries.flatten() {
            if let Some(uid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok())
                && uid >= MIN_HUMAN_UID
                && uid != NOBODY_UID
            {
                uids.insert(uid);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(&env.systemd_system_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && let Some(uid_str) = s.strip_prefix("user@").and_then(|r| r.strip_suffix(".service.d"))
                && let Ok(uid) = uid_str.parse::<u32>()
                && uid >= MIN_HUMAN_UID
                && uid != NOBODY_UID
            {
                uids.insert(uid);
            }
        }
    }
    uids
}

fn sync_wireplumber_for_uid(
    uid: u32,
    entry: Option<&PasswdEntry>,
    desired_conf: Option<&str>,
    env: &mut Environment<'_>,
) -> Result<bool, HelperError> {
    let uid_dir = env.wireplumber_state_dir.join(uid.to_string());
    let conf_d_dir = uid_dir.join("wireplumber.conf.d");
    let wp_dropin = conf_d_dir.join(WIREPLUMBER_DROPIN_FILE);
    let systemd_dropin_dir = env.systemd_system_dir.join(format!("user@{uid}.service.d"));
    let systemd_dropin = systemd_dropin_dir.join(WIREPLUMBER_DROPIN_FILE);
    let mut systemd_changed = false;

    if let Some(content) = desired_conf {
        ensure_dir_0755(&env.wireplumber_state_dir)?;
        ensure_dir_0755(&uid_dir)?;
        ensure_dir_0755(&conf_d_dir)?;
        // `WIREPLUMBER_CONFIG_DIR` replaces WirePlumber's default config search directory, so
        // symlink the system `wireplumber.conf` and all stock `wireplumber.conf.d/*.conf` drop-ins
        // into the root-owned per-UID dir so audio playback, camera naming, and headset priority
        // remain 100% functional alongside `90-neodesk-restrictions.conf` (`C1`).
        let sys_wp_conf = Path::new("/usr/share/wireplumber/wireplumber.conf");
        let uid_wp_conf = uid_dir.join("wireplumber.conf");
        if sys_wp_conf.is_file() && fs::symlink_metadata(&uid_wp_conf).is_err() {
            let _ = std::os::unix::fs::symlink(sys_wp_conf, &uid_wp_conf);
        }
        let sys_wp_conf_d = Path::new("/usr/share/wireplumber/wireplumber.conf.d");
        if let Ok(entries) = fs::read_dir(sys_wp_conf_d) {
            for ent in entries.flatten() {
                let path = ent.path();
                let fname = ent.file_name();
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("conf"))
                    && fname.to_str() != Some(WIREPLUMBER_DROPIN_FILE)
                {
                    let link_dst = conf_d_dir.join(&fname);
                    if fs::symlink_metadata(&link_dst).is_err() {
                        let _ = std::os::unix::fs::symlink(&path, &link_dst);
                    }
                }
            }
        }
        write_atomic_0644(&wp_dropin, content)?;

        ensure_dir_0755(&env.systemd_system_dir)?;
        ensure_dir_0755(&systemd_dropin_dir)?;
        let unit_body = render_wireplumber_systemd_dropin(&uid_dir);
        if fs::read_to_string(&systemd_dropin).ok().as_deref() != Some(unit_body.as_str()) {
            write_atomic_0644(&systemd_dropin, &unit_body)?;
            systemd_changed = true;
        }
        if !env.use_mock_stdin_exec
            && let Some(user_entry) = entry
        {
            let machine = format!("{}@.host", user_entry.username);
            let env_arg = format!("WIREPLUMBER_CONFIG_DIR={}", uid_dir.display());
            let _ = (env.run)(&[SYSTEMCTL, "--machine", &machine, "--user", "set-environment", &env_arg]);
            let _ = (env.run)(&[SYSTEMCTL, "--machine", &machine, "--user", "try-restart", "wireplumber.service"]);
        }
    } else {
        let had_wp = wp_dropin.exists() || uid_dir.exists();
        let had_systemd = systemd_dropin.exists();
        if had_wp {
            let _ = fs::remove_dir_all(&uid_dir);
        }
        if had_systemd {
            remove_if_exists(&systemd_dropin)?;
            let _ = fs::remove_dir(&systemd_dropin_dir);
            systemd_changed = true;
        }
        if (had_wp || had_systemd)
            && !env.use_mock_stdin_exec
            && let Some(user_entry) = entry
        {
            let machine = format!("{}@.host", user_entry.username);
            let _ =
                (env.run)(&[SYSTEMCTL, "--machine", &machine, "--user", "unset-environment", "WIREPLUMBER_CONFIG_DIR"]);
            let _ = (env.run)(&[SYSTEMCTL, "--machine", &machine, "--user", "try-restart", "wireplumber.service"]);
        }
    }
    Ok(systemd_changed)
}

fn apply_wireplumber_dropins(
    policies: &[(String, AccountRestrictions)],
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &mut Environment<'_>,
) {
    // Never leave a global microphone block in /etc/wireplumber/wireplumber.conf.d that would affect admins.
    let global_dropin = env.wireplumber_conf_dir.join(WIREPLUMBER_DROPIN_FILE);
    if let Err(err) = remove_if_exists(&global_dropin) {
        warn_restriction("wireplumber", &format!("failed removing legacy global drop-in: {err:?}"));
    }

    let policy_map: BTreeMap<&str, &AccountRestrictions> = policies.iter().map(|(u, p)| (u.as_str(), p)).collect();
    let uid_to_entry: BTreeMap<u32, &PasswdEntry> = passwd_map.values().map(|e| (e.uid, e)).collect();
    let candidate_uids = collect_wireplumber_candidate_uids(passwd_map, env);
    let mut systemd_changed = false;

    for uid in candidate_uids {
        let entry = uid_to_entry.get(&uid).copied();
        let desired = entry.and_then(|e| {
            if !is_valid_restricted_username(&e.username) {
                return None;
            }
            if is_admin_or_wheel(&env.group_file, &env.passwd_file, &e.username).unwrap_or(true) {
                return None;
            }
            policy_map.get(e.username.as_str()).and_then(|p| render_wireplumber_user_conf(p))
        });

        match sync_wireplumber_for_uid(uid, entry, desired.as_deref(), env) {
            Ok(changed) => systemd_changed |= changed,
            Err(err) => warn_restriction("wireplumber", &format!("failed for UID {uid}: {err:?}")),
        }
    }

    if systemd_changed && (env.use_mock_stdin_exec || Path::new(SYSTEMCTL).is_file()) {
        let _ = (env.run)(&[SYSTEMCTL, "daemon-reload"]);
    }
}

// ---------------------------------------------------------------------------
// Public helper subcommands
// ---------------------------------------------------------------------------

fn cleanup_promoted_admin_policies(env: &Environment<'_>) {
    let Ok(entries) = fs::read_dir(&env.restrictions_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_restricted_username(stem) {
            continue;
        }
        if is_admin_or_wheel(&env.group_file, &env.passwd_file, stem).unwrap_or(false)
            && let Err(err) = remove_if_exists(&path)
        {
            warn_restriction("cleanup", &format!("failed removing promoted admin policy {}: {err:?}", path.display()));
        }
    }
}

fn apply_nftables_enforcement(
    policies: &[(String, AccountRestrictions)],
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &mut Environment<'_>,
) {
    let web_uids: Vec<u32> = policies
        .iter()
        .filter(|(_, p)| p.web_filter_active())
        .filter_map(|(user, _)| passwd_map.get(user).map(|e| e.uid))
        .filter(|&uid| uid >= MIN_HUMAN_UID && uid != NOBODY_UID)
        .collect();
    let nft_script = render_nftables_ruleset(&web_uids);
    if env.use_mock_stdin_exec {
        let code = (env.run)(&[NFT, "-f", "-"]);
        if code != 0 {
            warn_restriction("nftables", &format!("nft -f - exited with status {code}"));
        }
    } else if Path::new(NFT).is_file() {
        match run_with_stdin(NFT, &["-f", "-"], nft_script.as_bytes()) {
            Ok(0) => {}
            Ok(code) => warn_restriction("nftables", &format!("nft -f - exited with status {code}")),
            Err(err) => warn_restriction("nftables", &format!("failed running nft: {err:?}")),
        }
    }
}

fn apply_polkit_enforcement(policies: &[(String, AccountRestrictions)], env: &Environment<'_>) {
    let polkit_path = env.polkit_rules_dir.join(POLKIT_RULES_FILE);
    let res = if let Some(rules_js) = render_polkit_rules(policies) {
        write_atomic_0644(&polkit_path, &rules_js)
    } else {
        remove_if_exists(&polkit_path)
    };
    if let Err(err) = res {
        warn_restriction("polkit", &format!("failed updating {}: {err:?}", polkit_path.display()));
    }
}

fn apply_profile_enforcement(env: &Environment<'_>) {
    let profile_path = env.profile_d_dir.join(PROFILE_SCRIPT_FILE);
    if let Err(err) = write_atomic_0644(&profile_path, &render_profile_script()) {
        warn_restriction("profile.d", &format!("failed updating {}: {err:?}", profile_path.display()));
    }
}

fn apply_udev_enforcement(
    policies: &[(String, AccountRestrictions)],
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &mut Environment<'_>,
) {
    let human_users: Vec<String> = passwd_map
        .values()
        .filter(|e| e.uid >= MIN_HUMAN_UID && e.uid != NOBODY_UID && is_valid_restricted_username(&e.username))
        .map(|e| e.username.clone())
        .collect();
    let udev_path = env.udev_rules_dir.join(UDEV_RULES_FILE);
    let udev_res = if let Some(udev_rules) = render_udev_rules(policies, &human_users) {
        write_atomic_0644(&udev_path, &udev_rules).map(|()| true)
    } else if udev_path.exists() {
        remove_if_exists(&udev_path).map(|()| true)
    } else {
        Ok(false)
    };
    match udev_res {
        Ok(true) if env.use_mock_stdin_exec || Path::new(UDEVADM).is_file() => {
            let _ = (env.run)(&[UDEVADM, "control", "--reload-rules"]);
            let _ = (env.run)(&[UDEVADM, "trigger", "--subsystem-match=video4linux", "--action=change"]);
        }
        Ok(_) => {}
        Err(err) => warn_restriction("udev", &format!("failed updating {}: {err:?}", udev_path.display())),
    }
}

/// `enforce-restrictions`: idempotently regenerate all live OS enforcement artifacts from
/// `/etc/neodesk/restrictions/*.toml`.
///
/// Order: `nftables` -> `Polkit` -> `/etc/profile.d` -> `udev` -> `WirePlumber` -> POSIX ACLs,
/// isolating per-subsystem and per-user failures so `ExecStartPre` never prevents `nftables` or
/// `restrictions-proxy` from starting at boot.
pub(crate) fn apply_all_restrictions(env: &mut Environment<'_>) {
    cleanup_promoted_admin_policies(env);
    let policies = collect_restricted_policies(env);
    let passwd_map: BTreeMap<String, PasswdEntry> =
        load_passwd_entries(&env.passwd_file).into_iter().map(|e| (e.username.clone(), e)).collect();

    // 1. nftables egress confinement FIRST
    apply_nftables_enforcement(&policies, &passwd_map, env);
    // 2. Polkit rules (/etc/polkit-1/rules.d/55-neodesk-restrictions.rules)
    apply_polkit_enforcement(&policies, env);
    // 3. /etc/profile.d/neodesk-restrictions.sh
    apply_profile_enforcement(env);
    // 4. udev rules (/etc/udev/rules.d/85-neodesk-restrictions.rules)
    apply_udev_enforcement(&policies, &passwd_map, env);
    // 5. Root-owned per-UID WirePlumber drop-ins + systemd user@<uid>.service.d
    apply_wireplumber_dropins(&policies, &passwd_map, env);
    // 6. Camera & file POSIX ACLs
    apply_camera_and_file_acls(&policies, &passwd_map, env);
}

/// `set-restrictions <username>`: parse stdin `TOML`, validate & sanitize, save `0644`, and enforce.
pub(crate) fn set_restrictions(username: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    ensure_restrictable_user(username, env)?;
    let raw = read_policy_stdin(env)?;
    let policy = parse_policy_toml(&raw).map_err(HelperError::Refused)?;
    let Some(path) = policy_path(&env.restrictions_dir, username) else {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    };
    write_atomic_0644(&path, &render_policy_toml(&policy))?;
    apply_all_restrictions(env);
    if policy.web_filter_active() && !env.use_mock_stdin_exec {
        let _ = (env.run)(&[SYSTEMCTL, "start", "--no-block", "neodesk-restrictions.service"]);
    }
    Ok(())
}

/// `clear-restrictions <username>`: delete policy file and immediately re-enforce all accounts.
/// Allowed for `wheel` accounts so stale policies left prior to promotion can always be cleared.
pub(crate) fn clear_restrictions(username: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if username == "root" || !is_valid_restricted_username(username) {
        return Err(HelperError::Refused(format!("invalid or protected username {username:?}")));
    }
    if let Some(entry) = find_passwd_by_name(&env.passwd_file, username)
        && (entry.uid < MIN_HUMAN_UID || entry.uid == NOBODY_UID)
    {
        return Err(HelperError::Refused(format!("cannot clear restrictions on system account {username:?}")));
    }
    let Some(path) = policy_path(&env.restrictions_dir, username) else {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    };
    remove_if_exists(&path)?;
    apply_all_restrictions(env);
    Ok(())
}

/// `enable-guest`: create or unlock the sandboxed ephemeral `guest` account (`-G seat` only)
/// and enable `neodesk-guest-reset.service`.
pub(crate) fn enable_guest(env: &mut Environment<'_>) -> Result<(), HelperError> {
    if find_passwd_by_name(&env.passwd_file, "guest").is_some() {
        let code = (env.run)(&[USERMOD, "-U", "-s", "/bin/bash", "-G", "seat", "--", "guest"]);
        if code != 0 {
            return Err(HelperError::Failed(format!("usermod unlock guest failed (exit {code})")));
        }
    } else {
        let code = (env.run)(&[USERADD, "-m", "-s", "/bin/bash", "-c", "Guest", "-G", "seat", "--", "guest"]);
        if code != 0 && code != 9 {
            return Err(HelperError::Failed(format!("useradd guest failed (exit {code})")));
        }
    }

    let has_pin = neodesk_pam::pin::record_path(&env.pins_dir, "guest").is_some_and(|p| p.is_file());
    if !has_pin {
        let code = (env.run)(&[PASSWD, "-d", "--", "guest"]);
        if code != 0 {
            return Err(HelperError::Failed(format!("passwd -d guest failed (exit {code})")));
        }
    }

    remove_if_exists(&env.tmpfiles_dir.join(GUEST_TMPFILES_FILE))?;
    let _ = (env.run)(&[SYSTEMCTL, "enable", GUEST_RESET_SERVICE]);

    apply_all_restrictions(env);
    Ok(())
}

/// `disable-guest`: terminate any active guest session, lock/remove `guest`, disable
/// `neodesk-guest-reset.service`, and remove any legacy tmpfiles rule.
pub(crate) fn disable_guest(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let _ = (env.run)(&[LOGINCTL, "terminate-user", "--", "guest"]);
    if find_passwd_by_name(&env.passwd_file, "guest").is_some() {
        let lock_code = (env.run)(&[USERMOD, "-L", "-s", "/usr/bin/nologin", "--", "guest"]);
        let del_code = (env.run)(&[USERDEL, "-r", "--", "guest"]);
        if lock_code != 0 && del_code != 0 {
            return Err(HelperError::Failed(format!(
                "could not lock or remove guest account (usermod={lock_code}, userdel={del_code})"
            )));
        }
    }
    let _ = (env.run)(&[SYSTEMCTL, "disable", GUEST_RESET_SERVICE]);
    remove_if_exists(&env.tmpfiles_dir.join(GUEST_TMPFILES_FILE))?;
    apply_all_restrictions(env);
    Ok(())
}

fn make_tree_writable_for_removal(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return;
    }
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let child = entry.path();
            if fs::symlink_metadata(&child).is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_dir()) {
                make_tree_writable_for_removal(&child);
            }
        }
    }
}

fn copy_skel_tree(src_dir: &Path, dst_fd: &OwnedFd, uid: Uid, gid: Gid, apply_chown: bool) -> Result<(), HelperError> {
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path)?;
        let ftype = meta.file_type();
        if ftype.is_symlink() {
            let target = fs::read_link(&src_path)?;
            symlinkat(&target, dst_fd, &name).map_err(io::Error::from)?;
            if apply_chown {
                chownat(dst_fd, &name, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
            }
        } else if ftype.is_dir() {
            let mode = Mode::from_raw_mode(meta.permissions().mode() & 0o777);
            mkdirat(dst_fd, &name, Mode::RWXU).map_err(io::Error::from)?;
            let sub_fd = openat(
                dst_fd,
                &name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            copy_skel_tree(&src_path, &sub_fd, uid, gid, apply_chown)?;
            fchmod(&sub_fd, mode).map_err(io::Error::from)?;
            if apply_chown {
                fchown(&sub_fd, Some(uid), Some(gid)).map_err(io::Error::from)?;
            }
        } else if ftype.is_file() {
            let mode = Mode::from_raw_mode(meta.permissions().mode() & 0o777);
            let src_fd = open(&src_path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
                .map_err(io::Error::from)?;
            let mut src_file = fs::File::from(src_fd);
            let out_fd = openat(
                dst_fd,
                &name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(io::Error::from)?;
            let mut dst_file = fs::File::from(out_fd);
            io::copy(&mut src_file, &mut dst_file)?;
            fchmod(&dst_file, mode).map_err(io::Error::from)?;
            if apply_chown {
                fchown(&dst_file, Some(uid), Some(gid)).map_err(io::Error::from)?;
            }
        }
    }
    Ok(())
}

/// `reset-guest-home`: safely wipe EVERY file and dotfile in `/home/guest`, recreate with mode
/// `0700`, copy all entries from `/etc/skel` without following symlinks, and set `guest:guest`.
pub(crate) fn reset_guest_home(env: &Environment<'_>) -> Result<(), HelperError> {
    let Some(entry) = find_passwd_by_name(&env.passwd_file, "guest") else {
        return Err(HelperError::Refused("guest account does not exist in passwd".to_owned()));
    };
    if entry.uid < MIN_HUMAN_UID || entry.uid == NOBODY_UID {
        return Err(HelperError::Refused(format!("guest account has invalid UID {}", entry.uid)));
    }
    if entry.home != env.guest_home_dir {
        return Err(HelperError::Refused(format!(
            "guest home {} does not match expected {}",
            entry.home.display(),
            env.guest_home_dir.display()
        )));
    }
    let Some(parent) = env.guest_home_dir.parent() else {
        return Err(HelperError::Refused("guest home directory has no parent".to_owned()));
    };
    let Some(leaf_name) = env.guest_home_dir.file_name() else {
        return Err(HelperError::Refused("guest home directory has no leaf name".to_owned()));
    };

    let (parent_fd, parent_st) = open_no_symlink_abs_fd(parent)
        .ok_or_else(|| HelperError::Refused(format!("refusing symlink or inaccessible parent {}", parent.display())))?;
    if FileType::from_raw_mode(parent_st.st_mode) != FileType::Directory {
        return Err(HelperError::Refused(format!("{} is not a directory", parent.display())));
    }

    match fs::symlink_metadata(&env.guest_home_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(HelperError::Refused(format!(
                    "refusing symlink or non-directory guest home {}",
                    env.guest_home_dir.display()
                )));
            }
            make_tree_writable_for_removal(&env.guest_home_dir);
            fs::remove_dir_all(&env.guest_home_dir)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(HelperError::from(err)),
    }

    mkdirat(&parent_fd, leaf_name, Mode::RWXU).map_err(io::Error::from)?;
    let dst_fd = openat(
        &parent_fd,
        leaf_name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    fchmod(&dst_fd, Mode::RWXU).map_err(io::Error::from)?;

    let uid = Uid::from_raw(entry.uid);
    let gid = Gid::from_raw(entry.gid);
    let apply_chown = !env.use_mock_stdin_exec;

    if env.skel_dir.exists()
        && let Some(skel_st) = verify_no_symlink_abs(&env.skel_dir)
        && FileType::from_raw_mode(skel_st.st_mode) == FileType::Directory
    {
        copy_skel_tree(&env.skel_dir, &dst_fd, uid, gid, apply_chown)?;
    }

    if apply_chown {
        fchown(&dst_fd, Some(uid), Some(gid)).map_err(io::Error::from)?;
    }
    Ok(())
}

/// `add-bonus-time <username> <minutes>`: add `1..=240` bonus minutes to today's `UsageRecord`.
pub(crate) fn add_bonus_time(username: &str, minutes_raw: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    ensure_restrictable_user(username, env)?;
    let minutes: u32 = minutes_raw.parse().ok().filter(|&m| (1..=MAX_BONUS_MINUTES).contains(&m)).ok_or_else(|| {
        HelperError::Refused(format!("bonus minutes must be 1..={MAX_BONUS_MINUTES}, got {minutes_raw:?}"))
    })?;
    let (_, _, today) = current_local_clock();
    add_bonus_time_for_date(username, minutes, &today, &env.usage_dir)
}

fn add_bonus_time_for_date(username: &str, minutes: u32, today: &str, usage_dir: &Path) -> Result<(), HelperError> {
    let Some(path) = usage_path(usage_dir, username) else {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    };
    let _lock = acquire_usage_lock(usage_dir, username)?;
    let mut usage = UsageRecord::load_from(usage_dir, username);
    if usage.date == today {
        usage.bonus_minutes = usage.bonus_minutes.saturating_add(minutes);
    } else {
        usage = UsageRecord { date: today.to_owned(), used_minutes: 0, bonus_minutes: minutes, session_minutes: 0 };
    }
    write_atomic_0644(&path, &render_usage_toml(&usage))
}

/// `reset-usage <username>`: reset today's `used_minutes` and `session_minutes` to `0`.
pub(crate) fn reset_usage(username: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    ensure_restrictable_user(username, env)?;
    let (_, _, today) = current_local_clock();
    reset_usage_for_date(username, &today, &env.usage_dir)
}

fn reset_usage_for_date(username: &str, today: &str, usage_dir: &Path) -> Result<(), HelperError> {
    let Some(path) = usage_path(usage_dir, username) else {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    };
    let _lock = acquire_usage_lock(usage_dir, username)?;
    let existing = UsageRecord::load_from(usage_dir, username);
    let bonus = if existing.date == today { existing.bonus_minutes } else { 0 };
    let fresh = UsageRecord { date: today.to_owned(), used_minutes: 0, bonus_minutes: bonus, session_minutes: 0 };
    write_atomic_0644(&path, &render_usage_toml(&fresh))
}

// ---------------------------------------------------------------------------
// Screen-time accounting & enforcement (`enforce-time` & PAM `check-time`)
// ---------------------------------------------------------------------------

/// Parse active interactive usernames from `loginctl list-sessions --no-legend` output.
#[must_use]
pub(crate) fn parse_loginctl_active_users(stdout: &str) -> BTreeSet<String> {
    let mut users = BTreeSet::new();
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        if cols.len() >= 6
            && matches!(cols[5], "greeter" | "manager" | "manager-early" | "background" | "background-light")
        {
            continue;
        }
        let username = cols[2];
        if is_valid_restricted_username(username) {
            users.insert(username.to_owned());
        }
    }
    users
}

fn send_user_warning(entry: &PasswdEntry, urgency: &str, title: &str, body: &str, env: &Environment<'_>) {
    if env.use_mock_stdin_exec || !Path::new(NOTIFY_SEND).is_file() {
        return;
    }
    let runtime_dir = env.runtime_root.join(entry.uid.to_string());
    let bus = runtime_dir.join("bus");
    if !bus.exists() {
        return;
    }
    let _ = Command::new(NOTIFY_SEND)
        .uid(entry.uid)
        .gid(entry.gid)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", bus.display()))
        .args(["--app-name=NeoDesk Screen Time", "--urgency", urgency, "--", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn emit_remaining_warning(
    username: &str,
    min_rem: Option<u32>,
    passwd_map: &BTreeMap<String, PasswdEntry>,
    env: &Environment<'_>,
) -> Option<(String, String)> {
    if min_rem == Some(5) {
        if let Some(entry) = passwd_map.get(username) {
            send_user_warning(
                entry,
                "normal",
                "5 Minutes Remaining",
                "Your session will end in 5 minutes. Please save your work.",
                env,
            );
        }
        return Some((username.to_owned(), "warn-5".to_owned()));
    }
    if min_rem == Some(1) {
        if let Some(entry) = passwd_map.get(username) {
            send_user_warning(
                entry,
                "critical",
                "1 Minute Remaining",
                "Your session will end in 1 minute. Save your work now.",
                env,
            );
        }
        return Some((username.to_owned(), "warn-1".to_owned()));
    }
    None
}

/// Core testable screen-time tick over a known set of active usernames and local clock.
/// Returns a list of `(username, notice_kind)` events (`"warn-5"`, `"warn-1"`, `"terminated"`).
pub(crate) fn enforce_time_tick(
    active_users: &BTreeSet<String>,
    weekday: &str,
    hour: u8,
    today: &str,
    env: &mut Environment<'_>,
) -> Result<Vec<(String, String)>, HelperError> {
    let policies = collect_restricted_policies(env);
    let passwd_map: BTreeMap<String, PasswdEntry> =
        load_passwd_entries(&env.passwd_file).into_iter().map(|e| (e.username.clone(), e)).collect();
    let video_devs = video_devices_in(&env.dev_dir);
    let mut events = Vec::new();

    for (username, policy) in policies {
        let Some(u_path) = usage_path(&env.usage_dir, &username) else {
            continue;
        };
        let _lock = acquire_usage_lock(&env.usage_dir, &username)?;
        let mut usage = UsageRecord::load_from(&env.usage_dir, &username);
        let day_changed = usage.date != today;
        if day_changed {
            today.clone_into(&mut usage.date);
            usage.used_minutes = 0;
            usage.bonus_minutes = 0;
        }

        if !active_users.contains(&username) {
            if usage.session_minutes != 0 || (day_changed && u_path.exists()) {
                usage.session_minutes = 0;
                write_atomic_0644(&u_path, &render_usage_toml(&usage))?;
            }
            continue;
        }

        if !policy.enabled {
            continue;
        }

        // Re-assert camera deny ACL while active as defense-in-depth alongside TAG-="uaccess".
        if !policy.hardware.allow_camera {
            let spec = format!("u:{username}:---");
            for dev in &video_devs {
                let dev_str = dev.to_string_lossy().into_owned();
                let _ = (env.run)(&[SETFACL, "-P", "-m", &spec, "--", &dev_str]);
            }
        }

        usage.used_minutes = usage.used_minutes.saturating_add(1);
        usage.session_minutes = usage.session_minutes.saturating_add(1);
        write_atomic_0644(&u_path, &render_usage_toml(&usage))?;

        match policy.check_time_access(weekday, hour, today, &usage) {
            TimeAccessDecision::Denied(reason) => {
                if let Some(entry) = passwd_map.get(&username) {
                    send_user_warning(entry, "critical", "Screen Time Ended", &reason, env);
                }
                let _ = (env.run)(&[LOGINCTL, "terminate-user", "--", &username]);
                usage.session_minutes = 0;
                write_atomic_0644(&u_path, &render_usage_toml(&usage))?;
                events.push((username, "terminated".to_owned()));
            }
            TimeAccessDecision::Allowed { remaining_daily_minutes } => {
                let rem_session = (policy.time.session_limit_minutes > 0)
                    .then(|| policy.time.session_limit_minutes.saturating_sub(usage.session_minutes));
                let min_rem = match (remaining_daily_minutes, rem_session) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                if let Some(ev) = emit_remaining_warning(&username, min_rem, &passwd_map, env) {
                    events.push(ev);
                }
            }
        }
    }

    Ok(events)
}

/// `enforce-time`: inspect live `loginctl` sessions and run one 60-second accounting/enforcement tick.
pub(crate) fn enforce_time(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let active_users = if env.use_mock_stdin_exec {
        BTreeSet::new()
    } else {
        let out = Command::new(LOGINCTL)
            .args(["list-sessions", "--no-legend"])
            .output()
            .map_err(|err| HelperError::Failed(format!("failed to invoke loginctl: {err}")))?;
        if !out.status.success() {
            return Err(HelperError::Failed("loginctl list-sessions failed".to_owned()));
        }
        parse_loginctl_active_users(&String::from_utf8_lossy(&out.stdout))
    };
    let (weekday, hour, today) = current_local_clock();
    let _ = enforce_time_tick(&active_users, &weekday, hour, &today, env)?;
    Ok(())
}

/// Testable core of `check-time`: evaluates screen-time schedule, daily, and session limits at a
/// specific `(weekday, hour, today)` clock snapshot.
///
/// Always permits system/service accounts (`greeter`, `root`, UID `< 1000` / `65534`), accounts
/// that cannot carry a restriction policy (e.g. names with dots/uppercase like `john.doe`), and
/// `wheel` administrators so PAM `account required` can never lock out greetd or valid logins (`M7`).
pub(crate) fn check_time_at(
    username: &str,
    weekday: &str,
    hour: u8,
    today: &str,
    env: &Environment<'_>,
) -> Result<(), HelperError> {
    if username == "root" || !is_valid_restricted_username(username) {
        return Ok(());
    }
    if let Some(entry) = find_passwd_by_name(&env.passwd_file, username)
        && (entry.uid < MIN_HUMAN_UID || entry.uid == NOBODY_UID)
    {
        return Ok(());
    }
    if is_admin_or_wheel(&env.group_file, &env.passwd_file, username).unwrap_or(false) {
        return Ok(());
    }
    let policy = AccountRestrictions::load_from(&env.restrictions_dir, username).sanitized();
    if !policy.enabled {
        return Ok(());
    }
    let usage = UsageRecord::load_from(&env.usage_dir, username);
    match policy.check_time_access(weekday, hour, today, &usage) {
        TimeAccessDecision::Allowed { .. } => Ok(()),
        TimeAccessDecision::Denied(reason) => {
            let _ = writeln!(io::stdout(), "{reason}");
            Err(HelperError::Refused(reason))
        }
    }
}

fn check_time_with_pam_user(
    username_opt: Option<&str>,
    pam_user: Option<&str>,
    env: &Environment<'_>,
) -> Result<(), HelperError> {
    let resolved = username_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| pam_user.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| HelperError::Refused("missing username argument and PAM_USER".to_owned()))?;
    let (weekday, hour, today) = current_local_clock();
    check_time_at(resolved, &weekday, hour, &today, env)
}

/// `check-time [username]`: PAM `account` hook using explicit argument or `PAM_USER`.
/// Returns `Ok(())` (exit 0) for `root`, `wheel` admins, or allowed accounts; prints the denial
/// reason to stdout (for `pam_exec.so stdout`) and returns `HelperError::Refused` when denied.
pub(crate) fn check_time(username_opt: Option<&str>, env: &Environment<'_>) -> Result<(), HelperError> {
    let pam_user = std::env::var("PAM_USER").ok();
    check_time_with_pam_user(username_opt, pam_user.as_deref(), env)
}

// ---------------------------------------------------------------------------
// Per-UID local HTTP / HTTPS CONNECT domain filter proxy (`restrictions-proxy`)
// ---------------------------------------------------------------------------

fn format_proc_ipv4(ip: Ipv4Addr, port: u16) -> String {
    format!("{:08X}:{port:04X}", u32::from_ne_bytes(ip.octets()))
}

fn format_proc_ipv6(ip: Ipv6Addr, port: u16) -> String {
    let o = ip.octets();
    let w0 = u32::from_ne_bytes([o[0], o[1], o[2], o[3]]);
    let w1 = u32::from_ne_bytes([o[4], o[5], o[6], o[7]]);
    let w2 = u32::from_ne_bytes([o[8], o[9], o[10], o[11]]);
    let w3 = u32::from_ne_bytes([o[12], o[13], o[14], o[15]]);
    format!("{w0:08X}{w1:08X}{w2:08X}{w3:08X}:{port:04X}")
}

/// Look up the connecting client's Linux UID from `/proc/net/tcp` or `/proc/net/tcp6` content
/// matching `(client_addr -> server_addr)` (zero `unsafe`, works on `AF_INET`/`AF_INET6` loopback).
#[must_use]
pub(crate) fn lookup_peer_uid_in_proc_net(proc_content: &str, client: SocketAddr, server: SocketAddr) -> Option<u32> {
    let (expected_local, expected_rem) = match (client, server) {
        (SocketAddr::V4(c), SocketAddr::V4(s)) => {
            (format_proc_ipv4(*c.ip(), c.port()), format_proc_ipv4(*s.ip(), s.port()))
        }
        (SocketAddr::V6(c), SocketAddr::V6(s)) => {
            (format_proc_ipv6(*c.ip(), c.port()), format_proc_ipv6(*s.ip(), s.port()))
        }
        _ => return None,
    };

    let mut fallback: Option<u32> = None;
    for line in proc_content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 8 {
            continue;
        }
        if cols[1].eq_ignore_ascii_case(&expected_local)
            && cols[2].eq_ignore_ascii_case(&expected_rem)
            && cols[3] != "0A"
            && let Ok(uid) = cols[7].parse::<u32>()
        {
            if cols[3] == "01" {
                return Some(uid);
            }
            fallback = Some(uid);
        }
    }
    fallback
}

fn resolve_peer_uid_from_proc(client: SocketAddr, server: SocketAddr) -> Option<u32> {
    let proc_path = match client {
        SocketAddr::V4(_) => "/proc/net/tcp",
        SocketAddr::V6(_) => "/proc/net/tcp6",
    };
    let text = fs::read_to_string(proc_path).ok()?;
    lookup_peer_uid_in_proc_net(&text, client, server)
}

fn parse_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let port = if tail.is_empty() { default_port } else { tail.strip_prefix(':')?.parse::<u16>().ok()? };
        return Some((addr.to_ascii_lowercase(), port));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        let port = port_str.parse::<u16>().ok()?;
        let clean = host.trim_end_matches('.').to_ascii_lowercase();
        return (!clean.is_empty()).then_some((clean, port));
    }
    let clean = trimmed.trim_end_matches('.').to_ascii_lowercase();
    (!clean.is_empty()).then_some((clean, default_port))
}

/// Parse an HTTP request head (everything before `\r\n\r\n`) into a validated `ProxyRequest`.
pub(crate) fn parse_proxy_request_head(head: &str) -> Result<ProxyRequest, &'static str> {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or("empty request")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing HTTP method")?;
    let target = parts.next().ok_or("missing request target")?;
    let version = parts.next().ok_or("missing HTTP version")?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return Err("unsupported HTTP request line");
    }

    let mut raw_headers: Vec<(String, String)> = Vec::new();
    let mut host_header: Option<(String, u16)> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, val) = line.split_once(':').ok_or("malformed HTTP header")?;
        let name_t = name.trim();
        let val_t = val.trim();
        if name_t.is_empty() {
            return Err("empty HTTP header name");
        }
        if name_t.eq_ignore_ascii_case("host") {
            let default_port = if method.eq_ignore_ascii_case("CONNECT") { 443 } else { 80 };
            let parsed = parse_host_port(val_t, default_port).ok_or("invalid Host header")?;
            if let Some(prev) = &host_header
                && prev.0 != parsed.0
            {
                return Err("conflicting Host headers");
            }
            host_header = Some(parsed);
        }
        raw_headers.push((name_t.to_owned(), val_t.to_owned()));
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = parse_host_port(target, 443).ok_or("invalid CONNECT target")?;
        if let Some((hh, _)) = &host_header
            && hh != &host
        {
            return Err("CONNECT target and Host header mismatch");
        }
        return Ok(ProxyRequest::Connect { host, port });
    }

    let (uri_host_port, origin_target) =
        if let Some(rest) = target.strip_prefix("http://").or_else(|| target.strip_prefix("HTTP://")) {
            let (authority, path) = match rest.find(['/', '?']) {
                Some(idx) => {
                    let (a, p) = rest.split_at(idx);
                    let normalized = if p.starts_with('?') { format!("/{p}") } else { p.to_owned() };
                    (a, normalized)
                }
                None => (rest, "/".to_owned()),
            };
            let hp = parse_host_port(authority, 80).ok_or("invalid absolute URI authority")?;
            (Some(hp), origin_target_safe(path))
        } else if target.starts_with('/') {
            (None, target.to_owned())
        } else {
            return Err("unsupported proxy request URI");
        };

    let (host, port) = match (uri_host_port, host_header) {
        (Some((uh, up)), Some((hh, _))) => {
            if uh != hh {
                return Err("URI host and Host header mismatch");
            }
            (uh, up)
        }
        (Some(hp), None) | (None, Some(hp)) => hp,
        (None, None) => return Err("missing target host"),
    };

    let mut headers = Vec::with_capacity(raw_headers.len() + 1);
    let mut saw_host = false;
    for (k, v) in raw_headers {
        if k.eq_ignore_ascii_case("proxy-connection") || k.eq_ignore_ascii_case("connection") {
            continue;
        }
        if k.eq_ignore_ascii_case("host") {
            saw_host = true;
        }
        headers.push((k, v));
    }
    if !saw_host {
        let host_val = if port == 80 { host.clone() } else { format!("{host}:{port}") };
        headers.push(("Host".to_owned(), host_val));
    }
    headers.push(("Connection".to_owned(), "close".to_owned()));

    Ok(ProxyRequest::Http {
        method: method.to_owned(),
        host,
        port,
        origin_target,
        version: version.to_owned(),
        headers,
    })
}

fn origin_target_safe(path: String) -> String {
    if path.starts_with('/') { path } else { format!("/{path}") }
}

fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn build_forbidden_response(host: &str, username: Option<&str>) -> String {
    let safe_host = html_escape(host);
    let account_note =
        username.map(|u| format!(" for account <strong>{}</strong>", html_escape(u))).unwrap_or_default();
    let body = format!(
        "<!DOCTYPE html>\n\
         <html lang=\"en\"><head><meta charset=\"utf-8\"><title>Website Blocked — NeoDesk OS</title>\n\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;background:#16161a;color:#ececf1;\
         display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}}\
         main{{max-width:480px;padding:32px;border-radius:16px;background:#222229;border:1px solid #353542;\
         text-align:center}}h1{{font-size:1.4rem;margin:0 0 12px}}p{{color:#b6b6c4;line-height:1.5}}\
         code{{background:#141418;padding:2px 8px;border-radius:6px;color:#f5b0c0}}</style></head>\n\
         <body><main><h1>Website Blocked</h1>\n\
         <p>Access to <code>{safe_host}</code> is restricted{account_note} by NeoDesk OS Account Restrictions.</p>\n\
         <p>Ask an administrator if you need this site allowed.</p></main></body></html>\n"
    );
    format!(
        "HTTP/1.1 403 Forbidden\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    )
}

fn write_simple_http_error(stream: &mut TcpStream, status: &str, msg: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
        msg.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    // Drain any already-queued request bytes briefly so Linux sends a clean FIN rather than RST
    // when rejecting before reading headers (e.g. rejected peer UID or per-UID cap).
    let _ = stream.set_read_timeout(Some(Duration::from_millis(25)));
    let mut drain = [0_u8; 512];
    let _ = stream.read(&mut drain);
}

fn read_http_head_and_remainder(stream: &mut TcpStream) -> Result<(String, Vec<u8>), &'static str> {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::with_capacity(1024);
    loop {
        let chunk = reader.fill_buf().map_err(|_| "read error")?;
        if chunk.is_empty() {
            return Err("unexpected EOF reading headers");
        }
        let prev_len = buf.len();
        if prev_len + chunk.len() > MAX_PROXY_HEADER_BYTES {
            let take = MAX_PROXY_HEADER_BYTES - prev_len;
            buf.extend_from_slice(&chunk[..take]);
            reader.consume(take);
            if let Some(pos) = find_header_end(&buf) {
                let head = String::from_utf8(buf[..pos].to_vec()).map_err(|_| "non-UTF-8 HTTP headers")?;
                let mut rem = buf[pos + 4..].to_vec();
                rem.extend_from_slice(reader.buffer());
                return Ok((head, rem));
            }
            return Err("HTTP header block too large");
        }
        buf.extend_from_slice(chunk);
        let consumed = chunk.len();
        reader.consume(consumed);
        if let Some(pos) = find_header_end(&buf) {
            let head = String::from_utf8(buf[..pos].to_vec()).map_err(|_| "non-UTF-8 HTTP headers")?;
            let rem = buf[pos + 4..].to_vec();
            return Ok((head, rem));
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Canonicalize IPv4-mapped (`::ffff:a.b.c.d`) and deprecated IPv4-compatible (`::a.b.c.d`)
/// `IPv6` addresses into their `IpAddr::V4` form so mapped loopback/local SSRF bypasses are caught.
#[must_use]
pub(crate) fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let o = v6.octets();
            if o[..10] == [0; 10] && o[10] == 0xff && o[11] == 0xff {
                return IpAddr::V4(Ipv4Addr::new(o[12], o[13], o[14], o[15]));
            }
            if o[..12] == [0; 12] && !(o[12] == 0 && o[13] == 0 && o[14] == 0 && o[15] <= 1) {
                return IpAddr::V4(Ipv4Addr::new(o[12], o[13], o[14], o[15]));
            }
            IpAddr::V6(v6)
        }
    }
}

/// Extract all local host `IPv4` interface addresses (`host LOCAL`) from `/proc/net/fib_trie`.
#[must_use]
pub(crate) fn parse_local_ipv4_from_fib_trie(content: &str) -> BTreeSet<IpAddr> {
    let mut local = BTreeSet::new();
    let mut current_ip: Option<Ipv4Addr> = None;
    for raw in content.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("|-- ") {
            current_ip = rest.trim().parse::<Ipv4Addr>().ok();
        } else if line.starts_with("+-- ") || line.ends_with(':') {
            current_ip = None;
        } else if line.contains("host LOCAL")
            && let Some(ip) = current_ip
        {
            local.insert(IpAddr::V4(ip));
        }
    }
    local
}

/// Extract all local host `IPv6` interface addresses from `/proc/net/if_inet6`.
#[must_use]
pub(crate) fn parse_local_ipv6_from_if_inet6(content: &str) -> BTreeSet<IpAddr> {
    let mut local = BTreeSet::new();
    for raw in content.lines() {
        let Some(hex) = raw.split_whitespace().next() else {
            continue;
        };
        if hex.len() == 32
            && let Ok(bits) = u128::from_str_radix(hex, 16)
        {
            local.insert(canonicalize_ip(IpAddr::V6(Ipv6Addr::from(bits))));
        }
    }
    local
}

fn load_local_interface_ips() -> BTreeSet<IpAddr> {
    let mut ips = fs::read_to_string("/proc/net/fib_trie")
        .map_or_else(|_| BTreeSet::new(), |raw| parse_local_ipv4_from_fib_trie(&raw));
    if let Ok(raw6) = fs::read_to_string("/proc/net/if_inet6") {
        ips.extend(parse_local_ipv6_from_if_inet6(&raw6));
    }
    ips
}

/// Return `true` if `ip` (after canonicalizing IPv4-mapped `IPv6`) is a forbidden SSRF/local
/// upstream destination: loopback (`127.0.0.0/8`, `::1`), unspecified (`0.0.0.0/8`, `::`),
/// link-local (`169.254.0.0/16`, `fe80::/10`), multicast (`224.0.0.0/4`, `ff00::/8`), broadcast,
/// or any local host interface address.
#[must_use]
pub(crate) fn is_forbidden_upstream_ip(ip: IpAddr, local_ips: &BTreeSet<IpAddr>) -> bool {
    let canon = canonicalize_ip(ip);
    if local_ips.contains(&canon) {
        return true;
    }
    match canon {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.octets()[0] == 0
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpstreamResolveError {
    ForbiddenTarget,
    ResolutionFailed,
}

fn resolve_and_vet_upstream_addrs(
    host: &str,
    port: u16,
    cfg: &ProxyConfig,
) -> Result<Vec<SocketAddr>, UpstreamResolveError> {
    let raw_addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        (host, port).to_socket_addrs().map_err(|_| UpstreamResolveError::ResolutionFailed)?.collect()
    };
    if raw_addrs.is_empty() {
        return Err(UpstreamResolveError::ResolutionFailed);
    }

    #[cfg(test)]
    if let Some(allowed_addr) = cfg.allow_loopback_upstream_for_test
        && raw_addrs.len() == 1
        && raw_addrs[0] == allowed_addr
    {
        return Ok(raw_addrs);
    }
    #[cfg(not(test))]
    let _ = cfg;

    let local_ips = load_local_interface_ips();
    let mut vetted = Vec::with_capacity(raw_addrs.len());
    for addr in raw_addrs {
        let canon = canonicalize_ip(addr.ip());
        if is_forbidden_upstream_ip(canon, &local_ips) {
            return Err(UpstreamResolveError::ForbiddenTarget);
        }
        vetted.push(SocketAddr::new(canon, addr.port()));
    }
    Ok(vetted)
}

fn connect_vetted_upstream(addrs: &[SocketAddr]) -> io::Result<TcpStream> {
    let mut last_err = io::Error::new(io::ErrorKind::AddrNotAvailable, "no vetted upstream address");
    for addr in addrs {
        match TcpStream::connect_timeout(addr, PROXY_CONNECT_TIMEOUT) {
            Ok(s) => return Ok(s),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn configure_tunnel_timeouts(client: &TcpStream, upstream: &TcpStream) {
    let _ = client.set_read_timeout(Some(PROXY_TUNNEL_IDLE_TIMEOUT));
    let _ = client.set_write_timeout(Some(PROXY_TUNNEL_IDLE_TIMEOUT));
    let _ = upstream.set_read_timeout(Some(PROXY_TUNNEL_IDLE_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(PROXY_TUNNEL_IDLE_TIMEOUT));
}

fn tunnel_connect(mut client: TcpStream, mut upstream: TcpStream, remainder: &[u8]) {
    if !remainder.is_empty() && upstream.write_all(remainder).is_err() {
        return;
    }
    configure_tunnel_timeouts(&client, &upstream);

    let Ok(mut client_r) = client.try_clone() else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy socket clone failed");
        return;
    };
    let Ok(mut upstream_w) = upstream.try_clone() else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy socket clone failed");
        return;
    };

    let Ok(c2u) = thread::Builder::new().name("proxy-c2u".to_owned()).spawn(move || {
        let _ = io::copy(&mut client_r, &mut upstream_w);
        let _ = upstream_w.shutdown(Shutdown::Write);
    }) else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy worker threads exhausted");
        return;
    };

    if client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").is_err() {
        let _ = upstream.shutdown(Shutdown::Both);
        let _ = client.shutdown(Shutdown::Both);
        let _ = c2u.join();
        return;
    }
    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(Shutdown::Write);
    let _ = c2u.join();
}

fn tunnel_http(mut client: TcpStream, mut upstream: TcpStream, outbound_head: &[u8], remainder: &[u8]) {
    if upstream.write_all(outbound_head).is_err() {
        write_simple_http_error(&mut client, "502 Bad Gateway", "Failed forwarding request to upstream");
        return;
    }
    if !remainder.is_empty() && upstream.write_all(remainder).is_err() {
        write_simple_http_error(&mut client, "502 Bad Gateway", "Failed forwarding body to upstream");
        return;
    }
    configure_tunnel_timeouts(&client, &upstream);

    let Ok(mut client_r) = client.try_clone() else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy socket clone failed");
        return;
    };
    let Ok(mut upstream_w) = upstream.try_clone() else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy socket clone failed");
        return;
    };

    let Ok(c2u) = thread::Builder::new().name("proxy-c2u".to_owned()).spawn(move || {
        let _ = io::copy(&mut client_r, &mut upstream_w);
        let _ = upstream_w.shutdown(Shutdown::Write);
    }) else {
        write_simple_http_error(&mut client, "503 Service Unavailable", "Proxy worker threads exhausted");
        return;
    };

    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(Shutdown::Both);
    let _ = c2u.join();
}

struct ConnTracker {
    total: AtomicUsize,
    per_uid: Mutex<BTreeMap<u32, usize>>,
}

struct ConnGuard {
    tracker: Arc<ConnTracker>,
    uid: u32,
}

impl ConnTracker {
    fn new() -> Arc<Self> {
        Arc::new(Self { total: AtomicUsize::new(0), per_uid: Mutex::new(BTreeMap::new()) })
    }

    fn try_acquire(self: &Arc<Self>, uid: u32, max_total: usize, max_per_uid: usize) -> Option<ConnGuard> {
        let mut map = self.per_uid.lock().unwrap_or_else(PoisonError::into_inner);
        let cur_total = self.total.load(Ordering::Acquire);
        let cur_uid = map.get(&uid).copied().unwrap_or(0);
        if cur_total >= max_total || cur_uid >= max_per_uid {
            return None;
        }
        self.total.fetch_add(1, Ordering::AcqRel);
        map.insert(uid, cur_uid + 1);
        Some(ConnGuard { tracker: Arc::clone(self), uid })
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.tracker.total.fetch_sub(1, Ordering::AcqRel);
        let mut map = self.tracker.per_uid.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = map.get_mut(&self.uid) {
            if *count <= 1 {
                map.remove(&self.uid);
            } else {
                *count -= 1;
            }
        }
    }
}

#[derive(Clone)]
struct ProxyConfig {
    restrictions_dir: PathBuf,
    passwd_file: PathBuf,
    group_file: PathBuf,
    own_uid: u32,
    peer_uid_resolver: Arc<dyn Fn(SocketAddr, SocketAddr) -> Option<u32> + Send + Sync>,
    #[cfg(test)]
    allow_loopback_upstream_for_test: Option<SocketAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProxyPeerAccess {
    Reject(&'static str),
    AllowAdmin(String),
    EnforcePolicy(String, AccountRestrictions),
}

fn resolve_peer_access(cfg: &ProxyConfig, peer_uid: Option<u32>) -> ProxyPeerAccess {
    let Some(uid) = peer_uid else {
        return ProxyPeerAccess::Reject("unable to identify client UID");
    };
    if uid == 0 || uid == cfg.own_uid {
        return ProxyPeerAccess::Reject("proxy self-loop or root client UID rejected");
    }
    let Some(entry) = find_passwd_by_uid(&cfg.passwd_file, uid) else {
        return ProxyPeerAccess::Reject("unknown client UID");
    };
    match is_admin_or_wheel(&cfg.group_file, &cfg.passwd_file, &entry.username) {
        Ok(true) => ProxyPeerAccess::AllowAdmin(entry.username),
        Ok(false) => {
            let policy = AccountRestrictions::load_from(&cfg.restrictions_dir, &entry.username).sanitized();
            ProxyPeerAccess::EnforcePolicy(entry.username, policy)
        }
        Err(_) => ProxyPeerAccess::Reject("unable to verify group membership"),
    }
}

fn handle_proxy_client(mut stream: TcpStream, peer_uid: u32, cfg: &ProxyConfig) {
    let _ = stream.set_read_timeout(Some(PROXY_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROXY_IO_TIMEOUT));

    let (head, remainder) = match read_http_head_and_remainder(&mut stream) {
        Ok(parsed) => parsed,
        Err(err) => {
            write_simple_http_error(&mut stream, "400 Bad Request", err);
            return;
        }
    };
    let req = match parse_proxy_request_head(&head) {
        Ok(r) => r,
        Err(err) => {
            write_simple_http_error(&mut stream, "400 Bad Request", err);
            return;
        }
    };

    let (target_host, target_port) = match &req {
        ProxyRequest::Connect { host, port } | ProxyRequest::Http { host, port, .. } => (host.as_str(), *port),
    };
    if target_port == 0 {
        write_simple_http_error(&mut stream, "400 Bad Request", "invalid target port 0");
        return;
    }

    let username = match resolve_peer_access(cfg, Some(peer_uid)) {
        ProxyPeerAccess::Reject(reason) => {
            write_simple_http_error(&mut stream, "403 Forbidden", reason);
            return;
        }
        ProxyPeerAccess::AllowAdmin(user) => Some(user),
        ProxyPeerAccess::EnforcePolicy(user, policy) => {
            if !policy.is_domain_allowed(target_host) {
                let resp = build_forbidden_response(target_host, Some(&user));
                let _ = stream.write_all(resp.as_bytes());
                return;
            }
            Some(user)
        }
    };

    let vetted_addrs = match resolve_and_vet_upstream_addrs(target_host, target_port, cfg) {
        Ok(addrs) => addrs,
        Err(UpstreamResolveError::ForbiddenTarget) => {
            let resp = build_forbidden_response(target_host, username.as_deref());
            let _ = stream.write_all(resp.as_bytes());
            return;
        }
        Err(UpstreamResolveError::ResolutionFailed) => {
            write_simple_http_error(&mut stream, "502 Bad Gateway", "Could not resolve upstream host");
            return;
        }
    };

    let Ok(upstream) = connect_vetted_upstream(&vetted_addrs) else {
        write_simple_http_error(&mut stream, "502 Bad Gateway", "Could not reach upstream host");
        return;
    };

    match req {
        ProxyRequest::Connect { .. } => tunnel_connect(stream, upstream, &remainder),
        ProxyRequest::Http { method, origin_target, version, headers, .. } => {
            let mut outbound = format!("{method} {origin_target} {version}\r\n");
            for (k, v) in headers {
                let _ = write!(outbound, "{k}: {v}\r\n");
            }
            outbound.push_str("\r\n");
            tunnel_http(stream, upstream, outbound.as_bytes(), &remainder);
        }
    }
}

fn serve_proxy_listener(
    listener: &TcpListener,
    cfg: &ProxyConfig,
    max_requests: Option<usize>,
) -> Result<(), HelperError> {
    let tracker = ConnTracker::new();
    let mut handled = 0_usize;
    let local_addr = listener.local_addr()?;

    for incoming in listener.incoming() {
        let Ok(mut stream) = incoming else {
            continue;
        };
        let Ok(peer) = stream.peer_addr() else {
            continue;
        };
        let peer_uid = (cfg.peer_uid_resolver)(peer, local_addr);
        let Some(uid) = peer_uid.filter(|&u| u != 0 && u != cfg.own_uid) else {
            write_simple_http_error(&mut stream, "403 Forbidden", "Proxy client UID rejected");
            handled += 1;
            if max_requests.is_some_and(|limit| handled >= limit) {
                break;
            }
            continue;
        };
        let Some(guard) = tracker.try_acquire(uid, MAX_PROXY_CONCURRENT_CONNS, MAX_CONNS_PER_UID) else {
            write_simple_http_error(&mut stream, "503 Service Unavailable", "Proxy connection limit reached");
            handled += 1;
            if max_requests.is_some_and(|limit| handled >= limit) {
                break;
            }
            continue;
        };
        let mut fallback_stream = stream.try_clone().ok();
        let cfg_clone = cfg.clone();
        let spawn_res = thread::Builder::new().name(format!("proxy-u{uid}")).spawn(move || {
            let _guard = guard;
            handle_proxy_client(stream, uid, &cfg_clone);
        });
        if spawn_res.is_err()
            && let Some(ref mut err_stream) = fallback_stream
        {
            write_simple_http_error(err_stream, "503 Service Unavailable", "Proxy worker threads unavailable");
        }
        handled += 1;
        if max_requests.is_some_and(|limit| handled >= limit) {
            break;
        }
    }
    Ok(())
}

/// `restrictions-proxy`: run the multi-threaded per-UID local HTTP/HTTPS `CONNECT` domain filter
/// on `127.0.0.1:3129` (started by `neodesk-restrictions.service`).
pub(crate) fn restrictions_proxy(env: &Environment<'_>) -> Result<(), HelperError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, RESTRICTIONS_PROXY_PORT))
        .map_err(|err| HelperError::Failed(format!("failed to bind 127.0.0.1:{RESTRICTIONS_PROXY_PORT}: {err}")))?;
    let cfg = ProxyConfig {
        restrictions_dir: env.restrictions_dir.clone(),
        passwd_file: env.passwd_file.clone(),
        group_file: env.group_file.clone(),
        own_uid: current_effective_uid(),
        peer_uid_resolver: Arc::new(resolve_peer_uid_from_proc),
        #[cfg(test)]
        allow_loopback_upstream_for_test: None,
    };
    serve_proxy_listener(&listener, &cfg, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EXIT_OK, EXIT_REFUSED, run_with};
    use neodesk_core::restrictions::{FileRestrictions, HardwareRestrictions, TimeRestrictions};
    use std::os::unix::fs::symlink;

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn seed_accounts(env: &Environment<'_>, root: &Path) {
        let admin_home = root.join("home/admin");
        let kid_home = root.join("home/kid");
        let guest_home = root.join("home/guest");
        fs::create_dir_all(kid_home.join("Documents")).expect("kid docs");
        fs::create_dir_all(kid_home.join("Downloads")).expect("kid dl");
        fs::create_dir_all(&admin_home).expect("admin home");
        fs::create_dir_all(&guest_home).expect("guest home");

        fs::write(
            &env.passwd_file,
            format!(
                "root:x:0:0:root:/root:/bin/bash\n\
                 admin:x:1000:1000:Admin:{}:/bin/bash\n\
                 kid:x:1001:1001:Kid:{}:/bin/bash\n\
                 guest:x:1002:1002:Guest:{}:/bin/bash\n",
                admin_home.display(),
                kid_home.display(),
                guest_home.display()
            ),
        )
        .expect("passwd");
        fs::write(&env.group_file, "root:x:0:\nwheel:x:998:admin\nstorage:x:997:admin,kid\n").expect("group");
    }

    #[test]
    fn policy_toml_roundtrip_matches_core_loader_and_rejects_malformed_input() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["firefox.desktop".to_owned(), "org.neodesk.Calculator".to_owned()],
            blocked_apps: vec!["steam.desktop".to_owned()],
            web_mode: WebRestrictionMode::Allowlist,
            allowed_domains: vec!["https://*.KhanAcademy.org/math".to_owned(), "wikipedia.org".to_owned()],
            blocked_domains: vec!["reddit.com".to_owned()],
            hardware: HardwareRestrictions {
                allow_usb_storage: false,
                allow_camera: false,
                allow_microphone: false,
                allow_bluetooth: true,
                allow_printers: false,
            },
            files: FileRestrictions {
                allow_external_drives: false,
                read_only_files: true,
                blocked_paths: vec!["/home/admin".to_owned()],
                allowed_paths: vec!["/home/admin/Public".to_owned()],
            },
            time: TimeRestrictions {
                daily_limit_minutes: 90,
                session_limit_minutes: 45,
                schedule_enabled: true,
                start_hour: 8,
                end_hour: 20,
                allowed_days: vec!["mon".to_owned(), "wed".to_owned(), "fri".to_owned()],
            },
        }
        .sanitized();

        let rendered = render_policy_toml(&policy);
        let parsed = parse_policy_toml(&rendered).expect("parse rendered");
        assert_eq!(parsed, policy);

        // Verify neodesk-core's real `toml::from_str` loader reads our output identically.
        fs::write(dir.path().join("kid.toml"), &rendered).expect("write toml");
        let loaded = AccountRestrictions::load_from(dir.path(), "kid");
        assert_eq!(loaded, policy);

        // Dotted keys, multiline arrays, literal strings, and inline tables are supported.
        let alt = r#"
            # Comment
            enabled = true
            app_mode = 'blocklist'
            blocked_apps = [
                "steam.desktop", # inline comment
                "discord.desktop",
            ]
            hardware = { allow_camera = false, allow_bluetooth = false }
            time.daily_limit_minutes = 60
        "#;
        let parsed_alt = parse_policy_toml(alt).expect("parse alt");
        assert!(parsed_alt.enabled);
        assert_eq!(parsed_alt.app_mode, AppRestrictionMode::Blocklist);
        assert_eq!(parsed_alt.blocked_apps, vec!["discord", "steam"]);
        assert!(!parsed_alt.hardware.allow_camera);
        assert!(!parsed_alt.hardware.allow_bluetooth);
        assert_eq!(parsed_alt.time.daily_limit_minutes, 60);

        // Rejects malformed types, invalid enums, and unknown keys.
        assert!(parse_policy_toml("enabled = \"yes\"").is_err());
        assert!(parse_policy_toml("web_mode = \"totally_invalid\"").is_err());
        assert!(parse_policy_toml("[unknown]\nfoo = 1\n").is_err());
        assert!(parse_policy_toml("unterminated = \"abc").is_err());
    }

    #[test]
    fn refuses_root_wheel_and_invalid_usernames_across_all_mutating_commands() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        for bad in ["root", "admin", "../kid", "greeter", "bad;user", "UPPER"] {
            env.pin_stdin = Some("enabled = true\n".to_owned());
            assert_eq!(run_with(&words(&["set-restrictions", bad]), &mut env), EXIT_REFUSED, "set {bad}");
            assert_eq!(run_with(&words(&["add-bonus-time", bad, "15"]), &mut env), EXIT_REFUSED, "bonus {bad}");
            assert_eq!(run_with(&words(&["reset-usage", bad]), &mut env), EXIT_REFUSED, "reset {bad}");
        }
        // clear-restrictions still refuses root and invalid usernames (while allowing wheel for M5 cleanup).
        for bad_clear in ["root", "../kid", "greeter", "bad;user", "UPPER"] {
            assert_eq!(
                run_with(&words(&["clear-restrictions", bad_clear]), &mut env),
                EXIT_REFUSED,
                "clear {bad_clear}"
            );
        }
        assert!(calls.borrow().is_empty(), "refused calls must never invoke external tools");
    }

    #[test]
    fn polkit_udev_wireplumber_and_nftables_rule_generators_are_exact_and_exempt_admins() {
        let kid_policy = AccountRestrictions {
            enabled: true,
            web_mode: WebRestrictionMode::Blocklist,
            blocked_domains: vec!["example.com".to_owned()],
            hardware: HardwareRestrictions {
                allow_usb_storage: false,
                allow_camera: false,
                allow_microphone: false,
                allow_bluetooth: false,
                allow_printers: false,
            },
            files: FileRestrictions { allow_external_drives: false, ..Default::default() },
            ..Default::default()
        };
        let disabled_policy = AccountRestrictions {
            enabled: false,
            web_mode: WebRestrictionMode::BlockAll,
            hardware: HardwareRestrictions { allow_camera: false, allow_usb_storage: false, ..Default::default() },
            ..Default::default()
        };
        let policies = vec![("kid".to_owned(), kid_policy.clone()), ("guest".to_owned(), disabled_policy)];
        let human_users = vec!["admin".to_owned(), "kid".to_owned(), "guest".to_owned()];

        let polkit_js = render_polkit_rules(&policies).expect("polkit rules");
        assert!(polkit_js.contains("subject.isInGroup(\"wheel\")"));
        assert!(polkit_js.contains("\"kid\": true"));
        assert!(!polkit_js.contains("\"guest\""));
        assert!(polkit_js.contains("org.freedesktop.udisks2."));
        assert!(polkit_js.contains("org.bluez."));
        assert!(polkit_js.contains("org.opensuse.cupspkhelper."));
        assert!(render_polkit_rules(&[]).is_none());

        // M3: udev removes uaccess so VT switches cannot restore camera access to blocked users,
        // while preserving rw access for wheel and unrestricted human users.
        let udev = render_udev_rules(&policies, &human_users).expect("udev rules");
        assert!(udev.contains("SUBSYSTEM==\"video4linux\""));
        assert!(udev.contains("TAG-=\"uaccess\", MODE=\"0660\""));
        assert!(udev.contains("RUN+=\"/usr/bin/setfacl -m g:wheel:rw-,u:admin:rw-,u:guest:rw-,u:kid:--- %N\""));
        assert!(render_udev_rules(&[], &human_users).is_none());

        let wp = render_wireplumber_user_conf(&kid_policy).expect("wireplumber conf");
        assert!(wp.contains("monitor.alsa.rules"));
        assert!(wp.contains("monitor.bluez.rules"));
        assert!(wp.contains("Audio/Source"));
        assert!(wp.contains("node.disabled = true"));

        let sd_dropin = render_wireplumber_systemd_dropin(Path::new("/var/lib/neodesk/wireplumber/1001"));
        assert_eq!(sd_dropin, "[Service]\nEnvironment=WIREPLUMBER_CONFIG_DIR=/var/lib/neodesk/wireplumber/1001\n");

        // H2: full egress confinement for filtered UIDs (loopback proxy + loopback DNS only, reject all else).
        let nft_active = render_nftables_ruleset(&[0, 500, 1001, 1002, 1001, 65_534]);
        assert!(nft_active.starts_with("destroy table inet neodesk_restrictions\n"));
        assert!(nft_active.contains("table inet neodesk_restrictions {"));
        assert!(
            nft_active.contains("meta skuid { 1001, 1002 } oifname \"lo\" ip daddr 127.0.0.1 tcp dport 3129 accept")
        );
        assert!(
            nft_active
                .contains("meta skuid { 1001, 1002 } oifname \"lo\" meta l4proto { tcp, udp } th dport 53 accept")
        );
        assert!(nft_active.contains("meta skuid { 1001, 1002 } reject with icmpx type admin-prohibited"));
        assert!(!nft_active.contains("80, 443"));
        assert!(!nft_active.contains("skuid 0"));
        assert!(!nft_active.contains("skuid 500"));
        assert!(!nft_active.contains("skuid 65534"));

        let nft_empty = render_nftables_ruleset(&[]);
        assert_eq!(nft_empty, "destroy table inet neodesk_restrictions\n");
        assert!(!nft_empty.contains("chain output"));
    }

    #[test]
    fn set_and_clear_restrictions_use_root_wireplumber_state_and_clean_up_idempotently() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        // C1 + H6: even if $HOME/.config is a planted symlink trap, helper must NEVER touch $HOME!
        let trap_dir = dir.path().join("etc-trap");
        fs::create_dir_all(&trap_dir).expect("trap dir");
        symlink(&trap_dir, dir.path().join("home/kid/.config")).expect("symlink ~/.config");

        let blocked_secret = dir.path().join("home/admin/Secret");
        let allowed_public = dir.path().join("home/admin/Public");
        fs::create_dir_all(&blocked_secret).expect("secret");
        fs::create_dir_all(&allowed_public).expect("public");
        fs::create_dir_all(&env.dev_dir).expect("dev");
        fs::write(env.dev_dir.join("video0"), b"").expect("video0");

        let policy_toml = format!(
            "enabled = true\n\
             web_mode = \"allowlist\"\n\
             allowed_domains = [\"wikipedia.org\"]\n\
             [hardware]\n\
             allow_usb_storage = false\n\
             allow_camera = false\n\
             allow_microphone = false\n\
             allow_bluetooth = false\n\
             allow_printers = false\n\
             [files]\n\
             allow_external_drives = false\n\
             read_only_files = true\n\
             blocked_paths = [\"{}\"]\n\
             allowed_paths = [\"{}\"]\n",
            blocked_secret.display(),
            allowed_public.display()
        );
        env.pin_stdin = Some(policy_toml);
        assert_eq!(run_with(&words(&["set-restrictions", "kid"]), &mut env), EXIT_OK);

        assert!(env.restrictions_dir.join("kid.toml").is_file());
        assert!(env.polkit_rules_dir.join(POLKIT_RULES_FILE).is_file());
        assert!(env.udev_rules_dir.join(UDEV_RULES_FILE).is_file());
        assert!(env.profile_d_dir.join(PROFILE_SCRIPT_FILE).is_file());

        // C1 + H6: WirePlumber drop-in lives strictly in root-owned state dir + systemd user@<uid>.service.d.
        let wp_dropin = env.wireplumber_state_dir.join("1001/wireplumber.conf.d").join(WIREPLUMBER_DROPIN_FILE);
        let sd_dropin = env.systemd_system_dir.join("user@1001.service.d").join(WIREPLUMBER_DROPIN_FILE);
        assert!(wp_dropin.is_file());
        assert_eq!(fs::metadata(&wp_dropin).expect("wp meta").permissions().mode() & 0o777, 0o644);
        assert_eq!(
            fs::metadata(env.wireplumber_state_dir.join("1001/wireplumber.conf.d"))
                .expect("wp dir meta")
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        let sd_text = fs::read_to_string(&sd_dropin).expect("systemd dropin");
        assert!(sd_text.contains("Environment=WIREPLUMBER_CONFIG_DIR="));
        assert!(sd_text.contains("var/lib/neodesk/wireplumber/1001"));
        assert!(!trap_dir.join("wireplumber").exists(), "must NEVER write inside $HOME/.config");
        assert!(!env.wireplumber_state_dir.join("1000").exists(), "wheel admin must never get WirePlumber drop-in");

        let ran = calls.borrow();
        // H3: nftables MUST execute first before udevadm, systemctl daemon-reload, or setfacl!
        let nft_idx = ran.iter().position(|c| c == &[NFT, "-f", "-"]).expect("nft called");
        let udev_idx = ran.iter().position(|c| c.first().map(String::as_str) == Some(UDEVADM)).expect("udev called");
        let sd_idx = ran.iter().position(|c| c == &[SYSTEMCTL, "daemon-reload"]).expect("daemon-reload called");
        let acl_idx = ran.iter().position(|c| c.first().map(String::as_str) == Some(SETFACL)).expect("setfacl called");
        assert!(nft_idx < udev_idx && udev_idx < sd_idx && sd_idx < acl_idx, "bad enforcement order: {ran:?}");

        let blocked_str = blocked_secret.display().to_string();
        let allowed_str = allowed_public.display().to_string();
        assert!(ran.iter().any(|c| c.contains(&"u:kid:---".to_owned()) && c.iter().any(|a| a.ends_with("video0"))));
        assert!(ran.iter().any(|c| c.contains(&"u:kid:---".to_owned()) && c.contains(&blocked_str)));
        assert!(
            ran.iter().any(|c| c == &[SETFACL, "-P", "-R", "-m", "u:kid:r-X,d:u:kid:r-X", "--", allowed_str.as_str()])
        );
        assert!(ran.iter().any(|c| c.contains(&"-P".to_owned()) && c.contains(&"u::r-X,u:kid:r-X".to_owned())));
        for c in ran.iter().filter(|c| c.first().map(String::as_str) == Some(SETFACL) && c.contains(&"-R".to_owned())) {
            assert!(c.contains(&"-P".to_owned()), "setfacl -R without -P: {c:?}");
        }
        drop(ran);

        // Clearing removes policy, Polkit rule, udev rule, root WirePlumber + systemd drop-ins, and cleans ACLs.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["clear-restrictions", "kid"]), &mut env), EXIT_OK);
        assert!(!env.restrictions_dir.join("kid.toml").exists());
        assert!(!env.polkit_rules_dir.join(POLKIT_RULES_FILE).exists());
        assert!(!env.udev_rules_dir.join(UDEV_RULES_FILE).exists());
        assert!(!wp_dropin.exists());
        assert!(!sd_dropin.exists());
        let cleanup_ran = calls.borrow();
        assert!(cleanup_ran.iter().any(|c| c == &[SYSTEMCTL, "daemon-reload"]));
        assert!(cleanup_ran.iter().any(|c| c.contains(&"-x".to_owned()) && c.contains(&"u:kid".to_owned())));
        assert!(cleanup_ran.iter().any(|c| c.contains(&"-x".to_owned()) && c.contains(&"u:kid,d:u:kid".to_owned())));
        assert!(cleanup_ran.iter().any(|c| c.contains(&"u::rwX".to_owned())));
    }

    #[test]
    fn write_atomic_0644_replaces_symlinks_without_following_and_sets_0644() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"untouched").expect("victim");
        let dest = dir.path().join("target.conf");
        symlink(&victim, &dest).expect("symlink dest");

        write_atomic_0644(&dest, "safe-content\n").expect("atomic write");
        assert!(!fs::symlink_metadata(&dest).expect("lstat dest").file_type().is_symlink());
        assert_eq!(fs::metadata(&dest).expect("meta dest").permissions().mode() & 0o777, 0o644);
        assert_eq!(fs::read_to_string(&dest).expect("read dest"), "safe-content\n");
        assert_eq!(fs::read(&victim).expect("victim untouched"), b"untouched");
    }

    #[test]
    fn h3_apply_all_isolates_subsystem_failures_and_never_aborts_boot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            // Simulate nft returning non-zero error; remaining subsystems must still run!
            i32::from(argv.first().copied() == Some(NFT))
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        // Break polkit_rules_dir by putting a regular file at its path; profile/udev/wireplumber/acls must still succeed!
        fs::create_dir_all(env.polkit_rules_dir.parent().expect("polkit parent")).expect("mkdir polkit parent");
        fs::write(&env.polkit_rules_dir, b"not-a-directory").expect("poison polkit dir");

        let policy = AccountRestrictions {
            enabled: true,
            web_mode: WebRestrictionMode::BlockAll,
            hardware: HardwareRestrictions {
                allow_usb_storage: false,
                allow_camera: false,
                allow_microphone: false,
                ..Default::default()
            },
            ..Default::default()
        };
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions dir");
        fs::write(env.restrictions_dir.join("kid.toml"), render_policy_toml(&policy)).expect("kid toml");

        assert_eq!(run_with(&words(&["enforce-restrictions"]), &mut env), EXIT_OK);
        assert!(env.profile_d_dir.join(PROFILE_SCRIPT_FILE).is_file());
        assert!(env.udev_rules_dir.join(UDEV_RULES_FILE).is_file());
        assert!(env.wireplumber_state_dir.join("1001/wireplumber.conf.d").join(WIREPLUMBER_DROPIN_FILE).is_file());
        assert!(env.systemd_system_dir.join("user@1001.service.d").join(WIREPLUMBER_DROPIN_FILE).is_file());
    }

    #[test]
    fn h8_m8_acls_reject_symlinks_and_unlock_nested_allowed_trees() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let admin_home = dir.path().join("home/admin");
        let shared_dir = admin_home.join("Shared");
        let public_dir = shared_dir.join("Public");
        fs::create_dir_all(&public_dir).expect("public dir");

        let outside_dir = dir.path().join("outside-target");
        fs::create_dir_all(outside_dir.join("sub")).expect("outside sub");
        let leaf_link = dir.path().join("home/kid/leaf-link");
        let mid_link = dir.path().join("home/kid/mid-link");
        symlink(&outside_dir, &leaf_link).expect("leaf symlink");
        symlink(&outside_dir, &mid_link).expect("mid symlink");
        let through_mid = mid_link.join("sub");
        fs::remove_dir_all(dir.path().join("home/kid/Documents")).expect("rm docs");
        symlink(&outside_dir, dir.path().join("home/kid/Documents")).expect("symlink docs");

        assert!(verify_no_symlink_abs(&leaf_link).is_none(), "leaf symlink must be rejected");
        assert!(verify_no_symlink_abs(&through_mid).is_none(), "intermediate symlink must be rejected");
        assert!(verify_no_symlink_abs(&public_dir).is_some(), "real nested dir must pass");

        let admin_str = admin_home.display().to_string();
        let shared_str = shared_dir.display().to_string();
        let public_str = public_dir.display().to_string();
        let leaf_str = leaf_link.display().to_string();
        let through_str = through_mid.display().to_string();
        let outside_str = outside_dir.display().to_string();

        env.pin_stdin = Some(format!(
            "enabled = true\n\
             [files]\n\
             read_only_files = false\n\
             blocked_paths = [\"{admin_str}\", \"{leaf_str}\", \"{through_str}\"]\n\
             allowed_paths = [\"{public_str}\", \"{leaf_str}\"]\n"
        ));
        assert_eq!(run_with(&words(&["set-restrictions", "kid"]), &mut env), EXIT_OK);

        let ran = calls.borrow();
        assert!(!ran.iter().any(|c| c.contains(&leaf_str)));
        assert!(!ran.iter().any(|c| c.contains(&through_str)));
        assert!(!ran.iter().any(|c| c.contains(&outside_str)));
        assert!(ran.iter().any(|c| c == &[SETFACL, "-P", "-m", "u:kid:--x", "--", admin_str.as_str()]));
        assert!(ran.iter().any(|c| c == &[SETFACL, "-P", "-m", "u:kid:--x", "--", shared_str.as_str()]));
        assert!(
            ran.iter().any(|c| c == &[SETFACL, "-P", "-R", "-m", "u:kid:rwX,d:u:kid:rwX", "--", public_str.as_str()])
        );
        drop(ran);

        let state = load_acl_state(&env.usage_dir, "kid");
        assert!(state.ancestor_paths.contains(&admin_str));
        assert!(state.ancestor_paths.contains(&shared_str));
        assert!(state.allowed_dirs.contains(&public_str));

        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["clear-restrictions", "kid"]), &mut env), EXIT_OK);
        let cleaned = calls.borrow();
        assert!(cleaned.iter().any(|c| c == &[SETFACL, "-P", "-x", "u:kid", "--", admin_str.as_str()]));
        assert!(cleaned.iter().any(|c| c == &[SETFACL, "-P", "-x", "u:kid", "--", shared_str.as_str()]));
        assert!(cleaned.iter().any(|c| c == &[SETFACL, "-P", "-R", "-x", "u:kid,d:u:kid", "--", public_str.as_str()]));
    }

    #[test]
    fn h9_acls_skip_futile_deny_on_user_owned_paths() {
        let self_uid = current_effective_uid();
        if self_uid < MIN_HUMAN_UID || self_uid == NOBODY_UID {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        let owned_dir = dir.path().join("home/owneruser/Private");
        fs::create_dir_all(&owned_dir).expect("owned dir");
        fs::write(
            &env.passwd_file,
            format!(
                "root:x:0:0:root:/root:/bin/bash\n\
                 admin:x:1099:1099:Admin:{}/home/admin:/bin/bash\n\
                 owneruser:x:{self_uid}:{self_uid}:Owner:{}/home/owneruser:/bin/bash\n",
                dir.path().display(),
                dir.path().display(),
            ),
        )
        .expect("passwd self_uid");
        fs::write(&env.group_file, "root:x:0:\nwheel:x:998:admin\n").expect("group");

        env.pin_stdin = Some(format!("enabled = true\n[files]\nblocked_paths = [\"{}\"]\n", owned_dir.display()));
        assert_eq!(run_with(&words(&["set-restrictions", "owneruser"]), &mut env), EXIT_OK);
        assert!(
            !calls.borrow().iter().any(|c| c.contains(&"u:owneruser:---".to_owned())),
            "must skip futile named-user deny ACL on path owned by the target user"
        );
    }

    #[test]
    fn h7_m1_guest_enable_disable_and_reset_guest_home_wipe_dotfiles_and_copy_skel() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::write(&env.passwd_file, "root:x:0:0:root:/root:/bin/bash\nadmin:x:1000:1000:Admin:/home/admin:/bin/bash\n")
            .expect("passwd");
        fs::write(&env.group_file, "wheel:x:998:admin\n").expect("group");

        // Plant legacy tmpfiles rule to verify enable-guest removes it and enables neodesk-guest-reset.service.
        fs::create_dir_all(&env.tmpfiles_dir).expect("tmpfiles dir");
        fs::write(env.tmpfiles_dir.join(GUEST_TMPFILES_FILE), "legacy\n").expect("legacy tmpfiles");

        assert_eq!(run_with(&words(&["enable-guest"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        let useradd = invoked.iter().find(|c| c.first().map(String::as_str) == Some(USERADD)).expect("useradd invoked");
        // H7: guest MUST only belong to `-G seat`, NEVER input/audio/video!
        assert!(useradd.windows(2).any(|w| w == ["-G", "seat"]), "expected -G seat only: {useradd:?}");
        assert!(!useradd.iter().any(|a| a.contains("input") || a.contains("audio") || a.contains("video")));
        assert!(invoked.iter().any(|c| c == &[PASSWD, "-d", "--", "guest"]));
        assert!(invoked.iter().any(|c| c == &[SYSTEMCTL, "enable", GUEST_RESET_SERVICE]));
        drop(invoked);
        assert!(!env.tmpfiles_dir.join(GUEST_TMPFILES_FILE).exists(), "legacy tmpfiles must be removed");

        // If guest already has a PIN record, enable-guest must NOT clear password with `passwd -d`.
        calls.borrow_mut().clear();
        fs::create_dir_all(&env.pins_dir).expect("pins");
        fs::write(env.pins_dir.join("guest.toml"), "hash = \"dummy\"\n").expect("guest pin");
        assert_eq!(run_with(&words(&["enable-guest"]), &mut env), EXIT_OK);
        assert!(!calls.borrow().iter().any(|c| c.first().map(String::as_str) == Some(PASSWD)));

        // M1: reset-guest-home wipes ALL files and dotfiles, recreates 0700, copies skel (including dotfiles),
        // never follows planted symlinks inside guest home, and refuses symlinked guest home itself.
        fs::write(
            &env.passwd_file,
            format!(
                "root:x:0:0:root:/root:/bin/bash\n\
                 guest:x:1002:1002:Guest:{}:/bin/bash\n",
                env.guest_home_dir.display()
            ),
        )
        .expect("passwd with guest");
        fs::create_dir_all(env.guest_home_dir.join(".mozilla/firefox")).expect("mozilla");
        fs::write(env.guest_home_dir.join(".mozilla/firefox/cookies.sqlite"), b"secret").expect("cookies");
        fs::create_dir_all(env.guest_home_dir.join(".config/app")).expect("dotconfig");
        fs::write(env.guest_home_dir.join(".secret"), b"token").expect("secret");
        fs::write(env.guest_home_dir.join("notes.txt"), b"leftover").expect("notes");
        let outside_victim = dir.path().join("outside-victim.txt");
        fs::write(&outside_victim, b"do-not-delete").expect("victim");
        symlink(&outside_victim, env.guest_home_dir.join(".evil-link")).expect("evil symlink");

        fs::create_dir_all(env.skel_dir.join(".config/neodesk")).expect("skel config");
        fs::write(env.skel_dir.join(".bashrc"), b"# skel bashrc\n").expect("skel bashrc");
        fs::write(env.skel_dir.join(".config/neodesk/init.toml"), b"fresh = true\n").expect("skel init");

        assert_eq!(run_with(&words(&["reset-guest-home"]), &mut env), EXIT_OK);
        assert_eq!(fs::metadata(&env.guest_home_dir).expect("guest meta").permissions().mode() & 0o777, 0o700);
        assert!(!env.guest_home_dir.join(".mozilla").exists());
        assert!(!env.guest_home_dir.join(".secret").exists());
        assert!(!env.guest_home_dir.join("notes.txt").exists());
        assert!(!env.guest_home_dir.join(".evil-link").exists());
        assert_eq!(fs::read(&outside_victim).expect("victim preserved"), b"do-not-delete");
        assert_eq!(fs::read_to_string(env.guest_home_dir.join(".bashrc")).expect("bashrc"), "# skel bashrc\n");
        assert_eq!(
            fs::read_to_string(env.guest_home_dir.join(".config/neodesk/init.toml")).expect("init"),
            "fresh = true\n"
        );

        // Refuse if guest home itself is replaced by a symlink!
        fs::remove_dir_all(&env.guest_home_dir).expect("rm guest home");
        let trap = dir.path().join("trap-home");
        fs::create_dir_all(&trap).expect("trap");
        symlink(&trap, &env.guest_home_dir).expect("symlink guest home");
        assert_eq!(run_with(&words(&["reset-guest-home"]), &mut env), EXIT_REFUSED);
        assert!(trap.is_dir(), "symlink target must remain untouched");

        // Disable-guest terminates session, locks/removes user, disables reset service, and removes tmpfiles.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["disable-guest"]), &mut env), EXIT_OK);
        assert!(!env.tmpfiles_dir.join(GUEST_TMPFILES_FILE).exists());
        assert!(calls.borrow().iter().any(|c| c == &[LOGINCTL, "terminate-user", "--", "guest"]));
        assert!(calls.borrow().iter().any(|c| c == &[SYSTEMCTL, "disable", GUEST_RESET_SERVICE]));
        assert!(calls.borrow().iter().any(|c| c.first().map(String::as_str) == Some(USERDEL)));
    }

    #[test]
    fn m5_promoted_wheel_user_is_cleaned_up_by_enforce_and_clear_restrictions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let blocked_dir = dir.path().join("home/admin/Vault");
        fs::create_dir_all(&blocked_dir).expect("vault");
        fs::create_dir_all(&env.dev_dir).expect("dev");
        fs::write(env.dev_dir.join("video0"), b"").expect("video0");

        env.pin_stdin = Some(format!(
            "enabled = true\n\
             web_mode = \"block_all\"\n\
             [hardware]\n\
             allow_usb_storage = false\n\
             allow_camera = false\n\
             allow_microphone = false\n\
             [files]\n\
             blocked_paths = [\"{}\"]\n",
            blocked_dir.display()
        ));
        assert_eq!(run_with(&words(&["set-restrictions", "kid"]), &mut env), EXIT_OK);
        assert!(env.restrictions_dir.join("kid.toml").is_file());
        assert!(acl_state_path(&env.usage_dir, "kid").is_file());
        let wp_dropin = env.wireplumber_state_dir.join("1001/wireplumber.conf.d").join(WIREPLUMBER_DROPIN_FILE);
        let sd_dropin = env.systemd_system_dir.join("user@1001.service.d").join(WIREPLUMBER_DROPIN_FILE);
        assert!(wp_dropin.is_file());
        assert!(sd_dropin.is_file());

        // Promote `kid` to `wheel` admin group!
        fs::write(&env.group_file, "root:x:0:\nwheel:x:998:admin,kid\nstorage:x:997:admin,kid\n").expect("promote kid");
        calls.borrow_mut().clear();

        // Running enforce-restrictions MUST delete stale policy, ACLs, .acl-state, WirePlumber, systemd drop-ins!
        assert_eq!(run_with(&words(&["enforce-restrictions"]), &mut env), EXIT_OK);
        assert!(!env.restrictions_dir.join("kid.toml").exists(), "promoted wheel policy must be removed");
        assert!(!acl_state_path(&env.usage_dir, "kid").exists(), "promoted wheel acl-state must be removed");
        assert!(!wp_dropin.exists(), "promoted wheel WirePlumber drop-in must be removed");
        assert!(!sd_dropin.exists(), "promoted wheel systemd drop-in must be removed");
        assert!(!env.polkit_rules_dir.join(POLKIT_RULES_FILE).exists());
        assert!(!env.udev_rules_dir.join(UDEV_RULES_FILE).exists());
        let ran = calls.borrow();
        assert!(ran.iter().any(|c| c == &[SYSTEMCTL, "daemon-reload"]));
        assert!(ran.iter().any(|c| c.contains(&"-x".to_owned()) && c.contains(&"u:kid".to_owned())));
        drop(ran);

        // Also verify clear-restrictions explicitly succeeds for a wheel user with a stray policy file.
        fs::write(env.restrictions_dir.join("kid.toml"), "enabled = true\n").expect("stray kid policy");
        assert_eq!(run_with(&words(&["clear-restrictions", "kid"]), &mut env), EXIT_OK);
        assert!(!env.restrictions_dir.join("kid.toml").exists());
    }

    #[test]
    fn usage_tracking_bonus_time_flock_warnings_and_session_termination_work_end_to_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let policy = AccountRestrictions {
            enabled: true,
            time: TimeRestrictions {
                daily_limit_minutes: 10,
                session_limit_minutes: 0,
                schedule_enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions dir");
        fs::write(env.restrictions_dir.join("kid.toml"), render_policy_toml(&policy)).expect("write kid policy");

        // Validate loginctl parser skips manager/greeter rows and deduplicates sessions.
        let sample_loginctl = "\
            3 1000 admin seat0 1100 user    tty1 no -\n\
            4 1000 admin -     1168 manager -    no -\n\
            5 1001 kid   seat0 1400 user    tty2 no -\n\
            6 1001 kid   -     1405 manager -    no -\n\
            7 970  greeter seat0 900 greeter tty1 no -\n";
        let active = parse_loginctl_active_users(sample_loginctl);
        assert!(active.contains("kid"));
        assert!(active.contains("admin"));
        assert!(!active.contains("greeter"));

        // Seed 4 minutes used -> tick #5 hits 5 minutes remaining -> emits warn-5.
        fs::create_dir_all(&env.usage_dir).expect("usage dir");
        fs::write(
            env.usage_dir.join("kid.toml"),
            render_usage_toml(&UsageRecord {
                date: "2026-12-27".to_owned(),
                used_minutes: 4,
                bonus_minutes: 0,
                session_minutes: 4,
            }),
        )
        .expect("seed usage");

        let ev5 = enforce_time_tick(&active, "sun", 14, "2026-12-27", &mut env).expect("tick 5");
        assert_eq!(ev5, vec![("kid".to_owned(), "warn-5".to_owned())]);
        assert_eq!(UsageRecord::load_from(&env.usage_dir, "kid").used_minutes, 5);
        assert!(env.usage_dir.join(".kid.lock").is_file(), "M4: flock lock file must be created");

        // Advance to 8 used -> tick #9 hits 1 minute remaining -> emits warn-1.
        fs::write(
            env.usage_dir.join("kid.toml"),
            render_usage_toml(&UsageRecord {
                date: "2026-12-27".to_owned(),
                used_minutes: 8,
                bonus_minutes: 0,
                session_minutes: 8,
            }),
        )
        .expect("seed 8");
        let ev1 = enforce_time_tick(&active, "sun", 14, "2026-12-27", &mut env).expect("tick 9");
        assert_eq!(ev1, vec![("kid".to_owned(), "warn-1".to_owned())]);

        // Tick #10 hits daily limit -> terminates session via loginctl and resets session_minutes to 0!
        let ev_end = enforce_time_tick(&active, "sun", 14, "2026-12-27", &mut env).expect("tick 10");
        assert_eq!(ev_end, vec![("kid".to_owned(), "terminated".to_owned())]);
        assert!(calls.borrow().iter().any(|c| c == &[LOGINCTL, "terminate-user", "--", "kid"]));
        let after = UsageRecord::load_from(&env.usage_dir, "kid");
        assert_eq!(after.used_minutes, 10);
        assert_eq!(after.session_minutes, 0);

        // Granting bonus time extends limit; invalid bonus ranges are refused.
        assert_eq!(run_with(&words(&["add-bonus-time", "kid", "0"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["add-bonus-time", "kid", "241"]), &mut env), EXIT_REFUSED);
        add_bonus_time_for_date("kid", 15, "2026-12-27", &env.usage_dir).expect("add bonus");
        assert_eq!(UsageRecord::load_from(&env.usage_dir, "kid").bonus_minutes, 15);

        // Reset usage clears used_minutes & session_minutes cleanly.
        reset_usage_for_date("kid", "2026-12-27", &env.usage_dir).expect("reset usage");
        let reset = UsageRecord::load_from(&env.usage_dir, "kid");
        assert_eq!(reset.used_minutes, 0);
        assert_eq!(reset.session_minutes, 0);
        assert_eq!(reset.bonus_minutes, 15);
    }

    #[test]
    fn m4_usage_flock_serializes_concurrent_bonus_updates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let usage_dir = dir.path().join("usage");
        fs::create_dir_all(&usage_dir).expect("usage dir");

        let dir_a = usage_dir.clone();
        let dir_b = usage_dir.clone();
        let t1 = thread::spawn(move || {
            for _ in 0..10 {
                add_bonus_time_for_date("kid", 1, "2026-12-27", &dir_a).expect("t1 bonus");
            }
        });
        let t2 = thread::spawn(move || {
            for _ in 0..10 {
                add_bonus_time_for_date("kid", 1, "2026-12-27", &dir_b).expect("t2 bonus");
            }
        });
        t1.join().expect("t1 join");
        t2.join().expect("t2 join");
        assert!(usage_dir.join(".kid.lock").is_file());
        assert_eq!(UsageRecord::load_from(&usage_dir, "kid").bonus_minutes, 20);
    }

    #[test]
    fn m7_check_time_enforces_schedule_daily_and_session_limits_and_exempts_root_and_wheel() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |_: &[&str]| 0;
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let policy = AccountRestrictions {
            enabled: true,
            time: TimeRestrictions {
                daily_limit_minutes: 60,
                session_limit_minutes: 30,
                schedule_enabled: true,
                start_hour: 9,
                end_hour: 20,
                allowed_days: vec!["mon".to_owned(), "tue".to_owned()],
            },
            ..Default::default()
        };
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions dir");
        fs::write(env.restrictions_dir.join("kid.toml"), render_policy_toml(&policy)).expect("kid policy");
        fs::write(env.restrictions_dir.join("admin.toml"), render_policy_toml(&policy)).expect("stray admin policy");

        // Root, wheel admin, greetd `greeter`, and non-restrictable usernames (`john.doe`) are ALWAYS
        // permitted so PAM `account required` can never break the login screen or non-policy users (`M7`).
        assert!(check_time_at("root", "sun", 23, "2026-12-27", &env).is_ok());
        assert!(check_time_at("admin", "sun", 23, "2026-12-27", &env).is_ok());
        assert!(check_time_at("greeter", "sun", 23, "2026-12-27", &env).is_ok());
        assert!(check_time_at("john.doe", "sun", 23, "2026-12-27", &env).is_ok());
        assert_eq!(run_with(&words(&["check-time", "root"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["check-time", "admin"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["check-time", "greeter"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["check-time", "john.doe"]), &mut env), EXIT_OK);

        // Missing both CLI arg and PAM_USER is refused; PAM_USER fallback works.
        assert!(matches!(check_time_with_pam_user(None, None, &env), Err(HelperError::Refused(_))));
        assert!(check_time_with_pam_user(None, Some("admin"), &env).is_ok());

        // Within schedule and under limits -> allowed.
        fs::create_dir_all(&env.usage_dir).expect("usage dir");
        fs::write(
            env.usage_dir.join("kid.toml"),
            render_usage_toml(&UsageRecord {
                date: "2026-12-28".to_owned(),
                used_minutes: 20,
                bonus_minutes: 0,
                session_minutes: 10,
            }),
        )
        .expect("usage ok");
        assert!(check_time_at("kid", "mon", 14, "2026-12-28", &env).is_ok());

        // Outside allowed hours or disallowed day -> refused.
        assert!(matches!(check_time_at("kid", "mon", 21, "2026-12-28", &env), Err(HelperError::Refused(_))));
        assert!(matches!(check_time_at("kid", "sun", 14, "2026-12-28", &env), Err(HelperError::Refused(_))));

        // Daily limit exhausted -> refused.
        fs::write(
            env.usage_dir.join("kid.toml"),
            render_usage_toml(&UsageRecord {
                date: "2026-12-28".to_owned(),
                used_minutes: 60,
                bonus_minutes: 0,
                session_minutes: 10,
            }),
        )
        .expect("usage daily maxed");
        assert!(matches!(check_time_at("kid", "mon", 14, "2026-12-28", &env), Err(HelperError::Refused(_))));

        // Session limit exhausted -> refused.
        fs::write(
            env.usage_dir.join("kid.toml"),
            render_usage_toml(&UsageRecord {
                date: "2026-12-28".to_owned(),
                used_minutes: 30,
                bonus_minutes: 0,
                session_minutes: 30,
            }),
        )
        .expect("usage session maxed");
        assert!(matches!(check_time_at("kid", "mon", 14, "2026-12-28", &env), Err(HelperError::Refused(_))));
    }

    #[test]
    fn http_connect_parsing_and_proc_net_tcp_uid_lookup() {
        // 1. Request parser tests (CONNECT, plain HTTP, Host mismatch smuggling).
        assert_eq!(
            parse_proxy_request_head("CONNECT www.Example.COM:443 HTTP/1.1\r\nHost: www.example.com:443"),
            Ok(ProxyRequest::Connect { host: "www.example.com".to_owned(), port: 443 })
        );
        assert_eq!(
            parse_proxy_request_head("CONNECT [::1]:8443 HTTP/1.1\r\nHost: [::1]:8443"),
            Ok(ProxyRequest::Connect { host: "::1".to_owned(), port: 8443 })
        );
        let http = parse_proxy_request_head(
            "GET http://khanacademy.org/math?x=1 HTTP/1.1\r\nHost: khanacademy.org\r\nProxy-Connection: keep-alive",
        )
        .expect("parse http");
        match http {
            ProxyRequest::Http { method, host, port, origin_target, headers, .. } => {
                assert_eq!(method, "GET");
                assert_eq!(host, "khanacademy.org");
                assert_eq!(port, 80);
                assert_eq!(origin_target, "/math?x=1");
                assert!(headers.iter().any(|(k, v)| k == "Connection" && v == "close"));
                assert!(!headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("proxy-connection")));
            }
            ProxyRequest::Connect { .. } => panic!("expected Http"),
        }
        assert!(
            parse_proxy_request_head("GET http://allowed.org/ HTTP/1.1\r\nHost: blocked.org").is_err(),
            "host mismatch must be rejected"
        );
        assert!(
            parse_proxy_request_head("CONNECT allowed.org:443 HTTP/1.1\r\nHost: blocked.org:443").is_err(),
            "CONNECT host mismatch must be rejected"
        );

        // 2. /proc/net/tcp peer UID lookup test (endian-safe on host architecture).
        let client = SocketAddr::from(([127, 0, 0, 1], 45_000));
        let server = SocketAddr::from(([127, 0, 0, 1], RESTRICTIONS_PROXY_PORT));
        let proc_tcp = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             \x20  0: {} {} 01 00000000:00000000 00:00000000 00000000     0        0 1001\n\
             \x20  1: {} {} 01 00000000:00000000 00:00000000 00000000  1001        0 1002\n",
            format_proc_ipv4(Ipv4Addr::LOCALHOST, RESTRICTIONS_PROXY_PORT),
            format_proc_ipv4(Ipv4Addr::LOCALHOST, 45_000),
            format_proc_ipv4(Ipv4Addr::LOCALHOST, 45_000),
            format_proc_ipv4(Ipv4Addr::LOCALHOST, RESTRICTIONS_PROXY_PORT),
        );
        assert_eq!(lookup_peer_uid_in_proc_net(&proc_tcp, client, server), Some(1001));

        // 2b. /proc/net/tcp6 peer UID lookup test.
        let client6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 45_001);
        let server6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), RESTRICTIONS_PROXY_PORT);
        let proc_tcp6 = format!(
            "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             \x20  0: {} {} 01 00000000:00000000 00:00000000 00:00000000  1002        0 2002\n",
            format_proc_ipv6(Ipv6Addr::LOCALHOST, 45_001),
            format_proc_ipv6(Ipv6Addr::LOCALHOST, RESTRICTIONS_PROXY_PORT),
        );
        assert_eq!(lookup_peer_uid_in_proc_net(&proc_tcp6, client6, server6), Some(1002));
    }

    #[test]
    fn h1_m2_proxy_ssrf_ip_vetting_and_per_uid_connection_cap() {
        let fib_sample = "\
            Local:\n\
              +-- 10.10.11.170/31 1 0 0\n\
                 |-- 10.10.11.170\n\
                    /32 host LOCAL\n\
                 |-- 10.10.11.255\n\
                    /32 link BROADCAST\n";
        let if6_sample = "\
            00000000000000000000000000000001 01 80 10 80 lo\n\
            20010db8000000000000000000000042 02 40 00 80 wlan0\n";
        let mut local_ips = parse_local_ipv4_from_fib_trie(fib_sample);
        local_ips.extend(parse_local_ipv6_from_if_inet6(if6_sample));
        assert!(local_ips.contains(&IpAddr::V4(Ipv4Addr::new(10, 10, 11, 170))));
        assert!(!local_ips.contains(&IpAddr::V4(Ipv4Addr::new(10, 10, 11, 255))));
        assert!(local_ips.contains(&"2001:db8::42".parse::<IpAddr>().expect("v6")));

        for forbidden in [
            "127.0.0.1",
            "127.0.0.2",
            "0.0.0.0",
            "0.1.2.3",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:127.0.0.2",
            "::ffff:0.0.0.0",
            "::ffff:169.254.169.254",
            "::ffff:10.10.11.170",
            "10.10.11.170",
            "2001:db8::42",
        ] {
            let ip: IpAddr = forbidden.parse().expect("parse ip");
            assert!(is_forbidden_upstream_ip(ip, &local_ips), "{forbidden} MUST be forbidden");
        }
        for allowed in ["93.184.216.34", "1.1.1.1", "2606:2800:220:1:248:1893:25c8:1946"] {
            let ip: IpAddr = allowed.parse().expect("parse ip");
            assert!(!is_forbidden_upstream_ip(ip, &local_ips), "{allowed} should be allowed");
        }

        let tracker = ConnTracker::new();
        let mut guards_u1 = Vec::new();
        for _ in 0..MAX_CONNS_PER_UID {
            guards_u1.push(tracker.try_acquire(1001, MAX_PROXY_CONCURRENT_CONNS, MAX_CONNS_PER_UID).expect("slot"));
        }
        assert!(tracker.try_acquire(1001, MAX_PROXY_CONCURRENT_CONNS, MAX_CONNS_PER_UID).is_none());
        let guard_u2 = tracker.try_acquire(1002, MAX_PROXY_CONCURRENT_CONNS, MAX_CONNS_PER_UID).expect("u2 slot");
        guards_u1.pop();
        let replacement = tracker.try_acquire(1001, MAX_PROXY_CONCURRENT_CONNS, MAX_CONNS_PER_UID).expect("released");
        drop(replacement);
        drop(guard_u2);
        drop(guards_u1);
        assert_eq!(tracker.total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn h1_live_proxy_rejects_root_own_uid_and_ssrf_targets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |_: &[&str]| 0;
        let env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let cfg_check = ProxyConfig {
            restrictions_dir: env.restrictions_dir.clone(),
            passwd_file: env.passwd_file.clone(),
            group_file: env.group_file.clone(),
            own_uid: 1005,
            peer_uid_resolver: Arc::new(|_, _| Some(0)),
            allow_loopback_upstream_for_test: None,
        };
        assert!(matches!(resolve_peer_access(&cfg_check, Some(0)), ProxyPeerAccess::Reject(_)));
        assert!(matches!(resolve_peer_access(&cfg_check, Some(1005)), ProxyPeerAccess::Reject(_)));
        assert!(matches!(resolve_peer_access(&cfg_check, None), ProxyPeerAccess::Reject(_)));
        assert_eq!(resolve_peer_access(&cfg_check, Some(1000)), ProxyPeerAccess::AllowAdmin("admin".to_owned()));

        let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ssrf proxy");
        let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
        let req_idx = Arc::new(AtomicUsize::new(0));
        let req_idx_clone = Arc::clone(&req_idx);
        let cfg_live = ProxyConfig {
            restrictions_dir: env.restrictions_dir.clone(),
            passwd_file: env.passwd_file.clone(),
            group_file: env.group_file.clone(),
            own_uid: 1005,
            peer_uid_resolver: Arc::new(move |_, _| match req_idx_clone.fetch_add(1, Ordering::AcqRel) {
                0 => Some(0),
                1 => Some(1005),
                _ => Some(1000),
            }),
            allow_loopback_upstream_for_test: None,
        };
        let ssrf_requests: &[&str] = &[
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n",
            "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n",
            "CONNECT 127.0.0.1:3129 HTTP/1.1\r\nHost: 127.0.0.1:3129\r\n\r\n",
            "CONNECT 127.0.0.2:3129 HTTP/1.1\r\nHost: 127.0.0.2:3129\r\n\r\n",
            "CONNECT [::ffff:127.0.0.1]:3129 HTTP/1.1\r\nHost: [::ffff:127.0.0.1]:3129\r\n\r\n",
            "CONNECT [::1]:80 HTTP/1.1\r\nHost: [::1]:80\r\n\r\n",
            "CONNECT 0.0.0.0:3129 HTTP/1.1\r\nHost: 0.0.0.0:3129\r\n\r\n",
            "CONNECT 169.254.169.254:80 HTTP/1.1\r\nHost: 169.254.169.254:80\r\n\r\n",
            "CONNECT [fe80::1]:80 HTTP/1.1\r\nHost: [fe80::1]:80\r\n\r\n",
            "CONNECT [ff02::1]:80 HTTP/1.1\r\nHost: [ff02::1]:80\r\n\r\n",
        ];
        let count = ssrf_requests.len();
        let proxy_handle = thread::spawn(move || {
            serve_proxy_listener(&proxy_listener, &cfg_live, Some(count)).expect("serve ssrf tests");
        });
        for raw_req in ssrf_requests {
            let mut c = TcpStream::connect(proxy_addr).expect("connect ssrf");
            c.write_all(raw_req.as_bytes()).expect("write ssrf req");
            let mut resp = String::new();
            c.read_to_string(&mut resp).expect("read ssrf resp");
            assert!(resp.starts_with("HTTP/1.1 403 Forbidden\r\n"), "expected 403 for {raw_req:?}, got {resp:?}");
        }
        proxy_handle.join().expect("join ssrf proxy");
    }

    #[test]
    fn live_proxy_blocks_disallowed_tunnels_allowed_and_exempts_wheel_admins() {
        // End-to-end live loopback proxy test: blocked domain -> 403 HTML; allowed CONNECT & plain HTTP -> forwarded!
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |_: &[&str]| 0;
        let env = crate::tests::test_env(dir.path(), &mut run);
        seed_accounts(&env, dir.path());

        let kid_policy = AccountRestrictions {
            enabled: true,
            web_mode: WebRestrictionMode::Allowlist,
            allowed_domains: vec!["example.org".to_owned()],
            ..Default::default()
        };
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions dir");
        fs::write(env.restrictions_dir.join("kid.toml"), render_policy_toml(&kid_policy)).expect("kid policy");

        let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind upstream");
        let upstream_addr = upstream_listener.local_addr().expect("upstream addr");
        let upstream_port = upstream_addr.port();
        let upstream_handle = thread::spawn(move || {
            // Connection A: CONNECT raw tunnel echo.
            let (mut s, _) = upstream_listener.accept().expect("accept upstream connect");
            let mut buf = [0_u8; 5];
            s.read_exact(&mut buf).expect("read ping");
            assert_eq!(&buf, b"HELLO");
            s.write_all(b"WORLD").expect("write pong");
            drop(s);

            // Connection B: plain HTTP rewritten origin request.
            let (mut s2, _) = upstream_listener.accept().expect("accept upstream http");
            let (head, _) = read_http_head_and_remainder(&mut s2).expect("read upstream http head");
            assert!(head.starts_with("GET /hello HTTP/1.1\r\n"));
            assert!(head.contains("Connection: close"));
            s2.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .expect("write http ok");
        });

        let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind proxy");
        let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
        let cfg = ProxyConfig {
            restrictions_dir: env.restrictions_dir.clone(),
            passwd_file: env.passwd_file.clone(),
            group_file: env.group_file.clone(),
            own_uid: 0,
            peer_uid_resolver: Arc::new(|_, _| Some(1001)),
            allow_loopback_upstream_for_test: Some(upstream_addr),
        };
        let proxy_handle = thread::spawn(move || {
            serve_proxy_listener(&proxy_listener, &cfg, Some(3)).expect("serve 3 requests");
        });

        // Request 1: blocked domain returns 403 Forbidden HTML block page (HTML escaped).
        let mut c1 = TcpStream::connect(proxy_addr).expect("connect c1");
        c1.write_all(b"CONNECT blocked.example.com:443 HTTP/1.1\r\nHost: blocked.example.com:443\r\n\r\n")
            .expect("send blocked");
        let mut resp1 = String::new();
        c1.read_to_string(&mut resp1).expect("read 403");
        assert!(resp1.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(resp1.contains("Website Blocked"));
        assert!(resp1.contains("blocked.example.com"));

        // Request 2: allowed CONNECT tunnels bidirectionally to upstream echo server.
        let mut c2 = TcpStream::connect(proxy_addr).expect("connect c2");
        let req2 = format!("CONNECT 127.0.0.1:{upstream_port} HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\n\r\n");
        c2.write_all(req2.as_bytes()).expect("send connect");
        let mut hdr = [0_u8; 39];
        c2.read_exact(&mut hdr).expect("read 200");
        assert_eq!(&hdr, b"HTTP/1.1 200 Connection Established\r\n\r\n");
        c2.write_all(b"HELLO").expect("write HELLO");
        let mut pong = [0_u8; 5];
        c2.read_exact(&mut pong).expect("read WORLD");
        assert_eq!(&pong, b"WORLD");
        drop(c2);

        // Request 3: allowed plain HTTP GET rewrites target to origin form and forwards upstream reply.
        let mut c3 = TcpStream::connect(proxy_addr).expect("connect c3");
        let req3 = format!(
            "GET http://127.0.0.1:{upstream_port}/hello HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\nProxy-Connection: keep-alive\r\n\r\n"
        );
        c3.write_all(req3.as_bytes()).expect("send http get");
        let mut resp3 = String::new();
        c3.read_to_string(&mut resp3).expect("read http resp");
        assert!(resp3.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp3.ends_with("\r\n\r\nOK"));
        drop(c3);

        upstream_handle.join().expect("upstream join");
        proxy_handle.join().expect("proxy join");

        // Verify wheel admin UID resolves to unrestricted access even if a stray file exists.
        fs::write(env.restrictions_dir.join("admin.toml"), render_policy_toml(&kid_policy)).expect("stray admin");
        let admin_cfg = ProxyConfig {
            restrictions_dir: env.restrictions_dir.clone(),
            passwd_file: env.passwd_file.clone(),
            group_file: env.group_file.clone(),
            own_uid: 0,
            peer_uid_resolver: Arc::new(|_, _| Some(1000)),
            allow_loopback_upstream_for_test: None,
        };
        assert_eq!(
            resolve_peer_access(&admin_cfg, Some(1000)),
            ProxyPeerAccess::AllowAdmin("admin".to_owned()),
            "wheel admin must never be restricted by proxy"
        );
    }
}
