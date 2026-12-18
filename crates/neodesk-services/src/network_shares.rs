// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic LAN device & SMB share discovery, `libsecret` credential vault, and GVFS SMB mounting (`H87`, `H88`).
//!
//! Combines three complementary zero-config discovery sources so Windows PCs, Macs, Linux Samba servers, and NAS
//! appliances all show up immediately in File Explorer's **Network** view with zero user setup:
//! 1. **Pure-Rust WS-Discovery (`239.255.255.250:3702`) + `NetBIOS` NBSTAT (`UDP :137`)** for Windows 10/11 computers.
//! 2. **Avahi mDNS (`_smb._tcp`)** for macOS, Linux Samba, Synology/TrueNAS/Unraid NAS boxes.
//! 3. **Saved persistent mapped drives (`~/.config/neodesk/network-drives.toml`)** so routed/VPN hosts never vanish.
//!
//! Passwords are stored strictly in the system login keyring (`libsecret`) and NEVER written to config files,
//! passed on command lines, or logged.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;
use libsecret::SchemaAttributeType;
use neodesk_core::drives::{load_network_drives, normalize_smb_uri};
use neodesk_core::paths::XdgDirs;
use wait_timeout::ChildExt;

const KEYRING_SCHEMA: &str = "org.neodesk.SmbCredentials";
const WSD_MULTICAST: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const WSD_PORT: u16 = 3702;
const NBSTAT_PORT: u16 = 137;
static AUTH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Category of discovered LAN file-sharing host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    /// Windows 10/11 PC discovered via WS-Discovery / `NetBIOS`.
    WindowsPc,
    /// macOS, Linux Samba, or NAS appliance discovered via Avahi mDNS `_smb._tcp`.
    MacOrNas,
    /// Host remembered from a saved mapped network drive (`network-drives.toml`).
    SavedHost,
}

impl HostKind {
    /// Concise subtitle badge shown on Network cards.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WindowsPc => "Windows PC",
            Self::MacOrNas => "Network Server",
            Self::SavedHost => "Saved Server",
        }
    }
}

/// One discovered computer or file server on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkHost {
    /// Friendly display name (e.g. `MINI-DT`, `Randy's Mac Mini`).
    pub name: String,
    /// Connectable IPv4 address or `.local` hostname (e.g. `10.10.11.127`, `Randys-Mac-Mini.local`).
    pub address: String,
    /// Optional SMB workgroup/domain (e.g. `WORKGROUP`).
    pub workgroup: Option<String>,
    /// Device category for icon & subtitle.
    pub kind: HostKind,
}

/// One shared SMB folder exported by a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkShare {
    /// Share name (e.g. `shared`, `Documents`).
    pub name: String,
    /// Optional server-provided description/comment.
    pub comment: String,
    /// Canonical `smb://<host>/<share>` URI.
    pub uri: String,
}

/// SMB login credentials (held only in memory or stored in `libsecret`).
#[derive(Clone, Default)]
pub struct SmbCredentials {
    /// Username (`randy`, `guest`, ...).
    pub username: String,
    /// Optional Windows domain or workgroup.
    pub domain: String,
    /// Secret password (never logged or serialized to plain files).
    pub password: String,
}

impl std::fmt::Debug for SmbCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmbCredentials")
            .field("username", &self.username)
            .field("domain", &self.domain)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Reason listing shares on a host failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareListError {
    /// Server refused anonymous listing — caller should prompt for username & password.
    AuthRequired,
    /// Host unreachable, timed out, or `smbclient` error.
    Failed(String),
}

impl std::fmt::Display for ShareListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthRequired => f.write_str("Authentication required to view shares on this computer."),
            Self::Failed(msg) => f.write_str(msg),
        }
    }
}

/// Result of mounting an SMB share via GVFS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedShare {
    /// Canonical `smb://` URI.
    pub uri: String,
    /// Local GVFS FUSE mount path (`/run/user/$UID/gvfs/smb-share:...`) when available.
    pub local_path: Option<PathBuf>,
}

/// Reason mounting an SMB share failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountError {
    /// Server rejected credentials or credentials are required.
    AuthRequired(String),
    /// Network or GVFS mount error.
    Failed(String),
}

impl std::fmt::Display for MountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthRequired(m) | Self::Failed(m) => f.write_str(m),
        }
    }
}

fn keyring_schema() -> libsecret::Schema {
    let attrs = HashMap::from([("host", SchemaAttributeType::String), ("share", SchemaAttributeType::String)]);
    libsecret::Schema::new(KEYRING_SCHEMA, libsecret::SchemaFlags::NONE, attrs)
}

fn norm_key(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// Save SMB credentials securely in the login keyring (`libsecret`). Never writes plaintext to disk.
///
/// # Errors
/// Returns an error if the system Secret Service keyring is unavailable.
pub fn store_smb_credentials(host: &str, share: Option<&str>, creds: &SmbCredentials) -> Result<(), String> {
    let host_key = norm_key(host);
    if host_key.is_empty() || creds.username.trim().is_empty() {
        return Err("host and username are required".to_owned());
    }
    let payload = serde_json::json!({
        "u": creds.username.trim(),
        "d": creds.domain.trim(),
        "p": creds.password,
    })
    .to_string();
    let schema = keyring_schema();
    let share_key = share.map_or_else(|| "*".to_owned(), norm_key);
    let attrs = HashMap::from([("host", host_key.as_str()), ("share", share_key.as_str())]);
    let label = match share {
        Some(s) if !s.is_empty() => format!("NeoDesk Network Share ({host}/{s})"),
        _ => format!("NeoDesk Network Host ({host})"),
    };
    libsecret::password_store_sync(
        Some(&schema),
        attrs,
        Some(libsecret::COLLECTION_DEFAULT),
        &label,
        &payload,
        gio::Cancellable::NONE,
    )
    .map_err(|err| format!("could not save network credentials in keyring: {err}"))?;

    // Also cache host-level default if storing a specific share so sibling shares on the same PC connect smoothly.
    if share.is_some() {
        let host_attrs = HashMap::from([("host", host_key.as_str()), ("share", "*")]);
        let host_label = format!("NeoDesk Network Host ({host})");
        let _ = libsecret::password_store_sync(
            Some(&schema),
            host_attrs,
            Some(libsecret::COLLECTION_DEFAULT),
            &host_label,
            &payload,
            gio::Cancellable::NONE,
        );
    }
    Ok(())
}

/// Look up saved SMB credentials in `libsecret` (checking `(host, share)` first, then host-wide `(host, "*")`).
#[must_use]
pub fn lookup_smb_credentials(host: &str, share: Option<&str>) -> Option<SmbCredentials> {
    let host_key = norm_key(host);
    if host_key.is_empty() {
        return None;
    }
    let schema = keyring_schema();
    let mut keys: Vec<String> = Vec::new();
    if let Some(s) = share.filter(|s| !s.trim().is_empty()) {
        keys.push(norm_key(s));
    }
    keys.push("*".to_owned());

    for sk in keys {
        let attrs = HashMap::from([("host", host_key.as_str()), ("share", sk.as_str())]);
        let Ok(Some(secret)) = libsecret::password_lookup_sync(Some(&schema), attrs, gio::Cancellable::NONE) else {
            continue;
        };
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(secret.as_str()) {
            let username = val.get("u").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let domain = val.get("d").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let password = val.get("p").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            if !username.is_empty() {
                return Some(SmbCredentials { username, domain, password });
            }
        }
    }
    None
}

/// Remove saved SMB credentials for `(host, share)` from `libsecret`.
pub fn clear_smb_credentials(host: &str, share: Option<&str>) {
    let host_key = norm_key(host);
    if host_key.is_empty() {
        return;
    }
    let schema = keyring_schema();
    let share_key = share.map_or_else(|| "*".to_owned(), norm_key);
    let attrs = HashMap::from([("host", host_key.as_str()), ("share", share_key.as_str())]);
    let _ = libsecret::password_clear_sync(Some(&schema), attrs, gio::Cancellable::NONE);
}

/// Discover all LAN file-sharing devices via parallel WS-Discovery + `NetBIOS` NBSTAT, Avahi mDNS `_smb._tcp`,
/// and saved persistent network drives. Designed to run on a worker thread (~900 ms wall time).
#[must_use]
pub fn discover_lan_hosts(dirs: &XdgDirs, timeout_ms: u64) -> Vec<NetworkHost> {
    let budget = Duration::from_millis(timeout_ms.clamp(350, 3_000));
    let wsd_handle = thread::spawn(move || discover_ws_discovery(budget));
    let mdns_handle = thread::spawn(move || discover_avahi_smb(budget));

    let wsd_hosts = wsd_handle.join().unwrap_or_default();
    let mdns_hosts = mdns_handle.join().unwrap_or_default();
    let saved = load_network_drives(dirs);

    merge_discovered_hosts(wsd_hosts, mdns_hosts, &saved)
}

fn merge_discovered_hosts(
    wsd_hosts: Vec<NetworkHost>,
    mdns_hosts: Vec<NetworkHost>,
    saved: &[neodesk_core::drives::MappedNetworkDrive],
) -> Vec<NetworkHost> {
    let mut by_key: BTreeMap<String, NetworkHost> = BTreeMap::new();
    let mut seen_addrs: HashMap<String, String> = HashMap::new();

    for host in wsd_hosts.into_iter().chain(mdns_hosts) {
        let name_key = host.name.trim().to_ascii_lowercase();
        let addr_key = host.address.trim().to_ascii_lowercase();
        if let Some(existing_key) = seen_addrs.get(&addr_key).cloned() {
            if let Some(existing) = by_key.get_mut(&existing_key) {
                // Prefer friendly non-IP name when merging duplicate sources for the same IP.
                if existing.name == existing.address && host.name != host.address {
                    existing.name = host.name;
                }
                if existing.workgroup.is_none() {
                    existing.workgroup = host.workgroup;
                }
            }
            continue;
        }
        if by_key.contains_key(&name_key) {
            seen_addrs.insert(addr_key, name_key);
            continue;
        }
        seen_addrs.insert(addr_key, name_key.clone());
        by_key.insert(name_key, host);
    }

    for mapped in saved {
        let host_key = mapped.host.trim().to_ascii_lowercase();
        if !by_key.contains_key(&host_key) && !seen_addrs.contains_key(&host_key) {
            by_key.insert(
                host_key.clone(),
                NetworkHost {
                    name: mapped.host.clone(),
                    address: mapped.host.clone(),
                    workgroup: mapped.domain.clone(),
                    kind: HostKind::SavedHost,
                },
            );
            seen_addrs.insert(host_key.clone(), host_key);
        }
    }

    let mut out: Vec<NetworkHost> = by_key.into_values().collect();
    out.sort_by_key(|a| a.name.to_ascii_lowercase());
    out
}

/// Extract XML tag text `<prefix:Tag ...>value</...>` without pulling an XML crate dependency.
fn extract_xml_tag<'a>(xml: &'a str, local_name: &str) -> Option<&'a str> {
    let mut cursor = xml;
    while let Some(open) = cursor.find('<') {
        let rest = &cursor[open + 1..];
        let Some(end_open) = rest.find('>') else { break };
        let header = &rest[..end_open];
        if !header.starts_with('/') && !header.starts_with('?') {
            let tag_token = header.split_whitespace().next().unwrap_or_default();
            let bare = tag_token.rsplit_once(':').map_or(tag_token, |(_, t)| t);
            if bare == local_name {
                let after = &rest[end_open + 1..];
                if let Some(close) = after.find("</") {
                    let value = after[..close].trim();
                    if !value.is_empty() {
                        return Some(value);
                    }
                }
            }
        }
        cursor = &rest[end_open + 1..];
    }
    None
}

/// Parse a `NetBIOS` NBSTAT (`UDP :137`) response into `(computer_name, workgroup)`.
#[must_use]
pub fn parse_nbstat_response(buf: &[u8]) -> Option<(String, Option<String>)> {
    // 12-byte header + 34-byte encoded wildcard name + 2 type + 2 class + 4 TTL + 2 rdlength + 1 num_names = 57 bytes.
    if buf.len() < 57 {
        return None;
    }
    let count = usize::from(buf[56]);
    let mut pos = 57;
    let mut file_server: Option<String> = None;
    let mut workstation: Option<String> = None;
    let mut workgroup: Option<String> = None;

    for _ in 0..count {
        if pos + 18 > buf.len() {
            break;
        }
        let raw_name = &buf[pos..pos + 15];
        let suffix = buf[pos + 15];
        let flags = u16::from_be_bytes([buf[pos + 16], buf[pos + 17]]);
        let is_group = (flags & 0x8000) != 0;
        let name: String = raw_name
            .iter()
            .filter(|&&b| (0x20..0x7f).contains(&b))
            .map(|&b| char::from(b))
            .collect::<String>()
            .trim()
            .to_owned();
        if !name.is_empty() && !name.starts_with("__") {
            if is_group && suffix == 0x00 && workgroup.is_none() {
                workgroup = Some(name);
            } else if !is_group && suffix == 0x20 && file_server.is_none() {
                file_server = Some(name);
            } else if !is_group && suffix == 0x00 && workstation.is_none() {
                workstation = Some(name);
            }
        }
        pos += 18;
    }
    let host = file_server.or(workstation)?;
    Some((host, workgroup))
}

/// Query a Windows/Samba IPv4 address for its `NetBIOS` computer name and workgroup via `UDP :137`.
fn query_nbstat(ip: Ipv4Addr, timeout: Duration) -> Option<(String, Option<String>)> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let _ = sock.set_read_timeout(Some(timeout));
    // Standard RFC 1002 NBSTAT wildcard query (`*`).
    let pkt: [u8; 50] = [
        0xab, 0xcd, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, b'C', b'K', b'A', b'A', b'A',
        b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A',
        b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', b'A', 0x00, 0x00, 0x21, 0x00, 0x01,
    ];
    sock.send_to(&pkt, SocketAddrV4::new(ip, NBSTAT_PORT)).ok()?;
    let mut buf = [0_u8; 2048];
    let (len, _) = sock.recv_from(&mut buf).ok()?;
    parse_nbstat_response(&buf[..len])
}

/// Discover Windows 10/11 computers on the LAN via WS-Discovery UDP multicast (`239.255.255.250:3702`).
fn discover_ws_discovery(timeout: Duration) -> Vec<NetworkHost> {
    let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) else {
        return Vec::new();
    };
    let _ = sock.set_multicast_ttl_v4(2);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(180)));

    let seq = AUTH_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
         xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
         xmlns:wsd=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
         xmlns:wsdp=\"http://schemas.xmlsoap.org/ws/2006/02/devprof\">\
         <soap:Header>\
         <wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
         <wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action>\
         <wsa:MessageID>urn:uuid:00000000-4e44-4f53-8000-{seq:012x}</wsa:MessageID>\
         </soap:Header>\
         <soap:Body><wsd:Probe><wsd:Types>wsdp:Device</wsd:Types></wsd:Probe></soap:Body>\
         </soap:Envelope>"
    );
    let dest = SocketAddrV4::new(WSD_MULTICAST, WSD_PORT);
    if sock.send_to(probe.as_bytes(), dest).is_err() {
        return Vec::new();
    }
    let mut resent = false;
    let resend_at = Instant::now() + Duration::from_millis(200);

    // Deduplicate multi-homed Windows machines (Ethernet + Wi-Fi share the same WSD EndpointReference UUID).
    let mut computers: BTreeMap<String, Ipv4Addr> = BTreeMap::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0_u8; 8192];
    while Instant::now() < deadline {
        if !resent && Instant::now() >= resend_at {
            let _ = sock.send_to(probe.as_bytes(), dest);
            resent = true;
        }
        match sock.recv_from(&mut buf) {
            Ok((len, std::net::SocketAddr::V4(src))) => {
                let text = String::from_utf8_lossy(&buf[..len]);
                let types = extract_xml_tag(&text, "Types").unwrap_or_default();
                if !types.contains("Computer") {
                    continue;
                }
                let ep_id = extract_xml_tag(&text, "Address").map_or_else(|| src.ip().to_string(), str::to_owned);
                computers.entry(ep_id).or_insert(*src.ip());
            }
            Ok(_) => {}
            Err(_) => {
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
    }

    let mut hosts = Vec::with_capacity(computers.len());
    for ip in computers.into_values() {
        let (name, workgroup) = query_nbstat(ip, Duration::from_millis(350)).unwrap_or_else(|| (ip.to_string(), None));
        hosts.push(NetworkHost { name, address: ip.to_string(), workgroup, kind: HostKind::WindowsPc });
    }
    hosts
}

/// Unescape Avahi `-p` decimal escape sequences (`\032` → space, `\039` → `'`).
#[must_use]
pub fn unescape_avahi(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && let Ok(s) = std::str::from_utf8(&bytes[i + 1..i + 4])
            && let Ok(val) = s.parse::<u8>()
        {
            out.push(val);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse `avahi-browse -rt _smb._tcp -p` stdout into [`NetworkHost`] records (pure & unit-testable).
#[must_use]
pub fn parse_avahi_smb_output(stdout: &str) -> Vec<NetworkHost> {
    let mut by_name: BTreeMap<String, NetworkHost> = BTreeMap::new();
    for line in stdout.lines() {
        if !line.starts_with("=;") {
            continue;
        }
        let cols: Vec<&str> = line.split(';').collect();
        if cols.len() < 9 {
            continue;
        }
        let proto = cols[2];
        let name = unescape_avahi(cols[3]);
        let hostname = cols[6].trim();
        let addr = cols[7].trim();
        if name.is_empty() || addr.is_empty() {
            continue;
        }
        let preferred_addr = if addr.contains(':') && !hostname.is_empty() { hostname } else { addr };
        let key = name.to_ascii_lowercase();
        let replace = match by_name.get(&key) {
            None => true,
            // Prefer IPv4 address over IPv6 or `.local` hostname when both resolve on the same LAN.
            Some(prev) => proto == "IPv4" && prev.address.parse::<Ipv4Addr>().is_err(),
        };
        if replace {
            by_name.insert(
                key,
                NetworkHost { name, address: preferred_addr.to_owned(), workgroup: None, kind: HostKind::MacOrNas },
            );
        }
    }
    by_name.into_values().collect()
}

fn discover_avahi_smb(timeout: Duration) -> Vec<NetworkHost> {
    let Ok(mut child) = Command::new("/usr/bin/avahi-browse")
        .args(["-rt", "_smb._tcp", "-p"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let _ = child.wait_timeout(timeout);
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let Ok(out) = child.wait_with_output() else {
        return Vec::new();
    };
    parse_avahi_smb_output(&String::from_utf8_lossy(&out.stdout))
}

/// RAII temporary `0600` smbclient auth file that zeroes and unlinks itself on drop.
struct EphemeralAuthFile {
    path: PathBuf,
}

impl EphemeralAuthFile {
    fn create(creds: &SmbCredentials) -> Result<Self, String> {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let seq = AUTH_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("neodesk-smb-{}-{seq}.auth", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("could not create temporary SMB auth file: {e}"))?;
        let mut body = format!("username = {}\npassword = {}\n", creds.username.trim(), creds.password);
        if !creds.domain.trim().is_empty() {
            body.push_str("domain = ");
            body.push_str(creds.domain.trim());
            body.push('\n');
        }
        file.write_all(body.as_bytes()).map_err(|e| format!("could not write temporary SMB auth file: {e}"))?;
        let _ = file.flush();
        Ok(Self { path })
    }
}

impl Drop for EphemeralAuthFile {
    fn drop(&mut self) {
        if let Ok(meta) = fs::metadata(&self.path) {
            let zeros = vec![0_u8; usize::try_from(meta.len()).unwrap_or(0).min(4096)];
            let _ = fs::write(&self.path, zeros);
        }
        let _ = fs::remove_file(&self.path);
    }
}

/// Parse `smbclient -g -L //<host>` output into user-visible disk shares (skipping hidden `$` administrative shares).
#[must_use]
pub fn parse_smbclient_shares(host: &str, stdout: &str) -> Vec<NetworkShare> {
    let mut shares = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.splitn(3, '|');
        let kind = parts.next().unwrap_or_default().trim();
        let name = parts.next().unwrap_or_default().trim();
        let comment = parts.next().unwrap_or_default().trim();
        if kind == "Disk" && !name.is_empty() && !name.ends_with('$') {
            shares.push(NetworkShare {
                name: name.to_owned(),
                comment: comment.to_owned(),
                uri: normalize_smb_uri(host, name),
            });
        }
    }
    shares.sort_by_key(|a| a.name.to_ascii_lowercase());
    shares
}

/// Enumerate user-visible SMB disk shares on `host` using supplied credentials, saved `libsecret` credentials,
/// or anonymous guest probing.
///
/// # Errors
/// Returns [`ShareListError::AuthRequired`] if the server requires login credentials, or [`ShareListError::Failed`]
/// if the host is unreachable.
pub fn list_host_shares(host: &str, creds: Option<&SmbCredentials>) -> Result<Vec<NetworkShare>, ShareListError> {
    let host_clean = host.trim().trim_matches('/').trim_matches('\\');
    if host_clean.is_empty() {
        return Err(ShareListError::Failed("Host name cannot be empty.".to_owned()));
    }
    let resolved_creds = creds.cloned().or_else(|| lookup_smb_credentials(host_clean, None));
    let auth_guard = match resolved_creds.as_ref() {
        Some(c) if !c.username.trim().is_empty() => Some(EphemeralAuthFile::create(c).map_err(ShareListError::Failed)?),
        _ => None,
    };

    let target = format!("//{host_clean}");
    let mut cmd = Command::new("/usr/bin/smbclient");
    cmd.args(["-g", "-L", &target, "--timeout=5"]);
    if let Some(ref auth) = auth_guard {
        cmd.arg("-A").arg(&auth.path);
    } else {
        cmd.arg("-N");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| ShareListError::Failed(format!("Could not run smbclient: {e}")))?;
    let waited = child.wait_timeout(Duration::from_secs(7)).map_err(|e| ShareListError::Failed(e.to_string()))?;
    if waited.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ShareListError::Failed(format!("Timed out contacting {host_clean}.")));
    }
    let out = child.wait_with_output().map_err(|e| ShareListError::Failed(e.to_string()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stdout}\n{stderr}");

    let shares = parse_smbclient_shares(host_clean, &stdout);
    if !shares.is_empty() {
        return Ok(shares);
    }
    if combined.contains("NT_STATUS_ACCESS_DENIED")
        || combined.contains("NT_STATUS_LOGON_FAILURE")
        || combined.contains("NT_STATUS_ACCOUNT_RESTRICTION")
        || combined.contains("NT_STATUS_NO_SUCH_USER")
        || combined.contains("NT_STATUS_WRONG_PASSWORD")
        || (!out.status.success() && resolved_creds.is_none() && combined.contains("Anonymous login"))
    {
        return Err(ShareListError::AuthRequired);
    }
    if out.status.success() {
        return Ok(Vec::new());
    }
    let msg = stderr
        .lines()
        .chain(stdout.lines())
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Could not connect to computer.")
        .trim()
        .to_owned();
    Err(ShareListError::Failed(msg))
}

/// Mount an SMB share asynchronously via GVFS (`gio::File::mount_enclosing_volume`), supplying credentials from
/// `creds` (or `libsecret` when `creds` is `None`) without ever blocking the GTK main loop.
pub fn mount_smb_async<F>(host: &str, share: &str, creds: Option<SmbCredentials>, remember_in_keyring: bool, on_done: F)
where
    F: FnOnce(Result<MountedShare, MountError>) + 'static,
{
    let uri = normalize_smb_uri(host, share);
    let file = gio::File::for_uri(&uri);

    // Already mounted in GVFS? Return immediately with live local path!
    if file.find_enclosing_mount(gio::Cancellable::NONE).is_ok() {
        on_done(Ok(MountedShare { uri, local_path: file.path() }));
        return;
    }

    let resolved = creds.or_else(|| lookup_smb_credentials(host, Some(share)));
    let op = gio::MountOperation::new();
    let asked_once = std::rc::Rc::new(std::cell::Cell::new(false));
    let auth_failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let creds_rc = std::rc::Rc::new(resolved.clone());

    {
        let asked_once = std::rc::Rc::clone(&asked_once);
        let auth_failed = std::rc::Rc::clone(&auth_failed);
        let creds_rc = std::rc::Rc::clone(&creds_rc);
        op.connect_ask_password(move |op, _message, _default_user, _default_domain, flags| {
            if asked_once.replace(true) {
                auth_failed.set(true);
                op.reply(gio::MountOperationResult::Aborted);
                return;
            }
            if let Some(c) = creds_rc.as_ref()
                && !c.username.trim().is_empty()
            {
                if flags.contains(gio::AskPasswordFlags::NEED_USERNAME) {
                    op.set_username(Some(c.username.trim()));
                }
                if flags.contains(gio::AskPasswordFlags::NEED_DOMAIN) && !c.domain.trim().is_empty() {
                    op.set_domain(Some(c.domain.trim()));
                }
                if flags.contains(gio::AskPasswordFlags::NEED_PASSWORD) {
                    op.set_password(Some(&c.password));
                }
                if flags.contains(gio::AskPasswordFlags::SAVING_SUPPORTED) {
                    op.set_password_save(if remember_in_keyring {
                        gio::PasswordSave::Permanently
                    } else {
                        gio::PasswordSave::ForSession
                    });
                }
                op.reply(gio::MountOperationResult::Handled);
            } else {
                auth_failed.set(true);
                op.reply(gio::MountOperationResult::Aborted);
            }
        });
    }

    let host_owned = host.to_owned();
    let share_owned = share.to_owned();
    let uri_ret = uri.clone();
    file.mount_enclosing_volume(gio::MountMountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |res| match res {
        Ok(()) => {
            if remember_in_keyring && let Some(c) = resolved.as_ref() {
                let _ = store_smb_credentials(&host_owned, Some(&share_owned), c);
            }
            let local_path = gio::File::for_uri(&uri_ret).path();
            on_done(Ok(MountedShare { uri: uri_ret, local_path }));
        }
        Err(err) => {
            if err.matches(gio::IOErrorEnum::AlreadyMounted) {
                let local_path = gio::File::for_uri(&uri_ret).path();
                on_done(Ok(MountedShare { uri: uri_ret, local_path }));
                return;
            }
            let msg = err.message().to_string();
            if auth_failed.get()
                || err.matches(gio::IOErrorEnum::PermissionDenied)
                || msg.to_ascii_lowercase().contains("password")
                || msg.to_ascii_lowercase().contains("permission")
                || msg.to_ascii_lowercase().contains("logon")
                || msg.to_ascii_lowercase().contains("cancelled")
                || msg.to_ascii_lowercase().contains("aborted")
            {
                on_done(Err(MountError::AuthRequired(
                    "Sign in with your username and password for this network share.".to_owned(),
                )));
            } else {
                on_done(Err(MountError::Failed(msg)));
            }
        }
    });
}

/// Unmount a mounted GVFS SMB share asynchronously (no-op success if already unmounted).
pub fn unmount_smb_async<F>(uri: &str, on_done: F)
where
    F: FnOnce(Result<(), String>) + 'static,
{
    let file = gio::File::for_uri(uri);
    let Ok(mount) = file.find_enclosing_mount(gio::Cancellable::NONE) else {
        on_done(Ok(()));
        return;
    };
    mount.unmount_with_operation(
        gio::MountUnmountFlags::NONE,
        None::<&gio::MountOperation>,
        gio::Cancellable::NONE,
        move |res| match res {
            Ok(()) => on_done(Ok(())),
            Err(err) => on_done(Err(err.message().to_string())),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avahi_smb_records_and_unescapes_names() {
        let sample = "\
+;enp67s0u2u4;IPv4;Randy\\039s\\032Mac\\032Mini;Microsoft Windows Network;local
=;enp67s0u2u4;IPv6;Randy\\039s\\032Mac\\032Mini;Microsoft Windows Network;local;Randys-Mac-Mini.local;fe80::1;445;
=;enp67s0u2u4;IPv4;Randy\\039s\\032Mac\\032Mini;Microsoft Windows Network;local;Randys-Mac-Mini.local;10.10.11.191;445;
";
        let hosts = parse_avahi_smb_output(sample);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "Randy's Mac Mini");
        assert_eq!(hosts[0].address, "10.10.11.191");
        assert_eq!(hosts[0].kind, HostKind::MacOrNas);
    }

    #[test]
    fn parses_smbclient_shares_skipping_admin_dollar_shares() {
        let sample = "\
Disk|ADMIN$|Remote Admin
Disk|C$|Default share
Disk|IPC$|Remote IPC
Disk|shared|Team files
Disk|Backups|NAS Backup Volume
Printer|HP_Laser|Office Printer
";
        let shares = parse_smbclient_shares("10.10.11.127", sample);
        assert_eq!(shares.len(), 2);
        assert_eq!(shares[0].name, "Backups");
        assert_eq!(shares[0].uri, "smb://10.10.11.127/Backups");
        assert_eq!(shares[1].name, "shared");
        assert_eq!(shares[1].comment, "Team files");
        assert_eq!(shares[1].uri, "smb://10.10.11.127/shared");
    }

    #[test]
    fn parses_netbios_nbstat_file_server_and_workgroup() {
        let mut pkt = vec![0_u8; 57 + 18 * 2];
        pkt[56] = 2;
        // Entry 0: WORKGROUP <00> group (0x8000)
        pkt[57..66].copy_from_slice(b"WORKGROUP");
        pkt[66..72].fill(b' ');
        pkt[72] = 0x00;
        pkt[73] = 0x80;
        pkt[74] = 0x00;
        // Entry 1: MINI-DT <20> unique (0x0400)
        let off = 57 + 18;
        pkt[off..off + 7].copy_from_slice(b"MINI-DT");
        pkt[off + 7..off + 15].fill(b' ');
        pkt[off + 15] = 0x20;
        pkt[off + 16] = 0x04;
        pkt[off + 17] = 0x00;

        let parsed = parse_nbstat_response(&pkt);
        assert_eq!(parsed, Some(("MINI-DT".to_owned(), Some("WORKGROUP".to_owned()))));
    }
}
