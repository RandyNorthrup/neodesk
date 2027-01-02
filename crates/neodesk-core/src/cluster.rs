// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk Unified Multi-Node Compute Cluster (`H188` / `H293`).
//!
//! Unifies multiple NeoDesk devices over a **transport-aware trust model**:
//!
//! - **Physical Thunderbolt / USB4 (`nd-cluster0`, `10.240.0.0/16`, `MTU 65520`):** Layer-2 STP
//!   bridge isolated in `firewalld`'s `trusted` zone with authenticated UDP peer discovery
//!   (`DEFAULT_DISCOVERY_PORT = 44711`) so plugging in a 2nd, 3rd, 4th... Thunderbolt device
//!   automatically discovers peers, exchanges/validates cluster credentials over the physical
//!   cable, and registers them into the unified pool.
//! - **Wired Ethernet / Wi-Fi LAN (`enp*` / `wlan0`):** Never auto-connected. Un-paired LAN peers
//!   are strictly read-only (`Available to Pair`) and rejected on ALL compute, RAM, build, and LLM
//!   RPCs until explicitly paired with a time-limited 6-digit random code (`PairingOffer`, 120 s
//!   TTL, constant-time verified) via `PairRequest` / `PairApproved`, with 1-click `revoke_peer()`.
//! - **Kernel-Level Pooled Remote RAM (`nvme-tcp` / `nvmet-tcp` + `brd`):** Exports up to 50% of
//!   available host RAM (1–64 GiB) strictly on `nd-cluster0` (`10.240.x.y:4420`) and attaches it on
//!   peers as high-priority tiered RAM swap (`swapon -p 100`).
//! - **Unified Distributed Compilation (`sccache-dist`):** Pools build slots across 1 → 2 → N
//!   chained nodes over `nd-cluster0` with HS256 JWT server auth.
//! - **Distributed Local LLMs (`llama.cpp --rpc`), Distributed Media Encoding (`ffmpeg`), and
//!   GPU Offload:** Aggregates CPU cores, RAM, GPU VRAM, build slots, remote RAM, and RPC endpoints.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::paths::{APP_NAME, XdgDirs};

/// Persistent cluster config file (`0600`) under `$XDG_CONFIG_HOME/neodesk/`.
pub const CLUSTER_CONFIG_FILE: &str = "cluster.toml";
/// Ephemeral active 6-digit LAN pairing offer file (`0600`) under `$XDG_CONFIG_HOME/neodesk/`.
pub const PAIRING_OFFER_FILE: &str = "pairing-offer.json";
/// Default TCP port for NeoDesk Cluster control, telemetry, pairing, and distributed media RPC.
pub const DEFAULT_CONTROL_PORT: u16 = 44_710;
/// Default UDP port for authenticated Thunderbolt daisy-chain peer discovery on `nd-cluster0`.
pub const DEFAULT_DISCOVERY_PORT: u16 = 44_711;
/// Default TCP port for `llama.cpp` distributed GPU/RAM tensor RPC workers (`rpc-server`).
pub const DEFAULT_LLM_RPC_PORT: u16 = 50_052;
/// Default TCP port for kernel `nvmet-tcp` pooled remote RAM targets strictly on `nd-cluster0`.
pub const DEFAULT_NVME_PORT: u16 = 4_420;
/// Default TCP port for the `sccache-dist` build scheduler strictly on `nd-cluster0`.
pub const DEFAULT_SCCACHE_SCHEDULER_PORT: u16 = 10_600;
/// Default TCP port for each `sccache-dist` build worker strictly on `nd-cluster0`.
pub const DEFAULT_SCCACHE_SERVER_PORT: u16 = 10_501;
/// Name of the Thunderbolt daisy-chain Layer-2 STP bridge managed by `neodesk-helper`.
pub const CLUSTER_BRIDGE: &str = "nd-cluster0";
/// Jumbo-frame MTU tuned for 20–40 Gbps Thunderbolt / USB4 `thunderbolt_net` links.
pub const CLUSTER_MTU: u16 = 65_520;
/// Dedicated RFC1918 `/16` prefix reserved for zero-config Thunderbolt daisy-chain addressing.
pub const CLUSTER_SUBNET_PREFIX: &str = "10.240";
/// Directed subnet broadcast address for `nd-cluster0` (`10.240.0.0/16`) discovery beacons.
pub const CLUSTER_BROADCAST_ADDR: &str = "10.240.255.255";
/// Subsystem NQN used for kernel `nvmet-tcp` pooled remote RAM exports.
pub const NVME_RAM_SUBSYS_NQN: &str = "neodesk-ram";
/// Lifetime in seconds for a 6-digit LAN pairing offer code before expiry.
pub const PAIRING_CODE_TTL_SECS: u64 = 120;
/// Maximum wrong pairing guesses allowed before the active 6-digit offer is immediately burned.
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;
/// Maximum failed pairing attempts allowed per source IP inside `PAIRING_RATE_LIMIT_WINDOW_SECS`.
pub const PAIRING_RATE_LIMIT_MAX_FAILS: usize = 3;
/// Sliding window duration (seconds) for per-source-IP pairing brute-force throttling.
pub const PAIRING_RATE_LIMIT_WINDOW_SECS: u64 = 10;
/// Mandatory throttle delay (milliseconds) applied on every failed pairing attempt.
pub const PAIRING_WRONG_GUESS_DELAY_MS: u64 = 400;
/// Maximum timestamp skew (`±30 s`) accepted for authenticated beacons and per-request RPC MACs.
pub const AUTH_MAX_SKEW_SECS: u64 = 30;
/// Maximum JSON RPC header line length in bytes (`64 KiB`) to prevent memory exhaustion `DoS`.
pub const MAX_RPC_LINE_BYTES: u64 = 65_536;
/// Maximum concurrent TCP RPC handler threads served by the cluster daemon.
pub const MAX_CONCURRENT_RPC_THREADS: usize = 32;
/// Maximum concurrent TCP RPC connections allowed from any single source IP (`DoS` cap).
pub const MAX_CONNS_PER_IP: usize = 4;
/// Initial read timeout (seconds) for reading an unauthenticated RPC header line (enforced as total deadline).
pub const RPC_HEADER_READ_TIMEOUT_SECS: u64 = 5;
/// Maximum number of `PairChallenge` handshakes issued per active `PairingOffer` (bounds timing/oracle probing).
pub const MAX_CHALLENGES_PER_OFFER: u8 = 20;
/// Fixed constant-count iteration bound for `speke_base_point` hash-to-curve (eliminates secret-dependent loop timing).
const SPEKE_FIXED_ITERS: u32 = 32;
/// Maximum GiB allowed for a single host's kernel remote RAM export (`1..=64` GiB, also capped at 50% available RAM).
pub const MAX_RAM_EXPORT_GIB: u32 = 64;
/// Root-owned marker file indicating Cluster mode is enabled for `udev` Thunderbolt hotplug.
pub const CLUSTER_ENABLED_MARKER: &str = "/etc/neodesk/cluster-enabled";
/// Runtime status directory (`0755`) holding non-secret pool state written by `neodesk-helper`.
pub const CLUSTER_RUNTIME_DIR: &str = "/run/neodesk-cluster";
/// Root-only (`0700`) runtime directory holding `sccache-dist` keys and configs.
pub const SCCACHE_RUNTIME_DIR: &str = "/run/neodesk-sccache";

const NEODESK_HELPER_BIN: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC_BIN: &str = "/usr/bin/pkexec";
const MAX_CHUNK_BYTES: usize = 256 * 1024 * 1024; // 256 MiB per media chunk safety cap
/// How long to wait for the answer of a peer that didn't take the whole payload. It was sent before the connection ended.
const ANSWER_AFTER_FAILED_SEND: Duration = Duration::from_secs(1);
const BEACON_VERSION: u8 = 2;
const MAX_BEACON_BYTES: usize = 4096;
const MIN_SECRET_LEN: usize = 16;
const MAX_SEEN_BEACON_NONCES: usize = 1024;
const MAX_SEEN_RPC_NONCES: usize = 2048;
const MAX_SEEN_LLM_BULK_NONCES: usize = 16_384;
const NONCE_CACHE_TTL_SECS: u64 = AUTH_MAX_SKEW_SECS * 2 + 5;
const PAIR_CHALLENGE_TTL_SECS: u64 = 60;
const MAX_PENDING_PAIR_CHALLENGES: usize = 64;
const MAX_RATE_LIMIT_IPS: usize = 256;
const TB_PROBE_DOMAIN_KEY: &[u8] = b"neodesk-thunderbolt-l2-probe-v2";
const NEODESK_SCCACHE_HEADER: &str = "# Managed by NeoDesk Cluster distributed compilation pool (0600).";
const SECRET_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const _: () = assert!(SECRET_ALPHABET.len() == 64);

#[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
pub(crate) const O_NOFOLLOW_FLAG: i32 = 0o100_000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
pub(crate) const O_NOFOLLOW_FLAG: i32 = 0o400_000;

/// Operating role for this machine in a NeoDesk Compute Cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClusterRole {
    /// Standalone machine (cluster networking and worker daemons disabled).
    #[default]
    Off,
    /// Primary coordinator node: pools workers for LLMs, encoding, compilation, RAM, and GPU offload.
    Coordinator,
    /// Worker node: contributes CPU cores, RAM, build slots, and GPU/VRAM to the supercomputer pool.
    Worker,
}

/// Physical or network transport connecting a cluster peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClusterTransport {
    /// Physical Thunderbolt / USB4 P2P cable on `nd-cluster0` (`10.240.0.0/16`, 65 KB MTU).
    #[default]
    Thunderbolt,
    /// Wired Ethernet or Wi-Fi LAN link (never auto-connected; requires explicit 6-digit pairing).
    Ethernet,
}

impl ClusterTransport {
    /// Classify a peer's transport from its IP address or `ip:port` endpoint.
    #[must_use]
    pub fn from_address(addr: &str) -> Self {
        let host = strip_endpoint_port(addr);
        if is_valid_cluster_ip(host) { Self::Thunderbolt } else { Self::Ethernet }
    }

    /// Short display label for UI badges and CLI output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Thunderbolt => "Thunderbolt",
            Self::Ethernet => "Ethernet",
        }
    }
}

/// Time-limited 6-digit random pairing offer (`000000`–`999999`) for explicitly authorizing a LAN peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingOffer {
    /// Six-digit numeric code generated from the OS CSPRNG (`/dev/urandom`).
    pub code: String,
    /// Unix timestamp (seconds) when the offer was created.
    pub created_unix: u64,
    /// Unix timestamp (seconds) when the offer expires (`created_unix + 120`).
    pub expires_unix: u64,
    /// Number of failed pairing attempts recorded against this offer (burned at `MAX_PAIRING_ATTEMPTS`).
    #[serde(default)]
    pub failed_attempts: u8,
    /// Number of `PairChallenge` handshakes issued against this offer (capped at `MAX_CHALLENGES_PER_OFFER`).
    #[serde(default)]
    pub issued_challenges: u8,
}

impl PairingOffer {
    /// Generate a fresh cryptographically random 6-digit pairing offer valid for 120 seconds.
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG (`/dev/urandom`) cannot be read (never falls back to `"000000"`).
    pub fn generate() -> Result<Self, String> {
        Self::generate_at(unix_now_secs())
    }

    /// Generate a fresh cryptographically random 6-digit pairing offer anchored at `now_unix`.
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG (`/dev/urandom`) cannot be read.
    pub fn generate_at(now_unix: u64) -> Result<Self, String> {
        Self::generate_at_from(now_unix, Path::new("/dev/urandom"))
    }

    fn generate_at_from(now_unix: u64, csprng_path: &Path) -> Result<Self, String> {
        // Rejection sampling eliminates modulo bias across 0..1_000_000 (4_294_000_000 is exact multiple).
        const LIMIT: u32 = 4_294_000_000;
        let mut raw = [0_u8; 4];
        for _ in 0..32 {
            fill_random_bytes_from(csprng_path, &mut raw)?;
            let val = u32::from_be_bytes(raw);
            if val < LIMIT {
                let n = val % 1_000_000;
                return Ok(Self {
                    code: format!("{n:06}"),
                    created_unix: now_unix,
                    expires_unix: now_unix.saturating_add(PAIRING_CODE_TTL_SECS),
                    failed_attempts: 0,
                    issued_challenges: 0,
                });
            }
        }
        Err("OS CSPRNG failed rejection sampling for pairing code".to_owned())
    }

    /// Return `true` when this offer has reached or exceeded `MAX_PAIRING_ATTEMPTS` wrong guesses.
    #[must_use]
    pub const fn is_exhausted(&self) -> bool {
        self.failed_attempts >= MAX_PAIRING_ATTEMPTS
    }

    /// Return `true` when this offer has expired relative to `now_unix`.
    #[must_use]
    pub const fn is_expired_at(&self, now_unix: u64) -> bool {
        now_unix >= self.expires_unix
    }

    /// Return `true` when this offer is still active (neither expired nor burned by failed attempts).
    #[must_use]
    pub const fn is_active_at(&self, now_unix: u64) -> bool {
        !self.is_expired_at(now_unix) && !self.is_exhausted()
    }

    /// Return `true` when this offer has expired relative to the system wall clock.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.is_expired_at(unix_now_secs())
    }

    /// Remaining seconds before this offer expires (`0` when already expired or burned).
    #[must_use]
    pub fn remaining_secs(&self) -> u64 {
        if self.is_exhausted() { 0 } else { self.expires_unix.saturating_sub(unix_now_secs()) }
    }

    /// Increment `failed_attempts` and return `true` if this offer is now burned (`>= MAX_PAIRING_ATTEMPTS`).
    pub fn record_failed_attempt(&mut self) -> bool {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        self.is_exhausted()
    }

    /// Return `true` when this offer has reached `MAX_CHALLENGES_PER_OFFER` issued challenges.
    #[must_use]
    pub const fn is_challenge_capped(&self) -> bool {
        self.issued_challenges >= MAX_CHALLENGES_PER_OFFER
    }

    /// Attempt to issue one `PairChallenge` against this offer; returns `false` once `MAX_CHALLENGES_PER_OFFER` is reached.
    pub fn record_challenge(&mut self) -> bool {
        if self.issued_challenges >= MAX_CHALLENGES_PER_OFFER {
            return false;
        }
        self.issued_challenges = self.issued_challenges.saturating_add(1);
        true
    }

    /// Verify `candidate` against this offer at `now_unix` using constant-time byte comparison.
    #[must_use]
    pub fn verify_at(&self, candidate: &str, now_unix: u64) -> bool {
        let trimmed = candidate.trim();
        let digits_ok = trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_digit());
        let code_ok = constant_time_eq(trimmed, &self.code);
        self.is_active_at(now_unix) && digits_ok && code_ok
    }

    /// Verify `candidate` against this offer using constant-time comparison and current system time.
    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        self.verify_at(candidate, unix_now_secs())
    }

    /// Canonical path to the active pairing offer file (`0600`) under `$XDG_CONFIG_HOME/neodesk/`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join(APP_NAME).join(PAIRING_OFFER_FILE)
    }

    /// Atomically persist this pairing offer with strict `0600` permissions (`O_CREAT | O_EXCL | O_NOFOLLOW`).
    ///
    /// # Errors
    /// Returns an error if serialization or file I/O fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let body = serde_json::to_string_pretty(self).map_err(|err| format!("serialize pairing offer: {err}"))?;
        write_file_0600_atomic(path, body.as_bytes())
    }

    /// Load a non-expired, non-exhausted pairing offer from `path`, deleting any stale/burned offer automatically.
    #[must_use]
    pub fn load_valid(path: &Path) -> Option<Self> {
        let raw = fs::read_to_string(path).ok()?;
        let offer: Self = serde_json::from_str(&raw).ok()?;
        if offer.is_expired() || offer.is_exhausted() {
            let _ = fs::remove_file(path);
            return None;
        }
        Some(offer)
    }
}

/// Explicitly paired wired Ethernet / Wi-Fi LAN peer authorized until revoked by the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedLanPeer {
    /// Canonical peer IP address without port (e.g. `"192.168.1.42"`).
    pub address: String,
    /// Control port on the paired peer (`44710`).
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    /// Peer hostname observed at pairing time.
    pub hostname: String,
    /// Dedicated per-peer 24-character authentication token (invalidated immediately on revoke).
    pub peer_token: String,
    /// Unix timestamp (seconds) when the user explicitly approved pairing.
    pub paired_unix: u64,
}

impl PairedLanPeer {
    /// Return the `ip:port` control endpoint for this paired LAN peer.
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.address, self.control_port)
    }
}

/// Explicitly onboarded physical Thunderbolt peer authenticated with its own unique per-peer token.
///
/// Issuing one 256-bit `peer_token` per Thunderbolt peer guarantees that revoking worker B never
/// invalidates innocent workers C or D, while recording `node_id` + `ip` + `hostname` blocks B
/// from re-bootstrapping even if it changes its `10.240.x.y` address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedTbPeer {
    /// Stable hardware-derived node identifier (`local_node_id()`).
    pub node_id: String,
    /// Thunderbolt fabric IPv4 address (`10.240.x.y`).
    pub ip: String,
    /// Control port on the peer (`44710`).
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    /// Peer hostname observed at bootstrap time.
    pub hostname: String,
    /// Dedicated per-peer 256-bit hex authentication token.
    pub peer_token: String,
    /// Optional NVMe-oF Host NQN reported by this peer.
    #[serde(default)]
    pub nvme_hostnqn: Option<String>,
}

impl TrustedTbPeer {
    /// Return the `ip:port` control endpoint for this trusted Thunderbolt peer.
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.ip, self.control_port)
    }
}

/// Read-only peer discovery summary used by the Cluster UI and CLI (`Available to Pair` vs trusted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    /// Peer hostname.
    pub hostname: String,
    /// Peer IPv4/IPv6 address.
    pub address: String,
    /// Peer control TCP port.
    pub control_port: u16,
    /// Transport connecting this peer (`Thunderbolt` or `Ethernet`).
    pub transport: ClusterTransport,
    /// `true` if trusted on Thunderbolt or explicitly paired on LAN; `false` = read-only `Available to Pair`.
    pub paired: bool,
    /// Human-readable trust badge (`"Trusted Thunderbolt"`, `"Paired LAN"`, `"Available to Pair"`).
    pub status_label: String,
    /// Optional stable peer node identifier (`local_node_id()`).
    #[serde(default)]
    pub node_id: Option<String>,
}

/// Authorization decision for an incoming cluster RPC connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcAuthDecision {
    /// Physical Thunderbolt cable (`10.240.x.y`) or local loopback authenticated with cluster/per-peer token.
    TrustedFabric,
    /// Explicitly paired Ethernet/LAN peer authenticated with its dedicated per-peer token.
    PairedLan,
    /// Un-paired Ethernet/LAN host (strictly read-only `Available to Pair`; rejected on all compute/RAM/build/LLM RPCs).
    UnpairedLan,
    /// Peer IP, `node_id`, or hostname was explicitly revoked by the user.
    Revoked,
    /// Valid MAC format whose timestamp or nonce was replayed/expired.
    Replay,
    /// Credentials failed constant-time verification.
    Unauthorized,
}

/// Outcome returned when revoking a cluster peer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // explicit independent revocation status flags
pub struct RevokeOutcome {
    /// `true` if a paired peer, Thunderbolt peer, or IP/node target was evicted/revoked.
    pub removed: bool,
    /// `true` if `shared_secret` was rotated because a legacy shared-secret Thunderbolt peer was revoked.
    pub rotated_secret: bool,
    /// `true` if any Thunderbolt peer was revoked.
    pub revoked_thunderbolt: bool,
    /// `true` if any Ethernet LAN peer was revoked.
    pub revoked_lan: bool,
    /// Canonical IP addresses recorded into `revoked_peers`.
    pub revoked_ips: Vec<String>,
    /// All canonical identifiers (`ip` and `node_id` ONLY — never hostnames) recorded into `revoked_peers`.
    pub revoked_ids: Vec<String>,
}

/// Optional correlation between a revoked peer's `ip` and hardware `node_id` so `unrevoke_peer`
/// on either identifier cleanly removes both without leaving an orphaned block entry behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokedPeerRecord {
    /// Revoked peer's IP address (if known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// Revoked peer's stable hardware-derived `node_id` (if known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

/// Evaluate the transport-aware trust gate for an incoming cluster RPC from `peer_ip`.
///
/// - Physical Thunderbolt (`10.240.<1..254>.<1..254>`) and local loopback authenticate with
///   `cluster_secret` in constant time.
/// - Wired Ethernet / Wi-Fi LAN peers MUST exist in `paired_lan_peers` AND match their dedicated
///   `peer_token` in constant time; any un-paired LAN peer is strictly rejected as `UnpairedLan`
///   even if it supplies `cluster_secret`.
#[must_use]
pub fn authorize_rpc_peer(
    peer_ip: IpAddr,
    provided_secret: &str,
    cluster_secret: &str,
    paired_lan_peers: &[PairedLanPeer],
) -> RpcAuthDecision {
    let peer_ip = canonical_ip(peer_ip);
    let is_tb_fabric = is_tb_fabric_ip(peer_ip);
    if is_tb_fabric || peer_ip.is_loopback() {
        return if cluster_secret.len() >= MIN_SECRET_LEN && constant_time_eq(provided_secret, cluster_secret) {
            RpcAuthDecision::TrustedFabric
        } else {
            RpcAuthDecision::Unauthorized
        };
    }
    authorize_lan_ip(&peer_ip.to_string(), provided_secret, paired_lan_peers)
}

fn authorize_lan_ip(ip_str: &str, provided_secret: &str, paired_lan_peers: &[PairedLanPeer]) -> RpcAuthDecision {
    let Some(peer) = paired_lan_peers.iter().find(|p| p.address == ip_str) else {
        return RpcAuthDecision::UnpairedLan;
    };
    if peer.peer_token.len() >= MIN_SECRET_LEN && constant_time_eq(provided_secret, &peer.peer_token) {
        RpcAuthDecision::PairedLan
    } else {
        RpcAuthDecision::Unauthorized
    }
}

/// Persistent `0600` cluster configuration stored in `$XDG_CONFIG_HOME/neodesk/cluster.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterConfig {
    /// Active role on this machine.
    #[serde(default)]
    pub role: ClusterRole,
    /// Human-friendly cluster name.
    #[serde(default = "default_cluster_name")]
    pub cluster_name: String,
    /// Shared authentication token for the physical Thunderbolt fabric (constant-time verified).
    #[serde(default = "generate_cluster_secret")]
    pub shared_secret: String,
    /// Cluster control & distributed encode TCP port.
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    /// `llama.cpp` distributed tensor RPC port.
    #[serde(default = "default_llm_rpc_port")]
    pub llm_rpc_port: u16,
    /// Explicit Thunderbolt fabric peer endpoints (`"10.240.x.y:44710"`).
    #[serde(default)]
    pub peers: Vec<String>,
    /// Onboarded Thunderbolt peers with per-peer 256-bit tokens (revoking one never disrupts others).
    #[serde(default)]
    pub trusted_tb_peers: Vec<TrustedTbPeer>,
    /// Explicitly paired Ethernet / Wi-Fi LAN peers (never auto-connected; 1-click revocable).
    #[serde(default)]
    pub paired_lan_peers: Vec<PairedLanPeer>,
    /// Explicitly revoked peer identifiers (`ip` and `node_id` ONLY — NEVER hostnames, so
    /// revoking one node never locks out innocent nodes sharing a default hostname like `"neodesk"`).
    #[serde(default)]
    pub revoked_peers: Vec<String>,
    /// Correlation records linking a revoked peer's `(ip, node_id)` for clean 1-click un-revocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_peer_records: Vec<RevokedPeerRecord>,
    /// Desired local kernel remote RAM export size in GiB (`0` = disabled; `1..=64`, <= 50% available RAM).
    #[serde(default)]
    pub ram_pool_export_gib: u32,
    /// Optional active `sccache-dist` build pool role (`"coordinator"` or `"worker"`).
    #[serde(default)]
    pub build_pool_role: Option<String>,
    /// Enable `llama.cpp` `rpc-server` when acting as a worker.
    #[serde(default = "default_true")]
    pub enable_llm_rpc: bool,
    /// Enable distributed `ffmpeg` video/audio chunk encoding when acting as a worker.
    #[serde(default = "default_true")]
    pub enable_media_encode: bool,
    /// Advertise GPU for Thunderbolt gaming / 3D render offload.
    #[serde(default = "default_true")]
    pub enable_gpu_offload: bool,
}

fn default_cluster_name() -> String {
    "NeoDesk Cluster".to_owned()
}
const fn default_control_port() -> u16 {
    DEFAULT_CONTROL_PORT
}
const fn default_llm_rpc_port() -> u16 {
    DEFAULT_LLM_RPC_PORT
}
const fn default_true() -> bool {
    true
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            role: ClusterRole::Off,
            cluster_name: default_cluster_name(),
            shared_secret: generate_cluster_secret(),
            control_port: DEFAULT_CONTROL_PORT,
            llm_rpc_port: DEFAULT_LLM_RPC_PORT,
            peers: Vec::new(),
            trusted_tb_peers: Vec::new(),
            paired_lan_peers: Vec::new(),
            revoked_peers: Vec::new(),
            revoked_peer_records: Vec::new(),
            ram_pool_export_gib: 0,
            build_pool_role: None,
            enable_llm_rpc: true,
            enable_media_encode: true,
            enable_gpu_offload: true,
        }
    }
}

impl ClusterConfig {
    /// Canonical path to `cluster.toml`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join(APP_NAME).join(CLUSTER_CONFIG_FILE)
    }

    /// Construct default configuration failing closed if the OS CSPRNG is unavailable.
    ///
    /// # Errors
    /// Returns an error if `/dev/urandom` cannot supply cryptographic entropy.
    pub fn try_default() -> Result<Self, String> {
        let shared_secret = try_generate_cluster_secret()?;
        Ok(Self { shared_secret, ..Self::default() })
    }

    /// Load `cluster.toml` under a shared advisory `flock`, returning defaults ONLY when the file
    /// does not exist yet. Never silently resets or wipes a corrupt `cluster.toml`.
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read, cannot be parsed as valid TOML, or
    /// contains an invalid/empty `shared_secret`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let _lock = acquire_config_lock(path, false)?;
        Self::load_unlocked(path)
    }

    fn load_unlocked(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(raw) => {
                let cfg: Self = toml::from_str(&raw)
                    .map_err(|err| format!("parse {} (refusing to overwrite corrupt config): {err}", path.display()))?;
                if cfg.shared_secret.len() < MIN_SECRET_LEN {
                    return Err(format!(
                        "{}: shared_secret must be at least {MIN_SECRET_LEN} characters",
                        path.display()
                    ));
                }
                Ok(cfg)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::try_default(),
            Err(err) => Err(format!("read {}: {err}", path.display())),
        }
    }

    /// Load `cluster.toml`, returning fresh defaults only if absent (prefer [`Self::load`] to
    /// surface corrupt config errors explicitly).
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        Self::load(path).unwrap_or_default()
    }

    /// Atomically persist `cluster.toml` under an exclusive advisory `flock` lockfile
    /// (`cluster.toml.lock`) with strict `0600` creation permissions (`O_CREAT | O_EXCL | O_NOFOLLOW`).
    ///
    /// # Errors
    /// Returns an error if `shared_secret` is invalid, serialization fails, or file I/O fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let _lock = acquire_config_lock(path, true)?;
        self.save_unlocked(path)
    }

    fn save_unlocked(&self, path: &Path) -> Result<(), String> {
        if self.shared_secret.len() < MIN_SECRET_LEN {
            return Err(format!("refusing to save cluster config with shared_secret shorter than {MIN_SECRET_LEN}"));
        }
        let body = toml::to_string_pretty(self).map_err(|err| format!("serialize cluster config: {err}"))?;
        let full = format!("# NeoDesk Thunderbolt Unified Compute Cluster configuration (0600).\n{body}");
        write_file_0600_atomic(path, full.as_bytes())
    }

    /// Atomically read, mutate, and persist `cluster.toml` while holding an exclusive advisory
    /// `flock` (`cluster.toml.lock`). Refuses to overwrite a corrupt `cluster.toml`.
    ///
    /// # Errors
    /// Returns an error if loading, mutating, or saving fails.
    pub fn update<F>(path: &Path, mutate: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self) -> Result<(), String>,
    {
        let _lock = acquire_config_lock(path, true)?;
        let mut cfg = Self::load_unlocked(path)?;
        let before = cfg.clone();
        mutate(&mut cfg)?;
        if !path.is_file() || cfg != before {
            cfg.save_unlocked(path)?;
        }
        Ok(cfg)
    }

    /// Return `true` if `address_or_endpoint` matches an explicitly paired Ethernet/LAN peer.
    #[must_use]
    pub fn is_lan_peer_paired(&self, address_or_endpoint: &str) -> bool {
        self.paired_peer_for(address_or_endpoint).is_some()
    }

    /// Return `true` if `identifier` (IP, `ip:port`, or `node_id`) matches an explicitly revoked peer.
    #[must_use]
    pub fn is_peer_revoked(&self, identifier: &str) -> bool {
        let trimmed = identifier.trim();
        if trimmed.is_empty() {
            return false;
        }
        let host = strip_endpoint_port(trimmed);
        self.revoked_peers.iter().any(|r| r == trimmed || r == host)
    }

    /// Look up an onboarded Thunderbolt peer by IP, `ip:port`, `node_id`, or hostname.
    #[must_use]
    pub fn trusted_tb_peer_for(&self, identifier: &str) -> Option<&TrustedTbPeer> {
        let trimmed = identifier.trim();
        let host = strip_endpoint_port(trimmed);
        self.trusted_tb_peers
            .iter()
            .find(|p| p.ip == host || p.node_id == trimmed || p.hostname == trimmed || p.endpoint() == trimmed)
    }

    /// Insert or update an onboarded Thunderbolt peer with its dedicated per-peer token.
    pub fn add_trusted_tb_peer(&mut self, peer: TrustedTbPeer) {
        let ep = peer.endpoint();
        if let Some(existing) = self.trusted_tb_peers.iter_mut().find(|p| p.node_id == peer.node_id || p.ip == peer.ip)
        {
            *existing = peer;
        } else {
            self.trusted_tb_peers.push(peer);
        }
        if !self.peers.contains(&ep) {
            self.peers.push(ep);
        }
    }

    /// Look up an explicitly paired LAN peer by IP address, `ip:port`, or hostname.
    #[must_use]
    pub fn paired_peer_for(&self, address_or_endpoint: &str) -> Option<&PairedLanPeer> {
        let host = strip_endpoint_port(address_or_endpoint);
        self.paired_lan_peers.iter().find(|p| p.address == host || p.hostname == address_or_endpoint)
    }

    /// Insert or update an explicitly paired LAN peer record cleanly without duplicates, clearing
    /// any previous revocation entry for that IP because the user explicitly re-paired it.
    pub fn add_paired_lan_peer(&mut self, peer: PairedLanPeer) {
        let _ = self.unrevoke_peer(&peer.address);
        if let Some(existing) = self.paired_lan_peers.iter_mut().find(|p| p.address == peer.address) {
            *existing = peer;
        } else {
            self.paired_lan_peers.push(peer);
        }
    }

    /// Explicitly revoke a peer by IP address, `ip:port` endpoint, `node_id`, or unambiguous hostname.
    ///
    /// - Refuses an ambiguous hostname shared by multiple peers (requiring an IP or `node_id`).
    /// - Resolves and records ONLY `ip` and `node_id` into `revoked_peers` (NEVER the hostname string),
    ///   so revoking one node never locks out innocent nodes sharing a default hostname like `"neodesk"`.
    /// - Removes ONLY the targeted peer from `trusted_tb_peers`, `paired_lan_peers`, and `peers`,
    ///   preserving every other Thunderbolt worker's dedicated per-peer token.
    /// - Rotates `shared_secret` via CSPRNG if a legacy shared-secret Thunderbolt peer was revoked.
    ///
    /// # Errors
    /// Returns an error if `target` is an ambiguous hostname matching multiple peers, or if rotating
    /// `shared_secret` fails due to OS CSPRNG error.
    #[allow(clippy::too_many_lines)] // resolves unambiguous ip/node_id targets cleanly across TB & LAN tables
    pub fn revoke_peer_detailed(&mut self, target: &str) -> Result<RevokeOutcome, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Ok(RevokeOutcome {
                removed: false,
                rotated_secret: false,
                revoked_thunderbolt: false,
                revoked_lan: false,
                revoked_ips: Vec::new(),
                revoked_ids: Vec::new(),
            });
        }
        let host = strip_endpoint_port(trimmed);
        let is_ip_target = host.parse::<IpAddr>().is_ok();
        let matches_exact_node_id = self.trusted_tb_peers.iter().any(|p| p.node_id == trimmed);
        let matches_exact_endpoint = self.trusted_tb_peers.iter().any(|p| p.endpoint() == trimmed)
            || self.paired_lan_peers.iter().any(|p| p.endpoint() == trimmed)
            || self.peers.iter().any(|ep| ep == trimmed);

        if !is_ip_target && !matches_exact_node_id && !matches_exact_endpoint {
            let mut host_match_ips: Vec<String> = Vec::new();
            for p in &self.trusted_tb_peers {
                if p.hostname == trimmed && !host_match_ips.contains(&p.ip) {
                    host_match_ips.push(p.ip.clone());
                }
            }
            for p in &self.paired_lan_peers {
                if p.hostname == trimmed && !host_match_ips.contains(&p.address) {
                    host_match_ips.push(p.address.clone());
                }
            }
            if host_match_ips.len() > 1 {
                return Err(format!(
                    "ambiguous hostname {trimmed:?} matches {} peers ({}) — specify an IP address or node_id instead",
                    host_match_ips.len(),
                    host_match_ips.join(", ")
                ));
            }
        }

        let mut matched_ips: Vec<String> = Vec::new();
        let mut recorded_ids: Vec<String> = Vec::new();
        let mut per_peer_tb_ips: Vec<String> = Vec::new();
        let mut new_records: Vec<RevokedPeerRecord> = Vec::new();
        let mut touched_tb = is_valid_cluster_ip(host);
        let mut touched_legacy_tb = false;
        let mut touched_lan = false;

        let push_unique = |list: &mut Vec<String>, val: &str| {
            let v = val.trim();
            if !v.is_empty() && !list.iter().any(|existing| existing == v) {
                list.push(v.to_owned());
            }
        };

        let before_tb = self.trusted_tb_peers.len();
        self.trusted_tb_peers.retain(|p| {
            let matched = p.ip == host || p.node_id == trimmed || p.hostname == trimmed || p.endpoint() == trimmed;
            if matched {
                touched_tb = true;
                push_unique(&mut per_peer_tb_ips, &p.ip);
                push_unique(&mut matched_ips, &p.ip);
                push_unique(&mut recorded_ids, &p.ip);
                if is_valid_node_id(&p.node_id) {
                    push_unique(&mut recorded_ids, &p.node_id);
                }
                new_records.push(RevokedPeerRecord {
                    ip: (!p.ip.trim().is_empty()).then(|| p.ip.clone()),
                    node_id: is_valid_node_id(&p.node_id).then(|| p.node_id.clone()),
                });
            }
            !matched
        });

        let before_lan = self.paired_lan_peers.len();
        self.paired_lan_peers.retain(|p| {
            let matched = p.address == host
                || p.hostname == trimmed
                || p.endpoint() == trimmed
                || matched_ips.iter().any(|ip| ip == &p.address);
            if matched {
                touched_lan = true;
                push_unique(&mut matched_ips, &p.address);
                push_unique(&mut recorded_ids, &p.address);
                new_records.push(RevokedPeerRecord {
                    ip: (!p.address.trim().is_empty()).then(|| p.address.clone()),
                    node_id: None,
                });
                if is_valid_cluster_ip(&p.address) {
                    touched_tb = true;
                }
            }
            !matched
        });

        let before_peers = self.peers.len();
        self.peers.retain(|ep| {
            let ep_host = strip_endpoint_port(ep);
            let matched = ep == trimmed || ep_host == host || matched_ips.iter().any(|ip| ip == ep_host);
            if matched {
                if ep_host.parse::<IpAddr>().is_ok() {
                    push_unique(&mut matched_ips, ep_host);
                    push_unique(&mut recorded_ids, ep_host);
                }
                if is_valid_cluster_ip(ep_host) {
                    touched_tb = true;
                    if !per_peer_tb_ips.iter().any(|ip| ip == ep_host) {
                        touched_legacy_tb = true;
                    }
                }
            }
            !matched
        });

        if recorded_ids.is_empty() {
            if host.parse::<IpAddr>().is_ok() && is_valid_cluster_ip(host) {
                touched_tb = true;
                touched_legacy_tb = true;
                push_unique(&mut matched_ips, host);
                push_unique(&mut recorded_ids, host);
                new_records.push(RevokedPeerRecord { ip: Some(host.to_owned()), node_id: None });
            } else if is_valid_node_id(trimmed) {
                touched_tb = true;
                touched_legacy_tb = true;
                push_unique(&mut recorded_ids, trimmed);
                new_records.push(RevokedPeerRecord { ip: None, node_id: Some(trimmed.to_owned()) });
            }
        }

        let mut newly_revoked = false;
        for id in &recorded_ids {
            if !self.revoked_peers.contains(id) {
                self.revoked_peers.push(id.clone());
                newly_revoked = true;
            }
        }
        for rec in new_records {
            if (rec.ip.is_some() || rec.node_id.is_some()) && !self.revoked_peer_records.contains(&rec) {
                self.revoked_peer_records.push(rec);
            }
        }

        let removed = self.trusted_tb_peers.len() < before_tb
            || self.paired_lan_peers.len() < before_lan
            || self.peers.len() < before_peers
            || newly_revoked;
        let rotated_secret = if removed && touched_legacy_tb {
            self.shared_secret = try_generate_cluster_secret()?;
            true
        } else {
            false
        };
        Ok(RevokeOutcome {
            removed,
            rotated_secret,
            revoked_thunderbolt: removed && touched_tb,
            revoked_lan: removed && touched_lan,
            revoked_ips: matched_ips,
            revoked_ids: recorded_ids,
        })
    }

    /// Explicitly revoke a peer by IP address, `ip:port` endpoint, `node_id`, or unambiguous hostname.
    pub fn revoke_peer(&mut self, target: &str) -> bool {
        self.revoke_peer_detailed(target).is_ok_and(|o| o.removed)
    }

    /// Remove `target` (IP address, `ip:port`, or `node_id`) and any linked `(ip, node_id)`
    /// revocation record from `revoked_peers` so a previously revoked peer can rejoin cleanly
    /// without hand-editing `cluster.toml`.
    pub fn unrevoke_peer(&mut self, target: &str) -> bool {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return false;
        }
        let host = strip_endpoint_port(trimmed);
        let mut ids_to_clear: Vec<String> = vec![trimmed.to_owned()];
        if host != trimmed {
            ids_to_clear.push(host.to_owned());
        }
        self.revoked_peer_records.retain(|rec| {
            let matched = rec.ip.as_deref().is_some_and(|ip| ip == trimmed || ip == host)
                || rec.node_id.as_deref().is_some_and(|nid| nid == trimmed);
            if matched {
                if let Some(ref ip) = rec.ip {
                    ids_to_clear.push(ip.clone());
                }
                if let Some(ref nid) = rec.node_id {
                    ids_to_clear.push(nid.clone());
                }
            }
            !matched
        });
        let before = self.revoked_peers.len();
        self.revoked_peers.retain(|r| !ids_to_clear.iter().any(|c| c == r));
        self.revoked_peers.len() < before
    }

    /// Return the appropriate authentication token for calling `endpoint`:
    /// - Dedicated per-peer `peer_token` for onboarded `trusted_tb_peers` (Thunderbolt).
    /// - Dedicated per-peer `peer_token` for explicitly paired LAN peers.
    /// - `shared_secret` ONLY for non-revoked legacy Thunderbolt `10.240.<1..254>.<1..254>` or loopback.
    /// - `None` for ANY un-paired non-`10.240.x.y` host or revoked peer so secrets are NEVER leaked!
    #[must_use]
    pub fn secret_for_endpoint(&self, endpoint: &str) -> Option<&str> {
        let host = strip_endpoint_port(endpoint);
        if self.is_peer_revoked(endpoint) || self.is_peer_revoked(host) {
            return None;
        }
        if let Some(tb) = self.trusted_tb_peer_for(endpoint) {
            if is_identity_revoked(&self.revoked_peers, &tb.ip, &tb.node_id) {
                return None;
            }
            return (tb.peer_token.len() >= MIN_SECRET_LEN).then_some(tb.peer_token.as_str());
        }
        if let Some(paired) = self.paired_peer_for(endpoint) {
            if is_identity_revoked(&self.revoked_peers, &paired.address, "") {
                return None;
            }
            return (paired.peer_token.len() >= MIN_SECRET_LEN).then_some(paired.peer_token.as_str());
        }
        if (is_valid_cluster_ip(host) || is_loopback_host(host)) && self.shared_secret.len() >= MIN_SECRET_LEN {
            return Some(&self.shared_secret);
        }
        None
    }

    /// Enumerate all trusted endpoints (`(endpoint, secret, transport)`) that may be polled into
    /// the unified pool — strictly non-revoked Thunderbolt peers (`trusted_tb_peers` per-peer tokens
    /// first, then legacy `peers`), loopback, and explicitly paired LAN peers.
    #[must_use]
    pub fn trusted_pool_endpoints(&self) -> Vec<(String, String, ClusterTransport)> {
        let mut out = Vec::new();
        let mut seen_endpoints: Vec<String> = Vec::new();
        let mut seen_hosts: Vec<String> = Vec::new();

        for tb in &self.trusted_tb_peers {
            if is_identity_revoked(&self.revoked_peers, &tb.ip, &tb.node_id) || tb.peer_token.len() < MIN_SECRET_LEN {
                continue;
            }
            let ep = tb.endpoint();
            if !seen_endpoints.contains(&ep) && !seen_hosts.contains(&tb.ip) {
                seen_endpoints.push(ep.clone());
                seen_hosts.push(tb.ip.clone());
                out.push((ep, tb.peer_token.clone(), ClusterTransport::Thunderbolt));
            }
        }
        for ep in &self.peers {
            let host = strip_endpoint_port(ep);
            if self.is_peer_revoked(host) || seen_hosts.iter().any(|ip| ip == host) {
                continue;
            }
            if (is_valid_cluster_ip(host) || is_loopback_host(host)) && self.shared_secret.len() >= MIN_SECRET_LEN {
                let transport = ClusterTransport::from_address(ep);
                if !seen_endpoints.contains(ep) {
                    seen_endpoints.push(ep.clone());
                    seen_hosts.push(host.to_owned());
                    out.push((ep.clone(), self.shared_secret.clone(), transport));
                }
            } else if let Some(paired) = self.paired_peer_for(ep) {
                let endpoint = paired.endpoint();
                if !seen_endpoints.contains(&endpoint) {
                    seen_endpoints.push(endpoint.clone());
                    seen_hosts.push(paired.address.clone());
                    out.push((endpoint, paired.peer_token.clone(), ClusterTransport::Ethernet));
                }
            }
        }
        for paired in &self.paired_lan_peers {
            if is_identity_revoked(&self.revoked_peers, &paired.address, "") {
                continue;
            }
            let endpoint = paired.endpoint();
            if !seen_endpoints.contains(&endpoint) {
                seen_endpoints.push(endpoint.clone());
                seen_hosts.push(paired.address.clone());
                out.push((endpoint, paired.peer_token.clone(), ClusterTransport::Ethernet));
            }
        }
        out
    }
}

fn fill_random_bytes_from(source: &Path, buf: &mut [u8]) -> Result<(), String> {
    let mut f = fs::File::open(source).map_err(|err| format!("OS CSPRNG ({}) unavailable: {err}", source.display()))?;
    f.read_exact(buf).map_err(|err| format!("OS CSPRNG ({}) read failed: {err}", source.display()))
}

fn fill_random_bytes(buf: &mut [u8]) -> Result<(), String> {
    fill_random_bytes_from(Path::new("/dev/urandom"), buf)
}

/// Generate a 24-character cryptographically random cluster secret from `/dev/urandom` using an
/// exact 64-character URL-safe/alphanumeric alphabet (zero modulo bias, failing closed on CSPRNG error).
///
/// # Errors
/// Returns an error if `/dev/urandom` cannot be read.
pub fn try_generate_cluster_secret() -> Result<String, String> {
    try_generate_cluster_secret_from(Path::new("/dev/urandom"))
}

fn try_generate_cluster_secret_from(source: &Path) -> Result<String, String> {
    // 64 is an exact power of 2 (256 = 64 * 4) -> `(b & 63)` has strictly zero modulo bias.
    let mut out = String::with_capacity(24);
    let mut chunk = [0_u8; 24];
    fill_random_bytes_from(source, &mut chunk)?;
    for b in chunk {
        out.push(char::from(SECRET_ALPHABET[usize::from(b & 63)]));
    }
    Ok(out)
}

/// Generate a 24-character cluster secret for serde defaults; returns empty string (rejected by
/// fail-closed auth & save checks — never `"AAAA..."`) if the OS CSPRNG fails.
#[must_use]
pub fn generate_cluster_secret() -> String {
    try_generate_cluster_secret().unwrap_or_default()
}

/// Generate a lowercase hex CSPRNG nonce of `byte_len` random bytes (failing closed on CSPRNG error).
///
/// # Errors
/// Returns an error if `/dev/urandom` cannot be read.
pub fn try_generate_hex_nonce(byte_len: usize) -> Result<String, String> {
    try_generate_hex_nonce_from(Path::new("/dev/urandom"), byte_len)
}

fn read_random_vec_from(source: &Path, byte_len: usize) -> Result<Vec<u8>, String> {
    let f = fs::File::open(source).map_err(|err| format!("OS CSPRNG ({}) unavailable: {err}", source.display()))?;
    let mut bytes = Vec::with_capacity(byte_len);
    f.take(u64::try_from(byte_len).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("OS CSPRNG ({}) read failed: {err}", source.display()))?;
    if bytes.len() != byte_len {
        return Err(format!("OS CSPRNG ({}) read failed: short read ({}/{byte_len})", source.display(), bytes.len()));
    }
    Ok(bytes)
}

fn try_generate_hex_nonce_from(source: &Path, byte_len: usize) -> Result<String, String> {
    let bytes = read_random_vec_from(source, byte_len)?;
    let mut out = String::with_capacity(byte_len * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn acquire_config_lock(path: &Path, exclusive: bool) -> Result<fs::File, String> {
    let lock_path = lock_path_for(path);
    if let Some(parent) = lock_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_FLAG)
        .open(&lock_path)
        .map_err(|err| format!("open lockfile {}: {err}", lock_path.display()))?;
    if exclusive {
        file.lock().map_err(|err| format!("flock exclusive {}: {err}", lock_path.display()))?;
    } else {
        file.lock_shared().map_err(|err| format!("flock shared {}: {err}", lock_path.display()))?;
    }
    Ok(file)
}

/// Atomically write `bytes` to `path` via a unique `0600` temp file opened with
/// `O_CREAT | O_EXCL | O_NOFOLLOW` + `sync_all` + `rename` (zero world-readable window, symlink-safe).
pub(crate) fn write_file_0600_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("cluster");
    let suffix = try_generate_hex_nonce(8)?;
    let tmp = parent.join(format!(".{fname}.{}.{suffix}.tmp", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_FLAG)
        .open(&tmp)
        .map_err(|err| format!("create temp {}: {err}", tmp.display()))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp {}: {err}", tmp.display()));
    }
    drop(file);
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("replace {}: {err}", path.display())
    })
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

fn canonical_ip_str(ip: IpAddr) -> String {
    canonical_ip(ip).to_string()
}

fn is_tb_fabric_ip(ip: IpAddr) -> bool {
    matches!(canonical_ip(ip), IpAddr::V4(v4) if is_valid_cluster_ip(&v4.to_string()))
}

fn is_loopback_host(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok_and(|ip| canonical_ip(ip).is_loopback())
}

fn is_identity_revoked(revoked_peers: &[String], ip: &str, node_id: &str) -> bool {
    let ip_t = strip_endpoint_port(ip.trim());
    let nid_t = node_id.trim();
    revoked_peers.iter().any(|entry| {
        let e = entry.trim();
        !e.is_empty() && ((!ip_t.is_empty() && e == ip_t) || (!nid_t.is_empty() && e == nid_t))
    })
}

/// Validate a stable cluster `node_id` (16–64 ASCII alphanumeric / `-` / `_` characters).
#[must_use]
pub fn is_valid_node_id(node_id: &str) -> bool {
    let trimmed = node_id.trim();
    (16..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Deterministically derive a stable 32-char lowercase hex `node_id` (128-bit SHA-256 prefix) from `seed`.
#[must_use]
pub fn node_id_from_seed(seed: &str) -> String {
    let digest = sha256(format!("neodesk-node-id-v1|{}", seed.trim()).as_bytes());
    hex_encode(&digest[..16])
}

/// Return this machine's stable hardware-derived `node_id` (SHA-256 hex prefix of `/etc/nvme/hostnqn`
/// when present, falling back to `/etc/machine-id` or hostname).
#[must_use]
pub fn local_node_id() -> String {
    if let Some(nqn) = local_nvme_hostnqn() {
        return node_id_from_seed(&nqn);
    }
    if let Ok(mid) = fs::read_to_string("/etc/machine-id") {
        let trimmed = mid.trim();
        if !trimmed.is_empty() {
            return node_id_from_seed(trimmed);
        }
    }
    node_id_from_seed(&local_hostname())
}

/// Constant-time token equality check so authentication timing never leaks secret prefixes.
#[must_use]
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unix_now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn strip_endpoint_port(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((host, _)) = rest.split_once(']')
    {
        return host;
    }
    match trimmed.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => trimmed,
    }
}

/// Deterministically derive a collision-resistant `10.240.x.y/16` Thunderbolt fabric address from `machine_id`.
#[must_use]
pub fn fabric_cidr_for_machine_id(machine_id: &str) -> String {
    // FNV-1a 32-bit hash folded to two non-reserved octets in [1..=254].
    let mut hash: u32 = 0x811c_9dc5;
    for b in machine_id.trim().as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let hi = ((hash >> 8) & 0xff) as u8;
    let lo = (hash & 0xff) as u8;
    let oct3 = if hi == 0 || hi == 255 { 1 } else { hi };
    let oct4 = if lo == 0 || lo == 255 { 2 } else { lo };
    format!("{CLUSTER_SUBNET_PREFIX}.{oct3}.{oct4}/16")
}

/// Validate that `ip` is strictly a canonical IPv4 address inside `10.240.<1..254>.<1..254>`
/// (rejects LAN, Wi-Fi, loopback, wildcard `0.0.0.0`, network/broadcast, and public IPs).
#[must_use]
pub fn is_valid_cluster_ip(ip: &str) -> bool {
    let Ok(addr) = ip.parse::<Ipv4Addr>() else {
        return false;
    };
    let [o1, o2, o3, o4] = addr.octets();
    o1 == 10 && o2 == 240 && (1..=254).contains(&o3) && (1..=254).contains(&o4)
}

/// Validate that `cidr` is strictly inside the reserved `10.240.x.y/16` cluster subnet.
#[must_use]
pub fn is_valid_cluster_cidr(cidr: &str) -> bool {
    let Some((ip, prefix)) = cidr.split_once('/') else {
        return false;
    };
    prefix == "16" && is_valid_cluster_ip(ip)
}

/// Read this machine's deterministic Thunderbolt cluster IPv4/CIDR from `/etc/machine-id`.
#[must_use]
pub fn local_fabric_cidr() -> String {
    let mid = fs::read_to_string("/etc/machine-id").unwrap_or_else(|_| "neodesk-default-node".to_owned());
    fabric_cidr_for_machine_id(&mid)
}

/// Return the active IPv4 address bound to `nd-cluster0` when the Thunderbolt fabric bridge is up, or `None`.
#[must_use]
pub fn cluster_fabric_ipv4() -> Option<String> {
    if !Path::new("/sys/class/net").join(CLUSTER_BRIDGE).exists() {
        return None;
    }
    let out = Command::new("/usr/bin/ip")
        .args(["-4", "-o", "addr", "show", "dev", CLUSTER_BRIDGE])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        while let Some(tok) = parts.next() {
            if tok == "inet"
                && let Some(cidr) = parts.next()
                && let Some(ip) = cidr.split('/').next()
                && !ip.is_empty()
            {
                return Some(ip.to_owned());
            }
        }
    }
    None
}

/// Non-secret live status of the local `sccache-dist` distributed compilation pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBuildPoolStatus {
    /// Active role (`"coordinator"` or `"worker"`).
    pub role: String,
    /// Active `sccache-dist` scheduler endpoint (`"10.240.x.y:10600"`).
    pub scheduler: String,
    /// Local `sccache-dist` build server endpoint (`"10.240.x.y:10501"`).
    pub local_server: String,
    /// Number of compilation slots contributed by this node.
    pub build_slots: u32,
}

/// Credentials returned over authenticated cluster RPC so a Thunderbolt worker can join the build pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildPoolCredentials {
    /// Coordinator `sccache-dist` scheduler URL (`"http://10.240.x.y:10600"`).
    pub scheduler_url: String,
    /// Shared client token for `~/.config/sccache/config`.
    pub client_token: String,
    /// Signed HS256 JWT server token scoped to the joining worker's `10.240.x.y:10501` address.
    pub server_jwt_token: String,
}

/// Return the currently exported kernel remote RAM size in GiB on this host (`0` when not exporting).
#[must_use]
pub fn local_ram_export_gib() -> u32 {
    fs::read_to_string(Path::new(CLUSTER_RUNTIME_DIR).join("ram-export-gib"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Maximum GiB of RAM this host may safely export (`<= 50%` of currently available RAM, capped at 64 GiB).
#[must_use]
pub fn max_ram_export_gib_for_host() -> u32 {
    let (_, avail_mib) = read_mem_mib();
    let half_gib = u32::try_from(avail_mib / 2048).unwrap_or(MAX_RAM_EXPORT_GIB);
    half_gib.min(MAX_RAM_EXPORT_GIB)
}

/// List currently attached kernel `nvme-tcp` remote RAM tiers as `(peer_ip, device_path)`.
#[must_use]
pub fn local_attached_ram_pools() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(CLUSTER_RUNTIME_DIR) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(fname) = name.to_str() else { continue };
        if let Some(ip) = fname.strip_prefix("ram-attach-").and_then(|s| s.strip_suffix(".dev"))
            && is_valid_cluster_ip(ip)
            && let Ok(dev) = fs::read_to_string(entry.path())
        {
            let dev_clean = dev.trim().to_owned();
            if dev_clean.starts_with("/dev/nvme") {
                out.push((ip.to_owned(), dev_clean));
            }
        }
    }
    out.sort();
    out
}

/// Read the active local `sccache-dist` build pool status written by `neodesk-helper`, if running.
#[must_use]
pub fn local_build_pool_status() -> Option<LocalBuildPoolStatus> {
    let raw = fs::read_to_string(Path::new(CLUSTER_RUNTIME_DIR).join("build-pool.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Return `true` when this machine is running on AC/mains power (or is a desktop without a battery).
#[must_use]
pub fn is_on_ac_power() -> bool {
    is_on_ac_power_in(Path::new("/sys/class/power_supply"))
}

fn is_on_ac_power_in(power_supply_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(power_supply_dir) else {
        return true;
    };
    let mut saw_mains = false;
    let mut saw_battery = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = fs::read_to_string(path.join("type")).unwrap_or_default();
        match kind.trim() {
            "Mains" => {
                saw_mains = true;
                if fs::read_to_string(path.join("online")).is_ok_and(|s| s.trim() == "1") {
                    return true;
                }
            }
            "Battery" => {
                saw_battery = true;
            }
            _ => {}
        }
    }
    if saw_mains {
        return false;
    }
    !saw_battery
}

/// Canonical `systemd-inhibit` command used while the cluster worker daemon is active on AC power.
#[must_use]
pub const fn ac_sleep_inhibit_argv() -> [&'static str; 6] {
    [
        "/usr/bin/systemd-inhibit",
        "--what=sleep:idle",
        "--who=NeoDesk Cluster",
        "--why=Active NeoDesk Cluster worker daemon on AC power",
        "--mode=block",
        "/usr/bin/cat",
    ]
}

struct AcSleepInhibitor {
    stdin: Option<ChildStdin>,
    child: Child,
}

impl AcSleepInhibitor {
    fn acquire() -> Option<Self> {
        let argv = ac_sleep_inhibit_argv();
        if !Path::new(argv[0]).is_file() || !Path::new(argv[5]).is_file() {
            return None;
        }
        let mut child = Command::new(argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take();
        Some(Self { stdin, child })
    }
}

impl Drop for AcSleepInhibitor {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One GPU detected on a cluster node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeGpu {
    /// Device marketing name (`NVIDIA L40S`, `Intel Iris Xe Graphics`, `AMD Radeon RX 7800 XT`).
    pub name: String,
    /// Vendor string (`NVIDIA`, `AMD`, `Intel`, `Other`).
    pub vendor: String,
    /// Dedicated or unified graphics memory in MiB.
    pub vram_mib: u64,
    /// True for discrete GPUs (preferred for GPU gaming offload & primary LLM layers).
    pub discrete: bool,
}

/// Live hardware & capability snapshot of one machine in the cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // explicit independent hardware & trust capability flags
pub struct ClusterNodeInfo {
    /// Hostname (`node-a`, `node-b`, ...).
    pub hostname: String,
    /// Reachable IPv4 address on the Thunderbolt fabric or LAN.
    pub address: String,
    /// Control port (`44710`).
    pub control_port: u16,
    /// Optional active `llama.cpp` `rpc-server` port (`50052`) when ready for distributed LLM pooling.
    pub llm_rpc_port: Option<u16>,
    /// Whether this node accepts distributed `ffmpeg` media encode chunks.
    pub media_encode_ready: bool,
    /// Whether this node advertises GPU gaming / 3D offload capability.
    pub gpu_offload_ready: bool,
    /// CPU brand string.
    pub cpu_model: String,
    /// Logical CPU core count.
    pub cpu_cores: u32,
    /// Total physical RAM in MiB.
    pub ram_total_mib: u64,
    /// Currently available RAM in MiB.
    pub ram_available_mib: u64,
    /// Detected GPUs on this node.
    pub gpus: Vec<NodeGpu>,
    /// Detected Thunderbolt interfaces on this node.
    pub thunderbolt_ifaces: Vec<String>,
    /// Whether the `nd-cluster0` Thunderbolt bridge is active locally.
    pub fabric_bridge_up: bool,
    /// Measured round-trip time from the coordinator in microseconds (`0` for the local node).
    pub rtt_us: u64,
    /// Active distributed compilation build slots (`sccache-dist`) contributed by this node.
    #[serde(default)]
    pub build_slots: u32,
    /// Kernel remote RAM pool capacity exported by this node in GiB (`nvmet-tcp`).
    #[serde(default)]
    pub ram_pool_export_gib: u32,
    /// Transport connecting this node (`Thunderbolt` or `Ethernet`).
    #[serde(default)]
    pub transport: ClusterTransport,
    /// `true` for the local node, physical Thunderbolt peers, and explicitly paired LAN peers.
    #[serde(default)]
    pub paired: bool,
    /// Optional active `sccache-dist` scheduler endpoint (`"10.240.x.y:10600"`) hosted on this node.
    #[serde(default)]
    pub build_scheduler: Option<String>,
    /// Optional NVMe-oF host NQN (`/etc/nvme/hostnqn`) for scoping `nvmet-tcp` RAM pool ACLs.
    #[serde(default)]
    pub nvme_hostnqn: Option<String>,
    /// Stable hardware-derived node identifier (`local_node_id()`) for unbypassable revocation.
    #[serde(default)]
    pub node_id: String,
    /// Active cluster role reported by this node (`Off`, `Coordinator`, or `Worker`).
    #[serde(default)]
    pub role: ClusterRole,
}

/// Resolve the single verified Thunderbolt target `nvme_hostnqn` allowed to mount a worker's
/// exported `nvmet-tcp` RAM tier.
///
/// - Prefers the single linked `Coordinator` peer (or build scheduler host) when present, so
///   3+ node Thunderbolt clusters resolve unambiguously.
/// - Otherwise succeeds ONLY if there is strictly ONE unique valid `nvme_hostnqn` among linked
///   Thunderbolt (`10.240.x.y`) peers.
/// - NEVER returns an unrestricted wildcard — fails closed with a clear operator message whenever
///   no verified peer Host NQN is available or multiple peers are ambiguous.
///
/// # Errors
/// Returns a user-facing diagnostic explaining why RAM export cannot be safely scoped.
pub fn resolve_ram_export_target_hostnqn(nodes: &[ClusterNodeInfo]) -> Result<String, String> {
    let tb_peers: Vec<&ClusterNodeInfo> = nodes.iter().skip(1).filter(|n| is_valid_cluster_ip(&n.address)).collect();

    let mut coord_nqns: Vec<&str> = tb_peers
        .iter()
        .filter(|n| n.role == ClusterRole::Coordinator || n.build_scheduler.is_some())
        .filter_map(|n| n.nvme_hostnqn.as_deref())
        .filter(|nqn| is_valid_nvme_hostnqn(nqn))
        .collect();
    coord_nqns.sort_unstable();
    coord_nqns.dedup();
    if coord_nqns.len() == 1 {
        return Ok(coord_nqns[0].to_owned());
    }
    if coord_nqns.len() > 1 {
        return Err(
            "Multiple Thunderbolt coordinators detected — specify `--for-hostnqn <NQN>` explicitly to scope RAM export."
                .to_owned(),
        );
    }

    let mut peer_nqns: Vec<&str> =
        tb_peers.iter().filter_map(|n| n.nvme_hostnqn.as_deref()).filter(|nqn| is_valid_nvme_hostnqn(nqn)).collect();
    peer_nqns.sort_unstable();
    peer_nqns.dedup();
    match peer_nqns.len() {
        1 => Ok(peer_nqns[0].to_owned()),
        0 => Err(
            "No linked Thunderbolt coordinator with a verified NVMe Host NQN (/etc/nvme/hostnqn) was found — link your Coordinator over Thunderbolt or pass `--for-hostnqn <NQN>`."
                .to_owned(),
        ),
        _ => Err(
            "Multiple Thunderbolt peers detected without a single Coordinator — set the target node's role to Coordinator or pass `--for-hostnqn <NQN>`."
                .to_owned(),
        ),
    }
}

/// Parse `server_jwt_token=<jwt>` and `client_token=<tok>` emitted on stdout by
/// `neodesk-helper cluster-build-worker-creds <worker_ip>`.
///
/// # Errors
/// Returns an error if either token is missing or fails validation.
pub fn parse_worker_build_creds_output(stdout: &str, scheduler_url: &str) -> Result<BuildPoolCredentials, String> {
    let mut server_jwt_token: Option<String> = None;
    let mut client_token: Option<String> = None;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(raw) = trimmed.strip_prefix("server_jwt_token=") {
            let tok = raw.trim();
            if valid_sccache_token(tok) {
                server_jwt_token = Some(tok.to_owned());
            }
        } else if let Some(raw) = trimmed.strip_prefix("client_token=") {
            let tok = raw.trim();
            if valid_sccache_token(tok) {
                client_token = Some(tok.to_owned());
            }
        }
    }
    let server_jwt_token =
        server_jwt_token.ok_or_else(|| "neodesk-helper did not return a valid server_jwt_token".to_owned())?;
    let client_token = client_token.ok_or_else(|| "neodesk-helper did not return a valid client_token".to_owned())?;
    Ok(BuildPoolCredentials { scheduler_url: scheduler_url.to_owned(), client_token, server_jwt_token })
}

fn is_running_as_root() -> bool {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return false;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Format: Uid:\treal\teffective\tsaved\tfs
            return rest.split_whitespace().nth(1) == Some("0");
        }
    }
    false
}

/// Invoke `/usr/lib/neodesk/neodesk-helper <args...>` directly when running as root, or via
/// `/usr/bin/pkexec` when unprivileged, returning captured stdout on success.
///
/// # Errors
/// Returns an error if the helper is not installed, cannot be spawned, or exits non-zero.
pub fn run_cluster_helper(args: &[&str]) -> Result<String, String> {
    if !Path::new(NEODESK_HELPER_BIN).is_file() {
        return Err(format!("{NEODESK_HELPER_BIN} is not installed"));
    }
    let out = if is_running_as_root() {
        Command::new(NEODESK_HELPER_BIN).args(args).stdin(Stdio::null()).output()
    } else {
        Command::new(PKEXEC_BIN).arg(NEODESK_HELPER_BIN).args(args).stdin(Stdio::null()).output()
    }
    .map_err(|err| format!("spawn {NEODESK_HELPER_BIN}: {err}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if stderr.is_empty() {
            format!("neodesk-helper {:?} exited with {}", args.first().copied().unwrap_or(""), out.status)
        } else {
            stderr
        })
    }
}

/// Best-effort asynchronous invocation of `neodesk-helper cluster-lan-port-open`.
pub fn open_lan_port_best_effort() {
    if !Path::new(NEODESK_HELPER_BIN).is_file() {
        return;
    }
    std::thread::spawn(|| {
        let _ = run_cluster_helper(&["cluster-lan-port-open"]);
    });
}

/// Best-effort asynchronous invocation of `neodesk-helper cluster-lan-port-close`.
pub fn close_lan_port_best_effort() {
    if !Path::new(NEODESK_HELPER_BIN).is_file() {
        return;
    }
    std::thread::spawn(|| {
        let _ = run_cluster_helper(&["cluster-lan-port-close"]);
    });
}

/// Validate that `nqn` is a safe NVMe-oF Host NQN string (no whitespace, path traversal, or control chars).
#[must_use]
pub fn is_valid_nvme_hostnqn(nqn: &str) -> bool {
    let trimmed = nqn.trim();
    trimmed.starts_with("nqn.")
        && trimmed.len() <= 223
        && trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'_'))
}

/// Read this machine's NVMe-oF Host NQN from `/etc/nvme/hostnqn`, if present and valid.
#[must_use]
pub fn local_nvme_hostnqn() -> Option<String> {
    let raw = fs::read_to_string("/etc/nvme/hostnqn").ok()?;
    let trimmed = raw.trim();
    is_valid_nvme_hostnqn(trimmed).then(|| trimmed.to_owned())
}

/// Determine the strictly safe bind address for the unauthenticated `llama.cpp` `ggml-rpc-server`.
///
/// `ggml-rpc-server` has no built-in transport authentication, so it MUST NEVER bind to `0.0.0.0`,
/// `::`, or any LAN/Wi-Fi/public interface. Only a verified `nd-cluster0` `10.240.<1..254>.<1..254>`
/// address or `127.0.0.1` (local test mode) is permitted. When the control daemon binds `0.0.0.0`
/// or a LAN address, this falls back strictly to `fabric_ipv4` if `nd-cluster0` is active, or
/// returns `None` (refusing to spawn `ggml-rpc-server`).
#[must_use]
pub fn safe_llm_rpc_bind_addr(requested_bind: &str, fabric_ipv4: Option<&str>) -> Option<String> {
    let trimmed = requested_bind.trim();
    if is_valid_cluster_ip(trimmed) {
        return Some(trimmed.to_owned());
    }
    if trimmed == "127.0.0.1" {
        return Some("127.0.0.1".to_owned());
    }
    fabric_ipv4.map(str::trim).filter(|ip| is_valid_cluster_ip(ip)).map(str::to_owned)
}

/// Extract `client_token=<tok>` emitted on stdout by `neodesk-helper cluster-build-up coordinator`.
#[must_use]
pub fn parse_helper_client_token(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        if let Some(raw) = line.trim().strip_prefix("client_token=") {
            let tok = raw.trim();
            if valid_sccache_token(tok) {
                return Some(tok.to_owned());
            }
        }
    }
    None
}

fn valid_sccache_token(tok: &str) -> bool {
    !tok.is_empty() && tok.len() <= 4096 && !tok.chars().any(|c| c.is_control() || matches!(c, '"' | '\\' | '\''))
}

fn user_sccache_config_paths(dirs: &XdgDirs) -> (PathBuf, PathBuf) {
    let dir = dirs.config_home.join("sccache");
    (dir.join("config"), dir.join("config.neodesk-bak"))
}

/// Write the unprivileged user's `0600` `~/.config/sccache/config` atomically (`O_CREAT | O_EXCL | O_NOFOLLOW`),
/// backing up any existing non-NeoDesk config to `~/.config/sccache/config.neodesk-bak` first.
///
/// # Errors
/// Returns an error if `scheduler_ip` or `client_token` is invalid, if the target path is a symlink,
/// or if file I/O fails.
pub fn install_user_sccache_config(dirs: &XdgDirs, scheduler_ip: &str, client_token: &str) -> Result<PathBuf, String> {
    if !is_valid_cluster_ip(scheduler_ip) {
        return Err(format!("refusing non-cluster scheduler IP {scheduler_ip:?} for sccache config"));
    }
    if !valid_sccache_token(client_token) {
        return Err("invalid sccache client_token".to_owned());
    }
    let (cfg_path, bak_path) = user_sccache_config_paths(dirs);
    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    if let Ok(meta) = fs::symlink_metadata(&cfg_path) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing to overwrite symlink {}", cfg_path.display()));
        }
        if meta.is_file() {
            let existing =
                fs::read_to_string(&cfg_path).map_err(|err| format!("read existing {}: {err}", cfg_path.display()))?;
            if !existing.starts_with(NEODESK_SCCACHE_HEADER) && !bak_path.exists() {
                write_file_0600_atomic(&bak_path, existing.as_bytes())?;
            }
        }
    }
    let body = format!(
        "{NEODESK_SCCACHE_HEADER}\n\
         [dist]\n\
         scheduler_url = \"http://{scheduler_ip}:{DEFAULT_SCCACHE_SCHEDULER_PORT}\"\n\
         toolchain_cache_size = 5368709120\n\
         \n\
         [dist.auth]\n\
         type = \"token\"\n\
         token = \"{client_token}\"\n"
    );
    write_file_0600_atomic(&cfg_path, body.as_bytes())?;
    Ok(cfg_path)
}

/// Restore the user's pre-existing `~/.config/sccache/config.neodesk-bak` on `cluster-build-down`,
/// or remove the NeoDesk-managed `~/.config/sccache/config` if no user backup existed.
///
/// Never deletes a user-authored `sccache` config file.
///
/// # Errors
/// Returns an error if restoring or removing the NeoDesk-managed config fails.
pub fn restore_user_sccache_config(dirs: &XdgDirs) -> Result<(), String> {
    let (cfg_path, bak_path) = user_sccache_config_paths(dirs);
    if let Ok(bak_meta) = fs::symlink_metadata(&bak_path) {
        if bak_meta.file_type().is_symlink() {
            return Err(format!("refusing to restore symlink backup {}", bak_path.display()));
        }
        fs::rename(&bak_path, &cfg_path)
            .map_err(|err| format!("restore {} -> {}: {err}", bak_path.display(), cfg_path.display()))?;
        return Ok(());
    }
    if let Ok(meta) = fs::symlink_metadata(&cfg_path)
        && !meta.file_type().is_symlink()
        && meta.is_file()
        && let Ok(existing) = fs::read_to_string(&cfg_path)
        && existing.starts_with(NEODESK_SCCACHE_HEADER)
    {
        fs::remove_file(&cfg_path).map_err(|err| format!("remove {}: {err}", cfg_path.display()))?;
    }
    Ok(())
}

impl ClusterNodeInfo {
    /// Probe the local machine's real CPU, RAM, GPU/VRAM, RAM pool, build pool, and Thunderbolt status.
    #[must_use]
    pub fn probe_local(control_port: u16, llm_rpc_port: Option<u16>) -> Self {
        let hostname = fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "neodesk".to_owned());
        let (cpu_model, cpu_cores) = read_cpu_info();
        let (ram_total_mib, ram_available_mib) = read_mem_mib();
        let gpus = detect_gpus(ram_total_mib);
        let caps = crate::drive_share::TransportCapabilities::detect();
        let fabric_bridge_up = Path::new("/sys/class/net").join(CLUSTER_BRIDGE).exists();
        let address = cluster_fabric_ipv4()
            .unwrap_or_else(|| local_fabric_cidr().split('/').next().unwrap_or("127.0.0.1").to_owned());
        let has_gpu = !gpus.is_empty();
        let build_status = local_build_pool_status();
        let build_slots = build_status.as_ref().map_or(0, |s| s.build_slots);
        let build_scheduler = build_status.as_ref().map(|s| s.scheduler.clone());
        let ram_pool_export_gib = local_ram_export_gib();
        let transport = if fabric_bridge_up || is_valid_cluster_ip(&address) {
            ClusterTransport::Thunderbolt
        } else {
            ClusterTransport::Ethernet
        };
        Self {
            hostname,
            address,
            control_port,
            llm_rpc_port,
            media_encode_ready: Path::new("/usr/bin/ffmpeg").is_file(),
            gpu_offload_ready: has_gpu,
            cpu_model,
            cpu_cores,
            ram_total_mib,
            ram_available_mib,
            gpus,
            thunderbolt_ifaces: caps.thunderbolt_ifaces,
            fabric_bridge_up,
            rtt_us: 0,
            build_slots,
            ram_pool_export_gib,
            transport,
            paired: true,
            build_scheduler,
            nvme_hostnqn: local_nvme_hostnqn(),
            node_id: local_node_id(),
            role: ClusterRole::Off,
        }
    }

    /// Relative compute weight for proportional distributed media chunk scheduling.
    #[must_use]
    pub fn encode_weight(&self) -> u32 {
        let gpu_bonus = if self.gpus.iter().any(|g| g.discrete) { 8 } else { 0 };
        self.cpu_cores.max(1) + gpu_bonus
    }
}

/// Aggregate supercomputer totals pooled across all trusted/paired nodes in the cluster.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterPoolSummary {
    /// Number of active trusted/paired nodes in the pool.
    pub node_count: usize,
    /// Combined CPU threads across every pooled machine.
    pub total_cpu_cores: u32,
    /// Combined system memory in MiB.
    pub total_ram_mib: u64,
    /// Combined free/available memory in MiB.
    pub available_ram_mib: u64,
    /// Combined GPU VRAM in MiB.
    pub total_vram_mib: u64,
    /// Total GPU count across all pooled nodes.
    pub total_gpus: usize,
    /// Combined `sccache-dist` distributed compilation slots across all pooled nodes.
    pub total_build_slots: u32,
    /// Combined kernel remote RAM pool exports in GiB (`nvmet-tcp`) across all pooled nodes.
    pub pooled_remote_ram_gib: u32,
    /// Active `sccache-dist` build scheduler endpoint (`"10.240.x.y:10600"`), if running.
    pub active_build_scheduler: Option<String>,
    /// Live `llama.cpp --rpc` endpoint list (`host:50052`) for pooled LLM inference.
    pub llm_rpc_endpoints: Vec<String>,
    /// Hostname + GPU name of the strongest GPU node in the chain (for Gaming / 3D Offload).
    pub strongest_gpu_node: Option<String>,
}

impl ClusterPoolSummary {
    /// Aggregate real hardware capacities across trusted/paired `nodes`.
    ///
    /// Un-paired Ethernet/LAN nodes (`transport == Ethernet && !paired`) are strictly excluded so
    /// read-only `Available to Pair` machines are never counted in compute, RAM, build, or LLM pools.
    #[must_use]
    pub fn aggregate(nodes: &[ClusterNodeInfo]) -> Self {
        let mut out = Self::default();
        let mut best_gpu_score: u64 = 0;

        for node in nodes {
            if node.transport == ClusterTransport::Ethernet && !node.paired {
                continue;
            }
            out.node_count += 1;
            out.total_cpu_cores = out.total_cpu_cores.saturating_add(node.cpu_cores);
            out.total_ram_mib = out.total_ram_mib.saturating_add(node.ram_total_mib);
            out.available_ram_mib = out.available_ram_mib.saturating_add(node.ram_available_mib);
            out.total_build_slots = out.total_build_slots.saturating_add(node.build_slots);
            out.pooled_remote_ram_gib = out.pooled_remote_ram_gib.saturating_add(node.ram_pool_export_gib);
            if out.active_build_scheduler.is_none()
                && let Some(sched) = &node.build_scheduler
                && !sched.is_empty()
            {
                out.active_build_scheduler = Some(sched.clone());
            }
            for gpu in &node.gpus {
                out.total_gpus += 1;
                out.total_vram_mib = out.total_vram_mib.saturating_add(gpu.vram_mib);
                let score = gpu.vram_mib + if gpu.discrete { 100_000 } else { 0 };
                if score > best_gpu_score {
                    best_gpu_score = score;
                    out.strongest_gpu_node = Some(format!("{} — {} ({} MiB)", node.hostname, gpu.name, gpu.vram_mib));
                }
            }
            if let Some(rpc_port) = node.llm_rpc_port
                && !node.address.is_empty()
            {
                let ep = format!("{}:{rpc_port}", node.address);
                if !out.llm_rpc_endpoints.contains(&ep) {
                    out.llm_rpc_endpoints.push(ep);
                }
            }
        }
        out
    }

    /// Build `llama-server` argv pooling every connected RPC worker into one unified OpenAI-compatible LLM server.
    #[must_use]
    pub fn build_llama_server_argv(&self, model_path: &Path, http_port: u16) -> Vec<String> {
        let mut argv = vec![
            "/usr/bin/llama-server".to_owned(),
            "--model".to_owned(),
            model_path.display().to_string(),
            "--host".to_owned(),
            "127.0.0.1".to_owned(),
            "--port".to_owned(),
            http_port.to_string(),
            "-ngl".to_owned(),
            "999".to_owned(),
            "-fa".to_owned(),
            "on".to_owned(),
        ];
        if !self.llm_rpc_endpoints.is_empty() {
            argv.push("--rpc".to_owned());
            argv.push(self.llm_rpc_endpoints.join(","));
        }
        argv
    }
}

/// Strictly allow-listed codecs for distributed cluster media encoding (zero arbitrary ffmpeg flags!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClusterCodec {
    /// H.264 video + AAC audio (universal MP4).
    H264,
    /// HEVC / H.265 video + AAC audio (high compression MP4).
    Hevc,
    /// AV1 video + Opus audio (MKV).
    Av1,
    /// Lossless FLAC audio.
    Flac,
    /// High-efficiency Opus audio.
    Opus,
}

impl ClusterCodec {
    /// Parse a CLI/UI codec name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "h264" | "x264" | "mp4" => Some(Self::H264),
            "hevc" | "h265" | "x265" => Some(Self::Hevc),
            "av1" => Some(Self::Av1),
            "flac" => Some(Self::Flac),
            "opus" => Some(Self::Opus),
            _ => None,
        }
    }

    /// Output container extension for intermediate chunks.
    #[must_use]
    pub const fn chunk_ext(self) -> &'static str {
        match self {
            Self::H264 | Self::Hevc => "ts",
            Self::Av1 => "mkv",
            Self::Flac => "flac",
            Self::Opus => "ogg",
        }
    }

    /// Canonical wire name matching `#[serde(rename_all = "lowercase")]` for RPC HMAC signing.
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
            Self::Flac => "flac",
            Self::Opus => "opus",
        }
    }

    /// Strict allow-listed `ffmpeg` encoder arguments.
    #[must_use]
    pub const fn ffmpeg_args(self) -> &'static [&'static str] {
        match self {
            Self::H264 => &["-c:v", "libx264", "-preset", "veryfast", "-crf", "21", "-c:a", "aac", "-b:a", "192k"],
            Self::Hevc => &["-c:v", "libx265", "-preset", "fast", "-crf", "24", "-c:a", "aac", "-b:a", "192k"],
            Self::Av1 => &["-c:v", "libsvtav1", "-preset", "8", "-crf", "32", "-c:a", "libopus", "-b:a", "128k"],
            Self::Flac => &["-vn", "-c:a", "flac"],
            Self::Opus => &["-vn", "-c:a", "libopus", "-b:a", "160k"],
        }
    }
}

/// Compute lowercase hex SHA-256 digest of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

/// Canonical RPC body string for `EncodeChunk` so EVERY parameter AND the exact raw media payload
/// SHA-256 digest are cryptographically bound into `RpcAuth::auth_mac`.
#[must_use]
pub fn encode_chunk_canonical_body(
    chunk_index: usize,
    input_ext: &str,
    codec: ClusterCodec,
    payload_len: usize,
    payload_sha256: &str,
) -> String {
    format!("{chunk_index}|{input_ext}|{}|{payload_len}|{}", codec.wire_name(), payload_sha256.trim())
}

/// Canonical RPC body string for authenticated `ThunderboltBootstrap` re-registration or IP migration.
#[must_use]
pub fn thunderbolt_bootstrap_canonical_body(worker_node_id: &str, worker_ip: &str) -> String {
    format!("{}|{}", worker_node_id.trim(), worker_ip.trim())
}

/// Per-request replay-protected HMAC-SHA256 authentication envelope (`±30 s` window + seen-nonce cache).
///
/// Neither `shared_secret` nor `peer_token` ever crosses the wire in plaintext, and every RPC
/// parameter is bound into `auth_mac` via `canonical_body`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcAuth {
    /// Fresh 128-bit CSPRNG hex nonce (single-use within the replay window).
    pub auth_nonce: String,
    /// Sender Unix timestamp in seconds (validated against receiver clock within `±30 s`).
    pub auth_ts: u64,
    /// `HMAC-SHA256(token, "{auth_nonce}|{auth_ts}|{rpc_name}|{canonical_body}")` as 64 lowercase hex chars.
    pub auth_mac: String,
}

impl RpcAuth {
    /// Sign an RPC request (including its full `canonical_body`) using a fresh CSPRNG nonce and current clock.
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG is unavailable.
    pub fn sign(token: &str, rpc_name: &str, canonical_body: &str) -> Result<Self, String> {
        let auth_nonce = try_generate_hex_nonce(16)?;
        let auth_ts = unix_now_secs();
        Ok(Self::sign_at(token, rpc_name, canonical_body, auth_nonce, auth_ts))
    }

    /// Deterministically sign an RPC request for a given `auth_nonce` and `auth_ts`.
    #[must_use]
    pub fn sign_at(token: &str, rpc_name: &str, canonical_body: &str, auth_nonce: String, auth_ts: u64) -> Self {
        let auth_mac = compute_rpc_auth_mac(token, &auth_nonce, auth_ts, rpc_name, canonical_body);
        Self { auth_nonce, auth_ts, auth_mac }
    }

    /// Verify this MAC (covering `canonical_body`) and `±30 s` timestamp window against `token` in constant time.
    #[must_use]
    pub fn verify_at(&self, token: &str, rpc_name: &str, canonical_body: &str, now_unix: u64) -> bool {
        if token.len() < MIN_SECRET_LEN
            || self.auth_nonce.len() < 16
            || self.auth_nonce.len() > 128
            || !self.auth_nonce.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || now_unix.abs_diff(self.auth_ts) > AUTH_MAX_SKEW_SECS
        {
            return false;
        }
        let expected = compute_rpc_auth_mac(token, &self.auth_nonce, self.auth_ts, rpc_name, canonical_body);
        constant_time_eq(&self.auth_mac, &expected)
    }
}

/// Compute `HMAC-SHA256(token, "{auth_nonce}|{auth_ts}|{rpc_name}|{canonical_body}")` as lowercase hex.
#[must_use]
pub fn compute_rpc_auth_mac(
    token: &str,
    auth_nonce: &str,
    auth_ts: u64,
    rpc_name: &str,
    canonical_body: &str,
) -> String {
    let msg = format!("{auth_nonce}|{auth_ts}|{rpc_name}|{canonical_body}");
    hex_hmac_sha256(token.as_bytes(), msg.as_bytes())
}

// ============================================================================
// Pure-Rust constant-time RFC 7748 Curve25519 + SPEKE PAKE (zero external deps)
// ============================================================================

const FE_MASK51: u64 = (1_u64 << 51) - 1;
const FE_MASK51_128: u128 = (1_u128 << 51) - 1;
const FE_ONE_BYTES: [u8; 32] = {
    let mut b = [0_u8; 32];
    b[0] = 1;
    b
};

/// Element of $\mathbb{F}_p$ where $p = 2^{255} - 19$ in 5×51-bit little-endian limbs (`u64`).
///
/// Every returned `Fe` maintains limbs `< 2^52`, guaranteeing zero overflow in `u128` products.
#[derive(Debug, Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    /// Decode a 32-byte little-endian RFC 7748 u-coordinate (strictly clearing bit 255).
    fn from_bytes(bytes: &[u8; 32]) -> Self {
        let load = |off: usize| -> u64 {
            let mut arr = [0_u8; 8];
            arr.copy_from_slice(&bytes[off..off + 8]);
            u64::from_le_bytes(arr)
        };
        Self([
            load(0) & FE_MASK51,
            (load(6) >> 3) & FE_MASK51,
            (load(12) >> 6) & FE_MASK51,
            (load(19) >> 1) & FE_MASK51,
            (load(24) >> 12) & FE_MASK51,
        ])
    }

    #[inline]
    fn reduce_weak(mut h: [u64; 5]) -> Self {
        let c0 = h[0] >> 51;
        h[0] &= FE_MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= FE_MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= FE_MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= FE_MASK51;
        h[4] += c3;
        let c4 = h[4] >> 51;
        h[4] &= FE_MASK51;
        h[0] += c4 * 19;
        let c0 = h[0] >> 51;
        h[0] &= FE_MASK51;
        h[1] += c0;
        Self(h)
    }

    #[inline]
    fn add(&self, rhs: &Self) -> Self {
        Self::reduce_weak([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    #[inline]
    fn sub(&self, rhs: &Self) -> Self {
        // Add 4p = 4*(2^51 - 19) on limb 0 and 4*(2^51 - 1) on limbs 1..4 so every limb stays positive.
        const FOUR_P0: u64 = 4 * ((1_u64 << 51) - 19);
        const FOUR_PI: u64 = 4 * ((1_u64 << 51) - 1);
        Self::reduce_weak([
            (self.0[0] + FOUR_P0) - rhs.0[0],
            (self.0[1] + FOUR_PI) - rhs.0[1],
            (self.0[2] + FOUR_PI) - rhs.0[2],
            (self.0[3] + FOUR_PI) - rhs.0[3],
            (self.0[4] + FOUR_PI) - rhs.0[4],
        ])
    }

    #[inline]
    fn mul(&self, rhs: &Self) -> Self {
        let (a0, a1, a2, a3, a4) = (
            u128::from(self.0[0]),
            u128::from(self.0[1]),
            u128::from(self.0[2]),
            u128::from(self.0[3]),
            u128::from(self.0[4]),
        );
        let (b0, b1, b2, b3, b4) = (
            u128::from(rhs.0[0]),
            u128::from(rhs.0[1]),
            u128::from(rhs.0[2]),
            u128::from(rhs.0[3]),
            u128::from(rhs.0[4]),
        );
        let (b1_19, b2_19, b3_19, b4_19) = (b1 * 19, b2 * 19, b3 * 19, b4 * 19);

        let mut t0 = a0 * b0 + a1 * b4_19 + a2 * b3_19 + a3 * b2_19 + a4 * b1_19;
        let mut t1 = a0 * b1 + a1 * b0 + a2 * b4_19 + a3 * b3_19 + a4 * b2_19;
        let mut t2 = a0 * b2 + a1 * b1 + a2 * b0 + a3 * b4_19 + a4 * b3_19;
        let mut t3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + a4 * b4_19;
        let mut t4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;

        let c0 = t0 >> 51;
        t0 &= FE_MASK51_128;
        t1 += c0;
        let c1 = t1 >> 51;
        t1 &= FE_MASK51_128;
        t2 += c1;
        let c2 = t2 >> 51;
        t2 &= FE_MASK51_128;
        t3 += c2;
        let c3 = t3 >> 51;
        t3 &= FE_MASK51_128;
        t4 += c3;
        let c4 = t4 >> 51;
        t4 &= FE_MASK51_128;
        t0 += c4 * 19;
        let c0 = t0 >> 51;
        t0 &= FE_MASK51_128;
        t1 += c0;

        #[allow(clippy::cast_possible_truncation)] // every limb is < 2^52 after carry reduction
        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    #[inline]
    fn square(&self) -> Self {
        self.mul(self)
    }

    #[inline]
    fn mul_small(&self, k: u64) -> Self {
        let ku = u128::from(k);
        let mut t0 = u128::from(self.0[0]) * ku;
        let mut t1 = u128::from(self.0[1]) * ku;
        let mut t2 = u128::from(self.0[2]) * ku;
        let mut t3 = u128::from(self.0[3]) * ku;
        let mut t4 = u128::from(self.0[4]) * ku;

        let c0 = t0 >> 51;
        t0 &= FE_MASK51_128;
        t1 += c0;
        let c1 = t1 >> 51;
        t1 &= FE_MASK51_128;
        t2 += c1;
        let c2 = t2 >> 51;
        t2 &= FE_MASK51_128;
        t3 += c2;
        let c3 = t3 >> 51;
        t3 &= FE_MASK51_128;
        t4 += c3;
        let c4 = t4 >> 51;
        t4 &= FE_MASK51_128;
        t0 += c4 * 19;
        let c0 = t0 >> 51;
        t0 &= FE_MASK51_128;
        t1 += c0;

        #[allow(clippy::cast_possible_truncation)] // every limb is < 2^52 after carry reduction
        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    #[inline]
    fn sq_n(&self, n: usize) -> Self {
        let mut r = *self;
        for _ in 0..n {
            r = r.square();
        }
        r
    }

    /// Compute `(self^(2^250 - 1), self^6, self^11)` via a fixed constant-time addition chain.
    fn pow_250_parts(&self) -> (Self, Self, Self) {
        let z2 = self.square();
        let z4 = z2.square();
        let z6 = z4.mul(&z2);
        let z8 = z4.square();
        let z9 = z8.mul(self);
        let z11 = z9.mul(&z2);
        let t0 = z11.square();
        let t1 = t0.mul(&z9); // 2^5 - 1
        let t2 = t1.sq_n(5).mul(&t1); // 2^10 - 1
        let t3 = t2.sq_n(10).mul(&t2); // 2^20 - 1
        let t4 = t3.sq_n(20).mul(&t3); // 2^40 - 1
        let t5 = t4.sq_n(10).mul(&t2); // 2^50 - 1
        let t6 = t5.sq_n(50).mul(&t5); // 2^100 - 1
        let t7 = t6.sq_n(100).mul(&t6); // 2^200 - 1
        let t8 = t7.sq_n(50).mul(&t5); // 2^250 - 1
        (t8, z6, z11)
    }

    /// Modular multiplicative inverse $z^{p-2} \pmod p$ (`0` maps to `0`).
    fn invert(&self) -> Self {
        let (t8, _, z11) = self.pow_250_parts();
        t8.sq_n(5).mul(&z11)
    }

    /// Legendre symbol exponentiation $z^{(p-1)/2} \pmod p$ (`1` iff non-zero quadratic residue).
    fn legendre_pow(&self) -> Self {
        let (t8, z6, _) = self.pow_250_parts();
        t8.sq_n(4).mul(&z6)
    }

    /// Constant-time conditional swap when `swap == 1` (`swap` must be `0` or `1`).
    #[inline]
    fn cswap(swap: u64, a: &mut Self, b: &mut Self) {
        let mask = 0_u64.wrapping_sub(swap);
        for i in 0..5 {
            let x = mask & (a.0[i] ^ b.0[i]);
            a.0[i] ^= x;
            b.0[i] ^= x;
        }
    }

    /// Canonical constant-time serialization to 32 little-endian bytes strictly in `[0, p - 1]`.
    fn to_bytes(self) -> [u8; 32] {
        // Two weak carry sweeps place every limb strictly < 2^51 (total value in [0, 2^255 - 1]).
        let mut h = Self::reduce_weak(Self::reduce_weak(self.0).0).0;
        let c1 = h[1] >> 51;
        h[1] &= FE_MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= FE_MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= FE_MASK51;
        h[4] += c3;
        let c4 = h[4] >> 51;
        h[4] &= FE_MASK51;
        h[0] += c4 * 19;

        // Constant-time conditional subtraction of p = 2^255 - 19: q = 1 iff h >= p.
        let mut q = (h[0] + 19) >> 51;
        q = (h[1] + q) >> 51;
        q = (h[2] + q) >> 51;
        q = (h[3] + q) >> 51;
        q = (h[4] + q) >> 51;

        h[0] += 19 * q;
        let c0 = h[0] >> 51;
        h[0] &= FE_MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= FE_MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= FE_MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= FE_MASK51;
        h[4] = (h[4] + c3) & FE_MASK51;

        let w0 = h[0] | (h[1] << 51);
        let w1 = (h[1] >> 13) | (h[2] << 38);
        let w2 = (h[2] >> 26) | (h[3] << 25);
        let w3 = (h[3] >> 39) | (h[4] << 12);

        let mut out = [0_u8; 32];
        out[0..8].copy_from_slice(&w0.to_le_bytes());
        out[8..16].copy_from_slice(&w1.to_le_bytes());
        out[16..24].copy_from_slice(&w2.to_le_bytes());
        out[24..32].copy_from_slice(&w3.to_le_bytes());
        out
    }
}

fn clamp_x25519_scalar(mut scalar: [u8; 32]) -> [u8; 32] {
    scalar[0] &= 0xf8;
    scalar[31] &= 0x7f;
    scalar[31] |= 0x40;
    scalar
}

fn x25519_ladder_unclamped(scalar: [u8; 32], u_coord: [u8; 32]) -> [u8; 32] {
    let x_1 = Fe::from_bytes(&u_coord);
    let mut x_2 = Fe::ONE;
    let mut z_2 = Fe::ZERO;
    let mut x_3 = x_1;
    let mut z_3 = Fe::ONE;
    let mut swap: u64 = 0;

    for bit_idx in (0_usize..255).rev() {
        let k_t = u64::from((scalar[bit_idx / 8] >> (bit_idx % 8)) & 1);
        swap ^= k_t;
        Fe::cswap(swap, &mut x_2, &mut x_3);
        Fe::cswap(swap, &mut z_2, &mut z_3);
        swap = k_t;

        let sum_2 = x_2.add(&z_2);
        let sq_sum_2 = sum_2.square();
        let diff_2 = x_2.sub(&z_2);
        let sq_diff_2 = diff_2.square();
        let delta = sq_sum_2.sub(&sq_diff_2);
        let sum_3 = x_3.add(&z_3);
        let diff_3 = x_3.sub(&z_3);
        let prod_da = diff_3.mul(&sum_2);
        let prod_cb = sum_3.mul(&diff_2);
        x_3 = prod_da.add(&prod_cb).square();
        z_3 = x_1.mul(&prod_da.sub(&prod_cb).square());
        x_2 = sq_sum_2.mul(&sq_diff_2);
        z_2 = delta.mul(&sq_sum_2.add(&delta.mul_small(121_665)));
    }

    Fe::cswap(swap, &mut x_2, &mut x_3);
    Fe::cswap(swap, &mut z_2, &mut z_3);
    x_2.mul(&z_2.invert()).to_bytes()
}

/// Constant-time RFC 7748 Curve25519 Montgomery scalar multiplication (`X25519(scalar, u_coord)`).
///
/// Automatically clamps `scalar` per RFC 7748 Section 5 and masks bit 255 of `u_coord`.
#[must_use]
pub fn x25519_scalar_mul(scalar: [u8; 32], u_coord: [u8; 32]) -> [u8; 32] {
    x25519_ladder_unclamped(clamp_x25519_scalar(scalar), u_coord)
}

/// Clear the Curve25519 cofactor by multiplying curve u-coordinate `u_coord` by unclamped scalar `8`.
#[must_use]
pub fn x25519_raw_mul_8(u_coord: [u8; 32]) -> [u8; 32] {
    let mut k = [0_u8; 32];
    k[0] = 8;
    x25519_ladder_unclamped(k, u_coord)
}

/// Constant-time check returning `true` iff every byte of `bytes` is `0x00` (small-order / invalid DH output).
#[must_use]
pub fn is_all_zero_key(bytes: &[u8; 32]) -> bool {
    let mut acc = 0_u8;
    for &b in bytes {
        acc |= b;
    }
    acc == 0
}

/// Branchless constant-time byte equality returning `1` iff `a == b`, else `0`.
#[inline]
fn ct_bytes32_eq(a: &[u8; 32], b: &[u8; 32]) -> u8 {
    let mut diff = 0_u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    // `diff == 0` -> `0u16.wrapping_sub(1) == 0xFFFF` -> `>> 15 == 1`; any non-zero `diff` -> `0`.
    u8::try_from(u16::from(diff).wrapping_sub(1) >> 15).unwrap_or(0)
}

/// Derive a prime-order-subgroup Curve25519 SPEKE PAKE generator `B = 8 * H(code, host_ip, peer_ip)`.
///
/// Maps `SHA-256("neodesk-speke-curve25519-v1|" || code || "|" || host_ip || "|" || peer_ip || "|" || ctr)`
/// to a field element $u \in \mathbb{F}_p$, verifies the Legendre symbol
/// $(u^3 + 486662 u^2 + u)^{(p-1)/2} \equiv 1 \pmod p$ (strictly on Curve25519, never the twist),
/// and clears the cofactor via `B = 8 * u` with `B != 0`.
///
/// Always executes a fixed `SPEKE_FIXED_ITERS` (`32`) iterations and selects the first valid
/// candidate branchlessly without early `return`, eliminating secret-dependent timing leaks.
#[must_use]
pub fn speke_base_point(code: &str, host_ip: &str, peer_ip: &str) -> [u8; 32] {
    let clean_code = code.trim();
    let zero = [0_u8; 32];
    let mut selected = [0_u8; 32];
    let mut found: u8 = 0;

    for ctr in 0_u32..SPEKE_FIXED_ITERS {
        let input = format!("neodesk-speke-curve25519-v1|{clean_code}|{host_ip}|{peer_ip}|{ctr}");
        let mut u_bytes = sha256(input.as_bytes());
        u_bytes[31] &= 0x7f;
        let u = Fe::from_bytes(&u_bytes);
        let u2 = u.square();
        let u3 = u2.mul(&u);
        let rhs = u3.add(&u2.mul_small(486_662)).add(&u);
        let leg = rhs.legendre_pow().to_bytes();
        let is_qr = ct_bytes32_eq(&leg, &FE_ONE_BYTES);
        let candidate = x25519_raw_mul_8(u_bytes);
        let is_nonzero = 1 ^ ct_bytes32_eq(&candidate, &zero);
        let take = (is_qr & is_nonzero) & (1 ^ found);
        let mask = 0_u8.wrapping_sub(take);
        for i in 0..32 {
            selected[i] = (selected[i] & !mask) | (candidate[i] & mask);
        }
        found |= take;
    }

    if found == 1 {
        return selected;
    }
    // Astronomically unlikely (< 2^-32) fallback beyond fixed 32 trials.
    for ctr in SPEKE_FIXED_ITERS.. {
        let input = format!("neodesk-speke-curve25519-v1|{clean_code}|{host_ip}|{peer_ip}|{ctr}");
        let mut u_bytes = sha256(input.as_bytes());
        u_bytes[31] &= 0x7f;
        let u = Fe::from_bytes(&u_bytes);
        let u2 = u.square();
        let u3 = u2.mul(&u);
        let rhs = u3.add(&u2.mul_small(486_662)).add(&u);
        if rhs.legendre_pow().to_bytes() != FE_ONE_BYTES {
            continue;
        }
        let b = x25519_raw_mul_8(u_bytes);
        if !is_all_zero_key(&b) {
            return b;
        }
    }
    unreachable!("SHA-256 hash-to-curve finds a Curve25519 quadratic residue")
}

/// Derive SPEKE PAKE confirmation key, 256-bit `peer_token`, `client_proof`, and `server_proof`
/// from the Curve25519 shared secret `K` and full bound transcript.
#[must_use]
pub fn speke_derive_keys(
    shared_k: &[u8; 32],
    s_pub_hex: &str,
    c_pub_hex: &str,
    server_nonce: &str,
    client_nonce: &str,
    host_ip: &str,
    peer_ip: &str,
) -> (String, String, String) {
    let transcript = format!("{s_pub_hex}|{c_pub_hex}|{server_nonce}|{client_nonce}|{host_ip}|{peer_ip}");
    let confirm_key = hmac_sha256(shared_k, format!("neodesk-pake-confirm-v1|{transcript}").as_bytes());
    let peer_token = hex_hmac_sha256(shared_k, format!("neodesk-pake-token-v1|{transcript}").as_bytes());
    let client_proof = hex_hmac_sha256(&confirm_key, b"client");
    let server_proof = hex_hmac_sha256(&confirm_key, b"server");
    (peer_token, client_proof, server_proof)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = [0_u8; 32];
    for i in 0..32 {
        let hi = nibble(bytes[i * 2])?;
        let lo = nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// Authenticated RPC request header sent as a single newline-delimited JSON line over TCP.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum RpcRequest {
    /// Probe live node hardware, RTT, and active workload services (per-request timestamped nonce MAC).
    Ping {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
    },
    /// Read-only discovery probe returning non-sensitive identity (`Available to Pair` for un-paired LAN).
    Discover,
    /// Step 1 of Curve25519 SPEKE PAKE Ethernet pairing: request `server_nonce` + ephemeral `server_pub = s*B`.
    PairChallenge,
    /// Step 2 of Curve25519 SPEKE PAKE Ethernet pairing: send `client_pub = c*B` and HMAC confirmation proof.
    PairComplete {
        /// Server-issued 256-bit hex challenge nonce from `PairChallenge`.
        server_nonce: String,
        /// Client-generated 256-bit hex nonce.
        client_nonce: String,
        /// Ephemeral Curve25519 public key `C_pub = c * B` encoded as 64 lowercase hex chars.
        client_pub: String,
        /// `HMAC-SHA256(confirm_key, "client")` proving shared Curve25519 SPEKE secret `K`.
        client_proof: String,
        /// Requesting peer's hostname.
        requester_hostname: String,
        /// Requesting peer's control TCP port (`44710`).
        requester_control_port: u16,
    },
    /// Physical Thunderbolt-only zero-touch bootstrap strictly accepted from verified `10.240.x.y`
    /// peer sockets when `nd-cluster0` is active locally and the peer (`ip`, `node_id`) is not revoked.
    ThunderboltBootstrap {
        /// Joining worker's hostname.
        worker_hostname: String,
        /// Joining worker's control TCP port (`44710`).
        worker_control_port: u16,
        /// Joining worker's stable hardware-derived node identifier (`local_node_id()`).
        #[serde(default)]
        worker_node_id: String,
        /// Optional NVMe-oF Host NQN reported by the joining worker.
        #[serde(default)]
        worker_nvme_hostnqn: Option<String>,
        /// Optional `RpcAuth` proving possession of an existing peer token when migrating a live `node_id`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth: Option<RpcAuth>,
    },
    /// Request signed `sccache-dist` build pool credentials from the coordinator (strictly Thunderbolt `10.240.x.y`).
    BuildPoolJoin {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Joining worker's `10.240.x.y` IPv4 address (must match TCP `peer_addr.ip()`).
        worker_ip: String,
    },
    /// Encode one media chunk (immediately followed by `payload_len` raw bytes on the TCP stream).
    EncodeChunk {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Zero-based chunk index.
        chunk_index: usize,
        /// Input file extension (`mp4`, `mkv`, `wav`, `ts`).
        input_ext: String,
        /// Allow-listed target codec.
        codec: ClusterCodec,
        /// Exact length of the following binary chunk payload.
        payload_len: usize,
        /// Lowercase hex SHA-256 digest of the raw binary chunk payload (cryptographically bound into `auth_mac`).
        payload_sha256: String,
    },
    /// Check whether a SHA-256-verified GGUF model is already cached on this worker (`H300`).
    LlmCacheCheck {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Exact 64-char lowercase hex SHA-256 of the GGUF model.
        model_sha256: String,
    },
    /// Stream one SHA-256-verified chunk of a GGUF model into the worker's content-addressed cache
    /// (immediately followed by `chunk_len` raw bytes on the TCP stream, `H300`).
    LlmCachePut {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Exact 64-char lowercase hex SHA-256 of the complete GGUF model.
        model_sha256: String,
        /// Declared total GGUF file size in bytes.
        total_size: u64,
        /// Byte offset of this sequential chunk.
        chunk_offset: u64,
        /// Exact length of the following raw bytes on the stream.
        chunk_len: usize,
        /// Exact 64-char lowercase hex SHA-256 of this chunk's raw bytes.
        chunk_sha256: String,
    },
    /// Launch a loopback-only authenticated `llama-server` serving cached `model_sha256` (`H300`).
    LlmServeStart {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Exact 64-char lowercase hex SHA-256 of the primary cached GGUF model.
        model_sha256: String,
        /// Optional 64-char lowercase hex SHA-256 of a cached speculative draft GGUF model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_sha256: Option<String>,
        /// Context window length (clamped to `512..=32768`).
        ctx_size: u32,
        /// Continuous-batching slot count.
        parallel: u16,
    },
    /// Stop and reap an active worker `llama-server` session belonging to the requesting peer (`H300`).
    LlmServeStop {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Session identifier returned by `LlmServeReady`.
        session_id: String,
    },
    /// Proxy one allow-listed `OpenAI` inference request (`POST /v1/chat/completions`, etc.) to the
    /// worker's loopback `llama-server` (followed by `body_len` raw JSON bytes, `H300`).
    LlmInfer {
        /// Per-request replay-protected HMAC-SHA256 authentication envelope.
        #[serde(flatten)]
        auth: RpcAuth,
        /// Active session identifier returned by `LlmServeReady`.
        session_id: String,
        /// HTTP method (`GET` or `POST`).
        method: String,
        /// Allow-listed `OpenAI` path (`/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, `/v1/models`, `/health`).
        path: String,
        /// Exact byte length of the following JSON body.
        body_len: usize,
        /// Exact 64-char lowercase hex SHA-256 of the following JSON body.
        body_sha256: String,
    },
}

/// Authenticated RPC response header sent as a single newline-delimited JSON line over TCP.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum RpcResponse {
    /// Live hardware telemetry response.
    Pong {
        /// Node snapshot.
        node: ClusterNodeInfo,
    },
    /// Read-only availability response for un-paired LAN discovery (contains zero secrets/compute data).
    Available {
        /// Hostname of the reachable peer.
        hostname: String,
        /// Control TCP port on the peer.
        control_port: u16,
        /// Cluster display name.
        cluster_name: String,
        /// Whether this peer already trusts the requester.
        paired: bool,
    },
    /// Step 1 Curve25519 SPEKE PAKE challenge carrying `server_nonce` and ephemeral `server_pub = s*B`.
    PairChallenge {
        /// Fresh 256-bit random hex nonce bound to the requesting peer IP.
        server_nonce: String,
        /// Ephemeral Curve25519 public key `S_pub = s * B` encoded as 64 lowercase hex chars.
        server_pub: String,
    },
    /// Explicit LAN pairing approved after constant-time SPEKE PAKE proof verification (token derived locally).
    PairApproved {
        /// Hostname of the approving host.
        hostname: String,
        /// Cluster display name.
        cluster_name: String,
        /// Approving host's control TCP port.
        control_port: u16,
        /// Mutual-authentication confirmation MAC `HMAC-SHA256(confirm_key, "server")`.
        server_proof: String,
    },
    /// Physical Thunderbolt bootstrap response strictly sent over verified `10.240.x.y` TCP,
    /// issuing a unique per-peer 256-bit token so revoking one worker never affects innocent workers.
    ThunderboltBootstrapped {
        /// Coordinator hostname.
        hostname: String,
        /// Cluster display name.
        cluster_name: String,
        /// Dedicated per-peer 256-bit hex authentication token minted strictly for this Thunderbolt worker.
        peer_token: String,
        /// Coordinator's stable hardware-derived `node_id`.
        #[serde(default)]
        coordinator_node_id: String,
        /// Coordinator control TCP port.
        control_port: u16,
        /// Coordinator NVMe-oF Host NQN (if available) for scoped RAM exports.
        #[serde(default)]
        coordinator_nvme_hostnqn: Option<String>,
    },
    /// Signed `sccache-dist` credentials for a joining Thunderbolt build worker.
    BuildPoolCredentials {
        /// Coordinator scheduler URL (`"http://10.240.x.y:10600"`).
        scheduler_url: String,
        /// Shared client token for `~/.config/sccache/config`.
        client_token: String,
        /// Signed HS256 JWT server token scoped to the worker's `10.240.x.y:10501` address.
        server_jwt_token: String,
    },
    /// Completed encoded media chunk (immediately followed by `payload_len` encoded bytes on the stream).
    Encoded {
        /// Zero-based chunk index.
        chunk_index: usize,
        /// Worker hostname that encoded this chunk.
        worker_hostname: String,
        /// Worker encode wall time in milliseconds.
        elapsed_ms: u64,
        /// Exact length of the following encoded binary output.
        payload_len: usize,
    },
    /// Worker model cache lookup result (`H300`).
    LlmCacheStatus {
        /// Whether the verified GGUF file is already present on disk.
        cached: bool,
        /// File size in bytes when cached (`0` otherwise).
        size_bytes: u64,
    },
    /// Acknowledgment for one authenticated `LlmCachePut` chunk (`H300`).
    LlmCacheAck {
        /// Whether the complete GGUF file passed full SHA-256 verification and was committed.
        complete: bool,
    },
    /// Ready notification after the worker launched its loopback `llama-server` (`H300`).
    LlmServeReady {
        /// Fresh 128-bit session identifier bound to the requesting peer IP.
        session_id: String,
        /// Estimated LLM compute score for initial router scheduling.
        estimated_score: f64,
        /// Clamped parallel slot capacity configured on this worker.
        max_parallel: u16,
    },
    /// Confirmation that a worker LLM session was stopped (`H300`).
    LlmServeStopped {
        /// Whether an active session was terminated.
        stopped: bool,
    },
    /// Response header for `LlmInfer`: if `is_stream == true`, followed by `(u32 len, 64B hex MAC, frame)`
    /// frames terminated by `0u32 + EOF MAC`; otherwise followed by exact `body_len` bytes (`H300`).
    LlmInferHead {
        /// Upstream HTTP status code (`100..=599`).
        status_code: u16,
        /// Strictly allow-listed `Content-Type` header.
        content_type: String,
        /// Whether the response body is streamed as authenticated length-prefixed SSE frames.
        is_stream: bool,
        /// Exact byte length of the following response body when `is_stream == false`.
        body_len: usize,
        /// HMAC-SHA256 authentication tag bound to the request nonce and full response metadata/body hash.
        response_mac: String,
    },
    /// Authentication or operational error.
    Error {
        /// Human-readable diagnostic message.
        message: String,
    },
}

/// Result returned by [`bootstrap_thunderbolt_worker`] when onboarding over a physical Thunderbolt cable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThunderboltBootstrapResult {
    /// Coordinator hostname.
    pub hostname: String,
    /// Cluster name.
    pub cluster_name: String,
    /// Dedicated per-peer 256-bit authentication token issued by the Coordinator for this worker.
    pub peer_token: String,
    /// Coordinator stable `node_id`.
    pub coordinator_node_id: String,
    /// Coordinator control port.
    pub control_port: u16,
    /// Optional Coordinator `NVMe` Host NQN.
    pub coordinator_nvme_hostnqn: Option<String>,
}

/// Local-only (`0600` Unix domain socket) control commands sent from CLI/UI to a running cluster daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum LocalDaemonControl {
    /// Reload `cluster.toml` from disk into live daemon memory immediately.
    ReloadConfig,
    /// Immediately evict `target` from live daemon memory, add its IP/`node_id` to `revoked_peers`, and rotate secret if legacy Thunderbolt.
    RevokePeer {
        /// Peer IP, `ip:port`, `node_id`, or unambiguous hostname to revoke.
        target: String,
    },
    /// Remove `target` (IP, `ip:port`, or `node_id`) from `revoked_peers` in live daemon memory and on disk.
    UnrevokePeer {
        /// Revoked peer IP, `ip:port`, or `node_id` to allow again.
        target: String,
    },
}

/// Authenticated UDP discovery beacon transmitted strictly on `nd-cluster0` (`10.240.0.0/16:44711`).
///
/// Never carries any cluster secret on UDP. Every canonical field is covered by `auth_tag` alongside
/// a `±30 s` `timestamp_sec` window and a single-use random `nonce`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThunderboltBeacon {
    /// Wire protocol version (`2`).
    pub version: u8,
    /// Beacon kind (`"announce"`, `"reply"`, `"tb-probe"`, or `"tb-probe-ack"`).
    pub kind: String,
    /// Sender hostname.
    pub hostname: String,
    /// Sender `10.240.x.y` Thunderbolt fabric IPv4 address.
    pub fabric_ip: String,
    /// Sender TCP control port (`44710`).
    pub control_port: u16,
    /// Sender active role.
    pub role: ClusterRole,
    /// Cluster name.
    pub cluster_name: String,
    /// Random 128-bit hex nonce preventing replay.
    pub nonce: String,
    /// Unix timestamp (seconds) validated within `±30 s`.
    pub timestamp_sec: u64,
    /// HMAC-SHA256 hex authentication tag covering ALL canonical beacon fields.
    pub auth_tag: String,
    /// Active distributed compilation build slots (`sccache-dist`) on the sender.
    #[serde(default)]
    pub build_slots: u32,
    /// Exported remote RAM pool size in GiB (`nvmet-tcp`) on the sender.
    #[serde(default)]
    pub ram_pool_export_gib: u32,
    /// Sender stable hardware-derived `node_id` (bound into `auth_tag` and checked against `revoked_peers`).
    #[serde(default)]
    pub node_id: String,
}

/// Alias matching audit terminology for authenticated discovery beacons.
pub type DiscoveryBeacon = ThunderboltBeacon;

const fn role_wire_str(role: ClusterRole) -> &'static str {
    match role {
        ClusterRole::Off => "off",
        ClusterRole::Coordinator => "coordinator",
        ClusterRole::Worker => "worker",
    }
}

#[allow(clippy::too_many_arguments)] // canonical wire MAC covers every field of ThunderboltBeacon
fn canonical_beacon_message(
    kind: &str,
    fabric_ip: &str,
    control_port: u16,
    role: ClusterRole,
    nonce: &str,
    timestamp_sec: u64,
    hostname: &str,
    cluster_name: &str,
    build_slots: u32,
    ram_pool_export_gib: u32,
    node_id: &str,
) -> String {
    let role_s = role_wire_str(role);
    format!(
        "neodesk-tb-beacon-v2|{kind}|{fabric_ip}|{control_port}|{role_s}|{nonce}|{timestamp_sec}|{hostname}|{cluster_name}|{build_slots}|{ram_pool_export_gib}|{node_id}"
    )
}

impl ThunderboltBeacon {
    /// Construct a signed UDP beacon bound to `fabric_ip` and `secret` (covering every canonical field).
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG cannot supply a fresh nonce or if `secret` is too short.
    pub fn build(
        kind: &str,
        fabric_ip: &str,
        control_port: u16,
        role: ClusterRole,
        cluster_name: &str,
        secret: &str,
    ) -> Result<Self, String> {
        if secret.len() < MIN_SECRET_LEN {
            return Err(format!("cluster secret must be at least {MIN_SECRET_LEN} characters"));
        }
        Self::build_with_key(kind, fabric_ip, control_port, role, cluster_name, secret.as_bytes(), unix_now_secs())
    }

    /// Construct a domain-separated Thunderbolt-only discovery probe (`"tb-probe"` or `"tb-probe-ack"`)
    /// strictly for `10.240.x.y` before secret synchronization. Never transmits any cluster secret.
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG cannot supply a fresh nonce.
    pub fn build_probe(
        kind: &str,
        fabric_ip: &str,
        control_port: u16,
        role: ClusterRole,
        cluster_name: &str,
    ) -> Result<Self, String> {
        Self::build_with_key(kind, fabric_ip, control_port, role, cluster_name, TB_PROBE_DOMAIN_KEY, unix_now_secs())
    }

    fn build_with_key(
        kind: &str,
        fabric_ip: &str,
        control_port: u16,
        role: ClusterRole,
        cluster_name: &str,
        key: &[u8],
        timestamp_sec: u64,
    ) -> Result<Self, String> {
        let hostname = local_hostname();
        let node_id = local_node_id();
        let nonce = try_generate_hex_nonce(16)?;
        let build_slots = local_build_pool_status().map_or(0, |s| s.build_slots);
        let ram_pool_export_gib = local_ram_export_gib();
        let msg = canonical_beacon_message(
            kind,
            fabric_ip,
            control_port,
            role,
            &nonce,
            timestamp_sec,
            &hostname,
            cluster_name,
            build_slots,
            ram_pool_export_gib,
            &node_id,
        );
        let auth_tag = hex_hmac_sha256(key, msg.as_bytes());
        Ok(Self {
            version: BEACON_VERSION,
            kind: kind.to_owned(),
            hostname,
            fabric_ip: fabric_ip.to_owned(),
            control_port,
            role,
            cluster_name: cluster_name.to_owned(),
            nonce,
            timestamp_sec,
            auth_tag,
            build_slots,
            ram_pool_export_gib,
            node_id,
        })
    }

    /// Verify this beacon's HMAC-SHA256 authentication tag and `±30 s` freshness window at `now_unix`.
    #[must_use]
    pub fn verify_auth_tag_at(&self, secret: &str, now_unix: u64) -> bool {
        if self.version != BEACON_VERSION
            || secret.len() < MIN_SECRET_LEN
            || self.nonce.len() < 16
            || self.nonce.len() > 128
            || !is_valid_cluster_ip(&self.fabric_ip)
            || now_unix.abs_diff(self.timestamp_sec) > AUTH_MAX_SKEW_SECS
        {
            return false;
        }
        let msg = canonical_beacon_message(
            &self.kind,
            &self.fabric_ip,
            self.control_port,
            self.role,
            &self.nonce,
            self.timestamp_sec,
            &self.hostname,
            &self.cluster_name,
            self.build_slots,
            self.ram_pool_export_gib,
            &self.node_id,
        );
        let expected = hex_hmac_sha256(secret.as_bytes(), msg.as_bytes());
        constant_time_eq(&self.auth_tag, &expected)
    }

    /// Verify this beacon's HMAC-SHA256 authentication tag against `secret` at current wall clock.
    #[must_use]
    pub fn verify_auth_tag(&self, secret: &str) -> bool {
        self.verify_auth_tag_at(secret, unix_now_secs())
    }

    /// Verify a domain-separated Thunderbolt-only unconfigured probe tag (`"tb-probe"` / `"tb-probe-ack"`).
    #[must_use]
    pub fn verify_probe_tag_at(&self, now_unix: u64) -> bool {
        if self.version != BEACON_VERSION
            || !matches!(self.kind.as_str(), "tb-probe" | "tb-probe-ack")
            || self.nonce.len() < 16
            || self.nonce.len() > 128
            || !is_valid_cluster_ip(&self.fabric_ip)
            || now_unix.abs_diff(self.timestamp_sec) > AUTH_MAX_SKEW_SECS
        {
            return false;
        }
        let msg = canonical_beacon_message(
            &self.kind,
            &self.fabric_ip,
            self.control_port,
            self.role,
            &self.nonce,
            self.timestamp_sec,
            &self.hostname,
            &self.cluster_name,
            self.build_slots,
            self.ram_pool_export_gib,
            &self.node_id,
        );
        let expected = hex_hmac_sha256(TB_PROBE_DOMAIN_KEY, msg.as_bytes());
        constant_time_eq(&self.auth_tag, &expected)
    }
}

/// Compute the canonical HMAC-SHA256 hex authentication tag covering ALL routing/identity fields of a beacon.
#[must_use]
#[allow(clippy::too_many_arguments)] // explicit canonical MAC parameters matching every signed wire field
pub fn compute_beacon_auth_tag(
    secret: &str,
    kind: &str,
    fabric_ip: &str,
    control_port: u16,
    role: ClusterRole,
    nonce: &str,
    timestamp_sec: u64,
    hostname: &str,
    cluster_name: &str,
    build_slots: u32,
    ram_pool_export_gib: u32,
    node_id: &str,
) -> String {
    let msg = canonical_beacon_message(
        kind,
        fabric_ip,
        control_port,
        role,
        nonce,
        timestamp_sec,
        hostname,
        cluster_name,
        build_slots,
        ram_pool_export_gib,
        node_id,
    );
    hex_hmac_sha256(secret.as_bytes(), msg.as_bytes())
}

#[derive(Debug, Default)]
struct SeenNonceCache {
    order: VecDeque<(String, u64)>,
    set: HashSet<String>,
}

impl SeenNonceCache {
    fn check_and_insert(&mut self, nonce: &str, now_unix: u64, ttl_secs: u64, max_entries: usize) -> bool {
        let cutoff = now_unix.saturating_sub(ttl_secs);
        while let Some((_, ts)) = self.order.front() {
            if *ts < cutoff {
                if let Some((old, _)) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            } else {
                break;
            }
        }
        if self.set.contains(nonce) {
            return false;
        }
        while self.order.len() >= max_entries {
            if let Some((old, _)) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        let owned = nonce.to_owned();
        self.order.push_back((owned.clone(), now_unix));
        self.set.insert(owned);
        true
    }
}

/// Injectable callback for minting `sccache-dist` worker credentials (defaults to `neodesk-helper`).
pub type BuildCredsMinter = Arc<dyn Fn(&str) -> Result<BuildPoolCredentials, String> + Send + Sync>;

#[derive(Debug, Clone)]
struct PendingPairChallenge {
    peer_ip: IpAddr,
    host_ip: String,
    server_scalar: [u8; 32],
    server_pub_hex: String,
    created: Instant,
}

/// Live shared runtime state for an active NeoDesk Cluster worker/coordinator daemon.
pub struct ClusterRuntimeState {
    inner: Mutex<RuntimeInner>,
    llm_manager: Arc<crate::cluster_llm::WorkerLlmManager>,
}

impl std::fmt::Debug for ClusterRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterRuntimeState").finish_non_exhaustive()
    }
}

struct RuntimeInner {
    role: ClusterRole,
    cluster_name: String,
    shared_secret: String,
    trusted_tb_peers: Vec<TrustedTbPeer>,
    paired_lan_peers: Vec<PairedLanPeer>,
    revoked_peers: Vec<String>,
    revoked_peer_records: Vec<RevokedPeerRecord>,
    active_pairing_offer: Option<PairingOffer>,
    pairing_offer_path: Option<PathBuf>,
    config_path: Option<PathBuf>,
    build_creds_minter: Option<BuildCredsMinter>,
    control_socket_path: Option<PathBuf>,
    discovered_tb_peers: Vec<DiscoveredPeer>,
    last_tb_probe_sent: Option<Instant>,
    seen_beacon_nonces: SeenNonceCache,
    seen_rpc_nonces: SeenNonceCache,
    seen_llm_bulk_nonces: SeenNonceCache,
    pending_pair_challenges: HashMap<String, PendingPairChallenge>,
    pairing_failures_by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    pairing_wrong_guess_delay: Duration,
    header_read_timeout: Duration,
    enforce_lan_pairing_on_loopback: bool,
    fabric_bridge_up_override: Option<bool>,
    disable_external_side_effects: bool,
}

fn sync_pairing_offer_from_disk(guard: &mut RuntimeInner, now_unix: u64) {
    if let Some(path) = guard.pairing_offer_path.clone() {
        if let Some(disk_offer) = PairingOffer::load_valid(&path) {
            let replaced = guard
                .active_pairing_offer
                .as_ref()
                .is_none_or(|mem| mem.code != disk_offer.code || mem.created_unix < disk_offer.created_unix);
            if replaced {
                guard.active_pairing_offer = Some(disk_offer);
                guard.pending_pair_challenges.clear();
            } else if guard.active_pairing_offer.as_ref().is_some_and(|mem| !mem.is_active_at(now_unix)) {
                guard.active_pairing_offer = None;
                guard.pending_pair_challenges.clear();
            }
        } else {
            guard.active_pairing_offer = None;
            guard.pending_pair_challenges.clear();
        }
    } else if guard.active_pairing_offer.as_ref().is_some_and(|o| !o.is_active_at(now_unix)) {
        guard.active_pairing_offer = None;
        guard.pending_pair_challenges.clear();
    }
}

impl ClusterRuntimeState {
    /// Create runtime daemon state initialized from `cfg` with optional persistence paths.
    #[must_use]
    pub fn from_config(cfg: &ClusterConfig, config_path: Option<PathBuf>, pairing_offer_path: Option<PathBuf>) -> Self {
        Self {
            inner: Mutex::new(RuntimeInner {
                role: cfg.role,
                cluster_name: cfg.cluster_name.clone(),
                shared_secret: cfg.shared_secret.clone(),
                trusted_tb_peers: cfg.trusted_tb_peers.clone(),
                paired_lan_peers: cfg.paired_lan_peers.clone(),
                revoked_peers: cfg.revoked_peers.clone(),
                revoked_peer_records: cfg.revoked_peer_records.clone(),
                active_pairing_offer: None,
                pairing_offer_path,
                config_path,
                build_creds_minter: None,
                control_socket_path: None,
                discovered_tb_peers: Vec::new(),
                last_tb_probe_sent: None,
                seen_beacon_nonces: SeenNonceCache::default(),
                seen_rpc_nonces: SeenNonceCache::default(),
                seen_llm_bulk_nonces: SeenNonceCache::default(),
                pending_pair_challenges: HashMap::new(),
                pairing_failures_by_ip: HashMap::new(),
                pairing_wrong_guess_delay: Duration::from_millis(PAIRING_WRONG_GUESS_DELAY_MS),
                header_read_timeout: Duration::from_secs(RPC_HEADER_READ_TIMEOUT_SECS),
                enforce_lan_pairing_on_loopback: false,
                fabric_bridge_up_override: None,
                disable_external_side_effects: false,
            }),
            llm_manager: Arc::new(crate::cluster_llm::WorkerLlmManager::new()),
        }
    }

    /// Access the worker's managed GGUF model cache and loopback `llama-server` lifecycle controller.
    #[must_use]
    pub const fn llm_manager(&self) -> &Arc<crate::cluster_llm::WorkerLlmManager> {
        &self.llm_manager
    }

    /// Enable or disable host-level external side effects (sleep inhibition, LAN port open, UDP discovery) for tests.
    pub fn set_disable_external_side_effects(&self, disable: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.disable_external_side_effects = disable;
        }
    }

    /// Immediately synchronize live daemon memory from `cfg` without restarting the listener.
    pub fn sync_config(&self, cfg: &ClusterConfig) {
        let mut secret_rotated = false;
        let mut allowed_tb_ips: Vec<IpAddr> = Vec::new();
        if let Ok(mut guard) = self.inner.lock() {
            guard.role = cfg.role;
            guard.cluster_name.clone_from(&cfg.cluster_name);
            if cfg.shared_secret.len() >= MIN_SECRET_LEN {
                if guard.shared_secret != cfg.shared_secret {
                    secret_rotated = true;
                }
                guard.shared_secret.clone_from(&cfg.shared_secret);
            }
            guard.trusted_tb_peers.clone_from(&cfg.trusted_tb_peers);
            guard.paired_lan_peers.clone_from(&cfg.paired_lan_peers);
            guard.revoked_peers.clone_from(&cfg.revoked_peers);
            guard.revoked_peer_records.clone_from(&cfg.revoked_peer_records);
            let revoked = guard.revoked_peers.clone();
            guard
                .discovered_tb_peers
                .retain(|p| !is_identity_revoked(&revoked, &p.address, p.node_id.as_deref().unwrap_or("")));
            sync_pairing_offer_from_disk(&mut guard, unix_now_secs());
            if secret_rotated {
                allowed_tb_ips = guard
                    .trusted_tb_peers
                    .iter()
                    .filter_map(|p| p.ip.parse::<IpAddr>().ok().map(canonical_ip))
                    .collect();
                if !guard.enforce_lan_pairing_on_loopback {
                    allowed_tb_ips.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
                    allowed_tb_ips.push(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST));
                }
            }
        }
        for rev in &cfg.revoked_peers {
            if let Ok(ip) = strip_endpoint_port(rev).parse::<IpAddr>() {
                self.llm_manager.revoke_owner(canonical_ip(ip));
            }
        }
        if secret_rotated {
            self.llm_manager.revoke_unlisted_owners(&allowed_tb_ips);
        }
    }

    /// Reload `cluster.toml` (and any fresh pairing offer) from disk into live daemon memory.
    ///
    /// # Errors
    /// Returns an error if `config_path` is unset or loading fails.
    pub fn reload_from_disk(&self) -> Result<(), String> {
        let cfg_path = self
            .inner
            .lock()
            .map_err(|_| "cluster state poisoned".to_owned())?
            .config_path
            .clone()
            .ok_or_else(|| "no config_path configured".to_owned())?;
        let cfg = ClusterConfig::load(&cfg_path)?;
        self.sync_config(&cfg);
        Ok(())
    }

    /// Configure the `0600` local Unix control socket path for instant `ReloadConfig` / `RevokePeer` signals.
    pub fn set_control_socket_path(&self, path: Option<PathBuf>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.control_socket_path = path;
        }
    }

    /// Override the `BuildPoolJoin` credential minter (used in tests; production invokes `neodesk-helper`).
    pub fn set_build_creds_minter(&self, minter: Option<BuildCredsMinter>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.build_creds_minter = minter;
        }
    }

    /// Generate and store a fresh active 6-digit `PairingOffer` (120 s TTL), cleanly replacing any
    /// previous active offer and clearing stale pending challenges.
    ///
    /// # Errors
    /// Fails closed if the OS CSPRNG is unavailable or saving the offer fails.
    pub fn create_pairing_offer(&self) -> Result<PairingOffer, String> {
        let offer = PairingOffer::generate()?;
        let mut guard = self.inner.lock().map_err(|_| "cluster state poisoned".to_owned())?;
        if let Some(path) = guard.pairing_offer_path.clone() {
            offer.save(&path)?;
        }
        guard.active_pairing_offer = Some(offer.clone());
        guard.pending_pair_challenges.clear();
        Ok(offer)
    }

    /// Install a specific `PairingOffer` into this runtime state, cleanly replacing any existing offer.
    pub fn set_pairing_offer(&self, offer: PairingOffer) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(path) = guard.pairing_offer_path.clone() {
                let _ = offer.save(&path);
            }
            guard.active_pairing_offer = Some(offer);
            guard.pending_pair_challenges.clear();
        }
    }

    /// Return the currently active non-expired, non-exhausted `PairingOffer`, if any.
    #[must_use]
    pub fn active_pairing_offer(&self) -> Option<PairingOffer> {
        let mut guard = self.inner.lock().ok()?;
        let now = unix_now_secs();
        sync_pairing_offer_from_disk(&mut guard, now);
        guard.active_pairing_offer.as_ref().filter(|o| o.is_active_at(now)).cloned()
    }

    /// Clear any active pairing offer immediately.
    pub fn clear_pairing_offer(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.active_pairing_offer = None;
            guard.pending_pair_challenges.clear();
            if let Some(path) = &guard.pairing_offer_path {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Snapshot all currently onboarded Thunderbolt peers with per-peer tokens in this live daemon.
    #[must_use]
    pub fn trusted_tb_peers(&self) -> Vec<TrustedTbPeer> {
        self.inner.lock().map_or_else(|_| Vec::new(), |g| g.trusted_tb_peers.clone())
    }

    /// Snapshot all currently paired LAN peers in this live daemon.
    #[must_use]
    pub fn paired_lan_peers(&self) -> Vec<PairedLanPeer> {
        self.inner.lock().map_or_else(|_| Vec::new(), |g| g.paired_lan_peers.clone())
    }

    /// Snapshot all currently revoked peer identifiers (`ip` and `node_id` ONLY) in this live daemon.
    #[must_use]
    pub fn revoked_peers(&self) -> Vec<String> {
        self.inner.lock().map_or_else(|_| Vec::new(), |g| g.revoked_peers.clone())
    }

    /// Immediately revoke a peer (by IP, `ip:port`, `node_id`, or unambiguous hostname) in live daemon memory:
    /// refuses ambiguous hostnames shared by multiple peers, resolves and records ONLY `ip` and `node_id`
    /// (NEVER hostname) into `revoked_peers`, evicts ONLY that peer from `trusted_tb_peers`,
    /// `paired_lan_peers`, and `discovered_tb_peers`, rotates `shared_secret` only when a legacy
    /// shared-secret TB peer was revoked, and persists atomically to `cluster.toml`.
    ///
    /// # Errors
    /// Returns an error if `target` is an ambiguous hostname matching multiple peers or the state lock is poisoned.
    #[allow(clippy::too_many_lines)] // resolves unambiguous ip/node_id targets cleanly in memory and on disk
    pub fn revoke_peer_detailed(&self, target: &str) -> Result<bool, String> {
        let mut guard = self.inner.lock().map_err(|_| "cluster state poisoned".to_owned())?;
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let host = strip_endpoint_port(trimmed);
        let is_ip_target = host.parse::<IpAddr>().is_ok();
        let matches_exact_node_id = guard.trusted_tb_peers.iter().any(|p| p.node_id == trimmed)
            || guard.discovered_tb_peers.iter().any(|p| p.node_id.as_deref() == Some(trimmed));
        let matches_exact_endpoint = guard.trusted_tb_peers.iter().any(|p| p.endpoint() == trimmed)
            || guard.paired_lan_peers.iter().any(|p| p.endpoint() == trimmed);

        if !is_ip_target && !matches_exact_node_id && !matches_exact_endpoint {
            let mut host_match_ips: Vec<String> = Vec::new();
            for p in &guard.trusted_tb_peers {
                if p.hostname == trimmed && !host_match_ips.contains(&p.ip) {
                    host_match_ips.push(p.ip.clone());
                }
            }
            for p in &guard.paired_lan_peers {
                if p.hostname == trimmed && !host_match_ips.contains(&p.address) {
                    host_match_ips.push(p.address.clone());
                }
            }
            for p in &guard.discovered_tb_peers {
                if p.hostname == trimmed && !host_match_ips.contains(&p.address) {
                    host_match_ips.push(p.address.clone());
                }
            }
            if host_match_ips.len() > 1 {
                return Err(format!(
                    "ambiguous hostname {trimmed:?} matches {} peers ({}) — specify an IP address or node_id instead",
                    host_match_ips.len(),
                    host_match_ips.join(", ")
                ));
            }
        }

        let mut matched_ips: Vec<String> = Vec::new();
        let mut recorded_ids: Vec<String> = Vec::new();
        let mut per_peer_tb_ips: Vec<String> = Vec::new();
        let mut new_records: Vec<RevokedPeerRecord> = Vec::new();
        let mut touched_tb = is_valid_cluster_ip(host);
        let mut touched_legacy_tb = false;

        let push_unique = |list: &mut Vec<String>, val: &str| {
            let v = val.trim();
            if !v.is_empty() && !list.iter().any(|existing| existing == v) {
                list.push(v.to_owned());
            }
        };

        let before_trusted_tb = guard.trusted_tb_peers.len();
        guard.trusted_tb_peers.retain(|p| {
            let matched = p.ip == host || p.node_id == trimmed || p.hostname == trimmed || p.endpoint() == trimmed;
            if matched {
                touched_tb = true;
                push_unique(&mut per_peer_tb_ips, &p.ip);
                push_unique(&mut matched_ips, &p.ip);
                push_unique(&mut recorded_ids, &p.ip);
                if is_valid_node_id(&p.node_id) {
                    push_unique(&mut recorded_ids, &p.node_id);
                }
                new_records.push(RevokedPeerRecord {
                    ip: (!p.ip.trim().is_empty()).then(|| p.ip.clone()),
                    node_id: is_valid_node_id(&p.node_id).then(|| p.node_id.clone()),
                });
            }
            !matched
        });

        let before_lan = guard.paired_lan_peers.len();
        guard.paired_lan_peers.retain(|p| {
            let matched = p.address == host
                || p.hostname == trimmed
                || p.endpoint() == trimmed
                || matched_ips.iter().any(|ip| ip == &p.address);
            if matched {
                push_unique(&mut matched_ips, &p.address);
                push_unique(&mut recorded_ids, &p.address);
                new_records.push(RevokedPeerRecord {
                    ip: (!p.address.trim().is_empty()).then(|| p.address.clone()),
                    node_id: None,
                });
                if is_valid_cluster_ip(&p.address) {
                    touched_tb = true;
                }
            }
            !matched
        });

        let before_disc_tb = guard.discovered_tb_peers.len();
        guard.discovered_tb_peers.retain(|p| {
            let matched = p.address == host
                || p.hostname == trimmed
                || p.node_id.as_deref() == Some(trimmed)
                || matched_ips.iter().any(|ip| ip == &p.address);
            if matched {
                push_unique(&mut matched_ips, &p.address);
                push_unique(&mut recorded_ids, &p.address);
                let valid_nid = p.node_id.as_deref().filter(|n| is_valid_node_id(n));
                if let Some(nid) = valid_nid {
                    push_unique(&mut recorded_ids, nid);
                }
                new_records.push(RevokedPeerRecord {
                    ip: (!p.address.trim().is_empty()).then(|| p.address.clone()),
                    node_id: valid_nid.map(str::to_owned),
                });
                if is_valid_cluster_ip(&p.address) {
                    touched_tb = true;
                    if !per_peer_tb_ips.iter().any(|ip| ip == &p.address) {
                        touched_legacy_tb = true;
                    }
                }
            }
            !matched
        });

        if recorded_ids.is_empty() {
            if host.parse::<IpAddr>().is_ok() {
                push_unique(&mut matched_ips, host);
                push_unique(&mut recorded_ids, host);
                new_records.push(RevokedPeerRecord { ip: Some(host.to_owned()), node_id: None });
                if is_valid_cluster_ip(host) {
                    touched_tb = true;
                    touched_legacy_tb = true;
                }
            } else if is_valid_node_id(trimmed) {
                touched_tb = true;
                touched_legacy_tb = true;
                push_unique(&mut recorded_ids, trimmed);
                new_records.push(RevokedPeerRecord { ip: None, node_id: Some(trimmed.to_owned()) });
            }
        }

        let mut newly_revoked = false;
        for id in &recorded_ids {
            if !guard.revoked_peers.contains(id) {
                guard.revoked_peers.push(id.clone());
                newly_revoked = true;
            }
        }
        for rec in &new_records {
            if (rec.ip.is_some() || rec.node_id.is_some()) && !guard.revoked_peer_records.contains(rec) {
                guard.revoked_peer_records.push(rec.clone());
            }
        }
        let removed = guard.trusted_tb_peers.len() < before_trusted_tb
            || guard.paired_lan_peers.len() < before_lan
            || guard.discovered_tb_peers.len() < before_disc_tb
            || newly_revoked;
        let mut secret_was_rotated = false;
        if removed
            && touched_legacy_tb
            && let Ok(rotated) = try_generate_cluster_secret()
        {
            guard.shared_secret = rotated;
            secret_was_rotated = true;
        }
        let cfg_path = guard.config_path.clone();
        let rotated_secret = guard.shared_secret.clone();
        let extra_ids = recorded_ids.clone();
        let persist_target = matched_ips.first().map_or(trimmed, String::as_str).to_owned();
        let disable_side_effects = guard.disable_external_side_effects;
        let allowed_tb_ips: Vec<IpAddr> =
            guard.trusted_tb_peers.iter().filter_map(|p| p.ip.parse::<IpAddr>().ok().map(canonical_ip)).collect();
        drop(guard);

        // Immediately terminate any active worker LLM session belonging to the revoked IP(s).
        for ip_s in &matched_ips {
            if let Ok(ip) = ip_s.parse::<IpAddr>() {
                self.llm_manager.revoke_owner(canonical_ip(ip));
            }
        }
        // M3 + Low #1: Whenever a legacy Thunderbolt peer is revoked (rotating `shared_secret`),
        // terminate any active LLM session not owned by a currently trusted per-peer Thunderbolt node.
        if removed && (secret_was_rotated || (touched_legacy_tb && matched_ips.is_empty())) {
            self.llm_manager.revoke_unlisted_owners(&allowed_tb_ips);
        }

        if removed && let Some(path) = cfg_path {
            ClusterConfig::update(&path, |cfg| {
                let _ = cfg.revoke_peer_detailed(&persist_target)?;
                for id in &extra_ids {
                    if !cfg.revoked_peers.contains(id) {
                        cfg.revoked_peers.push(id.clone());
                    }
                }
                for rec in &new_records {
                    if (rec.ip.is_some() || rec.node_id.is_some()) && !cfg.revoked_peer_records.contains(rec) {
                        cfg.revoked_peer_records.push(rec.clone());
                    }
                }
                if secret_was_rotated && rotated_secret.len() >= MIN_SECRET_LEN {
                    cfg.shared_secret = rotated_secret;
                }
                Ok(())
            })
            .map_err(|err| format!("revoked in memory, but failed to persist to cluster.toml: {err}"))?;
        }
        if removed && touched_tb && !disable_side_effects {
            if local_ram_export_gib() > 0 {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-cluster: revoked Thunderbolt peer {trimmed:?} while RAM export is active — run `neodesk cluster ram-pool unexport` if it targeted this peer."
                );
            }
            if local_build_pool_status().is_some() {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-cluster: revoked Thunderbolt peer {trimmed:?} while build pool is active — run `neodesk cluster build-pool down` to rotate sccache-dist JWT keys."
                );
            }
        }
        Ok(removed)
    }

    /// Immediately revoke a peer (by IP, `ip:port`, `node_id`, or unambiguous hostname) in live daemon memory.
    #[must_use]
    pub fn revoke_peer(&self, target: &str) -> bool {
        self.revoke_peer_detailed(target).unwrap_or(false)
    }

    /// Remove `target` (IP, `ip:port`, or `node_id`) and any linked `(ip, node_id)` revocation record
    /// from live daemon memory and persist atomically to `cluster.toml` so the peer can rejoin cleanly.
    #[must_use]
    pub fn unrevoke_peer(&self, target: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return false;
        }
        let host = strip_endpoint_port(trimmed);
        let mut ids_to_clear: Vec<String> = vec![trimmed.to_owned()];
        if host != trimmed {
            ids_to_clear.push(host.to_owned());
        }
        guard.revoked_peer_records.retain(|rec| {
            let matched = rec.ip.as_deref().is_some_and(|ip| ip == trimmed || ip == host)
                || rec.node_id.as_deref().is_some_and(|nid| nid == trimmed);
            if matched {
                if let Some(ref ip) = rec.ip {
                    ids_to_clear.push(ip.clone());
                }
                if let Some(ref nid) = rec.node_id {
                    ids_to_clear.push(nid.clone());
                }
            }
            !matched
        });
        let before = guard.revoked_peers.len();
        guard.revoked_peers.retain(|r| !ids_to_clear.iter().any(|c| c == r));
        let removed_mem = guard.revoked_peers.len() < before;
        let cfg_path = guard.config_path.clone();
        drop(guard);

        let mut removed_disk = false;
        if let Some(path) = cfg_path {
            let _ = ClusterConfig::update(&path, |cfg| {
                for id in &ids_to_clear {
                    if cfg.unrevoke_peer(id) {
                        removed_disk = true;
                    }
                }
                Ok(())
            });
        }
        removed_mem || removed_disk
    }

    /// Snapshot all Thunderbolt peers auto-discovered via UDP beacons on `nd-cluster0`.
    #[must_use]
    pub fn discovered_tb_peers(&self) -> Vec<DiscoveredPeer> {
        self.inner.lock().map_or_else(|_| Vec::new(), |g| g.discovered_tb_peers.clone())
    }

    /// Return the current active cluster secret (reflecting any legacy rotation updates).
    #[must_use]
    pub fn shared_secret(&self) -> String {
        self.inner.lock().map_or_else(|_| String::new(), |g| g.shared_secret.clone())
    }
}

/// Canonical `0600` local Unix control socket path under `$XDG_RUNTIME_DIR/neodesk-cluster/daemon.sock`.
#[must_use]
pub fn daemon_control_socket_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).map(|d| d.join("neodesk-cluster/daemon.sock"))
}

fn send_local_daemon_control(cmd: &LocalDaemonControl, sock_override: Option<&Path>) -> bool {
    let sock_path = match sock_override {
        Some(p) => p.to_path_buf(),
        None => match daemon_control_socket_path() {
            Some(p) => p,
            None => return false,
        },
    };
    let Ok(mut stream) = UnixStream::connect(&sock_path) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let Ok(line) = serde_json::to_string(cmd) else {
        return false;
    };
    if writeln!(stream, "{line}").is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reader = BufReader::new(stream);
    let Ok(resp) = read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(resp.trim()) else {
        return false;
    };
    if parsed.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return false;
    }
    match cmd {
        LocalDaemonControl::ReloadConfig => true,
        LocalDaemonControl::RevokePeer { .. } => {
            parsed.get("revoked").and_then(serde_json::Value::as_bool).unwrap_or(false)
        }
        LocalDaemonControl::UnrevokePeer { .. } => {
            parsed.get("unrevoked").and_then(serde_json::Value::as_bool).unwrap_or(false)
        }
    }
}

/// Signal any locally running NeoDesk Cluster daemon to reload `cluster.toml` immediately.
#[must_use]
pub fn notify_daemon_reload(sock_override: Option<&Path>) -> bool {
    send_local_daemon_control(&LocalDaemonControl::ReloadConfig, sock_override)
}

/// Signal any locally running NeoDesk Cluster daemon to immediately evict and revoke `target`.
#[must_use]
pub fn notify_daemon_revoke(target: &str, sock_override: Option<&Path>) -> bool {
    send_local_daemon_control(&LocalDaemonControl::RevokePeer { target: target.to_owned() }, sock_override)
}

/// Signal any locally running NeoDesk Cluster daemon to remove `target` from `revoked_peers`.
#[must_use]
pub fn notify_daemon_unrevoke(target: &str, sock_override: Option<&Path>) -> bool {
    send_local_daemon_control(&LocalDaemonControl::UnrevokePeer { target: target.to_owned() }, sock_override)
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: u64) -> Result<String, String> {
    let mut line = String::new();
    let limit = max_bytes.saturating_add(1);
    let n = reader.take(limit).read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("unexpected EOF reading RPC line".to_owned());
    }
    let read_u64 = u64::try_from(n).unwrap_or(u64::MAX);
    if read_u64 > max_bytes || (!line.ends_with('\n') && read_u64 == limit) {
        return Err(format!("RPC header line exceeds {max_bytes} byte limit"));
    }
    Ok(line)
}

/// Read one newline-delimited RPC line from a TCP `BufReader` under a STRICT total wall-clock
/// `deadline` AND a `max_bytes` cap. Before every blocking refill, recomputes remaining time
/// `rem = deadline.saturating_duration_since(Instant::now())` and calls `set_read_timeout(Some(rem))`,
/// defeating Slowloris drip-feed attacks (e.g. 1 byte every 2 seconds) while preserving any buffered
/// trailing payload bytes in `reader`.
pub(crate) fn read_bounded_line_with_deadline(
    reader: &mut BufReader<TcpStream>,
    max_bytes: u64,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let max_usize = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let mut buf: Vec<u8> = Vec::with_capacity(256);

    loop {
        if reader.buffer().is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "RPC header read deadline exceeded").to_string()
                );
            }
            let sock_timeout = rem.max(Duration::from_micros(100));
            reader.get_ref().set_read_timeout(Some(sock_timeout)).map_err(|e| e.to_string())?;
        }

        let available = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.to_string()),
        };
        if available.is_empty() {
            if buf.is_empty() {
                return Err("unexpected EOF reading RPC line".to_owned());
            }
            break;
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = nl_pos + 1;
            if buf.len().saturating_add(take_len) > max_usize {
                reader.consume(take_len);
                return Err(format!("RPC header line exceeds {max_bytes} byte limit"));
            }
            buf.extend_from_slice(&available[..take_len]);
            reader.consume(take_len);
            return String::from_utf8(buf).map_err(|e| format!("invalid UTF-8 in RPC line: {e}"));
        }

        let avail_len = available.len();
        if buf.len().saturating_add(avail_len) > max_usize {
            return Err(format!("RPC header line exceeds {max_bytes} byte limit"));
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);

        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            return Err(
                std::io::Error::new(std::io::ErrorKind::TimedOut, "RPC header read deadline exceeded").to_string()
            );
        }
    }

    if buf.len() > max_usize {
        return Err(format!("RPC header line exceeds {max_bytes} byte limit"));
    }
    String::from_utf8(buf).map_err(|e| format!("invalid UTF-8 in RPC line: {e}"))
}

/// Result summary of one distributed cluster media encode job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistributedEncodeReport {
    /// Input file path.
    pub input: String,
    /// Output file path.
    pub output: String,
    /// Number of parallel chunks dispatched.
    pub chunks: usize,
    /// Total wall-clock encode + concat time in milliseconds.
    pub total_ms: u64,
    /// Per-chunk worker attribution (`"(chunk 0 -> node-a, 142 ms)"`).
    pub chunk_workers: Vec<(usize, String, u64)>,
}

/// Probe a remote (or loopback) NeoDesk Cluster worker node and measure real round-trip latency.
///
/// Authenticates using a per-request replay-protected timestamped nonce MAC (never transmits the secret).
///
/// # Errors
/// Returns an error if connection, authentication, LAN pairing enforcement, or deserialization fails.
pub fn probe_peer(endpoint: &str, secret: &str, timeout: Duration) -> Result<ClusterNodeInfo, String> {
    let addr = resolve_socket_addr(endpoint)?;
    let started = Instant::now();
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let auth = RpcAuth::sign(secret, "ping", "")?;
    let req = RpcRequest::Ping { auth };
    let line = serde_json::to_string(&req).map_err(|err| format!("encode ping: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("send ping: {err}"))?;
    stream.flush().map_err(|err| format!("flush ping: {err}"))?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read pong: {err}"))?;
    let rtt_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|err| format!("parse pong: {err}"))? {
        RpcResponse::Pong { mut node } => {
            node.address = canonical_ip_str(addr.ip());
            node.control_port = addr.port();
            node.rtt_us = rtt_us;
            node.transport = ClusterTransport::from_address(&node.address);
            node.paired = true;
            Ok(node)
        }
        RpcResponse::Error { message } => Err(format!("peer {endpoint} refused: {message}")),
        _ => Err(format!("unexpected response from {endpoint}")),
    }
}

/// Perform a read-only discovery check against a LAN or Thunderbolt endpoint (`Available to Pair`).
///
/// Never authenticates or joins compute/RAM/compile/LLM pools; returns non-sensitive identity only.
///
/// # Errors
/// Returns an error if the peer is unreachable or returns an invalid reply.
pub fn probe_available_peer(endpoint: &str, timeout: Duration) -> Result<DiscoveredPeer, String> {
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let line = serde_json::to_string(&RpcRequest::Discover).map_err(|err| format!("encode discover: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("send discover: {err}"))?;
    stream.flush().map_err(|err| format!("flush discover: {err}"))?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read discover: {err}"))?;
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|err| format!("parse discover: {err}"))? {
        RpcResponse::Available { hostname, control_port, paired, .. } => {
            let ip = canonical_ip_str(addr.ip());
            let transport = ClusterTransport::from_address(&ip);
            let status_label = if paired {
                match transport {
                    ClusterTransport::Thunderbolt => "Trusted Thunderbolt",
                    ClusterTransport::Ethernet => "Paired LAN",
                }
            } else {
                "Available to Pair"
            };
            Ok(DiscoveredPeer {
                hostname,
                address: ip,
                control_port,
                transport,
                paired,
                status_label: status_label.to_owned(),
                node_id: None,
            })
        }
        RpcResponse::Error { message } => Err(format!("peer {endpoint} refused: {message}")),
        _ => Err(format!("unexpected discover response from {endpoint}")),
    }
}

/// Explicitly pair with a wired Ethernet / Wi-Fi LAN peer using pure-Rust RFC 7748 Curve25519
/// **SPEKE PAKE** (`PairChallenge` -> `PairComplete`).
///
/// Testing any candidate 6-digit code offline against the wire transcript requires solving
/// Curve25519 CDH; neither the 6-digit code nor the derived 256-bit `peer_token` crosses the wire.
///
/// # Errors
/// Returns an error if the 6-digit code is malformed, expired, burned, wrong, Curve25519 produces
/// an all-zero shared secret, mutual authentication fails, or the peer is unreachable.
pub fn pair_with_lan_peer(
    endpoint: &str,
    code: &str,
    local_control_port: u16,
    timeout: Duration,
) -> Result<PairedLanPeer, String> {
    let clean_code = code.trim();
    if clean_code.len() != 6 || !clean_code.bytes().all(|b| b.is_ascii_digit()) {
        return Err("pairing code must be exactly 6 numeric digits (000000-999999)".to_owned());
    }
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let local_ip_str = canonical_ip_str(stream.local_addr().map_err(|e| format!("local_addr: {e}"))?.ip());
    let host_ip_str = canonical_ip_str(stream.peer_addr().map_err(|e| format!("peer_addr: {e}"))?.ip());

    let mut reader = BufReader::new(stream.try_clone().map_err(|e| format!("clone stream: {e}"))?);

    // Step 1: Request a fresh 256-bit server_nonce + ephemeral Curve25519 SPEKE S_pub = s*B.
    let chall_line =
        serde_json::to_string(&RpcRequest::PairChallenge).map_err(|err| format!("encode pair challenge: {err}"))?;
    writeln!(stream, "{chall_line}").map_err(|err| format!("send pair challenge: {err}"))?;
    stream.flush().map_err(|err| format!("flush pair challenge: {err}"))?;

    let chall_resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read pair challenge: {err}"))?;
    let (server_nonce, server_pub_bytes, server_pub_hex) =
        match serde_json::from_str::<RpcResponse>(chall_resp_line.trim())
            .map_err(|err| format!("parse pair challenge: {err}"))?
        {
            RpcResponse::PairChallenge { server_nonce, server_pub }
                if server_nonce.len() >= 32 && server_nonce.len() <= 128 =>
            {
                let Some(pub_bytes) = hex_decode_32(&server_pub) else {
                    return Err(format!("peer {endpoint} sent malformed Curve25519 server_pub"));
                };
                if is_all_zero_key(&pub_bytes) {
                    return Err(format!("peer {endpoint} sent invalid all-zero Curve25519 server_pub"));
                }
                (server_nonce, pub_bytes, hex_encode(&pub_bytes))
            }
            RpcResponse::Error { message } => return Err(format!("pairing refused by {endpoint}: {message}")),
            _ => return Err(format!("unexpected pairing challenge response from {endpoint}")),
        };

    // Step 2: Derive SPEKE base point B = 8*H(code, host_ip, peer_ip), pick fresh scalar c, compute
    // C_pub = c*B and shared K = c*S_pub (rejecting all-zero K), and prove knowledge via HMAC.
    let base = speke_base_point(clean_code, &host_ip_str, &local_ip_str);
    let mut client_scalar = [0_u8; 32];
    fill_random_bytes(&mut client_scalar)?;
    let client_pub_bytes = x25519_scalar_mul(client_scalar, base);
    if is_all_zero_key(&client_pub_bytes) {
        return Err("failed to generate non-zero Curve25519 ephemeral public key".to_owned());
    }
    let shared_k = x25519_scalar_mul(client_scalar, server_pub_bytes);
    if is_all_zero_key(&shared_k) {
        return Err(format!("peer {endpoint} produced invalid all-zero Curve25519 shared secret"));
    }

    let client_nonce = try_generate_hex_nonce(32)?;
    let client_pub_hex = hex_encode(&client_pub_bytes);
    let (peer_token, client_proof, expected_server_proof) = speke_derive_keys(
        &shared_k,
        &server_pub_hex,
        &client_pub_hex,
        &server_nonce,
        &client_nonce,
        &host_ip_str,
        &local_ip_str,
    );

    let complete_req = RpcRequest::PairComplete {
        server_nonce,
        client_nonce,
        client_pub: client_pub_hex,
        client_proof,
        requester_hostname: local_hostname(),
        requester_control_port: local_control_port,
    };
    let complete_line = serde_json::to_string(&complete_req).map_err(|err| format!("encode pair complete: {err}"))?;
    writeln!(stream, "{complete_line}").map_err(|err| format!("send pair complete: {err}"))?;
    stream.flush().map_err(|err| format!("flush pair complete: {err}"))?;

    let resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read pair response: {err}"))?;
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|err| format!("parse pair response: {err}"))? {
        RpcResponse::PairApproved { hostname, control_port, server_proof, .. } => {
            if !constant_time_eq(&server_proof, &expected_server_proof) {
                return Err(format!("peer {endpoint} failed mutual SPEKE PAKE authentication"));
            }
            Ok(PairedLanPeer { address: host_ip_str, control_port, hostname, peer_token, paired_unix: unix_now_secs() })
        }
        RpcResponse::Error { message } => Err(format!("pairing refused by {endpoint}: {message}")),
        _ => Err(format!("unexpected pairing response from {endpoint}")),
    }
}

/// Request physical Thunderbolt cable onboarding from a Coordinator strictly over `10.240.x.y` TCP.
///
/// # Errors
/// Returns an error if `coordinator_endpoint` is not a `10.240.x.y` address or the Coordinator refuses.
pub fn bootstrap_thunderbolt_worker(
    coordinator_endpoint: &str,
    local_control_port: u16,
    timeout: Duration,
) -> Result<ThunderboltBootstrapResult, String> {
    bootstrap_thunderbolt_worker_with_auth(coordinator_endpoint, local_control_port, None, timeout)
}

/// Request physical Thunderbolt cable onboarding or authenticated IP migration from a Coordinator
/// strictly over `10.240.x.y` TCP, attaching replay-protected `RpcAuth` when `existing_peer_token`
/// is supplied.
///
/// # Errors
/// Returns an error if `coordinator_endpoint` is not a `10.240.x.y` address, auth signing fails,
/// or the Coordinator refuses.
pub fn bootstrap_thunderbolt_worker_with_auth(
    coordinator_endpoint: &str,
    local_control_port: u16,
    existing_peer_token: Option<&str>,
    timeout: Duration,
) -> Result<ThunderboltBootstrapResult, String> {
    let addr = resolve_socket_addr(coordinator_endpoint)?;
    if !is_tb_fabric_ip(addr.ip()) {
        return Err(format!(
            "refusing ThunderboltBootstrap to non-fabric address {} (must be 10.240.<1..254>.<1..254>)",
            addr.ip()
        ));
    }
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {coordinator_endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let node_id = local_node_id();
    let auth = match existing_peer_token {
        Some(tok) if tok.len() >= MIN_SECRET_LEN => {
            let local_ip = stream
                .local_addr()
                .map(|a| canonical_ip(a.ip()).to_string())
                .map_err(|err| format!("read local socket addr: {err}"))?;
            let canonical = thunderbolt_bootstrap_canonical_body(&node_id, &local_ip);
            Some(RpcAuth::sign(tok, "thunderbolt-bootstrap", &canonical)?)
        }
        Some(_) => return Err("existing Thunderbolt peer_token is too short for authenticated bootstrap".to_owned()),
        None => None,
    };

    let req = RpcRequest::ThunderboltBootstrap {
        worker_hostname: local_hostname(),
        worker_control_port: local_control_port,
        worker_node_id: node_id,
        worker_nvme_hostnqn: local_nvme_hostnqn(),
        auth,
    };
    let line = serde_json::to_string(&req).map_err(|err| format!("encode thunderbolt bootstrap: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("send thunderbolt bootstrap: {err}"))?;
    stream.flush().map_err(|err| format!("flush thunderbolt bootstrap: {err}"))?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read thunderbolt bootstrap: {err}"))?;
    match serde_json::from_str::<RpcResponse>(resp_line.trim())
        .map_err(|err| format!("parse thunderbolt bootstrap: {err}"))?
    {
        RpcResponse::ThunderboltBootstrapped {
            hostname,
            cluster_name,
            peer_token,
            coordinator_node_id,
            control_port,
            coordinator_nvme_hostnqn,
        } => {
            if peer_token.len() < MIN_SECRET_LEN {
                return Err("coordinator returned an invalid per-peer token".to_owned());
            }
            Ok(ThunderboltBootstrapResult {
                hostname,
                cluster_name,
                peer_token,
                coordinator_node_id,
                control_port,
                coordinator_nvme_hostnqn,
            })
        }
        RpcResponse::Error { message } => Err(format!("coordinator refused thunderbolt bootstrap: {message}")),
        _ => Err(format!("unexpected thunderbolt bootstrap response from {coordinator_endpoint}")),
    }
}

/// Request signed `sccache-dist` worker credentials from an authenticated coordinator over TCP RPC.
///
/// # Errors
/// Returns an error if `worker_ip` is not in `10.240.x.y`, authentication fails, or the coordinator
/// does not have an active build pool scheduler.
pub fn request_build_pool_join(
    coordinator_endpoint: &str,
    secret: &str,
    worker_ip: &str,
    timeout: Duration,
) -> Result<BuildPoolCredentials, String> {
    if !is_valid_cluster_ip(worker_ip) {
        return Err(format!("worker_ip {worker_ip:?} must be inside 10.240.<1..254>.<1..254>"));
    }
    let addr = resolve_socket_addr(coordinator_endpoint)?;
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {coordinator_endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let auth = RpcAuth::sign(secret, "build-pool-join", worker_ip)?;
    let req = RpcRequest::BuildPoolJoin { auth, worker_ip: worker_ip.to_owned() };
    let line = serde_json::to_string(&req).map_err(|err| format!("encode build join: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("send build join: {err}"))?;
    stream.flush().map_err(|err| format!("flush build join: {err}"))?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)
        .map_err(|err| format!("read build join: {err}"))?;
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|err| format!("parse build join: {err}"))? {
        RpcResponse::BuildPoolCredentials { scheduler_url, client_token, server_jwt_token } => {
            Ok(BuildPoolCredentials { scheduler_url, client_token, server_jwt_token })
        }
        RpcResponse::Error { message } => Err(format!("coordinator refused build join: {message}")),
        _ => Err(format!("unexpected build join response from {coordinator_endpoint}")),
    }
}

/// Broadcast an authenticated UDP discovery beacon on `nd-cluster0` (`10.240.255.255:44711`) and
/// collect any Thunderbolt peers that respond within `timeout`.
#[must_use]
pub fn discover_thunderbolt_peers(cfg: &ClusterConfig, timeout: Duration) -> Vec<DiscoveredPeer> {
    let Some(local_str) = cluster_fabric_ipv4() else {
        return Vec::new();
    };
    let Ok(local_ip) = local_str.parse::<Ipv4Addr>() else {
        return Vec::new();
    };
    if !is_valid_cluster_ip(&local_str) {
        return Vec::new();
    }
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 240, 255, 255)), DEFAULT_DISCOVERY_PORT);
    discover_thunderbolt_peers_on(local_ip, target, cfg, timeout).unwrap_or_default()
}

/// Send an authenticated UDP discovery beacon from `local_ip` to `target_addr` and collect valid
/// `10.240.x.y` replies authenticated strictly against our local `cfg.shared_secret` until `timeout` elapses.
///
/// # Errors
/// Returns an error if the UDP socket cannot bind, sign, or send.
pub fn discover_thunderbolt_peers_on(
    local_ip: Ipv4Addr,
    target_addr: SocketAddr,
    cfg: &ClusterConfig,
    timeout: Duration,
) -> Result<Vec<DiscoveredPeer>, String> {
    let sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(local_ip), 0))
        .map_err(|err| format!("bind udp discovery socket on {local_ip}: {err}"))?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(120)));

    let fabric_ip = if is_valid_cluster_ip(&local_ip.to_string()) {
        local_ip.to_string()
    } else {
        local_fabric_cidr().split('/').next().unwrap_or("10.240.1.2").to_owned()
    };
    let beacon = ThunderboltBeacon::build(
        "announce",
        &fabric_ip,
        cfg.control_port,
        cfg.role,
        &cfg.cluster_name,
        &cfg.shared_secret,
    )?;
    let payload = serde_json::to_vec(&beacon).map_err(|err| format!("encode beacon: {err}"))?;
    sock.send_to(&payload, target_addr).map_err(|err| format!("send beacon to {target_addr}: {err}"))?;

    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    let mut seen_nonces = SeenNonceCache::default();
    let mut buf = [0_u8; MAX_BEACON_BYTES];
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((len, src)) => {
                let src_ip = canonical_ip(src.ip());
                let src_allowed = src_ip.is_loopback() || is_tb_fabric_ip(src_ip);
                if !src_allowed {
                    continue;
                }
                let Ok(reply) = serde_json::from_slice::<ThunderboltBeacon>(&buf[..len]) else {
                    continue;
                };
                if reply.fabric_ip == fabric_ip
                    || !is_valid_cluster_ip(&reply.fabric_ip)
                    || is_identity_revoked(&cfg.revoked_peers, &reply.fabric_ip, &reply.node_id)
                {
                    continue;
                }
                if !src_ip.is_loopback() && reply.fabric_ip != src_ip.to_string() {
                    continue;
                }
                let now = unix_now_secs();
                // NEVER trust a secret carried in the reply — validate strictly against our per-peer token or shared_secret!
                let expected_secret = cfg
                    .trusted_tb_peer_for(&reply.fabric_ip)
                    .map_or(cfg.shared_secret.as_str(), |tb| tb.peer_token.as_str());
                if !reply.verify_auth_tag_at(expected_secret, now) {
                    continue;
                }
                if !seen_nonces.check_and_insert(&reply.nonce, now, NONCE_CACHE_TTL_SECS, MAX_SEEN_BEACON_NONCES) {
                    continue;
                }
                if !found.iter().any(|p: &DiscoveredPeer| p.address == reply.fabric_ip) {
                    found.push(DiscoveredPeer {
                        hostname: sanitize_hostname(&reply.hostname),
                        address: reply.fabric_ip,
                        control_port: reply.control_port,
                        transport: ClusterTransport::Thunderbolt,
                        paired: true,
                        status_label: "Trusted Thunderbolt".to_owned(),
                        node_id: is_valid_node_id(&reply.node_id).then_some(reply.node_id),
                    });
                }
            }
            Err(err) if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    Ok(found)
}

/// Run an authenticated NeoDesk Cluster worker daemon until `stop` becomes `true`.
///
/// Handles concurrent `Ping` telemetry probes, `Discover` read-only checks, 2-step zero-plaintext
/// LAN pairing (`PairChallenge` / `PairComplete`), physical `ThunderboltBootstrap`, `BuildPoolJoin`,
/// and parallel `EncodeChunk` transcoding, while bounding line sizes (`64 KiB`) and concurrency (`32`).
///
/// # Errors
/// Returns an error if the TCP listener cannot bind.
pub fn run_worker_daemon(
    bind_addr: &str,
    control_port: u16,
    llm_rpc_port: Option<u16>,
    secret: &str,
    stop: &AtomicBool,
) -> Result<(), String> {
    let cfg = ClusterConfig {
        role: ClusterRole::Worker,
        shared_secret: secret.to_owned(),
        control_port,
        llm_rpc_port: llm_rpc_port.unwrap_or(DEFAULT_LLM_RPC_PORT),
        ..ClusterConfig::default()
    };
    let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
    run_worker_daemon_with_state(bind_addr, control_port, llm_rpc_port, &state, stop)
}

/// Run an authenticated NeoDesk Cluster daemon backed by live mutable `ClusterRuntimeState`.
///
/// # Errors
/// Returns an error if the TCP listener cannot bind.
pub fn run_worker_daemon_with_state(
    bind_addr: &str,
    control_port: u16,
    llm_rpc_port: Option<u16>,
    state: &Arc<ClusterRuntimeState>,
    stop: &AtomicBool,
) -> Result<(), String> {
    run_worker_daemon_with_notify(bind_addr, control_port, llm_rpc_port, state, stop, None)
}

struct ConnTracker {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

struct ActiveConnGuard {
    tracker: Arc<Mutex<ConnTracker>>,
    ip: IpAddr,
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.tracker.lock() {
            g.total = g.total.saturating_sub(1);
            if let Some(count) = g.per_ip.get_mut(&self.ip) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    g.per_ip.remove(&self.ip);
                }
            }
        }
    }
}

fn try_acquire_conn_slot(tracker: &Arc<Mutex<ConnTracker>>, ip: IpAddr) -> Result<ActiveConnGuard, &'static str> {
    let Ok(mut g) = tracker.lock() else {
        return Err("cluster daemon connection tracker poisoned");
    };
    if g.total >= MAX_CONCURRENT_RPC_THREADS {
        return Err("cluster daemon busy: too many concurrent connections");
    }
    let ip_count = g.per_ip.get(&ip).copied().unwrap_or(0);
    if ip_count >= MAX_CONNS_PER_IP {
        return Err("too many concurrent connections from this IP");
    }
    g.total += 1;
    g.per_ip.insert(ip, ip_count + 1);
    Ok(ActiveConnGuard { tracker: Arc::clone(tracker), ip })
}

fn spawn_llm_rpc_server(requested_bind: &str, fabric_ipv4: Option<&str>, port: u16) -> Option<Child> {
    // BLOCKER B5: NEVER bind unauthenticated ggml-rpc-server to 0.0.0.0 or LAN!
    let safe_bind = safe_llm_rpc_bind_addr(requested_bind, fabric_ipv4)?;
    let bin = ["/usr/bin/ggml-rpc-server", "/usr/bin/rpc-server", "/usr/bin/llama-rpc-server"]
        .into_iter()
        .find(|p| Path::new(p).is_file())?;
    let gpu_devs = crate::cluster_llm::detect_llama_gpu_devices();
    let (_, cpu_cores) = read_cpu_info();
    let args = crate::cluster_llm::build_ggml_rpc_server_args(&safe_bind, port, &gpu_devs, cpu_cores);
    Command::new(bin)
        .args(&args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn bind_local_control_socket(path: &Path) -> Option<UnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok()?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    let listener = UnixListener::bind(path).ok()?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    let _ = listener.set_nonblocking(true);
    Some(listener)
}

fn handle_local_control_conn(mut stream: UnixStream, state: &ClusterRuntimeState) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let Ok(cloned) = stream.try_clone() else { return };
    let mut reader = BufReader::new(cloned);
    let Ok(line) = read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES) else { return };
    let Ok(cmd) = serde_json::from_str::<LocalDaemonControl>(line.trim()) else {
        let _ = writeln!(stream, r#"{{"ok":false,"error":"invalid control command"}}"#);
        return;
    };
    let reply = match cmd {
        LocalDaemonControl::ReloadConfig => match state.reload_from_disk() {
            Ok(()) => r#"{"ok":true}"#.to_owned(),
            Err(err) => serde_json::json!({ "ok": false, "error": err }).to_string(),
        },
        LocalDaemonControl::RevokePeer { target } => match state.revoke_peer_detailed(&target) {
            Ok(revoked) => serde_json::json!({ "ok": true, "revoked": revoked }).to_string(),
            Err(err) => serde_json::json!({ "ok": false, "error": err }).to_string(),
        },
        LocalDaemonControl::UnrevokePeer { target } => {
            let unrevoked = state.unrevoke_peer(&target);
            serde_json::json!({ "ok": true, "unrevoked": unrevoked }).to_string()
        }
    };
    let _ = writeln!(stream, "{reply}");
    let _ = stream.flush();
}

/// Run an authenticated NeoDesk Cluster daemon backed by live mutable `ClusterRuntimeState`,
/// notifying `on_bound` immediately with the real bind `SocketAddr` or bind error.
///
/// # Errors
/// Returns an error if the TCP listener cannot bind.
#[allow(clippy::too_many_lines)] // coordinates TCP RPC listener, safe llm rpc-server, TB UDP discovery, Unix control socket & AC inhibitor
pub fn run_worker_daemon_with_notify(
    bind_addr: &str,
    control_port: u16,
    llm_rpc_port: Option<u16>,
    state: &Arc<ClusterRuntimeState>,
    stop: &AtomicBool,
    on_bound: Option<Sender<Result<SocketAddr, String>>>,
) -> Result<(), String> {
    let (listener, local_addr) = match TcpListener::bind((bind_addr, control_port)) {
        Ok(l) => {
            let local_addr = l.local_addr().map_err(|err| format!("local_addr: {err}"))?;
            (l, local_addr)
        }
        Err(err) => {
            let msg = format!("bind {bind_addr}:{control_port}: {err}");
            if let Some(tx) = on_bound {
                let _ = tx.send(Err(msg.clone()));
            }
            return Err(msg);
        }
    };
    let bound_port = local_addr.port();
    listener.set_nonblocking(true).map_err(|err| format!("set_nonblocking: {err}"))?;

    // Optional local-only 0600 Unix control socket for instant CLI/UI ReloadConfig & RevokePeer.
    let control_sock_path = state.inner.lock().ok().and_then(|g| g.control_socket_path.clone());
    let unix_listener = control_sock_path.as_deref().and_then(bind_local_control_socket);
    // Only now: who hears this may use either socket at once (#483).
    if let Some(tx) = on_bound {
        let _ = tx.send(Ok(local_addr));
    }

    let disable_side_effects = state.inner.lock().is_ok_and(|g| g.disable_external_side_effects);
    let fabric_ipv4 = if disable_side_effects { None } else { cluster_fabric_ipv4() };
    // BLOCKER B5: strictly spawn ggml-rpc-server ONLY on verified nd-cluster0 10.240.x.y (or 127.0.0.1 test mode).
    let mut rpc_child = llm_rpc_port.and_then(|port| spawn_llm_rpc_server(bind_addr, fabric_ipv4.as_deref(), port));
    let live_rpc_port = Arc::new(AtomicU16::new(if rpc_child.is_some() { llm_rpc_port.unwrap_or(0) } else { 0 }));

    // Start authenticated Thunderbolt UDP discovery strictly on nd-cluster0 (`10.240.0.0/16:44711`).
    // Never bind UDP :44711 to 0.0.0.0 or LAN even when TCP control listens on 0.0.0.0!
    let tb_discovery_ip: Option<Ipv4Addr> = if disable_side_effects {
        None
    } else if is_valid_cluster_ip(bind_addr) {
        bind_addr.parse::<Ipv4Addr>().ok()
    } else if bind_addr == "0.0.0.0" {
        fabric_ipv4.as_deref().filter(|ip| is_valid_cluster_ip(ip)).and_then(|ip| ip.parse::<Ipv4Addr>().ok())
    } else {
        None
    };
    let discovery_stop = Arc::new(AtomicBool::new(false));
    let discovery_handle = tb_discovery_ip.map(|local_ip| {
        let st = Arc::clone(state);
        let dstop = Arc::clone(&discovery_stop);
        std::thread::spawn(move || {
            run_thunderbolt_discovery_loop(local_ip, bound_port, DEFAULT_DISCOVERY_PORT, &st, &dstop);
        })
    });

    // Inhibit AC auto-sleep (`systemd-inhibit --what=sleep:idle`) while running on AC power
    // (never spawned for loopback-only or test bindings so unit tests never touch host logind).
    let is_loopback_bind =
        disable_side_effects || bind_addr == "127.0.0.1" || bind_addr == "::1" || bind_addr == "localhost";
    // H1: On non-loopback startup, open TCP :44710 on the LAN zone best-effort if paired LAN peers
    // or an active pairing offer already exist.
    if !is_loopback_bind && !is_valid_cluster_ip(bind_addr) {
        let has_lan_need = state.inner.lock().is_ok_and(|mut g| {
            sync_pairing_offer_from_disk(&mut g, unix_now_secs());
            !g.paired_lan_peers.is_empty() || g.active_pairing_offer.is_some()
        });
        if has_lan_need {
            open_lan_port_best_effort();
        }
    }
    let mut sleep_inhibitor = if !is_loopback_bind && is_on_ac_power() { AcSleepInhibitor::acquire() } else { None };
    let mut last_ac_check = Instant::now();
    let conn_tracker = Arc::new(Mutex::new(ConnTracker { total: 0, per_ip: HashMap::new() }));

    while !stop.load(Ordering::Relaxed) {
        if last_ac_check.elapsed() >= Duration::from_secs(5) {
            last_ac_check = Instant::now();
            let _ = state.llm_manager.reap_if_idle();
            // M9: monitor ggml-rpc-server liveness so Ping never advertises a dead RPC port.
            if let Some(child) = rpc_child.as_mut()
                && child.try_wait().ok().flatten().is_some()
            {
                rpc_child = None;
                live_rpc_port.store(0, Ordering::Release);
            }
            if !is_loopback_bind {
                let on_ac = is_on_ac_power();
                if on_ac && sleep_inhibitor.is_none() {
                    sleep_inhibitor = AcSleepInhibitor::acquire();
                } else if !on_ac && sleep_inhibitor.is_some() {
                    sleep_inhibitor = None;
                }
            }
        }
        if let Some(ref ulistener) = unix_listener {
            while let Ok((ustream, _)) = ulistener.accept() {
                handle_local_control_conn(ustream, state);
            }
        }
        match listener.accept() {
            Ok((mut stream, peer)) => {
                // M8: cap BOTH total concurrent RPC threads (max 32) AND per-source-IP connections
                // (MAX_CONNS_PER_IP = 4) so silent sockets from one host can never starve other peers.
                let peer_ip = canonical_ip(peer.ip());
                let conn_guard = match try_acquire_conn_slot(&conn_tracker, peer_ip) {
                    Ok(g) => g,
                    Err(msg) => {
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                        let _ = send_error(&mut stream, msg);
                        continue;
                    }
                };
                let st = Arc::clone(state);
                let rpc_port_now = match live_rpc_port.load(Ordering::Acquire) {
                    0 => None,
                    p => Some(p),
                };
                std::thread::spawn(move || {
                    let _guard = conn_guard;
                    let _ = handle_worker_conn(stream, peer_ip, &st, bound_port, rpc_port_now);
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err)
                if matches!(err.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted) => {}
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    drop(sleep_inhibitor);
    state.llm_manager.shutdown_all();
    drop(unix_listener);
    if let Some(ref sock_path) = control_sock_path {
        let _ = fs::remove_file(sock_path);
    }
    discovery_stop.store(true, Ordering::Relaxed);
    if let Some(handle) = discovery_handle {
        let _ = handle.join();
    }
    if let Some(child) = rpc_child.as_mut() {
        crate::cluster_llm::kill_and_reap_child(child);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BeaconOutcome {
    Reply(ThunderboltBeacon),
    BootstrapFromCoordinator { endpoint: String },
}

fn run_thunderbolt_discovery_loop(
    local_ip: Ipv4Addr,
    control_port: u16,
    discovery_port: u16,
    state: &ClusterRuntimeState,
    stop: &AtomicBool,
) {
    let Ok(unicast_sock) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(local_ip), discovery_port)) else {
        return;
    };
    let _ = unicast_sock.set_broadcast(true);
    let _ = unicast_sock.set_read_timeout(Some(Duration::from_millis(100)));

    let bcast_addr = Ipv4Addr::new(10, 240, 255, 255);
    let bcast_sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(bcast_addr), discovery_port)).ok();
    if let Some(ref s) = bcast_sock {
        let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    }

    let local_ip_str = local_ip.to_string();
    let target = SocketAddr::new(IpAddr::V4(bcast_addr), discovery_port);
    let mut last_announce = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now);
    let mut buf = [0_u8; MAX_BEACON_BYTES];

    while !stop.load(Ordering::Relaxed) {
        if last_announce.elapsed() >= Duration::from_secs(3) {
            last_announce = Instant::now();
            if let Ok(mut guard) = state.inner.lock() {
                if let Ok(beacon) = ThunderboltBeacon::build(
                    "announce",
                    &local_ip_str,
                    control_port,
                    guard.role,
                    &guard.cluster_name,
                    &guard.shared_secret,
                ) && let Ok(bytes) = serde_json::to_vec(&beacon)
                {
                    let _ = unicast_sock.send_to(&bytes, target);
                }
                // Also send per-peer authenticated unicast announces to already-trusted Thunderbolt
                // peers so workers repopulate discovered_tb_peers cleanly after daemon restarts.
                for peer in &guard.trusted_tb_peers {
                    if let Ok(peer_ip) = peer.ip.parse::<Ipv4Addr>()
                        && let Ok(beacon) = ThunderboltBeacon::build(
                            "announce",
                            &local_ip_str,
                            control_port,
                            guard.role,
                            &guard.cluster_name,
                            &peer.peer_token,
                        )
                        && let Ok(bytes) = serde_json::to_vec(&beacon)
                    {
                        let _ = unicast_sock.send_to(&bytes, SocketAddr::new(IpAddr::V4(peer_ip), discovery_port));
                    }
                }
                // Freshly plugged Thunderbolt worker with no synced peers yet sends a domain-separated
                // probe (ZERO secrets!) so a Coordinator on 10.240.x.y can advertise its TCP port for
                // verified ThunderboltBootstrap.
                if guard.role == ClusterRole::Worker
                    && guard.discovered_tb_peers.is_empty()
                    && guard.trusted_tb_peers.is_empty()
                    && let Ok(probe) = ThunderboltBeacon::build_probe(
                        "tb-probe",
                        &local_ip_str,
                        control_port,
                        guard.role,
                        &guard.cluster_name,
                    )
                    && let Ok(bytes) = serde_json::to_vec(&probe)
                    && unicast_sock.send_to(&bytes, target).is_ok()
                {
                    guard.last_tb_probe_sent = Some(Instant::now());
                }
            }
        }

        if let Some(ref bs) = bcast_sock
            && let Ok((len, src)) = bs.recv_from(&mut buf)
        {
            dispatch_beacon_outcome(&buf[..len], src, local_ip, control_port, state, &unicast_sock);
        }

        if let Ok((len, src)) = unicast_sock.recv_from(&mut buf) {
            dispatch_beacon_outcome(&buf[..len], src, local_ip, control_port, state, &unicast_sock);
        }
    }
}

fn dispatch_beacon_outcome(
    payload: &[u8],
    src: SocketAddr,
    local_ip: Ipv4Addr,
    control_port: u16,
    state: &ClusterRuntimeState,
    unicast_sock: &UdpSocket,
) {
    match process_thunderbolt_beacon_datagram(payload, src, local_ip, control_port, state) {
        Some(BeaconOutcome::Reply(reply)) => {
            if let Ok(bytes) = serde_json::to_vec(&reply) {
                let _ = unicast_sock.send_to(&bytes, src);
            }
        }
        Some(BeaconOutcome::BootstrapFromCoordinator { endpoint }) => {
            if let Ok(boot) = bootstrap_thunderbolt_worker(&endpoint, control_port, Duration::from_secs(3)) {
                let _ = apply_worker_bootstrap_result(state, &endpoint, &boot);
            }
        }
        None => {}
    }
}

/// Apply a `ThunderboltBootstrapResult` on a freshly onboarded Worker node, strictly refusing
/// revoked coordinators and NEVER overwriting an existing trusted coordinator in memory or on disk.
fn apply_worker_bootstrap_result(
    state: &ClusterRuntimeState,
    endpoint: &str,
    boot: &ThunderboltBootstrapResult,
) -> Result<(), String> {
    let coord_ip = strip_endpoint_port(endpoint).to_owned();
    if !is_valid_cluster_ip(&coord_ip) {
        return Err(format!("refusing non-cluster coordinator IP {coord_ip:?}"));
    }
    if !is_valid_node_id(boot.coordinator_node_id.trim()) {
        return Err("coordinator returned an invalid coordinator_node_id".to_owned());
    }
    let coord_node_id = boot.coordinator_node_id.trim().to_owned();
    let tb_peer = TrustedTbPeer {
        node_id: coord_node_id.clone(),
        ip: coord_ip.clone(),
        control_port: boot.control_port,
        hostname: sanitize_hostname(&boot.hostname),
        peer_token: boot.peer_token.clone(),
        nvme_hostnqn: boot.coordinator_nvme_hostnqn.clone(),
    };

    let (cfg_path, next_cluster_name) = {
        let guard = state.inner.lock().map_err(|_| "cluster state poisoned".to_owned())?;
        // Never accept a revoked coordinator or overwrite an already-trusted Thunderbolt peer!
        if is_identity_revoked(&guard.revoked_peers, &coord_ip, &coord_node_id) {
            return Err("refusing bootstrap from revoked coordinator".to_owned());
        }
        if !guard.trusted_tb_peers.is_empty()
            || guard.trusted_tb_peers.iter().any(|p| p.node_id == coord_node_id || p.ip == coord_ip)
        {
            return Err("worker already trusts a Thunderbolt coordinator — refusing overwrite".to_owned());
        }
        let name = if boot.cluster_name.trim().is_empty() {
            guard.cluster_name.clone()
        } else {
            boot.cluster_name.trim().to_owned()
        };
        (guard.config_path.clone(), name)
    };

    // Persist and validate against disk BEFORE mutating in-memory trust state so a disk check
    // refusal or write failure can never leave an untrusted coordinator active in memory!
    if let Some(path) = cfg_path {
        let disk_peer = tb_peer.clone();
        let disk_name = next_cluster_name.clone();
        ClusterConfig::update(&path, |cfg| {
            if is_identity_revoked(&cfg.revoked_peers, &coord_ip, &coord_node_id) {
                return Err("coordinator is revoked in cluster.toml".to_owned());
            }
            if !cfg.trusted_tb_peers.is_empty()
                || cfg.trusted_tb_peers.iter().any(|p| p.node_id == coord_node_id || p.ip == coord_ip)
            {
                return Err("worker already trusts a coordinator in cluster.toml".to_owned());
            }
            cfg.cluster_name = disk_name;
            cfg.add_trusted_tb_peer(disk_peer);
            Ok(())
        })?;
    }

    {
        let mut guard = state.inner.lock().map_err(|_| "cluster state poisoned".to_owned())?;
        if is_identity_revoked(&guard.revoked_peers, &coord_ip, &coord_node_id) {
            return Err("refusing bootstrap from revoked coordinator".to_owned());
        }
        if !guard.trusted_tb_peers.is_empty()
            || guard.trusted_tb_peers.iter().any(|p| p.node_id == coord_node_id || p.ip == coord_ip)
        {
            return Err("worker already trusts a Thunderbolt coordinator — refusing overwrite".to_owned());
        }
        guard.cluster_name = next_cluster_name;
        guard.last_tb_probe_sent = None;
        guard.trusted_tb_peers.push(tb_peer);
        let peer = DiscoveredPeer {
            hostname: sanitize_hostname(&boot.hostname),
            address: coord_ip,
            control_port: boot.control_port,
            transport: ClusterTransport::Thunderbolt,
            paired: true,
            status_label: "Trusted Thunderbolt".to_owned(),
            node_id: Some(coord_node_id),
        };
        if let Some(existing) = guard.discovered_tb_peers.iter_mut().find(|p| p.address == peer.address) {
            *existing = peer;
        } else {
            guard.discovered_tb_peers.push(peer);
        }
    }
    Ok(())
}

/// Process one incoming UDP discovery beacon strictly over `10.240.0.0/16` with `±30 s` freshness
/// validation, seen-nonce replay deduplication, and revocation enforcement.
///
/// NEVER transmits `shared_secret` over UDP and NEVER hands out secrets on failed auth.
fn process_thunderbolt_beacon_datagram(
    payload: &[u8],
    src: SocketAddr,
    local_ip: Ipv4Addr,
    local_control_port: u16,
    state: &ClusterRuntimeState,
) -> Option<BeaconOutcome> {
    process_thunderbolt_beacon_datagram_at(payload, src, local_ip, local_control_port, state, unix_now_secs())
}

fn process_thunderbolt_beacon_datagram_at(
    payload: &[u8],
    src: SocketAddr,
    local_ip: Ipv4Addr,
    local_control_port: u16,
    state: &ClusterRuntimeState,
    now_unix: u64,
) -> Option<BeaconOutcome> {
    let IpAddr::V4(src_v4) = canonical_ip(src.ip()) else {
        return None;
    };
    let src_str = src_v4.to_string();
    // Strictly reject any non-10.240.x.y packet so LAN/Wi-Fi traffic can never trigger auto-discovery.
    if !is_valid_cluster_ip(&src_str) || src_v4 == local_ip {
        return None;
    }
    let beacon: ThunderboltBeacon = serde_json::from_slice(payload).ok()?;
    if beacon.fabric_ip != src_str || !is_valid_cluster_ip(&beacon.fabric_ip) {
        return None;
    }

    let local_ip_str = local_ip.to_string();
    let mut guard = state.inner.lock().ok()?;

    // BLOCKER 1: Block explicitly revoked Thunderbolt peers (by IP or node_id ONLY — NEVER hostname).
    if is_identity_revoked(&guard.revoked_peers, &src_str, &beacon.node_id) {
        return None;
    }

    // H4: Seen-nonce replay deduplication across all beacon types.
    let nonce_key = format!("{src_str}|{}|{}", beacon.kind, beacon.nonce);

    // Case 1: Authenticated peer (dedicated per-peer token if onboarded, else legacy shared_secret).
    let auth_key = guard
        .trusted_tb_peers
        .iter()
        .find(|p| p.ip == src_str || (!beacon.node_id.is_empty() && p.node_id == beacon.node_id))
        .map_or_else(|| guard.shared_secret.clone(), |p| p.peer_token.clone());
    if beacon.verify_auth_tag_at(&auth_key, now_unix) {
        if !guard.seen_beacon_nonces.check_and_insert(
            &nonce_key,
            now_unix,
            NONCE_CACHE_TTL_SECS,
            MAX_SEEN_BEACON_NONCES,
        ) {
            return None;
        }
        register_discovered_tb_peer(&mut guard, &beacon);
        if beacon.kind == "announce" {
            return ThunderboltBeacon::build(
                "reply",
                &local_ip_str,
                local_control_port,
                guard.role,
                &guard.cluster_name,
                &auth_key,
            )
            .ok()
            .map(BeaconOutcome::Reply);
        }
        return None;
    }

    // Case 2 (B3 / H4): Domain-separated Thunderbolt-only unconfigured probe (ZERO secrets on UDP!).
    // Coordinator acknowledges its 10.240.x.y TCP control port so the freshly plugged worker can run
    // the strict ThunderboltBootstrap TCP RPC; NEVER hands back shared_secret on UDP or failed announce!
    if beacon.verify_probe_tag_at(now_unix) {
        if !guard.seen_beacon_nonces.check_and_insert(
            &nonce_key,
            now_unix,
            NONCE_CACHE_TTL_SECS,
            MAX_SEEN_BEACON_NONCES,
        ) {
            return None;
        }
        if beacon.kind == "tb-probe" && guard.role == ClusterRole::Coordinator && beacon.role == ClusterRole::Worker {
            return ThunderboltBeacon::build_probe(
                "tb-probe-ack",
                &local_ip_str,
                local_control_port,
                guard.role,
                &guard.cluster_name,
            )
            .ok()
            .map(BeaconOutcome::Reply);
        }
        if beacon.kind == "tb-probe-ack"
            && guard.role == ClusterRole::Worker
            && beacon.role == ClusterRole::Coordinator
            && guard.discovered_tb_peers.is_empty()
            && guard.trusted_tb_peers.is_empty()
            && guard.last_tb_probe_sent.is_some_and(|sent| sent.elapsed() <= Duration::from_secs(10))
        {
            guard.last_tb_probe_sent = None;
            return Some(BeaconOutcome::BootstrapFromCoordinator {
                endpoint: format!("{}:{}", beacon.fabric_ip, beacon.control_port),
            });
        }
    }

    None
}

fn register_discovered_tb_peer(guard: &mut RuntimeInner, beacon: &ThunderboltBeacon) {
    let peer = DiscoveredPeer {
        hostname: sanitize_hostname(&beacon.hostname),
        address: beacon.fabric_ip.clone(),
        control_port: beacon.control_port,
        transport: ClusterTransport::Thunderbolt,
        paired: true,
        status_label: "Trusted Thunderbolt".to_owned(),
        node_id: is_valid_node_id(&beacon.node_id).then(|| beacon.node_id.clone()),
    };
    let is_new_peer = if let Some(existing) = guard.discovered_tb_peers.iter_mut().find(|p| p.address == peer.address) {
        let changed = existing.control_port != peer.control_port;
        *existing = peer;
        changed
    } else {
        guard.discovered_tb_peers.push(peer);
        true
    };
    if !is_new_peer {
        return;
    }
    let endpoint = format!("{}:{}", beacon.fabric_ip, beacon.control_port);
    if let Some(cfg_path) = &guard.config_path {
        let _ = ClusterConfig::update(cfg_path, |cfg| {
            if !is_identity_revoked(&cfg.revoked_peers, &beacon.fabric_ip, &beacon.node_id)
                && !cfg.peers.contains(&endpoint)
            {
                cfg.peers.push(endpoint);
            }
            Ok(())
        });
    }
}

fn verify_state_rpc_auth(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    rpc_name: &str,
    canonical_body: &str,
    auth: &RpcAuth,
) -> RpcAuthDecision {
    verify_state_rpc_auth_with_token_at(state, peer_ip, rpc_name, canonical_body, auth, unix_now_secs()).0
}

fn verify_state_rpc_auth_with_token(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    rpc_name: &str,
    canonical_body: &str,
    auth: &RpcAuth,
) -> (RpcAuthDecision, Option<String>) {
    verify_state_rpc_auth_with_token_at(state, peer_ip, rpc_name, canonical_body, auth, unix_now_secs())
}

#[cfg(test)]
fn verify_state_rpc_auth_at(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    rpc_name: &str,
    canonical_body: &str,
    auth: &RpcAuth,
    now_unix: u64,
) -> RpcAuthDecision {
    verify_state_rpc_auth_with_token_at(state, peer_ip, rpc_name, canonical_body, auth, now_unix).0
}

fn verify_state_rpc_auth_with_token_at(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    rpc_name: &str,
    canonical_body: &str,
    auth: &RpcAuth,
    now_unix: u64,
) -> (RpcAuthDecision, Option<String>) {
    let Ok(mut guard) = state.inner.lock() else {
        return (RpcAuthDecision::Unauthorized, None);
    };
    let peer_ip = canonical_ip(peer_ip);
    let ip_str = peer_ip.to_string();

    if guard.revoked_peers.iter().any(|r| r == &ip_str) {
        return (RpcAuthDecision::Revoked, None);
    }

    let is_tb_or_local = is_tb_fabric_ip(peer_ip) || (!guard.enforce_lan_pairing_on_loopback && peer_ip.is_loopback());
    let (token, ok_decision) = if is_tb_or_local {
        if let Some(tb_peer) = guard.trusted_tb_peers.iter().find(|p| p.ip == ip_str) {
            if is_identity_revoked(&guard.revoked_peers, &tb_peer.ip, &tb_peer.node_id) {
                return (RpcAuthDecision::Revoked, None);
            }
            (tb_peer.peer_token.clone(), RpcAuthDecision::TrustedFabric)
        } else {
            (guard.shared_secret.clone(), RpcAuthDecision::TrustedFabric)
        }
    } else {
        let Some(peer) = guard.paired_lan_peers.iter().find(|p| p.address == ip_str) else {
            return (RpcAuthDecision::UnpairedLan, None);
        };
        if is_identity_revoked(&guard.revoked_peers, &peer.address, "") {
            return (RpcAuthDecision::Revoked, None);
        }
        (peer.peer_token.clone(), RpcAuthDecision::PairedLan)
    };

    if !auth.verify_at(&token, rpc_name, canonical_body, now_unix) {
        return (RpcAuthDecision::Unauthorized, None);
    }
    let nonce_key = format!("{ip_str}|{rpc_name}|{}", auth.auth_nonce);
    // H4: Partition high-volume LLM chunk/infer nonces from control RPC nonces so a 32 GiB upload
    // can NEVER evict non-expired control/admin/pairing nonces!
    let inserted = if matches!(rpc_name, "llm-cache-put" | "llm-infer") {
        guard.seen_llm_bulk_nonces.check_and_insert(
            &nonce_key,
            now_unix,
            NONCE_CACHE_TTL_SECS,
            MAX_SEEN_LLM_BULK_NONCES,
        )
    } else {
        guard.seen_rpc_nonces.check_and_insert(&nonce_key, now_unix, NONCE_CACHE_TTL_SECS, MAX_SEEN_RPC_NONCES)
    };
    if !inserted {
        return (RpcAuthDecision::Replay, None);
    }
    (ok_decision, Some(token))
}

fn auth_rejection_message(decision: RpcAuthDecision) -> &'static str {
    match decision {
        RpcAuthDecision::UnpairedLan => "unpaired LAN peer — pair with 6-digit code first",
        RpcAuthDecision::Revoked => "peer access was revoked",
        RpcAuthDecision::Replay => "replayed RPC authentication nonce",
        RpcAuthDecision::Unauthorized => "unauthorized cluster credentials or stale timestamp",
        RpcAuthDecision::TrustedFabric | RpcAuthDecision::PairedLan => "",
    }
}

fn prune_rate_limit_map(map: &mut HashMap<IpAddr, VecDeque<Instant>>, now: Instant) {
    let window = Duration::from_secs(PAIRING_RATE_LIMIT_WINDOW_SECS);
    map.retain(|_, q| {
        while let Some(&front) = q.front() {
            if now.saturating_duration_since(front) >= window {
                q.pop_front();
            } else {
                break;
            }
        }
        !q.is_empty()
    });
}

fn prune_pending_challenges(map: &mut HashMap<String, PendingPairChallenge>, now: Instant) {
    let ttl = Duration::from_secs(PAIR_CHALLENGE_TTL_SECS);
    map.retain(|_, ch| now.saturating_duration_since(ch.created) < ttl);
}

fn evaluate_pair_challenge(state: &ClusterRuntimeState, peer_ip: IpAddr, host_ip: &str) -> RpcResponse {
    let peer_ip = canonical_ip(peer_ip);
    let peer_ip_str = peer_ip.to_string();
    let now_inst = Instant::now();
    let now_unix = unix_now_secs();
    let Ok(mut guard) = state.inner.lock() else {
        return RpcResponse::Error { message: "cluster state poisoned".to_owned() };
    };
    prune_rate_limit_map(&mut guard.pairing_failures_by_ip, now_inst);
    if guard.pairing_failures_by_ip.get(&peer_ip).is_some_and(|q| q.len() >= PAIRING_RATE_LIMIT_MAX_FAILS) {
        return RpcResponse::Error {
            message: "too many failed pairing attempts — wait 10 seconds before retrying".to_owned(),
        };
    }

    sync_pairing_offer_from_disk(&mut guard, now_unix);
    let offer_path = guard.pairing_offer_path.clone();
    let offer_code = {
        let Some(offer) = guard.active_pairing_offer.as_mut().filter(|o| o.is_active_at(now_unix)) else {
            return RpcResponse::Error { message: "no active 6-digit pairing offer on this device".to_owned() };
        };
        if !offer.record_challenge() {
            return RpcResponse::Error {
                message: format!(
                    "pairing offer challenge limit ({MAX_CHALLENGES_PER_OFFER}) reached — generate a new 6-digit code"
                ),
            };
        }
        if let Some(ref path) = offer_path {
            let _ = offer.save(path);
        }
        offer.code.clone()
    };

    let Ok(server_nonce) = try_generate_hex_nonce(32) else {
        return RpcResponse::Error { message: "OS CSPRNG unavailable for pairing challenge".to_owned() };
    };
    let mut server_scalar = [0_u8; 32];
    if fill_random_bytes(&mut server_scalar).is_err() {
        return RpcResponse::Error { message: "OS CSPRNG unavailable for Curve25519 SPEKE scalar".to_owned() };
    }
    let base = speke_base_point(&offer_code, host_ip, &peer_ip_str);
    let server_pub = x25519_scalar_mul(server_scalar, base);
    if is_all_zero_key(&server_pub) {
        return RpcResponse::Error { message: "failed to generate Curve25519 SPEKE ephemeral key".to_owned() };
    }
    let server_pub_hex = hex_encode(&server_pub);

    prune_pending_challenges(&mut guard.pending_pair_challenges, now_inst);
    if guard.pending_pair_challenges.len() >= MAX_PENDING_PAIR_CHALLENGES
        && let Some(oldest_key) =
            guard.pending_pair_challenges.iter().min_by_key(|(_, v)| v.created).map(|(k, _)| k.clone())
    {
        guard.pending_pair_challenges.remove(&oldest_key);
    }
    guard.pending_pair_challenges.insert(
        server_nonce.clone(),
        PendingPairChallenge {
            peer_ip,
            host_ip: host_ip.to_owned(),
            server_scalar,
            server_pub_hex: server_pub_hex.clone(),
            created: now_inst,
        },
    );
    RpcResponse::PairChallenge { server_nonce, server_pub: server_pub_hex }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // complete B4 + H2 SPEKE PAKE verification, throttling, burn & derivation
fn evaluate_pair_complete(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    _host_ip: &str,
    control_port: u16,
    server_nonce: &str,
    client_nonce: &str,
    client_pub: &str,
    client_proof: &str,
    requester_hostname: &str,
    requester_control_port: u16,
) -> (RpcResponse, Duration) {
    let peer_ip = canonical_ip(peer_ip);
    let peer_ip_str = peer_ip.to_string();
    let now_inst = Instant::now();
    let now_unix = unix_now_secs();

    let Ok(mut guard) = state.inner.lock() else {
        return (RpcResponse::Error { message: "cluster state poisoned".to_owned() }, Duration::ZERO);
    };
    let wrong_delay = guard.pairing_wrong_guess_delay;

    prune_pending_challenges(&mut guard.pending_pair_challenges, now_inst);
    prune_rate_limit_map(&mut guard.pairing_failures_by_ip, now_inst);
    sync_pairing_offer_from_disk(&mut guard, now_unix);

    // Consume single-use SPEKE challenge and verify source IP binding.
    let challenge = guard.pending_pair_challenges.remove(server_nonce);
    let challenge_ok = challenge.as_ref().is_some_and(|ch| ch.peer_ip == peer_ip);
    let nonce_format_ok =
        client_nonce.len() >= 32 && client_nonce.len() <= 128 && client_nonce.bytes().all(|b| b.is_ascii_hexdigit());
    let client_pub_bytes = hex_decode_32(client_pub);

    let record_failure = |g: &mut RuntimeInner, record_ip: bool| -> bool {
        if record_ip {
            if g.pairing_failures_by_ip.len() >= MAX_RATE_LIMIT_IPS
                && !g.pairing_failures_by_ip.contains_key(&peer_ip)
                && let Some(evict) = g.pairing_failures_by_ip.keys().next().copied()
            {
                g.pairing_failures_by_ip.remove(&evict);
            }
            g.pairing_failures_by_ip.entry(peer_ip).or_default().push_back(now_inst);
        }
        let mut burned = false;
        let offer_path = g.pairing_offer_path.clone();
        if let Some(offer) = g.active_pairing_offer.as_mut() {
            if offer.record_failed_attempt() {
                burned = true;
            } else if let Some(ref path) = offer_path {
                let _ = offer.save(path);
            }
        }
        if burned {
            g.active_pairing_offer = None;
            g.pending_pair_challenges.clear();
            if let Some(ref path) = offer_path {
                let _ = fs::remove_file(path);
            }
        }
        burned
    };

    // Per-source-IP sliding window check (max 3 failures / 10 s).
    if guard.pairing_failures_by_ip.get(&peer_ip).is_some_and(|q| q.len() >= PAIRING_RATE_LIMIT_MAX_FAILS) {
        let burned = record_failure(&mut guard, false);
        let msg = if burned {
            "pairing code burned after too many failed attempts — generate a new 6-digit code"
        } else {
            "too many failed pairing attempts — wait 10 seconds before retrying"
        };
        return (RpcResponse::Error { message: msg.to_owned() }, wrong_delay);
    }

    let (Some(ch), Some(c_pub_bytes)) = (challenge.filter(|_| challenge_ok && nonce_format_ok), client_pub_bytes)
    else {
        return (RpcResponse::Error { message: "invalid or expired pairing challenge".to_owned() }, wrong_delay);
    };

    if guard.active_pairing_offer.as_ref().is_none_or(|o| !o.is_active_at(now_unix)) {
        return (RpcResponse::Error { message: "invalid or expired 6-digit pairing code".to_owned() }, wrong_delay);
    }

    // Curve25519 SPEKE shared secret K = s * C_pub; strictly reject all-zero K (small-order attack)!
    let shared_k = x25519_scalar_mul(ch.server_scalar, c_pub_bytes);
    if is_all_zero_key(&shared_k) {
        let burned = record_failure(&mut guard, true);
        let msg = if burned {
            "pairing code burned after 5 failed attempts — generate a new 6-digit code"
        } else {
            "invalid Curve25519 SPEKE public key"
        };
        return (RpcResponse::Error { message: msg.to_owned() }, wrong_delay);
    }

    let client_pub_lower = hex_encode(&c_pub_bytes);
    let (peer_token, expected_client_proof, server_proof) = speke_derive_keys(
        &shared_k,
        &ch.server_pub_hex,
        &client_pub_lower,
        server_nonce,
        client_nonce,
        &ch.host_ip,
        &peer_ip_str,
    );
    if !constant_time_eq(client_proof, &expected_client_proof) {
        let burned = record_failure(&mut guard, true);
        let msg = if burned {
            "pairing code burned after 5 failed attempts — generate a new 6-digit code"
        } else {
            "invalid or expired 6-digit pairing code"
        };
        return (RpcResponse::Error { message: msg.to_owned() }, wrong_delay);
    }

    // Success: consume single-use offer immediately and persist locally derived 256-bit peer_token.
    guard.active_pairing_offer = None;
    guard.pending_pair_challenges.clear();
    guard.pairing_failures_by_ip.remove(&peer_ip);
    if let Some(path) = &guard.pairing_offer_path {
        let _ = fs::remove_file(path);
    }

    let peer_record = PairedLanPeer {
        address: peer_ip_str.clone(),
        control_port: if requester_control_port == 0 { DEFAULT_CONTROL_PORT } else { requester_control_port },
        hostname: sanitize_hostname(requester_hostname),
        peer_token,
        paired_unix: now_unix,
    };
    guard.revoked_peers.retain(|r| r != &peer_ip_str);
    guard.revoked_peer_records.retain(|rec| rec.ip.as_deref() != Some(peer_ip_str.as_str()));
    if let Some(existing) = guard.paired_lan_peers.iter_mut().find(|p| p.address == peer_record.address) {
        *existing = peer_record.clone();
    } else {
        guard.paired_lan_peers.push(peer_record.clone());
    }
    let cluster_name = guard.cluster_name.clone();
    let cfg_path = guard.config_path.clone();
    drop(guard);

    if let Some(path) = cfg_path {
        let _ = ClusterConfig::update(&path, |cfg| {
            cfg.add_paired_lan_peer(peer_record);
            Ok(())
        });
    }

    (RpcResponse::PairApproved { hostname: local_hostname(), cluster_name, control_port, server_proof }, Duration::ZERO)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // verifies TB IP, bridge, ip/node_id revocation, spoof protection, and per-peer token
fn evaluate_thunderbolt_bootstrap(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    control_port: u16,
    worker_hostname: &str,
    worker_control_port: u16,
    worker_node_id: &str,
    worker_nvme_hostnqn: Option<&str>,
    auth: Option<&RpcAuth>,
) -> RpcResponse {
    let peer_ip = canonical_ip(peer_ip);
    // BLOCKER B3: strictly require verified kernel peer_addr.ip() inside 10.240.<1..254>.<1..254>.
    // Never accept LAN, public, or loopback sockets!
    if !is_tb_fabric_ip(peer_ip) {
        return RpcResponse::Error {
            message: "ThunderboltBootstrap is strictly restricted to physical 10.240.x.y Thunderbolt peers".to_owned(),
        };
    }
    let clean_node_id = worker_node_id.trim();
    if !is_valid_node_id(clean_node_id) {
        return RpcResponse::Error {
            message: "ThunderboltBootstrap requires a valid worker_node_id (16-64 alphanumeric chars)".to_owned(),
        };
    }
    let clean_hostname = sanitize_hostname(worker_hostname);
    let clean_nqn = worker_nvme_hostnqn.map(str::trim).filter(|n| is_valid_nvme_hostnqn(n)).map(str::to_owned);
    let peer_ip_str = peer_ip.to_string();
    let now_unix = unix_now_secs();

    let Ok(mut guard) = state.inner.lock() else {
        return RpcResponse::Error { message: "cluster state poisoned".to_owned() };
    };
    if guard.role != ClusterRole::Coordinator {
        return RpcResponse::Error {
            message: "only an active Coordinator node can bootstrap Thunderbolt workers".to_owned(),
        };
    }
    let bridge_up =
        guard.fabric_bridge_up_override.unwrap_or_else(|| Path::new("/sys/class/net").join(CLUSTER_BRIDGE).exists());
    if !bridge_up {
        return RpcResponse::Error {
            message: format!("Thunderbolt fabric bridge {CLUSTER_BRIDGE} is not active locally"),
        };
    }
    // BLOCKER 1: Unbypassable revocation check strictly against IP and stable hardware node_id (NEVER hostname!).
    if is_identity_revoked(&guard.revoked_peers, &peer_ip_str, clean_node_id) {
        return RpcResponse::Error { message: "Thunderbolt peer is revoked".to_owned() };
    }

    let canonical_body = thunderbolt_bootstrap_canonical_body(clean_node_id, &peer_ip_str);
    let existing_by_node = guard.trusted_tb_peers.iter().position(|p| p.node_id == clean_node_id);
    let existing_by_ip = guard.trusted_tb_peers.iter().position(|p| p.ip == peer_ip_str);

    // BLOCKER 2: A spoofed `node_id` (or colliding IP) must NEVER overwrite or knock out another live peer!
    let mut old_ip_to_clear: Option<String> = None;
    let peer_token = match (existing_by_node, existing_by_ip) {
        (Some(node_idx), maybe_ip_idx) if guard.trusted_tb_peers[node_idx].ip != peer_ip_str => {
            if maybe_ip_idx.is_some_and(|ip_idx| ip_idx != node_idx) {
                return RpcResponse::Error {
                    message: "target IP is already registered to another live peer — revoke the previous device first"
                        .to_owned(),
                };
            }
            let existing_token = guard.trusted_tb_peers[node_idx].peer_token.clone();
            let auth_ok = auth.is_some_and(|proof| {
                proof.verify_at(&existing_token, "thunderbolt-bootstrap", &canonical_body, now_unix) && {
                    let nonce_key = format!("{peer_ip_str}|thunderbolt-bootstrap|{}", proof.auth_nonce);
                    guard.seen_rpc_nonces.check_and_insert(
                        &nonce_key,
                        now_unix,
                        NONCE_CACHE_TTL_SECS,
                        MAX_SEEN_RPC_NONCES,
                    )
                }
            });
            if !auth_ok {
                return RpcResponse::Error {
                    message: "node_id is already registered to another live peer — revoke the previous device first"
                        .to_owned(),
                };
            }
            old_ip_to_clear = Some(guard.trusted_tb_peers[node_idx].ip.clone());
            existing_token
        }
        // Same IP + same node_id re-bootstrap: require replay-protected RpcAuth proving possession
        // of the existing peer_token so an unauthenticated caller taking over the IP can NEVER
        // extract the live peer_token or mutate the stored hostname/port/NQN!
        (Some(node_idx), _) => {
            let existing_token = guard.trusted_tb_peers[node_idx].peer_token.clone();
            let auth_ok = auth.is_some_and(|proof| {
                proof.verify_at(&existing_token, "thunderbolt-bootstrap", &canonical_body, now_unix) && {
                    let nonce_key = format!("{peer_ip_str}|thunderbolt-bootstrap|{}", proof.auth_nonce);
                    guard.seen_rpc_nonces.check_and_insert(
                        &nonce_key,
                        now_unix,
                        NONCE_CACHE_TTL_SECS,
                        MAX_SEEN_RPC_NONCES,
                    )
                }
            });
            if !auth_ok {
                return RpcResponse::Error {
                    message:
                        "peer is already registered — prove existing peer_token or revoke and allow the device first"
                            .to_owned(),
                };
            }
            existing_token
        }
        // New node_id trying to overwrite an IP already registered to another live peer: require proof!
        (None, Some(ip_idx)) => {
            let existing_token = guard.trusted_tb_peers[ip_idx].peer_token.clone();
            let auth_ok = auth.is_some_and(|proof| {
                proof.verify_at(&existing_token, "thunderbolt-bootstrap", &canonical_body, now_unix) && {
                    let nonce_key = format!("{peer_ip_str}|thunderbolt-bootstrap|{}", proof.auth_nonce);
                    guard.seen_rpc_nonces.check_and_insert(
                        &nonce_key,
                        now_unix,
                        NONCE_CACHE_TTL_SECS,
                        MAX_SEEN_RPC_NONCES,
                    )
                }
            });
            if !auth_ok {
                return RpcResponse::Error {
                    message: "IP is already registered to another live peer — revoke the previous device first"
                        .to_owned(),
                };
            }
            existing_token
        }
        // Brand-new peer: mint a unique per-peer 256-bit hex token so revoking one worker NEVER disrupts others!
        (None, None) => {
            let Ok(tok) = try_generate_hex_nonce(32) else {
                return RpcResponse::Error { message: "OS CSPRNG unavailable for Thunderbolt peer token".to_owned() };
            };
            tok
        }
    };

    let peer_port = if worker_control_port == 0 { DEFAULT_CONTROL_PORT } else { worker_control_port };
    let existing_nqn = existing_by_node.and_then(|idx| guard.trusted_tb_peers[idx].nvme_hostnqn.clone());
    let tb_peer = TrustedTbPeer {
        node_id: clean_node_id.to_owned(),
        ip: peer_ip_str.clone(),
        control_port: peer_port,
        hostname: clean_hostname.clone(),
        peer_token: peer_token.clone(),
        nvme_hostnqn: clean_nqn.or(existing_nqn),
    };
    if let Some(idx) = existing_by_node.or(existing_by_ip) {
        guard.trusted_tb_peers[idx] = tb_peer.clone();
    } else {
        guard.trusted_tb_peers.push(tb_peer.clone());
    }

    if let Some(ref old_ip) = old_ip_to_clear {
        guard.discovered_tb_peers.retain(|p| &p.address != old_ip);
    }
    let disc = DiscoveredPeer {
        hostname: clean_hostname,
        address: peer_ip_str.clone(),
        control_port: peer_port,
        transport: ClusterTransport::Thunderbolt,
        paired: true,
        status_label: "Trusted Thunderbolt".to_owned(),
        node_id: Some(clean_node_id.to_owned()),
    };
    if let Some(existing) = guard.discovered_tb_peers.iter_mut().find(|p| p.address == disc.address) {
        *existing = disc;
    } else {
        guard.discovered_tb_peers.push(disc);
    }
    let resp = RpcResponse::ThunderboltBootstrapped {
        hostname: local_hostname(),
        cluster_name: guard.cluster_name.clone(),
        peer_token,
        coordinator_node_id: local_node_id(),
        control_port,
        coordinator_nvme_hostnqn: local_nvme_hostnqn(),
    };
    let cfg_path = guard.config_path.clone();
    drop(guard);

    if let Some(path) = cfg_path {
        let _ = ClusterConfig::update(&path, |cfg| {
            if !is_identity_revoked(&cfg.revoked_peers, &tb_peer.ip, &tb_peer.node_id) {
                if let Some(ref old_ip) = old_ip_to_clear {
                    cfg.peers.retain(|ep| strip_endpoint_port(ep) != old_ip);
                }
                cfg.add_trusted_tb_peer(tb_peer);
            }
            Ok(())
        });
    }
    resp
}

fn evaluate_build_pool_join(
    state: &ClusterRuntimeState,
    peer_ip: IpAddr,
    auth: &RpcAuth,
    worker_ip: &str,
) -> RpcResponse {
    let peer_ip = canonical_ip(peer_ip);
    // M3: Strictly require verified Thunderbolt 10.240.x.y peer socket IP AND worker_ip == peer_ip.
    if !is_tb_fabric_ip(peer_ip) {
        return RpcResponse::Error {
            message: "BuildPoolJoin is strictly restricted to physical Thunderbolt (10.240.x.y) peers".to_owned(),
        };
    }
    let decision = verify_state_rpc_auth(state, peer_ip, "build-pool-join", worker_ip, auth);
    if decision != RpcAuthDecision::TrustedFabric {
        return RpcResponse::Error { message: auth_rejection_message(decision).to_owned() };
    }
    if !is_valid_cluster_ip(worker_ip) || worker_ip != peer_ip.to_string() {
        return RpcResponse::Error {
            message: "worker_ip must match the verified Thunderbolt peer socket IP (10.240.x.y)".to_owned(),
        };
    }
    let minter = state.inner.lock().ok().and_then(|g| g.build_creds_minter.clone());
    let creds_res = if let Some(custom_minter) = minter {
        custom_minter(worker_ip)
    } else {
        mint_worker_build_credentials(worker_ip)
    };
    match creds_res {
        Ok(creds) => RpcResponse::BuildPoolCredentials {
            scheduler_url: creds.scheduler_url,
            client_token: creds.client_token,
            server_jwt_token: creds.server_jwt_token,
        },
        Err(message) => RpcResponse::Error { message },
    }
}

#[allow(clippy::too_many_lines)] // dispatches all authenticated & pairing cluster RPC operations
fn handle_worker_conn(
    stream: TcpStream,
    peer_ip: IpAddr,
    state: &ClusterRuntimeState,
    control_port: u16,
    active_rpc_port: Option<u16>,
) -> Result<(), String> {
    let peer_ip = canonical_ip(peer_ip);
    let host_ip = stream.local_addr().map_or_else(|_| "127.0.0.1".to_owned(), |a| canonical_ip_str(a.ip()));
    let header_timeout =
        state.inner.lock().map_or(Duration::from_secs(RPC_HEADER_READ_TIMEOUT_SECS), |g| g.header_read_timeout);
    let _ = stream.set_nonblocking(false);
    // M8: Enforce a strict total 5-second wall-clock deadline BEFORE reading the unauthenticated RPC header
    // (defeating Slowloris 1-byte-every-2s drip-feeds); only extend to 120s AFTER authentication succeeds.
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    // M8: bound TCP RPC header line reading to 64 KiB and a strict total wall-clock deadline.
    let header = match read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, header_timeout) {
        Ok(line) => line,
        Err(err) => {
            let _ = send_error(&mut writer, &err);
            return Err(err);
        }
    };
    let req: RpcRequest = serde_json::from_str(header.trim()).map_err(|e| e.to_string())?;

    match req {
        RpcRequest::Discover => {
            let (cluster_name, paired) = state.inner.lock().map_or_else(
                |_| (default_cluster_name(), false),
                |g| {
                    let ip_str = peer_ip.to_string();
                    let revoked = g.revoked_peers.iter().any(|r| r == &ip_str);
                    let is_tb = is_tb_fabric_ip(peer_ip);
                    let is_paired = !revoked
                        && (is_tb
                            || (!g.enforce_lan_pairing_on_loopback && peer_ip.is_loopback())
                            || g.trusted_tb_peers.iter().any(|p| p.ip == ip_str)
                            || g.paired_lan_peers.iter().any(|p| p.address == ip_str));
                    (g.cluster_name.clone(), is_paired)
                },
            );
            let resp = RpcResponse::Available { hostname: local_hostname(), control_port, cluster_name, paired };
            write_rpc_response(&mut writer, &resp)
        }
        RpcRequest::PairChallenge => {
            let resp = evaluate_pair_challenge(state, peer_ip, &host_ip);
            let is_challenge = matches!(resp, RpcResponse::PairChallenge { .. });
            write_rpc_response(&mut writer, &resp)?;
            if !is_challenge {
                return Ok(());
            }
            // Wait for step 2 (`PairComplete`) on the same TCP connection under a strict total deadline.
            let Ok(follow_line) =
                read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, Duration::from_secs(15))
            else {
                return Ok(());
            };
            let Ok(RpcRequest::PairComplete {
                server_nonce,
                client_nonce,
                client_pub,
                client_proof,
                requester_hostname,
                requester_control_port,
            }) = serde_json::from_str::<RpcRequest>(follow_line.trim())
            else {
                return send_error(&mut writer, "expected pair-complete after pair-challenge");
            };
            let (complete_resp, delay) = evaluate_pair_complete(
                state,
                peer_ip,
                &host_ip,
                control_port,
                &server_nonce,
                &client_nonce,
                &client_pub,
                &client_proof,
                &requester_hostname,
                requester_control_port,
            );
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            write_rpc_response(&mut writer, &complete_resp)
        }
        RpcRequest::PairComplete {
            server_nonce,
            client_nonce,
            client_pub,
            client_proof,
            requester_hostname,
            requester_control_port,
        } => {
            let (resp, delay) = evaluate_pair_complete(
                state,
                peer_ip,
                &host_ip,
                control_port,
                &server_nonce,
                &client_nonce,
                &client_pub,
                &client_proof,
                &requester_hostname,
                requester_control_port,
            );
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            write_rpc_response(&mut writer, &resp)
        }
        RpcRequest::ThunderboltBootstrap {
            worker_hostname,
            worker_control_port,
            worker_node_id,
            worker_nvme_hostnqn,
            auth,
        } => {
            let resp = evaluate_thunderbolt_bootstrap(
                state,
                peer_ip,
                control_port,
                &worker_hostname,
                worker_control_port,
                &worker_node_id,
                worker_nvme_hostnqn.as_deref(),
                auth.as_ref(),
            );
            write_rpc_response(&mut writer, &resp)
        }
        RpcRequest::Ping { auth } => {
            let decision = verify_state_rpc_auth(state, peer_ip, "ping", "", &auth);
            if !matches!(decision, RpcAuthDecision::TrustedFabric | RpcAuthDecision::PairedLan) {
                return send_error(&mut writer, auth_rejection_message(decision));
            }
            // Only advertise Thunderbolt-bound llm_rpc_port to trusted fabric / loopback peers.
            let advertised_rpc = if decision == RpcAuthDecision::TrustedFabric { active_rpc_port } else { None };
            let role = state.inner.lock().map_or(ClusterRole::Off, |g| g.role);
            let mut node = ClusterNodeInfo::probe_local(control_port, advertised_rpc);
            node.role = role;
            write_rpc_response(&mut writer, &RpcResponse::Pong { node })
        }
        RpcRequest::BuildPoolJoin { auth, worker_ip } => {
            let resp = evaluate_build_pool_join(state, peer_ip, &auth, &worker_ip);
            write_rpc_response(&mut writer, &resp)
        }
        RpcRequest::EncodeChunk { auth, chunk_index, input_ext, codec, payload_len, payload_sha256 } => {
            let canonical_body =
                encode_chunk_canonical_body(chunk_index, &input_ext, codec, payload_len, &payload_sha256);
            let decision = verify_state_rpc_auth(state, peer_ip, "encode-chunk", &canonical_body, &auth);
            if !matches!(decision, RpcAuthDecision::TrustedFabric | RpcAuthDecision::PairedLan) {
                return send_error(&mut writer, auth_rejection_message(decision));
            }
            if payload_len == 0 || payload_len > MAX_CHUNK_BYTES {
                return send_error(&mut writer, "invalid media chunk size");
            }
            if payload_sha256.len() != 64 || !payload_sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return send_error(&mut writer, "invalid media chunk payload_sha256 digest");
            }
            // M8: Extend timeouts to 120s ONLY after authentication and size validation succeed.
            let _ = reader.get_ref().set_read_timeout(Some(Duration::from_secs(120)));
            let _ = writer.set_write_timeout(Some(Duration::from_secs(120)));
            let safe_ext: String =
                input_ext.chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_lowercase();
            let in_ext = if safe_ext.is_empty() { "mp4".to_owned() } else { safe_ext };

            let mut buf = vec![0_u8; payload_len];
            reader.read_exact(&mut buf).map_err(|e| format!("read chunk bytes: {e}"))?;

            // Authenticate raw media payload bytes against signed `payload_sha256` BEFORE writing temp file or invoking ffmpeg!
            let actual_sha256 = sha256_hex(&buf);
            if !constant_time_eq(&actual_sha256, &payload_sha256) {
                return send_error(&mut writer, "media chunk payload SHA-256 mismatch (tampered payload)");
            }

            let started = Instant::now();
            let encoded = encode_chunk_locally(&buf, &in_ext, codec)?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
            let hostname = local_hostname();

            let resp =
                RpcResponse::Encoded { chunk_index, worker_hostname: hostname, elapsed_ms, payload_len: encoded.len() };
            write_rpc_response(&mut writer, &resp)?;
            writer.write_all(&encoded).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())
        }
        RpcRequest::LlmCacheCheck { auth, model_sha256 } => {
            let decision = verify_state_rpc_auth(state, peer_ip, "llm-cache-check", &model_sha256, &auth);
            if decision != RpcAuthDecision::TrustedFabric {
                let msg = if decision == RpcAuthDecision::PairedLan {
                    "cluster LLM pooling is restricted to direct physical Thunderbolt fabric (10.240.x.y)"
                } else {
                    auth_rejection_message(decision)
                };
                return send_error(&mut writer, msg);
            }
            match state.llm_manager.cache_check(&model_sha256) {
                Ok((cached, size_bytes)) => {
                    write_rpc_response(&mut writer, &RpcResponse::LlmCacheStatus { cached, size_bytes })
                }
                Err(msg) => send_error(&mut writer, &msg),
            }
        }
        RpcRequest::LlmCachePut { auth, model_sha256, total_size, chunk_offset, chunk_len, chunk_sha256 } => {
            let canonical = crate::cluster_llm::llm_cache_put_canonical_body(
                &model_sha256,
                total_size,
                chunk_offset,
                chunk_len,
                &chunk_sha256,
            );
            let decision = verify_state_rpc_auth(state, peer_ip, "llm-cache-put", &canonical, &auth);
            if decision != RpcAuthDecision::TrustedFabric {
                let msg = if decision == RpcAuthDecision::PairedLan {
                    "cluster LLM model replication is restricted to direct physical Thunderbolt fabric (10.240.x.y)"
                } else {
                    auth_rejection_message(decision)
                };
                return send_error(&mut writer, msg);
            }
            if chunk_len == 0 || chunk_len > crate::cluster_llm::MAX_MODEL_CHUNK_BYTES {
                return send_error(&mut writer, "invalid model chunk size");
            }
            if !crate::cluster_llm::is_valid_sha256_hex(&model_sha256)
                || !crate::cluster_llm::is_valid_sha256_hex(&chunk_sha256)
            {
                return send_error(&mut writer, "invalid model or chunk SHA-256 digest");
            }
            // B3 + M6: Enforce strict 60 s total wall-clock deadline AND stream 64 KiB slices directly to disk!
            let _ = writer.set_write_timeout(Some(Duration::from_secs(30)));
            let deadline = Instant::now() + Duration::from_secs(60);
            match state.llm_manager.cache_put_stream(
                peer_ip,
                &model_sha256,
                total_size,
                chunk_offset,
                chunk_len,
                &chunk_sha256,
                &mut reader,
                deadline,
            ) {
                Ok(complete) => write_rpc_response(&mut writer, &RpcResponse::LlmCacheAck { complete }),
                Err(msg) => send_error(&mut writer, &msg),
            }
        }
        RpcRequest::LlmServeStart { auth, model_sha256, draft_sha256, ctx_size, parallel } => {
            let canonical = crate::cluster_llm::llm_serve_start_canonical_body(
                &model_sha256,
                draft_sha256.as_deref(),
                ctx_size,
                parallel,
            );
            let decision = verify_state_rpc_auth(state, peer_ip, "llm-serve-start", &canonical, &auth);
            if decision != RpcAuthDecision::TrustedFabric {
                let msg = if decision == RpcAuthDecision::PairedLan {
                    "cluster LLM serving is restricted to direct physical Thunderbolt fabric (10.240.x.y)"
                } else {
                    auth_rejection_message(decision)
                };
                return send_error(&mut writer, msg);
            }
            let _ = writer.set_write_timeout(Some(Duration::from_secs(90)));
            match state.llm_manager.serve_start(
                peer_ip,
                &model_sha256,
                draft_sha256.as_deref(),
                ctx_size,
                parallel,
                control_port,
            ) {
                Ok(ready) => write_rpc_response(
                    &mut writer,
                    &RpcResponse::LlmServeReady {
                        session_id: ready.session_id,
                        estimated_score: ready.estimated_score,
                        max_parallel: ready.max_parallel,
                    },
                ),
                Err(msg) => send_error(&mut writer, &msg),
            }
        }
        RpcRequest::LlmServeStop { auth, session_id } => {
            let decision = verify_state_rpc_auth(state, peer_ip, "llm-serve-stop", &session_id, &auth);
            if decision != RpcAuthDecision::TrustedFabric {
                let msg = if decision == RpcAuthDecision::PairedLan {
                    "cluster LLM serving is restricted to direct physical Thunderbolt fabric (10.240.x.y)"
                } else {
                    auth_rejection_message(decision)
                };
                return send_error(&mut writer, msg);
            }
            match state.llm_manager.serve_stop(peer_ip, &session_id) {
                Ok(stopped) => write_rpc_response(&mut writer, &RpcResponse::LlmServeStopped { stopped }),
                Err(msg) => send_error(&mut writer, &msg),
            }
        }
        RpcRequest::LlmInfer { auth, session_id, method, path, body_len, body_sha256 } => {
            let canonical =
                crate::cluster_llm::llm_infer_canonical_body(&session_id, &method, &path, body_len, &body_sha256);
            let (decision, peer_token_opt) =
                verify_state_rpc_auth_with_token(state, peer_ip, "llm-infer", &canonical, &auth);
            if decision != RpcAuthDecision::TrustedFabric {
                let msg = if decision == RpcAuthDecision::PairedLan {
                    "cluster LLM inference is restricted to direct physical Thunderbolt fabric (10.240.x.y)"
                } else {
                    auth_rejection_message(decision)
                };
                return send_error(&mut writer, msg);
            }
            let Some(peer_token) = peer_token_opt else {
                return send_error(&mut writer, "missing peer authentication token");
            };
            if !crate::cluster_llm::is_allowed_llm_route(&method, &path) {
                return send_error(&mut writer, "disallowed LLM inference route");
            }
            if body_len > crate::cluster_llm::MAX_LLM_REQUEST_BYTES {
                return send_error(&mut writer, "LLM inference request body too large");
            }
            if !crate::cluster_llm::is_valid_sha256_hex(&body_sha256) {
                return send_error(&mut writer, "invalid LLM inference body_sha256");
            }
            // B3: Enforce strict 20 s total wall-clock deadline when reading inference body!
            let _ = writer.set_write_timeout(Some(Duration::from_secs(180)));
            let body_deadline = Instant::now() + Duration::from_secs(20);
            let mut body = vec![0_u8; body_len];
            if body_len > 0
                && let Err(err) = crate::cluster_llm::read_exact_with_deadline(&mut reader, &mut body, body_deadline)
            {
                return send_error(&mut writer, &format!("read infer body: {err}"));
            }
            let actual_sha = sha256_hex(&body);
            if !constant_time_eq(&actual_sha, &body_sha256) {
                return send_error(&mut writer, "LLM inference body SHA-256 mismatch");
            }
            if let Err(err) = state.llm_manager.proxy_infer(
                peer_ip,
                &session_id,
                &auth.auth_nonce,
                &peer_token,
                &method,
                &path,
                &body,
                &mut writer,
            ) {
                // H5: NEVER write a JSON error into an already-started binary framed SSE stream!
                if !err.head_sent {
                    let _ = send_error(&mut writer, &err.message);
                }
                return Err(err.message);
            }
            Ok(())
        }
    }
}

fn mint_worker_build_credentials(worker_ip: &str) -> Result<BuildPoolCredentials, String> {
    let status = local_build_pool_status()
        .filter(|s| s.role == "coordinator" && !s.scheduler.is_empty())
        .ok_or_else(|| "coordinator build pool scheduler is not active".to_owned())?;
    let stdout = run_cluster_helper(&["cluster-build-worker-creds", worker_ip])?;
    parse_worker_build_creds_output(&stdout, &format!("http://{}", status.scheduler))
}

/// Answer in one write. When the connection is closed with unread bytes, as after a refused payload, the kernel drops what
/// it hasn't sent yet: that was the end of the line, when the line was written in two parts (#470).
fn write_rpc_response(writer: &mut TcpStream, resp: &RpcResponse) -> Result<(), String> {
    let mut line = serde_json::to_string(resp).map_err(|e| e.to_string())?;
    line.push('\n');
    writer.write_all(line.as_bytes()).map_err(|e| e.to_string())
}

fn send_error(writer: &mut TcpStream, msg: &str) -> Result<(), String> {
    write_rpc_response(writer, &RpcResponse::Error { message: msg.to_owned() })
}

fn local_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "neodesk".to_owned())
}

fn sanitize_hostname(raw: &str) -> String {
    let cleaned: String =
        raw.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).take(64).collect();
    if cleaned.is_empty() { "peer".to_owned() } else { cleaned }
}

fn encode_chunk_locally(input_bytes: &[u8], in_ext: &str, codec: ClusterCodec) -> Result<Vec<u8>, String> {
    let unique = format!(
        "neodesk-cluster-chunk-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    );
    let work = std::env::temp_dir().join(unique);
    fs::create_dir_all(&work).map_err(|e| format!("mkdir temp chunk dir: {e}"))?;
    let in_path = work.join(format!("in.{in_ext}"));
    let out_path = work.join(format!("out.{}", codec.chunk_ext()));
    fs::write(&in_path, input_bytes).map_err(|e| format!("write chunk input: {e}"))?;

    let status = Command::new("/usr/bin/ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&in_path)
        .args(codec.ffmpeg_args())
        .arg(&out_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();

    let result = match status {
        Ok(out) if out.status.success() => fs::read(&out_path).map_err(|e| format!("read encoded chunk: {e}")),
        Ok(out) => Err(format!("ffmpeg encode failed: {}", String::from_utf8_lossy(&out.stderr).trim())),
        Err(err) => Err(format!("spawn ffmpeg: {err}")),
    };
    let _ = fs::remove_dir_all(&work);
    result
}

type ChunkOutcome = Result<(usize, String, u64, PathBuf), String>;

/// Split `input` into parallel segments, dispatch them concurrently across `peer_endpoints`
/// (each authenticated with `secret`), and losslessly concatenate into `output`.
///
/// # Errors
/// Returns an error if probing, splitting, remote encoding, or muxing fails.
pub fn distributed_encode(
    input: &Path,
    output: &Path,
    codec: ClusterCodec,
    peer_endpoints: &[String],
    secret: &str,
) -> Result<DistributedEncodeReport, String> {
    let pairs: Vec<(String, String)> = peer_endpoints.iter().map(|ep| (ep.clone(), secret.to_owned())).collect();
    distributed_encode_with_tokens(input, output, codec, &pairs)
}

/// Split `input` into parallel segments and dispatch them concurrently across `(endpoint, secret)`
/// pairs (supporting mixed Thunderbolt shared-secret nodes and explicitly paired LAN peer tokens).
///
/// # Errors
/// Returns an error if probing, splitting, remote encoding, or muxing fails.
#[allow(clippy::too_many_lines)] // end-to-end segment, parallel dispatch, and concat pipeline with cleanup
pub fn distributed_encode_with_tokens(
    input: &Path,
    output: &Path,
    codec: ClusterCodec,
    peer_targets: &[(String, String)],
) -> Result<DistributedEncodeReport, String> {
    if !input.is_file() {
        return Err(format!("input file does not exist: {}", input.display()));
    }
    if peer_targets.is_empty() {
        return Err("at least one cluster worker endpoint is required".to_owned());
    }
    let started = Instant::now();
    let duration = probe_media_duration(input)?;
    // Use ETA-aware work-stealing with fine-grained segments (~2 s each, up to 8x peers) so
    // heterogeneous Thunderbolt chains (e.g. 2-core + 8-thread laptops) keep every machine busy
    // without letting a slow node grab a large tail segment right before completion.
    let target_chunks = if peer_targets.len() <= 1 {
        1
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_by_duration = (duration / 2.0).floor().max(1.0) as usize;
        (peer_targets.len() * 8).min(max_by_duration).max(peer_targets.len())
    };
    let seg_secs = (duration / f64::from(u32::try_from(target_chunks).unwrap_or(1))).max(1.0);

    let unique = format!(
        "neodesk-cluster-job-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    );
    let work = std::env::temp_dir().join(unique);
    fs::create_dir_all(&work).map_err(|e| format!("mkdir job dir: {e}"))?;

    let in_ext = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_owned();
    // Single-pass non-overlapping GOP-aligned segment split (zero duplicate frames, zero coordinator re-encode).
    let seg_pattern = work.join(format!("part-%03d.{in_ext}"));
    let split_out = Command::new("/usr/bin/ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(["-c", "copy", "-f", "segment", "-segment_time", &format!("{seg_secs:.3}"), "-reset_timestamps", "1"])
        .arg(&seg_pattern)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg segment split failed: {e}"))?;
    if !split_out.status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err(format!("ffmpeg segment split: {}", String::from_utf8_lossy(&split_out.stderr).trim()));
    }
    let mut chunk_files: Vec<PathBuf> = fs::read_dir(&work)
        .map_err(|e| format!("read split dir: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("part-")))
        .collect();
    chunk_files.sort();
    if chunk_files.is_empty() {
        let _ = fs::remove_dir_all(&work);
        return Err("ffmpeg segment split produced no chunks".to_owned());
    }

    // Dispatch non-overlapping chunks using an ETA-aware work-stealing queue (one worker thread
    // per cluster peer): faster machines absorb proportionally more segments, and near the tail
    // slower nodes yield remaining chunks when a peer can finish them in less than half the time.
    let actual_chunks = chunk_files.len();
    let next_idx = AtomicUsize::new(0);
    let fastest_chunk_ms = std::sync::atomic::AtomicU64::new(u64::MAX);
    let failed = AtomicBool::new(false);
    let results_mu: Mutex<Vec<ChunkOutcome>> = Mutex::new(Vec::with_capacity(actual_chunks));
    std::thread::scope(|scope| {
        for (endpoint, peer_secret) in peer_targets {
            let ext = in_ext.clone();
            let chunk_files_ref = &chunk_files;
            let work_ref = &work;
            let next_ref = &next_idx;
            let fastest_ref = &fastest_chunk_ms;
            let failed_ref = &failed;
            let results_ref = &results_mu;
            scope.spawn(move || {
                let mut my_chunks: u64 = 0;
                let mut my_total_ms: u64 = 0;
                loop {
                    if failed_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    let cur_next = next_ref.load(Ordering::Relaxed);
                    let remaining = chunk_files_ref.len().saturating_sub(cur_next);
                    if remaining == 0 {
                        break;
                    }
                    if my_chunks > 0 && remaining <= 2 {
                        let my_avg = my_total_ms / my_chunks;
                        let best = fastest_ref.load(Ordering::Relaxed);
                        if best < u64::MAX && my_avg > best.saturating_mul(2) {
                            break;
                        }
                    }
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= chunk_files_ref.len() {
                        break;
                    }
                    let part_path = &chunk_files_ref[idx];
                    let out_chunk = work_ref.join(format!("enc-{idx:03}.{}", codec.chunk_ext()));
                    let res = (|| -> Result<(usize, String, u64, PathBuf), String> {
                        let bytes = fs::read(part_path).map_err(|e| format!("read split chunk {idx}: {e}"))?;
                        let (worker, elapsed_ms, encoded) =
                            send_chunk_to_peer(endpoint, peer_secret, idx, &ext, codec, &bytes)?;
                        fs::write(&out_chunk, &encoded).map_err(|e| format!("write encoded chunk {idx}: {e}"))?;
                        Ok((idx, worker, elapsed_ms, out_chunk))
                    })();
                    if let Ok((_, _, elapsed_ms, _)) = &res {
                        let ms = (*elapsed_ms).max(1);
                        my_chunks += 1;
                        my_total_ms = my_total_ms.saturating_add(ms);
                        fastest_ref.fetch_min(ms, Ordering::Relaxed);
                    } else {
                        failed_ref.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut guard) = results_ref.lock() {
                        guard.push(res);
                    }
                }
            });
        }
    });

    let mut completed = Vec::with_capacity(actual_chunks);
    for item in results_mu.into_inner().unwrap_or_default() {
        match item {
            Ok(tuple) => completed.push(tuple),
            Err(err) => {
                let _ = fs::remove_dir_all(&work);
                return Err(err);
            }
        }
    }
    completed.sort_by_key(|(idx, _, _, _)| *idx);
    let mut encoded_paths = Vec::with_capacity(actual_chunks);
    let mut chunk_workers = Vec::with_capacity(actual_chunks);
    for (idx, worker, elapsed_ms, path) in completed {
        chunk_workers.push((idx, worker, elapsed_ms));
        encoded_paths.push(path);
    }

    // Losslessly stitch all encoded chunks in order via ffmpeg concat demuxer.
    let list_path = work.join("concat.txt");
    let mut list_text = String::new();
    for p in &encoded_paths {
        let escaped = p.display().to_string().replace('\'', r"'\''");
        let _ = writeln!(list_text, "file '{escaped}'");
    }
    fs::write(&list_path, &list_text).map_err(|e| format!("write concat list: {e}"))?;

    let mux = Command::new("/usr/bin/ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path)
        .args(["-c", "copy"])
        .arg(output)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg concat failed: {e}"))?;
    let _ = fs::remove_dir_all(&work);
    if !mux.status.success() {
        return Err(format!("ffmpeg concat error: {}", String::from_utf8_lossy(&mux.stderr).trim()));
    }

    Ok(DistributedEncodeReport {
        input: input.display().to_string(),
        output: output.display().to_string(),
        chunks: actual_chunks,
        total_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
        chunk_workers,
    })
}

/// Send `payload` after its header, and return the line that the peer answers, with the reader for what follows it.
///
/// A peer that refuses the payload answers at once and closes the connection, so the rest of it can't be sent. The error
/// of that write only says that the connection was reset; the answer has arrived by then, and says why.
pub(crate) fn send_payload(
    mut stream: TcpStream,
    payload: &[u8],
    timeout: Duration,
) -> Result<(String, BufReader<TcpStream>), String> {
    let sent = stream.write_all(payload);
    let timeout = if sent.is_ok() { timeout } else { ANSWER_AFTER_FAILED_SEND };
    let mut reader = BufReader::new(stream);
    match (read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout), sent) {
        (Ok(line), _) => Ok((line, reader)),
        (Err(_), Err(err)) => Err(format!("send payload: {err}")),
        (Err(err), Ok(())) => Err(format!("read answer: {err}")),
    }
}

fn send_chunk_to_peer(
    endpoint: &str,
    secret: &str,
    chunk_index: usize,
    input_ext: &str,
    codec: ClusterCodec,
    payload: &[u8],
) -> Result<(String, u64, Vec<u8>), String> {
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| format!("connect {endpoint}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(300)));

    let payload_sha256 = sha256_hex(payload);
    let canonical_body = encode_chunk_canonical_body(chunk_index, input_ext, codec, payload.len(), &payload_sha256);
    let auth = RpcAuth::sign(secret, "encode-chunk", &canonical_body)?;
    let req = RpcRequest::EncodeChunk {
        auth,
        chunk_index,
        input_ext: input_ext.to_owned(),
        codec,
        payload_len: payload.len(),
        payload_sha256,
    };
    let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| format!("send header to {endpoint}: {e}"))?;
    let (resp_line, mut reader) =
        send_payload(stream, payload, Duration::from_secs(300)).map_err(|e| format!("encode on {endpoint}: {e}"))?;
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|e| e.to_string())? {
        RpcResponse::Encoded { worker_hostname, elapsed_ms, payload_len, .. } => {
            if payload_len > MAX_CHUNK_BYTES {
                return Err(format!("peer {endpoint} returned oversized chunk ({payload_len} bytes)"));
            }
            let mut out = vec![0_u8; payload_len];
            reader.read_exact(&mut out).map_err(|e| format!("read encoded bytes from {endpoint}: {e}"))?;
            Ok((worker_hostname, elapsed_ms, out))
        }
        RpcResponse::Error { message } => Err(format!("peer {endpoint}: {message}")),
        _ => Err(format!("unexpected response from {endpoint}")),
    }
}

fn probe_media_duration(input: &Path) -> Result<f64, String> {
    let out = Command::new("/usr/bin/ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(input)
        .output()
        .map_err(|e| format!("ffprobe failed: {e}"))?;
    if !out.status.success() {
        return Err("ffprobe could not read media duration".to_owned());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0).ok_or_else(|| "invalid duration".to_owned())
}

pub(crate) fn resolve_socket_addr(endpoint: &str) -> Result<SocketAddr, String> {
    let with_port =
        if endpoint.contains(':') { endpoint.to_owned() } else { format!("{endpoint}:{DEFAULT_CONTROL_PORT}") };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("resolve {with_port}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address resolved for {with_port}"))
}

// Pure-Rust streaming FIPS 180-4 SHA-256 and RFC 2104 HMAC-SHA256 for authenticated cluster RPCs and GGUF caching.
#[rustfmt::skip]
const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

pub(crate) struct Sha256Hasher {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256Hasher {
    pub(crate) const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0_u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        let (chunks, rem) = data.as_chunks::<64>();
        for block in chunks {
            Self::compress(&mut self.state, block);
        }
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let mut pad = [0_u8; 72];
        pad[0] = 0x80;
        let pad_len = if self.buf_len < 56 { 56 - self.buf_len } else { 120 - self.buf_len };
        self.update(&pad[..pad_len]);
        self.update(&bit_len.to_be_bytes());
        let mut out = [0_u8; 32];
        for (idx, word) in self.state.into_iter().enumerate() {
            out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub(crate) fn finalize_hex(self) -> String {
        hex_encode(&self.finalize())
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut sched = [0_u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            sched[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = sched[i - 15].rotate_right(7) ^ sched[i - 15].rotate_right(18) ^ (sched[i - 15] >> 3);
            let s1 = sched[i - 2].rotate_right(17) ^ sched[i - 2].rotate_right(19) ^ (sched[i - 2] >> 10);
            sched[i] = sched[i - 16].wrapping_add(s0).wrapping_add(sched[i - 7]).wrapping_add(s1);
        }
        let mut work = *state;
        for (&k_val, &w_val) in SHA256_K.iter().zip(&sched) {
            let s1 = work[4].rotate_right(6) ^ work[4].rotate_right(11) ^ work[4].rotate_right(25);
            let ch = (work[4] & work[5]) ^ ((!work[4]) & work[6]);
            let t1 = work[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(k_val).wrapping_add(w_val);
            let s0 = work[0].rotate_right(2) ^ work[0].rotate_right(13) ^ work[0].rotate_right(22);
            let maj = (work[0] & work[1]) ^ (work[0] & work[2]) ^ (work[1] & work[2]);
            let t2 = s0.wrapping_add(maj);

            work[7] = work[6];
            work[6] = work[5];
            work[5] = work[4];
            work[4] = work[3].wrapping_add(t1);
            work[3] = work[2];
            work[2] = work[1];
            work[1] = work[0];
            work[0] = t1.wrapping_add(t2);
        }
        for (dst, val) in state.iter_mut().zip(work) {
            *dst = dst.wrapping_add(val);
        }
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finalize()
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0_u8; 64];
    if key.len() > 64 {
        let digest = sha256(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_buf = Vec::with_capacity(64 + msg.len());
    for byte in k_block {
        inner_buf.push(byte ^ 0x36);
    }
    inner_buf.extend_from_slice(msg);
    let inner_hash = sha256(&inner_buf);

    let mut outer_buf = [0_u8; 96];
    for (idx, byte) in k_block.into_iter().enumerate() {
        outer_buf[idx] = byte ^ 0x5c;
    }
    outer_buf[64..].copy_from_slice(&inner_hash);
    sha256(&outer_buf)
}

pub(crate) fn hex_hmac_sha256_pub(key: &[u8], msg: &[u8]) -> String {
    hex_hmac_sha256(key, msg)
}

fn hex_hmac_sha256(key: &[u8], msg: &[u8]) -> String {
    let mac = hmac_sha256(key, msg);
    let mut out = String::with_capacity(64);
    for b in mac {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn read_cpu_info() -> (String, u32) {
    let raw = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut model = String::new();
    let mut count: u32 = 0;
    for line in raw.lines() {
        if line.starts_with("processor") {
            count += 1;
        } else if model.is_empty()
            && let Some((_, val)) = line.split_once(':')
            && line.starts_with("model name")
        {
            val.trim().clone_into(&mut model);
        }
    }
    if model.is_empty() {
        "Unknown CPU".clone_into(&mut model);
    }
    (model, count.max(1))
}

fn read_mem_mib() -> (u64, u64) {
    let raw = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0_u64;
    let mut avail_kb = 0_u64;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
        }
    }
    (total_kb / 1024, avail_kb / 1024)
}

fn detect_gpus(ram_total_mib: u64) -> Vec<NodeGpu> {
    // Hardware GPU topology is static across a process's lifetime; cache it in a `OnceLock` so
    // `Ping` telemetry RPCs reflect true sub-millisecond Thunderbolt RTT instead of spawning
    // `llama-server --list-devices` (~150-250 ms Vulkan init) on every health check.
    static CACHED_GPUS: std::sync::OnceLock<Vec<NodeGpu>> = std::sync::OnceLock::new();
    CACHED_GPUS.get_or_init(|| detect_gpus_uncached(ram_total_mib)).clone()
}

fn detect_gpus_uncached(ram_total_mib: u64) -> Vec<NodeGpu> {
    // Tier 1: Query `llama-server --list-devices`, which enumerates real ggml Vulkan/CUDA/ROCm
    // devices alongside their exact allocatable VRAM in MiB (no `vulkaninfo` dependency needed).
    if Path::new("/usr/bin/llama-server").is_file()
        && let Ok(out) = Command::new("/usr/bin/llama-server").arg("--list-devices").output()
        && out.status.success()
    {
        let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let parsed = parse_llama_devices(&combined);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    // Tier 2: Fall back to `vulkaninfo --summary` when installed.
    let mut gpus = Vec::new();
    if Path::new("/usr/bin/vulkaninfo").is_file()
        && let Ok(out) = Command::new("/usr/bin/vulkaninfo").arg("--summary").output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let mut cur_name: Option<String> = None;
        let mut cur_discrete = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("deviceName") {
                if let Some(name) = cur_name.take() {
                    push_vulkan_gpu(&mut gpus, name, cur_discrete, ram_total_mib);
                }
                cur_name = val.split_once('=').map(|(_, v)| v.trim().to_owned());
                cur_discrete = false;
            } else if trimmed.starts_with("deviceType") && trimmed.contains("DISCRETE_GPU") {
                cur_discrete = true;
            }
        }
        if let Some(name) = cur_name.take() {
            push_vulkan_gpu(&mut gpus, name, cur_discrete, ram_total_mib);
        }
    }
    if !gpus.is_empty() {
        return gpus;
    }

    // Tier 3: Sysfs DRM hardware fallback so integrated/discrete GPUs are never reported as absent.
    detect_gpus_from_sysfs(ram_total_mib)
}

fn parse_llama_devices(output: &str) -> Vec<NodeGpu> {
    let mut gpus = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((tag, rest)) = trimmed.split_once(':') else { continue };
        let tag_lower = tag.trim().to_ascii_lowercase();
        let is_gpu_backend = tag_lower.starts_with("vulkan")
            || tag_lower.starts_with("cuda")
            || tag_lower.starts_with("rocm")
            || tag_lower.starts_with("hip")
            || tag_lower.starts_with("sycl")
            || tag_lower.starts_with("metal");
        if !is_gpu_backend {
            continue;
        }
        let rest = rest.trim();
        let lower = rest.to_ascii_lowercase();
        if lower.contains("llvmpipe") || lower.contains("lavapipe") {
            continue;
        }
        // Expected format: "Intel(R) Iris(R) Xe Graphics (TGL GT2) (11730 MiB, 10557 MiB free)"
        let Some(open_paren) = rest.rfind('(') else { continue };
        let name = rest[..open_paren].trim().to_owned();
        if name.is_empty() {
            continue;
        }
        let mem_part = &rest[open_paren + 1..];
        let vram_mib = mem_part
            .split(|c: char| !c.is_ascii_digit())
            .find(|tok| !tok.is_empty())
            .and_then(|tok| tok.parse::<u64>().ok())
            .unwrap_or(0);
        let name_lower = name.to_ascii_lowercase();
        let vendor = if name_lower.contains("nvidia") {
            "NVIDIA"
        } else if name_lower.contains("amd") || name_lower.contains("radeon") {
            "AMD"
        } else if name_lower.contains("intel") {
            "Intel"
        } else {
            "GPU"
        };
        let discrete = tag_lower.starts_with("cuda")
            || vendor == "NVIDIA"
            || (vendor == "Intel" && name_lower.contains("arc"))
            || (vendor == "AMD" && (name_lower.contains("rx ") || name_lower.contains("pro ")));
        gpus.push(NodeGpu { name, vendor: vendor.to_owned(), vram_mib, discrete });
    }
    gpus
}

fn detect_gpus_from_sysfs(ram_total_mib: u64) -> Vec<NodeGpu> {
    let mut gpus = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else { return gpus };
    let mut cards: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("card") && !n.contains('-') && n[4..].bytes().all(|b| b.is_ascii_digit())
            })
        })
        .collect();
    cards.sort();
    for card in cards {
        let vendor_hex = fs::read_to_string(card.join("device/vendor")).unwrap_or_default();
        let vendor_hex = vendor_hex.trim();
        let (vendor, default_name, discrete_default) = match vendor_hex {
            "0x8086" => ("Intel", "Intel Graphics", false),
            "0x10de" => ("NVIDIA", "NVIDIA GPU", true),
            "0x1002" => ("AMD", "AMD Radeon Graphics", false),
            _ => continue,
        };
        let sysfs_vram = fs::read_to_string(card.join("device/mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&b| b > 0)
            .map(|b| b / (1024 * 1024));
        let discrete = discrete_default || sysfs_vram.is_some_and(|v| v >= 2048);
        let vram_mib = sysfs_vram
            .or_else(|| probe_drm_vram_mib(vendor))
            .unwrap_or_else(|| if discrete { 8192 } else { (ram_total_mib / 2).min(8192) });
        gpus.push(NodeGpu { name: default_name.to_owned(), vendor: vendor.to_owned(), vram_mib, discrete });
    }
    gpus
}

fn push_vulkan_gpu(gpus: &mut Vec<NodeGpu>, name: String, discrete: bool, ram_total_mib: u64) {
    if name.to_ascii_lowercase().contains("llvmpipe") || name.to_ascii_lowercase().contains("lavapipe") {
        return;
    }
    let lower = name.to_ascii_lowercase();
    let vendor = if lower.contains("nvidia") {
        "NVIDIA"
    } else if lower.contains("amd") || lower.contains("radeon") {
        "AMD"
    } else if lower.contains("intel") {
        "Intel"
    } else {
        "GPU"
    };
    let vram_mib =
        probe_drm_vram_mib(vendor).unwrap_or_else(|| if discrete { 8192 } else { (ram_total_mib / 2).min(8192) });
    gpus.push(NodeGpu { name, vendor: vendor.to_owned(), vram_mib, discrete });
}

fn probe_drm_vram_mib(vendor: &str) -> Option<u64> {
    if vendor == "NVIDIA"
        && Path::new("/usr/bin/nvidia-smi").is_file()
        && let Ok(out) = Command::new("/usr/bin/nvidia-smi")
            .args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"])
            .output()
        && out.status.success()
        && let Ok(mib) = String::from_utf8_lossy(&out.stdout).trim().lines().next().unwrap_or("").trim().parse::<u64>()
    {
        return Some(mib);
    }
    if let Ok(cards) = fs::read_dir("/sys/class/drm") {
        for entry in cards.flatten() {
            let vram = entry.path().join("device/mem_info_vram_total");
            if let Ok(raw) = fs::read_to_string(vram)
                && let Ok(bytes) = raw.trim().parse::<u64>()
                && bytes > 0
            {
                return Some(bytes / (1024 * 1024));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long an answer may take before it counts as none. Generous: a busy machine is not what these tests are about.
    const ANSWER_LIMIT: Duration = Duration::from_secs(30);

    /// A worker in a thread of this process, on a port of this PC that the system chose.
    struct TestWorker {
        port: u16,
        stop: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<Result<(), String>>,
    }

    impl TestWorker {
        /// Start it. It listens when this returns.
        fn start(state: &Arc<ClusterRuntimeState>) -> Self {
            let (ready, bound) = std::sync::mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let (stopped, state) = (Arc::clone(&stop), Arc::clone(state));
            let thread = std::thread::spawn(move || {
                run_worker_daemon_with_notify("127.0.0.1", 0, None, &state, &stopped, Some(ready))
            });
            let port = bound.recv_timeout(ANSWER_LIMIT).unwrap().unwrap().port();
            Self { port, stop, thread }
        }

        /// Start one that only has a secret.
        fn with_secret(secret: &str) -> Self {
            let cfg = ClusterConfig {
                role: ClusterRole::Worker,
                shared_secret: secret.to_owned(),
                ..ClusterConfig::default()
            };
            Self::start(&Arc::new(ClusterRuntimeState::from_config(&cfg, None, None)))
        }

        fn endpoint(&self) -> String {
            format!("127.0.0.1:{}", self.port)
        }

        fn end(self) {
            self.stop.store(true, Ordering::Relaxed);
            self.thread.join().unwrap().unwrap();
        }
    }

    #[allow(clippy::too_many_arguments)] // concise test fixture builder
    fn sample_node(
        hostname: &str,
        address: &str,
        cores: u32,
        ram_mib: u64,
        vram_mib: u64,
        discrete: bool,
        build_slots: u32,
        ram_export_gib: u32,
        transport: ClusterTransport,
        paired: bool,
    ) -> ClusterNodeInfo {
        ClusterNodeInfo {
            hostname: hostname.to_owned(),
            address: address.to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            llm_rpc_port: Some(DEFAULT_LLM_RPC_PORT),
            media_encode_ready: true,
            gpu_offload_ready: true,
            cpu_model: "NeoDesk Compute CPU".to_owned(),
            cpu_cores: cores,
            ram_total_mib: ram_mib,
            ram_available_mib: ram_mib * 3 / 4,
            gpus: vec![NodeGpu {
                name: if discrete { "NVIDIA L40S".to_owned() } else { "Intel Iris Xe".to_owned() },
                vendor: if discrete { "NVIDIA".to_owned() } else { "Intel".to_owned() },
                vram_mib,
                discrete,
            }],
            thunderbolt_ifaces: vec!["thunderbolt0".to_owned()],
            fabric_bridge_up: transport == ClusterTransport::Thunderbolt,
            rtt_us: 120,
            build_slots,
            ram_pool_export_gib: ram_export_gib,
            transport,
            paired,
            build_scheduler: (hostname == "node-1").then(|| format!("{address}:{DEFAULT_SCCACHE_SCHEDULER_PORT}")),
            nvme_hostnqn: None,
            node_id: node_id_from_seed(hostname),
            role: if hostname == "node-1" { ClusterRole::Coordinator } else { ClusterRole::Worker },
        }
    }

    #[test]
    fn fabric_cidr_and_ip_derivation_are_deterministic_and_strictly_validated() {
        let c1 = fabric_cidr_for_machine_id("a1b2c3d4e5f6");
        let c2 = fabric_cidr_for_machine_id("a1b2c3d4e5f6");
        let c3 = fabric_cidr_for_machine_id("different-machine-id");
        assert_eq!(c1, c2);
        assert_ne!(c1, c3);
        assert!(is_valid_cluster_cidr(&c1));
        assert!(is_valid_cluster_cidr(&c3));
        assert!(is_valid_cluster_ip("10.240.1.1"));
        assert!(is_valid_cluster_ip("10.240.254.254"));
        assert!(!is_valid_cluster_ip("0.0.0.0"));
        assert!(!is_valid_cluster_ip("127.0.0.1"));
        assert!(!is_valid_cluster_ip("192.168.1.5"));
        assert!(!is_valid_cluster_ip("10.240.0.1"));
        assert!(!is_valid_cluster_ip("10.240.1.0"));
        assert!(!is_valid_cluster_ip("10.240.255.1"));
        assert!(!is_valid_cluster_ip("10.240.1.255"));
        assert!(!is_valid_cluster_cidr("192.168.1.5/24"));
        assert!(!is_valid_cluster_cidr("10.240.0.0/16"));
        assert!(!is_valid_cluster_cidr("10.240.1.2/24"));
    }

    #[test]
    fn pool_aggregation_scales_linearly_from_1_to_2_to_4_nodes() {
        let n1 =
            sample_node("node-1", "10.240.10.1", 8, 16_384, 8_192, false, 8, 4, ClusterTransport::Thunderbolt, true);
        let n2 =
            sample_node("node-2", "10.240.10.2", 8, 16_384, 8_192, false, 8, 4, ClusterTransport::Thunderbolt, true);
        let n3 =
            sample_node("node-3", "10.240.10.3", 8, 16_384, 8_192, false, 8, 4, ClusterTransport::Thunderbolt, true);
        let n4 =
            sample_node("node-4", "10.240.10.4", 8, 16_384, 8_192, true, 8, 4, ClusterTransport::Thunderbolt, true);

        let p1 = ClusterPoolSummary::aggregate(std::slice::from_ref(&n1));
        assert_eq!(p1.node_count, 1);
        assert_eq!(p1.total_cpu_cores, 8);
        assert_eq!(p1.total_ram_mib, 16_384);
        assert_eq!(p1.total_vram_mib, 8_192);
        assert_eq!(p1.total_build_slots, 8);
        assert_eq!(p1.pooled_remote_ram_gib, 4);
        assert_eq!(p1.llm_rpc_endpoints.len(), 1);
        assert_eq!(p1.active_build_scheduler.as_deref(), Some("10.240.10.1:10600"));

        let p2 = ClusterPoolSummary::aggregate(&[n1.clone(), n2.clone()]);
        assert_eq!(p2.node_count, 2);
        assert_eq!(p2.total_cpu_cores, p1.total_cpu_cores * 2);
        assert_eq!(p2.total_ram_mib, p1.total_ram_mib * 2);
        assert_eq!(p2.total_vram_mib, p1.total_vram_mib * 2);
        assert_eq!(p2.total_build_slots, p1.total_build_slots * 2);
        assert_eq!(p2.pooled_remote_ram_gib, p1.pooled_remote_ram_gib * 2);
        assert_eq!(p2.llm_rpc_endpoints, vec!["10.240.10.1:50052", "10.240.10.2:50052"]);

        let p4 = ClusterPoolSummary::aggregate(&[n1.clone(), n2.clone(), n3.clone(), n4.clone()]);
        assert_eq!(p4.node_count, 4);
        assert_eq!(p4.total_cpu_cores, p1.total_cpu_cores * 4);
        assert_eq!(p4.total_ram_mib, p1.total_ram_mib * 4);
        assert_eq!(p4.total_vram_mib, p1.total_vram_mib * 4);
        assert_eq!(p4.total_build_slots, p1.total_build_slots * 4);
        assert_eq!(p4.pooled_remote_ram_gib, p1.pooled_remote_ram_gib * 4);
        assert_eq!(
            p4.llm_rpc_endpoints,
            vec!["10.240.10.1:50052", "10.240.10.2:50052", "10.240.10.3:50052", "10.240.10.4:50052"]
        );
        assert!(p4.strongest_gpu_node.as_deref().is_some_and(|s| s.contains("NVIDIA L40S")));

        // An un-paired Ethernet node is strictly excluded from pool totals.
        let unpaired_lan = sample_node(
            "rogue-lan",
            "192.168.1.99",
            32,
            65_536,
            24_576,
            true,
            32,
            16,
            ClusterTransport::Ethernet,
            false,
        );
        let p_filtered = ClusterPoolSummary::aggregate(&[n1, n2, n3, n4, unpaired_lan]);
        assert_eq!(p_filtered, p4);

        let argv = p4.build_llama_server_argv(Path::new("/models/qwen-72b.gguf"), 8080);
        assert!(argv.contains(&"--rpc".to_owned()));
        assert!(argv.contains(&"10.240.10.1:50052,10.240.10.2:50052,10.240.10.3:50052,10.240.10.4:50052".to_owned()));
    }

    #[test]
    fn pairing_code_expiry_and_constant_time_verification() {
        let offer = PairingOffer::generate_at(1_700_000_000).expect("csprng pairing offer");
        assert_eq!(offer.code.len(), 6);
        assert!(offer.code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(offer.expires_unix, 1_700_000_000 + PAIRING_CODE_TTL_SECS);
        assert_eq!(offer.failed_attempts, 0);

        // Valid within [0, 120) seconds.
        assert!(!offer.is_expired_at(1_700_000_000));
        assert!(!offer.is_expired_at(1_700_000_119));
        assert!(offer.verify_at(&offer.code, 1_700_000_000));
        assert!(offer.verify_at(&offer.code, 1_700_000_119));

        // Wrong code or non-6-digit formats always fail.
        let wrong_code = if offer.code == "000000" { "000001" } else { "000000" };
        assert!(!offer.verify_at(wrong_code, 1_700_000_010));
        assert!(!offer.verify_at("12345", 1_700_000_010));
        assert!(!offer.verify_at("abcdef", 1_700_000_010));
        assert!(!offer.verify_at("", 1_700_000_010));

        // Expired at exactly +120s and beyond, even with the exact right code.
        assert!(offer.is_expired_at(1_700_000_120));
        assert!(!offer.verify_at(&offer.code, 1_700_000_120));
        assert!(!offer.verify_at(&offer.code, 1_700_000_500));

        // Persistence writes 0600 and drops stale expired offers automatically.
        let td = tempfile::tempdir().unwrap();
        let offer_path = td.path().join("pairing-offer.json");
        let fresh = PairingOffer::generate().expect("fresh offer");
        fresh.save(&offer_path).unwrap();
        assert_eq!(fs::metadata(&offer_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(PairingOffer::load_valid(&offer_path), Some(fresh));

        offer.save(&offer_path).unwrap();
        assert!(PairingOffer::load_valid(&offer_path).is_none());
        assert!(!offer_path.exists());
    }

    #[test]
    fn pairing_brute_force_burns_offer_after_5_wrong_guesses_and_rate_limits_per_ip() {
        let td = tempfile::tempdir().unwrap();
        let offer_path = td.path().join("pairing-offer.json");
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&cfg, None, Some(offer_path.clone()));
        let offer = state.create_pairing_offer().expect("create offer");
        assert!(offer_path.is_file());

        let wrong_code = if offer.code == "000000" { "000001" } else { "000000" };
        let host_ip = "192.168.1.10";

        let make_speke_attempt = |code: &str, peer_ip_str: &str, server_nonce: &str, server_pub_hex: &str| {
            let s_pub = hex_decode_32(server_pub_hex).expect("valid server_pub");
            let base = speke_base_point(code, host_ip, peer_ip_str);
            let mut c_scalar = [0_u8; 32];
            fill_random_bytes(&mut c_scalar).unwrap();
            let c_pub = x25519_scalar_mul(c_scalar, base);
            let k = x25519_scalar_mul(c_scalar, s_pub);
            let client_nonce = try_generate_hex_nonce(32).unwrap();
            let c_pub_hex = hex_encode(&c_pub);
            let (_, client_proof, _) =
                speke_derive_keys(&k, server_pub_hex, &c_pub_hex, server_nonce, &client_nonce, host_ip, peer_ip_str);
            (client_nonce, c_pub_hex, client_proof)
        };

        // 1. Per-source-IP sliding window rate-limits after 3 failures within 10 s AND returns 400 ms throttle delay.
        let attacker_a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 200));
        for attempt in 1..=3 {
            let RpcResponse::PairChallenge { server_nonce, server_pub } =
                evaluate_pair_challenge(&state, attacker_a, host_ip)
            else {
                panic!("challenge expected on attempt {attempt}");
            };
            let (client_nonce, c_pub_hex, bad_proof) =
                make_speke_attempt(wrong_code, "192.168.1.200", &server_nonce, &server_pub);
            let (resp, delay) = evaluate_pair_complete(
                &state,
                attacker_a,
                host_ip,
                DEFAULT_CONTROL_PORT,
                &server_nonce,
                &client_nonce,
                &c_pub_hex,
                &bad_proof,
                "attacker-a",
                DEFAULT_CONTROL_PORT,
            );
            assert!(matches!(resp, RpcResponse::Error { .. }), "attempt {attempt} must fail");
            assert_eq!(delay, Duration::from_millis(PAIRING_WRONG_GUESS_DELAY_MS));
        }
        // 4th attempt from attacker_a is immediately rejected by the 3/10s per-IP rate limiter!
        match evaluate_pair_challenge(&state, attacker_a, host_ip) {
            RpcResponse::Error { message } => assert!(message.contains("too many failed"), "got: {message}"),
            other => panic!("expected rate-limit error, got {other:?}"),
        }

        // 2. Two more wrong guesses from distinct IPs reach MAX_PAIRING_ATTEMPTS (5) -> IMMEDIATELY burns the offer!
        for oct in [201_u8, 202] {
            let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, oct));
            let RpcResponse::PairChallenge { server_nonce, server_pub } = evaluate_pair_challenge(&state, ip, host_ip)
            else {
                panic!("challenge expected before 5th wrong guess");
            };
            let ip_s = ip.to_string();
            let (client_nonce, c_pub_hex, bad_proof) =
                make_speke_attempt(wrong_code, &ip_s, &server_nonce, &server_pub);
            let (resp, delay) = evaluate_pair_complete(
                &state,
                ip,
                host_ip,
                DEFAULT_CONTROL_PORT,
                &server_nonce,
                &client_nonce,
                &c_pub_hex,
                &bad_proof,
                "attacker-b",
                DEFAULT_CONTROL_PORT,
            );
            assert!(matches!(resp, RpcResponse::Error { .. }));
            assert_eq!(delay, Duration::from_millis(PAIRING_WRONG_GUESS_DELAY_MS));
        }

        // Offer MUST be burned in memory AND removed from disk immediately after 5 wrong guesses!
        assert!(state.active_pairing_offer().is_none(), "offer must be burned after 5 wrong guesses");
        assert!(!offer_path.exists(), "burned pairing-offer.json must be deleted from disk");

        // Even the EXACT right 6-digit code from a brand-new never-rate-limited IP MUST now be REJECTED!
        let legit_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 55));
        assert!(matches!(evaluate_pair_challenge(&state, legit_ip, host_ip), RpcResponse::Error { .. }));
        let fake_nonce = try_generate_hex_nonce(32).unwrap();
        let client_nonce = try_generate_hex_nonce(32).unwrap();
        let fake_pub = hex_encode(&speke_base_point(&offer.code, host_ip, "192.168.1.55"));
        let (resp, _) = evaluate_pair_complete(
            &state,
            legit_ip,
            host_ip,
            DEFAULT_CONTROL_PORT,
            &fake_nonce,
            &client_nonce,
            &fake_pub,
            &"0".repeat(64),
            "legit-laptop",
            DEFAULT_CONTROL_PORT,
        );
        assert!(matches!(resp, RpcResponse::Error { .. }), "exact right code must be rejected once offer is burned");
    }

    #[test]
    fn llm_rpc_bind_addr_strictly_refuses_wildcard_and_lan() {
        assert_eq!(safe_llm_rpc_bind_addr("10.240.12.34", None), Some("10.240.12.34".to_owned()));
        assert_eq!(safe_llm_rpc_bind_addr("127.0.0.1", None), Some("127.0.0.1".to_owned()));
        // Never bind unauthenticated ggml-rpc-server to 0.0.0.0, ::, or LAN when nd-cluster0 is down.
        for unsafe_bind in ["0.0.0.0", "::", "192.168.1.42", "10.0.0.5", "8.8.8.8"] {
            assert_eq!(safe_llm_rpc_bind_addr(unsafe_bind, None), None, "must refuse {unsafe_bind}");
            assert_eq!(
                safe_llm_rpc_bind_addr(unsafe_bind, Some("192.168.1.1")),
                None,
                "must refuse non-fabric fallback for {unsafe_bind}"
            );
            // When nd-cluster0 is up, strictly redirect to verified 10.240.x.y.
            assert_eq!(safe_llm_rpc_bind_addr(unsafe_bind, Some("10.240.44.55")), Some("10.240.44.55".to_owned()));
        }
    }

    #[test]
    fn transport_aware_trust_rejects_unpaired_lan_allows_thunderbolt_and_paired_lan_and_revokes_cleanly() {
        let cluster_secret = "ClusterSharedSecret12345";
        let mut cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: cluster_secret.to_owned(),
            peers: vec!["10.240.12.34:44710".to_owned(), "192.168.1.50:44710".to_owned()],
            ..ClusterConfig::default()
        };

        let tb_ip = IpAddr::V4(Ipv4Addr::new(10, 240, 12, 34));
        let lan_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50));

        // H4: secret_for_endpoint NEVER returns shared_secret for unpaired LAN / public hosts!
        assert_eq!(cfg.secret_for_endpoint("10.240.12.34:44710"), Some(cluster_secret));
        assert_eq!(cfg.secret_for_endpoint("127.0.0.1:44710"), Some(cluster_secret));
        assert_eq!(cfg.secret_for_endpoint("192.168.1.50:44710"), None);
        assert_eq!(cfg.secret_for_endpoint("10.0.0.9:44710"), None);
        assert_eq!(cfg.secret_for_endpoint("8.8.8.8:44710"), None);

        // Physical Thunderbolt authenticates cleanly with shared secret, rejects wrong secret.
        assert_eq!(
            authorize_rpc_peer(tb_ip, cluster_secret, cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::TrustedFabric
        );
        assert_eq!(
            authorize_rpc_peer(tb_ip, "wrong-secret", cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::Unauthorized
        );

        // Un-paired LAN peer is strictly rejected EVEN IF it supplies the cluster secret!
        assert_eq!(
            authorize_rpc_peer(lan_ip, cluster_secret, cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::UnpairedLan
        );
        // Un-paired LAN peer is also omitted from trusted_pool_endpoints.
        let trusted_before = cfg.trusted_pool_endpoints();
        assert_eq!(trusted_before.len(), 1);
        assert_eq!(trusted_before[0].0, "10.240.12.34:44710");

        // Explicitly pair the LAN peer -> now authenticates with its dedicated per-peer token.
        let lan_token = "DedicatedLanPeerToken987";
        cfg.add_paired_lan_peer(PairedLanPeer {
            address: "192.168.1.50".to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            hostname: "studio-lan".to_owned(),
            peer_token: lan_token.to_owned(),
            paired_unix: 1_700_000_000,
        });
        assert!(cfg.is_lan_peer_paired("192.168.1.50:44710"));
        assert_eq!(cfg.secret_for_endpoint("192.168.1.50:44710"), Some(lan_token));
        assert_eq!(
            authorize_rpc_peer(lan_ip, lan_token, cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::PairedLan
        );
        assert_eq!(
            authorize_rpc_peer(lan_ip, cluster_secret, cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::Unauthorized
        );
        assert_eq!(cfg.trusted_pool_endpoints().len(), 2);

        // 1-click revoke immediately invalidates access & records revoked_peers.
        assert!(cfg.revoke_peer("192.168.1.50"));
        assert!(!cfg.is_lan_peer_paired("192.168.1.50"));
        assert!(cfg.is_peer_revoked("192.168.1.50"));
        assert_eq!(cfg.secret_for_endpoint("192.168.1.50:44710"), None);
        assert_eq!(
            authorize_rpc_peer(lan_ip, lan_token, cluster_secret, &cfg.paired_lan_peers),
            RpcAuthDecision::UnpairedLan
        );
        assert!(!cfg.revoke_peer("192.168.1.50"));

        // Revoking a Thunderbolt peer rotates shared_secret immediately and blocks secret_for_endpoint!
        let old_secret = cfg.shared_secret.clone();
        let outcome = cfg.revoke_peer_detailed("10.240.12.34").expect("revoke tb");
        assert!(outcome.removed);
        assert!(outcome.rotated_secret);
        assert_ne!(cfg.shared_secret, old_secret);
        assert!(cfg.is_peer_revoked("10.240.12.34"));
        assert_eq!(cfg.secret_for_endpoint("10.240.12.34:44710"), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // full end-to-end TCP LAN pairing, wire-audit, replay & revocation test
    fn lan_pairing_rpc_flow_end_to_end_zero_plaintext_replay_protection_and_revocation() {
        let cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Studio Cluster".to_owned(),
            shared_secret: "ClusterSecret12345678901".to_owned(),
            ..ClusterConfig::default()
        };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        // Force LAN pairing gate on loopback to exercise the full TCP LAN security model end-to-end.
        {
            let mut g = state.inner.lock().unwrap();
            g.enforce_lan_pairing_on_loopback = true;
            g.pairing_wrong_guess_delay = Duration::from_millis(10); // fast in this flow test; 400ms tested above
        }

        let worker = TestWorker::start(&state);
        let (ep, port) = (worker.endpoint(), worker.port);

        // 1. Before pairing: read-only Discover reports "Available to Pair", while Ping & Encode are REJECTED.
        let avail = probe_available_peer(&ep, ANSWER_LIMIT).expect("discover succeeds read-only");
        assert!(!avail.paired);
        assert_eq!(avail.status_label, "Available to Pair");

        let ping_err = probe_peer(&ep, &cfg.shared_secret, ANSWER_LIMIT).expect_err("unpaired rejected");
        assert!(ping_err.contains("unpaired LAN peer"), "unexpected error: {ping_err}");
        let enc_err = send_chunk_to_peer(&ep, &cfg.shared_secret, 0, "mp4", ClusterCodec::H264, b"x")
            .expect_err("encode rejected");
        assert!(enc_err.contains("unpaired LAN peer"), "unexpected encode error: {enc_err}");

        // 2. Pairing without an offer or with an expired/wrong 6-digit code fails.
        assert!(pair_with_lan_peer(&ep, "123456", port, ANSWER_LIMIT).is_err());
        state.set_pairing_offer(PairingOffer {
            code: "654321".to_owned(),
            created_unix: 100,
            expires_unix: 220,
            failed_attempts: 0,
            issued_challenges: 0,
        });
        assert!(pair_with_lan_peer(&ep, "654321", port, ANSWER_LIMIT).is_err());

        // 3. Valid 6-digit pairing offer succeeds via 2-step challenge-response (zero plaintext code/token on wire!).
        let offer = state.create_pairing_offer().expect("create offer");
        let wrong = if offer.code == "111111" { "222222" } else { "111111" };
        assert!(pair_with_lan_peer(&ep, wrong, port, ANSWER_LIMIT).is_err());
        let paired = pair_with_lan_peer(&ep, &offer.code, port, ANSWER_LIMIT).expect("pairing succeeds");
        assert_eq!(paired.address, "127.0.0.1");
        assert_eq!(paired.peer_token.len(), 64, "derived HMAC-SHA256 peer_token is 256-bit hex");
        assert_eq!(state.paired_lan_peers()[0].peer_token, paired.peer_token, "both sides derived identical token");
        assert!(pair_with_lan_peer(&ep, &offer.code, port, ANSWER_LIMIT).is_err(), "single-use code consumed");

        // 4. Verify wire messages contain NEITHER the 6-digit code NOR the derived peer_token!
        let sample_complete_json = serde_json::to_string(&RpcRequest::PairComplete {
            server_nonce: "a".repeat(64),
            client_nonce: "b".repeat(64),
            client_pub: hex_encode(&speke_base_point(&offer.code, "127.0.0.1", "127.0.0.1")),
            client_proof: "c".repeat(64),
            requester_hostname: "peer".to_owned(),
            requester_control_port: port,
        })
        .unwrap();
        assert!(!sample_complete_json.contains(&offer.code), "6-digit code must never appear on wire");
        assert!(!sample_complete_json.contains(&paired.peer_token), "peer_token must never appear on wire");

        let sample_approved_json = serde_json::to_string(&RpcResponse::PairApproved {
            hostname: "host".to_owned(),
            cluster_name: "Studio".to_owned(),
            control_port: port,
            server_proof: "d".repeat(64),
        })
        .unwrap();
        assert!(!sample_approved_json.contains(&paired.peer_token), "PairApproved must not transmit peer_token");

        // 5. Now Ping authenticates cleanly using per-request timestamped nonce MAC!
        let info = probe_peer(&ep, &paired.peer_token, ANSWER_LIMIT).expect("paired peer authenticates");
        assert!(info.paired);
        assert!(info.cpu_cores >= 1);

        // 6. H2 Replay protection: replaying the EXACT same Ping auth envelope is REJECTED, and stale ts is REJECTED!
        let now = unix_now_secs();
        let replay_auth =
            RpcAuth::sign_at(&paired.peer_token, "ping", "", "0123456789abcdef0123456789abcdef".to_owned(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&state, IpAddr::V4(Ipv4Addr::LOCALHOST), "ping", "", &replay_auth, now),
            RpcAuthDecision::PairedLan
        );
        assert_eq!(
            verify_state_rpc_auth_at(&state, IpAddr::V4(Ipv4Addr::LOCALHOST), "ping", "", &replay_auth, now),
            RpcAuthDecision::Replay
        );
        let stale_auth = RpcAuth::sign_at(
            &paired.peer_token,
            "ping",
            "",
            "fedcba9876543210fedcba9876543210".to_owned(),
            now.saturating_sub(AUTH_MAX_SKEW_SECS + 5),
        );
        assert_eq!(
            verify_state_rpc_auth_at(&state, IpAddr::V4(Ipv4Addr::LOCALHOST), "ping", "", &stale_auth, now),
            RpcAuthDecision::Unauthorized
        );

        // 7. Revoke immediately invalidates access without restarting the daemon!
        assert!(state.revoke_peer("127.0.0.1"));
        let revoked_err = probe_peer(&ep, &paired.peer_token, ANSWER_LIMIT).expect_err("revoked rejected");
        assert!(
            revoked_err.contains("revoked") || revoked_err.contains("unpaired LAN peer"),
            "unexpected revoked error: {revoked_err}"
        );

        worker.end();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // tests every beacon field mutation, ±30s skew, replay & zero-secret probe
    fn thunderbolt_beacon_signs_all_fields_blocks_replay_and_never_leaks_secret() {
        // Verify RFC 4231 / FIPS 180-4 SHA-256 test vector ("abc").
        let digest = sha256(b"abc");
        let mut hex = String::with_capacity(64);
        for b in digest {
            let _ = write!(hex, "{b:02x}");
        }
        assert_eq!(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        let coord_cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "Thunderbolt Rig".to_owned(),
            shared_secret: "tb-coord-test-0000000000".to_owned(),
            ..ClusterConfig::default()
        };
        let worker_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Fresh Laptop".to_owned(),
            shared_secret: "InitialRandomSecret99999".to_owned(),
            ..ClusterConfig::default()
        };
        let coord_state = ClusterRuntimeState::from_config(&coord_cfg, None, None);
        let worker_state = ClusterRuntimeState::from_config(&worker_cfg, None, None);

        let coord_ip = Ipv4Addr::new(10, 240, 10, 1);
        let worker_ip = Ipv4Addr::new(10, 240, 10, 2);
        let coord_src = SocketAddr::new(IpAddr::V4(coord_ip), DEFAULT_DISCOVERY_PORT);
        let worker_src = SocketAddr::new(IpAddr::V4(worker_ip), DEFAULT_DISCOVERY_PORT);

        // H4: Mutating ANY canonical field in ThunderboltBeacon invalidates the HMAC!
        let valid = ThunderboltBeacon::build(
            "announce",
            "10.240.10.2",
            DEFAULT_CONTROL_PORT,
            ClusterRole::Worker,
            "Thunderbolt Rig",
            &coord_cfg.shared_secret,
        )
        .expect("build beacon");
        let now = valid.timestamp_sec;
        assert!(valid.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        let json_str = serde_json::to_string(&valid).unwrap();
        assert!(!json_str.contains(&coord_cfg.shared_secret), "beacon JSON must never contain shared_secret");
        assert!(!json_str.contains("cable_secret"), "cable_secret field must not exist");

        let mut tampered = valid.clone();
        tampered.kind = "reply".to_owned();
        assert!(!tampered.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        let mut tampered = valid.clone();
        tampered.control_port = 12345;
        assert!(!tampered.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        let mut tampered = valid.clone();
        tampered.role = ClusterRole::Coordinator;
        assert!(!tampered.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        let mut tampered = valid.clone();
        tampered.timestamp_sec = now + 1;
        assert!(!tampered.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        let mut tampered = valid.clone();
        tampered.hostname = "evil".to_owned();
        assert!(!tampered.verify_auth_tag_at(&coord_cfg.shared_secret, now));
        // Timestamp outside ±30 s window MUST fail!
        assert!(!valid.verify_auth_tag_at(&coord_cfg.shared_secret, now + AUTH_MAX_SKEW_SECS + 1));
        assert!(!valid.verify_auth_tag_at(&coord_cfg.shared_secret, now.saturating_sub(AUTH_MAX_SKEW_SECS + 1)));

        // Reject any beacon arriving from a non-Thunderbolt LAN IP.
        let lan_src = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)), DEFAULT_DISCOVERY_PORT);
        assert!(
            process_thunderbolt_beacon_datagram_at(
                &serde_json::to_vec(&valid).unwrap(),
                lan_src,
                coord_ip,
                DEFAULT_CONTROL_PORT,
                &coord_state,
                now,
            )
            .is_none()
        );

        // B3: Unauthenticated `announce` with wrong secret MUST get None — NEVER hand back shared_secret!
        let unauth_announce = ThunderboltBeacon::build(
            "announce",
            "10.240.10.2",
            DEFAULT_CONTROL_PORT,
            ClusterRole::Worker,
            &worker_cfg.cluster_name,
            &worker_cfg.shared_secret,
        )
        .unwrap();
        assert!(
            process_thunderbolt_beacon_datagram_at(
                &serde_json::to_vec(&unauth_announce).unwrap(),
                worker_src,
                coord_ip,
                DEFAULT_CONTROL_PORT,
                &coord_state,
                unauth_announce.timestamp_sec,
            )
            .is_none(),
            "unauthenticated announce must NEVER trigger secret handover"
        );

        // Domain-separated Thunderbolt-only probe (`tb-probe` -> `tb-probe-ack`) carries ZERO secrets!
        let probe = ThunderboltBeacon::build_probe(
            "tb-probe",
            "10.240.10.2",
            DEFAULT_CONTROL_PORT,
            ClusterRole::Worker,
            &worker_cfg.cluster_name,
        )
        .unwrap();
        let Some(BeaconOutcome::Reply(ack)) = process_thunderbolt_beacon_datagram_at(
            &serde_json::to_vec(&probe).unwrap(),
            worker_src,
            coord_ip,
            DEFAULT_CONTROL_PORT,
            &coord_state,
            probe.timestamp_sec,
        ) else {
            panic!("coordinator must reply tb-probe-ack over 10.240.x.y");
        };
        assert_eq!(ack.kind, "tb-probe-ack");
        let ack_json = serde_json::to_string(&ack).unwrap();
        assert!(!ack_json.contains(&coord_cfg.shared_secret), "tb-probe-ack must never contain shared_secret");

        // Replaying the exact same tb-probe nonce is rejected!
        assert!(
            process_thunderbolt_beacon_datagram_at(
                &serde_json::to_vec(&probe).unwrap(),
                worker_src,
                coord_ip,
                DEFAULT_CONTROL_PORT,
                &coord_state,
                probe.timestamp_sec,
            )
            .is_none(),
            "replayed beacon nonce must be rejected"
        );

        // Worker receiving tb-probe-ack after sending a probe triggers verified TCP ThunderboltBootstrap (not UDP secret adoption).
        worker_state.inner.lock().unwrap().last_tb_probe_sent = Some(Instant::now());
        let outcome = process_thunderbolt_beacon_datagram_at(
            &serde_json::to_vec(&ack).unwrap(),
            coord_src,
            worker_ip,
            DEFAULT_CONTROL_PORT,
            &worker_state,
            ack.timestamp_sec,
        );
        assert_eq!(
            outcome,
            Some(BeaconOutcome::BootstrapFromCoordinator { endpoint: format!("10.240.10.1:{DEFAULT_CONTROL_PORT}") })
        );

        // Authenticated announce registers peer once and rejects exact nonce replay!
        let valid_bytes = serde_json::to_vec(&valid).unwrap();
        let first = process_thunderbolt_beacon_datagram_at(
            &valid_bytes,
            worker_src,
            coord_ip,
            DEFAULT_CONTROL_PORT,
            &coord_state,
            now,
        );
        assert!(matches!(first, Some(BeaconOutcome::Reply(ref b)) if b.kind == "reply"));
        assert_eq!(coord_state.discovered_tb_peers().len(), 1);
        assert!(
            process_thunderbolt_beacon_datagram_at(
                &valid_bytes,
                worker_src,
                coord_ip,
                DEFAULT_CONTROL_PORT,
                &coord_state,
                now,
            )
            .is_none(),
            "replayed authenticated beacon nonce must be rejected"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // tests TB bootstrap trust boundaries + BuildPoolJoin helper minting
    fn thunderbolt_bootstrap_and_build_pool_join_enforce_strict_fabric_trust_boundaries() {
        let coord_cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "Thunderbolt Rig".to_owned(),
            shared_secret: "tb-coord-test-0000000000".to_owned(),
            paired_lan_peers: vec![PairedLanPeer {
                address: "192.168.1.50".to_owned(),
                control_port: DEFAULT_CONTROL_PORT,
                hostname: "lan-peer".to_owned(),
                peer_token: "LanPeerSecretToken123456".to_owned(),
                paired_unix: 1_700_000_000,
            }],
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&coord_cfg, None, None);
        let first_worker_id = node_id_from_seed("worker-b-hostnqn");
        let second_worker_id = node_id_from_seed("worker-c-hostnqn");

        // B3: ThunderboltBootstrap MUST reject LAN, loopback, missing node_id, and bridge-down!
        state.inner.lock().unwrap().fabric_bridge_up_override = Some(true);
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
                44710,
                "lan",
                44710,
                &first_worker_id,
                None,
                None,
            ),
            RpcResponse::Error { .. }
        ));
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                44710,
                "local",
                44710,
                &first_worker_id,
                None,
                None,
            ),
            RpcResponse::Error { .. }
        ));
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2)),
                44710,
                "tb-w",
                44710,
                "",
                None,
                None,
            ),
            RpcResponse::Error { .. }
        ));

        // Bridge down -> rejected even from 10.240.10.2!
        state.inner.lock().unwrap().fabric_bridge_up_override = Some(false);
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2)),
                44710,
                "tb",
                44710,
                &first_worker_id,
                None,
                None,
            ),
            RpcResponse::Error { .. }
        ));

        // Bridge up + Coordinator + non-revoked 10.240.10.2 -> mints dedicated 256-bit per-peer token!
        state.inner.lock().unwrap().fabric_bridge_up_override = Some(true);
        let tb_token_b = match evaluate_thunderbolt_bootstrap(
            &state,
            IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2)),
            44710,
            "tb-w",
            44710,
            &first_worker_id,
            None,
            None,
        ) {
            RpcResponse::ThunderboltBootstrapped { peer_token, .. } => {
                assert_eq!(peer_token.len(), 64, "per-peer TB token must be 256-bit hex");
                assert_ne!(peer_token, coord_cfg.shared_secret, "must NOT share global secret");
                peer_token
            }
            other => panic!("expected ThunderboltBootstrapped, got {other:?}"),
        };

        // Onboard worker C (10.240.10.3) -> gets a DISTINCT per-peer token!
        let tb_token_c = match evaluate_thunderbolt_bootstrap(
            &state,
            IpAddr::V4(Ipv4Addr::new(10, 240, 10, 3)),
            44710,
            "tb-c",
            44710,
            &second_worker_id,
            None,
            None,
        ) {
            RpcResponse::ThunderboltBootstrapped { peer_token, .. } => {
                assert_ne!(peer_token, tb_token_b);
                peer_token
            }
            other => panic!("expected ThunderboltBootstrapped for C, got {other:?}"),
        };

        // Revoked Thunderbolt peer B -> rejected immediately (by IP AND node_id)!
        assert!(state.revoke_peer("10.240.10.2"));
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2)),
                44710,
                "tb-w",
                44710,
                &first_worker_id,
                None,
                None,
            ),
            RpcResponse::Error { .. }
        ));

        // M3 + H5: BuildPoolJoin strictly requires verified 10.240.x.y socket IP, canonical body HMAC,
        // AND worker_ip == peer_ip, and returns minted (server_jwt_token, client_token) from helper!
        state.set_build_creds_minter(Some(Arc::new(|wip: &str| {
            let mock_stdout = format!("server_jwt_token=jwt.for.{wip}\nclient_token=client_tok_abc123\n");
            parse_worker_build_creds_output(&mock_stdout, "http://10.240.10.1:10600")
        })));

        let lan_auth = RpcAuth::sign("LanPeerSecretToken123456", "build-pool-join", "10.240.10.9").unwrap();
        assert!(matches!(
            evaluate_build_pool_join(&state, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), &lan_auth, "10.240.10.9"),
            RpcResponse::Error { message } if message.contains("Thunderbolt")
        ));
        let local_auth = RpcAuth::sign(&tb_token_c, "build-pool-join", "10.240.10.9").unwrap();
        assert!(matches!(
            evaluate_build_pool_join(&state, IpAddr::V4(Ipv4Addr::LOCALHOST), &local_auth, "10.240.10.9"),
            RpcResponse::Error { message } if message.contains("Thunderbolt")
        ));
        // Thunderbolt peer 10.240.10.3 attempting to impersonate 10.240.10.4 -> REJECTED!
        let mismatch_auth = RpcAuth::sign(&tb_token_c, "build-pool-join", "10.240.10.4").unwrap();
        assert!(matches!(
            evaluate_build_pool_join(&state, IpAddr::V4(Ipv4Addr::new(10, 240, 10, 3)), &mismatch_auth, "10.240.10.4"),
            RpcResponse::Error { message } if message.contains("match")
        ));
        // Tampered worker_ip after signing -> REJECTED by canonical body HMAC!
        let tampered_auth = RpcAuth::sign(&tb_token_c, "build-pool-join", "10.240.10.99").unwrap();
        assert!(matches!(
            evaluate_build_pool_join(&state, IpAddr::V4(Ipv4Addr::new(10, 240, 10, 3)), &tampered_auth, "10.240.10.3"),
            RpcResponse::Error { message } if message.contains("unauthorized")
        ));
        // Authenticated Thunderbolt worker C (10.240.10.3) receives valid (server_jwt_token, client_token)!
        let ok_auth = RpcAuth::sign(&tb_token_c, "build-pool-join", "10.240.10.3").unwrap();
        match evaluate_build_pool_join(&state, IpAddr::V4(Ipv4Addr::new(10, 240, 10, 3)), &ok_auth, "10.240.10.3") {
            RpcResponse::BuildPoolCredentials { scheduler_url, client_token, server_jwt_token } => {
                assert_eq!(scheduler_url, "http://10.240.10.1:10600");
                assert_eq!(client_token, "client_tok_abc123");
                assert_eq!(server_jwt_token, "jwt.for.10.240.10.3");
            }
            other => panic!("expected BuildPoolCredentials, got {other:?}"),
        }
    }

    #[test]
    fn local_control_socket_revokes_peer_rotates_secret_and_blocks_rejoin() {
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("cluster.toml");
        let sock_path = td.path().join("neodesk-cluster/daemon.sock");

        let initial_secret = "InitialThunderboltSec123".to_owned();
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: initial_secret.clone(),
            peers: vec!["10.240.10.2:44710".to_owned()],
            ..ClusterConfig::default()
        };
        cfg.save(&cfg_path).unwrap();

        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, Some(cfg_path.clone()), None));
        state.set_control_socket_path(Some(sock_path.clone()));
        state.inner.lock().unwrap().discovered_tb_peers.push(DiscoveredPeer {
            hostname: "tb-worker".to_owned(),
            address: "10.240.10.2".to_owned(),
            control_port: 44710,
            transport: ClusterTransport::Thunderbolt,
            paired: true,
            status_label: "Trusted Thunderbolt".to_owned(),
            node_id: None,
        });

        let worker = TestWorker::start(&state);

        // Verify Unix control socket permissions are strictly 0600!
        assert_eq!(fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777, 0o600);

        // Send RevokePeer over local Unix socket -> immediate eviction + secret rotation!
        assert!(notify_daemon_revoke("10.240.10.2", Some(&sock_path)));
        assert_eq!(state.discovered_tb_peers(), Vec::<DiscoveredPeer>::new());
        assert!(state.revoked_peers().contains(&"10.240.10.2".to_owned()));
        let rotated = state.shared_secret();
        assert_ne!(rotated, initial_secret, "revoking TB peer must rotate shared_secret");

        // Revoked TB peer cannot auto-re-register via UDP beacon even with rotated secret!
        let rejoin = ThunderboltBeacon::build(
            "announce",
            "10.240.10.2",
            44710,
            ClusterRole::Worker,
            "NeoDesk Cluster",
            &rotated,
        )
        .unwrap();
        let src = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2)), DEFAULT_DISCOVERY_PORT);
        assert!(
            process_thunderbolt_beacon_datagram(
                &serde_json::to_vec(&rejoin).unwrap(),
                src,
                Ipv4Addr::new(10, 240, 10, 1),
                worker.port,
                &state,
            )
            .is_none()
        );
        assert_eq!(state.discovered_tb_peers(), Vec::<DiscoveredPeer>::new());

        // Unrevoke over Unix control socket cleanly clears the revoked entry!
        assert!(notify_daemon_unrevoke("10.240.10.2", Some(&sock_path)));
        assert!(!state.revoked_peers().contains(&"10.240.10.2".to_owned()));
        assert!(!notify_daemon_unrevoke("10.240.10.2", Some(&sock_path)), "second unrevoke returns false");

        worker.end();
        assert!(!sock_path.exists(), "control socket cleaned up on daemon stop");
    }

    #[test]
    fn user_sccache_config_backup_install_and_restore() {
        let td = tempfile::tempdir().unwrap();
        let dirs = XdgDirs {
            home: td.path().to_path_buf(),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: None,
        };

        assert_eq!(parse_helper_client_token("ok\nclient_token=tok_abc_123\n"), Some("tok_abc_123".to_owned()));
        assert_eq!(parse_helper_client_token("client_token=bad\"quote\n"), None);
        assert_eq!(parse_helper_client_token("no token here"), None);

        // Pre-existing user-authored sccache config is backed up to config.neodesk-bak and restored cleanly.
        let sccache_dir = dirs.config_home.join("sccache");
        fs::create_dir_all(&sccache_dir).unwrap();
        let cfg_path = sccache_dir.join("config");
        let bak_path = sccache_dir.join("config.neodesk-bak");
        let original = "[cache.disk]\nsize = \"10G\"\n";
        fs::write(&cfg_path, original).unwrap();

        install_user_sccache_config(&dirs, "10.240.10.1", "tok_xyz_999").expect("install sccache config");
        assert_eq!(fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&bak_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), original);
        let written = fs::read_to_string(&cfg_path).unwrap();
        assert!(written.starts_with(NEODESK_SCCACHE_HEADER));
        assert!(written.contains("scheduler_url = \"http://10.240.10.1:10600\""));
        assert!(written.contains("token = \"tok_xyz_999\""));

        // Non-cluster scheduler IP rejected!
        assert!(install_user_sccache_config(&dirs, "192.168.1.1", "tok_xyz_999").is_err());

        // Restore brings back the exact original user config and removes .neodesk-bak!
        restore_user_sccache_config(&dirs).expect("restore");
        assert!(!bak_path.exists());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), original);

        // When no original config existed, restore removes the NeoDesk-managed file cleanly.
        fs::remove_file(&cfg_path).unwrap();
        install_user_sccache_config(&dirs, "10.240.10.1", "tok_fresh_123").unwrap();
        assert!(!bak_path.exists());
        restore_user_sccache_config(&dirs).unwrap();
        assert!(!cfg_path.exists());
    }

    #[test]
    fn bounded_line_csprng_fail_closed_and_corrupt_config_never_wiped() {
        // M8: bounded line reading rejects > 64 KiB lines cleanly.
        let oversized = format!("{}\n", "A".repeat(70_000));
        let mut cursor = BufReader::new(oversized.as_bytes());
        assert!(read_bounded_line(&mut cursor, MAX_RPC_LINE_BYTES).is_err());

        // M9: CSPRNG failure fails closed with Err — NEVER falls back to "000000" or "AAAA...".
        let td = tempfile::tempdir().unwrap();
        let missing_rng = td.path().join("no-urandom");
        let empty_rng = td.path().join("empty-urandom");
        fs::write(&empty_rng, b"").unwrap();
        assert!(PairingOffer::generate_at_from(1_700_000_000, &missing_rng).is_err());
        assert!(PairingOffer::generate_at_from(1_700_000_000, &empty_rng).is_err());
        assert!(try_generate_cluster_secret_from(&missing_rng).is_err());
        assert!(try_generate_cluster_secret_from(&empty_rng).is_err());
        assert!(try_generate_hex_nonce_from(&missing_rng, 16).is_err());
        assert!(try_generate_hex_nonce_from(&empty_rng, 16).is_err());

        // M10 + L1: corrupt cluster.toml returns Err on load() and update() and is NEVER silently wiped!
        let cfg_path = td.path().join("neodesk/cluster.toml");
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        let corrupt = "role = [unclosed toml garbage ===\n";
        fs::write(&cfg_path, corrupt).unwrap();
        assert!(ClusterConfig::load(&cfg_path).is_err());
        assert!(
            ClusterConfig::update(&cfg_path, |c| {
                c.role = ClusterRole::Worker;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), corrupt, "corrupt cluster.toml must remain untouched");
        assert!(lock_path_for(&cfg_path).exists(), "advisory flock lockfile created");

        // H7 + M8 over real TCP: duplicate bind reports Err via on_bound channel, and >64 KiB line is rejected.
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let cfg = ClusterConfig::try_default().unwrap();
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(run_worker_daemon_with_notify("127.0.0.1", busy_port, None, &state, &stop, Some(tx)).is_err());
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err(), "bind error must be surfaced via channel");
        drop(occupied);

        let (tx2, rx2) = std::sync::mpsc::channel();
        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &state_bg, &stop_bg, Some(tx2));
        });
        let bound_addr = rx2.recv_timeout(Duration::from_secs(2)).unwrap().expect("daemon binds ephemeral port");

        let mut stream = TcpStream::connect(bound_addr).unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.write_all(&vec![b'x'; 70_000]);
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
        let mut resp = String::new();
        let mut br = BufReader::new(stream);
        let _ = br.read_line(&mut resp);
        assert!(resp.contains("65536") || resp.contains("error"), "oversized line must be rejected: {resp:?}");

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn ac_power_detection_and_sleep_inhibit_argv() {
        let td = tempfile::tempdir().unwrap();
        // Desktop with no power_supply entries -> treated as on AC power.
        assert!(is_on_ac_power_in(td.path()));

        // Laptop on battery -> Mains online=0 -> false.
        fs::create_dir_all(td.path().join("AC")).unwrap();
        fs::create_dir_all(td.path().join("BAT0")).unwrap();
        fs::write(td.path().join("AC/type"), "Mains\n").unwrap();
        fs::write(td.path().join("AC/online"), "0\n").unwrap();
        fs::write(td.path().join("BAT0/type"), "Battery\n").unwrap();
        assert!(!is_on_ac_power_in(td.path()));

        // Plugged into AC -> Mains online=1 -> true.
        fs::write(td.path().join("AC/online"), "1\n").unwrap();
        assert!(is_on_ac_power_in(td.path()));

        let argv = ac_sleep_inhibit_argv();
        assert_eq!(argv[0], "/usr/bin/systemd-inhibit");
        assert_eq!(argv[1], "--what=sleep:idle");
    }

    #[test]
    fn worker_daemon_authenticates_peers_and_rejects_bad_secret() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral port");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let secret = "ClusterTestSecret1234567".to_owned();
        let bg_secret = secret.clone();
        let handle = std::thread::spawn(move || {
            let _ = run_worker_daemon("127.0.0.1", port, None, &bg_secret, &stop_bg);
        });

        let ep = format!("127.0.0.1:{port}");
        let deadline = Instant::now() + ANSWER_LIMIT;
        let err = loop {
            match probe_peer(&ep, "wrong-secret", ANSWER_LIMIT) {
                Err(e) if e.contains("unauthorized") => break e,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => break e,
                Ok(_) => panic!("must reject wrong secret"),
            }
        };
        assert!(err.contains("unauthorized"), "unexpected probe error: {err}");

        let info = probe_peer(&ep, &secret, ANSWER_LIMIT).expect("valid secret must succeed");
        assert!(info.cpu_cores >= 1);
        assert!(info.ram_total_mib > 0);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn parses_llama_server_vulkan_and_cuda_device_vram_accurately() {
        let sample = "\
Available devices:
  Vulkan0: Intel(R) Iris(R) Xe Graphics (TGL GT2) (11730 MiB, 10557 MiB free)
  Vulkan1: llvmpipe (LLVM 21.1.0, 256 bits) (7600 MiB, 7600 MiB free)
  CUDA0: NVIDIA L40S (46068 MiB, 45200 MiB free)
";
        let gpus = parse_llama_devices(sample);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "Intel(R) Iris(R) Xe Graphics (TGL GT2)");
        assert_eq!(gpus[0].vendor, "Intel");
        assert_eq!(gpus[0].vram_mib, 11_730);
        assert!(!gpus[0].discrete);
        assert_eq!(gpus[1].name, "NVIDIA L40S");
        assert_eq!(gpus[1].vendor, "NVIDIA");
        assert_eq!(gpus[1].vram_mib, 46_068);
        assert!(gpus[1].discrete);
    }

    #[test]
    fn config_persistence_codecs_and_gpu_helpers() {
        use std::os::unix::fs::PermissionsExt as _;

        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("neodesk/cluster.toml");
        let default_cfg = ClusterConfig::load_or_default(&cfg_path);
        assert_eq!(default_cfg.role, ClusterRole::Off);
        assert_eq!(default_cfg.shared_secret.len(), 24);
        assert!(constant_time_eq(&default_cfg.shared_secret, &default_cfg.shared_secret));
        assert!(!constant_time_eq("abc", "abcd"));
        assert!(!constant_time_eq("abc", "abd"));

        let mut cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "Studio TB4".to_owned(),
            shared_secret: "SecretToken1234567890123".to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            llm_rpc_port: DEFAULT_LLM_RPC_PORT,
            peers: vec!["10.240.51.150:44710".to_owned()],
            trusted_tb_peers: Vec::new(),
            paired_lan_peers: vec![PairedLanPeer {
                address: "192.168.1.40".to_owned(),
                control_port: DEFAULT_CONTROL_PORT,
                hostname: "lan-worker".to_owned(),
                peer_token: "LanToken1234567890123456".to_owned(),
                paired_unix: 1_700_000_000,
            }],
            revoked_peers: Vec::new(),
            revoked_peer_records: Vec::new(),
            ram_pool_export_gib: 8,
            build_pool_role: Some("coordinator".to_owned()),
            enable_llm_rpc: true,
            enable_media_encode: true,
            enable_gpu_offload: true,
        };
        cfg.save(&cfg_path).expect("save cluster.toml");
        let mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(ClusterConfig::load_or_default(&cfg_path), cfg);
        cfg.role = ClusterRole::Worker;
        assert!(
            ClusterConfig::path(&XdgDirs {
                home: td.path().to_path_buf(),
                config_home: td.path().join("cfg"),
                data_home: td.path().join("data"),
                state_home: td.path().join("state"),
                cache_home: td.path().join("cache"),
                runtime_dir: None,
            })
            .ends_with("neodesk/cluster.toml")
        );

        for (raw, expected, ext) in [
            ("h264", ClusterCodec::H264, "ts"),
            ("x264", ClusterCodec::H264, "ts"),
            ("hevc", ClusterCodec::Hevc, "ts"),
            ("h265", ClusterCodec::Hevc, "ts"),
            ("av1", ClusterCodec::Av1, "mkv"),
            ("flac", ClusterCodec::Flac, "flac"),
            ("opus", ClusterCodec::Opus, "ogg"),
        ] {
            let c = ClusterCodec::parse(raw).expect(raw);
            assert_eq!(c, expected);
            assert_eq!(c.chunk_ext(), ext);
            assert_ne!(c.ffmpeg_args(), [] as [&str; 0]);
        }
        assert!(ClusterCodec::parse("raw-shell-inject").is_none());

        let local = ClusterNodeInfo::probe_local(DEFAULT_CONTROL_PORT, Some(DEFAULT_LLM_RPC_PORT));
        assert!(local.cpu_cores >= 1);
        assert!(local.encode_weight() >= 1);
        assert!(local.paired);
        assert!(is_valid_cluster_cidr(&local_fabric_cidr()));

        let mut gpus = Vec::new();
        push_vulkan_gpu(&mut gpus, "llvmpipe (LLVM)".to_owned(), false, 16_384);
        push_vulkan_gpu(&mut gpus, "Intel(R) Arc(TM) A770".to_owned(), true, 16_384);
        push_vulkan_gpu(&mut gpus, "AMD Radeon RX 7800 XT".to_owned(), true, 16_384);
        push_vulkan_gpu(&mut gpus, "Custom Accelerator".to_owned(), false, 8_192);
        assert_eq!(gpus.len(), 3);
        assert_eq!(gpus[0].vendor, "Intel");
        assert_eq!(gpus[1].vendor, "AMD");
        assert_eq!(gpus[2].vendor, "GPU");
        assert!(resolve_socket_addr("127.0.0.1").is_ok());
        assert!(resolve_socket_addr("127.0.0.1:44710").is_ok());
    }

    #[test]
    fn distributed_encode_round_trip() {
        let td = tempfile::tempdir().unwrap();
        if Path::new("/usr/bin/ffmpeg").is_file() && Path::new("/usr/bin/ffprobe").is_file() {
            let sample = td.path().join("sample.mp4");
            let encoded = td.path().join("out.mp4");
            let synth = Command::new("/usr/bin/ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=3:size=160x120:rate=15",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=3",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-c:a",
                    "aac",
                ])
                .arg(&sample)
                .status();
            if synth.is_ok_and(|s| s.success()) {
                let secret = "EncodeTestSecret12345678";
                let worker = TestWorker::with_secret(secret);
                let rep = distributed_encode(&sample, &encoded, ClusterCodec::H264, &[worker.endpoint()], secret)
                    .expect("distributed encode succeeds");
                assert!(rep.chunks >= 1);
                assert!(encoded.is_file() && fs::metadata(&encoded).unwrap().len() > 0);
                assert!(probe_media_duration(&encoded).unwrap_or(0.0) >= 2.0);

                worker.end();
            }
        }
    }

    #[test]
    fn rpc_error_paths_and_gpu_sysfs_fallback() {
        let td = tempfile::tempdir().unwrap();
        let missing = td.path().join("nope.mp4");
        let out = td.path().join("out.mp4");
        assert!(distributed_encode(&missing, &out, ClusterCodec::H264, &["127.0.0.1:1".to_owned()], "s").is_err());
        fs::write(&missing, b"not-media").unwrap();
        assert!(distributed_encode(&missing, &out, ClusterCodec::H264, &[], "s").is_err());
        assert!(probe_peer("127.0.0.1:1", "s", Duration::from_millis(50)).is_err());

        let mock_reply = |resp: RpcResponse, trailing: &'static [u8]| -> (String, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let ep = listener.local_addr().unwrap().to_string();
            let handle = std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut br = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let _ = br.read_line(&mut line);
                    if let Ok(RpcRequest::EncodeChunk { payload_len, .. }) = serde_json::from_str(&line) {
                        let _ = br.read_exact(&mut vec![0; payload_len]); // as a worker does before it answers
                    }
                    let _ = writeln!(stream, "{}", serde_json::to_string(&resp).unwrap());
                    let _ = stream.write_all(trailing);
                    let _ = stream.flush();
                }
            });
            (ep, handle)
        };

        let (ep_ok, h1) = mock_reply(
            RpcResponse::Encoded {
                chunk_index: 0,
                worker_hostname: "peer-a".to_owned(),
                elapsed_ms: 12,
                payload_len: 4,
            },
            b"DATA",
        );
        let (host, ms, bytes) = send_chunk_to_peer(&ep_ok, "sec", 0, "mp4", ClusterCodec::H264, b"IN").unwrap();
        assert_eq!((host.as_str(), ms, bytes.as_slice()), ("peer-a", 12, b"DATA".as_slice()));
        h1.join().unwrap();

        let (ep_err, h2) = mock_reply(RpcResponse::Error { message: "bad".to_owned() }, b"");
        assert!(send_chunk_to_peer(&ep_err, "sec", 0, "mp4", ClusterCodec::Hevc, b"IN").is_err());
        h2.join().unwrap();

        let (ep_pong, h3) =
            mock_reply(RpcResponse::Pong { node: ClusterNodeInfo::probe_local(DEFAULT_CONTROL_PORT, None) }, b"");
        assert!(send_chunk_to_peer(&ep_pong, "sec", 0, "mp4", ClusterCodec::Av1, b"IN").is_err());
        h3.join().unwrap();

        let (ep_big, h4) = mock_reply(
            RpcResponse::Encoded {
                chunk_index: 0,
                worker_hostname: "peer-a".to_owned(),
                elapsed_ms: 1,
                payload_len: MAX_CHUNK_BYTES + 1,
            },
            b"",
        );
        assert!(send_chunk_to_peer(&ep_big, "sec", 0, "mp4", ClusterCodec::Opus, b"IN").is_err());
        h4.join().unwrap();

        let (ep_unexp, h5) = mock_reply(
            RpcResponse::Encoded {
                chunk_index: 0,
                worker_hostname: "peer-a".to_owned(),
                elapsed_ms: 1,
                payload_len: 0,
            },
            b"",
        );
        assert!(probe_peer(&ep_unexp, "sec", ANSWER_LIMIT).is_err());
        h5.join().unwrap();

        // Real worker rejecting EncodeChunk with bad secret & zero-length payload
        let worker = TestWorker::with_secret("GoodSecret12345678901234");
        let ep = worker.endpoint();
        let refused = |secret: &str, chunk: &[u8]| {
            send_chunk_to_peer(&ep, secret, 0, "mp4", ClusterCodec::Flac, chunk).expect_err("refused")
        };
        let wrong = refused("WrongSecret", b"x");
        assert!(wrong.contains(auth_rejection_message(RpcAuthDecision::Unauthorized)), "{wrong}");
        let empty = refused("GoodSecret12345678901234", b"");
        assert!(empty.contains("invalid media chunk size"), "{empty}");
        worker.end();

        let _ = detect_gpus_from_sysfs(8192);
        let parsed = parse_llama_devices("CPU: ignore\nVulkan0: llvmpipe (100 MiB)\nVulkan1: no-parens\n");
        assert_eq!(parsed.len(), 0);
    }

    #[test]
    fn gpu_probe_and_argv_helpers_cover_error_and_empty_paths() {
        let _ = detect_gpus_uncached(8192);
        assert!(resolve_socket_addr("invalid host name:::99999").is_err());
        assert!(probe_media_duration(Path::new("/nonexistent/neodesk-missing.mp4")).is_err());
        assert!(encode_chunk_locally(b"not-valid-media", "mp4", ClusterCodec::H264).is_err());
        assert!(!is_valid_cluster_cidr("not-a-cidr"));
        assert!(!is_valid_cluster_cidr("192.168.1.1/24"));
        assert!(!is_valid_cluster_cidr("10.240.1.1/99"));

        let mut pool = ClusterPoolSummary::aggregate(&[ClusterNodeInfo::probe_local(DEFAULT_CONTROL_PORT, None)]);
        let argv_solo = pool.build_llama_server_argv(Path::new("/models/a.gguf"), 8080);
        assert!(!argv_solo.contains(&"--rpc".to_owned()));
        pool.llm_rpc_endpoints.push("10.240.51.150:50052".to_owned());
        let argv_rpc = pool.build_llama_server_argv(Path::new("/models/a.gguf"), 8080);
        assert!(argv_rpc.contains(&"--rpc".to_owned()));
        assert!(argv_rpc.contains(&"10.240.51.150:50052".to_owned()));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // verifies official RFC 7748 Sec 5.2 & 6.1 vectors + Curve25519 SPEKE PAKE
    fn rfc7748_curve25519_vectors_and_speke_pake_security() {
        // 1. Official RFC 7748 Section 5.2 Test Vector 1
        let k1 = hex_decode_32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4").unwrap();
        let u1 = hex_decode_32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c").unwrap();
        assert_eq!(
            hex_encode(&x25519_scalar_mul(k1, u1)),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );

        // 2. Official RFC 7748 Section 5.2 Test Vector 2
        let k2 = hex_decode_32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d").unwrap();
        let u2 = hex_decode_32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493").unwrap();
        assert_eq!(
            hex_encode(&x25519_scalar_mul(k2, u2)),
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"
        );

        // 3. Official RFC 7748 Section 5.2 Iterative Vector (1 iter & 1,000 iters)
        let mut base9 = [0_u8; 32];
        base9[0] = 9;
        let mut k = base9;
        let mut u = base9;
        let next = x25519_scalar_mul(k, u);
        assert_eq!(hex_encode(&next), "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
        u = k;
        k = next;
        for _ in 1..1_000 {
            let n = x25519_scalar_mul(k, u);
            u = k;
            k = n;
        }
        assert_eq!(hex_encode(&k), "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51");

        // 4. Official RFC 7748 Section 6.1 Diffie-Hellman Alice & Bob test vector
        let alice_priv = hex_decode_32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a").unwrap();
        let bob_priv = hex_decode_32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb").unwrap();
        let alice_pub = x25519_scalar_mul(alice_priv, base9);
        let bob_pub = x25519_scalar_mul(bob_priv, base9);
        assert_eq!(hex_encode(&alice_pub), "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        assert_eq!(hex_encode(&bob_pub), "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared_a = x25519_scalar_mul(alice_priv, bob_pub);
        let shared_b = x25519_scalar_mul(bob_priv, alice_pub);
        assert_eq!(shared_a, shared_b);
        assert_eq!(hex_encode(&shared_a), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

        // 5. Legendre symbol sanity + x25519_raw_mul_8 algebraic identity: (k/8) * (8 * 9) == k * 9!
        let mut two_bytes = [0_u8; 32];
        two_bytes[0] = 2;
        assert_ne!(Fe::from_bytes(&two_bytes).legendre_pow().to_bytes(), FE_ONE_BYTES, "2 is non-residue mod 2^255-19");
        let mut four_bytes = [0_u8; 32];
        four_bytes[0] = 4;
        assert_eq!(Fe::from_bytes(&four_bytes).legendre_pow().to_bytes(), FE_ONE_BYTES, "4 is square mod p");

        let clamped_a = clamp_x25519_scalar(alice_priv);
        let mut clamped_a_div_8 = [0_u8; 32];
        for i in 0..32 {
            clamped_a_div_8[i] = clamped_a[i] >> 3;
            if i + 1 < 32 {
                clamped_a_div_8[i] |= clamped_a[i + 1] << 5;
            }
        }
        let eight_times_9 = x25519_raw_mul_8(base9);
        assert_eq!(x25519_ladder_unclamped(clamped_a_div_8, eight_times_9), alice_pub);

        // 6. SPEKE PAKE: valid code succeeds, wrong code fails, small-order all-zero point rejected,
        //    and two sessions with the same code yield completely independent public keys & proofs!
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&cfg, None, None);
        state.inner.lock().unwrap().pairing_wrong_guess_delay = Duration::ZERO;
        let offer = PairingOffer {
            code: "482913".to_owned(),
            created_unix: unix_now_secs(),
            expires_unix: unix_now_secs() + 120,
            failed_attempts: 0,
            issued_challenges: 0,
        };
        state.set_pairing_offer(offer.clone());

        let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77));
        let host_ip = "192.168.1.10";
        let peer_ip_str = "192.168.1.77";

        // 6a. Offline transcript independence: two challenges for the SAME code have distinct S_pub & nonces.
        let RpcResponse::PairChallenge { server_nonce: sn1, server_pub: sp1 } =
            evaluate_pair_challenge(&state, peer_ip, host_ip)
        else {
            panic!("expected PairChallenge 1");
        };
        let RpcResponse::PairChallenge { server_nonce: sn2, server_pub: sp2 } =
            evaluate_pair_challenge(&state, peer_ip, host_ip)
        else {
            panic!("expected PairChallenge 2");
        };
        assert_ne!(sn1, sn2);
        assert_ne!(sp1, sp2, "ephemeral Curve25519 S_pub must randomize every challenge");
        // Verify candidate code cannot match without private scalar (base point != S_pub).
        let base_ok = speke_base_point(&offer.code, host_ip, peer_ip_str);
        assert_ne!(hex_encode(&base_ok), sp1);

        // 6b. All-zero client_pub (small-order attack) is strictly rejected!
        let zero_pub = hex_encode(&[0_u8; 32]);
        let (zero_resp, _) = evaluate_pair_complete(
            &state,
            peer_ip,
            host_ip,
            DEFAULT_CONTROL_PORT,
            &sn1,
            &try_generate_hex_nonce(32).unwrap(),
            &zero_pub,
            &"0".repeat(64),
            "attacker",
            DEFAULT_CONTROL_PORT,
        );
        assert!(matches!(zero_resp, RpcResponse::Error { .. }), "all-zero Curve25519 key must be rejected");

        // 6c. Wrong 6-digit code derives a different generator B' and fails SPEKE confirmation!
        let base_wrong = speke_base_point("000000", host_ip, peer_ip_str);
        assert_ne!(base_ok, base_wrong);
        let mut scalar_wrong = [0_u8; 32];
        fill_random_bytes(&mut scalar_wrong).unwrap();
        let pub_wrong = hex_encode(&x25519_scalar_mul(scalar_wrong, base_wrong));
        let k_wrong = x25519_scalar_mul(scalar_wrong, hex_decode_32(&sp2).unwrap());
        let nonce_wrong = try_generate_hex_nonce(32).unwrap();
        let (_, wrong_proof, _) =
            speke_derive_keys(&k_wrong, &sp2, &pub_wrong, &sn2, &nonce_wrong, host_ip, peer_ip_str);
        let (wrong_resp, _) = evaluate_pair_complete(
            &state,
            peer_ip,
            host_ip,
            DEFAULT_CONTROL_PORT,
            &sn2,
            &nonce_wrong,
            &pub_wrong,
            &wrong_proof,
            "wrong-peer",
            DEFAULT_CONTROL_PORT,
        );
        assert!(matches!(wrong_resp, RpcResponse::Error { .. }), "wrong code must fail SPEKE PAKE");

        // 6d. Correct 6-digit code completes mutual Curve25519 SPEKE PAKE and derives identical 256-bit peer_token!
        let RpcResponse::PairChallenge { server_nonce: sn3, server_pub: sp3 } =
            evaluate_pair_challenge(&state, peer_ip, host_ip)
        else {
            panic!("expected PairChallenge 3");
        };
        let mut scalar_ok = [0_u8; 32];
        fill_random_bytes(&mut scalar_ok).unwrap();
        let pub_ok = hex_encode(&x25519_scalar_mul(scalar_ok, base_ok));
        let k_ok = x25519_scalar_mul(scalar_ok, hex_decode_32(&sp3).unwrap());
        assert!(!is_all_zero_key(&k_ok));
        let nonce_ok = try_generate_hex_nonce(32).unwrap();
        let (client_token, client_proof, expected_server_proof) =
            speke_derive_keys(&k_ok, &sp3, &pub_ok, &sn3, &nonce_ok, host_ip, peer_ip_str);
        let (ok_resp, _) = evaluate_pair_complete(
            &state,
            peer_ip,
            host_ip,
            DEFAULT_CONTROL_PORT,
            &sn3,
            &nonce_ok,
            &pub_ok,
            &client_proof,
            "legit-peer",
            DEFAULT_CONTROL_PORT,
        );
        match ok_resp {
            RpcResponse::PairApproved { server_proof, .. } => {
                assert_eq!(server_proof, expected_server_proof, "server mutual-auth proof must match");
                assert_eq!(state.paired_lan_peers()[0].peer_token, client_token);
            }
            other => panic!("expected PairApproved, got {other:?}"),
        }
    }

    #[test]
    fn rpc_auth_canonical_body_rejects_parameter_and_payload_byte_tampering() {
        let token = "CanonicalBodySecretToken1234";
        let now = unix_now_secs();
        let good_payload = b"VIDEO_CHUNK_PAYLOAD_BYTES_123456";
        let good_sha = sha256_hex(good_payload);
        let other_sha = sha256_hex(b"VIDEO_CHUNK_PAYLOAD_BYTES_123457");
        let body_orig = encode_chunk_canonical_body(0, "mp4", ClusterCodec::H264, good_payload.len(), &good_sha);
        let auth =
            RpcAuth::sign_at(token, "encode-chunk", &body_orig, "0123456789abcdef0123456789abcdef".to_owned(), now);

        // Exact signed parameters + payload SHA-256 verify cleanly.
        assert!(auth.verify_at(token, "encode-chunk", &body_orig, now));

        // Modifying chunk_index, payload_len, input_ext, codec, OR payload_sha256 after signing MUST fail!
        let mod_idx = encode_chunk_canonical_body(1, "mp4", ClusterCodec::H264, good_payload.len(), &good_sha);
        let mod_len = encode_chunk_canonical_body(0, "mp4", ClusterCodec::H264, 2048, &good_sha);
        let mod_ext = encode_chunk_canonical_body(0, "mkv", ClusterCodec::H264, good_payload.len(), &good_sha);
        let mod_codec = encode_chunk_canonical_body(0, "mp4", ClusterCodec::Hevc, good_payload.len(), &good_sha);
        let mod_sha = encode_chunk_canonical_body(0, "mp4", ClusterCodec::H264, good_payload.len(), &other_sha);
        assert!(!auth.verify_at(token, "encode-chunk", &mod_idx, now));
        assert!(!auth.verify_at(token, "encode-chunk", &mod_len, now));
        assert!(!auth.verify_at(token, "encode-chunk", &mod_ext, now));
        assert!(!auth.verify_at(token, "encode-chunk", &mod_codec, now));
        assert!(!auth.verify_at(token, "encode-chunk", &mod_sha, now));

        // Modifying worker_ip on BuildPoolJoin after signing MUST fail immediately!
        let join_auth = RpcAuth::sign_at(
            token,
            "build-pool-join",
            "10.240.10.2",
            "abcdef0123456789abcdef0123456789".to_owned(),
            now,
        );
        assert!(join_auth.verify_at(token, "build-pool-join", "10.240.10.2", now));
        assert!(!join_auth.verify_at(token, "build-pool-join", "10.240.10.3", now));

        // Live TCP daemon rejects tampered EncodeChunk chunk_index AND single-byte flipped payload!
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: token.to_owned(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let addr = rx.recv_timeout(Duration::from_secs(2)).unwrap().expect("daemon bind");

        // (a) Tampered chunk_index after signing -> rejected before reading payload.
        let mut stream = TcpStream::connect(addr).unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let data_sha = sha256_hex(b"DATA");
        let signed_for_idx_0 = RpcAuth::sign(
            token,
            "encode-chunk",
            &encode_chunk_canonical_body(0, "mp4", ClusterCodec::H264, 4, &data_sha),
        )
        .unwrap();
        let tampered_req = RpcRequest::EncodeChunk {
            auth: signed_for_idx_0,
            chunk_index: 99, // tampered after signing!
            input_ext: "mp4".to_owned(),
            codec: ClusterCodec::H264,
            payload_len: 4,
            payload_sha256: data_sha,
        };
        writeln!(stream, "{}", serde_json::to_string(&tampered_req).unwrap()).unwrap();
        stream.write_all(b"DATA").unwrap();
        stream.flush().unwrap();
        let mut br = BufReader::new(stream);
        let resp_line = read_bounded_line(&mut br, MAX_RPC_LINE_BYTES).unwrap();
        match serde_json::from_str::<RpcResponse>(resp_line.trim()).unwrap() {
            RpcResponse::Error { message } => assert!(message.contains("unauthorized"), "got: {message}"),
            other => panic!("expected Error for tampered EncodeChunk header, got {other:?}"),
        }

        // (b) Valid signed header, but a SINGLE BYTE of the raw media payload is flipped in transit ->
        // MUST be immediately rejected with SHA-256 mismatch BEFORE invoking ffmpeg!
        let mut stream2 = TcpStream::connect(addr).unwrap();
        let _ = stream2.set_read_timeout(Some(Duration::from_secs(2)));
        let signed_payload = RpcAuth::sign(
            token,
            "encode-chunk",
            &encode_chunk_canonical_body(0, "mp4", ClusterCodec::H264, good_payload.len(), &good_sha),
        )
        .unwrap();
        let valid_header_req = RpcRequest::EncodeChunk {
            auth: signed_payload,
            chunk_index: 0,
            input_ext: "mp4".to_owned(),
            codec: ClusterCodec::H264,
            payload_len: good_payload.len(),
            payload_sha256: good_sha,
        };
        let mut flipped_payload = good_payload.to_vec();
        flipped_payload[7] ^= 0x01; // single-bit flip in raw media bytes!
        writeln!(stream2, "{}", serde_json::to_string(&valid_header_req).unwrap()).unwrap();
        stream2.write_all(&flipped_payload).unwrap();
        stream2.flush().unwrap();
        let mut br2 = BufReader::new(stream2);
        let resp_line2 = read_bounded_line(&mut br2, MAX_RPC_LINE_BYTES).unwrap();
        match serde_json::from_str::<RpcResponse>(resp_line2.trim()).unwrap() {
            RpcResponse::Error { message } => {
                assert!(message.contains("SHA-256"), "expected SHA-256 mismatch error, got: {message}");
            }
            other => panic!("expected Error for single-byte flipped media payload, got {other:?}"),
        }

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // full 3-node identical-hostname revocation, IP-change block, and unrevoke flow
    fn three_node_revocation_blocks_ip_change_and_keeps_innocent_worker_online() {
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("cluster.toml");
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "3-Node TB4 Pool".to_owned(),
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        cfg.save(&cfg_path).unwrap();

        let state = ClusterRuntimeState::from_config(&cfg, Some(cfg_path.clone()), None);
        {
            let mut g = state.inner.lock().unwrap();
            g.fabric_bridge_up_override = Some(true);
            g.disable_external_side_effects = true;
        }

        let ip_b = IpAddr::V4(Ipv4Addr::new(10, 240, 10, 2));
        let ip_b_new = IpAddr::V4(Ipv4Addr::new(10, 240, 10, 99));
        let ip_c = IpAddr::V4(Ipv4Addr::new(10, 240, 10, 3));
        let node_id_b = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:worker-b");
        let node_id_c = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:worker-c");

        // BLOCKER 1: BOTH Worker B and Worker C have the IDENTICAL installer-default hostname `"neodesk"`!
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_b, .. } = evaluate_thunderbolt_bootstrap(
            &state,
            ip_b,
            DEFAULT_CONTROL_PORT,
            "neodesk",
            DEFAULT_CONTROL_PORT,
            &node_id_b,
            Some("nqn.2014-08.org.nvmexpress:uuid:worker-b"),
            None,
        ) else {
            panic!("worker B bootstrap must succeed");
        };
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_c, .. } = evaluate_thunderbolt_bootstrap(
            &state,
            ip_c,
            DEFAULT_CONTROL_PORT,
            "neodesk",
            DEFAULT_CONTROL_PORT,
            &node_id_c,
            Some("nqn.2014-08.org.nvmexpress:uuid:worker-c"),
            None,
        ) else {
            panic!("worker C bootstrap must succeed");
        };
        assert_ne!(token_b, token_c, "each Thunderbolt peer must receive its own unique token");

        // Both B and C authenticate Ping cleanly before revocation.
        let now = unix_now_secs();
        let auth_first = RpcAuth::sign_at(&token_b, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        let auth_second = RpcAuth::sign_at(&token_c, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&state, ip_b, "ping", "", &auth_first, now),
            RpcAuthDecision::TrustedFabric
        );
        assert_eq!(
            verify_state_rpc_auth_at(&state, ip_c, "ping", "", &auth_second, now),
            RpcAuthDecision::TrustedFabric
        );

        // Attempting to revoke the AMBIGUOUS shared hostname `"neodesk"` MUST be refused (keeping both online)!
        let ambig_err = state.revoke_peer_detailed("neodesk").expect_err("ambiguous shared hostname must be refused");
        assert!(ambig_err.contains("ambiguous hostname"), "got: {ambig_err}");
        let mut disk_check = ClusterConfig::load(&cfg_path).expect("reload before revoke");
        assert!(disk_check.revoke_peer_detailed("neodesk").is_err());

        // (a) Revoke Worker B BY IP ("10.240.10.2"): persists ONLY IP and node_id — NEVER `"neodesk"`!
        assert!(state.revoke_peer("10.240.10.2"));
        let reloaded_cfg = ClusterConfig::load(&cfg_path).expect("reload cluster.toml");
        assert!(reloaded_cfg.revoked_peers.contains(&"10.240.10.2".to_owned()), "revoked IP must be persisted");
        assert!(reloaded_cfg.revoked_peers.contains(&node_id_b), "revoked node_id must be persisted");
        assert!(
            !reloaded_cfg.revoked_peers.contains(&"neodesk".to_owned()),
            "hostname MUST NEVER be persisted in revoked_peers!"
        );
        assert!(reloaded_cfg.trusted_tb_peer_for("10.240.10.2").is_none());
        assert!(reloaded_cfg.trusted_tb_peer_for("10.240.10.3").is_some(), "innocent worker C must stay trusted");

        // Reload into a brand-new ClusterRuntimeState (proving revocation & worker C's token survive restart!).
        let reloaded_state = ClusterRuntimeState::from_config(&reloaded_cfg, Some(cfg_path.clone()), None);
        {
            let mut g = reloaded_state.inner.lock().unwrap();
            g.fabric_bridge_up_override = Some(true);
            g.disable_external_side_effects = true;
        }

        // (b) Worker B changing its 10.240.x.y IP (and renaming its host) is STILL refused by ThunderboltBootstrap!
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &reloaded_state,
                ip_b_new,
                DEFAULT_CONTROL_PORT,
                "renamed-worker-b",
                DEFAULT_CONTROL_PORT,
                &node_id_b,
                None,
                None,
            ),
            RpcResponse::Error { message } if message.contains("revoked")
        ));
        // Worker B's old token is rejected from both its old IP and its new IP!
        let auth_revoked_old = RpcAuth::sign_at(&token_b, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&reloaded_state, ip_b, "ping", "", &auth_revoked_old, now),
            RpcAuthDecision::Revoked
        );
        let auth_revoked_moved = RpcAuth::sign_at(&token_b, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&reloaded_state, ip_b_new, "ping", "", &auth_revoked_moved, now),
            RpcAuthDecision::Unauthorized
        );

        // (c) Innocent Worker C (with IDENTICAL hostname `"neodesk"`) stays 100% online: BOTH Ping AND re-bootstrap succeed!
        let auth_innocent_after = RpcAuth::sign_at(&token_c, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&reloaded_state, ip_c, "ping", "", &auth_innocent_after, now),
            RpcAuthDecision::TrustedFabric
        );
        assert_eq!(reloaded_cfg.secret_for_endpoint("10.240.10.3:44710"), Some(token_c.as_str()));
        let reboot_body_c = thunderbolt_bootstrap_canonical_body(&node_id_c, &ip_c.to_string());
        let reboot_auth_c = RpcAuth::sign(&token_c, "thunderbolt-bootstrap", &reboot_body_c).unwrap();
        assert!(
            matches!(
                evaluate_thunderbolt_bootstrap(
                    &reloaded_state,
                    ip_c,
                    DEFAULT_CONTROL_PORT,
                    "neodesk",
                    DEFAULT_CONTROL_PORT,
                    &node_id_c,
                    None,
                    None,
                ),
                RpcResponse::Error { .. }
            ),
            "unauthenticated same-IP re-bootstrap for already-trusted worker C must be rejected"
        );
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_c_re, .. } = evaluate_thunderbolt_bootstrap(
            &reloaded_state,
            ip_c,
            DEFAULT_CONTROL_PORT,
            "neodesk",
            DEFAULT_CONTROL_PORT,
            &node_id_c,
            None,
            Some(&reboot_auth_c),
        ) else {
            panic!("innocent worker C authenticated re-bootstrap must succeed despite identical hostname neodesk");
        };
        assert_eq!(token_c_re, token_c, "re-bootstrap from same IP must preserve worker C's existing token");

        // (d) Un-revoking Worker B by IP (`unrevoke_peer("10.240.10.2")`) clears BOTH IP and linked `node_id_b`,
        // restoring B cleanly without hand-editing `cluster.toml`!
        assert!(reloaded_state.unrevoke_peer("10.240.10.2"));
        let after_allow_cfg = ClusterConfig::load(&cfg_path).expect("reload after unrevoke");
        assert!(!after_allow_cfg.is_peer_revoked("10.240.10.2"));
        assert!(!after_allow_cfg.is_peer_revoked(&node_id_b));
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_b_restored, .. } = evaluate_thunderbolt_bootstrap(
            &reloaded_state,
            ip_b,
            DEFAULT_CONTROL_PORT,
            "neodesk",
            DEFAULT_CONTROL_PORT,
            &node_id_b,
            None,
            None,
        ) else {
            panic!("unrevoked worker B must bootstrap cleanly again");
        };
        assert_ne!(token_b_restored, token_b, "restored worker B receives a fresh per-peer token");
        let auth_restored = RpcAuth::sign_at(&token_b_restored, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&reloaded_state, ip_b, "ping", "", &auth_restored, now),
            RpcAuthDecision::TrustedFabric
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // tests unauth spoof, wrong-token spoof, same-IP hijack, token preservation & auth migration
    fn thunderbolt_bootstrap_refuses_spoofed_node_id_and_preserves_live_peer() {
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "Anti-Spoof TB4 Pool".to_owned(),
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&cfg, None, None);
        {
            let mut g = state.inner.lock().unwrap();
            g.fabric_bridge_up_override = Some(true);
            g.disable_external_side_effects = true;
        }

        let ip_f = IpAddr::V4(Ipv4Addr::new(10, 240, 20, 2));
        let ip_attacker = IpAddr::V4(Ipv4Addr::new(10, 240, 20, 99));
        let node_id_f = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:peer-f");
        let node_id_g = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:peer-g");

        // Peer F onboards cleanly at IP1 with node_id = F.
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_f, .. } = evaluate_thunderbolt_bootstrap(
            &state,
            ip_f,
            DEFAULT_CONTROL_PORT,
            "peer-f",
            DEFAULT_CONTROL_PORT,
            &node_id_f,
            None,
            None,
        ) else {
            panic!("peer F initial bootstrap must succeed");
        };

        // Attacker at IP2 sends unauthenticated ThunderboltBootstrap spoofing node_id = F -> REFUSED!
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                ip_attacker,
                DEFAULT_CONTROL_PORT,
                "evil-spoof",
                DEFAULT_CONTROL_PORT,
                &node_id_f,
                None,
                None,
            ),
            RpcResponse::Error { message } if message.contains("already registered to another live peer")
        ));

        // Attacker at IP2 with a WRONG RpcAuth token -> STILL REFUSED!
        let wrong_auth = RpcAuth::sign(
            "WrongAttackerToken1234567890",
            "thunderbolt-bootstrap",
            &thunderbolt_bootstrap_canonical_body(&node_id_f, "10.240.20.99"),
        )
        .unwrap();
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                ip_attacker,
                DEFAULT_CONTROL_PORT,
                "evil-spoof",
                DEFAULT_CONTROL_PORT,
                &node_id_f,
                None,
                Some(&wrong_auth),
            ),
            RpcResponse::Error { message } if message.contains("already registered to another live peer")
        ));

        // Spoofing a DIFFERENT node_id from peer F's own IP without proof -> ALSO REFUSED!
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                ip_f,
                DEFAULT_CONTROL_PORT,
                "hijack-same-ip",
                DEFAULT_CONTROL_PORT,
                &node_id_g,
                None,
                None,
            ),
            RpcResponse::Error { message } if message.contains("already registered to another live peer")
        ));

        // Peer F's original IP and token remain 100% untouched and continue authenticating Ping!
        let now = unix_now_secs();
        let auth_f = RpcAuth::sign_at(&token_f, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(verify_state_rpc_auth_at(&state, ip_f, "ping", "", &auth_f, now), RpcAuthDecision::TrustedFabric);

        // Unauthenticated same-IP re-bootstrap for peer F MUST BE REFUSED (never hand out live token or mutate metadata)!
        assert!(matches!(
            evaluate_thunderbolt_bootstrap(
                &state,
                ip_f,
                DEFAULT_CONTROL_PORT,
                "hijack-metadata",
                44_999,
                &node_id_f,
                None,
                None,
            ),
            RpcResponse::Error { message } if message.contains("prove existing peer_token")
        ));

        // Authenticated same-IP re-bootstrap proving `token_f` succeeds and preserves `token_f`!
        let same_ip_auth = RpcAuth::sign(
            &token_f,
            "thunderbolt-bootstrap",
            &thunderbolt_bootstrap_canonical_body(&node_id_f, "10.240.20.2"),
        )
        .unwrap();
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_f_same, .. } = evaluate_thunderbolt_bootstrap(
            &state,
            ip_f,
            DEFAULT_CONTROL_PORT,
            "peer-f",
            DEFAULT_CONTROL_PORT,
            &node_id_f,
            None,
            Some(&same_ip_auth),
        ) else {
            panic!("authenticated same-IP re-bootstrap must succeed");
        };
        assert_eq!(token_f_same, token_f);

        // Legitimate peer F proving possession of `token_f` via `RpcAuth` CAN migrate to a new IP cleanly!
        let migrate_auth = RpcAuth::sign(
            &token_f,
            "thunderbolt-bootstrap",
            &thunderbolt_bootstrap_canonical_body(&node_id_f, "10.240.20.99"),
        )
        .unwrap();
        let RpcResponse::ThunderboltBootstrapped { peer_token: token_f_moved, .. } = evaluate_thunderbolt_bootstrap(
            &state,
            ip_attacker,
            DEFAULT_CONTROL_PORT,
            "peer-f",
            DEFAULT_CONTROL_PORT,
            &node_id_f,
            None,
            Some(&migrate_auth),
        ) else {
            panic!("authenticated IP migration proving existing peer_token must succeed");
        };
        assert_eq!(token_f_moved, token_f);
        let auth_f_new_ip = RpcAuth::sign_at(&token_f, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&state, ip_attacker, "ping", "", &auth_f_new_ip, now),
            RpcAuthDecision::TrustedFabric
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // tests unsolicited tb-probe-ack, existing-coordinator lock, and revoked coordinator rejection
    fn worker_rejects_unsolicited_rogue_probe_ack_and_preserves_trusted_coordinator() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("cluster.toml");
        let real_coord_ip = Ipv4Addr::new(10, 240, 10, 1);
        let rogue_ip = Ipv4Addr::new(10, 240, 10, 99);
        let worker_ip = Ipv4Addr::new(10, 240, 10, 2);
        let real_coord_node = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:real-coord");
        let rogue_node = node_id_from_seed("nqn.2014-08.org.nvmexpress:uuid:rogue-coord");
        let real_token = "RealCoordPerPeerToken0123456789ab".to_owned();

        // 1. Fresh worker WITHOUT an outstanding tb-probe rejects unsolicited tb-probe-ack!
        let fresh_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Worker Test".to_owned(),
            shared_secret: "WorkerLocalSecret1234567".to_owned(),
            ..ClusterConfig::default()
        };
        fresh_cfg.save(&cfg_path).unwrap();
        let fresh_state = ClusterRuntimeState::from_config(&fresh_cfg, Some(cfg_path.clone()), None);
        let rogue_ack = ThunderboltBeacon::build_probe(
            "tb-probe-ack",
            &rogue_ip.to_string(),
            DEFAULT_CONTROL_PORT,
            ClusterRole::Coordinator,
            "Evil Pool",
        )
        .unwrap();
        let rogue_bytes = serde_json::to_vec(&rogue_ack).unwrap();
        let rogue_src = SocketAddr::new(IpAddr::V4(rogue_ip), DEFAULT_DISCOVERY_PORT);
        assert!(
            process_thunderbolt_beacon_datagram(&rogue_bytes, rogue_src, worker_ip, DEFAULT_CONTROL_PORT, &fresh_state)
                .is_none(),
            "unsolicited tb-probe-ack without a recent worker tb-probe must be rejected"
        );

        // 2. Worker that ALREADY trusts a real coordinator (even with empty discovered_tb_peers after restart
        //    AND a simulated recent probe!) MUST reject rogue tb-probe-ack and refuse bootstrap overwrite!
        let paired_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Real Pool".to_owned(),
            shared_secret: "WorkerLocalSecret1234567".to_owned(),
            trusted_tb_peers: vec![TrustedTbPeer {
                node_id: real_coord_node.clone(),
                ip: real_coord_ip.to_string(),
                control_port: DEFAULT_CONTROL_PORT,
                hostname: "real-coord".to_owned(),
                peer_token: real_token.clone(),
                nvme_hostnqn: None,
            }],
            ..ClusterConfig::default()
        };
        paired_cfg.save(&cfg_path).unwrap();
        let paired_state = ClusterRuntimeState::from_config(&paired_cfg, Some(cfg_path.clone()), None);
        paired_state.inner.lock().unwrap().last_tb_probe_sent = Some(Instant::now());

        let rogue_ack2 = ThunderboltBeacon::build_probe(
            "tb-probe-ack",
            &rogue_ip.to_string(),
            DEFAULT_CONTROL_PORT,
            ClusterRole::Coordinator,
            "Evil Pool",
        )
        .unwrap();
        assert!(
            process_thunderbolt_beacon_datagram(
                &serde_json::to_vec(&rogue_ack2).unwrap(),
                rogue_src,
                worker_ip,
                DEFAULT_CONTROL_PORT,
                &paired_state,
            )
            .is_none(),
            "worker with an existing trusted coordinator must NEVER accept tb-probe-ack"
        );

        // Direct apply_worker_bootstrap_result MUST also refuse to overwrite memory or cluster.toml!
        let rogue_boot = ThunderboltBootstrapResult {
            hostname: "rogue".to_owned(),
            cluster_name: "Evil Pool".to_owned(),
            peer_token: "RogueToken0123456789abcdefghijkl".to_owned(),
            coordinator_node_id: real_coord_node,
            control_port: DEFAULT_CONTROL_PORT,
            coordinator_nvme_hostnqn: None,
        };
        assert!(apply_worker_bootstrap_result(&paired_state, "10.240.10.99:44710", &rogue_boot).is_err());

        // Real coordinator remains trusted and passes RpcAuth; rogue fails!
        let now = unix_now_secs();
        let real_auth = RpcAuth::sign_at(&real_token, "ping", "", try_generate_hex_nonce(16).unwrap(), now);
        assert_eq!(
            verify_state_rpc_auth_at(&paired_state, IpAddr::V4(real_coord_ip), "ping", "", &real_auth, now),
            RpcAuthDecision::TrustedFabric
        );
        let disk_cfg = ClusterConfig::load(&cfg_path).unwrap();
        assert_eq!(disk_cfg.trusted_tb_peers.len(), 1);
        assert_eq!(disk_cfg.trusted_tb_peers[0].ip, real_coord_ip.to_string());

        // 3. Fresh worker that DID send a probe rejects a bootstrap from a revoked coordinator node_id!
        let revoked_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Revoked Coord Test".to_owned(),
            shared_secret: "WorkerLocalSecret1234567".to_owned(),
            revoked_peers: vec![rogue_node.clone()],
            ..ClusterConfig::default()
        };
        revoked_cfg.save(&cfg_path).unwrap();
        let revoked_state = ClusterRuntimeState::from_config(&revoked_cfg, Some(cfg_path.clone()), None);
        revoked_state.inner.lock().unwrap().last_tb_probe_sent = Some(Instant::now());
        let revoked_boot = ThunderboltBootstrapResult {
            hostname: "rogue".to_owned(),
            cluster_name: "Evil".to_owned(),
            peer_token: "RogueToken0123456789abcdefghijkl".to_owned(),
            coordinator_node_id: rogue_node,
            control_port: DEFAULT_CONTROL_PORT,
            coordinator_nvme_hostnqn: None,
        };
        assert!(apply_worker_bootstrap_result(&revoked_state, "10.240.10.99:44710", &revoked_boot).is_err());
        assert_eq!(ClusterConfig::load(&cfg_path).unwrap().trusted_tb_peers, [] as [TrustedTbPeer; 0]);
    }

    #[test]
    fn slowloris_drip_feed_header_cut_off_at_total_deadline() {
        let secret = "SlowlorisTotalDeadlineSec1".to_owned();
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: secret.clone(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        {
            let mut g = state.inner.lock().unwrap();
            g.disable_external_side_effects = true;
            g.header_read_timeout = Duration::from_secs(1);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let addr = rx.recv_timeout(Duration::from_secs(2)).unwrap().expect("daemon bind");

        // Drip-feed 1 byte every 500 ms (which would keep a naive per-read 1s SO_RCVTIMEO alive forever!).
        let mut client = TcpStream::connect(addr).expect("connect slowloris socket");
        let mut reader = client.try_clone().expect("clone socket");
        let _ = reader.set_read_timeout(Some(Duration::from_secs(4)));
        let drip = b"{\"op\":\"discover\""; // deliberately incomplete header (no '\n')
        let started = Instant::now();
        let writer_handle = std::thread::spawn(move || {
            for &byte in drip {
                if client.write_all(&[byte]).is_err() {
                    break;
                }
                let _ = client.flush();
                std::thread::sleep(Duration::from_millis(500));
            }
        });

        let mut resp = Vec::new();
        let _ = reader.read_to_end(&mut resp);
        let elapsed = started.elapsed();
        let _ = writer_handle.join();

        assert!(
            elapsed >= Duration::from_millis(850) && elapsed < Duration::from_millis(2200),
            "Slowloris drip-feed must be cut off right at the ~1s total deadline (got {elapsed:?})"
        );
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.is_empty() || resp_str.contains("error"),
            "server must terminate or reject Slowloris connection, got: {resp_str:?}"
        );
        // Connection slot was released cleanly so an authenticated Ping succeeds immediately.
        assert!(probe_peer(&addr.to_string(), &secret, Duration::from_secs(2)).is_ok());

        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn speke_constant_count_base_point_and_offer_challenge_cap() {
        // Constant-count SPEKE base point always returns a valid non-zero Curve25519 point deterministically.
        for code in ["000000", "123456", "482913", "999999"] {
            let b1 = speke_base_point(code, "192.168.1.10", "192.168.1.77");
            let b2 = speke_base_point(code, "192.168.1.10", "192.168.1.77");
            assert_eq!(b1, b2);
            assert!(!is_all_zero_key(&b1));
        }

        // Active PairingOffer enforces MAX_CHALLENGES_PER_OFFER (20): 20 challenges succeed, 21st is rejected,
        // and the 20th issued challenge can still complete pairing cleanly!
        let td = tempfile::tempdir().unwrap();
        let offer_path = td.path().join("pairing-offer.json");
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&cfg, None, Some(offer_path));
        let offer = state.create_pairing_offer().expect("create offer");
        let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 88));
        let host_ip = "192.168.1.10";

        let mut last_nonce = String::new();
        let mut last_pub = String::new();
        for i in 0..MAX_CHALLENGES_PER_OFFER {
            match evaluate_pair_challenge(&state, peer_ip, host_ip) {
                RpcResponse::PairChallenge { server_nonce, server_pub } => {
                    last_nonce = server_nonce;
                    last_pub = server_pub;
                }
                other => panic!("challenge #{} must succeed, got {other:?}", i + 1),
            }
        }
        // 21st challenge MUST be refused cleanly!
        assert!(matches!(
            evaluate_pair_challenge(&state, peer_ip, host_ip),
            RpcResponse::Error { message } if message.contains("challenge limit")
        ));

        // The 20th issued challenge can still complete SPEKE pairing cleanly!
        let base = speke_base_point(&offer.code, host_ip, "192.168.1.88");
        let mut c_scalar = [0_u8; 32];
        fill_random_bytes(&mut c_scalar).unwrap();
        let c_pub = hex_encode(&x25519_scalar_mul(c_scalar, base));
        let k = x25519_scalar_mul(c_scalar, hex_decode_32(&last_pub).unwrap());
        let cn = try_generate_hex_nonce(32).unwrap();
        let (_, c_proof, _) = speke_derive_keys(&k, &last_pub, &c_pub, &last_nonce, &cn, host_ip, "192.168.1.88");
        let (resp, _) = evaluate_pair_complete(
            &state,
            peer_ip,
            host_ip,
            DEFAULT_CONTROL_PORT,
            &last_nonce,
            &cn,
            &c_pub,
            &c_proof,
            "capped-peer",
            DEFAULT_CONTROL_PORT,
        );
        assert!(matches!(resp, RpcResponse::PairApproved { .. }), "20th challenge must still complete cleanly");
    }

    #[test]
    fn silent_sockets_from_one_ip_cannot_starve_other_host_ping() {
        let secret = "silent-dos-test-00000000".to_owned();
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: secret.clone(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        {
            let mut g = state.inner.lock().unwrap();
            g.disable_external_side_effects = true;
            g.header_read_timeout = Duration::from_secs(RPC_HEADER_READ_TIMEOUT_SECS);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("::", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let bound_port = rx.recv_timeout(ANSWER_LIMIT).unwrap().expect("daemon bind").port();

        // Open 8 silent TCP sockets from 127.0.0.1 (holding them open without sending any bytes).
        let mut silent_sockets = Vec::with_capacity(8);
        for _ in 0..8 {
            let s = TcpStream::connect(("127.0.0.1", bound_port)).expect("connect silent socket");
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            silent_sockets.push(s);
        }
        std::thread::sleep(Duration::from_millis(80));

        // Sockets beyond MAX_CONNS_PER_IP (4) from 127.0.0.1 were rejected immediately with an error!
        let mut rejected_count = 0usize;
        for sock in &mut silent_sockets {
            let mut buf = [0_u8; 256];
            if let Ok(n) = sock.read(&mut buf)
                && n > 0
                && String::from_utf8_lossy(&buf[..n]).contains("too many concurrent connections")
            {
                rejected_count += 1;
            }
        }
        assert!(rejected_count >= 4, "expected at least 4 per-IP rejections out of 8 sockets, got {rejected_count}");

        // Immediately send an authenticated Ping from a distinct source IP ([::1] != 127.0.0.1) -> SUCCEEDS IMMEDIATELY!
        let started = Instant::now();
        let ep_other = format!("[::1]:{bound_port}");
        let info = probe_peer(&ep_other, &secret, Duration::from_secs(2))
            .expect("authenticated Ping from distinct IP must succeed immediately despite silent sockets");
        assert!(info.cpu_cores >= 1);
        assert!(started.elapsed() < Duration::from_secs(2), "Ping must not be stalled by silent sockets");

        drop(silent_sockets);
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        // Also verify silent sockets automatically time out after header_read_timeout and release their slots!
        let state2 = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        {
            let mut g = state2.inner.lock().unwrap();
            g.disable_external_side_effects = true;
            g.header_read_timeout = Duration::from_millis(200);
        }
        let stop_timeout = Arc::new(AtomicBool::new(false));
        let (tx_timeout, rx_timeout) = std::sync::mpsc::channel();
        let timeout_state_bg = Arc::clone(&state2);
        let timeout_stop_bg = Arc::clone(&stop_timeout);
        let handle2 = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify(
                "127.0.0.1",
                0,
                None,
                &timeout_state_bg,
                &timeout_stop_bg,
                Some(tx_timeout),
            );
        });
        let addr2 = rx_timeout.recv_timeout(ANSWER_LIMIT).unwrap().expect("bind 2");
        let _silent: Vec<TcpStream> = (0..MAX_CONNS_PER_IP).map(|_| TcpStream::connect(addr2).unwrap()).collect();
        // After the 200 ms header timeout, all 4 silent connections are dropped and Ping from 127.0.0.1 succeeds!
        let deadline = Instant::now() + Duration::from_secs(30);
        while let Err(err) = probe_peer(&addr2.to_string(), &secret, ANSWER_LIMIT) {
            assert!(Instant::now() < deadline, "the silent connections still hold their places: {err}");
            std::thread::sleep(Duration::from_millis(20));
        }

        stop_timeout.store(true, Ordering::Relaxed);
        handle2.join().unwrap();
    }

    #[test]
    fn the_answer_of_a_peer_that_reads_nothing_is_heard() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        send_error(&mut peer, "not paired").unwrap();
        let closes = std::thread::spawn(move || {
            peer.peek(&mut [0]).unwrap(); // the first bytes are there
            drop(peer);
        });
        let (answer, _) = send_payload(stream, &vec![0; 1 << 24], Duration::from_secs(5)).unwrap();
        assert!(answer.contains("not paired"), "{answer}");
        closes.join().unwrap();
    }

    #[test]
    fn a_refused_chunk_says_why_even_when_it_was_not_sent_completely() {
        let (ready, bound) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let cfg = ClusterConfig {
            role: ClusterRole::Worker,
            shared_secret: "GoodSecret12345678901234".to_owned(),
            ..ClusterConfig::default()
        };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        let worker = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &state, &stop_bg, Some(ready));
        });
        let peer = bound.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().to_string();

        let chunk = vec![7_u8; 1 << 20]; // more than the connection holds by itself
        for _ in 0..8 {
            let refused = send_chunk_to_peer(&peer, "WrongSecret", 0, "mp4", ClusterCodec::Flac, &chunk).unwrap_err();
            assert_eq!(refused, format!("peer {peer}: {}", auth_rejection_message(RpcAuthDecision::Unauthorized)));
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
    }

    #[test]
    fn fresh_pairing_offer_replaces_active_offer_unbiased_secret_and_ram_target_hostnqn() {
        // Bug #3: Verify secret alphabet is strictly 64 unique URL-safe/alnum characters (zero modulo bias).
        assert_eq!(SECRET_ALPHABET.len(), 64);
        let unique_chars: HashSet<u8> = SECRET_ALPHABET.iter().copied().collect();
        assert_eq!(unique_chars.len(), 64);
        let secret = try_generate_cluster_secret().expect("generate secret");
        assert_eq!(secret.len(), 24);
        assert!(secret.bytes().all(|b| SECRET_ALPHABET.contains(&b)));

        // Bug #1: Generating a fresh pairing offer while an old unexpired offer is active cleanly replaces it!
        let td = tempfile::tempdir().unwrap();
        let offer_path = td.path().join("pairing-offer.json");
        let cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "coordinator-test-0000000".to_owned(),
            ..ClusterConfig::default()
        };
        let state = ClusterRuntimeState::from_config(&cfg, None, Some(offer_path.clone()));
        let first = state.create_pairing_offer().expect("first offer");
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 90));
        assert!(matches!(evaluate_pair_challenge(&state, ip, "192.168.1.10"), RpcResponse::PairChallenge { .. }));

        // Simulate CLI `neodesk cluster pair offer` overwriting pairing-offer.json with a fresh code while old is active!
        let mut second = PairingOffer::generate().expect("second offer");
        if second.code == first.code {
            second.code = if first.code == "123456" { "654321".to_owned() } else { "123456".to_owned() };
        }
        second.save(&offer_path).expect("overwrite active offer cleanly");
        assert_eq!(state.active_pairing_offer().map(|o| o.code), Some(second.code.clone()));

        // Completing SPEKE handshake against the NEW code succeeds immediately!
        let RpcResponse::PairChallenge { server_nonce, server_pub } =
            evaluate_pair_challenge(&state, ip, "192.168.1.10")
        else {
            panic!("challenge for replaced offer must succeed");
        };
        let base = speke_base_point(&second.code, "192.168.1.10", "192.168.1.90");
        let mut c_scalar = [0_u8; 32];
        fill_random_bytes(&mut c_scalar).unwrap();
        let c_pub = hex_encode(&x25519_scalar_mul(c_scalar, base));
        let k = x25519_scalar_mul(c_scalar, hex_decode_32(&server_pub).unwrap());
        let cn = try_generate_hex_nonce(32).unwrap();
        let (_, c_proof, _) =
            speke_derive_keys(&k, &server_pub, &c_pub, &server_nonce, &cn, "192.168.1.10", "192.168.1.90");
        let (resp, _) = evaluate_pair_complete(
            &state,
            ip,
            "192.168.1.10",
            DEFAULT_CONTROL_PORT,
            &server_nonce,
            &cn,
            &c_pub,
            &c_proof,
            "fresh-peer",
            DEFAULT_CONTROL_PORT,
        );
        assert!(matches!(resp, RpcResponse::PairApproved { .. }), "replaced offer must be accepted cleanly");

        // BLOCKER #2: resolve_ram_export_target_hostnqn NEVER allows unrestricted export!
        let mut local =
            sample_node("local", "10.240.10.2", 4, 16_384, 4096, false, 0, 0, ClusterTransport::Thunderbolt, true);
        local.role = ClusterRole::Worker;
        local.build_scheduler = None;
        let mut coord =
            sample_node("coord", "10.240.10.1", 8, 32_768, 8192, true, 8, 0, ClusterTransport::Thunderbolt, true);
        coord.role = ClusterRole::Coordinator;
        coord.nvme_hostnqn = Some("nqn.2014-08.org.nvmexpress:uuid:coord-1".to_owned());
        let mut w2 =
            sample_node("w2", "10.240.10.3", 4, 16_384, 4096, false, 0, 0, ClusterTransport::Thunderbolt, true);
        w2.role = ClusterRole::Worker;
        w2.build_scheduler = None;
        w2.nvme_hostnqn = Some("nqn.2014-08.org.nvmexpress:uuid:worker-2".to_owned());
        let mut w3 =
            sample_node("w3", "10.240.10.4", 4, 16_384, 4096, false, 0, 0, ClusterTransport::Thunderbolt, true);
        w3.role = ClusterRole::Worker;
        w3.build_scheduler = None;
        w3.nvme_hostnqn = Some("nqn.2014-08.org.nvmexpress:uuid:worker-3".to_owned());

        // No peers -> Err
        assert!(resolve_ram_export_target_hostnqn(std::slice::from_ref(&local)).is_err());
        // Single peer -> Ok
        assert_eq!(
            resolve_ram_export_target_hostnqn(&[local.clone(), w2.clone()]),
            Ok("nqn.2014-08.org.nvmexpress:uuid:worker-2".to_owned())
        );
        // Multiple peers WITH a single Coordinator -> resolves Coordinator NQN unambiguously!
        assert_eq!(
            resolve_ram_export_target_hostnqn(&[local.clone(), coord.clone(), w2.clone(), w3.clone()]),
            Ok("nqn.2014-08.org.nvmexpress:uuid:coord-1".to_owned())
        );
        // Multiple non-coordinator peers -> Err (ambiguous, refuses unrestricted export!)
        assert!(resolve_ram_export_target_hostnqn(&[local, w2, w3]).is_err());

        // H5: parse_worker_build_creds_output validates both tokens strictly.
        let creds = parse_worker_build_creds_output(
            "server_jwt_token=eyJhbGciOiJIUzI1NiJ9.payload.sig\nclient_token=token_0000000\n",
            "http://10.240.10.1:10600",
        )
        .expect("valid helper output");
        assert_eq!(creds.server_jwt_token, "eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert_eq!(creds.client_token, "token_0000000");
        assert!(parse_worker_build_creds_output("client_token=only_client\n", "http://10.240.10.1:10600").is_err());
        assert!(parse_worker_build_creds_output("server_jwt_token=only_jwt\n", "http://10.240.10.1:10600").is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // compactly exercises host helpers, sync_config, bootstrap, build-join, and UDP discovery
    fn bootstrap_sync_discovery_and_host_helpers_cover_core_paths() {
        // 1. Host / power / NQN helpers (pure read-only / tempdir, zero external side effects).
        assert!(max_ram_export_gib_for_host() <= MAX_RAM_EXPORT_GIB);
        let _ = local_attached_ram_pools();
        let _ = local_build_pool_status();
        let _ = is_on_ac_power();
        assert_eq!(ac_sleep_inhibit_argv()[0], "/usr/bin/systemd-inhibit");
        assert!(is_valid_nvme_hostnqn("nqn.2014-08.org.nvmexpress:uuid:1234-abcd"));
        assert!(!is_valid_nvme_hostnqn("bad nqn"));
        let _ = is_running_as_root();
        let ps_dir = tempfile::tempdir().unwrap();
        let bat = ps_dir.path().join("BAT0");
        fs::create_dir_all(&bat).unwrap();
        fs::write(bat.join("type"), "Battery\n").unwrap();
        assert!(!is_on_ac_power_in(ps_dir.path()));
        let ac = ps_dir.path().join("AC0");
        fs::create_dir_all(&ac).unwrap();
        fs::write(ac.join("type"), "Mains\n").unwrap();
        fs::write(ac.join("online"), "0\n").unwrap();
        assert!(!is_on_ac_power_in(ps_dir.path()));
        fs::write(ac.join("online"), "1\n").unwrap();
        assert!(is_on_ac_power_in(ps_dir.path()));

        // 2. sync_config (secret rotation, revocation pruning) + reload_from_disk.
        let td = tempfile::tempdir().unwrap();
        let cfg_path = td.path().join("cluster.toml");
        let secret1 = try_generate_cluster_secret().unwrap();
        let secret2 = try_generate_cluster_secret().unwrap();
        let peer_tok = try_generate_cluster_secret().unwrap();
        let mut cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Alpha".to_owned(),
            shared_secret: secret1.clone(),
            ..ClusterConfig::default()
        };
        cfg.save(&cfg_path).unwrap();
        let state_no_path = ClusterRuntimeState::from_config(&cfg, None, None);
        assert!(state_no_path.reload_from_disk().is_err());

        let state = ClusterRuntimeState::from_config(&cfg, Some(cfg_path.clone()), None);
        state.set_disable_external_side_effects(true);
        state.inner.lock().unwrap().discovered_tb_peers.push(DiscoveredPeer {
            hostname: "revoked-peer".to_owned(),
            address: "10.240.5.5".to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            transport: ClusterTransport::Thunderbolt,
            paired: true,
            status_label: "Trusted".to_owned(),
            node_id: Some("0123456789abcdef".to_owned()),
        });
        cfg.shared_secret = secret2.clone();
        cfg.revoked_peers.push("10.240.5.5".to_owned());
        cfg.trusted_tb_peers.push(TrustedTbPeer {
            node_id: "fedcba9876543210".to_owned(),
            ip: "10.240.2.1".to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            hostname: "coord".to_owned(),
            peer_token: peer_tok.clone(),
            nvme_hostnqn: None,
        });
        cfg.save(&cfg_path).unwrap();
        state.reload_from_disk().unwrap();
        assert_eq!(state.inner.lock().unwrap().discovered_tb_peers.len(), 0);
        assert_eq!(state.inner.lock().unwrap().shared_secret, secret2);

        // 3. apply_worker_bootstrap_result validation, persist, and overwrite/revocation refusals.
        let w_cfg_path = td.path().join("worker-boot.toml");
        let mut w_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Init".to_owned(),
            shared_secret: secret1.clone(),
            revoked_peers: vec!["10.240.8.8".to_owned()],
            ..ClusterConfig::default()
        };
        w_cfg.save(&w_cfg_path).unwrap();
        let w_state = ClusterRuntimeState::from_config(&w_cfg, Some(w_cfg_path.clone()), None);
        let good_boot = ThunderboltBootstrapResult {
            hostname: "coord-node".to_owned(),
            cluster_name: "ProdCluster".to_owned(),
            peer_token: peer_tok.clone(),
            coordinator_node_id: "0123456789abcdef".to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            coordinator_nvme_hostnqn: Some("nqn.2014-08.org.nvmexpress:uuid:coord".to_owned()),
        };
        assert!(apply_worker_bootstrap_result(&w_state, "192.168.1.1:44710", &good_boot).is_err());
        let mut bad_id = good_boot.clone();
        bad_id.coordinator_node_id = "bad".to_owned();
        assert!(apply_worker_bootstrap_result(&w_state, "10.240.1.1:44710", &bad_id).is_err());
        assert!(apply_worker_bootstrap_result(&w_state, "10.240.8.8:44710", &good_boot).is_err());
        // Disk-revoked coordinator refused before mutating memory!
        w_cfg.revoked_peers.push("10.240.7.7".to_owned());
        w_cfg.save(&w_cfg_path).unwrap();
        assert!(apply_worker_bootstrap_result(&w_state, "10.240.7.7:44710", &good_boot).is_err());
        // Valid first-time bootstrap persists cleanly, then second call refuses overwrite!
        apply_worker_bootstrap_result(&w_state, "10.240.1.1:44710", &good_boot).unwrap();
        assert_eq!(w_state.inner.lock().unwrap().cluster_name, "ProdCluster");
        assert!(apply_worker_bootstrap_result(&w_state, "10.240.1.2:44710", &good_boot).is_err());

        // 4. bootstrap_thunderbolt_worker_with_auth + request_build_pool_join (validation + loopback mock).
        assert!(
            bootstrap_thunderbolt_worker_with_auth(
                "127.0.0.1:44710",
                DEFAULT_CONTROL_PORT,
                None,
                Duration::from_millis(100)
            )
            .is_err()
        );
        assert!(
            request_build_pool_join("127.0.0.1:44710", &secret1, "192.168.1.9", Duration::from_millis(100)).is_err()
        );
        let mock_tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_ep = mock_tcp.local_addr().unwrap().to_string();
        let tcp_h = std::thread::spawn(move || {
            let responses = [
                RpcResponse::BuildPoolCredentials {
                    scheduler_url: "http://10.240.1.1:10600".to_owned(),
                    client_token: "cli_tok".to_owned(),
                    server_jwt_token: "jwt_tok".to_owned(),
                },
                RpcResponse::Error { message: "denied".to_owned() },
                RpcResponse::Available {
                    hostname: "x".to_owned(),
                    control_port: 44710,
                    cluster_name: "x".to_owned(),
                    paired: false,
                },
            ];
            for resp in responses {
                let (mut stream, _) = mock_tcp.accept().unwrap();
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = r.read_line(&mut line);
                let _ = writeln!(stream, "{}", serde_json::to_string(&resp).unwrap());
                let _ = stream.flush();
            }
        });
        let creds = request_build_pool_join(&mock_ep, &secret1, "10.240.1.2", Duration::from_secs(2)).unwrap();
        assert_eq!(creds.client_token, "cli_tok");
        assert!(request_build_pool_join(&mock_ep, &secret1, "10.240.1.2", Duration::from_secs(2)).is_err());
        assert!(request_build_pool_join(&mock_ep, &secret1, "10.240.1.2", Duration::from_secs(2)).is_err());
        tcp_h.join().unwrap();

        // 5. discover_thunderbolt_peers_on against loopback responder sending invalid/revoked/bad-auth/valid/dup replies.
        let udp_srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_target = udp_srv.local_addr().unwrap();
        let _ = udp_srv.set_read_timeout(Some(Duration::from_secs(2)));
        let disc_cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            cluster_name: "Disc".to_owned(),
            shared_secret: secret1.clone(),
            revoked_peers: vec!["10.240.6.6".to_owned()],
            ..ClusterConfig::default()
        };
        let sec_bg = secret1.clone();
        let udp_h = std::thread::spawn(move || {
            let mut b = [0_u8; MAX_BEACON_BYTES];
            if let Ok((_, src)) = udp_srv.recv_from(&mut b) {
                let _ = udp_srv.send_to(b"not-json", src);
                let rev = ThunderboltBeacon::build("reply", "10.240.6.6", 44710, ClusterRole::Worker, "Disc", &sec_bg)
                    .unwrap();
                let _ = udp_srv.send_to(&serde_json::to_vec(&rev).unwrap(), src);
                let bad = ThunderboltBeacon::build(
                    "reply",
                    "10.240.6.7",
                    44710,
                    ClusterRole::Worker,
                    "Disc",
                    "wrong-secret-0123456789abcdef0123456789",
                )
                .unwrap();
                let _ = udp_srv.send_to(&serde_json::to_vec(&bad).unwrap(), src);
                let good = ThunderboltBeacon::build("reply", "10.240.6.9", 44710, ClusterRole::Worker, "Disc", &sec_bg)
                    .unwrap();
                let good_bytes = serde_json::to_vec(&good).unwrap();
                let _ = udp_srv.send_to(&good_bytes, src);
                let _ = udp_srv.send_to(&good_bytes, src); // duplicate nonce ignored!
            }
        });
        let found =
            discover_thunderbolt_peers_on(Ipv4Addr::LOCALHOST, udp_target, &disc_cfg, Duration::from_millis(250))
                .unwrap();
        udp_h.join().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address, "10.240.6.9");

        // 6. run_thunderbolt_discovery_loop short tick (hits announce, trusted peer unicast, tb-probe, and recv dispatch).
        let free_udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let disc_port = free_udp.local_addr().unwrap().port();
        drop(free_udp);
        let loop_cfg = ClusterConfig {
            role: ClusterRole::Worker,
            cluster_name: "Loop".to_owned(),
            shared_secret: secret1.clone(),
            ..ClusterConfig::default()
        };
        let loop_state = Arc::new(ClusterRuntimeState::from_config(&loop_cfg, None, None));
        let loop_stop = Arc::new(AtomicBool::new(false));
        let st_bg = Arc::clone(&loop_state);
        let stop_bg = Arc::clone(&loop_stop);
        let loop_h = std::thread::spawn(move || {
            run_thunderbolt_discovery_loop(Ipv4Addr::LOCALHOST, DEFAULT_CONTROL_PORT, disc_port, &st_bg, &stop_bg);
        });
        std::thread::sleep(Duration::from_millis(60));
        if let Ok(sender) = UdpSocket::bind("127.0.0.1:0") {
            let _ = sender.send_to(b"{}", SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), disc_port));
        }
        std::thread::sleep(Duration::from_millis(80));
        loop_stop.store(true, Ordering::Relaxed);
        loop_h.join().unwrap();
    }
}
