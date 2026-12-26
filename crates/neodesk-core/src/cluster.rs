// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk Thunderbolt Daisy-Chain Unified Compute Cluster (`H188`).
//!
//! Unifies multiple NeoDesk devices connected in series via Thunderbolt / USB4 (`thunderbolt_net`
//! L2 STP bridge `nd-cluster0` with 65 KB jumbo frames, plus LAN fallback) into a single pooled
//! compute fabric:
//!
//! - **Unified Resource Pooling:** Live multi-node aggregation of CPU cores, RAM, discrete/integrated
//!   GPUs, VRAM, and microsecond link RTT over authenticated TCP JSON RPC.
//! - **Distributed Local LLMs:** Orchestrates `llama.cpp` `rpc-server` workers across all chained
//!   machines and builds the coordinator's unified `llama-server --rpc host1:50052,host2:50052,...`
//!   OpenAI-compatible endpoint so large models shard seamlessly across pooled VRAM and RAM.
//! - **Distributed Video & Audio Encoding:** Splits media into proportional segments, dispatches
//!   chunks in parallel across every node in the chain over authenticated TCP streams, encodes with
//!   strictly allow-listed `ffmpeg` codecs, and losslessly concatenates the final output.
//! - **Cluster GPU Gaming / 3D Offload:** Identifies the strongest GPU node in the Thunderbolt chain
//!   for sub-millisecond 40 Gbps high-bitrate display streaming (`moonlight-qt` / Sunshine).

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::paths::{APP_NAME, XdgDirs};

/// Persistent cluster config file (`0600`) under `$XDG_CONFIG_HOME/neodesk/`.
pub const CLUSTER_CONFIG_FILE: &str = "cluster.toml";
/// Default TCP port for NeoDesk Cluster control, telemetry, and distributed media chunk RPC.
pub const DEFAULT_CONTROL_PORT: u16 = 44_710;
/// Default TCP port for `llama.cpp` distributed GPU/RAM tensor RPC workers (`rpc-server`).
pub const DEFAULT_LLM_RPC_PORT: u16 = 50_052;
/// Name of the Thunderbolt daisy-chain Layer-2 STP bridge managed by `neodesk-helper`.
pub const CLUSTER_BRIDGE: &str = "nd-cluster0";
/// Jumbo-frame MTU tuned for 20–40 Gbps Thunderbolt / USB4 `thunderbolt_net` links.
pub const CLUSTER_MTU: u16 = 65_520;
/// Dedicated RFC1918 `/16` prefix reserved for zero-config Thunderbolt daisy-chain addressing.
pub const CLUSTER_SUBNET_PREFIX: &str = "10.240";

const MAX_CHUNK_BYTES: usize = 256 * 1024 * 1024; // 256 MiB per media chunk safety cap

/// Operating role for this machine in a NeoDesk Thunderbolt Cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClusterRole {
    /// Standalone machine (cluster networking and worker daemons disabled).
    #[default]
    Off,
    /// Primary coordinator node: pools workers for LLMs, encoding, compilation, and GPU offload.
    Coordinator,
    /// Worker node: contributes CPU cores, RAM, and GPU/VRAM to the daisy-chain supercomputer.
    Worker,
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
    /// Shared authentication token (constant-time verified on every RPC connection).
    #[serde(default = "generate_cluster_secret")]
    pub shared_secret: String,
    /// Cluster control & distributed encode TCP port.
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    /// `llama.cpp` distributed tensor RPC port.
    #[serde(default = "default_llm_rpc_port")]
    pub llm_rpc_port: u16,
    /// Explicit peer endpoints (`"10.240.x.y:44710"` or `"10.10.11.40:44710"`).
    #[serde(default)]
    pub peers: Vec<String>,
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

    /// Load `cluster.toml`, returning fresh defaults if absent.
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        fs::read_to_string(path).ok().and_then(|raw| toml::from_str(&raw).ok()).unwrap_or_default()
    }

    /// Atomically persist `cluster.toml` with strict `0600` owner-only permissions.
    ///
    /// # Errors
    /// Returns an error if serialization or file I/O fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt as _;

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        let body = toml::to_string_pretty(self).map_err(|err| format!("serialize cluster config: {err}"))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("# NeoDesk Thunderbolt Unified Compute Cluster configuration (0600).\n{body}"))
            .map_err(|err| format!("write {}: {err}", tmp.display()))?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("chmod {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("replace {}: {err}", path.display())
        })
    }
}

/// Generate a 24-character cryptographically random shared cluster secret from `/dev/urandom`.
#[must_use]
pub fn generate_cluster_secret() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut bytes = [0_u8; 24];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    }
    bytes.into_iter().map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()])).collect()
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

/// Validate that `cidr` is strictly inside the reserved `10.240.x.y/16` cluster subnet.
#[must_use]
pub fn is_valid_cluster_cidr(cidr: &str) -> bool {
    let Some((ip, prefix)) = cidr.split_once('/') else { return false };
    if prefix != "16" {
        return false;
    }
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 || parts[0] != "10" || parts[1] != "240" {
        return false;
    }
    let (Ok(o3), Ok(o4)) = (parts[2].parse::<u8>(), parts[3].parse::<u8>()) else {
        return false;
    };
    (1..=254).contains(&o3) && (1..=254).contains(&o4)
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
}

impl ClusterNodeInfo {
    /// Probe the local machine's real CPU, RAM, GPU/VRAM, and Thunderbolt fabric status.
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
        let address = local_fabric_cidr().split('/').next().unwrap_or("127.0.0.1").to_owned();
        let has_gpu = !gpus.is_empty();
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
        }
    }

    /// Relative compute weight for proportional distributed media chunk scheduling.
    #[must_use]
    pub fn encode_weight(&self) -> u32 {
        let gpu_bonus = if self.gpus.iter().any(|g| g.discrete) { 8 } else { 0 };
        self.cpu_cores.max(1) + gpu_bonus
    }
}

/// Aggregate supercomputer totals pooled across all connected nodes in the Thunderbolt chain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterPoolSummary {
    /// Number of active nodes in the pool.
    pub node_count: usize,
    /// Combined CPU threads across every machine.
    pub total_cpu_cores: u32,
    /// Combined system memory in MiB.
    pub total_ram_mib: u64,
    /// Combined free/available memory in MiB.
    pub available_ram_mib: u64,
    /// Combined GPU VRAM in MiB.
    pub total_vram_mib: u64,
    /// Total GPU count across all nodes.
    pub total_gpus: usize,
    /// Live `llama.cpp --rpc` endpoint list (`host:50052`) for pooled LLM inference.
    pub llm_rpc_endpoints: Vec<String>,
    /// Hostname + GPU name of the strongest GPU node in the chain (for Gaming / 3D Offload).
    pub strongest_gpu_node: Option<String>,
}

impl ClusterPoolSummary {
    /// Aggregate real hardware capacities across `nodes`.
    #[must_use]
    pub fn aggregate(nodes: &[ClusterNodeInfo]) -> Self {
        let mut out = Self { node_count: nodes.len(), ..Self::default() };
        let mut best_gpu_score: u64 = 0;

        for node in nodes {
            out.total_cpu_cores = out.total_cpu_cores.saturating_add(node.cpu_cores);
            out.total_ram_mib = out.total_ram_mib.saturating_add(node.ram_total_mib);
            out.available_ram_mib = out.available_ram_mib.saturating_add(node.ram_available_mib);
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

/// Authenticated RPC request header sent as a single newline-delimited JSON line over TCP.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum RpcRequest {
    /// Probe live node hardware, RTT, and active workload services.
    Ping {
        /// Shared cluster secret.
        secret: String,
    },
    /// Encode one media chunk (immediately followed by `payload_len` raw bytes on the TCP stream).
    EncodeChunk {
        /// Shared cluster secret.
        secret: String,
        /// Zero-based chunk index.
        chunk_index: usize,
        /// Input file extension (`mp4`, `mkv`, `wav`, `ts`).
        input_ext: String,
        /// Allow-listed target codec.
        codec: ClusterCodec,
        /// Exact length of the following binary chunk payload.
        payload_len: usize,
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
    /// Authentication or operational error.
    Error {
        /// Human-readable diagnostic message.
        message: String,
    },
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
/// # Errors
/// Returns an error if connection, authentication, or deserialization fails.
pub fn probe_peer(endpoint: &str, secret: &str, timeout: Duration) -> Result<ClusterNodeInfo, String> {
    let addr = resolve_socket_addr(endpoint)?;
    let started = Instant::now();
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req = RpcRequest::Ping { secret: secret.to_owned() };
    let line = serde_json::to_string(&req).map_err(|err| format!("encode ping: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("send ping: {err}"))?;
    stream.flush().map_err(|err| format!("flush ping: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).map_err(|err| format!("read pong: {err}"))?;
    let rtt_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    match serde_json::from_str::<RpcResponse>(resp_line.trim()).map_err(|err| format!("parse pong: {err}"))? {
        RpcResponse::Pong { mut node } => {
            node.address = addr.ip().to_string();
            node.control_port = addr.port();
            node.rtt_us = rtt_us;
            Ok(node)
        }
        RpcResponse::Error { message } => Err(format!("peer {endpoint} refused: {message}")),
        RpcResponse::Encoded { .. } => Err(format!("unexpected response from {endpoint}")),
    }
}

/// Run an authenticated NeoDesk Cluster worker daemon until `stop` becomes `true`.
///
/// Handles concurrent `Ping` telemetry probes and parallel `EncodeChunk` media transcoding jobs
/// (and optionally launches `rpc-server` if available on PATH / `/usr/bin/rpc-server`).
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
    let listener = TcpListener::bind((bind_addr, control_port))
        .map_err(|err| format!("bind {bind_addr}:{control_port}: {err}"))?;
    listener.set_nonblocking(true).map_err(|err| format!("set_nonblocking: {err}"))?;

    // Optionally spawn llama.cpp ggml-rpc-server / rpc-server when requested and binary is installed.
    let mut rpc_child = llm_rpc_port.and_then(|port| {
        let bin = ["/usr/bin/ggml-rpc-server", "/usr/bin/rpc-server", "/usr/bin/llama-rpc-server"]
            .into_iter()
            .find(|p| Path::new(p).is_file())?;
        Command::new(bin)
            .args(["-H", bind_addr, "-p", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    });
    let active_rpc_port = rpc_child.as_ref().and(llm_rpc_port);

    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let sec = secret.to_owned();
                std::thread::spawn(move || {
                    let _ = handle_worker_conn(stream, &sec, control_port, active_rpc_port);
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break,
        }
    }

    if let Some(child) = rpc_child.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}

fn handle_worker_conn(
    stream: TcpStream,
    expected_secret: &str,
    control_port: u16,
    active_rpc_port: Option<u16>,
) -> Result<(), String> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    let mut header = String::new();
    reader.read_line(&mut header).map_err(|e| e.to_string())?;
    let req: RpcRequest = serde_json::from_str(header.trim()).map_err(|e| e.to_string())?;

    match req {
        RpcRequest::Ping { secret } => {
            if !constant_time_eq(&secret, expected_secret) {
                return send_error(&mut writer, "unauthorized cluster secret");
            }
            let node = ClusterNodeInfo::probe_local(control_port, active_rpc_port);
            let resp = RpcResponse::Pong { node };
            let line = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
            writeln!(writer, "{line}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())
        }
        RpcRequest::EncodeChunk { secret, chunk_index, input_ext, codec, payload_len } => {
            if !constant_time_eq(&secret, expected_secret) {
                return send_error(&mut writer, "unauthorized cluster secret");
            }
            if payload_len == 0 || payload_len > MAX_CHUNK_BYTES {
                return send_error(&mut writer, "invalid media chunk size");
            }
            let safe_ext: String =
                input_ext.chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_lowercase();
            let in_ext = if safe_ext.is_empty() { "mp4".to_owned() } else { safe_ext };

            let mut buf = vec![0_u8; payload_len];
            reader.read_exact(&mut buf).map_err(|e| format!("read chunk bytes: {e}"))?;

            let started = Instant::now();
            let encoded = encode_chunk_locally(&buf, &in_ext, codec)?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
            let hostname = ClusterNodeInfo::probe_local(control_port, active_rpc_port).hostname;

            let resp =
                RpcResponse::Encoded { chunk_index, worker_hostname: hostname, elapsed_ms, payload_len: encoded.len() };
            let line = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
            writeln!(writer, "{line}").map_err(|e| e.to_string())?;
            writer.write_all(&encoded).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())
        }
    }
}

fn send_error(writer: &mut TcpStream, msg: &str) -> Result<(), String> {
    let resp = RpcResponse::Error { message: msg.to_owned() };
    let line = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
    writeln!(writer, "{line}").map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())
}

fn encode_chunk_locally(input_bytes: &[u8], in_ext: &str, codec: ClusterCodec) -> Result<Vec<u8>, String> {
    let unique = format!(
        "neodesk-cluster-chunk-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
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
#[allow(clippy::too_many_lines)] // end-to-end segment, parallel dispatch, and concat pipeline with cleanup
pub fn distributed_encode(
    input: &Path,
    output: &Path,
    codec: ClusterCodec,
    peer_endpoints: &[String],
    secret: &str,
) -> Result<DistributedEncodeReport, String> {
    if !input.is_file() {
        return Err(format!("input file does not exist: {}", input.display()));
    }
    if peer_endpoints.is_empty() {
        return Err("at least one cluster worker endpoint is required".to_owned());
    }
    let started = Instant::now();
    let duration = probe_media_duration(input)?;
    // Use ETA-aware work-stealing with fine-grained segments (~2 s each, up to 8x peers) so
    // heterogeneous Thunderbolt chains (e.g. 2-core + 8-thread laptops) keep every machine busy
    // without letting a slow node grab a large tail segment right before completion.
    let target_chunks = if peer_endpoints.len() <= 1 {
        1
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_by_duration = (duration / 2.0).floor().max(1.0) as usize;
        (peer_endpoints.len() * 8).min(max_by_duration).max(peer_endpoints.len())
    };
    let seg_secs = (duration / f64::from(u32::try_from(target_chunks).unwrap_or(1))).max(1.0);

    let unique = format!(
        "neodesk-cluster-job-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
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
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let fastest_chunk_ms = std::sync::atomic::AtomicU64::new(u64::MAX);
    let failed = AtomicBool::new(false);
    let results_mu: std::sync::Mutex<Vec<ChunkOutcome>> = std::sync::Mutex::new(Vec::with_capacity(actual_chunks));
    std::thread::scope(|scope| {
        for endpoint in peer_endpoints {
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
                    // Tail straggler guard: if we already measured our per-chunk speed and only a
                    // couple of chunks remain, yield to a >=2x faster peer instead of stalling the
                    // whole job waiting on one slow tail chunk.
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
                            send_chunk_to_peer(endpoint, secret, idx, &ext, codec, &bytes)?;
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

    let req = RpcRequest::EncodeChunk {
        secret: secret.to_owned(),
        chunk_index,
        input_ext: input_ext.to_owned(),
        codec,
        payload_len: payload.len(),
    };
    let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| format!("send header to {endpoint}: {e}"))?;
    stream.write_all(payload).map_err(|e| format!("send chunk bytes to {endpoint}: {e}"))?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).map_err(|e| format!("read encode response from {endpoint}: {e}"))?;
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
        RpcResponse::Pong { .. } => Err(format!("unexpected pong from {endpoint}")),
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

fn resolve_socket_addr(endpoint: &str) -> Result<SocketAddr, String> {
    let with_port =
        if endpoint.contains(':') { endpoint.to_owned() } else { format!("{endpoint}:{DEFAULT_CONTROL_PORT}") };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("resolve {with_port}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address resolved for {with_port}"))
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

    #[test]
    fn fabric_cidr_derivation_is_deterministic_and_validated() {
        let c1 = fabric_cidr_for_machine_id("a1b2c3d4e5f6");
        let c2 = fabric_cidr_for_machine_id("a1b2c3d4e5f6");
        let c3 = fabric_cidr_for_machine_id("different-machine-id");
        assert_eq!(c1, c2);
        assert_ne!(c1, c3);
        assert!(is_valid_cluster_cidr(&c1));
        assert!(is_valid_cluster_cidr(&c3));
        assert!(!is_valid_cluster_cidr("192.168.1.5/24"));
        assert!(!is_valid_cluster_cidr("10.240.0.0/16"));
        assert!(!is_valid_cluster_cidr("10.240.1.2/24"));
    }

    #[test]
    fn cluster_pool_aggregates_multi_node_resources_and_llama_rpc_endpoints() {
        let nodes = vec![
            ClusterNodeInfo {
                hostname: "node-a".to_owned(),
                address: "10.240.12.10".to_owned(),
                control_port: DEFAULT_CONTROL_PORT,
                llm_rpc_port: Some(DEFAULT_LLM_RPC_PORT),
                media_encode_ready: true,
                gpu_offload_ready: true,
                cpu_model: "Intel Core i5".to_owned(),
                cpu_cores: 8,
                ram_total_mib: 16_384,
                ram_available_mib: 12_000,
                gpus: vec![NodeGpu {
                    name: "Intel Iris Xe".to_owned(),
                    vendor: "Intel".to_owned(),
                    vram_mib: 4096,
                    discrete: false,
                }],
                thunderbolt_ifaces: vec!["thunderbolt0".to_owned()],
                fabric_bridge_up: true,
                rtt_us: 0,
            },
            ClusterNodeInfo {
                hostname: "node-b".to_owned(),
                address: "10.240.45.22".to_owned(),
                control_port: DEFAULT_CONTROL_PORT,
                llm_rpc_port: Some(DEFAULT_LLM_RPC_PORT),
                media_encode_ready: true,
                gpu_offload_ready: true,
                cpu_model: "AMD EPYC".to_owned(),
                cpu_cores: 16,
                ram_total_mib: 65_536,
                ram_available_mib: 58_000,
                gpus: vec![NodeGpu {
                    name: "NVIDIA L40S".to_owned(),
                    vendor: "NVIDIA".to_owned(),
                    vram_mib: 49_152,
                    discrete: true,
                }],
                thunderbolt_ifaces: vec!["thunderbolt0".to_owned(), "thunderbolt1".to_owned()],
                fabric_bridge_up: true,
                rtt_us: 140,
            },
        ];

        let pool = ClusterPoolSummary::aggregate(&nodes);
        assert_eq!(pool.node_count, 2);
        assert_eq!(pool.total_cpu_cores, 24);
        assert_eq!(pool.total_ram_mib, 81_920);
        assert_eq!(pool.total_vram_mib, 53_248);
        assert_eq!(pool.total_gpus, 2);
        assert_eq!(pool.llm_rpc_endpoints, vec!["10.240.12.10:50052", "10.240.45.22:50052"]);
        assert!(pool.strongest_gpu_node.as_deref().is_some_and(|s| s.contains("NVIDIA L40S")));

        let argv = pool.build_llama_server_argv(Path::new("/models/qwen-72b.gguf"), 8080);
        assert!(argv.contains(&"--rpc".to_owned()));
        assert!(argv.contains(&"10.240.12.10:50052,10.240.45.22:50052".to_owned()));
    }

    #[test]
    fn worker_daemon_authenticates_peers_and_rejects_bad_secret() {
        use std::sync::Arc;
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
        let deadline = Instant::now() + Duration::from_secs(3);
        let err = loop {
            match probe_peer(&ep, "wrong-secret", Duration::from_secs(2)) {
                Err(e) if e.contains("unauthorized") => break e,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => break e,
                Ok(_) => panic!("must reject wrong secret"),
            }
        };
        assert!(err.contains("unauthorized"), "unexpected probe error: {err}");

        let info = probe_peer(&ep, &secret, Duration::from_secs(2)).expect("valid secret must succeed");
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
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                drop(listener);
                let stop = std::sync::Arc::new(AtomicBool::new(false));
                let stop_bg = std::sync::Arc::clone(&stop);
                let secret = "EncodeTestSecret12345678".to_owned();
                let bg_secret = secret.clone();
                let handle = std::thread::spawn(move || {
                    let _ = run_worker_daemon("127.0.0.1", port, None, &bg_secret, &stop_bg);
                });
                std::thread::sleep(Duration::from_millis(80));

                let ep = format!("127.0.0.1:{port}");
                let rep = distributed_encode(&sample, &encoded, ClusterCodec::H264, &[ep], &secret)
                    .expect("distributed encode succeeds");
                assert!(rep.chunks >= 1);
                assert!(encoded.is_file() && fs::metadata(&encoded).unwrap().len() > 0);
                assert!(probe_media_duration(&encoded).unwrap_or(0.0) >= 2.0);

                stop.store(true, Ordering::Relaxed);
                let _ = handle.join();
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

        // Mock TCP server exercising send_chunk_to_peer (Encoded, Error, Pong, oversized) + probe_peer unexpected Encoded
        let mock_reply = |resp: RpcResponse, trailing: &'static [u8]| -> (String, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let ep = listener.local_addr().unwrap().to_string();
            let handle = std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut br = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let _ = br.read_line(&mut line);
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
        assert!(probe_peer(&ep_unexp, "sec", Duration::from_secs(2)).is_err());
        h5.join().unwrap();

        // Real worker rejecting EncodeChunk with bad secret & zero-length payload
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stop_bg = std::sync::Arc::clone(&stop);
        let wh = std::thread::spawn(move || {
            let _ = run_worker_daemon("127.0.0.1", port, None, "GoodSecret12345678901234", &stop_bg);
        });
        std::thread::sleep(Duration::from_millis(60));
        let ep = format!("127.0.0.1:{port}");
        assert!(send_chunk_to_peer(&ep, "WrongSecret", 0, "mp4", ClusterCodec::Flac, b"x").is_err());
        assert!(send_chunk_to_peer(&ep, "GoodSecret12345678901234", 0, "mp4", ClusterCodec::Flac, b"").is_err());
        stop.store(true, Ordering::Relaxed);
        wh.join().unwrap();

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
}
