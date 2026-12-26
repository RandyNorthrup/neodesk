// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Polkit authentication agent protocol (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and
//! `polkit-agent-helper-1` PAM driver.
//!
//! Pure parsing, subject construction, identity resolution, and helper process management live here so every boundary
//! and failure mode is unit-tested without root privileges or a display.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use gio::prelude::*;

/// Polkit authority D-Bus name.
pub const POLKIT_BUS: &str = "org.freedesktop.PolicyKit1";
/// Polkit authority object path.
pub const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
/// Polkit authority interface name.
pub const AUTHORITY_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";

/// NeoDesk authentication agent object path registered with Polkit.
pub const AGENT_PATH: &str = "/org/neodesk/PolicyKit1/AuthenticationAgent";
/// Polkit authentication agent interface name.
pub const AGENT_INTERFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
/// D-Bus error name returned when the user cancels authentication.
pub const ERROR_CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
/// Standard Arch/Linux setuid PAM helper shipped with polkit (legacy pre-127 fallback).
pub const HELPER_PATH: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
/// Socket-activated polkit agent helper Unix stream socket (polkit 127+, non-setuid).
pub const HELPER_SOCKET_PATH: &str = "/run/polkit/agent-helper.socket";

/// D-Bus introspection XML for `org.freedesktop.PolicyKit1.AuthenticationAgent`.
pub const AGENT_XML: &str = r#"
<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg type="s" name="action_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="a{ss}" name="details" direction="in"/>
      <arg type="s" name="cookie" direction="in"/>
      <arg type="a(sa{sv})" name="identities" direction="in"/>
    </method>
    <method name="CancelAuthentication">
      <arg type="s" name="cookie" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// A candidate Unix user identity offered by Polkit for authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Numeric Unix UID.
    pub uid: u32,
    /// Login username passed to `polkit-agent-helper-1`.
    pub username: String,
    /// Human-readable display label (GECOS full name or username).
    pub display_name: String,
}

/// Parsed `BeginAuthentication` request from `polkitd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    /// Polkit action identifier (e.g. `org.neodesk.helper.run`).
    pub action_id: String,
    /// Human-readable prompt message from the polkit policy.
    pub message: String,
    /// Suggested icon name (may be empty).
    pub icon_name: String,
    /// Extra detail key/value pairs supplied by polkit (sorted for stable display).
    pub details: Vec<(String, String)>,
    /// Opaque one-time authentication cookie passed to `polkit-agent-helper-1`.
    pub cookie: String,
    /// Candidate administrator identities that may authorise this action.
    pub identities: Vec<Identity>,
}

/// One protocol event emitted on stdout by `polkit-agent-helper-1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperEvent {
    /// PAM requests secret input (typically password).
    PromptEchoOff(String),
    /// PAM requests visible input (e.g. OTP code).
    PromptEchoOn(String),
    /// PAM informational status (e.g. Touch ID / `fprintd` finger prompt).
    TextInfo(String),
    /// PAM error message (e.g. fingerprint mismatch or wrong password).
    ErrorMsg(String),
    /// Helper verified the user and informed `polkitd`.
    Success,
    /// Helper rejected the attempt or terminated unsuccessfully.
    Failure,
}

/// Parse one stdout line from `polkit-agent-helper-1` into a [`HelperEvent`].
#[must_use]
pub fn parse_helper_line(line: &str) -> Option<HelperEvent> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed == "SUCCESS" {
        return Some(HelperEvent::Success);
    }
    if trimmed == "FAILURE" {
        return Some(HelperEvent::Failure);
    }
    if let Some(rest) = trimmed.strip_prefix("PAM_PROMPT_ECHO_OFF") {
        let prompt = rest.trim();
        return Some(HelperEvent::PromptEchoOff(if prompt.is_empty() {
            "Password:".to_owned()
        } else {
            prompt.to_owned()
        }));
    }
    if let Some(rest) = trimmed.strip_prefix("PAM_PROMPT_ECHO_ON") {
        let prompt = rest.trim();
        return Some(HelperEvent::PromptEchoOn(if prompt.is_empty() {
            "Response:".to_owned()
        } else {
            prompt.to_owned()
        }));
    }
    if let Some(rest) = trimmed.strip_prefix("PAM_TEXT_INFO") {
        let msg = rest.trim();
        if !msg.is_empty() {
            return Some(HelperEvent::TextInfo(msg.to_owned()));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("PAM_ERROR_MSG") {
        let msg = rest.trim();
        if !msg.is_empty() {
            return Some(HelperEvent::ErrorMsg(msg.to_owned()));
        }
    }
    None
}

/// Resolve a Unix UID from `/etc/passwd` text into `(username, display_name)`.
#[must_use]
pub fn lookup_uid_in_passwd(passwd: &str, uid: u32) -> Option<(String, String)> {
    let uid_str = uid.to_string();
    for line in passwd.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let Some(username) = fields.next() else { continue };
        let Some(_pw) = fields.next() else { continue };
        let Some(entry_uid) = fields.next() else { continue };
        if entry_uid != uid_str || username.is_empty() {
            continue;
        }
        let _gid = fields.next();
        let gecos = fields.next().unwrap_or_default();
        let full_name = gecos.split(',').next().map(str::trim).filter(|s| !s.is_empty());
        let display = full_name.map_or_else(|| username.to_owned(), ToOwned::to_owned);
        return Some((username.to_owned(), display));
    }
    None
}

/// Resolve a Unix UID via the host's `/etc/passwd`.
#[must_use]
pub fn resolve_uid(uid: u32) -> Option<(String, String)> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    lookup_uid_in_passwd(&text, uid)
}

/// Choose the default identity index (prefer `current_uid` when present, otherwise `0`).
#[must_use]
pub fn select_default_identity(identities: &[Identity], current_uid: u32) -> usize {
    identities.iter().position(|id| id.uid == current_uid).unwrap_or(0)
}

/// Parse the 6-tuple `BeginAuthentication(sssa{ss}sa(sa{sv}))` parameters from a GLib `Variant`.
///
/// # Errors
/// Returns a descriptive error when the signature is malformed, the cookie is empty, or no valid identity is present.
pub fn parse_begin_authentication(
    params: &glib::Variant,
    resolver: &dyn Fn(u32) -> Option<(String, String)>,
) -> Result<AuthRequest, String> {
    if params.n_children() != 6 {
        return Err(format!("BeginAuthentication expected 6 arguments, got {}", params.n_children()));
    }
    let str_at = |i: usize| -> Result<String, String> {
        params.child_value(i).get::<String>().ok_or_else(|| format!("BeginAuthentication arg {i} is not a string"))
    };
    let action_id = str_at(0)?;
    let message = str_at(1)?;
    let icon_name = str_at(2)?;

    let details_var = params.child_value(3);
    let mut details: Vec<(String, String)> = Vec::new();
    for idx in 0..details_var.n_children() {
        let entry = details_var.child_value(idx);
        if entry.n_children() == 2
            && let (Some(k), Some(v)) = (entry.child_value(0).get::<String>(), entry.child_value(1).get::<String>())
            && !k.is_empty()
            && !v.is_empty()
        {
            details.push((k, v));
        }
    }
    details.sort_by(|a, b| a.0.cmp(&b.0));

    let cookie = str_at(4)?;
    if cookie.is_empty() || cookie.contains('\n') || cookie.contains('\r') {
        return Err("BeginAuthentication cookie is empty or contains a newline".to_owned());
    }

    let idents_var = params.child_value(5);
    let mut identities: Vec<Identity> = Vec::new();
    for idx in 0..idents_var.n_children() {
        let item = idents_var.child_value(idx);
        if item.n_children() != 2 {
            continue;
        }
        let Some(kind) = item.child_value(0).get::<String>() else { continue };
        if kind != "unix-user" {
            continue;
        }
        let props = item.child_value(1);
        for p in 0..props.n_children() {
            let entry = props.child_value(p);
            if entry.n_children() == 2 && entry.child_value(0).get::<String>().as_deref() == Some("uid") {
                let boxed = entry.child_value(1);
                let inner = boxed.get::<glib::Variant>().unwrap_or(boxed);
                if let Some(uid) = inner.get::<u32>()
                    && !identities.iter().any(|existing| existing.uid == uid)
                {
                    let (username, display_name) =
                        resolver(uid).unwrap_or_else(|| (uid.to_string(), format!("User {uid}")));
                    identities.push(Identity { uid, username, display_name });
                }
            }
        }
    }
    if identities.is_empty() {
        return Err("BeginAuthentication supplied no unix-user identities".to_owned());
    }

    Ok(AuthRequest { action_id, message, icon_name, details, cookie, identities })
}

/// Read the current process's start time (field 22 of `/proc/self/stat`) for `unix-process` Polkit subjects.
#[must_use]
pub fn current_process_start_time() -> u64 {
    let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else { return 0 };
    // Field 2 (comm) may contain spaces/parentheses; skip past the last ')'.
    let Some(after_comm) = stat.rsplit_once(')').map(|(_, rest)| rest) else { return 0 };
    // Field 3 is index 0 in `after_comm`, so field 22 (starttime) is index 19.
    after_comm.split_whitespace().nth(19).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0)
}

/// Build the Polkit `Subject` variant `(sa{sv})` for `RegisterAuthenticationAgent`.
///
/// Prefers `unix-session` when `session_id` is non-empty, falling back to `unix-process`.
#[must_use]
pub fn build_subject(session_id: Option<&str>, pid: u32, start_time: u64) -> glib::Variant {
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        let mut map: HashMap<&str, glib::Variant> = HashMap::new();
        map.insert("session-id", sid.to_variant());
        return ("unix-session", map).to_variant();
    }
    let mut map: HashMap<&str, glib::Variant> = HashMap::new();
    map.insert("pid", pid.to_variant());
    map.insert("start-time", start_time.to_variant());
    ("unix-process", map).to_variant()
}

/// Build the exact `((sa{sv})ss)` argument tuple for `RegisterAuthenticationAgent`.
///
/// Using [`glib::Variant::tuple_from_iter`] embeds `subject` directly as `(sa{sv})` rather than boxing it as `v`.
#[must_use]
pub fn register_params(subject: &glib::Variant, locale: &str, object_path: &str) -> glib::Variant {
    glib::Variant::tuple_from_iter([subject.clone(), locale.to_variant(), object_path.to_variant()])
}

/// Build the exact `((sa{sv})s)` argument tuple for `UnregisterAuthenticationAgent`.
#[must_use]
pub fn unregister_params(subject: &glib::Variant, object_path: &str) -> glib::Variant {
    glib::Variant::tuple_from_iter([subject.clone(), object_path.to_variant()])
}

/// Parse the active graphical session ID from `/run/systemd/users/<uid>` text (`DISPLAY=`, else `ACTIVE_SESSIONS=`).
#[must_use]
pub fn parse_systemd_user_session(text: &str) -> Option<String> {
    let mut active_fallback: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("DISPLAY=") {
            let sid = rest.trim();
            if !sid.is_empty() {
                return Some(sid.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("ACTIVE_SESSIONS=")
            && active_fallback.is_none()
            && let Some(first) = rest.split_whitespace().next()
            && !first.is_empty()
        {
            active_fallback = Some(first.to_owned());
        }
    }
    active_fallback
}

/// Resolve the active graphical session ID for `unix-session` Polkit registration.
///
/// Prefers `XDG_SESSION_ID` when set; otherwise reads `/run/systemd/users/<uid>` (`DISPLAY=`, matching
/// `sd_uid_get_display()`), which handles `systemd --user` services launched outside the PAM session scope
/// without making any D-Bus calls to `org.freedesktop.login1`.
#[must_use]
pub fn resolve_session_id() -> Option<String> {
    if let Ok(sid) = std::env::var("XDG_SESSION_ID") {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let path = format!("/run/systemd/users/{}", current_uid());
    let text = std::fs::read_to_string(path).ok()?;
    parse_systemd_user_session(&text)
}

/// Read the current user's numeric UID from `/proc/self/status` without unsafe FFI.
#[must_use]
pub fn current_uid() -> u32 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else { return 0 };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(first) = rest.split_whitespace().next()
            && let Ok(uid) = first.parse::<u32>()
        {
            return uid;
        }
    }
    0
}

enum HelperWriter {
    Pipe(ChildStdin),
    Socket(UnixStream),
}

impl HelperWriter {
    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        match self {
            Self::Pipe(stdin) => {
                writeln!(stdin, "{line}")?;
                stdin.flush()
            }
            Self::Socket(stream) => {
                writeln!(stream, "{line}")?;
                stream.flush()
            }
        }
    }

    fn close(self) {
        if let Self::Socket(stream) = self {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Active `polkit-agent-helper-1` session (socket-activated on polkit 127+ or legacy setuid child);
/// shuts down the socket or kills and reaps the child when dropped or cancelled.
pub struct HelperSession {
    writer: Arc<Mutex<Option<HelperWriter>>>,
    child: Arc<Mutex<Option<Child>>>,
}

impl HelperSession {
    /// Start a PAM authentication session for `username` and `cookie`, streaming parsed [`HelperEvent`]s
    /// to `on_event`.
    ///
    /// When `helper_path` is the system [`HELPER_PATH`] (matching upstream `libpolkit-agent-1`), this
    /// connects to [`HELPER_SOCKET_PATH`] (`/run/polkit/agent-helper.socket`, polkit 127+ non-setuid
    /// socket activation) first and falls back to spawning `helper_path` only if the socket is
    /// unavailable. Custom `helper_path` overrides skip the system socket and spawn `helper_path` directly.
    ///
    /// # Errors
    /// Returns an error if neither transport can be opened or the initial handshake cannot be written.
    pub fn start(
        helper_path: &Path,
        username: &str,
        cookie: &str,
        on_event: impl Fn(HelperEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let socket_path = (helper_path == Path::new(HELPER_PATH)).then(|| Path::new(HELPER_SOCKET_PATH));
        Self::start_with_socket(socket_path, helper_path, username, cookie, on_event)
    }

    /// Start a PAM authentication session, preferring `socket_path` (polkit 127+ `--socket-activated`
    /// protocol: sends `<username>\n<cookie>\n`) and falling back to spawning `helper_path` if `socket_path`
    /// is `None` or cannot be connected.
    ///
    /// # Errors
    /// Returns an error if username is invalid, neither transport can be started, or the handshake fails.
    pub fn start_with_socket(
        socket_path: Option<&Path>,
        helper_path: &Path,
        username: &str,
        cookie: &str,
        on_event: impl Fn(HelperEvent) + Send + 'static,
    ) -> Result<Self, String> {
        if username.is_empty() || username.contains('\n') || username.contains('\0') {
            return Err("invalid username for polkit helper".to_owned());
        }
        if cookie.contains('\n') || cookie.contains('\0') {
            return Err("invalid cookie for polkit helper".to_owned());
        }
        if let Some(sock) = socket_path
            && let Ok(stream) = UnixStream::connect(sock)
        {
            return Self::start_from_socket(stream, username, cookie, on_event);
        }
        Self::start_from_child(helper_path, username, cookie, on_event)
    }

    fn start_from_socket(
        mut stream: UnixStream,
        username: &str,
        cookie: &str,
        on_event: impl Fn(HelperEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let reader_stream = stream.try_clone().map_err(|err| format!("failed to clone polkit socket: {err}"))?;
        writeln!(stream, "{username}")
            .and_then(|()| writeln!(stream, "{cookie}"))
            .and_then(|()| stream.flush())
            .map_err(|err| {
                let _ = stream.shutdown(Shutdown::Both);
                format!("failed to send handshake to polkit helper socket: {err}")
            })?;

        let writer = Arc::new(Mutex::new(Some(HelperWriter::Socket(stream))));
        let child = Arc::new(Mutex::new(None));

        thread::Builder::new()
            .name("neodesk-polkit-helper".to_owned())
            .spawn(move || {
                let reader = BufReader::new(reader_stream);
                let mut saw_terminal = false;
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(event) = parse_helper_line(&line) {
                        if matches!(event, HelperEvent::Success | HelperEvent::Failure) {
                            saw_terminal = true;
                        }
                        on_event(event);
                    }
                }
                if !saw_terminal {
                    on_event(HelperEvent::Failure);
                }
            })
            .map_err(|err| format!("failed to spawn polkit socket reader thread: {err}"))?;

        Ok(Self { writer, child })
    }

    fn start_from_child(
        helper_path: &Path,
        username: &str,
        cookie: &str,
        on_event: impl Fn(HelperEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = {
            let mut attempt = 0u8;
            loop {
                match Command::new(helper_path)
                    .arg(username)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(child) => break child,
                    Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                        attempt += 1;
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(err) => return Err(format!("failed to start {}: {err}", helper_path.display())),
                }
            }
        };

        let mut stdin = child.stdin.take().ok_or_else(|| "polkit helper stdin unavailable".to_owned())?;
        let stdout = child.stdout.take().ok_or_else(|| "polkit helper stdout unavailable".to_owned())?;

        writeln!(stdin, "{cookie}").and_then(|()| stdin.flush()).map_err(|err| {
            let _ = child.kill();
            let _ = child.wait();
            format!("failed to send cookie to polkit helper: {err}")
        })?;

        let writer = Arc::new(Mutex::new(Some(HelperWriter::Pipe(stdin))));
        let child = Arc::new(Mutex::new(Some(child)));
        let child_wait = Arc::clone(&child);

        thread::Builder::new()
            .name("neodesk-polkit-helper".to_owned())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                let mut saw_terminal = false;
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(event) = parse_helper_line(&line) {
                        if matches!(event, HelperEvent::Success | HelperEvent::Failure) {
                            saw_terminal = true;
                        }
                        on_event(event);
                    }
                }
                let succeeded = child_wait
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take())
                    .and_then(|mut proc| proc.wait().ok())
                    .is_some_and(|status| status.success());
                if !saw_terminal {
                    on_event(if succeeded { HelperEvent::Success } else { HelperEvent::Failure });
                }
            })
            .map_err(|err| format!("failed to spawn polkit reader thread: {err}"))?;

        Ok(Self { writer, child })
    }

    /// Write a user response line (e.g. password) to the helper's socket or stdin pipe.
    ///
    /// # Errors
    /// Returns an error if the connection is closed or the write fails.
    pub fn respond(&self, response: &str) -> Result<(), String> {
        let mut guard = self.writer.lock().map_err(|_| "polkit writer lock poisoned".to_owned())?;
        let Some(writer) = guard.as_mut() else {
            return Err("polkit helper connection already closed".to_owned());
        };
        let sanitized = response.replace(['\r', '\n'], "");
        writer.write_line(&sanitized).map_err(|err| format!("failed to send response to polkit helper: {err}"))
    }

    /// Close the helper socket or terminate and reap the helper child immediately (idempotent).
    pub fn cancel(&self) {
        if let Ok(mut guard) = self.writer.lock()
            && let Some(writer) = guard.take()
        {
            writer.close();
        }
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut proc) = guard.take()
        {
            let _ = proc.kill();
            let _ = proc.wait();
        }
    }
}

impl Drop for HelperSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Default helper executable path (`HELPER_PATH`).
#[must_use]
pub fn default_helper_path() -> PathBuf {
    PathBuf::from(HELPER_PATH)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn parse_helper_line_handles_all_pam_protocol_messages() {
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_OFF Password: \n"),
            Some(HelperEvent::PromptEchoOff("Password:".to_owned()))
        );
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_OFF\n"),
            Some(HelperEvent::PromptEchoOff("Password:".to_owned()))
        );
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_ON Verification code: "),
            Some(HelperEvent::PromptEchoOn("Verification code:".to_owned()))
        );
        assert_eq!(
            parse_helper_line("PAM_TEXT_INFO Place your finger on the reader"),
            Some(HelperEvent::TextInfo("Place your finger on the reader".to_owned()))
        );
        assert_eq!(
            parse_helper_line("PAM_ERROR_MSG Authentication failure"),
            Some(HelperEvent::ErrorMsg("Authentication failure".to_owned()))
        );
        assert_eq!(parse_helper_line("SUCCESS\n"), Some(HelperEvent::Success));
        assert_eq!(parse_helper_line("FAILURE\r\n"), Some(HelperEvent::Failure));
        assert_eq!(parse_helper_line("UNKNOWN_LINE"), None);
    }

    #[test]
    fn lookup_uid_in_passwd_extracts_username_and_gecos() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\nalex:x:1000:1000:Alex Rivera,,,:/home/alex:/bin/bash\nplain:x:1001:1001::/home/plain:/bin/sh\n";
        assert_eq!(lookup_uid_in_passwd(passwd, 1000), Some(("alex".to_owned(), "Alex Rivera".to_owned())));
        assert_eq!(lookup_uid_in_passwd(passwd, 1001), Some(("plain".to_owned(), "plain".to_owned())));
        assert_eq!(lookup_uid_in_passwd(passwd, 9999), None);
    }

    #[test]
    fn parse_begin_authentication_parses_identities_and_rejects_bad_cookies() {
        let mut uid_map: HashMap<String, glib::Variant> = HashMap::new();
        uid_map.insert("uid".to_owned(), 1000_u32.to_variant());
        let identities = vec![("unix-user".to_owned(), uid_map)];
        let mut details: HashMap<String, String> = HashMap::new();
        details.insert("program".to_owned(), "/usr/lib/neodesk/neodesk-helper".to_owned());

        let params = (
            "org.neodesk.helper.run",
            "Authentication is required to change system settings",
            "dialog-password",
            details.clone(),
            "cookie-abc-123",
            identities.clone(),
        )
            .to_variant();
        let req =
            parse_begin_authentication(&params, &|uid| (uid == 1000).then(|| ("alex".to_owned(), "Alex".to_owned())))
                .expect("valid request");
        assert_eq!(req.action_id, "org.neodesk.helper.run");
        assert_eq!(req.cookie, "cookie-abc-123");
        assert_eq!(req.identities.len(), 1);
        assert_eq!(req.identities[0].username, "alex");
        assert_eq!(select_default_identity(&req.identities, 1000), 0);

        // Reject newline injection in cookie.
        let bad = ("org.test", "msg", "", details, "bad\ncookie", identities).to_variant();
        assert!(parse_begin_authentication(&bad, &|_| None).is_err());
    }

    #[test]
    fn build_subject_prefers_session_id_and_falls_back_to_process() {
        let with_session = build_subject(Some("3"), 42, 999);
        assert_eq!(with_session.type_().as_str(), "(sa{sv})");
        assert_eq!(with_session.child_value(0).get::<String>().as_deref(), Some("unix-session"));
        let without_session = build_subject(None, 42, 999);
        assert_eq!(without_session.type_().as_str(), "(sa{sv})");
        assert_eq!(without_session.child_value(0).get::<String>().as_deref(), Some("unix-process"));

        let reg = register_params(&with_session, "en_US.UTF-8", AGENT_PATH);
        assert_eq!(reg.type_().as_str(), "((sa{sv})ss)");
        let unreg = unregister_params(&with_session, AGENT_PATH);
        assert_eq!(unreg.type_().as_str(), "((sa{sv})s)");

        assert_eq!(parse_systemd_user_session("STATE=active\nDISPLAY=2\nACTIVE_SESSIONS=3 2\n").as_deref(), Some("2"));
        assert_eq!(parse_systemd_user_session("ACTIVE_SESSIONS=4 5\n").as_deref(), Some("4"));
        assert_eq!(parse_systemd_user_session("STATE=lingering\n"), None);
    }

    #[test]
    fn helper_session_drives_mock_helper_to_success_and_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let helper = dir.path().join("mock-helper");
        let script = concat!(
            "#!/bin/sh\n",
            "read -r cookie\n",
            "printf 'PAM_TEXT_INFO Touch ID ready\\n'\n",
            "printf 'PAM_PROMPT_ECHO_OFF Password: \\n'\n",
            "read -r pw\n",
            "if [ \"$cookie\" = 'tok-1' ] && [ \"$pw\" = 'open-sesame' ]; then\n",
            "  printf 'SUCCESS\\n'\n",
            "  exit 0\n",
            "fi\n",
            "printf 'PAM_ERROR_MSG Wrong password\\n'\n",
            "printf 'FAILURE\\n'\n",
            "exit 1\n",
        );
        std::fs::write(&helper, script).expect("write mock helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).expect("chmod");

        let (tx, rx) = mpsc::channel();
        let session = HelperSession::start(&helper, "alex", "tok-1", move |ev| {
            let _ = tx.send(ev);
        })
        .expect("start helper");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).expect("info"),
            HelperEvent::TextInfo("Touch ID ready".to_owned())
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).expect("prompt"),
            HelperEvent::PromptEchoOff("Password:".to_owned())
        );
        session.respond("open-sesame").expect("send response");
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).expect("success"), HelperEvent::Success);

        // Wrong password yields ErrorMsg + Failure.
        let (tx2, rx2) = mpsc::channel();
        let session2 = HelperSession::start(&helper, "alex", "tok-1", move |ev| {
            let _ = tx2.send(ev);
        })
        .expect("start helper 2");
        let _ = rx2.recv_timeout(Duration::from_secs(3)).expect("info");
        let _ = rx2.recv_timeout(Duration::from_secs(3)).expect("prompt");
        session2.respond("wrong").expect("send wrong");
        assert_eq!(
            rx2.recv_timeout(Duration::from_secs(3)).expect("err"),
            HelperEvent::ErrorMsg("Wrong password".to_owned())
        );
        assert_eq!(rx2.recv_timeout(Duration::from_secs(3)).expect("fail"), HelperEvent::Failure);
    }

    #[test]
    fn helper_session_uses_polkit_128_socket_activation_and_falls_back_cleanly() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("agent-helper.socket");
        let listener = UnixListener::bind(&sock_path).expect("bind mock polkit socket");
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(conn.try_clone().expect("clone"));
            let mut user = String::new();
            let mut cookie = String::new();
            let _ = reader.read_line(&mut user);
            let _ = reader.read_line(&mut cookie);
            assert_eq!(user.trim(), "alex");
            assert_eq!(cookie.trim(), "sock-cookie-42");
            writeln!(conn, "PAM_PROMPT_ECHO_OFF Password: ").expect("write prompt");
            conn.flush().expect("flush");
            let mut pw = String::new();
            let _ = reader.read_line(&mut pw);
            if pw.trim() == "secret-ok" {
                writeln!(conn, "SUCCESS").expect("write success");
            } else {
                writeln!(conn, "PAM_ERROR_MSG Authentication failure").expect("write err");
                writeln!(conn, "FAILURE").expect("write failure");
            }
            conn.flush().expect("flush");
        });

        let missing_helper = dir.path().join("nonexistent-helper");
        let (tx, rx) = mpsc::channel();
        let session =
            HelperSession::start_with_socket(Some(&sock_path), &missing_helper, "alex", "sock-cookie-42", move |ev| {
                let _ = tx.send(ev);
            })
            .expect("start via socket even when setuid helper missing");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).expect("prompt"),
            HelperEvent::PromptEchoOff("Password:".to_owned())
        );
        session.respond("secret-ok").expect("respond over socket");
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).expect("success"), HelperEvent::Success);
        server.join().expect("server thread");

        // When socket path is missing, falls back cleanly to setuid helper binary.
        let helper = dir.path().join("fallback-helper");
        std::fs::write(&helper, "#!/bin/sh\nread -r c\nprintf 'SUCCESS\\n'\n").expect("write fallback");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let missing_sock = dir.path().join("missing.socket");
        let (tx2, rx2) = mpsc::channel();
        let _fallback = HelperSession::start_with_socket(Some(&missing_sock), &helper, "alex", "c2", move |ev| {
            let _ = tx2.send(ev);
        })
        .expect("fallback to child spawn");
        assert_eq!(rx2.recv_timeout(Duration::from_secs(3)).expect("fallback success"), HelperEvent::Success);
    }

    #[test]
    fn helper_session_connects_to_live_polkit_socket_when_present() {
        let sock = Path::new(HELPER_SOCKET_PATH);
        if !sock.exists() || UnixStream::connect(sock).is_err() {
            return;
        }
        let user = std::env::var("USER").unwrap_or_default();
        if user.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let session = HelperSession::start(&default_helper_path(), &user, "neodesk-live-probe", move |ev| {
            let _ = tx.send(ev);
        })
        .expect("connect to live /run/polkit/agent-helper.socket");
        let first = rx.recv_timeout(Duration::from_secs(3)).expect("live polkit socket PAM prompt");
        assert!(
            matches!(first, HelperEvent::PromptEchoOff(_) | HelperEvent::TextInfo(_)),
            "expected live PAM prompt from polkit-agent-helper.socket, got {first:?}"
        );
        session.cancel();
    }
}
