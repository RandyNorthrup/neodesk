// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native RFC 7636 / RFC 8252 loopback PKCE OAuth 2.0 flow for Google & Microsoft Calendar/Reminders.
//!
//! Binds an ephemeral `127.0.0.1:0` loopback listener, launches the user's default browser to the provider's
//! authorization endpoint with a CSPRNG S256 PKCE challenge and CSRF `state` token, validates the single callback,
//! exchanges the authorization code via `libsoup3`, and returns a JSON credential bundle compatible with
//! [`super::sync`] and `libsecret`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};
use soup::prelude::*;

use super::sync::validate_endpoint;
use super::{CalendarError, Provider};

/// Official multi-tenant + personal Microsoft Entra ID public desktop OAuth 2.0 + PKCE client ID
/// registered for NeoDesk OS (`AzureADandPersonalMicrosoftAccount`, zero client secret, RFC 8252 loopback).
pub const DEFAULT_MICROSOFT_CLIENT_ID: &str = "d64fe278-ba9b-491e-957c-eba07a121294";
/// System-wide enterprise / distro-provisioned OAuth configuration file (overridden by `~/.config/neodesk/oauth.toml`).
pub const SYSTEM_OAUTH_CONFIG_PATH: &str = "/etc/neodesk/oauth.toml";

/// Maximum time waiting for the user to finish signing in in their browser.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
/// How long the OAuth callback stream may block on a read.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum HTTP request head bytes read from the loopback callback.
const MAX_CALLBACK_BYTES: usize = 8192;
/// HTTP request timeout for the token exchange.
const TOKEN_TIMEOUT_S: u32 = 20;

const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
const GOOGLE_SCOPES: &str =
    "openid email profile https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/tasks";

const MICROSOFT_AUTH_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
const MICROSOFT_TOKEN_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
const MICROSOFT_USERINFO_URL: &str = "https://graph.microsoft.com/v1.0/me";
const MICROSOFT_SCOPES: &str =
    "openid profile email offline_access User.Read Calendars.ReadWrite Tasks.ReadWrite Files.ReadWrite";

/// Provider OAuth 2.0 endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    /// Authorization endpoint URL (`https://...`).
    pub auth_url: String,
    /// Token exchange endpoint URL (`https://...`, or loopback HTTP in tests).
    pub token_url: String,
    /// Space-delimited OAuth scopes.
    pub scopes: String,
    /// Public desktop application client ID.
    pub client_id: String,
    /// Optional client secret (some Google desktop OAuth clients include one).
    pub client_secret: Option<String>,
}

/// Optional `$XDG_CONFIG_HOME/neodesk/oauth.toml` storing desktop OAuth client IDs without hardcoding secrets.
#[derive(Debug, Default, Deserialize)]
struct OAuthFile {
    #[serde(default)]
    google_client_id: String,
    #[serde(default)]
    google_client_secret: String,
    #[serde(default)]
    microsoft_client_id: String,
}

impl OAuthConfig {
    /// Build default provider config for Google or Microsoft using layered enterprise resolution:
    /// 1. Explicit `client_id_override`
    /// 2. User `$XDG_CONFIG_HOME/neodesk/oauth.toml`
    /// 3. System `/etc/neodesk/oauth.toml`
    /// 4. Built-in public desktop client ID (`DEFAULT_MICROSOFT_CLIENT_ID` or build-time `NEODESK_GOOGLE_CLIENT_ID`).
    ///
    /// # Errors
    /// Returns an error for non-OAuth providers (e.g. Apple `CalDAV`) or if no client ID is configured.
    pub fn for_provider(
        provider: Provider,
        client_id_override: &str,
        config_home: &Path,
    ) -> Result<Self, CalendarError> {
        let user_file = load_oauth_file_at(&config_home.join("neodesk").join("oauth.toml"));
        let sys_file = load_oauth_file_at(Path::new(SYSTEM_OAUTH_CONFIG_PATH));
        let trimmed = client_id_override.trim();
        match provider {
            Provider::Google => {
                let env_id = option_env!("NEODESK_GOOGLE_CLIENT_ID").unwrap_or("").trim();
                let env_secret = option_env!("NEODESK_GOOGLE_CLIENT_SECRET").unwrap_or("").trim();
                let client_id =
                    first_non_empty(&[trimmed, &user_file.google_client_id, &sys_file.google_client_id, env_id]);
                if client_id.is_empty() {
                    return Err(CalendarError::new(
                        "enter a Google OAuth Client ID (or set google_client_id in /etc/neodesk/oauth.toml or ~/.config/neodesk/oauth.toml)",
                    ));
                }
                let secret =
                    first_non_empty(&[&user_file.google_client_secret, &sys_file.google_client_secret, env_secret]);
                let client_secret = (!secret.is_empty()).then_some(secret);
                Ok(Self {
                    auth_url: GOOGLE_AUTH_URL.to_owned(),
                    token_url: GOOGLE_TOKEN_URL.to_owned(),
                    scopes: GOOGLE_SCOPES.to_owned(),
                    client_id,
                    client_secret,
                })
            }
            Provider::Microsoft => {
                let client_id = first_non_empty(&[
                    trimmed,
                    &user_file.microsoft_client_id,
                    &sys_file.microsoft_client_id,
                    DEFAULT_MICROSOFT_CLIENT_ID,
                ]);
                Ok(Self {
                    auth_url: MICROSOFT_AUTH_URL.to_owned(),
                    token_url: MICROSOFT_TOKEN_URL.to_owned(),
                    scopes: MICROSOFT_SCOPES.to_owned(),
                    client_id,
                    client_secret: None,
                })
            }
            Provider::Apple | Provider::Local => Err(CalendarError::new("this provider does not use OAuth sign-in")),
        }
    }
}

fn first_non_empty(candidates: &[&str]) -> String {
    for &c in candidates {
        let t = c.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    String::new()
}

fn load_oauth_file_at(path: &Path) -> OAuthFile {
    fs::read_to_string(path).ok().and_then(|raw| toml::from_str(&raw).ok()).unwrap_or_default()
}

/// Import a downloaded Google Cloud Desktop OAuth `client_secret_*.json` file into
/// `$XDG_CONFIG_HOME/neodesk/oauth.toml` (`0600`), preserving any existing `microsoft_client_id`.
///
/// Never prints or returns the secret; returns only the sanitized Google Client ID for confirmation.
///
/// # Errors
/// Returns an error if the JSON is unreadable, lacks `installed.client_id`, or cannot be written.
pub fn import_google_client_secret_json(json_path: &Path, config_home: &Path) -> Result<String, CalendarError> {
    use std::fmt::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    let raw =
        fs::read_to_string(json_path).map_err(|err| CalendarError(format!("read {}: {err}", json_path.display())))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|err| CalendarError(format!("parse Google OAuth JSON: {err}")))?;
    let root = parsed.get("installed").or_else(|| parsed.get("web")).unwrap_or(&parsed);
    let client_id = root
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CalendarError::new("JSON does not contain installed.client_id"))?
        .to_owned();
    let client_secret = root.get("client_secret").and_then(Value::as_str).map_or("", str::trim).to_owned();

    let dst = config_home.join("neodesk").join("oauth.toml");
    let existing = load_oauth_file_at(&dst);
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|err| CalendarError(format!("create config dir: {err}")))?;
    }
    let mut out = format!(
        "# NeoDesk OS user OAuth 2.0 desktop client configuration (mode 0600)\n\
         google_client_id = {client_id:?}\n"
    );
    if !client_secret.is_empty() {
        let _ = writeln!(out, "google_client_secret = {client_secret:?}");
    }
    let ms_existing = existing.microsoft_client_id.trim();
    if !ms_existing.is_empty() {
        let _ = writeln!(out, "microsoft_client_id = {ms_existing:?}");
    }
    let tmp = dst.with_extension("toml.tmp");
    fs::write(&tmp, out.as_bytes()).map_err(|err| CalendarError(format!("write oauth.toml: {err}")))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, &dst).map_err(|err| CalendarError(format!("commit oauth.toml: {err}")))?;
    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o600));
    Ok(client_id)
}

/// Verified identity returned by the OAuth provider's profile endpoint (`/v1.0/me` or OIDC `userinfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountIdentity {
    /// Verified email or UPN (e.g. `alex@example.com`).
    pub email: String,
    /// Friendly display name (e.g. `Alex Rivera`).
    pub display_name: String,
}

/// Extract `access_token` from a serialized OAuth credential bundle JSON.
#[must_use]
pub fn extract_access_token(bundle_json: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(bundle_json).ok()?;
    parsed.get("access_token").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Query Google OIDC `userinfo` or Microsoft Graph `/v1.0/me` with `access_token` to discover the
/// signed-in user's email and display name automatically (eliminating manual email entry).
///
/// # Errors
/// Returns an error if the provider endpoint fails or returns neither email nor UPN.
pub fn fetch_account_identity(provider: Provider, access_token: &str) -> Result<AccountIdentity, CalendarError> {
    let url = match provider {
        Provider::Google => GOOGLE_USERINFO_URL,
        Provider::Microsoft => MICROSOFT_USERINFO_URL,
        Provider::Apple | Provider::Local => {
            return Err(CalendarError::new("this provider does not expose an OAuth userinfo endpoint"));
        }
    };
    let session = soup::Session::builder().timeout(TOKEN_TIMEOUT_S).build();
    let msg = soup::Message::new("GET", url).map_err(|err| CalendarError(format!("invalid userinfo URL: {err}")))?;
    if let Some(headers) = msg.request_headers() {
        headers.append("Authorization", &format!("Bearer {access_token}"));
        headers.append("Accept", "application/json");
    }
    let reply = session
        .send_and_read(&msg, gio::Cancellable::NONE)
        .map_err(|err| CalendarError(format!("fetch OAuth profile failed: {err}")))?;
    let status = msg.status_code();
    if !(200..300).contains(&status) {
        return Err(CalendarError(format!("OAuth profile endpoint returned HTTP {status}")));
    }
    parse_identity_json(provider, reply.as_ref())
}

fn parse_identity_json(provider: Provider, body: &[u8]) -> Result<AccountIdentity, CalendarError> {
    let parsed: Value =
        serde_json::from_slice(body).map_err(|err| CalendarError(format!("invalid OAuth profile JSON: {err}")))?;
    let (email, display_name) = match provider {
        Provider::Google => {
            let email = parsed.get("email").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            let name = parsed.get("name").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            (email, name)
        }
        Provider::Microsoft => {
            let email = parsed
                .get("mail")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| parsed.get("userPrincipalName").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_owned();
            let name = parsed.get("displayName").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            (email, name)
        }
        Provider::Apple | Provider::Local => (String::new(), String::new()),
    };
    if email.is_empty() {
        return Err(CalendarError::new("OAuth profile response did not include an email address"));
    }
    Ok(AccountIdentity { display_name: if display_name.is_empty() { email.clone() } else { display_name }, email })
}

/// Read `len` cryptographically secure random bytes from `/dev/urandom`.
///
/// # Errors
/// Returns an error if `/dev/urandom` cannot be read.
pub fn random_bytes(len: usize) -> Result<Vec<u8>, CalendarError> {
    let mut file =
        fs::File::open("/dev/urandom").map_err(|err| CalendarError(format!("open /dev/urandom failed: {err}")))?;
    let mut buf = vec![0_u8; len];
    file.read_exact(&mut buf).map_err(|err| CalendarError(format!("read /dev/urandom failed: {err}")))?;
    Ok(buf)
}

/// RFC 4648 URL-safe Base64 without padding (`-` and `_`).
#[must_use]
pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        }
    }
    out
}

/// Compute RFC 7636 S256 PKCE `code_challenge = BASE64URL(SHA256(verifier))`.
#[must_use]
pub fn pkce_s256_challenge(verifier: &str) -> String {
    base64url_encode(&sha256_bytes(verifier.as_bytes()))
}

/// Build the full OAuth 2.0 authorization URL with PKCE S256 and CSRF `state`.
#[must_use]
pub fn build_authorize_url(
    cfg: &OAuthConfig,
    provider: Provider,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let esc = |s: &str| glib::Uri::escape_string(s, None, false).to_string();
    let mut url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        cfg.auth_url,
        esc(&cfg.client_id),
        esc(redirect_uri),
        esc(&cfg.scopes),
        esc(state),
        esc(challenge),
    );
    if provider == Provider::Google {
        url.push_str("&access_type=offline&prompt=consent");
    }
    url
}

/// Parse an incoming loopback HTTP `GET /callback?code=...&state=...` request line and verify `expected_state`.
///
/// # Errors
/// Returns an error if the request is malformed, contains an OAuth `error`, or fails constant-time `state` check.
pub fn parse_callback_request(request_head: &str, expected_state: &str) -> Result<String, CalendarError> {
    let first_line = request_head.lines().next().unwrap_or("");
    let target =
        first_line.split_whitespace().nth(1).ok_or_else(|| CalendarError::new("malformed OAuth callback request"))?;
    let (_, query) =
        target.split_once('?').ok_or_else(|| CalendarError::new("OAuth callback missing query parameters"))?;

    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let decoded = percent_decode(v);
        match k {
            "code" => code = Some(decoded),
            "state" => state = Some(decoded),
            "error" => error = Some(decoded),
            _ => {}
        }
    }
    if let Some(err) = error {
        return Err(CalendarError(format!("OAuth provider denied authorization: {err}")));
    }
    let received_state = state.ok_or_else(|| CalendarError::new("OAuth callback missing CSRF state parameter"))?;
    if !constant_time_eq(received_state.as_bytes(), expected_state.as_bytes()) {
        return Err(CalendarError::new("OAuth callback CSRF state mismatch"));
    }
    code.filter(|c| !c.is_empty()).ok_or_else(|| CalendarError::new("OAuth callback missing authorization code"))
}

/// Run the full loopback PKCE OAuth 2.0 flow:
/// 1. Binds `127.0.0.1:0`
/// 2. Calls `open_browser(auth_url)`
/// 3. Waits for the single callback, verifies CSRF `state`
/// 4. Exchanges the code + PKCE `code_verifier` at `cfg.token_url`
/// 5. Returns a serialized JSON credential bundle ready for `libsecret` & [`super::sync`].
///
/// # Errors
/// Returns an error on socket, browser launch, timeout, CSRF state mismatch, or token exchange failure.
pub fn run_pkce_flow(
    provider: Provider,
    cfg: &OAuthConfig,
    open_browser: impl FnOnce(&str) -> Result<(), CalendarError>,
) -> Result<String, CalendarError> {
    let token_url = validate_endpoint(&cfg.token_url)?;
    let verifier = base64url_encode(&random_bytes(32)?);
    let state = base64url_encode(&random_bytes(16)?);
    let challenge = pkce_s256_challenge(&verifier);

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|err| CalendarError(format!("bind OAuth loopback socket failed: {err}")))?;
    let port =
        listener.local_addr().map_err(|err| CalendarError(format!("read OAuth loopback port failed: {err}")))?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let auth_url = build_authorize_url(cfg, provider, &redirect_uri, &state, &challenge);

    open_browser(&auth_url)?;

    let code = wait_for_callback(&listener, &state, CALLBACK_TIMEOUT)?;
    exchange_code(cfg, &token_url, &code, &verifier, &redirect_uri)
}

/// Launch `url` in the user's default browser in its own named systemd scope (with GIO/`xdg-open` fallback
/// when user systemd is unavailable; account restrictions are always enforced and never fall back).
///
/// # Errors
/// Returns an error if blocked by account restrictions or if no browser could be launched.
pub fn open_default_browser(url: &str) -> Result<(), CalendarError> {
    neodesk_core::launching::open_target_or_fallback(url, || {
        if gio::AppInfo::launch_default_for_uri(url, gio::AppLaunchContext::NONE).is_ok() {
            return Ok(());
        }
        std::process::Command::new("xdg-open").arg(url).spawn().map(|_| ())
    })
    .map_err(|err| CalendarError(format!("could not open browser for OAuth sign-in: {err}")))
}

fn wait_for_callback(listener: &TcpListener, expected_state: &str, timeout: Duration) -> Result<String, CalendarError> {
    listener.set_nonblocking(false).map_err(|err| CalendarError(format!("configure OAuth socket: {err}")))?;
    let (mut stream, _) = accept_with_timeout(listener, timeout)?;
    let _ = stream.set_read_timeout(Some(CALLBACK_READ_TIMEOUT));
    let mut buf = vec![0_u8; MAX_CALLBACK_BYTES];
    let n = stream.read(&mut buf).map_err(|err| CalendarError(format!("read OAuth callback: {err}")))?;
    let head = String::from_utf8_lossy(&buf[..n]);
    let result = parse_callback_request(&head, expected_state);
    let (status, message) = match &result {
        Ok(_) => ("200 OK", "NeoDesk sign-in succeeded. You can close this browser tab."),
        Err(_) => ("400 Bad Request", "NeoDesk sign-in failed or was canceled. You can close this tab."),
    };
    let html = format!(
        "<!doctype html><html><body style=\"font-family:sans-serif;background:#161217;color:#f0d4cf;padding:40px;text-align:center\"><h2>{message}</h2></body></html>"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
    result
}

fn accept_with_timeout(
    listener: &TcpListener,
    timeout: Duration,
) -> Result<(std::net::TcpStream, std::net::SocketAddr), CalendarError> {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use std::os::fd::AsFd;
    use std::time::Instant;

    // Poll in 1 s slices until the full `timeout` (180 s) elapses so 2FA browser sign-ins are never
    // truncated at `u16::MAX` ms (~65 s) (`M1`).
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CalendarError::new("timed out waiting for browser OAuth sign-in"));
        }
        let slice_ms = u16::try_from(remaining.as_millis().min(1000)).unwrap_or(1000);
        let mut fds = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(slice_ms)) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => {}
            Ok(_) => {
                return listener.accept().map_err(|err| CalendarError(format!("accept OAuth callback failed: {err}")));
            }
            Err(err) => return Err(CalendarError(format!("poll OAuth callback socket failed: {err}"))),
        }
    }
}

fn exchange_code(
    cfg: &OAuthConfig,
    token_url: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<String, CalendarError> {
    let esc = |s: &str| glib::Uri::escape_string(s, None, false).to_string();
    let mut form = format!(
        "grant_type=authorization_code&client_id={}&code={}&code_verifier={}&redirect_uri={}",
        esc(&cfg.client_id),
        esc(code),
        esc(verifier),
        esc(redirect_uri),
    );
    if let Some(secret) = &cfg.client_secret {
        form.push_str("&client_secret=");
        form.push_str(&esc(secret));
    }

    let session = soup::Session::builder().timeout(TOKEN_TIMEOUT_S).build();
    let msg = soup::Message::new("POST", token_url)
        .map_err(|err| CalendarError(format!("invalid OAuth token URL: {err}")))?;
    let bytes = glib::Bytes::from(form.as_bytes());
    msg.set_request_body_from_bytes(Some("application/x-www-form-urlencoded"), Some(&bytes));
    let reply = session
        .send_and_read(&msg, gio::Cancellable::NONE)
        .map_err(|err| CalendarError(format!("OAuth token exchange failed: {err}")))?;
    let status = msg.status_code();
    if !(200..300).contains(&status) {
        return Err(CalendarError(format!("OAuth token exchange returned HTTP {status}")));
    }
    let parsed: Value = serde_json::from_slice(reply.as_ref())
        .map_err(|err| CalendarError(format!("invalid OAuth token response JSON: {err}")))?;
    let access_token = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CalendarError::new("OAuth token response missing access_token"))?;
    let refresh_token = parsed.get("refresh_token").and_then(Value::as_str).unwrap_or("");
    let now_s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let expires_in = parsed.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);

    let mut bundle = json!({
        "access_token": access_token,
        "refresh_token": refresh_token,
        "expires_at": now_s.saturating_add(expires_in),
        "client_id": cfg.client_id,
        "token_url": token_url,
    });
    if let Some(secret) = &cfg.client_secret
        && let Some(obj) = bundle.as_object_mut()
    {
        obj.insert("client_secret".to_owned(), Value::String(secret.clone()));
    }
    serde_json::to_string(&bundle).map_err(|err| CalendarError(format!("serialize OAuth bundle: {err}")))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Round constants for FIPS 180-4 SHA-256.
const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Pure-Rust SHA-256 (FIPS 180-4) returning the 32-byte digest for PKCE S256.
fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] =
        [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buf = Vec::with_capacity(data.len() + 72);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.as_chunks::<64>().0 {
        let mut sched = [0_u32; 64];
        for (idx, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            sched[idx] = u32::from_be_bytes(*word);
        }
        for idx in 16..64 {
            let s0 = sched[idx - 15].rotate_right(7) ^ sched[idx - 15].rotate_right(18) ^ (sched[idx - 15] >> 3);
            let s1 = sched[idx - 2].rotate_right(17) ^ sched[idx - 2].rotate_right(19) ^ (sched[idx - 2] >> 10);
            sched[idx] = sched[idx - 16].wrapping_add(s0).wrapping_add(sched[idx - 7]).wrapping_add(s1);
        }
        let [mut ra, mut rb, mut rc, mut rd, mut re, mut rf, mut rg, mut rh] = state;
        for idx in 0..64 {
            let s1 = re.rotate_right(6) ^ re.rotate_right(11) ^ re.rotate_right(25);
            let ch = (re & rf) ^ ((!re) & rg);
            let t1 = rh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[idx]).wrapping_add(sched[idx]);
            let s0 = ra.rotate_right(2) ^ ra.rotate_right(13) ^ ra.rotate_right(22);
            let maj = (ra & rb) ^ (ra & rc) ^ (rb & rc);
            let t2 = s0.wrapping_add(maj);
            rh = rg;
            rg = rf;
            rf = re;
            re = rd.wrapping_add(t1);
            rd = rc;
            rc = rb;
            rb = ra;
            ra = t1.wrapping_add(t2);
        }
        for (slot, delta) in state.iter_mut().zip([ra, rb, rc, rd, re, rf, rg, rh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = [0_u8; 32];
    for (idx, word) in state.into_iter().enumerate() {
        out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;
    use std::thread;

    use super::*;

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b_vector() {
        // Official RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(pkce_s256_challenge(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn callback_parser_verifies_csrf_state_and_rejects_mismatch() {
        assert_eq!(
            parse_callback_request("GET /callback?code=abc123&state=goodstate HTTP/1.1\r\n", "goodstate"),
            Ok("abc123".to_owned())
        );
        assert!(parse_callback_request("GET /callback?code=abc123&state=evil HTTP/1.1\r\n", "goodstate").is_err());
        assert!(
            parse_callback_request("GET /callback?error=access_denied&state=goodstate HTTP/1.1\r\n", "goodstate")
                .is_err()
        );
    }

    #[test]
    fn full_loopback_pkce_flow_exchanges_code_for_refresh_bundle() {
        // Spin up a local mock OAuth token server on an ephemeral loopback port.
        let token_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let token_thread = thread::spawn(move || {
            let (mut conn, _) = token_listener.accept().unwrap();
            let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
            let mut raw = Vec::new();
            let mut chunk = [0_u8; 1024];
            let mut expected_total: Option<usize> = None;
            while expected_total.is_none_or(|want| raw.len() < want) {
                let n = conn.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if expected_total.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&raw[..pos]);
                    let content_len = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + content_len);
                }
            }
            let text = String::from_utf8_lossy(&raw);
            assert!(text.contains("grant_type=authorization_code"), "got: {text}");
            assert!(text.contains("code=test-auth-code"), "got: {text}");
            assert!(text.contains("code_verifier="), "got: {text}");
            let body = r#"{"access_token":"tok_access","refresh_token":"tok_refresh","token_type":"Bearer"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            conn.write_all(resp.as_bytes()).unwrap();
        });

        let cfg = OAuthConfig {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_url: format!("http://127.0.0.1:{token_port}/token"),
            scopes: GOOGLE_SCOPES.to_owned(),
            client_id: "test-client-id".to_owned(),
            client_secret: None,
        };

        let bundle_json = run_pkce_flow(Provider::Google, &cfg, |auth_url| {
            // Extract redirect_uri and state from the generated authorization URL and simulate browser callback.
            let (_, query) = auth_url.split_once('?').unwrap();
            let mut redirect = String::new();
            let mut state = String::new();
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "redirect_uri" {
                        redirect = percent_decode(v);
                    } else if k == "state" {
                        state = percent_decode(v);
                    }
                }
            }
            let addr = redirect.strip_prefix("http://").unwrap().split('/').next().unwrap().to_owned();
            thread::spawn(move || {
                let mut stream = TcpStream::connect(addr).unwrap();
                let req =
                    format!("GET /callback?code=test-auth-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
                stream.write_all(req.as_bytes()).unwrap();
                let mut reply = String::new();
                let _ = stream.read_to_string(&mut reply);
                assert!(reply.contains("200 OK"));
            });
            Ok(())
        })
        .unwrap();

        token_thread.join().unwrap();
        let bundle: Value = serde_json::from_str(&bundle_json).unwrap();
        assert_eq!(bundle["access_token"], "tok_access");
        assert_eq!(bundle["refresh_token"], "tok_refresh");
        assert_eq!(bundle["client_id"], "test-client-id");
        assert!(bundle["expires_at"].as_u64().unwrap_or(0) > 1_700_000_000);
    }

    #[test]
    fn microsoft_oauth_works_zero_config_and_parses_identities() {
        let dir = tempfile::tempdir().unwrap();
        let ms = OAuthConfig::for_provider(Provider::Microsoft, "", dir.path()).unwrap();
        assert_eq!(ms.client_id, DEFAULT_MICROSOFT_CLIENT_ID);
        assert!(ms.scopes.contains("Calendars.ReadWrite"));
        assert!(ms.scopes.contains("Files.ReadWrite"));

        let ms_id = parse_identity_json(
            Provider::Microsoft,
            br#"{"displayName":"Alex Rivera","userPrincipalName":"alex@contoso.com"}"#,
        )
        .unwrap();
        assert_eq!(ms_id.email, "alex@contoso.com");
        assert_eq!(ms_id.display_name, "Alex Rivera");

        let g_id = parse_identity_json(Provider::Google, br#"{"email":"alex@gmail.com","name":"Alex G"}"#).unwrap();
        assert_eq!(g_id.email, "alex@gmail.com");
        assert_eq!(g_id.display_name, "Alex G");
    }
}
