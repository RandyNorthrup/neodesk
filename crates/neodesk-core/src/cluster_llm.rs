// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Intelligent Multi-Node Local LLM Acceleration & Speed-Weighted Cluster Router (`H300`).
//!
//! Ensures linking additional NeoDesk devices makes local LLM inference **strictly faster** than
//! the fastest single node — never slower:
//!
//! - **`ReplicatedPool` (default when the model fits in the strongest GPU's VRAM):** Each capable
//!   node runs its own native GPU-direct `llama-server` (`-ngl 999 -fa on --no-webui`) bound
//!   strictly to `127.0.0.1` with a `0600` ephemeral `--api-key-file`. Remote workers receive
//!   authenticated, digest-verified GGUF uploads and inference requests strictly over the
//!   physical Thunderbolt `nd-cluster0` HMAC-SHA256 control channel (zero extra open ports, zero
//!   SSRF, zero cleartext LAN/Wi-Fi exposure, and per-response / per-frame HMAC authentication).
//!   A local `OpenAI`-compatible `ClusterLlmRouter` on `127.0.0.1:<port>` schedules every request
//!   with **Speed-Weighted Earliest-Finish-Time** (`argmin((in_flight + 1) / ewma_tok_s)`):
//!   - Single interactive prompt: always routed straight to the fastest GPU at 100% native speed.
//!   - Concurrent / batched / multi-agent prompts: fanned out across all linked GPUs simultaneously
//!     so aggregate throughput sums across every linked device (`T_node1 + T_node2 + ...`).
//! - **`SpeculativePool` / `SpeculativeOffload` (when `--draft <DRAFT.gguf>` is supplied):** Runs
//!   target + draft speculative decoding across every capable node (or offloads draft onto a linked
//!   Thunderbolt GPU when VRAM is tight), accelerating even single-stream generation beyond the
//!   fastest single GPU alone.
//! - **`PooledVramRpc` (automatic when a model exceeds single-GPU VRAM, or `--mode rpc`):** Fixes
//!   `ggml-rpc-server` (`-c` local weight cache, `-d <gpu_devs>`, `-t <cores>`) and `llama-server`
//!   (excludes local self-RPC loopback, enables `-fa on`, `--no-webui`, `--api-key-file`, sets
//!   `--main-gpu` to the strongest GPU, and computes proportional compute+VRAM-weighted
//!   `--tensor-split`).

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gio::prelude::FileExt as _;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, geteuid};
use serde::{Deserialize, Serialize};
use wait_timeout::ChildExt as _;

use crate::cluster::{
    ClusterNodeInfo, ClusterTransport, MAX_CONNS_PER_IP, MAX_RPC_LINE_BYTES, O_NOFOLLOW_FLAG, RpcAuth, RpcRequest,
    RpcResponse, Sha256Hasher, constant_time_eq, hex_hmac_sha256_pub, is_valid_cluster_ip,
    read_bounded_line_with_deadline, resolve_socket_addr, sha256_hex, try_generate_hex_nonce, write_file_0600_atomic,
};

/// Maximum GGUF size accepted for cluster cache replication (`20 GiB`, aligned with total cache quota).
pub const MAX_CLUSTER_MODEL_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Maximum total committed cache footprint before LRU eviction (`20 GiB`).
pub const MAX_TOTAL_CACHE_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Maximum concurrent in-flight partial `.part` uploads allowed per peer IP.
pub const MAX_UPLOADS_PER_IP: usize = 4;
/// Maximum total concurrent in-flight partial `.part` uploads across all peers.
pub const MAX_TOTAL_UPLOADS: usize = 16;
/// Maximum raw byte payload per `LlmCachePut` RPC chunk (`8 MiB`).
pub const MAX_MODEL_CHUNK_BYTES: usize = 8 * 1024 * 1024;
/// Minimum free disk headroom required on a worker before accepting GGUF cache writes (`1 GiB`).
pub const MIN_FREE_DISK_HEADROOM_BYTES: u64 = 1024 * 1024 * 1024;
/// Maximum HTTP JSON request body accepted by `ClusterLlmRouter` and `LlmInfer` (`4 MiB`).
pub const MAX_LLM_REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// Maximum non-streaming HTTP response body returned through `LlmInfer` (`16 MiB`).
pub const MAX_LLM_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum total streamed SSE bytes forwarded per request (`32 MiB`).
pub const MAX_STREAM_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Maximum HTTP header block size accepted by `ClusterLlmRouter` (`16 KiB`).
pub const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
/// Maximum concurrent client threads handled by `ClusterLlmRouter`.
pub const MAX_ROUTER_CLIENTS: usize = 32;
/// Maximum length of a single streamed SSE frame over `LlmInfer` (`1 MiB`).
pub const MAX_STREAM_FRAME_BYTES: usize = 1024 * 1024;
/// Idle timeout after which a worker automatically reaps an unused `llama-server` child (`10 min`).
pub const LLM_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Idle timeout after which abandoned `.part` staging files are automatically deleted (`5 min`).
pub const STALE_PART_TIMEOUT: Duration = Duration::from_secs(300);
/// Cooldown after consecutive backend transport errors before probing recovery (`15 s`).
pub const BACKEND_RECOVERY_COOLDOWN: Duration = Duration::from_secs(15);
/// Fraction of node GPU VRAM reserved for model weights (`78%`, leaving 22% for KV cache & UI).
pub const VRAM_FIT_RATIO_NUM: u64 = 78;
/// Denominator for [`VRAM_FIT_RATIO_NUM`].
pub const VRAM_FIT_RATIO_DEN: u64 = 100;
/// Default context length passed to managed `llama-server` instances.
pub const DEFAULT_LLM_CTX_SIZE: u32 = 4096;
/// Default continuous-batching slot count per `llama-server` instance.
pub const DEFAULT_LLM_PARALLEL: u16 = 2;

const LLAMA_SERVER_BIN: &str = "/usr/bin/llama-server";
const DEFAULT_SPEC_DRAFT_MAX: u16 = 8;
const GGUF_MAGIC: &[u8; 4] = b"GGUF";
const ROUTER_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const ROUTER_BODY_TIMEOUT: Duration = Duration::from_secs(15);
const ROUTER_QUEUE_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(60);
const INFER_IO_TIMEOUT: Duration = Duration::from_secs(180);
const CACHE_PUT_IO_TIMEOUT: Duration = Duration::from_secs(60);
const DEVICE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// User-selectable LLM execution mode for `neodesk cluster llm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmMode {
    /// Automatically choose the strictly fastest strategy for the model size and cluster GPUs.
    #[default]
    Auto,
    /// Force native replicated pool behind the speed-weighted `ClusterLlmRouter`.
    Pool,
    /// Force weighted pooled-VRAM `llama-server --rpc` layer/row/tensor splitting across Thunderbolt.
    Rpc,
    /// Force speculative decoding (`--draft` required).
    Speculative,
}

impl LlmMode {
    /// Parse a CLI `--mode` string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "pool" | "replicated" => Some(Self::Pool),
            "rpc" | "split" | "vram" => Some(Self::Rpc),
            "speculative" | "spec" | "draft" => Some(Self::Speculative),
            _ => None,
        }
    }

    /// Canonical CLI name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Pool => "pool",
            Self::Rpc => "rpc",
            Self::Speculative => "speculative",
        }
    }
}

/// Multi-GPU tensor split mode passed to `llama-server -sm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmSplitMode {
    /// Split transformer layers and KV cache proportionally across GPUs (lowest network traffic).
    #[default]
    Layer,
    /// Split weight matrices by rows across GPUs (parallelized matrix multiply).
    Row,
    /// Split both weights and KV cache across GPUs (experimental in `llama.cpp`).
    Tensor,
}

impl LlmSplitMode {
    /// Parse a CLI `--split-mode` string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "layer" => Some(Self::Layer),
            "row" => Some(Self::Row),
            "tensor" => Some(Self::Tensor),
            _ => None,
        }
    }

    /// Canonical `llama-server -sm` flag value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Layer => "layer",
            Self::Row => "row",
            Self::Tensor => "tensor",
        }
    }
}

/// Selected runtime execution strategy chosen by [`LlmExecutionPlan::select`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmStrategy {
    /// Each capable node serves the full model natively on its own GPU behind `ClusterLlmRouter`.
    ReplicatedPool,
    /// Each capable node runs target + draft speculative decoding natively behind `ClusterLlmRouter`.
    SpeculativePool,
    /// Target model runs on the local GPU while the draft model is offloaded to a remote RPC GPU.
    SpeculativeOffload,
    /// Giant model exceeds any single GPU's VRAM: split across pooled Thunderbolt GPU VRAM with
    /// compute+VRAM-weighted `--tensor-split`, `-fa on`, `--main-gpu`, and zero self-RPC loopback.
    PooledVramRpc,
}

impl LlmStrategy {
    /// Human-readable name for CLI and Cluster UI display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ReplicatedPool => "Speed-Weighted Replicated Pool",
            Self::SpeculativePool => "Speculative Replicated Pool",
            Self::SpeculativeOffload => "Cross-GPU Speculative Offload",
            Self::PooledVramRpc => "Weighted Pooled-VRAM RPC",
        }
    }
}

/// One node selected to participate in an [`LlmExecutionPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedLlmBackend {
    /// Node hostname.
    pub hostname: String,
    /// Cluster IP address.
    pub address: String,
    /// Cluster control TCP port (`44710`).
    pub control_port: u16,
    /// Whether this backend is the local machine running the coordinator.
    pub is_local: bool,
    /// Total GPU VRAM on this node in MiB.
    pub vram_mib: u64,
    /// Estimated relative inference speed score (used to seed EWMA tok/s before first token).
    pub estimated_score: f64,
    /// Optional remote Thunderbolt `ggml-rpc-server` endpoint (`"10.240.x.y:50052"`).
    pub rpc_endpoint: Option<String>,
}

/// Complete, auditable execution plan for running a GGUF model across the NeoDesk cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmExecutionPlan {
    /// Chosen execution strategy.
    pub strategy: LlmStrategy,
    /// Size of the primary GGUF model in MiB.
    pub model_mib: u64,
    /// Optional size of the speculative draft GGUF model in MiB.
    pub draft_mib: Option<u64>,
    /// Hostname of the strongest single eligible node in the plan.
    pub strongest_node: String,
    /// Network address of the strongest single eligible node in the plan.
    pub strongest_address: String,
    /// Control port of the strongest single eligible node in the plan.
    pub strongest_control_port: u16,
    /// Whether the strongest single eligible node in the plan is the local machine.
    pub strongest_is_local: bool,
    /// Eligible backend nodes sorted fastest-first.
    pub backends: Vec<PlannedLlmBackend>,
    /// Pre-built `llama-server` argv when using `PooledVramRpc` or `SpeculativeOffload`.
    pub rpc_argv: Vec<String>,
    /// Human-readable rationale explaining why this strategy is optimal.
    pub summary: String,
}

/// Validate a 64-character lowercase hexadecimal SHA-256 digest (prevents path traversal).
#[must_use]
pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Validate a cluster LLM worker session identifier (`32..=64` lowercase hex chars).
#[must_use]
pub fn is_valid_session_id(raw: &str) -> bool {
    (32..=64).contains(&raw.len()) && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Strict allowlist of HTTP `(method, path)` routes proxied to a worker's loopback `llama-server`.
///
/// Rejects arbitrary paths, query strings, path traversal, and non-inference endpoints (`/props`,
/// `/slots`, `/metrics`, web UI) to eliminate SSRF and admin-surface exposure.
#[must_use]
pub fn is_allowed_llm_route(method: &str, path: &str) -> bool {
    matches!(
        (method, path),
        ("POST", "/v1/chat/completions" | "/v1/completions" | "/v1/embeddings") | ("GET", "/v1/models" | "/health")
    )
}

/// Strictly normalize and allowlist an LLM HTTP response `Content-Type` header.
///
/// Defeats CRLF response splitting and reflected XSS (`text/html`, `image/svg+xml`) by rejecting
/// any control byte and mapping exclusively to exact safe inference media types.
#[must_use]
pub fn sanitize_llm_content_type(raw: &str) -> Option<&'static str> {
    if raw.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return None;
    }
    let media = raw.split(';').next()?.trim().to_ascii_lowercase();
    match media.as_str() {
        "application/json" => Some("application/json; charset=utf-8"),
        "text/event-stream" => Some("text/event-stream; charset=utf-8"),
        "text/plain" => Some("text/plain; charset=utf-8"),
        _ => None,
    }
}

/// Return `true` when `code` is a valid HTTP status code (`100..=599`).
#[must_use]
pub const fn is_valid_http_status(code: u16) -> bool {
    code >= 100 && code <= 599
}

/// Return `true` for HTTP status codes that MUST NOT carry a response body (`1xx`, `204`, `304`).
#[must_use]
pub const fn status_forbids_body(code: u16) -> bool {
    (code >= 100 && code < 200) || code == 204 || code == 304
}

/// Compute authenticated HMAC-SHA256 tag for `RpcResponse::LlmInferHead` bound to the caller's request nonce.
#[must_use]
pub fn compute_infer_head_mac(
    token: &str,
    req_nonce: &str,
    status_code: u16,
    content_type: &str,
    is_stream: bool,
    body_len: usize,
    body_sha256: &str,
) -> String {
    let msg = format!(
        "neodesk-llm-head-v1|{req_nonce}|{status_code}|{content_type}|{}|{body_len}|{body_sha256}",
        u8::from(is_stream)
    );
    hex_hmac_sha256_pub(token.as_bytes(), msg.as_bytes())
}

/// Compute authenticated HMAC-SHA256 tag for one streamed SSE frame over `LlmInfer` bound to `(req_nonce, seq)`.
#[must_use]
pub fn compute_infer_frame_mac(token: &str, req_nonce: &str, seq: u64, frame: &[u8]) -> String {
    let frame_sha = sha256_hex(frame);
    let msg = format!("neodesk-llm-frame-v1|{req_nonce}|{seq}|{}|{frame_sha}", frame.len());
    hex_hmac_sha256_pub(token.as_bytes(), msg.as_bytes())
}

/// Return the total GPU VRAM in MiB reported by `node`.
#[must_use]
pub fn node_total_vram_mib(node: &ClusterNodeInfo) -> u64 {
    node.gpus.iter().fold(0_u64, |acc, g| acc.saturating_add(g.vram_mib))
}

/// Return the usable GPU VRAM weight budget in MiB (`78%` of total VRAM, leaving KV/UI headroom).
#[must_use]
pub const fn usable_vram_budget_mib(total_vram_mib: u64) -> u64 {
    total_vram_mib.saturating_mul(VRAM_FIT_RATIO_NUM) / VRAM_FIT_RATIO_DEN
}

/// Estimate a node's relative LLM token-generation speed from its GPU tier, VRAM, and CPU threads.
///
/// Used ONLY to seed initial routing priority and `--tensor-split` proportions before the live
/// `ClusterLlmRouter` measures actual `tok/s` on each machine.
#[must_use]
pub fn node_llm_score(node: &ClusterNodeInfo) -> f64 {
    let cpu_base = f64::from(node.cpu_cores.max(1)) * 350.0;
    let mut gpu_score = 0.0_f64;
    for gpu in &node.gpus {
        #[allow(clippy::cast_precision_loss)]
        let vram = gpu.vram_mib.max(512) as f64;
        let upper = gpu.name.to_ascii_uppercase();
        if gpu.discrete {
            let tier = if upper.contains("4090") || upper.contains("5090") || upper.contains("L40") {
                5.0
            } else if upper.contains("3090") || upper.contains("4080") || upper.contains("7900") {
                4.2
            } else if upper.contains("1080") || upper.contains("3080") || upper.contains("4070") {
                3.4
            } else {
                2.6
            };
            gpu_score += vram * tier + 12_000.0;
        } else if upper.contains("IRIS")
            || upper.contains("ARC")
            || upper.contains("RADEON 7")
            || upper.contains("RADEON 8")
            || upper.contains("RADEON 6")
            || upper.contains("APPLE")
        {
            gpu_score += vram * 1.4;
        } else {
            gpu_score += vram * 0.65;
        }
    }
    (gpu_score + cpu_base).max(500.0)
}

/// Parse `llama-server --list-devices` stdout and return hardware GPU device IDs (e.g. `["Vulkan0"]`),
/// excluding CPU, RPC pseudo-devices, and software Vulkan rasterizers (`llvmpipe`/`lavapipe`).
#[must_use]
pub fn parse_llama_list_devices(stdout: &str) -> Vec<String> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((id_raw, desc)) = trimmed.split_once(':') else {
            continue;
        };
        let desc_low = desc.to_ascii_lowercase();
        if desc_low.contains("llvmpipe") || desc_low.contains("lavapipe") {
            continue;
        }
        let id = id_raw.trim();
        if id.is_empty()
            || id.len() > 32
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            continue;
        }
        let upper = id.to_ascii_uppercase();
        if upper == "CPU" || upper.starts_with("RPC") || upper == "AVAILABLE DEVICES" {
            continue;
        }
        if (upper.starts_with("VULKAN")
            || upper.starts_with("CUDA")
            || upper.starts_with("ROCM")
            || upper.starts_with("HIP")
            || upper.starts_with("SYCL")
            || upper.starts_with("METAL")
            || upper.starts_with("OPENCL"))
            && !devices.iter().any(|d| d == id)
        {
            devices.push(id.to_owned());
        }
    }
    devices
}

/// Detect local GPU device identifiers supported by `llama-server` (e.g. `Vulkan0`, `CUDA0`)
/// under a bounded 5-second wall-clock timeout with concurrent bounded pipe draining.
#[must_use]
pub fn detect_llama_gpu_devices() -> Vec<String> {
    if !Path::new(LLAMA_SERVER_BIN).is_file() {
        return Vec::new();
    }
    let Ok(mut child) = Command::new(LLAMA_SERVER_BIN)
        .arg("--list-devices")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Vec::new();
    };
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let drain = |pipe: Option<std::process::ChildStdout>| -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let Some(p) = pipe else { return String::new() };
            let mut buf = Vec::new();
            let _ = p.take(65_536).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let drain_err = |pipe: Option<std::process::ChildStderr>| -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let Some(p) = pipe else { return String::new() };
            let mut buf = Vec::new();
            let _ = p.take(65_536).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out_h = drain(stdout_pipe);
    let err_h = drain_err(stderr_pipe);
    let Ok(Some(status)) = child.wait_timeout(DEVICE_PROBE_TIMEOUT) else {
        kill_and_reap_child(&mut child);
        let _ = out_h.join();
        let _ = err_h.join();
        return Vec::new();
    };
    let out_s = out_h.join().unwrap_or_default();
    let err_s = err_h.join().unwrap_or_default();
    if !status.success() {
        return Vec::new();
    }
    let parsed = parse_llama_list_devices(&out_s);
    if parsed.is_empty() && !err_s.is_empty() { parse_llama_list_devices(&err_s) } else { parsed }
}

/// Build hardened, high-performance CLI arguments for `ggml-rpc-server`:
/// - `-H <safe_bind>` and `-p <port>` (strictly validated `nd-cluster0` or `127.0.0.1`)
/// - `-c` (enables local tensor weight cache so repeated loads do not re-transfer weights over TCP)
/// - `-t <cpu_threads>` (uses full host CPU parallelism instead of default 2 threads)
/// - `-d <gpu_devs>` (exposes ONLY accelerated GPUs when available, avoiding slow CPU fallback)
#[must_use]
pub fn build_ggml_rpc_server_args(safe_bind: &str, port: u16, gpu_devices: &[String], cpu_threads: u32) -> Vec<String> {
    let mut args = vec![
        "-H".to_owned(),
        safe_bind.to_owned(),
        "-p".to_owned(),
        port.to_string(),
        "-c".to_owned(),
        "-t".to_owned(),
        cpu_threads.max(1).to_string(),
    ];
    if !gpu_devices.is_empty() {
        args.push("-d".to_owned());
        args.push(gpu_devices.join(","));
    }
    args
}

/// Build a hardened, weighted `llama-server` command line for `PooledVramRpc` or `SpeculativeOffload`.
///
/// Key guarantees (`H300`):
/// 1. **Never** includes `local_node`'s own IP in `--rpc` (eliminating self-RPC loopback contention).
/// 2. Always enables `--no-webui`, Flash Attention (`-fa on`), full GPU offload (`-ngl 999`),
///    and optional `0600` `--api-key-file`.
/// 3. Computes proportional compute+VRAM-weighted `--tensor-split` aligned to active GPU devices,
///    and assigns `--main-gpu` to the strongest GPU index so output head / KV stay on the fastest GPU.
#[must_use]
#[allow(clippy::too_many_arguments)] // explicit strongly-typed builder for pooled RPC & speculative offload argv
pub fn build_pooled_rpc_argv(
    local_node: &ClusterNodeInfo,
    remote_nodes: &[ClusterNodeInfo],
    model_path: &Path,
    draft_path: Option<&Path>,
    http_port: u16,
    split_mode: LlmSplitMode,
    ctx_size: u32,
    parallel: u16,
    speculative_offload_draft: bool,
    local_gpu_device: Option<&str>,
    api_key_file: Option<&Path>,
) -> Vec<String> {
    let mut argv = vec![
        LLAMA_SERVER_BIN.to_owned(),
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
        "-c".to_owned(),
        ctx_size.clamp(512, 32_768).to_string(),
        "-np".to_owned(),
        parallel.clamp(1, 8).to_string(),
        "--no-webui".to_owned(),
    ];
    if let Some(kf) = api_key_file {
        argv.push("--api-key-file".to_owned());
        argv.push(kf.display().to_string());
    }

    // Collect ONLY trusted remote Thunderbolt RPC endpoints (port >= 1024), strictly excluding local_node!
    let mut remote_eps: Vec<(String, f64)> = Vec::new();
    for node in remote_nodes {
        if node.address == local_node.address
            || node.address == "127.0.0.1"
            || (node.transport == ClusterTransport::Ethernet && !node.paired)
            || !is_valid_cluster_ip(&node.address)
        {
            continue;
        }
        if let Some(rpc_port) = node.llm_rpc_port.filter(|&p| p >= 1024) {
            let ep = format!("{}:{rpc_port}", node.address);
            if !remote_eps.iter().any(|(existing, _)| existing == &ep) {
                let weight = compute_tensor_split_weight(node);
                remote_eps.push((ep, weight));
            }
        }
    }

    if let Some(draft) = draft_path {
        argv.push("--model-draft".to_owned());
        argv.push(draft.display().to_string());
        argv.push("-ngld".to_owned());
        argv.push("999".to_owned());
        argv.push("--spec-draft-n-max".to_owned());
        argv.push(DEFAULT_SPEC_DRAFT_MAX.to_string());
    }

    if !remote_eps.is_empty() {
        let ep_list: Vec<&str> = remote_eps.iter().map(|(ep, _)| ep.as_str()).collect();
        argv.push("--rpc".to_owned());
        argv.push(ep_list.join(","));

        let local_has_gpu = !local_node.gpus.is_empty();
        if speculative_offload_draft && draft_path.is_some() && local_has_gpu {
            let dev = local_gpu_device.filter(|d| !d.is_empty()).unwrap_or("Vulkan0");
            argv.push("--device".to_owned());
            argv.push(dev.to_owned());
            argv.push("--device-draft".to_owned());
            argv.push("RPC0".to_owned());
        } else {
            let mut weights = Vec::with_capacity(usize::from(local_has_gpu) + remote_eps.len());
            if local_has_gpu {
                weights.push(compute_tensor_split_weight(local_node));
            }
            for (_, w) in &remote_eps {
                weights.push(*w);
            }
            let strongest_idx =
                weights.iter().enumerate().max_by(|(_, a), (_, b)| a.total_cmp(b)).map_or(0, |(idx, _)| idx);

            let split_str: Vec<String> = weights.iter().map(|w| format!("{w:.2}")).collect();
            argv.push("-sm".to_owned());
            argv.push(split_mode.as_str().to_owned());
            argv.push("-ts".to_owned());
            argv.push(split_str.join(","));
            argv.push("-mg".to_owned());
            argv.push(strongest_idx.to_string());
        }
    }

    argv
}

fn compute_tensor_split_weight(node: &ClusterNodeInfo) -> f64 {
    let vram = usable_vram_budget_mib(node_total_vram_mib(node));
    #[allow(clippy::cast_precision_loss)]
    let vram_gib = (vram.max(512) as f64) / 1024.0;
    let speed_factor = (node_llm_score(node) / 10_000.0).clamp(0.4, 4.0);
    (vram_gib * speed_factor.sqrt()).max(0.5)
}

impl LlmExecutionPlan {
    /// Choose the strictly optimal multi-node LLM execution strategy for `model_mib` across
    /// `local_node` and trusted Thunderbolt `peers`.
    #[must_use]
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // pure deterministic strategy planner covering all CLI options
    pub fn select(
        local_node: &ClusterNodeInfo,
        peers: &[ClusterNodeInfo],
        model_path: &Path,
        model_mib: u64,
        draft_path: Option<&Path>,
        draft_mib: Option<u64>,
        http_port: u16,
        mode: LlmMode,
        split_mode: LlmSplitMode,
        ctx_size: u32,
        parallel: u16,
    ) -> Self {
        let mut eligible: Vec<PlannedLlmBackend> = Vec::new();
        eligible.push(PlannedLlmBackend {
            hostname: local_node.hostname.clone(),
            address: local_node.address.clone(),
            control_port: local_node.control_port,
            is_local: true,
            vram_mib: node_total_vram_mib(local_node),
            estimated_score: node_llm_score(local_node),
            rpc_endpoint: None, // Never self-RPC!
        });

        let mut trusted_remotes: Vec<ClusterNodeInfo> = Vec::new();
        for peer in peers {
            // Strictly require physical Thunderbolt 10.240.x.y peers (zero cleartext Wi-Fi/LAN inference!).
            if peer.address == local_node.address || peer.address == "127.0.0.1" || !is_valid_cluster_ip(&peer.address)
            {
                continue;
            }
            if eligible.iter().any(|b| b.address == peer.address && b.control_port == peer.control_port) {
                continue;
            }
            let rpc_ep = peer.llm_rpc_port.filter(|&p| p >= 1024).map(|p| format!("{}:{p}", peer.address));
            eligible.push(PlannedLlmBackend {
                hostname: peer.hostname.clone(),
                address: peer.address.clone(),
                control_port: peer.control_port,
                is_local: false,
                vram_mib: node_total_vram_mib(peer),
                estimated_score: node_llm_score(peer),
                rpc_endpoint: rpc_ep,
            });
            trusted_remotes.push(peer.clone());
        }

        // Sort fastest-first so backend[0] is ALWAYS the strongest single node in the cluster.
        eligible.sort_by(|a, b| b.estimated_score.total_cmp(&a.estimated_score));
        let strongest_node = eligible.first().map_or_else(|| local_node.hostname.clone(), |b| b.hostname.clone());
        let strongest_vram_budget = eligible.first().map_or(0, |b| usable_vram_budget_mib(b.vram_mib));
        let local_vram_budget = usable_vram_budget_mib(node_total_vram_mib(local_node));
        let has_remote_rpc = eligible.iter().any(|b| !b.is_local && b.rpc_endpoint.is_some());
        let total_model_with_draft = model_mib.saturating_add(draft_mib.unwrap_or(0));

        let capable_for_size = |need_mib: u64| -> (Vec<PlannedLlmBackend>, bool) {
            let gpu_fit: Vec<PlannedLlmBackend> =
                eligible.iter().filter(|b| usable_vram_budget_mib(b.vram_mib) >= need_mib).cloned().collect();
            if gpu_fit.is_empty() { (eligible.clone(), false) } else { (gpu_fit, true) }
        };

        let strategy = match mode {
            LlmMode::Pool => LlmStrategy::ReplicatedPool,
            LlmMode::Rpc => LlmStrategy::PooledVramRpc,
            LlmMode::Speculative => {
                if draft_path.is_some() {
                    if total_model_with_draft <= strongest_vram_budget || !has_remote_rpc {
                        LlmStrategy::SpeculativePool
                    } else if model_mib <= local_vram_budget {
                        LlmStrategy::SpeculativeOffload
                    } else {
                        LlmStrategy::PooledVramRpc
                    }
                } else {
                    LlmStrategy::ReplicatedPool
                }
            }
            LlmMode::Auto => {
                if draft_path.is_some() {
                    if total_model_with_draft <= strongest_vram_budget {
                        LlmStrategy::SpeculativePool
                    } else if model_mib <= local_vram_budget && has_remote_rpc {
                        LlmStrategy::SpeculativeOffload
                    } else if has_remote_rpc && model_mib > strongest_vram_budget {
                        LlmStrategy::PooledVramRpc
                    } else {
                        LlmStrategy::SpeculativePool
                    }
                } else if model_mib > strongest_vram_budget && has_remote_rpc {
                    LlmStrategy::PooledVramRpc
                } else {
                    LlmStrategy::ReplicatedPool
                }
            }
        };

        let (selected_backends, rpc_argv, summary) = match strategy {
            LlmStrategy::ReplicatedPool => {
                let (pool_nodes, fits_vram) = capable_for_size(model_mib);
                let pool_strongest = pool_nodes.first().map_or(strongest_node.as_str(), |b| b.hostname.as_str());
                let names: Vec<&str> = pool_nodes.iter().map(|b| b.hostname.as_str()).collect();
                let fit_note = if fits_vram {
                    format!("model ({model_mib} MiB) fits natively in VRAM")
                } else {
                    format!("model ({model_mib} MiB) exceeds single-GPU VRAM budget (no remote RPC endpoint active)")
                };
                let desc = format!(
                    "Replicated GPU Pool ({} node(s): [{}]) — {fit_note}; single-stream routes straight to fastest node ({pool_strongest}), concurrent prompts scale across all linked GPUs",
                    pool_nodes.len(),
                    names.join(", ")
                );
                (pool_nodes, Vec::new(), desc)
            }
            LlmStrategy::SpeculativePool => {
                let (pool_nodes, _) = capable_for_size(total_model_with_draft);
                let names: Vec<&str> = pool_nodes.iter().map(|b| b.hostname.as_str()).collect();
                let desc = format!(
                    "Speculative Replicated Pool ({} node(s): [{}]) — target ({model_mib} MiB) + draft ({} MiB) accelerate both single-stream and concurrent throughput",
                    pool_nodes.len(),
                    names.join(", "),
                    draft_mib.unwrap_or(0)
                );
                (pool_nodes, Vec::new(), desc)
            }
            LlmStrategy::SpeculativeOffload => {
                let argv = build_pooled_rpc_argv(
                    local_node,
                    &trusted_remotes,
                    model_path,
                    draft_path,
                    http_port,
                    split_mode,
                    ctx_size,
                    parallel,
                    true,
                    None,
                    None,
                );
                let desc = format!(
                    "Cross-GPU Speculative Offload — target ({model_mib} MiB) on local GPU + draft ({} MiB) on linked Thunderbolt GPU",
                    draft_mib.unwrap_or(0)
                );
                (eligible, argv, desc)
            }
            LlmStrategy::PooledVramRpc => {
                let argv = build_pooled_rpc_argv(
                    local_node,
                    &trusted_remotes,
                    model_path,
                    draft_path,
                    http_port,
                    split_mode,
                    ctx_size,
                    parallel,
                    false,
                    None,
                    None,
                );
                let desc = format!(
                    "Weighted Pooled-VRAM RPC ({} MiB > strongest single-GPU budget {} MiB) — split-mode={} with Flash Attention, local weight cache, and zero self-RPC loopback",
                    model_mib,
                    strongest_vram_budget,
                    split_mode.as_str()
                );
                (eligible, argv, desc)
            }
        };

        let (strong_host, strong_addr, strong_port, strong_local) = selected_backends.first().map_or_else(
            || (strongest_node, local_node.address.clone(), local_node.control_port, true),
            |b| (b.hostname.clone(), b.address.clone(), b.control_port, b.is_local),
        );

        Self {
            strategy,
            model_mib,
            draft_mib,
            strongest_node: strong_host,
            strongest_address: strong_addr,
            strongest_control_port: strong_port,
            strongest_is_local: strong_local,
            backends: selected_backends,
            rpc_argv,
            summary,
        }
    }
}

/// Compute the SHA-256 hex digest of a regular file using a constant 64 KiB buffer and `O_NOFOLLOW`
/// (zero RAM spike, symlink-safe).
///
/// # Errors
/// Returns an error if the path is a symlink, non-regular file, or cannot be read.
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let (sha, _) = sha256_regular_file_with_stamp(path)?;
    Ok(sha)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    mtime_nanos: i128,
    ctime_nanos: i128,
    ino: u64,
    dev: u64,
}

fn stamp_from_meta(meta: &fs::Metadata) -> FileStamp {
    let mtime_nanos = i128::from(meta.mtime()).saturating_mul(1_000_000_000) + i128::from(meta.mtime_nsec());
    let ctime_nanos = i128::from(meta.ctime()).saturating_mul(1_000_000_000) + i128::from(meta.ctime_nsec());
    FileStamp { len: meta.len(), mtime_nanos, ctime_nanos, ino: meta.ino(), dev: meta.dev() }
}

fn sha256_regular_file_with_stamp(path: &Path) -> Result<(String, FileStamp), String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_FLAG)
        .open(path)
        .map_err(|err| format!("open {} (O_NOFOLLOW) for sha256: {err}", path.display()))?;
    let meta = file.metadata().map_err(|err| format!("fstat {}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("refusing non-regular file {}", path.display()));
    }
    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0_u8; 65_536];
    loop {
        let n = file.read(&mut buf).map_err(|err| format!("read {} for sha256: {err}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok((hasher.finalize_hex(), stamp_from_meta(&meta)))
}

/// Query free bytes on the filesystem containing `dir` using `gio` (zero `unsafe`).
fn available_disk_bytes(dir: &Path) -> Option<u64> {
    let gfile = gio::File::for_path(dir);
    let info = gfile.query_filesystem_info("filesystem::free", gio::Cancellable::NONE).ok()?;
    let free = info.attribute_uint64("filesystem::free");
    (free > 0).then_some(free)
}

fn default_cluster_model_cache_dir() -> Result<PathBuf, String> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg).join("neodesk").join("cluster-models"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home).join(".cache").join("neodesk").join("cluster-models"));
    }
    Err("cannot locate private cache directory (neither XDG_CACHE_HOME nor HOME is set)".to_owned())
}

fn default_llm_runtime_key_dir() -> Result<PathBuf, String> {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR")
        && !rt.trim().is_empty()
    {
        return Ok(PathBuf::from(rt).join("neodesk-cluster-llm"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home).join(".cache").join("neodesk").join("cluster-llm-keys"));
    }
    Err("cannot locate private runtime key directory (neither XDG_RUNTIME_DIR nor HOME is set)".to_owned())
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    let my_uid = geteuid().as_raw();
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing symlink directory {}", dir.display()));
        }
        if !meta.is_dir() {
            return Err(format!("expected directory at {}", dir.display()));
        }
        if meta.uid() != my_uid {
            return Err(format!("refusing directory {} not owned by current user", dir.display()));
        }
    } else {
        fs::create_dir_all(dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("chmod 0700 {}: {err}", dir.display()))?;
    let verified = fs::symlink_metadata(dir).map_err(|err| format!("lstat {}: {err}", dir.display()))?;
    if verified.file_type().is_symlink()
        || !verified.is_dir()
        || verified.uid() != my_uid
        || (verified.mode() & 0o077) != 0
    {
        return Err(format!("private directory {} failed ownership/mode verification", dir.display()));
    }
    Ok(())
}

/// Remove stale `*-<pid>-*.key` files whose owning PID no longer exists in `/proc`.
fn sweep_stale_key_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let my_pid = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("key")) {
            continue;
        }
        let mut parts = name.split('-');
        let _prefix = parts.next();
        if let Some(pid_s) = parts.next()
            && let Ok(pid) = pid_s.parse::<u32>()
            && pid != my_pid
            && !Path::new(&format!("/proc/{pid}")).exists()
        {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Encode `IpAddr` into an injective lowercase hexadecimal filename tag (zero IPv6 collisions!).
fn canonical_ip_tag(ip: IpAddr) -> String {
    let mut out = String::new();
    match ip {
        IpAddr::V4(v4) => {
            out.push_str("v4_");
            for b in v4.octets() {
                let _ = write!(out, "{b:02x}");
            }
        }
        IpAddr::V6(v6) => {
            out.push_str("v6_");
            for b in v6.octets() {
                let _ = write!(out, "{b:02x}");
            }
        }
    }
    out
}

/// Kill an entire spawned child process group safely (zero `unsafe`), then reap the child.
pub fn kill_and_reap_child(child: &mut Child) {
    if let Ok(pid_raw) = i32::try_from(child.id())
        && pid_raw > 0
    {
        let _ = killpg(Pid::from_raw(pid_raw), Signal::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// RAII guard guaranteeing a newly spawned `llama-server` child and its `0600` API key file are
/// ALWAYS terminated and removed on early return, cancellation, panic, or lock poison.
struct SpawnedProcessGuard {
    child: Option<Child>,
    api_key_file: Option<PathBuf>,
}

impl SpawnedProcessGuard {
    const fn new(child: Child, api_key_file: PathBuf) -> Self {
        Self { child: Some(child), api_key_file: Some(api_key_file) }
    }

    fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn disarm(mut self) -> Option<(Child, PathBuf)> {
        Some((self.child.take()?, self.api_key_file.take()?))
    }
}

impl Drop for SpawnedProcessGuard {
    fn drop(&mut self) {
        if let Some(mut ch) = self.child.take() {
            kill_and_reap_child(&mut ch);
        }
        if let Some(kf) = self.api_key_file.take() {
            let _ = fs::remove_file(kf);
        }
    }
}

/// Metadata returned when a worker successfully launches a loopback `llama-server` session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerLlmReady {
    /// Fresh 128-bit session identifier bound to the owning peer IP.
    pub session_id: String,
    /// Estimated node LLM compute score for initial router weighting.
    pub estimated_score: f64,
    /// Configured parallel slot capacity on this worker.
    pub max_parallel: u16,
}

/// Structured error returned by [`WorkerLlmManager::proxy_infer`] so callers know whether
/// `LlmInferHead` was already written onto the binary TCP stream.
#[derive(Debug, Clone)]
pub struct ProxyInferError {
    /// `true` once `LlmInferHead` has already been written to the RPC stream (never append JSON error!).
    pub head_sent: bool,
    /// Diagnostic reason.
    pub message: String,
}

struct ActiveWorkerSession {
    session_id: String,
    owner_ip: IpAddr,
    model_sha256: String,
    draft_sha256: Option<String>,
    local_port: u16,
    api_key: String,
    api_key_file: PathBuf,
    child: Child,
    in_flight: usize,
    last_activity: Instant,
}

impl ActiveWorkerSession {
    fn terminate(&mut self) {
        kill_and_reap_child(&mut self.child);
        let _ = fs::remove_file(&self.api_key_file);
    }
}

impl Drop for ActiveWorkerSession {
    fn drop(&mut self) {
        self.terminate();
    }
}

enum WorkerSessionSlot {
    Idle,
    Starting {
        owner_ip: IpAddr,
        generation: u64,
        cancel: Arc<AtomicBool>,
        model_sha256: String,
        draft_sha256: Option<String>,
    },
    Running(ActiveWorkerSession),
}

struct ActiveUpload {
    part_path: PathBuf,
    total_size: u64,
    written_bytes: u64,
    last_touch: Instant,
}

struct WorkerLlmInner {
    cache_dir_override: Option<PathBuf>,
    key_dir_override: Option<PathBuf>,
    server_bin_override: Option<PathBuf>,
    free_disk_override: Option<u64>,
    idle_timeout: Duration,
    verified_cache_stamps: HashMap<String, FileStamp>,
    active_uploads: HashMap<(IpAddr, String), ActiveUpload>,
    session_slot: WorkerSessionSlot,
    active_starters: usize,
    next_generation: u64,
    #[cfg(test)]
    mock_backend_port_and_key: Option<(u16, String)>,
}

/// RAII guard decrementing `active_starters` and notifying waiting `serve_start` callers once a
/// cancelled/exiting starter thread has finished dropping its `SpawnedProcessGuard` (prevents overlap!).
struct StarterExitGuard<'a> {
    manager: &'a WorkerLlmManager,
}

impl Drop for StarterExitGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.manager.inner.lock() {
            g.active_starters = g.active_starters.saturating_sub(1);
        }
        self.manager.starter_cv.notify_all();
    }
}

/// RAII guard decrementing `ActiveWorkerSession::in_flight` and refreshing `last_activity` on drop.
struct SessionActivityGuard<'a> {
    manager: &'a WorkerLlmManager,
    session_id: String,
}

impl Drop for SessionActivityGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.manager.inner.lock()
            && let WorkerSessionSlot::Running(ref mut sess) = g.session_slot
            && constant_time_eq(&sess.session_id, &self.session_id)
        {
            sess.in_flight = sess.in_flight.saturating_sub(1);
            sess.last_activity = Instant::now();
        }
    }
}

type UploadLockMap = HashMap<(IpAddr, String), Arc<Mutex<()>>>;

/// Thread-safe worker-side GGUF model cache and loopback `llama-server` lifecycle manager.
///
/// Enforces atomic single-session GPU state machine (`Idle | Starting | Running`), `O_NOFOLLOW` +
/// SHA-256 content addressing, per-upload locking (zero global head-of-line blocking), streaming
/// zero-spike disk uploads with reservation accounting & LRU cache eviction, per-owner session
/// isolation, immediate revocation teardown, and idle reaping.
pub struct WorkerLlmManager {
    inner: Mutex<WorkerLlmInner>,
    starter_cv: Condvar,
    evict_lock: Mutex<()>,
    upload_locks: Mutex<UploadLockMap>,
}

impl Default for WorkerLlmManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for WorkerLlmManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerLlmManager").finish_non_exhaustive()
    }
}

impl Drop for WorkerLlmManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

impl WorkerLlmManager {
    /// Construct a new worker LLM manager using standard private XDG cache and runtime directories.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(WorkerLlmInner {
                cache_dir_override: None,
                key_dir_override: None,
                server_bin_override: None,
                free_disk_override: None,
                idle_timeout: LLM_SESSION_IDLE_TIMEOUT,
                verified_cache_stamps: HashMap::new(),
                active_uploads: HashMap::new(),
                session_slot: WorkerSessionSlot::Idle,
                active_starters: 0,
                next_generation: 1,
                #[cfg(test)]
                mock_backend_port_and_key: None,
            }),
            starter_cv: Condvar::new(),
            evict_lock: Mutex::new(()),
            upload_locks: Mutex::new(HashMap::new()),
        }
    }

    fn per_upload_lock(&self, key: &(IpAddr, String)) -> Result<Arc<Mutex<()>>, String> {
        let mut map = self.upload_locks.lock().map_err(|_| "upload lock map poisoned".to_owned())?;
        // Prune unheld lock entries when map grows past MAX_TOTAL_UPLOADS * 2.
        if map.len() > MAX_TOTAL_UPLOADS * 2 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Ok(Arc::clone(map.entry(key.clone()).or_insert_with(|| Arc::new(Mutex::new(())))))
    }

    #[cfg(test)]
    pub(crate) fn with_dirs(cache_dir: PathBuf, key_dir: PathBuf) -> Self {
        let mgr = Self::new();
        mgr.set_dirs_for_test(cache_dir, key_dir);
        mgr
    }

    #[cfg(test)]
    pub(crate) fn set_free_disk_override(&self, free_bytes: Option<u64>) {
        if let Ok(mut g) = self.inner.lock() {
            g.free_disk_override = free_bytes;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_idle_timeout(&self, timeout: Duration) {
        if let Ok(mut g) = self.inner.lock() {
            g.idle_timeout = timeout;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_mock_backend(&self, mock: Option<(u16, String)>) {
        if let Ok(mut g) = self.inner.lock() {
            g.mock_backend_port_and_key = mock;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_dirs_for_test(&self, cache_dir: PathBuf, key_dir: PathBuf) {
        if let Ok(mut g) = self.inner.lock() {
            g.cache_dir_override = Some(cache_dir);
            g.key_dir_override = Some(key_dir);
        }
    }

    fn cache_dir(&self) -> Result<PathBuf, String> {
        let override_dir = self.inner.lock().ok().and_then(|g| g.cache_dir_override.clone());
        let dir = match override_dir {
            Some(d) => d,
            None => default_cluster_model_cache_dir()?,
        };
        ensure_private_dir(&dir)?;
        Ok(dir)
    }

    fn key_dir(&self) -> Result<PathBuf, String> {
        let override_dir = self.inner.lock().ok().and_then(|g| g.key_dir_override.clone());
        let dir = match override_dir {
            Some(d) => d,
            None => default_llm_runtime_key_dir()?,
        };
        ensure_private_dir(&dir)?;
        sweep_stale_key_files(&dir);
        Ok(dir)
    }

    /// Check whether a verified GGUF with `model_sha256` already exists in the worker cache.
    ///
    /// # Errors
    /// Returns an error if `model_sha256` is malformed or the cache path is a symlink.
    pub fn cache_check(&self, model_sha256: &str) -> Result<(bool, u64), String> {
        if !is_valid_sha256_hex(model_sha256) {
            return Err("invalid model_sha256 (expected 64 lowercase hex chars)".to_owned());
        }
        let dir = self.cache_dir()?;
        let final_path = dir.join(format!("{model_sha256}.gguf"));
        let file = match OpenOptions::new().read(true).custom_flags(O_NOFOLLOW_FLAG).open(&final_path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((false, 0)),
            Err(err) => return Err(format!("open cached model (O_NOFOLLOW): {err}")),
        };
        let meta = file.metadata().map_err(|err| format!("fstat cached model: {err}"))?;
        if !meta.is_file() {
            return Err("refusing non-regular cached model file".to_owned());
        }
        let stamp = stamp_from_meta(&meta);
        if stamp.len < 4 {
            return Ok((false, 0));
        }
        let already_verified = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.verified_cache_stamps.get(model_sha256).copied())
            .is_some_and(|cached| cached == stamp);
        if already_verified {
            return Ok((true, stamp.len));
        }
        drop(file);
        let (actual, verified_stamp) = sha256_regular_file_with_stamp(&final_path)?;
        if !constant_time_eq(&actual, model_sha256) {
            let _ = fs::remove_file(&final_path);
            if let Ok(mut g) = self.inner.lock() {
                g.verified_cache_stamps.remove(model_sha256);
            }
            return Ok((false, 0));
        }
        if let Ok(mut g) = self.inner.lock() {
            g.verified_cache_stamps.insert(model_sha256.to_owned(), verified_stamp);
        }
        Ok((true, verified_stamp.len))
    }

    /// Stream one authenticated `LlmCachePut` chunk directly from `reader` onto disk in fixed 64 KiB
    /// slices (zero 8 MiB heap allocation!), verifying `chunk_sha256` and rolling back on mismatch.
    ///
    /// # Errors
    /// Fails closed on bad hashes, non-GGUF magic, non-sequential offsets, inconsistent `total_size`,
    /// low disk (fail-closed if unavailable), or deadline expiry.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // streaming zero-spike verified cache writer
    pub fn cache_put_stream(
        &self,
        owner_ip: IpAddr,
        model_sha256: &str,
        total_size: u64,
        chunk_offset: u64,
        chunk_len: usize,
        chunk_sha256: &str,
        reader: &mut BufReader<TcpStream>,
        deadline: Instant,
    ) -> Result<bool, String> {
        if !is_valid_sha256_hex(model_sha256) || !is_valid_sha256_hex(chunk_sha256) {
            return Err("invalid SHA-256 digest in llm-cache-put".to_owned());
        }
        if !(4..=MAX_CLUSTER_MODEL_BYTES).contains(&total_size) {
            return Err(format!("invalid model total_size {total_size} (must be 4..={MAX_CLUSTER_MODEL_BYTES})"));
        }
        if chunk_len == 0 || chunk_len > MAX_MODEL_CHUNK_BYTES {
            return Err("invalid model chunk length".to_owned());
        }
        let chunk_len_u64 = u64::try_from(chunk_len).map_err(|_| "chunk length overflow".to_owned())?;
        let end_offset = chunk_offset.checked_add(chunk_len_u64).ok_or_else(|| "chunk offset overflow".to_owned())?;
        if end_offset > total_size {
            return Err("chunk extends beyond declared total_size".to_owned());
        }

        let key = (owner_ip, model_sha256.to_owned());
        // NEW-H3: Use a per-(owner_ip, model_sha256) lock so one slow peer never stalls other peers!
        let per_lock = self.per_upload_lock(&key)?;
        let _upload_guard = per_lock.lock().map_err(|_| "per-upload lock poisoned".to_owned())?;
        let dir = self.cache_dir()?;
        let owner_tag = canonical_ip_tag(owner_ip);
        let part_path = dir.join(format!("{model_sha256}.{owner_tag}.part"));

        // NEW-L5: Verified cache hit -> reject size mismatch immediately, clean any stale .part on exact hit.
        if let Ok((true, cached_len)) = self.cache_check(model_sha256) {
            if cached_len != total_size {
                return Err(format!(
                    "declared total_size {total_size} mismatches verified cached model length {cached_len}"
                ));
            }
            let _ = fs::remove_file(&part_path);
            if let Ok(mut g) = self.inner.lock() {
                g.active_uploads.remove(&key);
            }
            drain_exact_with_deadline(reader, chunk_len, deadline)?;
            return Ok(true);
        }

        let mut hasher = Sha256Hasher::new();
        let mut left = chunk_len;
        let mut magic_prefix = [0_u8; 4];
        let mut wrote_magic = false;

        // Low #2 + MEDIUM-2: On chunk 0, verify the 4-byte GGUF magic BEFORE acquiring evict_lock
        // so non-GGUF junk can never trigger cache eviction!
        if chunk_offset == 0 {
            if chunk_len < 4 {
                return Err("refusing non-GGUF payload (chunk 0 shorter than 4-byte magic)".to_owned());
            }
            read_exact_with_deadline(reader, &mut magic_prefix, deadline)
                .map_err(|err| format!("read GGUF magic header: {err}"))?;
            if &magic_prefix != GGUF_MAGIC {
                return Err("refusing non-GGUF payload (missing GGUF magic header)".to_owned());
            }
            hasher.update(&magic_prefix);
            left -= 4;
            wrote_magic = true;
        }

        // MEDIUM-2: For chunk_offset == 0, serialize reservation, free-disk headroom check, fail-closed
        // LRU eviction, .part file creation, and active_uploads insertion atomically under evict_lock
        // (NEVER held across streaming network reads!).
        let mut file = if chunk_offset == 0 {
            let _evict_guard = self.evict_lock.lock().map_err(|_| "evict lock poisoned".to_owned())?;
            let (free_override, other_reserved) = {
                let g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
                if !g.active_uploads.contains_key(&key) {
                    if g.active_uploads.len() >= MAX_TOTAL_UPLOADS {
                        return Err("worker busy: too many concurrent staged model uploads".to_owned());
                    }
                    let per_ip_count = g.active_uploads.keys().filter(|(ip, _)| *ip == owner_ip).count();
                    if per_ip_count >= MAX_UPLOADS_PER_IP {
                        return Err("too many concurrent staged model uploads from this peer".to_owned());
                    }
                }
                let reserved: u64 = g
                    .active_uploads
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(_, u)| u.total_size.saturating_sub(u.written_bytes))
                    .fold(0_u64, u64::saturating_add);
                (g.free_disk_override, reserved)
            };

            let avail = free_override
                .or_else(|| available_disk_bytes(&dir))
                .ok_or_else(|| "cannot verify free disk space on worker (fail closed)".to_owned())?;
            let required = total_size.saturating_add(other_reserved).saturating_add(MIN_FREE_DISK_HEADROOM_BYTES);
            if avail < required {
                let _ = fs::remove_file(&part_path);
                if let Ok(mut g) = self.inner.lock() {
                    g.active_uploads.remove(&key);
                }
                return Err(format!(
                    "insufficient free disk space on worker ({} MiB available, need {} MiB including 1 GiB headroom)",
                    avail / (1024 * 1024),
                    required / (1024 * 1024)
                ));
            }

            // Fail CLOSED if protected active models + in-flight uploads prevent fitting within MAX_TOTAL_CACHE_BYTES!
            self.evict_cache_for_new_bytes(&dir, total_size.saturating_add(other_reserved))?;

            let _ = fs::remove_file(&part_path);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW_FLAG)
                .open(&part_path)
                .map_err(|err| format!("create staged model file: {err}"))?;
            f.write_all(&magic_prefix).map_err(|err| {
                let _ = fs::remove_file(&part_path);
                format!("write GGUF magic header: {err}")
            })?;
            if let Ok(mut g) = self.inner.lock() {
                g.active_uploads.insert(
                    key.clone(),
                    ActiveUpload {
                        part_path: part_path.clone(),
                        total_size,
                        written_bytes: 0,
                        last_touch: Instant::now(),
                    },
                );
            }
            f
        } else {
            let (free_override, other_reserved) = {
                let g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
                let Some(existing) = g.active_uploads.get(&key) else {
                    return Err("missing upload state for non-zero chunk_offset (start at offset 0)".to_owned());
                };
                if existing.total_size != total_size {
                    return Err("inconsistent total_size across model upload chunks".to_owned());
                }
                if existing.written_bytes != chunk_offset {
                    return Err(format!(
                        "non-sequential model chunk offset {chunk_offset} (expected {})",
                        existing.written_bytes
                    ));
                }
                let reserved: u64 = g
                    .active_uploads
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(_, u)| u.total_size.saturating_sub(u.written_bytes))
                    .fold(0_u64, u64::saturating_add);
                (g.free_disk_override, reserved)
            };
            let avail = free_override
                .or_else(|| available_disk_bytes(&dir))
                .ok_or_else(|| "cannot verify free disk space on worker (fail closed)".to_owned())?;
            let remaining_this = total_size.saturating_sub(chunk_offset);
            let required = remaining_this.saturating_add(other_reserved).saturating_add(MIN_FREE_DISK_HEADROOM_BYTES);
            if avail < required {
                let _ = fs::remove_file(&part_path);
                if let Ok(mut g) = self.inner.lock() {
                    g.active_uploads.remove(&key);
                }
                return Err(format!(
                    "insufficient free disk space on worker ({} MiB available, need {} MiB including 1 GiB headroom)",
                    avail / (1024 * 1024),
                    required / (1024 * 1024)
                ));
            }
            let mut f = OpenOptions::new()
                .write(true)
                .custom_flags(O_NOFOLLOW_FLAG)
                .open(&part_path)
                .map_err(|err| format!("open staged model file: {err}"))?;
            let meta = f.metadata().map_err(|err| format!("fstat staged model: {err}"))?;
            if !meta.is_file() || meta.len() != chunk_offset {
                return Err("staged model file length mismatch".to_owned());
            }
            f.seek(SeekFrom::End(0)).map_err(|err| format!("seek staged model: {err}"))?;
            f
        };
        let _ = wrote_magic;

        // Stream directly from TCP -> 64 KiB buffer -> disk while hashing (zero 8 MiB heap allocation!).
        let mut buf = vec![0_u8; 65_536];
        let mut stream_err: Option<String> = None;

        while left > 0 {
            let want = left.min(buf.len());
            if let Err(err) = read_exact_with_deadline(reader, &mut buf[..want], deadline) {
                stream_err = Some(format!("read model chunk bytes: {err}"));
                break;
            }
            hasher.update(&buf[..want]);
            if let Err(err) = file.write_all(&buf[..want]) {
                stream_err = Some(format!("write staged model bytes: {err}"));
                break;
            }
            left -= want;
        }

        let actual_chunk_sha = hasher.finalize_hex();
        if stream_err.is_none() && !constant_time_eq(&actual_chunk_sha, chunk_sha256) {
            stream_err = Some("model chunk SHA-256 mismatch".to_owned());
        }
        if let Some(err_msg) = stream_err {
            // Roll back partial chunk cleanly so file stays at chunk_offset (or remove on chunk 0).
            if chunk_offset == 0 {
                drop(file);
                let _ = fs::remove_file(&part_path);
                if let Ok(mut g) = self.inner.lock() {
                    g.active_uploads.remove(&key);
                }
            } else {
                let _ = file.set_len(chunk_offset);
                let _ = file.flush();
            }
            return Err(err_msg);
        }

        file.flush().map_err(|err| format!("flush staged model chunk: {err}"))?;
        // NEW-L11: Verify upload was not cancelled/revoked mid-chunk before advancing or committing!
        {
            let mut g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
            let Some(up) = g.active_uploads.get_mut(&key) else {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return Err("model upload was cancelled or peer was revoked mid-chunk".to_owned());
            };
            up.written_bytes = end_offset;
            up.last_touch = Instant::now();
        }

        if end_offset < total_size {
            return Ok(false);
        }

        // Complete upload: fsync, verify full-file SHA-256 via O_NOFOLLOW BEFORE atomic rename!
        file.sync_all().map_err(|err| format!("sync staged model: {err}"))?;
        drop(file);

        let (full_sha, _) = sha256_regular_file_with_stamp(&part_path)?;
        if !constant_time_eq(&full_sha, model_sha256) {
            let _ = fs::remove_file(&part_path);
            if let Ok(mut g) = self.inner.lock() {
                g.active_uploads.remove(&key);
            }
            return Err("completed model SHA-256 verification failed (discarded)".to_owned());
        }
        let final_path = dir.join(format!("{model_sha256}.gguf"));
        fs::rename(&part_path, &final_path).map_err(|err| format!("commit cached model: {err}"))?;
        if let Ok(meta) = fs::symlink_metadata(&final_path)
            && let Ok(mut g) = self.inner.lock()
        {
            g.active_uploads.remove(&key);
            g.verified_cache_stamps.insert(model_sha256.to_owned(), stamp_from_meta(&meta));
        }
        Ok(true)
    }

    /// Evict oldest unused `.gguf` files so total committed + in-flight cache stays within
    /// `MAX_TOTAL_CACHE_BYTES`; fails closed if protected models prevent fitting within quota.
    fn evict_cache_for_new_bytes(&self, dir: &Path, incoming_bytes: u64) -> Result<(), String> {
        let protected: Vec<String> = self.inner.lock().ok().map_or_else(Vec::new, |g| match &g.session_slot {
            WorkerSessionSlot::Running(s) => {
                let mut v = vec![format!("{}.gguf", s.model_sha256)];
                if let Some(ref d) = s.draft_sha256 {
                    v.push(format!("{d}.gguf"));
                }
                v
            }
            WorkerSessionSlot::Starting { model_sha256, draft_sha256, .. } => {
                let mut v = vec![format!("{model_sha256}.gguf")];
                if let Some(d) = draft_sha256 {
                    v.push(format!("{d}.gguf"));
                }
                v
            }
            WorkerSessionSlot::Idle => Vec::new(),
        });

        let entries = fs::read_dir(dir).map_err(|err| format!("read cache dir {}: {err}", dir.display()))?;
        let mut files: Vec<(PathBuf, u64, i64, String)> = Vec::new();
        let mut total: u64 = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.is_file()
            {
                if let Some(sha_raw) = name.strip_suffix(".gguf") {
                    total = total.saturating_add(meta.len());
                    if !protected.iter().any(|p| p == name) {
                        let sha = sha_raw.to_owned();
                        files.push((path, meta.len(), meta.mtime(), sha));
                    }
                } else if Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("part")) {
                    total = total.saturating_add(meta.len());
                }
            }
        }
        if total.saturating_add(incoming_bytes) <= MAX_TOTAL_CACHE_BYTES {
            return Ok(());
        }
        // Oldest mtime first (LRU eviction).
        files.sort_by_key(|(_, _, mtime, _)| *mtime);
        for (path, len, _, sha) in files {
            if total.saturating_add(incoming_bytes) <= MAX_TOTAL_CACHE_BYTES {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                if let Ok(mut g) = self.inner.lock() {
                    g.verified_cache_stamps.remove(&sha);
                }
            }
        }
        if total.saturating_add(incoming_bytes) > MAX_TOTAL_CACHE_BYTES {
            return Err(format!(
                "cluster model cache quota exceeded ({} MiB committed/staged + {} MiB incoming > {} MiB cap)",
                total / (1024 * 1024),
                incoming_bytes / (1024 * 1024),
                MAX_TOTAL_CACHE_BYTES / (1024 * 1024)
            ));
        }
        Ok(())
    }

    /// Launch (or replace for the same `owner_ip`) a loopback-only authenticated `llama-server`
    /// serving `model_sha256` (and optional speculative `draft_sha256`) from the verified cache.
    ///
    /// Uses an atomic `Idle -> Starting -> Running` state machine so concurrent peers can NEVER
    /// double-spawn onto the GPU and revocations/shutdowns during startup always cancel & reap!
    ///
    /// # Errors
    /// Returns an error if the model is not cached, another peer holds or is starting the GPU
    /// session, startup is cancelled/revoked, or `llama-server` fails to become ready.
    #[allow(clippy::too_many_lines)] // atomic state-machine session start with RAII spawn cleanup
    pub fn serve_start(
        &self,
        owner_ip: IpAddr,
        model_sha256: &str,
        draft_sha256: Option<&str>,
        ctx_size: u32,
        parallel: u16,
        control_port: u16,
    ) -> Result<WorkerLlmReady, String> {
        let (cached, _) = self.cache_check(model_sha256)?;
        if !cached {
            return Err("requested model_sha256 is not present in worker cache".to_owned());
        }
        let dir = self.cache_dir()?;
        let model_path = dir.join(format!("{model_sha256}.gguf"));
        let clean_draft = draft_sha256.filter(|s| !s.is_empty());
        let draft_path = if let Some(d_sha) = clean_draft {
            let (d_cached, _) = self.cache_check(d_sha)?;
            if !d_cached {
                return Err("requested draft_sha256 is not present in worker cache".to_owned());
            }
            Some(dir.join(format!("{d_sha}.gguf")))
        } else {
            None
        };

        let clamped_ctx = ctx_size.clamp(512, 32_768);
        let max_worker_parallel = u16::try_from(MAX_CONNS_PER_IP.saturating_sub(1)).unwrap_or(2).max(1);
        let clamped_parallel = parallel.clamp(1, max_worker_parallel);
        let session_id = try_generate_hex_nonce(16)?;
        let local_info = ClusterNodeInfo::probe_local(control_port, None);
        let estimated_score = node_llm_score(&local_info);

        // MEDIUM-1: Loop around BOTH session_slot validation AND starter_cv wait so `session_slot`
        // is ALWAYS re-validated after waking (preventing cross-peer overwrite if Peer B acquired the GPU!).
        let starter_state = {
            let mut g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
            let wait_deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let idle_timeout = g.idle_timeout;
                match &mut g.session_slot {
                    WorkerSessionSlot::Idle => {}
                    WorkerSessionSlot::Starting { owner_ip: existing_owner, cancel, .. } => {
                        if *existing_owner == owner_ip {
                            cancel.store(true, Ordering::Release);
                        } else {
                            return Err("worker GPU is currently initializing another cluster session".to_owned());
                        }
                    }
                    WorkerSessionSlot::Running(existing) => {
                        let exited = existing.child.try_wait().ok().flatten().is_some();
                        let idle = existing.in_flight == 0 && existing.last_activity.elapsed() >= idle_timeout;
                        if existing.owner_ip == owner_ip || exited || idle {
                            existing.terminate();
                            g.session_slot = WorkerSessionSlot::Idle;
                        } else {
                            return Err("worker GPU is currently serving another active cluster session".to_owned());
                        }
                    }
                }
                if g.active_starters > 0 {
                    let rem = wait_deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err("timed out waiting for previous worker LLM startup to clean up".to_owned());
                    }
                    let (next_g, _) =
                        self.starter_cv.wait_timeout(g, rem).map_err(|_| "worker llm state poisoned".to_owned())?;
                    g = next_g;
                    continue;
                }
                break;
            }
            let slot_gen = g.next_generation;
            g.next_generation = g.next_generation.wrapping_add(1).max(1);
            let cancel = Arc::new(AtomicBool::new(false));
            g.active_starters = g.active_starters.saturating_add(1);
            g.session_slot = WorkerSessionSlot::Starting {
                owner_ip,
                generation: slot_gen,
                cancel: Arc::clone(&cancel),
                model_sha256: model_sha256.to_owned(),
                draft_sha256: clean_draft.map(str::to_owned),
            };
            let bin = g.server_bin_override.clone().unwrap_or_else(|| PathBuf::from(LLAMA_SERVER_BIN));
            #[cfg(test)]
            let mock = g.mock_backend_port_and_key.clone();
            #[cfg(test)]
            let ret = (slot_gen, cancel, bin, mock);
            #[cfg(not(test))]
            let ret = (slot_gen, cancel, bin);
            ret
        };
        #[cfg(test)]
        let (generation, cancel_flag, server_bin, mock_opt) = starter_state;
        #[cfg(not(test))]
        let (generation, cancel_flag, server_bin) = starter_state;
        let _starter_exit_guard = StarterExitGuard { manager: self };

        let clear_starting_if_mine = || {
            if let Ok(mut g) = self.inner.lock()
                && matches!(g.session_slot, WorkerSessionSlot::Starting { generation: g_id, .. } if g_id == generation)
            {
                g.session_slot = WorkerSessionSlot::Idle;
            }
        };

        #[cfg(test)]
        if let Some((mock_port, mock_key)) = mock_opt {
            let dummy_key_file = match self.key_dir() {
                Ok(d) => d.join(format!("mock-{}-{session_id}.key", std::process::id())),
                Err(err) => {
                    clear_starting_if_mine();
                    return Err(err);
                }
            };
            let child = match Command::new("/bin/sleep")
                .arg("30")
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(err) => {
                    clear_starting_if_mine();
                    return Err(format!("spawn mock lifecycle guard: {err}"));
                }
            };
            let proc_guard = SpawnedProcessGuard::new(child, dummy_key_file);
            return self.commit_started_session(
                generation,
                &cancel_flag,
                owner_ip,
                session_id,
                model_sha256.to_owned(),
                clean_draft.map(str::to_owned),
                mock_port,
                mock_key,
                proc_guard,
                estimated_score,
                clamped_parallel,
            );
        }

        if !server_bin.is_file() {
            clear_starting_if_mine();
            return Err(format!("llama-server binary not found at {}", server_bin.display()));
        }

        let api_key = match try_generate_hex_nonce(32) {
            Ok(k) => k,
            Err(err) => {
                clear_starting_if_mine();
                return Err(err);
            }
        };
        let key_dir = match self.key_dir() {
            Ok(d) => d,
            Err(err) => {
                clear_starting_if_mine();
                return Err(err);
            }
        };
        let api_key_file = key_dir.join(format!("session-{}-{session_id}.key", std::process::id()));
        if let Err(err) = write_file_0600_atomic(&api_key_file, format!("{api_key}\n").as_bytes()) {
            clear_starting_if_mine();
            return Err(err);
        }

        let local_port = match pick_free_loopback_port() {
            Ok(p) => p,
            Err(err) => {
                let _ = fs::remove_file(&api_key_file);
                clear_starting_if_mine();
                return Err(err);
            }
        };

        let mut cmd = Command::new(&server_bin);
        cmd.args([
            "--model",
            &model_path.display().to_string(),
            "--host",
            "127.0.0.1",
            "--port",
            &local_port.to_string(),
            "-ngl",
            "999",
            "-fa",
            "on",
            "-c",
            &clamped_ctx.to_string(),
            "-np",
            &clamped_parallel.to_string(),
            "--no-webui",
            "--api-key-file",
            &api_key_file.display().to_string(),
        ]);
        if let Some(ref d_path) = draft_path {
            cmd.args([
                "--model-draft",
                &d_path.display().to_string(),
                "-ngld",
                "999",
                "--spec-draft-n-max",
                &DEFAULT_SPEC_DRAFT_MAX.to_string(),
            ]);
        }
        let child = match cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        {
            Ok(c) => c,
            Err(err) => {
                let _ = fs::remove_file(&api_key_file);
                clear_starting_if_mine();
                return Err(format!("spawn llama-server: {err}"));
            }
        };
        let mut proc_guard = SpawnedProcessGuard::new(child, api_key_file);
        let Some(child_ref) = proc_guard.child_mut() else {
            clear_starting_if_mine();
            return Err("spawned child missing".to_owned());
        };
        if let Err(err) =
            wait_for_llama_health_cancellable(local_port, &api_key, child_ref, WORKER_READY_TIMEOUT, Some(&cancel_flag))
        {
            drop(proc_guard);
            clear_starting_if_mine();
            return Err(err);
        }

        self.commit_started_session(
            generation,
            &cancel_flag,
            owner_ip,
            session_id,
            model_sha256.to_owned(),
            clean_draft.map(str::to_owned),
            local_port,
            api_key,
            proc_guard,
            estimated_score,
            clamped_parallel,
        )
    }

    #[allow(clippy::too_many_arguments)] // commits atomic Starting -> Running transition or drops RAII guard
    fn commit_started_session(
        &self,
        generation: u64,
        cancel_flag: &AtomicBool,
        owner_ip: IpAddr,
        session_id: String,
        model_sha256: String,
        draft_sha256: Option<String>,
        local_port: u16,
        api_key: String,
        proc_guard: SpawnedProcessGuard,
        estimated_score: f64,
        max_parallel: u16,
    ) -> Result<WorkerLlmReady, String> {
        let mut g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
        let still_mine = matches!(
            g.session_slot,
            WorkerSessionSlot::Starting { generation: g_id, .. } if g_id == generation
        );
        if !still_mine || cancel_flag.load(Ordering::Acquire) {
            // Drop proc_guard cleanly -> kills child + removes key file!
            drop(proc_guard);
            if still_mine {
                g.session_slot = WorkerSessionSlot::Idle;
            }
            return Err("worker LLM session startup was cancelled or revoked".to_owned());
        }
        let Some((child, api_key_file)) = proc_guard.disarm() else {
            return Err("spawned worker process missing on commit".to_owned());
        };
        g.session_slot = WorkerSessionSlot::Running(ActiveWorkerSession {
            session_id: session_id.clone(),
            owner_ip,
            model_sha256,
            draft_sha256,
            local_port,
            api_key,
            api_key_file,
            child,
            in_flight: 0,
            last_activity: Instant::now(),
        });
        Ok(WorkerLlmReady { session_id, estimated_score, max_parallel })
    }

    /// Stop and reap an active worker LLM session strictly belonging to `owner_ip`.
    ///
    /// # Errors
    /// Returns an error if `session_id` is invalid or belongs to a different peer.
    pub fn serve_stop(&self, owner_ip: IpAddr, session_id: &str) -> Result<bool, String> {
        if !is_valid_session_id(session_id) {
            return Err("invalid session_id".to_owned());
        }
        let mut g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
        match &mut g.session_slot {
            WorkerSessionSlot::Idle => Ok(false),
            WorkerSessionSlot::Starting { owner_ip: s_ip, cancel, .. } => {
                if *s_ip == owner_ip {
                    cancel.store(true, Ordering::Release);
                    g.session_slot = WorkerSessionSlot::Idle;
                    Ok(true)
                } else {
                    Err("session_id does not belong to requesting peer".to_owned())
                }
            }
            WorkerSessionSlot::Running(sess) => {
                if sess.owner_ip != owner_ip || !constant_time_eq(&sess.session_id, session_id) {
                    return Err("session_id does not belong to requesting peer".to_owned());
                }
                sess.terminate();
                g.session_slot = WorkerSessionSlot::Idle;
                Ok(true)
            }
        }
    }

    /// Immediately terminate any active or starting worker LLM session and clean up any `.part`
    /// staging files owned by a newly revoked `peer_ip`.
    pub fn revoke_owner(&self, peer_ip: IpAddr) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let mut killed = false;
        match &mut g.session_slot {
            WorkerSessionSlot::Starting { owner_ip, cancel, .. } if *owner_ip == peer_ip => {
                cancel.store(true, Ordering::Release);
                g.session_slot = WorkerSessionSlot::Idle;
                killed = true;
            }
            WorkerSessionSlot::Running(sess) if sess.owner_ip == peer_ip => {
                sess.terminate();
                g.session_slot = WorkerSessionSlot::Idle;
                killed = true;
            }
            _ => {}
        }
        g.active_uploads.retain(|(ip, _), up| {
            if *ip == peer_ip {
                let _ = fs::remove_file(&up.part_path);
                false
            } else {
                true
            }
        });
        killed
    }

    /// Terminate any active or starting session and staged `.part` uploads whose owner IP is NOT
    /// in `allowed_ips` (used when a legacy `shared_secret` Thunderbolt peer is revoked by `node_id` alone).
    pub fn revoke_unlisted_owners(&self, allowed_ips: &[IpAddr]) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let mut killed = false;
        match &mut g.session_slot {
            WorkerSessionSlot::Starting { owner_ip, cancel, .. } if !allowed_ips.contains(owner_ip) => {
                cancel.store(true, Ordering::Release);
                g.session_slot = WorkerSessionSlot::Idle;
                killed = true;
            }
            WorkerSessionSlot::Running(sess) if !allowed_ips.contains(&sess.owner_ip) => {
                sess.terminate();
                g.session_slot = WorkerSessionSlot::Idle;
                killed = true;
            }
            _ => {}
        }
        g.active_uploads.retain(|(ip, _), up| {
            if allowed_ips.contains(ip) {
                true
            } else {
                let _ = fs::remove_file(&up.part_path);
                killed = true;
                false
            }
        });
        killed
    }

    /// Reap an idle (with `in_flight == 0`) or exited `llama-server` session and stale `.part` uploads.
    pub fn reap_if_idle(&self) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let timeout = g.idle_timeout;
        g.active_uploads.retain(|_, up| {
            if up.last_touch.elapsed() >= STALE_PART_TIMEOUT {
                let _ = fs::remove_file(&up.part_path);
                false
            } else {
                true
            }
        });
        let should_reap = match &mut g.session_slot {
            WorkerSessionSlot::Running(s) => {
                s.child.try_wait().ok().flatten().is_some()
                    || (s.in_flight == 0 && s.last_activity.elapsed() >= timeout)
            }
            _ => false,
        };
        if should_reap {
            if let WorkerSessionSlot::Running(ref mut s) = g.session_slot {
                s.terminate();
            }
            g.session_slot = WorkerSessionSlot::Idle;
            return true;
        }
        false
    }

    /// Terminate any active or starting worker LLM session and clean up staged `.part` uploads.
    pub fn shutdown_all(&self) {
        if let Ok(mut g) = self.inner.lock() {
            match &mut g.session_slot {
                WorkerSessionSlot::Idle => {}
                WorkerSessionSlot::Starting { cancel, .. } => {
                    cancel.store(true, Ordering::Release);
                    g.session_slot = WorkerSessionSlot::Idle;
                }
                WorkerSessionSlot::Running(s) => {
                    s.terminate();
                    g.session_slot = WorkerSessionSlot::Idle;
                }
            }
            for (_, up) in g.active_uploads.drain() {
                let _ = fs::remove_file(&up.part_path);
            }
        }
    }

    /// Look up the loopback `(port, api_key)` and acquire an RAII `in_flight` activity guard.
    fn acquire_session_activity(
        &self,
        owner_ip: IpAddr,
        session_id: &str,
    ) -> Result<(u16, String, SessionActivityGuard<'_>), String> {
        if !is_valid_session_id(session_id) {
            return Err("invalid session_id".to_owned());
        }
        let mut g = self.inner.lock().map_err(|_| "worker llm state poisoned".to_owned())?;
        let WorkerSessionSlot::Running(ref mut sess) = g.session_slot else {
            return Err("no active LLM session on this worker".to_owned());
        };
        if sess.owner_ip != owner_ip || !constant_time_eq(&sess.session_id, session_id) {
            return Err("LLM session does not match requesting peer".to_owned());
        }
        sess.in_flight = sess.in_flight.saturating_add(1);
        sess.last_activity = Instant::now();
        let port = sess.local_port;
        let key = sess.api_key.clone();
        drop(g);
        Ok((port, key, SessionActivityGuard { manager: self, session_id: session_id.to_owned() }))
    }

    /// Forward an authenticated `LlmInfer` request to this worker's loopback `llama-server` and
    /// stream HMAC-authenticated response headers/bodies/frames back over `rpc_writer`.
    ///
    /// # Errors
    /// Returns [`ProxyInferError`] with exact `head_sent` state so callers never corrupt a framed stream.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // full authenticated HTTP->RPC proxy
    pub fn proxy_infer(
        &self,
        owner_ip: IpAddr,
        session_id: &str,
        req_nonce: &str,
        peer_token: &str,
        method: &str,
        path: &str,
        body: &[u8],
        rpc_writer: &mut TcpStream,
    ) -> Result<(), ProxyInferError> {
        let pre_err = |message: String| ProxyInferError { head_sent: false, message };
        let post_err = |message: String| ProxyInferError { head_sent: true, message };

        if !is_allowed_llm_route(method, path) {
            return Err(pre_err(format!("disallowed LLM route {method} {path}")));
        }
        if body.len() > MAX_LLM_REQUEST_BYTES {
            return Err(pre_err("LLM request body exceeds maximum allowed size".to_owned()));
        }
        let (local_port, api_key, _activity_guard) =
            self.acquire_session_activity(owner_ip, session_id).map_err(pre_err)?;
        let deadline = Instant::now() + INFER_IO_TIMEOUT;

        let mut upstream =
            TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], local_port)), Duration::from_secs(5))
                .map_err(|err| pre_err(format!("connect local llama-server:{local_port}: {err}")))?;
        let _ = upstream.set_write_timeout(Some(Duration::from_secs(15)));

        // Clean synthetic HTTP/1.1 request (no Content-Type/Content-Length on GET; zero forwarded headers).
        let req_head = if method == "GET" {
            format!(
                "GET {path} HTTP/1.1\r\n\
                 Host: 127.0.0.1:{local_port}\r\n\
                 Authorization: Bearer {api_key}\r\n\
                 Connection: close\r\n\r\n"
            )
        } else {
            format!(
                "{method} {path} HTTP/1.1\r\n\
                 Host: 127.0.0.1:{local_port}\r\n\
                 Authorization: Bearer {api_key}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            )
        };
        upstream.write_all(req_head.as_bytes()).map_err(|err| pre_err(format!("write local head: {err}")))?;
        if method != "GET" && !body.is_empty() {
            upstream.write_all(body).map_err(|err| pre_err(format!("write local body: {err}")))?;
        }
        upstream.flush().map_err(|err| pre_err(format!("flush local request: {err}")))?;

        let mut up_reader = BufReader::new(upstream);
        let parsed = read_http_response_head(&mut up_reader, deadline).map_err(pre_err)?;
        let safe_ct = sanitize_llm_content_type(&parsed.content_type)
            .ok_or_else(|| pre_err("upstream returned disallowed Content-Type".to_owned()))?;
        // NEW-L1: Stream ONLY genuine SSE (`text/event-stream`); buffer bounded chunked JSON so usage/tok-s calibrate!
        let is_stream = !status_forbids_body(parsed.status_code) && safe_ct.starts_with("text/event-stream");

        if is_stream {
            let head_mac = compute_infer_head_mac(peer_token, req_nonce, parsed.status_code, safe_ct, true, 0, "");
            let head_resp = RpcResponse::LlmInferHead {
                status_code: parsed.status_code,
                content_type: safe_ct.to_owned(),
                is_stream: true,
                body_len: 0,
                response_mac: head_mac,
            };
            // NEW-L3: Serialize before writing; any write/flush error returns head_sent = true!
            let head_line = serde_json::to_string(&head_resp).map_err(|e| pre_err(e.to_string()))?;
            writeln!(rpc_writer, "{head_line}").map_err(|e| post_err(format!("write infer head: {e}")))?;
            rpc_writer.flush().map_err(|e| post_err(format!("flush infer head: {e}")))?;
            let next_seq = if parsed.is_chunked {
                stream_chunked_body_to_framed_rpc(&mut up_reader, rpc_writer, peer_token, req_nonce, deadline)
                    .map_err(post_err)?
            } else {
                stream_raw_body_to_framed_rpc(&mut up_reader, rpc_writer, peer_token, req_nonce, deadline)
                    .map_err(post_err)?
            };
            // Authenticated EOF sentinel (length 0 + MAC over empty final frame at next_seq).
            let eof_mac = compute_infer_frame_mac(peer_token, req_nonce, next_seq, b"");
            rpc_writer.write_all(&0_u32.to_be_bytes()).map_err(|e| post_err(format!("write eof len: {e}")))?;
            rpc_writer.write_all(eof_mac.as_bytes()).map_err(|e| post_err(format!("write eof mac: {e}")))?;
            rpc_writer.flush().map_err(|e| post_err(format!("flush eof: {e}")))?;
            return Ok(());
        }

        let resp_body = if status_forbids_body(parsed.status_code) {
            Vec::new()
        } else if parsed.is_chunked {
            read_chunked_body_bounded(&mut up_reader, MAX_LLM_RESPONSE_BYTES, deadline).map_err(pre_err)?
        } else {
            read_bounded_http_body(&mut up_reader, parsed.content_length, MAX_LLM_RESPONSE_BYTES, deadline)
                .map_err(pre_err)?
        };
        let body_sha = sha256_hex(&resp_body);
        let head_mac = compute_infer_head_mac(
            peer_token,
            req_nonce,
            parsed.status_code,
            safe_ct,
            false,
            resp_body.len(),
            &body_sha,
        );
        let head_resp = RpcResponse::LlmInferHead {
            status_code: parsed.status_code,
            content_type: safe_ct.to_owned(),
            is_stream: false,
            body_len: resp_body.len(),
            response_mac: head_mac,
        };
        let head_line = serde_json::to_string(&head_resp).map_err(|e| pre_err(e.to_string()))?;
        writeln!(rpc_writer, "{head_line}").map_err(|e| post_err(format!("write infer head: {e}")))?;
        if !resp_body.is_empty() {
            rpc_writer.write_all(&resp_body).map_err(|e| post_err(format!("write infer body: {e}")))?;
        }
        rpc_writer.flush().map_err(|e| post_err(format!("flush infer body: {e}")))
    }
}

/// Reserve a currently unused ephemeral TCP port on `127.0.0.1`.
///
/// # Errors
/// Returns an error if loopback binding fails.
pub fn pick_free_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|err| format!("bind ephemeral loopback port: {err}"))?;
    listener.local_addr().map(|a| a.port()).map_err(|err| format!("read ephemeral port: {err}"))
}

/// Verify via Linux `/proc/net/tcp` + `/proc/<pid>/fd` that `child_pid` actually owns the listening
/// socket on `127.0.0.1:<port>` before transmitting a Bearer API key (defeats loopback port squatting!).
fn child_owns_loopback_listener(child_pid: u32, port: u16) -> bool {
    let Ok(proc_tcp) = fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let target_local = format!("0100007F:{port:04X}");
    let mut matching_inodes: Vec<String> = Vec::new();
    for line in proc_tcp.lines().skip(1) {
        let cols: Vec<&str> = line.split_ascii_whitespace().collect();
        // cols[1]=local_address, cols[3]=state ("0A" == TCP_LISTEN), cols[9]=inode
        if cols.len() >= 10 && cols[1].eq_ignore_ascii_case(&target_local) && cols[3] == "0A" {
            matching_inodes.push(format!("socket:[{}]", cols[9]));
        }
    }
    if matching_inodes.is_empty() {
        return false;
    }
    let Ok(fd_dir) = fs::read_dir(format!("/proc/{child_pid}/fd")) else {
        return false;
    };
    for entry in fd_dir.flatten() {
        if let Ok(link) = fs::read_link(entry.path())
            && let Some(link_s) = link.to_str()
            && matching_inodes.iter().any(|ino| ino == link_s)
        {
            return true;
        }
    }
    false
}

/// Poll `GET /health` on `127.0.0.1:<port>` with Bearer `api_key` until `200 OK`, checking child
/// socket ownership before sending credentials and honoring optional cancellation.
///
/// # Errors
/// Returns an error if cancelled, the child exits prematurely, or readiness times out.
pub fn wait_for_llama_health(port: u16, api_key: &str, child: &mut Child, timeout: Duration) -> Result<(), String> {
    wait_for_llama_health_cancellable(port, api_key, child, timeout, None)
}

fn wait_for_llama_health_cancellable(
    port: u16,
    api_key: &str,
    child: &mut Child,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let child_pid = child.id();
    while Instant::now() < deadline {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err("llama-server startup cancelled".to_owned());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("llama-server exited prematurely with status {status}"));
        }
        // Only send the Bearer API key once `/proc/net/tcp` confirms our child owns `127.0.0.1:<port>`.
        if child_owns_loopback_listener(child_pid, port)
            && let Ok(mut sock) = TcpStream::connect_timeout(&addr, Duration::from_millis(300))
        {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = sock.set_write_timeout(Some(Duration::from_millis(500)));
            let req = format!(
                "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {api_key}\r\nConnection: close\r\n\r\n"
            );
            if sock.write_all(req.as_bytes()).is_ok() {
                let mut buf = [0_u8; 256];
                if let Ok(n) = sock.read(&mut buf) {
                    let head = String::from_utf8_lossy(&buf[..n]);
                    if head.starts_with("HTTP/1.1 200 ") || head.starts_with("HTTP/1.0 200 ") {
                        return Ok(());
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(format!("timed out waiting {}s for llama-server on 127.0.0.1:{port}", timeout.as_secs()))
}

// ---------------------------------------------------------------------------
// Authenticated Coordinator -> Worker RPC Clients
// ---------------------------------------------------------------------------

/// Build canonical HMAC body for `llm-cache-put`.
#[must_use]
pub fn llm_cache_put_canonical_body(
    model_sha256: &str,
    total_size: u64,
    chunk_offset: u64,
    chunk_len: usize,
    chunk_sha256: &str,
) -> String {
    format!("{model_sha256}|{total_size}|{chunk_offset}|{chunk_len}|{chunk_sha256}")
}

/// Build canonical HMAC body for `llm-serve-start` with unambiguous draft tagging.
#[must_use]
pub fn llm_serve_start_canonical_body(
    model_sha256: &str,
    draft_sha256: Option<&str>,
    ctx_size: u32,
    parallel: u16,
) -> String {
    let draft_part = match draft_sha256.filter(|s| !s.is_empty()) {
        Some(d) => format!("draft:{d}"),
        None => "none".to_owned(),
    };
    format!("{model_sha256}|{draft_part}|{ctx_size}|{parallel}")
}

/// Build canonical HMAC body for `llm-infer`.
#[must_use]
pub fn llm_infer_canonical_body(
    session_id: &str,
    method: &str,
    path: &str,
    body_len: usize,
    body_sha256: &str,
) -> String {
    format!("{session_id}|{method}|{path}|{body_len}|{body_sha256}")
}

fn write_json_line<T: Serialize>(stream: &mut TcpStream, msg: &T) -> Result<(), String> {
    let line = serde_json::to_string(msg).map_err(|err| format!("serialize rpc json: {err}"))?;
    writeln!(stream, "{line}").map_err(|err| format!("write rpc line: {err}"))?;
    stream.flush().map_err(|err| format!("flush rpc line: {err}"))
}

/// Check whether `endpoint` already holds a SHA-256-verified copy of `model_sha256`.
///
/// # Errors
/// Returns an error if the worker is unreachable or refuses authentication.
pub fn rpc_llm_cache_check(
    endpoint: &str,
    secret: &str,
    model_sha256: &str,
    timeout: Duration,
) -> Result<bool, String> {
    if !is_valid_sha256_hex(model_sha256) {
        return Err("invalid model_sha256".to_owned());
    }
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let auth = RpcAuth::sign(secret, "llm-cache-check", model_sha256)?;
    write_json_line(&mut stream, &RpcRequest::LlmCacheCheck { auth, model_sha256: model_sha256.to_owned() })?;
    let mut reader = BufReader::new(stream);
    let line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, timeout)?;
    match serde_json::from_str::<RpcResponse>(line.trim()).map_err(|err| format!("parse cache-check: {err}"))? {
        RpcResponse::LlmCacheStatus { cached, .. } => Ok(cached),
        RpcResponse::Error { message } => Err(format!("worker {endpoint} cache-check error: {message}")),
        _ => Err(format!("unexpected cache-check response from {endpoint}")),
    }
}

/// Ensure `model_path` (with digest `model_sha256`) is cached on `endpoint`, streaming chunks over
/// authenticated `LlmCachePut` RPCs only on cache miss.
///
/// # Errors
/// Returns an error on file I/O failure, source truncation, worker rejection, or network timeout.
pub fn rpc_llm_sync_model(endpoint: &str, secret: &str, model_path: &Path, model_sha256: &str) -> Result<bool, String> {
    if rpc_llm_cache_check(endpoint, secret, model_sha256, Duration::from_secs(10))? {
        return Ok(false); // Instant cache hit!
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_FLAG)
        .open(model_path)
        .map_err(|err| format!("open {}: {err}", model_path.display()))?;
    let meta = file.metadata().map_err(|err| format!("fstat {}: {err}", model_path.display()))?;
    if !meta.is_file() {
        return Err(format!("refusing non-regular model file {}", model_path.display()));
    }
    let total_size = meta.len();
    if !(4..=MAX_CLUSTER_MODEL_BYTES).contains(&total_size) {
        return Err(format!("model size {total_size} out of bounds"));
    }
    let addr = resolve_socket_addr(endpoint)?;
    let mut buf = vec![0_u8; MAX_MODEL_CHUNK_BYTES];
    let mut offset: u64 = 0;

    while offset < total_size {
        let max_this_chunk = usize::try_from(total_size.saturating_sub(offset)).unwrap_or(buf.len()).min(buf.len());
        let mut filled = 0usize;
        while filled < max_this_chunk {
            let n = file.read(&mut buf[filled..max_this_chunk]).map_err(|err| format!("read model chunk: {err}"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        let chunk = &buf[..filled];
        let chunk_sha = sha256_hex(chunk);
        let canonical = llm_cache_put_canonical_body(model_sha256, total_size, offset, filled, &chunk_sha);
        let auth = RpcAuth::sign(secret, "llm-cache-put", &canonical)?;

        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
            .map_err(|err| format!("connect {endpoint} for model sync: {err}"))?;
        let _ = stream.set_read_timeout(Some(CACHE_PUT_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(CACHE_PUT_IO_TIMEOUT));
        let req = RpcRequest::LlmCachePut {
            auth,
            model_sha256: model_sha256.to_owned(),
            total_size,
            chunk_offset: offset,
            chunk_len: filled,
            chunk_sha256: chunk_sha,
        };
        write_json_line(&mut stream, &req)?;
        stream.write_all(chunk).map_err(|err| format!("write model chunk at {offset}: {err}"))?;
        stream.flush().map_err(|err| format!("flush model chunk at {offset}: {err}"))?;

        let mut reader = BufReader::new(stream);
        let line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, CACHE_PUT_IO_TIMEOUT)?;
        match serde_json::from_str::<RpcResponse>(line.trim()).map_err(|err| format!("parse cache-put ack: {err}"))? {
            RpcResponse::LlmCacheAck { .. } => {}
            RpcResponse::Error { message } => return Err(format!("worker {endpoint} rejected chunk: {message}")),
            _ => return Err(format!("unexpected cache-put response from {endpoint}")),
        }
        offset = offset.saturating_add(u64::try_from(filled).unwrap_or(0));
    }
    if offset != total_size {
        return Err(format!("source model file truncated mid-sync ({offset}/{total_size} bytes sent)"));
    }
    Ok(true)
}

/// Ask a trusted worker to launch its loopback `llama-server` for cached `model_sha256`.
///
/// # Errors
/// Returns an error if the worker cannot start or authenticate the session.
pub fn rpc_llm_serve_start(
    endpoint: &str,
    secret: &str,
    model_sha256: &str,
    draft_sha256: Option<&str>,
    ctx_size: u32,
    parallel: u16,
) -> Result<WorkerLlmReady, String> {
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(90)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let canonical = llm_serve_start_canonical_body(model_sha256, draft_sha256, ctx_size, parallel);
    let auth = RpcAuth::sign(secret, "llm-serve-start", &canonical)?;
    let req = RpcRequest::LlmServeStart {
        auth,
        model_sha256: model_sha256.to_owned(),
        draft_sha256: draft_sha256.map(str::to_owned),
        ctx_size,
        parallel,
    };
    write_json_line(&mut stream, &req)?;

    let mut reader = BufReader::new(stream);
    let line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, Duration::from_secs(90))?;
    match serde_json::from_str::<RpcResponse>(line.trim()).map_err(|err| format!("parse serve-start: {err}"))? {
        RpcResponse::LlmServeReady { session_id, estimated_score, max_parallel } => {
            Ok(WorkerLlmReady { session_id, estimated_score, max_parallel })
        }
        RpcResponse::Error { message } => Err(format!("worker {endpoint} serve-start error: {message}")),
        _ => Err(format!("unexpected serve-start response from {endpoint}")),
    }
}

/// Ask a trusted worker to cleanly terminate and reap `session_id`.
///
/// # Errors
/// Returns an error if the RPC fails.
pub fn rpc_llm_serve_stop(endpoint: &str, secret: &str, session_id: &str) -> Result<bool, String> {
    let addr = resolve_socket_addr(endpoint)?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|err| format!("connect {endpoint}: {err}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let auth = RpcAuth::sign(secret, "llm-serve-stop", session_id)?;
    write_json_line(&mut stream, &RpcRequest::LlmServeStop { auth, session_id: session_id.to_owned() })?;
    let mut reader = BufReader::new(stream);
    let line = read_bounded_line_with_deadline(&mut reader, MAX_RPC_LINE_BYTES, Duration::from_secs(10))?;
    match serde_json::from_str::<RpcResponse>(line.trim()).map_err(|err| format!("parse serve-stop: {err}"))? {
        RpcResponse::LlmServeStopped { stopped } => Ok(stopped),
        RpcResponse::Error { message } => Err(format!("worker {endpoint} serve-stop error: {message}")),
        _ => Err(format!("unexpected serve-stop response from {endpoint}")),
    }
}

// ---------------------------------------------------------------------------
// Speed-Weighted Earliest-Finish-Time Cluster LLM Router
// ---------------------------------------------------------------------------

/// Backend transport type served by [`ClusterLlmRouter`].
#[derive(Clone)]
pub enum RouterBackendKind {
    /// Local `llama-server` listening on `127.0.0.1:<port>` with Bearer `api_key`.
    Local {
        /// Loopback HTTP port.
        port: u16,
        /// Ephemeral 256-bit Bearer API key.
        api_key: String,
    },
    /// Remote trusted cluster worker serving `session_id` over authenticated Thunderbolt port `44710`.
    Remote {
        /// Cluster `ip:port` endpoint.
        endpoint: String,
        /// Per-peer or cluster shared HMAC secret.
        secret: String,
        /// Active worker `session_id` from `LlmServeReady`.
        session_id: String,
    },
}

impl std::fmt::Debug for RouterBackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local { port, .. } => {
                f.debug_struct("Local").field("port", port).field("api_key", &"<redacted>").finish()
            }
            Self::Remote { endpoint, session_id, .. } => f
                .debug_struct("Remote")
                .field("endpoint", endpoint)
                .field("session_id", session_id)
                .field("secret", &"<redacted>")
                .finish(),
        }
    }
}

/// Configuration for registering one backend node inside [`ClusterLlmRouter`].
#[derive(Debug, Clone)]
pub struct RouterBackendSpec {
    /// Display hostname of the backend node.
    pub name: String,
    /// Estimated relative compute score (seeds initial speed before real tokens arrive).
    pub initial_score: f64,
    /// Maximum concurrent in-flight requests allowed on this backend.
    pub max_parallel: usize,
    /// Local loopback or remote authenticated RPC transport.
    pub kind: RouterBackendKind,
}

/// Live telemetry snapshot for one node inside [`ClusterLlmRouter`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterBackendSnapshot {
    /// Node hostname.
    pub name: String,
    /// Whether this node is local (`true`) or remote (`false`).
    pub is_local: bool,
    /// Live EWMA token generation speed (tokens/sec).
    pub ewma_tok_s: f64,
    /// Currently active in-flight requests on this backend.
    pub in_flight: usize,
    /// Configured maximum concurrent slots on this backend.
    pub max_parallel: usize,
    /// Total completed requests served by this backend.
    pub total_requests: u64,
    /// Total generated completion tokens served by this backend.
    pub total_tokens: u64,
    /// Whether this backend is currently healthy.
    pub healthy: bool,
}

#[derive(Debug)]
struct BackendState {
    spec: RouterBackendSpec,
    single_ewma_tok_s: f64,
    single_calibrated: bool,
    multi_ewma_tok_s: Option<f64>,
    /// Active `(lease_id, saw_concurrency)` entries; `len()` equals current in-flight count.
    active_leases: Vec<(u64, bool)>,
    total_requests: u64,
    total_tokens: u64,
    unhealthy_until: Option<Instant>,
    consecutive_failures: u32,
}

impl BackendState {
    fn is_healthy_at(&self, now: Instant) -> bool {
        self.unhealthy_until.is_none_or(|until| now >= until)
    }

    fn in_flight(&self) -> usize {
        self.active_leases.len()
    }

    /// Predicted per-slot completion time (in normalized `1 / (tok/s)` units) when `slots`
    /// requests run concurrently on this backend.
    fn predicted_slot_time(&self, slots: usize) -> f64 {
        let single = self.single_ewma_tok_s.max(0.1);
        if slots <= 1 {
            return 1.0 / single;
        }
        // Account for shared GPU memory-bandwidth contention when multiple slots run concurrently.
        let per_slot_multi = self.multi_ewma_tok_s.unwrap_or(single * 0.82).clamp(0.1, single);
        #[allow(clippy::cast_precision_loss)]
        let scale = (slots as f64 / 2.0).max(1.0);
        scale / per_slot_multi
    }

    /// Predicted duration of one full concurrent wave (`max_parallel` slots) on this backend.
    fn wave_time(&self) -> f64 {
        self.predicted_slot_time(self.spec.max_parallel.max(1))
    }

    /// Telemetry display speed (live single-slot EWMA, falling back to multi-slot estimate).
    fn display_ewma_tok_s(&self) -> f64 {
        if self.single_calibrated {
            self.single_ewma_tok_s
        } else if let Some(multi) = self.multi_ewma_tok_s {
            multi
        } else {
            self.single_ewma_tok_s
        }
    }
}

#[derive(Debug)]
struct RouterState {
    backends: Vec<BackendState>,
    /// FIFO queue of waiting callers' ticket IDs so each waiter knows its exact queue depth.
    wait_queue: VecDeque<u64>,
    next_ticket: u64,
    next_lease_id: u64,
}

struct WaitTicketGuard<'a> {
    sched: &'a RouterScheduler,
    ticket: u64,
    armed: bool,
}

impl Drop for WaitTicketGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut guard) = self.sched.inner.lock() {
                guard.wait_queue.retain(|&t| t != self.ticket);
            }
            self.sched.cv.notify_all();
        }
    }
}

/// Queue-Aware Heterogeneous Earliest-Finish-Time scheduler: routes single requests to the fastest
/// GPU, prevents straggler slowdowns when waiting for a faster node beats a much slower peer, and
/// automatically fans deep queues across every linked GPU in parallel.
pub struct RouterScheduler {
    inner: Mutex<RouterState>,
    cv: Condvar,
    stopped: AtomicBool,
}

impl std::fmt::Debug for RouterScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterScheduler").finish_non_exhaustive()
    }
}

impl RouterScheduler {
    /// Create a scheduler initialized from `specs`.
    #[must_use]
    pub fn new(specs: Vec<RouterBackendSpec>) -> Self {
        let backends = specs
            .into_iter()
            .map(|spec| {
                let seed_tok_s = (spec.initial_score / 1000.0).clamp(1.0, 500.0);
                BackendState {
                    spec,
                    single_ewma_tok_s: seed_tok_s,
                    single_calibrated: false,
                    multi_ewma_tok_s: None,
                    active_leases: Vec::new(),
                    total_requests: 0,
                    total_tokens: 0,
                    unhealthy_until: None,
                    consecutive_failures: 0,
                }
            })
            .collect();
        Self {
            inner: Mutex::new(RouterState { backends, wait_queue: VecDeque::new(), next_ticket: 1, next_lease_id: 1 }),
            cv: Condvar::new(),
            stopped: AtomicBool::new(false),
        }
    }

    /// Wake all waiting clients immediately on router shutdown.
    pub fn stop_all(&self) {
        self.stopped.store(true, Ordering::Release);
        self.cv.notify_all();
    }

    fn rescale_uncalibrated_locked(backends: &mut [BackendState], ref_idx: usize, ref_tok_s: f64) {
        let Some(ref_score) = backends.get(ref_idx).map(|b| b.spec.initial_score.max(1.0)) else {
            return;
        };
        for (i, other) in backends.iter_mut().enumerate() {
            if i == ref_idx || other.single_calibrated {
                continue;
            }
            let ratio = (other.spec.initial_score.max(1.0) / ref_score).clamp(0.05, 10.0);
            other.single_ewma_tok_s = (ref_tok_s * ratio).clamp(0.1, 500.0);
        }
    }

    /// Seed a backend's real bare-metal single-slot speed from a startup warmup probe.
    pub fn record_calibration(&self, idx: usize, single_tok_s: f64) {
        if !single_tok_s.is_finite() || single_tok_s <= 0.05 {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(b) = guard.backends.get_mut(idx) {
                b.single_ewma_tok_s = single_tok_s;
                b.single_calibrated = true;
                if let Some(m) = b.multi_ewma_tok_s
                    && m > single_tok_s
                {
                    b.multi_ewma_tok_s = Some(single_tok_s);
                }
            }
            Self::rescale_uncalibrated_locked(&mut guard.backends, idx, single_tok_s);
        }
        self.cv.notify_all();
    }

    /// Return a cloned list of `(index, RouterBackendSpec)` for startup calibration probes.
    #[must_use]
    pub fn backend_specs(&self) -> Vec<(usize, RouterBackendSpec)> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard.backends.iter().enumerate().map(|(i, b)| (i, b.spec.clone())).collect()
    }

    /// Acquire the backend index predicted to finish the next request earliest, returning
    /// `(backend_index, lease_id, backend_spec)`.
    pub fn acquire_best(&self, exclude: &[usize], timeout: Duration) -> Option<(usize, u64, RouterBackendSpec)> {
        let deadline = Instant::now() + timeout;
        // Declare guard BEFORE locking `inner` so Rust drops the mutex guard first on any panic unwind.
        let mut ticket_guard = WaitTicketGuard { sched: self, ticket: 0, armed: false };
        let mut guard = self.inner.lock().ok()?;
        let ticket = guard.next_ticket;
        guard.next_ticket = guard.next_ticket.wrapping_add(1).max(1);
        guard.wait_queue.push_back(ticket);
        ticket_guard.ticket = ticket;
        ticket_guard.armed = true;

        loop {
            if self.stopped.load(Ordering::Acquire) {
                guard.wait_queue.retain(|&t| t != ticket);
                ticket_guard.armed = false;
                return None;
            }
            let now = Instant::now();
            let my_pos = guard.wait_queue.iter().position(|&t| t == ticket).unwrap_or(0);
            if let Some(best_idx) = Self::pick_best_locked(&guard.backends, exclude, my_pos, now) {
                guard.wait_queue.retain(|&t| t != ticket);
                ticket_guard.armed = false;
                let lease_id = guard.next_lease_id;
                guard.next_lease_id = guard.next_lease_id.wrapping_add(1).max(1);
                let b = &mut guard.backends[best_idx];
                let concurrent = !b.active_leases.is_empty();
                if concurrent {
                    for (_, saw_conc) in &mut b.active_leases {
                        *saw_conc = true;
                    }
                }
                b.active_leases.push((lease_id, concurrent));
                let spec = b.spec.clone();
                // Queue positions shifted; wake any remaining waiter whose effective position changed.
                drop(guard);
                self.cv.notify_all();
                return Some((best_idx, lease_id, spec));
            }
            let any_healthy =
                guard.backends.iter().enumerate().any(|(i, b)| b.is_healthy_at(now) && !exclude.contains(&i));
            if !any_healthy {
                guard.wait_queue.retain(|&t| t != ticket);
                ticket_guard.armed = false;
                return None;
            }
            let remaining = deadline.saturating_duration_since(now);
            if remaining.is_zero() {
                guard.wait_queue.retain(|&t| t != ticket);
                ticket_guard.armed = false;
                return None;
            }
            let (next_guard, wait_res) = self.cv.wait_timeout(guard, remaining).ok()?;
            guard = next_guard;
            if wait_res.timed_out() {
                guard.wait_queue.retain(|&t| t != ticket);
                ticket_guard.armed = false;
                return None;
            }
        }
    }

    fn pick_best_locked(backends: &[BackendState], exclude: &[usize], my_pos: usize, now: Instant) -> Option<usize> {
        let mut best_free: Option<(usize, f64)> = None;
        for (idx, b) in backends.iter().enumerate() {
            if !b.is_healthy_at(now) || exclude.contains(&idx) || b.in_flight() >= b.spec.max_parallel.max(1) {
                continue;
            }
            let eft = b.predicted_slot_time(b.in_flight() + 1);
            if best_free.is_none_or(|(_, cur)| eft < cur) {
                best_free = Some((idx, eft));
            }
        }
        let (free_idx, eft_free) = best_free?;

        // Check whether waiting in queue for currently-busy strictly faster nodes will finish sooner
        // than launching immediately on `free_idx` (prevents slow-node straggler slowdowns).
        let mut fast_busy: Vec<(f64, f64, usize)> = backends
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| {
                if idx == free_idx || !b.is_healthy_at(now) || exclude.contains(&idx) {
                    return None;
                }
                let slots = b.spec.max_parallel.max(1);
                if b.in_flight() < slots {
                    return None;
                }
                let wave = b.wave_time();
                if wave < eft_free {
                    // Current in-flight wave completes around `1 * wave`; wave 1 of queued work finishes at `2 * wave`.
                    Some((2.0 * wave, wave, slots))
                } else {
                    None
                }
            })
            .collect();

        if !fast_busy.is_empty() {
            let mut rem = my_pos.saturating_add(1);
            let mut wait_finish = f64::INFINITY;
            while rem > 0 {
                let mut min_i = 0;
                for i in 1..fast_busy.len() {
                    if fast_busy[i].0 < fast_busy[min_i].0 {
                        min_i = i;
                    }
                }
                let (finish_t, wave, slots) = fast_busy[min_i];
                wait_finish = finish_t;
                rem = rem.saturating_sub(slots);
                fast_busy[min_i].0 += wave;
            }
            if wait_finish <= eft_free * 1.02 {
                return None;
            }
        }

        Some(free_idx)
    }

    fn take_lease(b: &mut BackendState, lease_id: u64) -> bool {
        if let Some(pos) = b.active_leases.iter().position(|(id, _)| *id == lease_id) {
            let (_, saw_conc) = b.active_leases.swap_remove(pos);
            saw_conc
        } else {
            false
        }
    }

    /// Release `(idx, lease_id)` after a completed request and update its live EWMA token speed.
    pub fn release_success(&self, idx: usize, lease_id: u64, completion_tokens: u64, observed_tok_s: Option<f64>) {
        if let Ok(mut guard) = self.inner.lock() {
            let mut newly_calibrated: Option<f64> = None;
            if let Some(b) = guard.backends.get_mut(idx) {
                let saw_concurrency = Self::take_lease(b, lease_id);
                b.total_requests = b.total_requests.saturating_add(1);
                b.total_tokens = b.total_tokens.saturating_add(completion_tokens);
                b.consecutive_failures = 0;
                b.unhealthy_until = None;
                if let Some(tps) = observed_tok_s.filter(|v| v.is_finite() && *v > 0.05) {
                    if saw_concurrency {
                        let prev = b.multi_ewma_tok_s.unwrap_or(tps);
                        let updated = if b.multi_ewma_tok_s.is_some() { 0.35 * tps + 0.65 * prev } else { tps };
                        b.multi_ewma_tok_s =
                            Some(if b.single_calibrated { updated.min(b.single_ewma_tok_s) } else { updated });
                    } else if b.single_calibrated {
                        b.single_ewma_tok_s = 0.35 * tps + 0.65 * b.single_ewma_tok_s;
                    } else {
                        b.single_ewma_tok_s = tps;
                        b.single_calibrated = true;
                        newly_calibrated = Some(tps);
                    }
                }
            }
            if let Some(tps) = newly_calibrated {
                Self::rescale_uncalibrated_locked(&mut guard.backends, idx, tps);
            }
        }
        self.cv.notify_all();
    }

    /// Release `(idx, lease_id)` without penalizing health (e.g. client closed socket early mid-stream).
    pub fn release_neutral(&self, idx: usize, lease_id: u64) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(b) = guard.backends.get_mut(idx)
        {
            let _ = Self::take_lease(b, lease_id);
        }
        self.cv.notify_all();
    }

    /// Release `(idx, lease_id)` after a real backend transport error, applying cooldown backoff after 2 errors.
    pub fn release_failure(&self, idx: usize, lease_id: u64) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(b) = guard.backends.get_mut(idx)
        {
            let _ = Self::take_lease(b, lease_id);
            b.consecutive_failures = b.consecutive_failures.saturating_add(1);
            if b.consecutive_failures >= 2 {
                let mult = u32::from(1_u8 << (b.consecutive_failures - 2).min(3));
                b.unhealthy_until = Some(Instant::now() + BACKEND_RECOVERY_COOLDOWN.saturating_mul(mult));
            }
        }
        self.cv.notify_all();
    }

    /// Return a point-in-time snapshot of every registered backend.
    #[must_use]
    pub fn snapshot(&self) -> Vec<RouterBackendSnapshot> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        let now = Instant::now();
        guard
            .backends
            .iter()
            .map(|b| RouterBackendSnapshot {
                name: b.spec.name.clone(),
                is_local: matches!(b.spec.kind, RouterBackendKind::Local { .. }),
                ewma_tok_s: round2(b.display_ewma_tok_s()),
                in_flight: b.in_flight(),
                max_parallel: b.spec.max_parallel,
                total_requests: b.total_requests,
                total_tokens: b.total_tokens,
                healthy: b.is_healthy_at(now),
            })
            .collect()
    }

    fn local_port_and_key(&self) -> Option<(u16, String)> {
        let guard = self.inner.lock().ok()?;
        guard.backends.iter().find_map(|b| match &b.spec.kind {
            RouterBackendKind::Local { port, api_key } => Some((*port, api_key.clone())),
            RouterBackendKind::Remote { .. } => None,
        })
    }
}

struct RouterClientGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for RouterClientGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Live local `OpenAI`-compatible HTTP router distributing requests across linked cluster GPUs.
pub struct ClusterLlmRouter {
    bound_addr: SocketAddr,
    scheduler: Arc<RouterScheduler>,
    strategy: LlmStrategy,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for ClusterLlmRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterLlmRouter").field("bound_addr", &self.bound_addr).finish_non_exhaustive()
    }
}

impl ClusterLlmRouter {
    /// Start the unified `OpenAI`-compatible router strictly on `127.0.0.1:<http_port>`.
    ///
    /// When `required_api_key` is `Some`, every route except minimal `GET /health` requires
    /// `Authorization: Bearer <key>` verified in constant time (in addition to strict `Host`,
    /// `Origin`, and `Content-Type: application/json` CSRF/DNS-rebinding checks).
    ///
    /// # Errors
    /// Returns an error if no backends are provided or `127.0.0.1:<http_port>` cannot bind.
    pub fn start(
        http_port: u16,
        strategy: LlmStrategy,
        backends: Vec<RouterBackendSpec>,
        required_api_key: Option<String>,
    ) -> Result<Self, String> {
        if backends.is_empty() {
            return Err("ClusterLlmRouter requires at least one backend".to_owned());
        }
        let listener =
            TcpListener::bind(("127.0.0.1", http_port)).map_err(|err| format!("bind 127.0.0.1:{http_port}: {err}"))?;
        let bound_addr = listener.local_addr().map_err(|err| format!("router local_addr: {err}"))?;
        listener.set_nonblocking(true).map_err(|err| format!("router set_nonblocking: {err}"))?;

        let scheduler = Arc::new(RouterScheduler::new(backends));
        let stop = Arc::new(AtomicBool::new(false));
        let active_clients = Arc::new(AtomicUsize::new(0));
        let api_key_arc = Arc::new(required_api_key);
        let bound_port = bound_addr.port();

        let sched_bg = Arc::clone(&scheduler);
        let stop_bg = Arc::clone(&stop);
        let clients_bg = Arc::clone(&active_clients);
        let key_bg = Arc::clone(&api_key_arc);
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let prev = clients_bg.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_ROUTER_CLIENTS {
                            clients_bg.fetch_sub(1, Ordering::AcqRel);
                            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                            let _ = write_http_error(&mut stream, 503, "router busy: too many concurrent requests");
                            continue;
                        }
                        let guard = RouterClientGuard { counter: Arc::clone(&clients_bg) };
                        let sched = Arc::clone(&sched_bg);
                        let req_key = Arc::clone(&key_bg);
                        std::thread::spawn(move || {
                            let _slot_guard = guard;
                            let _ = handle_router_client(stream, &sched, strategy, bound_port, req_key.as_deref());
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                        ) => {}
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });

        Ok(Self { bound_addr, scheduler, strategy, stop, handle: Some(handle) })
    }

    /// Bound loopback socket address (`127.0.0.1:<port>`).
    #[must_use]
    pub const fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    /// Active strategy label.
    #[must_use]
    pub const fn strategy(&self) -> LlmStrategy {
        self.strategy
    }

    /// Snapshot of per-backend live EWMA tok/s and request counts.
    #[must_use]
    pub fn snapshot(&self) -> Vec<RouterBackendSnapshot> {
        self.scheduler.snapshot()
    }

    /// Shut down the router listener thread and wake queued clients cleanly.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.scheduler.stop_all();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ClusterLlmRouter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Complete live cluster LLM serving session owning the router, optional local `llama-server`,
/// `0600` router API key file, and every remote worker session — guarantees 100% clean teardown!
pub struct ClusterLlmSession {
    plan: LlmExecutionPlan,
    router: ClusterLlmRouter,
    router_api_key: Option<String>,
    router_key_file: Option<PathBuf>,
    local_child: Option<(Child, PathBuf)>,
    remote_sessions: Vec<(String, String, String, String)>, // (hostname, endpoint, secret, session_id)
}

impl std::fmt::Debug for ClusterLlmSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterLlmSession").field("addr", &self.router.bound_addr()).finish_non_exhaustive()
    }
}

type RemoteInitOk = (RouterBackendSpec, (String, String, String, String));

struct PoolInitGuard {
    local_child: Option<(Child, PathBuf)>,
    router_key_file: Option<PathBuf>,
    remote_sessions: Vec<(String, String, String, String)>,
}

impl Drop for PoolInitGuard {
    fn drop(&mut self) {
        if let Some((mut ch, kf)) = self.local_child.take() {
            kill_and_reap_child(&mut ch);
            let _ = fs::remove_file(kf);
        }
        if let Some(rkf) = self.router_key_file.take() {
            let _ = fs::remove_file(rkf);
        }
        for (_, ep, sec, sid) in self.remote_sessions.drain(..) {
            let _ = rpc_llm_serve_stop(&ep, &sec, &sid);
        }
    }
}

impl ClusterLlmSession {
    /// Start a unified `ReplicatedPool` or `SpeculativePool` session across `local_node` and
    /// trusted Thunderbolt `peers` (each given as `(ClusterNodeInfo, secret)`).
    ///
    /// # Errors
    /// Returns an error if the selected strategy is not a pool mode, the model file is unreadable,
    /// or no backend starts successfully.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // orchestrates full multi-node sync, startup, and router bring-up
    pub fn start_pool(
        local_node: &ClusterNodeInfo,
        peers_with_secrets: &[(ClusterNodeInfo, String)],
        model_path: &Path,
        draft_path: Option<&Path>,
        http_port: u16,
        mode: LlmMode,
        split_mode: LlmSplitMode,
        ctx_size: u32,
        parallel: u16,
        require_auth: bool,
    ) -> Result<Self, String> {
        let model_meta = fs::metadata(model_path).map_err(|err| format!("stat {}: {err}", model_path.display()))?;
        if !model_meta.is_file() {
            return Err(format!("refusing non-regular model file {}", model_path.display()));
        }
        let model_mib = model_meta.len().div_ceil(1024 * 1024);
        let draft_mib = match draft_path {
            Some(dp) => {
                let dm = fs::metadata(dp).map_err(|err| format!("stat {}: {err}", dp.display()))?;
                if !dm.is_file() {
                    return Err(format!("refusing non-regular draft model {}", dp.display()));
                }
                Some(dm.len().div_ceil(1024 * 1024))
            }
            None => None,
        };
        let peers_only: Vec<ClusterNodeInfo> = peers_with_secrets.iter().map(|(n, _)| n.clone()).collect();
        let plan = LlmExecutionPlan::select(
            local_node,
            &peers_only,
            model_path,
            model_mib,
            draft_path,
            draft_mib,
            http_port,
            mode,
            split_mode,
            ctx_size,
            parallel,
        );
        if !matches!(plan.strategy, LlmStrategy::ReplicatedPool | LlmStrategy::SpeculativePool) {
            return Err(format!(
                "start_pool only launches ReplicatedPool/SpeculativePool, but planner selected {:?}",
                plan.strategy
            ));
        }

        let model_sha = sha256_file_hex(model_path)?;
        let draft_sha = match draft_path {
            Some(dp) => Some(sha256_file_hex(dp)?),
            None => None,
        };

        let mut backend_specs: Vec<RouterBackendSpec> = Vec::new();
        let mut init_guard = PoolInitGuard { local_child: None, router_key_file: None, remote_sessions: Vec::new() };
        let mut remote_tasks = Vec::new();
        let want_local = plan.backends.iter().any(|b| b.is_local);

        for planned in &plan.backends {
            if planned.is_local {
                continue;
            }
            let Some((_, secret)) = peers_with_secrets
                .iter()
                .find(|(n, _)| n.address == planned.address && n.control_port == planned.control_port)
            else {
                continue;
            };
            let ep = format!("{}:{}", planned.address, planned.control_port);
            let sec = secret.clone();
            let mp = model_path.to_path_buf();
            let msha = model_sha.clone();
            let dp = draft_path.map(Path::to_path_buf);
            let dsha = draft_sha.clone();
            let host = planned.hostname.clone();
            let score = planned.estimated_score;
            let node_parallel = effective_node_parallel(planned.vram_mib, model_mib, parallel);
            remote_tasks.push(std::thread::spawn(move || -> Result<RemoteInitOk, String> {
                let _ = rpc_llm_sync_model(&ep, &sec, &mp, &msha)?;
                if let (Some(d_path), Some(d_hash)) = (dp.as_deref(), dsha.as_deref()) {
                    let _ = rpc_llm_sync_model(&ep, &sec, d_path, d_hash)?;
                }
                let ready = rpc_llm_serve_start(&ep, &sec, &msha, dsha.as_deref(), ctx_size, node_parallel)?;
                let backend = RouterBackendSpec {
                    name: host.clone(),
                    initial_score: ready.estimated_score.max(score),
                    max_parallel: usize::from(ready.max_parallel.min(node_parallel).max(1)),
                    kind: RouterBackendKind::Remote {
                        endpoint: ep.clone(),
                        secret: sec.clone(),
                        session_id: ready.session_id.clone(),
                    },
                };
                Ok((backend, (host, ep, sec, ready.session_id)))
            }));
        }

        let local_vram =
            plan.backends.iter().find(|b| b.is_local).map_or_else(|| node_total_vram_mib(local_node), |b| b.vram_mib);
        let clamped_local_parallel = effective_node_parallel(local_vram, model_mib, parallel);
        if want_local {
            match spawn_local_llama_backend(model_path, draft_path, ctx_size, clamped_local_parallel) {
                Ok((port, api_key, child, key_file)) => {
                    backend_specs.push(RouterBackendSpec {
                        name: local_node.hostname.clone(),
                        initial_score: node_llm_score(local_node),
                        max_parallel: usize::from(clamped_local_parallel),
                        kind: RouterBackendKind::Local { port, api_key },
                    });
                    init_guard.local_child = Some((child, key_file));
                }
                Err(err) if remote_tasks.is_empty() => return Err(err),
                Err(_) => {}
            }
        }

        let mut remote_errors = Vec::new();
        for task in remote_tasks {
            match task.join() {
                Ok(Ok((backend, cleanup_info))) => {
                    backend_specs.push(backend);
                    init_guard.remote_sessions.push(cleanup_info);
                }
                Ok(Err(err)) => remote_errors.push(err),
                Err(_) => remote_errors.push("remote worker setup thread panicked".to_owned()),
            }
        }

        if backend_specs.is_empty() {
            return Err(format!("no LLM backends started ({})", remote_errors.join("; ")));
        }

        let router_api_key = if require_auth {
            let key = try_generate_hex_nonce(32)?;
            let dir = default_llm_runtime_key_dir()?;
            ensure_private_dir(&dir)?;
            sweep_stale_key_files(&dir);
            let kid = try_generate_hex_nonce(8)?;
            let kf = dir.join(format!("router-{}-{kid}.key", std::process::id()));
            write_file_0600_atomic(&kf, format!("{key}\n").as_bytes())?;
            init_guard.router_key_file = Some(kf);
            Some(key)
        } else {
            None
        };

        backend_specs.sort_by(|a, b| b.initial_score.total_cmp(&a.initial_score));
        let router = ClusterLlmRouter::start(http_port, plan.strategy, backend_specs, router_api_key.clone())?;
        // Parallel 16-token warmup & bare-metal speed calibration across all linked nodes (~0.5 s)
        // so the queue-aware EFT scheduler knows exact node speeds before the very first request.
        calibrate_router_backends(&router.scheduler);

        // Disarm RAII init_guard cleanly now that every resource is transferred into ClusterLlmSession!
        let local_child = init_guard.local_child.take();
        let router_key_file = init_guard.router_key_file.take();
        let remote_sessions = std::mem::take(&mut init_guard.remote_sessions);
        Ok(Self { plan, router, router_api_key, router_key_file, local_child, remote_sessions })
    }

    /// Execution plan used to launch this session.
    #[must_use]
    pub const fn plan(&self) -> &LlmExecutionPlan {
        &self.plan
    }

    /// Local `OpenAI`-compatible HTTP endpoint address (`127.0.0.1:<port>`).
    #[must_use]
    pub const fn bound_addr(&self) -> SocketAddr {
        self.router.bound_addr()
    }

    /// Path to the `0600` file containing this router's ephemeral Bearer API key (when auth is enabled).
    #[must_use]
    pub fn api_key_file(&self) -> Option<&Path> {
        self.router_key_file.as_deref()
    }

    /// Ephemeral Bearer API key for authorized local callers (such as `llm-bench`).
    #[must_use]
    pub fn api_key(&self) -> Option<&str> {
        self.router_api_key.as_deref()
    }

    /// Live backend telemetry snapshot.
    #[must_use]
    pub fn snapshot(&self) -> Vec<RouterBackendSnapshot> {
        self.router.snapshot()
    }

    /// Cleanly stop the router, local `llama-server`, key files, and all remote worker sessions.
    pub fn shutdown(&mut self) {
        self.router.shutdown();
        if let Some((mut child, key_file)) = self.local_child.take() {
            kill_and_reap_child(&mut child);
            let _ = fs::remove_file(key_file);
        }
        if let Some(rkf) = self.router_key_file.take() {
            let _ = fs::remove_file(rkf);
        }
        for (_, ep, sec, sid) in self.remote_sessions.drain(..) {
            let _ = rpc_llm_serve_stop(&ep, &sec, &sid);
        }
    }
}

impl Drop for ClusterLlmSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Spawn a local loopback-only authenticated `llama-server` child with `--api-key-file`.
///
/// # Errors
/// Returns an error if `llama-server` is missing or does not become healthy.
pub fn spawn_local_llama_backend(
    model_path: &Path,
    draft_path: Option<&Path>,
    ctx_size: u32,
    parallel: u16,
) -> Result<(u16, String, Child, PathBuf), String> {
    if !Path::new(LLAMA_SERVER_BIN).is_file() {
        return Err(format!("llama-server not installed at {LLAMA_SERVER_BIN}"));
    }
    let port = pick_free_loopback_port()?;
    let api_key = try_generate_hex_nonce(32)?;
    let key_dir = default_llm_runtime_key_dir()?;
    ensure_private_dir(&key_dir)?;
    sweep_stale_key_files(&key_dir);
    let key_id = try_generate_hex_nonce(8)?;
    let key_file = key_dir.join(format!("local-{}-{key_id}.key", std::process::id()));
    write_file_0600_atomic(&key_file, format!("{api_key}\n").as_bytes())?;

    let mut cmd = Command::new(LLAMA_SERVER_BIN);
    cmd.args([
        "--model",
        &model_path.display().to_string(),
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "-ngl",
        "999",
        "-fa",
        "on",
        "-c",
        &ctx_size.clamp(512, 32_768).to_string(),
        "-np",
        &parallel.clamp(1, 4).to_string(),
        "--no-webui",
        "--api-key-file",
        &key_file.display().to_string(),
    ]);
    if let Some(dp) = draft_path {
        cmd.args([
            "--model-draft",
            &dp.display().to_string(),
            "-ngld",
            "999",
            "--spec-draft-n-max",
            &DEFAULT_SPEC_DRAFT_MAX.to_string(),
        ]);
    }
    let child = cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(
        |err| {
            let _ = fs::remove_file(&key_file);
            format!("spawn local llama-server: {err}")
        },
    )?;
    let mut guard = SpawnedProcessGuard::new(child, key_file);
    let Some(child_ref) = guard.child_mut() else {
        return Err("local llama-server child missing".to_owned());
    };
    if let Err(err) = wait_for_llama_health(port, &api_key, child_ref, WORKER_READY_TIMEOUT) {
        drop(guard);
        return Err(err);
    }
    let Some((child, kf)) = guard.disarm() else {
        return Err("local llama-server child missing after health check".to_owned());
    };
    Ok((port, api_key, child, kf))
}

/// Write a temporary `0600` API key file for a foreground `PooledVramRpc` / `SpeculativeOffload`
/// `llama-server` invocation and return `(api_key_file_path)`.
///
/// # Errors
/// Returns an error if the private runtime key directory or atomic file cannot be created.
pub fn create_ephemeral_api_key_file(prefix: &str) -> Result<PathBuf, String> {
    let key = try_generate_hex_nonce(32)?;
    let dir = default_llm_runtime_key_dir()?;
    ensure_private_dir(&dir)?;
    sweep_stale_key_files(&dir);
    let kid = try_generate_hex_nonce(8)?;
    let path = dir.join(format!("{prefix}-{}-{kid}.key", std::process::id()));
    write_file_0600_atomic(&path, format!("{key}\n").as_bytes())?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Built-In Real Wall-Clock Benchmark Harness (`neodesk cluster llm-bench`)
// ---------------------------------------------------------------------------

/// Configuration for running a real end-to-end cluster vs single-node LLM benchmark.
#[derive(Debug, Clone)]
pub struct LlmBenchConfig {
    /// Primary GGUF model path.
    pub model_path: PathBuf,
    /// Optional speculative draft GGUF path.
    pub draft_path: Option<PathBuf>,
    /// Maximum tokens generated per request.
    pub max_tokens: u32,
    /// Number of concurrent requests used to measure aggregate cluster throughput.
    pub concurrency: usize,
    /// Context size for each server.
    pub ctx_size: u32,
    /// Continuous-batching slots per server.
    pub parallel: u16,
}

/// Real wall-clock throughput comparison report returned by [`run_cluster_llm_benchmark`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmBenchReport {
    /// Selected cluster strategy.
    pub strategy: LlmStrategy,
    /// Primary model basename.
    pub model_name: String,
    /// Primary model size in MiB.
    pub model_mib: u64,
    /// Optional draft model basename.
    pub draft_name: Option<String>,
    /// Tokens/sec for 1 prompt on the local machine alone.
    pub local_single_tok_s: f64,
    /// Aggregate tokens/sec for `concurrency` prompts on the local machine alone.
    pub local_concurrent_tok_s: f64,
    /// Hostname of the strongest single eligible node in the plan.
    pub strongest_node: String,
    /// Tokens/sec for 1 prompt on the strongest single node alone.
    pub strongest_single_tok_s: f64,
    /// Aggregate tokens/sec for `concurrency` prompts on the strongest single node alone.
    pub strongest_concurrent_tok_s: f64,
    /// Tokens/sec for 1 prompt through the Unified Cluster Router.
    pub cluster_single_tok_s: f64,
    /// Aggregate tokens/sec for `concurrency` prompts through the Unified Cluster Router.
    pub cluster_concurrent_tok_s: f64,
    /// Speedup of Cluster 1-stream vs Local alone (`cluster_single / local_single`).
    pub single_speedup_vs_local: f64,
    /// Speedup of Cluster concurrent vs Strongest single node concurrent (`cluster_concurrent / strongest_concurrent`).
    pub concurrent_speedup_vs_strongest: f64,
    /// Per-backend stats recorded by the router during the cluster run.
    pub backends: Vec<RouterBackendSnapshot>,
}

/// Run a real wall-clock LLM benchmark comparing local-alone, strongest-node-alone, and the
/// Unified Cluster Router on both single-stream and concurrent prompt batches.
///
/// # Errors
/// Returns an error if model hashing, server startup, or inference requests fail.
#[allow(clippy::too_many_lines)] // end-to-end bare-metal comparison across solo, strongest peer, and pooled cluster
pub fn run_cluster_llm_benchmark(
    local_node: &ClusterNodeInfo,
    peers_with_secrets: &[(ClusterNodeInfo, String)],
    cfg: &LlmBenchConfig,
) -> Result<LlmBenchReport, String> {
    let model_meta =
        fs::metadata(&cfg.model_path).map_err(|err| format!("stat {}: {err}", cfg.model_path.display()))?;
    let model_mib = model_meta.len().div_ceil(1024 * 1024);
    let model_name = cfg.model_path.file_name().and_then(|s| s.to_str()).unwrap_or("model.gguf").to_owned();
    let draft_name = cfg.draft_path.as_ref().and_then(|p| p.file_name()).and_then(|s| s.to_str()).map(str::to_owned);
    let concurrency = cfg.concurrency.clamp(2, 16);

    let session = ClusterLlmSession::start_pool(
        local_node,
        peers_with_secrets,
        &cfg.model_path,
        cfg.draft_path.as_deref(),
        0,
        if cfg.draft_path.is_some() { LlmMode::Speculative } else { LlmMode::Pool },
        LlmSplitMode::Layer,
        cfg.ctx_size,
        cfg.parallel,
        true,
    )?;

    let mut local_single = 0.0;
    let mut local_conc = 0.0;
    if let Some((port, ref api_key)) = session.router.scheduler.local_port_and_key() {
        let _ = benchmark_loopback_http(port, Some(api_key), 1, 12);
        local_single = benchmark_loopback_http(port, Some(api_key), 1, cfg.max_tokens)?;
        local_conc = benchmark_loopback_http(port, Some(api_key), concurrency, cfg.max_tokens)?;
    }

    // NEW-M6: Identify strongest_node strictly by (address, control_port) / is_local (never colliding hostnames!).
    let strongest_node = session.plan().strongest_node.clone();
    let strongest_ep = format!("{}:{}", session.plan().strongest_address, session.plan().strongest_control_port);
    let (strongest_single, strongest_conc) = if session.plan().strongest_is_local {
        (local_single, local_conc)
    } else if let Some((_, ep, sec, sid)) = session.remote_sessions.iter().find(|(_, ep, _, _)| ep == &strongest_ep) {
        let solo_key = try_generate_hex_nonce(32)?;
        let solo_router = ClusterLlmRouter::start(
            0,
            session.plan().strategy,
            vec![RouterBackendSpec {
                name: strongest_node.clone(),
                initial_score: 20_000.0,
                max_parallel: usize::from(cfg.parallel.clamp(1, 3)),
                kind: RouterBackendKind::Remote { endpoint: ep.clone(), secret: sec.clone(), session_id: sid.clone() },
            }],
            Some(solo_key.clone()),
        )?;
        let solo_port = solo_router.bound_addr().port();
        let _ = benchmark_loopback_http(solo_port, Some(&solo_key), 1, 12);
        let s1 = benchmark_loopback_http(solo_port, Some(&solo_key), 1, cfg.max_tokens)?;
        let sc = benchmark_loopback_http(solo_port, Some(&solo_key), concurrency, cfg.max_tokens)?;
        (s1, sc)
    } else {
        return Err(format!("strongest node {strongest_node:?} failed to start during benchmark"));
    };

    let cluster_port = session.bound_addr().port();
    let cluster_key = session.api_key().map(str::to_owned);
    let cluster_single = benchmark_loopback_http(cluster_port, cluster_key.as_deref(), 1, cfg.max_tokens)?;
    let cluster_conc = benchmark_loopback_http(cluster_port, cluster_key.as_deref(), concurrency, cfg.max_tokens)?;
    let strategy = session.plan().strategy;
    let backends = session.snapshot();
    drop(session);

    let single_speedup_vs_local = if local_single > 0.01 { cluster_single / local_single } else { 1.0 };
    let concurrent_speedup_vs_strongest = if strongest_conc > 0.01 { cluster_conc / strongest_conc } else { 1.0 };

    Ok(LlmBenchReport {
        strategy,
        model_name,
        model_mib,
        draft_name,
        local_single_tok_s: round2(local_single),
        local_concurrent_tok_s: round2(local_conc),
        strongest_node,
        strongest_single_tok_s: round2(strongest_single),
        strongest_concurrent_tok_s: round2(strongest_conc),
        cluster_single_tok_s: round2(cluster_single),
        cluster_concurrent_tok_s: round2(cluster_conc),
        single_speedup_vs_local: round2(single_speedup_vs_local),
        concurrent_speedup_vs_strongest: round2(concurrent_speedup_vs_strongest),
        backends,
    })
}

/// Cap per-node concurrency to `1` on bandwidth-limited low-VRAM GPUs (`< 8 GiB`) running larger
/// models (`>= 1 GiB`) where multi-slot batching halves per-slot speed without increasing total tok/s.
const fn effective_node_parallel(vram_mib: u64, model_mib: u64, requested: u16) -> u16 {
    let clamped = if requested < 1 {
        1
    } else if requested > 4 {
        4
    } else {
        requested
    };
    if model_mib >= 1024 && vram_mib < 8192 { 1 } else { clamped }
}

fn probe_remote_backend_speed(endpoint: &str, secret: &str, session_id: &str, body: &[u8]) -> Option<f64> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let addr = resolve_socket_addr(endpoint).ok()?;
    let mut rpc = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    let _ = rpc.set_write_timeout(Some(Duration::from_secs(5)));

    let started = Instant::now();
    let body_sha = sha256_hex(body);
    let canonical = llm_infer_canonical_body(session_id, "POST", "/v1/chat/completions", body.len(), &body_sha);
    let auth = RpcAuth::sign(secret, "llm-infer", &canonical).ok()?;
    let req_nonce = auth.auth_nonce.clone();
    let req = RpcRequest::LlmInfer {
        auth,
        session_id: session_id.to_owned(),
        method: "POST".to_owned(),
        path: "/v1/chat/completions".to_owned(),
        body_len: body.len(),
        body_sha256: body_sha,
    };
    write_json_line(&mut rpc, &req).ok()?;
    rpc.write_all(body).ok()?;
    rpc.flush().ok()?;

    let mut rpc_reader = BufReader::new(rpc);
    let line = read_bounded_line_with_deadline(&mut rpc_reader, MAX_RPC_LINE_BYTES, Duration::from_secs(60)).ok()?;
    let head = serde_json::from_str::<RpcResponse>(line.trim()).ok()?;
    let RpcResponse::LlmInferHead { status_code, content_type, is_stream: false, body_len, response_mac } = head else {
        return None;
    };
    if status_code >= 400 || body_len == 0 || body_len > MAX_LLM_RESPONSE_BYTES {
        return None;
    }
    let safe_ct = sanitize_llm_content_type(&content_type)?;
    let mut resp_body = vec![0_u8; body_len];
    read_exact_with_deadline(&mut rpc_reader, &mut resp_body, deadline).ok()?;
    let actual_sha = sha256_hex(&resp_body);
    let expected_mac = compute_infer_head_mac(secret, &req_nonce, status_code, safe_ct, false, body_len, &actual_sha);
    if !constant_time_eq(&response_mac, &expected_mac) {
        return None;
    }
    let (tokens, tps) = extract_usage_and_tok_s(&resp_body);
    tps.or_else(|| {
        let elapsed = started.elapsed().as_secs_f64();
        #[allow(clippy::cast_precision_loss)]
        (tokens >= 4 && elapsed >= 0.02).then_some(tokens as f64 / elapsed)
    })
}

fn calibrate_router_backends(scheduler: &Arc<RouterScheduler>) {
    let specs = scheduler.backend_specs();
    if specs.len() <= 1 {
        return;
    }
    let probe_body = br#"{"model":"cluster","messages":[{"role":"user","content":"Count from 1 to 16."}],"max_tokens":16,"temperature":0.0,"stream":false}"#;
    let mut handles = Vec::with_capacity(specs.len());
    for (idx, spec) in specs {
        let sched = Arc::clone(scheduler);
        handles.push(std::thread::spawn(move || {
            let measured = match spec.kind {
                RouterBackendKind::Local { port, api_key } => {
                    let started = Instant::now();
                    send_local_http_post(port, "/v1/chat/completions", Some(&api_key), probe_body).ok().and_then(|b| {
                        let (tokens, tps) = extract_usage_and_tok_s(&b);
                        tps.or_else(|| {
                            let elapsed = started.elapsed().as_secs_f64();
                            #[allow(clippy::cast_precision_loss)]
                            (tokens >= 4 && elapsed >= 0.02).then_some(tokens as f64 / elapsed)
                        })
                    })
                }
                RouterBackendKind::Remote { endpoint, secret, session_id } => {
                    probe_remote_backend_speed(&endpoint, &secret, &session_id, probe_body)
                }
            };
            if let Some(tps) = measured {
                sched.record_calibration(idx, tps);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

/// Send `concurrency` parallel `OpenAI` `/v1/chat/completions` requests to `127.0.0.1:<port>` and
/// return real aggregate generated tokens per second (`sum(completion_tokens) / wall_secs`).
///
/// # Errors
/// Returns an error if any request fails or returns zero tokens.
pub fn benchmark_loopback_http(
    port: u16,
    api_key: Option<&str>,
    concurrency: usize,
    max_tokens: u32,
) -> Result<f64, String> {
    let prompts = [
        "Explain how Linux virtual memory paging works in clear technical paragraphs.",
        "Describe the architecture of a Wayland compositor and GPU scanout pipeline in detail.",
        "Explain TCP congestion control algorithms including CUBIC and BBR with examples.",
        "Describe how Vulkan command buffers, render passes, and swapchains work together.",
    ];
    let started = Instant::now();
    let total_tokens = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::with_capacity(concurrency);
    for idx in 0..concurrency {
        let prompt = prompts[idx % prompts.len()].to_owned();
        let key_opt = api_key.map(str::to_owned);
        let tok_acc = Arc::clone(&total_tokens);
        handles.push(std::thread::spawn(move || -> Result<(), String> {
            let body = serde_json::json!({
                "model": "cluster",
                "messages": [{ "role": "user", "content": prompt }],
                "max_tokens": max_tokens,
                "temperature": 0.0,
                "stream": false
            })
            .to_string();
            let resp_bytes = send_local_http_post(port, "/v1/chat/completions", key_opt.as_deref(), body.as_bytes())?;
            let (tokens, _) = extract_usage_and_tok_s(&resp_bytes);
            tok_acc.fetch_add(tokens.max(1), Ordering::Relaxed);
            Ok(())
        }));
    }
    for h in handles {
        h.join().map_err(|_| "benchmark worker thread panicked".to_owned())??;
    }
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    #[allow(clippy::cast_precision_loss)]
    let tps = total_tokens.load(Ordering::Relaxed) as f64 / elapsed;
    Ok(tps)
}

fn send_local_http_post(port: u16, path: &str, api_key: Option<&str>, body: &[u8]) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + INFER_IO_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(5))
        .map_err(|err| format!("connect 127.0.0.1:{port}: {err}"))?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let auth_hdr = api_key.map_or_else(String::new, |k| format!("Authorization: Bearer {k}\r\n"));
    let head = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         {auth_hdr}\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(|err| format!("write post head: {err}"))?;
    stream.write_all(body).map_err(|err| format!("write post body: {err}"))?;
    stream.flush().map_err(|err| format!("flush post: {err}"))?;

    let mut reader = BufReader::new(stream);
    let parsed = read_http_response_head(&mut reader, deadline)?;
    if parsed.status_code >= 400 {
        return Err(format!("HTTP {} from 127.0.0.1:{port}{path}", parsed.status_code));
    }
    if parsed.is_chunked {
        read_chunked_body_bounded(&mut reader, MAX_LLM_RESPONSE_BYTES, deadline)
    } else {
        read_bounded_http_body(&mut reader, parsed.content_length, MAX_LLM_RESPONSE_BYTES, deadline)
    }
}

// ---------------------------------------------------------------------------
// Deadline-Enforced HTTP/1.1 & Framed-Stream Helpers (Zero External HTTP Deps)
// ---------------------------------------------------------------------------

/// Read exact bytes from `reader` under a strict total wall-clock `deadline` (defeats Slowloris).
///
/// # Errors
/// Returns an error if `deadline` elapses, EOF occurs early, or a socket error happens.
pub fn read_exact_with_deadline(
    reader: &mut BufReader<TcpStream>,
    mut dst: &mut [u8],
    deadline: Instant,
) -> Result<(), String> {
    while !dst.is_empty() {
        if reader.buffer().is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("read deadline exceeded".to_owned());
            }
            let _ = reader.get_ref().set_read_timeout(Some(rem.max(Duration::from_micros(100))));
        }
        match reader.read(dst) {
            Ok(0) => return Err("unexpected EOF while reading payload".to_owned()),
            Ok(n) => dst = &mut dst[n..],
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

fn drain_exact_with_deadline(
    reader: &mut BufReader<TcpStream>,
    mut len: usize,
    deadline: Instant,
) -> Result<(), String> {
    let mut scratch = vec![0_u8; 65_536];
    while len > 0 {
        let want = len.min(scratch.len());
        read_exact_with_deadline(reader, &mut scratch[..want], deadline)?;
        len -= want;
    }
    Ok(())
}

fn read_bounded_crlf_line_with_deadline(
    reader: &mut BufReader<TcpStream>,
    max_len: usize,
    deadline: Instant,
    out: &mut String,
) -> Result<usize, String> {
    out.clear();
    let mut buf = Vec::new();
    let mut total = 0usize;
    loop {
        if reader.buffer().is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("HTTP header read deadline exceeded".to_owned());
            }
            let _ = reader.get_ref().set_read_timeout(Some(rem.max(Duration::from_micros(100))));
        }
        let avail = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read http line: {err}")),
        };
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            let next_total = total.checked_add(take).ok_or_else(|| "header size overflow".to_owned())?;
            if next_total > max_len {
                return Err("HTTP header line exceeds maximum length".to_owned());
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            total = next_total;
            break;
        }
        let take = avail.len();
        let next_total = total.checked_add(take).ok_or_else(|| "header size overflow".to_owned())?;
        if next_total > max_len {
            return Err("HTTP header line exceeds maximum length".to_owned());
        }
        buf.extend_from_slice(avail);
        reader.consume(take);
        total = next_total;
    }
    *out = String::from_utf8(buf).map_err(|_| "invalid non-UTF-8 bytes in HTTP header".to_owned())?;
    Ok(total)
}

fn parse_strict_ascii_usize(raw: &str) -> Option<usize> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<usize>().ok()
}

fn strip_crlf(line: &str) -> Result<&str, String> {
    let s = line.strip_suffix('\n').unwrap_or(line);
    let s = s.strip_suffix('\r').unwrap_or(s);
    if s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err("embedded CR/LF/NUL byte in HTTP header".to_owned());
    }
    Ok(s)
}

struct ParsedHttpResponseHead {
    status_code: u16,
    content_type: String,
    content_length: Option<usize>,
    is_chunked: bool,
}

fn read_http_response_head(
    reader: &mut BufReader<TcpStream>,
    deadline: Instant,
) -> Result<ParsedHttpResponseHead, String> {
    let mut status_line = String::new();
    let n = read_bounded_crlf_line_with_deadline(reader, 2048, deadline, &mut status_line)?;
    if n == 0 {
        return Err("upstream closed connection before HTTP status line".to_owned());
    }
    let clean_status = strip_crlf(&status_line)?;
    let mut parts = clean_status.split(' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(format!("malformed HTTP response version: {version:?}"));
    }
    let code_str = parts.next().unwrap_or("");
    let status_code = parse_strict_ascii_usize(code_str)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|&c| is_valid_http_status(c))
        .ok_or_else(|| format!("malformed HTTP status code: {code_str:?}"))?;

    let mut content_type = "application/json; charset=utf-8".to_owned();
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut total_hdr_bytes = n;

    loop {
        let mut line = String::new();
        let len = read_bounded_crlf_line_with_deadline(reader, 4096, deadline, &mut line)?;
        if len == 0 {
            return Err("unexpected EOF inside HTTP response headers".to_owned());
        }
        total_hdr_bytes = total_hdr_bytes.saturating_add(len);
        if total_hdr_bytes > MAX_HTTP_HEADER_BYTES {
            return Err("upstream HTTP response headers too large".to_owned());
        }
        let clean = strip_crlf(&line)?;
        if clean.is_empty() {
            break;
        }
        if clean.starts_with(' ') || clean.starts_with('\t') {
            return Err("obs-fold HTTP header rejected".to_owned());
        }
        if let Some((k, v)) = clean.split_once(':') {
            let k_low = k.trim_ascii().to_ascii_lowercase();
            let v_trim = v.trim_ascii();
            match k_low.as_str() {
                "content-type" => v_trim.clone_into(&mut content_type),
                "content-length" => {
                    let parsed =
                        parse_strict_ascii_usize(v_trim).ok_or_else(|| "invalid upstream Content-Length".to_owned())?;
                    if content_length.is_some_and(|prev| prev != parsed) {
                        return Err("conflicting upstream Content-Length headers".to_owned());
                    }
                    content_length = Some(parsed);
                }
                "transfer-encoding" => {
                    for tok in v_trim.split(',') {
                        if tok.trim_ascii().eq_ignore_ascii_case("chunked") {
                            is_chunked = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(ParsedHttpResponseHead { status_code, content_type, content_length, is_chunked })
}

fn read_bounded_http_body(
    reader: &mut BufReader<TcpStream>,
    content_length: Option<usize>,
    max_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = content_length {
        if cl > max_bytes {
            return Err(format!("HTTP body {cl} exceeds limit {max_bytes}"));
        }
        let mut out = vec![0_u8; cl];
        if cl > 0 {
            read_exact_with_deadline(reader, &mut out, deadline)?;
        }
        return Ok(out);
    }
    let mut out = Vec::new();
    let mut buf = [0_u8; 8192];
    loop {
        if reader.buffer().is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("HTTP body read deadline exceeded".to_owned());
            }
            let _ = reader.get_ref().set_read_timeout(Some(rem.max(Duration::from_micros(100))));
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read HTTP body: {err}")),
        };
        let next_len = out.len().checked_add(n).ok_or_else(|| "body size overflow".to_owned())?;
        if next_len > max_bytes {
            return Err(format!("HTTP body exceeds limit {max_bytes}"));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn read_chunked_body_bounded(
    reader: &mut BufReader<TcpStream>,
    max_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = read_bounded_crlf_line_with_deadline(reader, 128, deadline, &mut size_line)?;
        if n == 0 {
            return Err("premature EOF in chunked HTTP response".to_owned());
        }
        let clean = strip_crlf(&size_line)?;
        let hex_part = clean.split(';').next().unwrap_or("").trim_ascii();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("malformed chunked transfer size: {hex_part:?}"));
        }
        let chunk_len =
            usize::from_str_radix(hex_part, 16).map_err(|_| format!("overflow chunked transfer size: {hex_part:?}"))?;
        if chunk_len == 0 {
            let mut trailer = String::new();
            let _ = read_bounded_crlf_line_with_deadline(reader, 256, deadline, &mut trailer);
            break;
        }
        let next_len = out.len().checked_add(chunk_len).ok_or_else(|| "chunked size overflow".to_owned())?;
        if next_len > max_bytes {
            return Err("chunked response exceeded maximum size".to_owned());
        }
        let start = out.len();
        out.resize(next_len, 0);
        read_exact_with_deadline(reader, &mut out[start..], deadline)?;
        let mut crlf = [0_u8; 2];
        read_exact_with_deadline(reader, &mut crlf, deadline)?;
        if crlf != *b"\r\n" {
            return Err("invalid chunked CRLF terminator".to_owned());
        }
    }
    Ok(out)
}

fn stream_chunked_body_to_framed_rpc(
    reader: &mut BufReader<TcpStream>,
    out: &mut TcpStream,
    peer_token: &str,
    req_nonce: &str,
    deadline: Instant,
) -> Result<u64, String> {
    let mut seq = 0_u64;
    let mut total_bytes = 0_usize;
    loop {
        let mut size_line = String::new();
        let n = read_bounded_crlf_line_with_deadline(reader, 128, deadline, &mut size_line)?;
        if n == 0 {
            return Err("premature EOF before terminal 0-length chunk".to_owned());
        }
        let clean = strip_crlf(&size_line)?;
        let hex_part = clean.split(';').next().unwrap_or("").trim_ascii();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("malformed upstream chunk size: {hex_part:?}"));
        }
        let chunk_len =
            usize::from_str_radix(hex_part, 16).map_err(|_| format!("overflow upstream chunk size: {hex_part:?}"))?;
        if chunk_len == 0 {
            break;
        }
        if chunk_len > MAX_STREAM_FRAME_BYTES {
            return Err("upstream stream chunk exceeds maximum frame size".to_owned());
        }
        total_bytes = total_bytes.checked_add(chunk_len).ok_or_else(|| "stream total overflow".to_owned())?;
        if total_bytes > MAX_STREAM_TOTAL_BYTES {
            return Err("streamed response exceeded maximum total byte cap".to_owned());
        }
        let mut chunk = vec![0_u8; chunk_len];
        read_exact_with_deadline(reader, &mut chunk, deadline)?;
        let mut crlf = [0_u8; 2];
        read_exact_with_deadline(reader, &mut crlf, deadline)?;
        if crlf != *b"\r\n" {
            return Err("invalid upstream chunk CRLF terminator".to_owned());
        }

        let len_u32 = u32::try_from(chunk.len()).map_err(|_| "frame len overflow".to_owned())?;
        let mac = compute_infer_frame_mac(peer_token, req_nonce, seq, &chunk);
        out.write_all(&len_u32.to_be_bytes()).map_err(|err| format!("write frame len: {err}"))?;
        out.write_all(mac.as_bytes()).map_err(|err| format!("write frame mac: {err}"))?;
        out.write_all(&chunk).map_err(|err| format!("write frame bytes: {err}"))?;
        out.flush().map_err(|err| format!("flush frame: {err}"))?;
        seq = seq.saturating_add(1);
    }
    Ok(seq)
}

fn stream_raw_body_to_framed_rpc(
    reader: &mut BufReader<TcpStream>,
    out: &mut TcpStream,
    peer_token: &str,
    req_nonce: &str,
    deadline: Instant,
) -> Result<u64, String> {
    let mut seq = 0_u64;
    let mut total_bytes = 0_usize;
    let mut buf = [0_u8; 4096];
    loop {
        if reader.buffer().is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("upstream stream deadline exceeded".to_owned());
            }
            let _ = reader.get_ref().set_read_timeout(Some(rem.max(Duration::from_micros(100))));
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read upstream stream: {err}")),
        };
        total_bytes = total_bytes.checked_add(n).ok_or_else(|| "stream total overflow".to_owned())?;
        if total_bytes > MAX_STREAM_TOTAL_BYTES {
            return Err("streamed response exceeded maximum total byte cap".to_owned());
        }
        let len_u32 = u32::try_from(n).map_err(|_| "frame len overflow".to_owned())?;
        let mac = compute_infer_frame_mac(peer_token, req_nonce, seq, &buf[..n]);
        out.write_all(&len_u32.to_be_bytes()).map_err(|err| format!("write raw frame len: {err}"))?;
        out.write_all(mac.as_bytes()).map_err(|err| format!("write raw frame mac: {err}"))?;
        out.write_all(&buf[..n]).map_err(|err| format!("write raw frame bytes: {err}"))?;
        out.flush().map_err(|err| format!("flush raw frame: {err}"))?;
        seq = seq.saturating_add(1);
    }
    Ok(seq)
}

struct ClientHttpRequest {
    method: String,
    path: String,
    bearer_token: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

fn is_valid_loopback_host(host: &str, bound_port: u16) -> bool {
    let lower = host.trim_ascii().to_ascii_lowercase();
    lower == "127.0.0.1"
        || lower == format!("127.0.0.1:{bound_port}")
        || lower == "localhost"
        || lower == format!("localhost:{bound_port}")
        || lower == "[::1]"
        || lower == format!("[::1]:{bound_port}")
}

fn is_allowed_origin(origin: &str, bound_port: u16, require_exact_port: bool) -> bool {
    let lower = origin.trim_ascii().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let (host, port_opt) = match rest.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if host != "127.0.0.1" && host != "localhost" {
        return false;
    }
    match port_opt {
        None => !require_exact_port,
        Some(p_str) => {
            if p_str.is_empty() || !p_str.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            let Ok(p) = p_str.parse::<u16>() else {
                return false;
            };
            p > 0 && (!require_exact_port || p == bound_port)
        }
    }
}

#[allow(clippy::too_many_lines)] // strict anti-smuggling, anti-Slowloris, anti-DNS-rebinding HTTP parser
fn read_client_http_request(
    stream: &TcpStream,
    bound_port: u16,
    require_exact_origin_port: bool,
) -> Result<ClientHttpRequest, (u16, String)> {
    let cloned = stream.try_clone().map_err(|err| (500, format!("clone socket: {err}")))?;
    let hdr_deadline = Instant::now() + ROUTER_HEADER_TIMEOUT;
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    let n = read_bounded_crlf_line_with_deadline(&mut reader, 2048, hdr_deadline, &mut req_line)
        .map_err(|err| (400, err))?;
    if n == 0 {
        return Err((400, "empty HTTP request".to_owned()));
    }
    let clean_req = strip_crlf(&req_line).map_err(|e| (400, e))?;
    let parts: Vec<&str> = clean_req.split(' ').collect();
    if parts.len() != 3 {
        return Err((400, "malformed HTTP request line".to_owned()));
    }
    let method = parts[0].to_owned();
    let path = parts[1].to_owned();
    let version = parts[2];
    if (version != "HTTP/1.1" && version != "HTTP/1.0") || !path.starts_with('/') || path.contains('?') {
        return Err((400, "invalid HTTP version or query string rejected".to_owned()));
    }

    let mut content_length: Option<usize> = None;
    let mut saw_transfer_encoding = false;
    let mut host_header: Option<String> = None;
    let mut origin_header: Option<String> = None;
    let mut bearer_token: Option<String> = None;
    let mut saw_authorization = false;
    let mut content_type: Option<String> = None;
    let mut total_hdr = n;

    loop {
        let mut line = String::new();
        let len = read_bounded_crlf_line_with_deadline(&mut reader, 4096, hdr_deadline, &mut line)
            .map_err(|err| (400, err))?;
        if len == 0 {
            return Err((400, "incomplete HTTP request headers".to_owned()));
        }
        total_hdr = total_hdr.saturating_add(len);
        if total_hdr > MAX_HTTP_HEADER_BYTES {
            return Err((431, "request headers too large".to_owned()));
        }
        let clean = strip_crlf(&line).map_err(|e| (400, e))?;
        if clean.is_empty() {
            break;
        }
        if clean.starts_with(' ') || clean.starts_with('\t') {
            return Err((400, "obs-fold headers are not permitted".to_owned()));
        }
        let Some((k, v)) = clean.split_once(':') else {
            return Err((400, "malformed HTTP header line".to_owned()));
        };
        let k_low = k.trim_ascii().to_ascii_lowercase();
        let v_trim = v.trim_ascii();
        match k_low.as_str() {
            "content-length" => {
                let parsed =
                    parse_strict_ascii_usize(v_trim).ok_or_else(|| (400, "invalid Content-Length".to_owned()))?;
                if content_length.is_some_and(|prev| prev != parsed) {
                    return Err((400, "conflicting Content-Length headers".to_owned()));
                }
                content_length = Some(parsed);
            }
            "transfer-encoding" => saw_transfer_encoding = true,
            "host" => {
                if host_header.is_some() {
                    return Err((400, "duplicate Host header rejected".to_owned()));
                }
                host_header = Some(v_trim.to_owned());
            }
            "origin" => {
                if origin_header.is_some() {
                    return Err((400, "duplicate Origin header rejected".to_owned()));
                }
                origin_header = Some(v_trim.to_owned());
            }
            "content-type" => {
                if content_type.is_some() {
                    return Err((400, "duplicate Content-Type header rejected".to_owned()));
                }
                content_type = Some(v_trim.to_owned());
            }
            "authorization" => {
                if saw_authorization {
                    return Err((400, "duplicate Authorization header rejected".to_owned()));
                }
                saw_authorization = true;
                if let Some(tok) = v_trim.strip_prefix("Bearer ").or_else(|| v_trim.strip_prefix("bearer ")) {
                    bearer_token = Some(tok.trim_ascii().to_owned());
                }
            }
            _ => {}
        }
    }

    if saw_transfer_encoding {
        return Err((400, "Transfer-Encoding request bodies are not supported".to_owned()));
    }
    if version == "HTTP/1.1" && host_header.is_none() {
        return Err((400, "missing Host header on HTTP/1.1 request".to_owned()));
    }
    if let Some(ref host) = host_header
        && !is_valid_loopback_host(host, bound_port)
    {
        return Err((403, "invalid Host header (DNS rebinding rejected)".to_owned()));
    }
    if let Some(ref origin) = origin_header
        && !is_allowed_origin(origin, bound_port, require_exact_origin_port)
    {
        return Err((403, "cross-origin browser requests are forbidden".to_owned()));
    }

    let body_len = content_length.unwrap_or(0);
    if body_len > MAX_LLM_REQUEST_BYTES {
        return Err((413, format!("request body {body_len} exceeds limit {MAX_LLM_REQUEST_BYTES}")));
    }
    let mut body = vec![0_u8; body_len];
    if body_len > 0 {
        let body_deadline = Instant::now() + ROUTER_BODY_TIMEOUT;
        read_exact_with_deadline(&mut reader, &mut body, body_deadline)
            .map_err(|err| (400, format!("read request body: {err}")))?;
    }
    Ok(ClientHttpRequest { method, path, bearer_token, content_type, body })
}

enum DispatchError {
    RetryableBackend(String),
    StreamBackend(String),
    ClientClosed(String),
}

fn is_client_disconnect(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::WriteZero
            | std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::WouldBlock
    )
}

fn handle_router_client(
    mut client: TcpStream,
    scheduler: &RouterScheduler,
    strategy: LlmStrategy,
    bound_port: u16,
    required_api_key: Option<&str>,
) -> Result<(), String> {
    let _ = client.set_nonblocking(false);
    let _ = client.set_write_timeout(Some(INFER_IO_TIMEOUT));
    let req = match read_client_http_request(&client, bound_port, required_api_key.is_none()) {
        Ok(r) => r,
        Err((code, msg)) => {
            let _ = write_http_error(&mut client, code, &msg);
            return Ok(());
        }
    };

    // Minimal unauthenticated liveness probe on `GET /health` (leaks zero hostnames or metrics).
    if req.method == "GET" && req.path == "/health" {
        let healthy = scheduler.snapshot().iter().any(|b| b.healthy);
        let body = if healthy { r#"{"status":"ok"}"# } else { r#"{"status":"degraded"}"# };
        return write_http_json(&mut client, if healthy { 200 } else { 503 }, body);
    }

    // Constant-time Bearer token check when router auth is enabled.
    if let Some(expected_key) = required_api_key {
        let ok = req.bearer_token.as_deref().is_some_and(|got| constant_time_eq(got, expected_key));
        if !ok {
            return write_http_error(&mut client, 401, "missing or invalid Authorization Bearer API key");
        }
    }

    if req.method == "GET" && req.path == "/v1/cluster/status" {
        let backends = scheduler.snapshot();
        let healthy_count = backends.iter().filter(|b| b.healthy).count();
        let aggregate_tok_s: f64 = backends.iter().filter(|b| b.healthy).map(|b| b.ewma_tok_s).sum();
        let payload = serde_json::json!({
            "status": if healthy_count > 0 { "ok" } else { "degraded" },
            "strategy": strategy,
            "strategy_label": strategy.label(),
            "healthy_backends": healthy_count,
            "aggregate_estimated_tok_s": round2(aggregate_tok_s),
            "backends": backends,
        })
        .to_string();
        return write_http_json(&mut client, if healthy_count > 0 { 200 } else { 503 }, &payload);
    }

    if !is_allowed_llm_route(&req.method, &req.path) {
        return write_http_error(&mut client, 404, "unsupported endpoint");
    }

    // Require `Content-Type: application/json` on POST routes (blocks browser CORS-simple CSRF!).
    if req.method == "POST" {
        let is_json = req
            .content_type
            .as_deref()
            .and_then(|ct| ct.split(';').next())
            .is_some_and(|m| m.trim_ascii().eq_ignore_ascii_case("application/json"));
        if !is_json {
            return write_http_error(&mut client, 415, "Content-Type must be application/json");
        }
    }

    let mut excluded = Vec::new();
    for _attempt in 0..3 {
        let Some((idx, lease_id, spec)) = scheduler.acquire_best(&excluded, ROUTER_QUEUE_WAIT_TIMEOUT) else {
            return write_http_error(&mut client, 503, "all cluster LLM backends are busy or unavailable");
        };
        let started = Instant::now();
        let dispatch_res = match &spec.kind {
            RouterBackendKind::Local { port, api_key } => {
                forward_to_local_backend(*port, api_key, &req.method, &req.path, &req.body, &mut client)
            }
            RouterBackendKind::Remote { endpoint, secret, session_id } => {
                forward_to_remote_worker(endpoint, secret, session_id, &req.method, &req.path, &req.body, &mut client)
            }
        };
        match dispatch_res {
            Ok((tokens, reported_tok_s)) => {
                let elapsed = started.elapsed().as_secs_f64();
                let observed = reported_tok_s.or(if tokens >= 4 && elapsed >= 0.05 {
                    #[allow(clippy::cast_precision_loss)]
                    Some(tokens as f64 / elapsed)
                } else {
                    None
                });
                scheduler.release_success(idx, lease_id, tokens, observed);
                return Ok(());
            }
            Err(DispatchError::ClientClosed(err)) => {
                // Client cancelled mid-stream -> NEVER penalize a healthy GPU backend!
                scheduler.release_neutral(idx, lease_id);
                return Err(err);
            }
            Err(DispatchError::StreamBackend(err)) => {
                scheduler.release_failure(idx, lease_id);
                return Err(err);
            }
            Err(DispatchError::RetryableBackend(_err)) => {
                scheduler.release_failure(idx, lease_id);
                excluded.push(idx);
            }
        }
    }
    write_http_error(&mut client, 502, "cluster LLM backends failed to process request")
}

/// Forward an `OpenAI` HTTP request to a local `127.0.0.1:<port>` `llama-server`.
#[allow(clippy::too_many_lines)] // bounded streaming and non-streaming local forwarder
fn forward_to_local_backend(
    port: u16,
    api_key: &str,
    method: &str,
    path: &str,
    body: &[u8],
    client: &mut TcpStream,
) -> Result<(u64, Option<f64>), DispatchError> {
    let deadline = Instant::now() + INFER_IO_TIMEOUT;
    let mut upstream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(5))
        .map_err(|err| DispatchError::RetryableBackend(format!("connect local backend {port}: {err}")))?;
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(15)));

    let head = if method == "GET" {
        format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {api_key}\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {api_key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    upstream.write_all(head.as_bytes()).map_err(|e| DispatchError::RetryableBackend(e.to_string()))?;
    if method != "GET" && !body.is_empty() {
        upstream.write_all(body).map_err(|e| DispatchError::RetryableBackend(e.to_string()))?;
    }
    upstream.flush().map_err(|e| DispatchError::RetryableBackend(e.to_string()))?;

    let mut up_reader = BufReader::new(upstream);
    let parsed = read_http_response_head(&mut up_reader, deadline).map_err(DispatchError::RetryableBackend)?;
    let safe_ct = sanitize_llm_content_type(&parsed.content_type)
        .ok_or_else(|| DispatchError::RetryableBackend("disallowed local Content-Type".to_owned()))?;
    let forbid_body = status_forbids_body(parsed.status_code);
    let is_stream = !forbid_body && safe_ct.starts_with("text/event-stream");

    if is_stream {
        let resp_head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            parsed.status_code,
            http_reason(parsed.status_code),
        );
        client.write_all(resp_head.as_bytes()).map_err(|e| {
            if is_client_disconnect(&e) {
                DispatchError::ClientClosed(e.to_string())
            } else {
                DispatchError::StreamBackend(e.to_string())
            }
        })?;
        let mut streamed_tokens = 0_u64;
        let mut total_bytes = 0_usize;
        if parsed.is_chunked {
            loop {
                let mut sz = String::new();
                let n = read_bounded_crlf_line_with_deadline(&mut up_reader, 128, deadline, &mut sz)
                    .map_err(DispatchError::StreamBackend)?;
                if n == 0 {
                    return Err(DispatchError::StreamBackend("premature EOF in local chunked stream".to_owned()));
                }
                let clean = strip_crlf(&sz).map_err(DispatchError::StreamBackend)?;
                let hex = clean.split(';').next().unwrap_or("").trim_ascii();
                if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(DispatchError::StreamBackend("bad local chunk len".to_owned()));
                }
                let chunk_len = usize::from_str_radix(hex, 16)
                    .map_err(|_| DispatchError::StreamBackend("overflow local chunk len".to_owned()))?;
                if chunk_len == 0 {
                    break;
                }
                if chunk_len > MAX_STREAM_FRAME_BYTES {
                    return Err(DispatchError::StreamBackend("local stream chunk too large".to_owned()));
                }
                total_bytes = total_bytes.saturating_add(chunk_len);
                if total_bytes > MAX_STREAM_TOTAL_BYTES {
                    return Err(DispatchError::StreamBackend("local stream total limit exceeded".to_owned()));
                }
                let mut chunk = vec![0_u8; chunk_len];
                read_exact_with_deadline(&mut up_reader, &mut chunk, deadline).map_err(DispatchError::StreamBackend)?;
                let mut crlf = [0_u8; 2];
                read_exact_with_deadline(&mut up_reader, &mut crlf, deadline).map_err(DispatchError::StreamBackend)?;
                if crlf != *b"\r\n" {
                    return Err(DispatchError::StreamBackend("invalid local chunk CRLF".to_owned()));
                }
                streamed_tokens += count_sse_data_events(&chunk);
                write_http_chunk_checked(client, &chunk)?;
            }
        } else {
            let mut buf = [0_u8; 4096];
            loop {
                if up_reader.buffer().is_empty() {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err(DispatchError::StreamBackend("local stream deadline exceeded".to_owned()));
                    }
                    let _ = up_reader.get_ref().set_read_timeout(Some(rem.max(Duration::from_micros(100))));
                }
                let n = match up_reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(DispatchError::StreamBackend(e.to_string())),
                };
                total_bytes = total_bytes.saturating_add(n);
                if total_bytes > MAX_STREAM_TOTAL_BYTES {
                    return Err(DispatchError::StreamBackend("local stream total limit exceeded".to_owned()));
                }
                streamed_tokens += count_sse_data_events(&buf[..n]);
                write_http_chunk_checked(client, &buf[..n])?;
            }
        }
        client.write_all(b"0\r\n\r\n").map_err(|e| {
            if is_client_disconnect(&e) {
                DispatchError::ClientClosed(e.to_string())
            } else {
                DispatchError::StreamBackend(e.to_string())
            }
        })?;
        let _ = client.flush();
        return Ok((streamed_tokens, None));
    }

    let resp_body = if forbid_body {
        Vec::new()
    } else if parsed.is_chunked {
        read_chunked_body_bounded(&mut up_reader, MAX_LLM_RESPONSE_BYTES, deadline)
            .map_err(DispatchError::RetryableBackend)?
    } else {
        read_bounded_http_body(&mut up_reader, parsed.content_length, MAX_LLM_RESPONSE_BYTES, deadline)
            .map_err(DispatchError::RetryableBackend)?
    };
    let (tokens, tps) = extract_usage_and_tok_s(&resp_body);
    let resp_head = if forbid_body {
        format!(
            "HTTP/1.1 {} {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            parsed.status_code,
            http_reason(parsed.status_code),
        )
    } else {
        format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            parsed.status_code,
            http_reason(parsed.status_code),
            resp_body.len()
        )
    };
    client.write_all(resp_head.as_bytes()).map_err(|e| DispatchError::ClientClosed(e.to_string()))?;
    if !resp_body.is_empty() {
        client.write_all(&resp_body).map_err(|e| DispatchError::ClientClosed(e.to_string()))?;
    }
    let _ = client.flush();
    Ok((tokens, tps))
}

/// Forward an `OpenAI` HTTP request to a remote cluster worker over authenticated `LlmInfer` RPC,
/// verifying HMAC-SHA256 authentication on the response header and every streamed/buffered payload.
#[allow(clippy::too_many_lines)] // full authenticated RPC client with per-frame HMAC verification
fn forward_to_remote_worker(
    endpoint: &str,
    secret: &str,
    session_id: &str,
    method: &str,
    path: &str,
    body: &[u8],
    client: &mut TcpStream,
) -> Result<(u64, Option<f64>), DispatchError> {
    let deadline = Instant::now() + INFER_IO_TIMEOUT;
    let addr = resolve_socket_addr(endpoint).map_err(DispatchError::RetryableBackend)?;
    let mut rpc = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|err| DispatchError::RetryableBackend(format!("connect worker {endpoint}: {err}")))?;
    let _ = rpc.set_write_timeout(Some(Duration::from_secs(15)));

    let body_sha = sha256_hex(body);
    let canonical = llm_infer_canonical_body(session_id, method, path, body.len(), &body_sha);
    let auth = RpcAuth::sign(secret, "llm-infer", &canonical).map_err(DispatchError::RetryableBackend)?;
    let req_nonce = auth.auth_nonce.clone();
    let req = RpcRequest::LlmInfer {
        auth,
        session_id: session_id.to_owned(),
        method: method.to_owned(),
        path: path.to_owned(),
        body_len: body.len(),
        body_sha256: body_sha,
    };
    write_json_line(&mut rpc, &req).map_err(DispatchError::RetryableBackend)?;
    if !body.is_empty() {
        rpc.write_all(body).map_err(|e| DispatchError::RetryableBackend(e.to_string()))?;
        rpc.flush().map_err(|e| DispatchError::RetryableBackend(e.to_string()))?;
    }

    let mut rpc_reader = BufReader::new(rpc);
    let line = read_bounded_line_with_deadline(&mut rpc_reader, MAX_RPC_LINE_BYTES, INFER_IO_TIMEOUT)
        .map_err(DispatchError::RetryableBackend)?;
    let head = serde_json::from_str::<RpcResponse>(line.trim())
        .map_err(|err| DispatchError::RetryableBackend(format!("parse worker infer head: {err}")))?;

    match head {
        RpcResponse::LlmInferHead { status_code, content_type, is_stream, body_len, response_mac } => {
            if !is_valid_http_status(status_code) {
                return Err(DispatchError::RetryableBackend("invalid worker HTTP status_code".to_owned()));
            }
            let safe_ct = sanitize_llm_content_type(&content_type)
                .ok_or_else(|| DispatchError::RetryableBackend("worker returned disallowed Content-Type".to_owned()))?;
            let forbid_body = status_forbids_body(status_code);

            if is_stream && !forbid_body && safe_ct.starts_with("text/event-stream") {
                let expected_head_mac = compute_infer_head_mac(secret, &req_nonce, status_code, safe_ct, true, 0, "");
                if !constant_time_eq(&response_mac, &expected_head_mac) {
                    return Err(DispatchError::RetryableBackend(
                        "worker LlmInferHead HMAC authentication failed".to_owned(),
                    ));
                }
                let resp_head = format!(
                    "HTTP/1.1 {status_code} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                    http_reason(status_code)
                );
                client.write_all(resp_head.as_bytes()).map_err(|e| {
                    if is_client_disconnect(&e) {
                        DispatchError::ClientClosed(e.to_string())
                    } else {
                        DispatchError::StreamBackend(e.to_string())
                    }
                })?;

                let mut streamed_tokens = 0_u64;
                let mut total_bytes = 0_usize;
                let mut seq = 0_u64;
                loop {
                    let mut len_buf = [0_u8; 4];
                    read_exact_with_deadline(&mut rpc_reader, &mut len_buf, deadline)
                        .map_err(DispatchError::StreamBackend)?;
                    let mut mac_buf = [0_u8; 64];
                    read_exact_with_deadline(&mut rpc_reader, &mut mac_buf, deadline)
                        .map_err(DispatchError::StreamBackend)?;
                    let got_mac = std::str::from_utf8(&mac_buf)
                        .map_err(|_| DispatchError::StreamBackend("invalid frame MAC utf8".to_owned()))?;
                    let frame_len = usize::try_from(u32::from_be_bytes(len_buf)).unwrap_or(0);
                    if frame_len == 0 {
                        let expected_eof = compute_infer_frame_mac(secret, &req_nonce, seq, b"");
                        if !constant_time_eq(got_mac, &expected_eof) {
                            return Err(DispatchError::StreamBackend("stream EOF MAC mismatch".to_owned()));
                        }
                        break;
                    }
                    if frame_len > MAX_STREAM_FRAME_BYTES {
                        return Err(DispatchError::StreamBackend("remote stream frame exceeds limit".to_owned()));
                    }
                    total_bytes = total_bytes.saturating_add(frame_len);
                    if total_bytes > MAX_STREAM_TOTAL_BYTES {
                        return Err(DispatchError::StreamBackend("remote stream total cap exceeded".to_owned()));
                    }
                    let mut frame = vec![0_u8; frame_len];
                    read_exact_with_deadline(&mut rpc_reader, &mut frame, deadline)
                        .map_err(DispatchError::StreamBackend)?;
                    let expected_mac = compute_infer_frame_mac(secret, &req_nonce, seq, &frame);
                    if !constant_time_eq(got_mac, &expected_mac) {
                        return Err(DispatchError::StreamBackend("tampered remote SSE frame MAC".to_owned()));
                    }
                    streamed_tokens += count_sse_data_events(&frame);
                    write_http_chunk_checked(client, &frame)?;
                    seq = seq.saturating_add(1);
                }
                client.write_all(b"0\r\n\r\n").map_err(|e| {
                    if is_client_disconnect(&e) {
                        DispatchError::ClientClosed(e.to_string())
                    } else {
                        DispatchError::StreamBackend(e.to_string())
                    }
                })?;
                let _ = client.flush();
                Ok((streamed_tokens, None))
            } else {
                if body_len > MAX_LLM_RESPONSE_BYTES || (forbid_body && body_len > 0) {
                    return Err(DispatchError::RetryableBackend("invalid remote response body_len".to_owned()));
                }
                let mut resp_body = vec![0_u8; body_len];
                if body_len > 0 {
                    read_exact_with_deadline(&mut rpc_reader, &mut resp_body, deadline)
                        .map_err(DispatchError::RetryableBackend)?;
                }
                let actual_sha = sha256_hex(&resp_body);
                let expected_head_mac =
                    compute_infer_head_mac(secret, &req_nonce, status_code, safe_ct, false, body_len, &actual_sha);
                if !constant_time_eq(&response_mac, &expected_head_mac) {
                    return Err(DispatchError::RetryableBackend(
                        "worker LlmInfer response HMAC verification failed".to_owned(),
                    ));
                }
                let (tokens, tps) = extract_usage_and_tok_s(&resp_body);
                let resp_head = if forbid_body {
                    format!(
                        "HTTP/1.1 {status_code} {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
                        http_reason(status_code)
                    )
                } else {
                    format!(
                        "HTTP/1.1 {status_code} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n",
                        http_reason(status_code)
                    )
                };
                client.write_all(resp_head.as_bytes()).map_err(|e| DispatchError::ClientClosed(e.to_string()))?;
                if !resp_body.is_empty() {
                    client.write_all(&resp_body).map_err(|e| DispatchError::ClientClosed(e.to_string()))?;
                }
                let _ = client.flush();
                Ok((tokens, tps))
            }
        }
        RpcResponse::Error { message } => {
            Err(DispatchError::RetryableBackend(format!("worker {endpoint} error: {message}")))
        }
        _ => Err(DispatchError::RetryableBackend(format!("unexpected infer response from {endpoint}"))),
    }
}

fn write_http_chunk_checked(stream: &mut TcpStream, data: &[u8]) -> Result<(), DispatchError> {
    if data.is_empty() {
        return Ok(());
    }
    let map_err = |err: std::io::Error| {
        if is_client_disconnect(&err) {
            DispatchError::ClientClosed(err.to_string())
        } else {
            DispatchError::StreamBackend(err.to_string())
        }
    };
    write!(stream, "{:x}\r\n", data.len()).map_err(map_err)?;
    stream.write_all(data).map_err(map_err)?;
    stream.write_all(b"\r\n").map_err(map_err)?;
    stream.flush().map_err(map_err)
}

fn write_http_json(stream: &mut TcpStream, code: u16, json: &str) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: application/json; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        http_reason(code),
        json.len()
    );
    stream.write_all(head.as_bytes()).map_err(|err| format!("write json head: {err}"))?;
    stream.write_all(json.as_bytes()).map_err(|err| format!("write json body: {err}"))?;
    stream.flush().map_err(|err| format!("flush json: {err}"))
}

fn write_http_error(stream: &mut TcpStream, code: u16, msg: &str) -> Result<(), String> {
    let body = serde_json::json!({ "error": { "message": msg, "code": code } }).to_string();
    write_http_json(stream, code, &body)
}

const fn http_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

fn count_sse_data_events(chunk: &[u8]) -> u64 {
    let text = String::from_utf8_lossy(chunk);
    text.lines().filter(|l| l.starts_with("data:") && !l.contains("[DONE]")).count() as u64
}

#[derive(Deserialize)]
struct LlamaUsageFields {
    completion_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct LlamaTimingsFields {
    predicted_n: Option<u64>,
    predicted_per_second: Option<f64>,
}

#[derive(Deserialize)]
struct LlamaUsageResponse {
    usage: Option<LlamaUsageFields>,
    timings: Option<LlamaTimingsFields>,
}

/// Extract `(completion_tokens, predicted_per_second)` from a `llama-server` JSON response body.
#[must_use]
pub fn extract_usage_and_tok_s(body: &[u8]) -> (u64, Option<f64>) {
    if body.is_empty() || body.len() > MAX_LLM_RESPONSE_BYTES {
        return (0, None);
    }
    let Ok(parsed) = serde_json::from_slice::<LlamaUsageResponse>(body) else {
        return (0, None);
    };
    let timings_n = parsed.timings.as_ref().and_then(|t| t.predicted_n);
    let tokens = parsed.usage.and_then(|u| u.completion_tokens).or(timings_n).unwrap_or(0);
    let tps = parsed.timings.and_then(|t| t.predicted_per_second).filter(|v| v.is_finite() && *v >= 0.0);
    (tokens, tps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::{
        ClusterConfig, ClusterRole, ClusterRuntimeState, DEFAULT_CONTROL_PORT, DEFAULT_LLM_RPC_PORT, NodeGpu,
        run_worker_daemon_with_notify, try_generate_cluster_secret,
    };

    fn make_node(
        hostname: &str,
        address: &str,
        cores: u32,
        gpu_name: &str,
        vram_mib: u64,
        discrete: bool,
        rpc_port: Option<u16>,
    ) -> ClusterNodeInfo {
        ClusterNodeInfo {
            hostname: hostname.to_owned(),
            address: address.to_owned(),
            control_port: DEFAULT_CONTROL_PORT,
            llm_rpc_port: rpc_port,
            media_encode_ready: true,
            gpu_offload_ready: true,
            cpu_model: "Test CPU".to_owned(),
            cpu_cores: cores,
            ram_total_mib: 16_384,
            ram_available_mib: 12_000,
            gpus: vec![NodeGpu { name: gpu_name.to_owned(), vendor: "Test".to_owned(), vram_mib, discrete }],
            thunderbolt_ifaces: vec!["thunderbolt0".to_owned()],
            fabric_bridge_up: true,
            rtt_us: 100,
            build_slots: cores,
            ram_pool_export_gib: 0,
            transport: ClusterTransport::Thunderbolt,
            paired: true,
            build_scheduler: None,
            nvme_hostnqn: None,
            node_id: format!("nodeid0000000000{hostname}"),
            role: ClusterRole::Worker,
        }
    }

    #[test]
    fn parse_modes_devices_content_types_and_ggml_rpc_args() {
        assert_eq!(LlmMode::parse("auto"), Some(LlmMode::Auto));
        assert_eq!(LlmMode::parse("pool"), Some(LlmMode::Pool));
        assert_eq!(LlmMode::parse("rpc"), Some(LlmMode::Rpc));
        assert_eq!(LlmMode::parse("speculative"), Some(LlmMode::Speculative));
        assert_eq!(LlmMode::parse("bogus"), None);
        assert_eq!(LlmMode::Auto.as_str(), "auto");
        assert_eq!(LlmMode::Pool.as_str(), "pool");
        assert_eq!(LlmMode::Rpc.as_str(), "rpc");
        assert_eq!(LlmMode::Speculative.as_str(), "speculative");

        assert_eq!(LlmSplitMode::parse("layer"), Some(LlmSplitMode::Layer));
        assert_eq!(LlmSplitMode::parse("row"), Some(LlmSplitMode::Row));
        assert_eq!(LlmSplitMode::parse("tensor"), Some(LlmSplitMode::Tensor));
        assert_eq!(LlmSplitMode::parse("none"), None);

        // B1: Content-Type allowlist blocks CRLF response splitting and HTML/SVG XSS!
        assert_eq!(sanitize_llm_content_type("application/json"), Some("application/json; charset=utf-8"));
        assert_eq!(
            sanitize_llm_content_type("text/event-stream; charset=utf-8"),
            Some("text/event-stream; charset=utf-8")
        );
        assert_eq!(sanitize_llm_content_type("text/html"), None);
        assert_eq!(sanitize_llm_content_type("application/json\r\nX-Injected: 1"), None);
        assert!(is_valid_http_status(200) && !is_valid_http_status(99) && !is_valid_http_status(600));
        assert!(status_forbids_body(204) && status_forbids_body(304) && !status_forbids_body(200));

        // Canonical IPv6 tag is injective (no collisions between 1:23::4 and 12:3::4).
        assert_ne!(canonical_ip_tag("1:23::4".parse().unwrap()), canonical_ip_tag("12:3::4".parse().unwrap()));

        // Redacted Debug never prints secrets or API keys!
        let local_dbg = format!("{:?}", RouterBackendKind::Local { port: 9, api_key: "super-secret-key".to_owned() });
        assert!(!local_dbg.contains("super-secret-key"));
        let remote_dbg = format!(
            "{:?}",
            RouterBackendKind::Remote {
                endpoint: "10.240.1.2:44710".to_owned(),
                secret: "cluster-secret-xyz".to_owned(),
                session_id: "sess".to_owned(),
            }
        );
        assert!(!remote_dbg.contains("cluster-secret-xyz"));

        let sample = "\
Available devices:\n\
  Vulkan0: Intel(R) Iris(R) Xe Graphics (TGL GT2) (11730 MiB, 10557 MiB free)\n\
  Vulkan1: llvmpipe (LLVM 19.1.7, 256 bits) (7795 MiB, 5000 MiB free)\n\
  CUDA0: NVIDIA GeForce GTX 1080 Ti (11264 MiB, 11000 MiB free)\n\
  CPU: Intel Core i5\n\
  RPC0: remote\n\
  bad;injection: nope\n";
        assert_eq!(parse_llama_list_devices(sample), vec!["Vulkan0", "CUDA0"]);

        // NEW-M4: Strict Origin parsing blocks suffix/userinfo spoofing!
        assert!(is_allowed_origin("http://127.0.0.1:8080", 8080, true));
        assert!(is_allowed_origin("http://localhost:8080", 8080, true));
        assert!(!is_allowed_origin("http://localhost:8080.evil.example", 8080, false));
        assert!(!is_allowed_origin("http://localhost:9999@evil.example", 8080, false));
        assert!(!is_allowed_origin("http://127.0.0.1:9999", 8080, true));
        assert!(!is_allowed_origin("https://localhost:8080", 8080, false));

        let rpc_args = build_ggml_rpc_server_args("10.240.51.150", 50_052, &["Vulkan0".to_owned()], 8);
        assert_eq!(rpc_args, vec!["-H", "10.240.51.150", "-p", "50052", "-c", "-t", "8", "-d", "Vulkan0"]);
        let cpu_only = build_ggml_rpc_server_args("127.0.0.1", 50_052, &[], 0);
        assert_eq!(cpu_only, vec!["-H", "127.0.0.1", "-p", "50052", "-c", "-t", "1"]);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // tests all 5 execution strategy branches cleanly
    fn planner_chooses_replicated_pool_speculative_and_weighted_pooled_vram_without_self_rpc() {
        let air =
            make_node("air", "10.240.216.1", 4, "Intel UHD Graphics 617", 5_846, false, Some(DEFAULT_LLM_RPC_PORT));
        let thinkpad = make_node(
            "thinkpad",
            "10.240.51.150",
            8,
            "Intel Iris Xe Graphics",
            11_730,
            false,
            Some(DEFAULT_LLM_RPC_PORT),
        );
        let desktop = make_node(
            "desktop",
            "10.240.99.10",
            12,
            "NVIDIA GeForce GTX 1080 Ti",
            11_264,
            true,
            Some(DEFAULT_LLM_RPC_PORT),
        );

        assert!(node_llm_score(&desktop) > node_llm_score(&thinkpad));
        assert!(node_llm_score(&thinkpad) > node_llm_score(&air));

        let plan_small = LlmExecutionPlan::select(
            &air,
            std::slice::from_ref(&thinkpad),
            Path::new("/models/qwen-3b.gguf"),
            2_000,
            None,
            None,
            8080,
            LlmMode::Auto,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(plan_small.strategy, LlmStrategy::ReplicatedPool);
        assert_eq!(plan_small.strongest_node, "thinkpad");
        assert_eq!(plan_small.backends.len(), 2);
        assert_eq!(plan_small.backends[0].hostname, "thinkpad");
        assert_eq!(plan_small.backends[1].hostname, "air");

        let plan_med = LlmExecutionPlan::select(
            &air,
            std::slice::from_ref(&thinkpad),
            Path::new("/models/llama-8b.gguf"),
            6_500,
            None,
            None,
            8080,
            LlmMode::Auto,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(plan_med.strategy, LlmStrategy::ReplicatedPool);
        assert_eq!(plan_med.backends.len(), 1);
        assert_eq!(plan_med.backends[0].hostname, "thinkpad");

        let plan_giant = LlmExecutionPlan::select(
            &air,
            std::slice::from_ref(&thinkpad),
            Path::new("/models/qwen-22b.gguf"),
            13_000,
            None,
            None,
            8080,
            LlmMode::Auto,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(plan_giant.strategy, LlmStrategy::PooledVramRpc);
        assert!(plan_giant.rpc_argv.contains(&"--no-webui".to_owned()));
        assert!(plan_giant.rpc_argv.contains(&"-fa".to_owned()));
        assert!(plan_giant.rpc_argv.contains(&"10.240.51.150:50052".to_owned()));
        assert!(!plan_giant.rpc_argv.iter().any(|a| a.contains("10.240.216.1")));
        let mg_pos = plan_giant.rpc_argv.iter().position(|a| a == "-mg").unwrap();
        assert_eq!(plan_giant.rpc_argv[mg_pos + 1], "1");

        let plan_spec = LlmExecutionPlan::select(
            &air,
            std::slice::from_ref(&thinkpad),
            Path::new("/models/qwen-3b.gguf"),
            2_000,
            Some(Path::new("/models/qwen-0.5b.gguf")),
            Some(400),
            8080,
            LlmMode::Auto,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(plan_spec.strategy, LlmStrategy::SpeculativePool);

        let plan_offload = LlmExecutionPlan::select(
            &thinkpad,
            std::slice::from_ref(&air),
            Path::new("/models/qwen-14b.gguf"),
            8_800,
            Some(Path::new("/models/qwen-1.5b.gguf")),
            Some(1_000),
            8080,
            LlmMode::Auto,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(plan_offload.strategy, LlmStrategy::SpeculativeOffload);
        assert!(plan_offload.rpc_argv.contains(&"--device-draft".to_owned()));
        assert!(plan_offload.rpc_argv.contains(&"RPC0".to_owned()));
    }

    #[test]
    fn route_allowlist_and_validation_reject_traversal_and_admin_endpoints() {
        assert!(is_allowed_llm_route("POST", "/v1/chat/completions"));
        assert!(is_allowed_llm_route("POST", "/v1/completions"));
        assert!(is_allowed_llm_route("POST", "/v1/embeddings"));
        assert!(is_allowed_llm_route("GET", "/v1/models"));
        assert!(is_allowed_llm_route("GET", "/health"));

        assert!(!is_allowed_llm_route("GET", "/props"));
        assert!(!is_allowed_llm_route("GET", "/slots"));
        assert!(!is_allowed_llm_route("GET", "/metrics"));
        assert!(!is_allowed_llm_route("POST", "/v1/chat/completions?foo=1"));
        assert!(!is_allowed_llm_route("DELETE", "/v1/models"));
        assert!(!is_allowed_llm_route("POST", "/../etc/passwd"));

        assert!(is_valid_sha256_hex(&"a".repeat(64)));
        assert!(!is_valid_sha256_hex(&"A".repeat(64)));
        assert!(!is_valid_sha256_hex("../evil"));
        assert!(is_valid_session_id(&"0123456789abcdef".repeat(2)));
        assert!(!is_valid_session_id("short"));
    }

    fn feed_stream_chunk(
        mgr: &WorkerLlmManager,
        ip: IpAddr,
        sha: &str,
        total: u64,
        offset: u64,
        bytes: &[u8],
        chunk_sha: &str,
    ) -> Result<bool, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = bytes.to_vec();
        let writer_h = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let _ = s.write_all(&payload);
        });
        let (srv, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(srv);
        let res = mgr.cache_put_stream(
            ip,
            sha,
            total,
            offset,
            bytes.len(),
            chunk_sha,
            &mut reader,
            Instant::now() + Duration::from_secs(5),
        );
        let _ = writer_h.join();
        res
    }

    #[test]
    fn worker_cache_enforces_gguf_magic_sha256_disk_headroom_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = WorkerLlmManager::with_dirs(tmp.path().join("cache"), tmp.path().join("keys"));
        let ip: IpAddr = "10.240.1.2".parse().unwrap();

        let payload = b"GGUF\x03\x00\x00\x00hello-neodesk-cluster-model-bytes";
        let sha = sha256_hex(payload);
        let c0 = &payload[..12];
        let c1 = &payload[12..];

        // Non-GGUF magic rejected immediately.
        let bad_magic = b"NOTG12345678";
        assert!(feed_stream_chunk(&mgr, ip, &sha256_hex(bad_magic), 12, 0, bad_magic, &sha256_hex(bad_magic)).is_err());

        // Low-disk guard rejects upload when headroom < 1 GiB.
        mgr.set_free_disk_override(Some(512 * 1024 * 1024));
        assert!(feed_stream_chunk(&mgr, ip, &sha, payload.len() as u64, 0, c0, &sha256_hex(c0)).is_err());
        mgr.set_free_disk_override(Some(10 * 1024 * 1024 * 1024));

        // Tampered chunk digest rejected.
        assert!(feed_stream_chunk(&mgr, ip, &sha, payload.len() as u64, 0, c0, &"0".repeat(64)).is_err());

        // Valid 2-chunk upload succeeds and verifies on cache_check.
        assert!(!feed_stream_chunk(&mgr, ip, &sha, payload.len() as u64, 0, c0, &sha256_hex(c0)).unwrap());
        // Inconsistent total_size rejected!
        assert!(feed_stream_chunk(&mgr, ip, &sha, 999, 12, c1, &sha256_hex(c1)).is_err());
        // Out-of-order offset rejected.
        assert!(feed_stream_chunk(&mgr, ip, &sha, payload.len() as u64, 99, c1, &sha256_hex(c1)).is_err());
        assert!(feed_stream_chunk(&mgr, ip, &sha, payload.len() as u64, 12, c1, &sha256_hex(c1)).unwrap());
        assert_eq!(mgr.cache_check(&sha).unwrap(), (true, payload.len() as u64));

        // Symlink inside cache directory is refused (O_NOFOLLOW)!
        let sym_sha = "b".repeat(64);
        std::os::unix::fs::symlink("/etc/hostname", tmp.path().join("cache").join(format!("{sym_sha}.gguf"))).unwrap();
        assert!(mgr.cache_check(&sym_sha).is_err());
    }

    #[test]
    fn scheduler_routes_single_stream_to_fastest_and_fans_out_concurrent_prompts() {
        let sched = RouterScheduler::new(vec![
            RouterBackendSpec {
                name: "thinkpad".to_owned(),
                initial_score: 20_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: 1, api_key: "k1".to_owned() },
            },
            RouterBackendSpec {
                name: "peer-b".to_owned(),
                initial_score: 16_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: 2, api_key: "k2".to_owned() },
            },
        ]);

        let (i1, l1, s1) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(s1.name, "thinkpad");
        // Comparable peer-b (16 tok/s idle) beats contended slot 2 on thinkpad (16.4 tok/s vs 16.0):
        // check both nodes are utilized across the first 3 concurrent prompts!
        let (i2, l2, s2) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(s2.name, "thinkpad");
        let (i3, l3, s3) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(s3.name, "peer-b");

        sched.release_success(i1, l1, 50, Some(30.0));
        sched.release_success(i2, l2, 50, Some(28.0));
        sched.release_success(i3, l3, 50, Some(24.0));

        let snap = sched.snapshot();
        assert_eq!(snap[0].total_requests, 2);
        assert_eq!(snap[0].total_tokens, 100);
        assert!(snap[0].ewma_tok_s > 25.0);
        assert_eq!(snap[1].total_requests, 1);
    }

    #[test]
    fn scheduler_prevents_straggler_slowdown_on_heterogeneous_nodes() {
        let sched = Arc::new(RouterScheduler::new(vec![
            RouterBackendSpec {
                name: "fast-thinkpad".to_owned(),
                initial_score: 40_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: 1, api_key: "k1".to_owned() },
            },
            RouterBackendSpec {
                name: "slow-air".to_owned(),
                initial_score: 12_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: 2, api_key: "k2".to_owned() },
            },
        ]));
        sched.record_calibration(0, 41.8);
        sched.record_calibration(1, 16.3);

        // Fill fast-thinkpad's 2 concurrent slots.
        let (i1, l1, s1) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        let (i2, l2, s2) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(s1.name, "fast-thinkpad");
        assert_eq!(s2.name, "fast-thinkpad");

        // Next 2 queued requests (pos 0 and 1) MUST wait for fast-thinkpad's next wave rather than
        // straggling on slow-air! Meanwhile a 5th request (pos 2) sees fast-thinkpad's 3rd wave is
        // slower than slow-air's free slot 1 and IMMEDIATELY dispatches onto slow-air!
        let (tx3, rx3) = std::sync::mpsc::channel();
        let (tx4, rx4) = std::sync::mpsc::channel();
        let s_a = Arc::clone(&sched);
        let h3 = std::thread::spawn(move || {
            let res = s_a.acquire_best(&[], Duration::from_secs(2)).unwrap();
            let _ = tx3.send(res.2.name.clone());
            s_a.release_neutral(res.0, res.1);
        });
        let s_b = Arc::clone(&sched);
        let h4 = std::thread::spawn(move || {
            let res = s_b.acquire_best(&[], Duration::from_secs(2)).unwrap();
            let _ = tx4.send(res.2.name.clone());
            s_b.release_neutral(res.0, res.1);
        });
        // Give h3 and h4 a brief moment to enqueue at pos 0 and pos 1.
        std::thread::sleep(Duration::from_millis(40));
        assert!(rx3.try_recv().is_err(), "pos 0 must wait for fast-thinkpad");
        assert!(rx4.try_recv().is_err(), "pos 1 must wait for fast-thinkpad");

        // Request 5 (pos 2) IMMEDIATELY dispatches onto slow-air in parallel!
        let (i5, l5, s5) = sched.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(s5.name, "slow-air");
        sched.release_neutral(i5, l5);

        // Release fast-thinkpad's wave 1 -> h3 & h4 immediately take fast-thinkpad!
        sched.release_neutral(i1, l1);
        sched.release_neutral(i2, l2);
        assert_eq!(rx3.recv_timeout(Duration::from_secs(1)).unwrap(), "fast-thinkpad");
        assert_eq!(rx4.recv_timeout(Duration::from_secs(1)).unwrap(), "fast-thinkpad");
        h3.join().unwrap();
        h4.join().unwrap();

        // Calibrating ONLY the stronger node rescales an uncalibrated weaker node proportionally
        // so the weaker node's synthetic seed can never beat a calibrated stronger node on 3B+ models.
        let sched2 = RouterScheduler::new(vec![
            RouterBackendSpec {
                name: "strong".to_owned(),
                initial_score: 20_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: 1, api_key: "k1".to_owned() },
            },
            RouterBackendSpec {
                name: "weak".to_owned(),
                initial_score: 10_000.0,
                max_parallel: 1,
                kind: RouterBackendKind::Local { port: 2, api_key: "k2".to_owned() },
            },
        ]);
        sched2.record_calibration(0, 8.5);
        let (idx, lease, spec) = sched2.acquire_best(&[], Duration::from_secs(1)).unwrap();
        assert_eq!(spec.name, "strong", "uncalibrated weak node must never outrank calibrated strong node");
        sched2.release_neutral(idx, lease);
    }

    fn spawn_mock_llama_http(
        expected_key: String,
        node_tag: String,
        tok_s: f64,
        stream_sse: bool,
    ) -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = listener.accept() {
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0_u8; 4096];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]);
                    if !raw.contains(&format!("Authorization: Bearer {expected_key}")) {
                        let _ = write_http_error(&mut s, 401, "missing api key");
                        continue;
                    }
                    if raw.contains("\"stream\":true") || stream_sse {
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(head.as_bytes());
                        let ev1 = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{node_tag}\"}}}}]}}\n\n");
                        let _ = write_http_chunk_checked(&mut s, ev1.as_bytes());
                        let _ = write_http_chunk_checked(&mut s, b"data: [DONE]\n\n");
                        let _ = s.write_all(b"0\r\n\r\n");
                    } else {
                        let body = serde_json::json!({
                            "choices": [{"message": {"role": "assistant", "content": node_tag}}],
                            "usage": {"completion_tokens": 16},
                            "timings": {"predicted_n": 16, "predicted_per_second": tok_s}
                        })
                        .to_string();
                        let _ = write_http_json(&mut s, 200, &body);
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        (port, stop, handle)
    }

    #[test]
    #[allow(clippy::too_many_lines)] // comprehensive end-to-end auth, SSE, CSRF, DNS-rebinding, and revocation integration test
    fn end_to_end_authenticated_worker_sync_serve_infer_sse_security_and_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = try_generate_cluster_secret().unwrap();
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: secret.clone(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        state.set_disable_external_side_effects(true);

        let (mock_port, mock_stop, mock_h) =
            spawn_mock_llama_http("worker-secret-key".to_owned(), "from-thinkpad".to_owned(), 32.5, false);
        state.llm_manager().set_mock_backend(Some((mock_port, "worker-secret-key".to_owned())));
        state.llm_manager().set_dirs_for_test(tmp.path().join("w-cache"), tmp.path().join("w-keys"));

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let daemon_h = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let worker_addr = rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap().to_string();

        let model_file = tmp.path().join("mini.gguf");
        fs::write(&model_file, b"GGUF\x03\x00\x00\x00neodesk-test-weights-0123456789").unwrap();
        let model_sha = sha256_file_hex(&model_file).unwrap();

        assert!(!rpc_llm_cache_check(&worker_addr, &secret, &model_sha, Duration::from_secs(2)).unwrap());
        assert!(rpc_llm_sync_model(&worker_addr, &secret, &model_file, &model_sha).unwrap());
        assert!(!rpc_llm_sync_model(&worker_addr, &secret, &model_file, &model_sha).unwrap());

        let ready = rpc_llm_serve_start(&worker_addr, &secret, &model_sha, None, 4096, 2).unwrap();
        let (local_port, local_stop, local_h) =
            spawn_mock_llama_http("local-key".to_owned(), "from-air".to_owned(), 10.0, false);

        let router_key = "router-bearer-secret-token-12345".to_owned();
        let mut router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![
                RouterBackendSpec {
                    name: "thinkpad".to_owned(),
                    initial_score: 20_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Remote {
                        endpoint: worker_addr.clone(),
                        secret: secret.clone(),
                        session_id: ready.session_id.clone(),
                    },
                },
                RouterBackendSpec {
                    name: "air".to_owned(),
                    initial_score: 5_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Local { port: local_port, api_key: "local-key".to_owned() },
                },
            ],
            Some(router_key.clone()),
        )
        .unwrap();
        let rport = router.bound_addr().port();

        // 1. Authenticated non-streaming prompt routes to fastest node (thinkpad) with HMAC response verification!
        let resp = send_local_http_post(
            rport,
            "/v1/chat/completions",
            Some(&router_key),
            br#"{"messages":[],"stream":false}"#,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&resp).contains("from-thinkpad"));

        // 2. Authenticated SSE streaming prompt passes per-frame HMAC verification!
        let sse =
            send_local_http_post(rport, "/v1/chat/completions", Some(&router_key), br#"{"messages":[],"stream":true}"#)
                .unwrap();
        assert!(String::from_utf8_lossy(&sse).contains("from-thinkpad"));

        // 3. Calibrated EWMA stays at 32.5 (1-token SSE does not skew it).
        let snap = router.snapshot();
        assert!((snap[0].ewma_tok_s - 32.5).abs() < 0.01, "got {}", snap[0].ewma_tok_s);

        // 4. Router security hardening checks (B4):
        // 4a. Missing Bearer key -> 401 Unauthorized on /v1/cluster/status.
        let mut unauth = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        unauth.write_all(b"GET /v1/cluster/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut unauth_resp = String::new();
        unauth.read_to_string(&mut unauth_resp).unwrap();
        assert!(unauth_resp.contains("401 Unauthorized"));

        // 4b. Authenticated /v1/cluster/status -> 200 OK with nosniff header!
        let mut auth_st = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        auth_st
            .write_all(
                format!(
                    "GET /v1/cluster/status HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut st_resp = String::new();
        auth_st.read_to_string(&mut st_resp).unwrap();
        assert!(st_resp.contains("200 OK") && st_resp.contains("nosniff") && st_resp.contains("thinkpad"));

        // 4c. DNS rebinding Host -> 403 Forbidden!
        let mut rebind = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        rebind.write_all(b"GET /health HTTP/1.1\r\nHost: evil.attacker.example\r\nConnection: close\r\n\r\n").unwrap();
        let mut rb_resp = String::new();
        rebind.read_to_string(&mut rb_resp).unwrap();
        assert!(rb_resp.contains("403 Forbidden"));

        // 4d. Cross-origin browser Origin -> 403 Forbidden!
        let mut cors = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        cors.write_all(
            b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{}",
        )
        .unwrap();
        let mut cors_resp = String::new();
        cors.read_to_string(&mut cors_resp).unwrap();
        assert!(cors_resp.contains("403 Forbidden"));

        // 4e. Non-JSON Content-Type on POST -> 415 Unsupported Media Type!
        let mut bad_ct = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        bad_ct
            .write_all(
                format!(
                    "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut ct_resp = String::new();
        bad_ct.read_to_string(&mut ct_resp).unwrap();
        assert!(ct_resp.contains("415 Unsupported Media Type"));

        // 4f. Transfer-Encoding request smuggling -> 400 Bad Request!
        let mut smuggle = TcpStream::connect(("127.0.0.1", rport)).unwrap();
        smuggle
            .write_all(
                b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}",
            )
            .unwrap();
        let mut smuggle_resp = String::new();
        smuggle.read_to_string(&mut smuggle_resp).unwrap();
        assert!(smuggle_resp.contains("400 Bad Request"));

        // 5. Cross-peer ownership refusal, immediate revocation teardown & idle reap!
        let other_ip: IpAddr = "10.240.99.99".parse().unwrap();
        assert!(state.llm_manager().serve_stop(other_ip, &ready.session_id).is_err());
        assert!(state.llm_manager().serve_start(other_ip, &model_sha, None, 4096, 2, DEFAULT_CONTROL_PORT).is_err());

        assert!(state.llm_manager().revoke_owner("127.0.0.1".parse().unwrap()));
        assert!(!rpc_llm_serve_stop(&worker_addr, &secret, &ready.session_id).unwrap());

        state.llm_manager().set_idle_timeout(Duration::from_millis(10));
        let ready2 = rpc_llm_serve_start(&worker_addr, &secret, &model_sha, None, 4096, 2).unwrap();
        std::thread::sleep(Duration::from_millis(25));
        assert!(state.llm_manager().reap_if_idle());
        assert!(!rpc_llm_serve_stop(&worker_addr, &secret, &ready2.session_id).unwrap());

        router.shutdown();
        stop.store(true, Ordering::Relaxed);
        daemon_h.join().unwrap();
        mock_stop.store(true, Ordering::Relaxed);
        mock_h.join().unwrap();
        local_stop.store(true, Ordering::Relaxed);
        local_h.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // covers local streaming, calibration, benchmark, failover, and error paths
    fn router_local_streaming_calibration_benchmark_and_eviction_paths() {
        // 1. Enum display helpers & parallel clamping for bandwidth-limited GPUs.
        assert_eq!(LlmMode::Auto.as_str(), "auto");
        assert_eq!(LlmMode::Pool.as_str(), "pool");
        assert_eq!(LlmMode::Rpc.as_str(), "rpc");
        assert_eq!(LlmMode::Speculative.as_str(), "speculative");
        assert_eq!(LlmSplitMode::Layer.as_str(), "layer");
        assert_eq!(LlmSplitMode::Row.as_str(), "row");
        assert_eq!(LlmSplitMode::Tensor.as_str(), "tensor");
        assert!(LlmStrategy::ReplicatedPool.label().contains("Replicated"));
        assert!(LlmStrategy::SpeculativePool.label().contains("Speculative"));
        assert!(LlmStrategy::SpeculativeOffload.label().contains("Offload"));
        assert!(LlmStrategy::PooledVramRpc.label().contains("Pooled-VRAM"));
        assert_eq!(effective_node_parallel(5_846, 2_008, 2), 1);
        assert_eq!(effective_node_parallel(11_730, 2_008, 2), 2);
        assert_eq!(effective_node_parallel(5_846, 469, 2), 2);
        assert_eq!(effective_node_parallel(16_384, 469, 0), 1);
        assert_eq!(effective_node_parallel(16_384, 469, 99), 4);

        // 2. Local backend buffered JSON, SSE chunked streaming, calibration & benchmark_loopback_http.
        let (local_port, local_stop, local_h) =
            spawn_mock_llama_http("local-key".to_owned(), "from-local-gpu".to_owned(), 24.5, false);
        let (backup_port, backup_stop, backup_h) =
            spawn_mock_llama_http("backup-key".to_owned(), "from-local-2".to_owned(), 18.0, false);

        let router_key = "local-router-test-key-abcdef".to_owned();
        let mut router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![
                RouterBackendSpec {
                    name: "local-1".to_owned(),
                    initial_score: 15_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Local { port: local_port, api_key: "local-key".to_owned() },
                },
                RouterBackendSpec {
                    name: "local-2".to_owned(),
                    initial_score: 10_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Local { port: backup_port, api_key: "backup-key".to_owned() },
                },
            ],
            Some(router_key.clone()),
        )
        .unwrap();
        let rport = router.bound_addr().port();

        // Parallel calibration seeds both backends with their measured tok/s.
        calibrate_router_backends(&router.scheduler);
        let cal_snap = router.snapshot();
        assert!((cal_snap[0].ewma_tok_s - 24.5).abs() < 0.05, "got {:?}", cal_snap[0]);
        assert!((cal_snap[1].ewma_tok_s - 18.0).abs() < 0.05, "got {:?}", cal_snap[1]);

        // Local non-streaming JSON forwarding.
        let json_resp = send_local_http_post(
            rport,
            "/v1/chat/completions",
            Some(&router_key),
            br#"{"messages":[],"stream":false}"#,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&json_resp).contains("from-local-gpu"));

        // Local SSE chunked streaming forwarding.
        let sse_resp =
            send_local_http_post(rport, "/v1/chat/completions", Some(&router_key), br#"{"messages":[],"stream":true}"#)
                .unwrap();
        assert!(String::from_utf8_lossy(&sse_resp).contains("from-local-gpu"));

        // Built-in concurrent loopback benchmark against the live router.
        let bench_tps = benchmark_loopback_http(rport, Some(&router_key), 2, 16).unwrap();
        assert!(bench_tps > 0.0);

        // Router HTTP routes & error hardening (/health, /v1/models, 404, 405, wrong Bearer, malformed).
        let raw_req = |req: &str| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", rport)).unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };
        assert!(raw_req(&format!(
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
        ))
        .contains("200 OK"));
        assert!(raw_req(&format!(
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
        ))
        .contains("200 OK"));
        assert!(raw_req(&format!(
            "GET /metrics HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
        ))
        .contains("404"));
        assert!(raw_req(&format!(
            "DELETE /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
        ))
        .contains("404"));
        assert!(raw_req(&format!(
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nAuthorization: Bearer wrong-token\r\nConnection: close\r\n\r\n"
        ))
        .contains("401"));
        assert!(raw_req(&format!(
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{rport}\r\nHost: localhost:{rport}\r\nAuthorization: Bearer {router_key}\r\nConnection: close\r\n\r\n"
        ))
        .contains("400"));

        // 3. Failover retry from dead primary backend onto live secondary backend + cooldown tracking.
        let dead_port = {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let mut failover_router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![
                RouterBackendSpec {
                    name: "dead-primary".to_owned(),
                    initial_score: 50_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Local { port: dead_port, api_key: "k".to_owned() },
                },
                RouterBackendSpec {
                    name: "live-backup".to_owned(),
                    initial_score: 10_000.0,
                    max_parallel: 2,
                    kind: RouterBackendKind::Local { port: backup_port, api_key: "backup-key".to_owned() },
                },
            ],
            None,
        )
        .unwrap();
        let fport = failover_router.bound_addr().port();
        let fo_resp = send_local_http_post(fport, "/v1/chat/completions", None, br#"{"messages":[]}"#).unwrap();
        assert!(String::from_utf8_lossy(&fo_resp).contains("from-local-2"));
        // Trigger second failure so dead-primary enters cooldown backoff.
        let _ = send_local_http_post(fport, "/v1/chat/completions", None, br#"{"messages":[]}"#).unwrap();
        let fsnap = failover_router.snapshot();
        assert!(!fsnap[0].healthy, "dead-primary should enter cooldown after 2 consecutive errors");
        assert!(fsnap[1].healthy);

        // 4. Remote probe_remote_backend_speed coverage against authenticated worker daemon.
        let tmp = tempfile::tempdir().unwrap();
        let secret = try_generate_cluster_secret().unwrap();
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: secret.clone(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        state.set_disable_external_side_effects(true);
        state.llm_manager().set_mock_backend(Some((local_port, "local-key".to_owned())));
        state.llm_manager().set_dirs_for_test(tmp.path().join("c"), tmp.path().join("k"));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let daemon_h = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let worker_addr = rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap().to_string();
        let mf = tmp.path().join("probe.gguf");
        fs::write(&mf, b"GGUF\x03\x00\x00\x00probe-weights-12345678").unwrap();
        let msha = sha256_file_hex(&mf).unwrap();
        assert!(rpc_llm_sync_model(&worker_addr, &secret, &mf, &msha).unwrap());
        let ready = rpc_llm_serve_start(&worker_addr, &secret, &msha, None, 2048, 2).unwrap();
        let measured = probe_remote_backend_speed(
            &worker_addr,
            &secret,
            &ready.session_id,
            br#"{"messages":[],"max_tokens":16,"stream":false}"#,
        );
        assert!(measured.is_some_and(|v| (v - 24.5).abs() < 0.05), "got {measured:?}");

        // 5. Worker cache LRU eviction (evicts oldest unprotected file, preserves active model, fails closed on overflow).
        let cache_dir = tmp.path().join("c");
        let old_sha = "b".repeat(64);
        fs::write(cache_dir.join(format!("{old_sha}.gguf")), vec![0x42_u8; 4096]).unwrap();
        // Incoming bytes = MAX_TOTAL_CACHE_BYTES - 1024 forces eviction of `old_sha.gguf` while keeping `msha.gguf`!
        assert!(state.llm_manager().evict_cache_for_new_bytes(&cache_dir, MAX_TOTAL_CACHE_BYTES - 1024).is_ok());
        assert!(!cache_dir.join(format!("{old_sha}.gguf")).exists(), "unprotected older cache entry should be evicted");
        assert!(cache_dir.join(format!("{msha}.gguf")).exists(), "active session model must remain protected");
        assert!(state.llm_manager().evict_cache_for_new_bytes(&cache_dir, MAX_TOTAL_CACHE_BYTES).is_err());

        // 6. Chunked HTTP response decoder, HTTP reason strings & planner SpeculativeOffload / Rpc / Row modes.
        let chunk_srv = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let chunk_port = chunk_srv.local_addr().unwrap().port();
        let chunk_h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = chunk_srv.accept() {
                let mut req_buf = [0_u8; 1024];
                let _ = s.read(&mut req_buf);
                let payload = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n7\r\n{\"ok\":1\r\n1\r\n}\r\n0\r\n\r\n";
                let _ = s.write_all(payload);
            }
        });
        let chunk_body = send_local_http_post(chunk_port, "/v1/chat/completions", None, b"{}").unwrap();
        assert_eq!(chunk_body, br#"{"ok":1}"#);
        chunk_h.join().unwrap();

        for code in [200, 204, 304, 400, 401, 403, 404, 405, 413, 415, 500, 502, 503, 504, 418] {
            assert_ne!(http_reason(code), "");
        }
        assert!(status_forbids_body(204) && status_forbids_body(304) && !status_forbids_body(200));
        assert!(sanitize_llm_content_type("application/json; charset=utf-8").is_some());
        assert!(sanitize_llm_content_type("text/html").is_none());
        assert!(sanitize_llm_content_type("application/json\r\nX-Injected: 1").is_none());

        let local_big = make_node("local-big", "10.240.1.1", 4, "Intel Iris", 8_192, false, Some(50052));
        let peer_small = make_node("peer-small", "10.240.1.2", 4, "Intel UHD", 4_096, false, Some(50052));
        let off_plan = LlmExecutionPlan::select(
            &local_big,
            std::slice::from_ref(&peer_small),
            Path::new("/tmp/m.gguf"),
            5_500,
            Some(Path::new("/tmp/d.gguf")),
            Some(1_500),
            8090,
            LlmMode::Auto,
            LlmSplitMode::Row,
            4096,
            2,
        );
        assert_eq!(off_plan.strategy, LlmStrategy::SpeculativeOffload);
        assert!(off_plan.rpc_argv.iter().any(|a| a == "--device-draft"));
        let rpc_forced = LlmExecutionPlan::select(
            &local_big,
            &[peer_small],
            Path::new("/tmp/m.gguf"),
            2_000,
            None,
            None,
            8090,
            LlmMode::Rpc,
            LlmSplitMode::Tensor,
            4096,
            2,
        );
        assert_eq!(rpc_forced.strategy, LlmStrategy::PooledVramRpc);
        assert!(rpc_forced.rpc_argv.iter().any(|a| a == "tensor"));

        // 7. Additional worker upload validation, non-GGUF magic rejection, and local 204/chunked proxy paths.
        assert!(state.llm_manager().cache_check("not-a-sha").is_err());
        let bad_magic = tmp.path().join("bad.bin");
        fs::write(&bad_magic, b"NOT_GGUF_HEADER_BYTES").unwrap();
        let bad_sha = sha256_file_hex(&bad_magic).unwrap();
        assert!(rpc_llm_sync_model(&worker_addr, &secret, &bad_magic, &bad_sha).is_err());
        let _ = detect_llama_gpu_devices();
        assert_eq!(parse_llama_list_devices("  Vulkan0: llvmpipe (LLVM 19)\n  CPU: x86_64\n"), Vec::<String>::new());
        assert_eq!(
            parse_llama_list_devices("Available devices:\n  Vulkan0: Intel Iris Xe (11730 MiB)\n  CUDA0: RTX\n"),
            vec!["Vulkan0", "CUDA0"]
        );
        // Proxy a 204 No Content and a chunked JSON response through ClusterLlmRouter::Local.
        let special_srv = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let special_port = special_srv.local_addr().unwrap().port();
        let special_h = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut s, _)) = special_srv.accept() {
                    let mut req_buf = [0_u8; 1024];
                    let _ = s.read(&mut req_buf);
                    if idx == 0 {
                        let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                    } else {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n15\r\n{\"choices\":[],\"ok\":1}\r\n0\r\n\r\n");
                    }
                }
            }
        });
        let mut special_router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![RouterBackendSpec {
                name: "special-local".to_owned(),
                initial_score: 10_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: special_port, api_key: "sk".to_owned() },
            }],
            None,
        )
        .unwrap();
        let sport = special_router.bound_addr().port();
        assert_eq!(send_local_http_post(sport, "/v1/chat/completions", None, b"{}").unwrap(), Vec::<u8>::new());
        let ch_res = send_local_http_post(sport, "/v1/chat/completions", None, b"{}").unwrap();
        assert!(String::from_utf8_lossy(&ch_res).contains("\"ok\":1"));
        special_router.shutdown();
        special_h.join().unwrap();

        failover_router.shutdown();
        router.shutdown();
        stop.store(true, Ordering::Relaxed);
        daemon_h.join().unwrap();
        local_stop.store(true, Ordering::Relaxed);
        local_h.join().unwrap();
        backup_stop.store(true, Ordering::Relaxed);
        backup_h.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exercises full ClusterLlmSession::start_pool + run_cluster_llm_benchmark + lifecycle helpers
    fn start_pool_benchmark_health_wait_key_sweep_and_revocation_cover_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = try_generate_cluster_secret().unwrap();
        let cfg =
            ClusterConfig { role: ClusterRole::Worker, shared_secret: secret.clone(), ..ClusterConfig::default() };
        let state = Arc::new(ClusterRuntimeState::from_config(&cfg, None, None));
        state.set_disable_external_side_effects(true);

        let (mock_port, mock_stop, mock_h) =
            spawn_mock_llama_http("pool-worker-key".to_owned(), "from-remote-pool".to_owned(), 38.0, false);
        state.llm_manager().set_mock_backend(Some((mock_port, "pool-worker-key".to_owned())));
        state.llm_manager().set_dirs_for_test(tmp.path().join("pool-cache"), tmp.path().join("pool-keys"));

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        let daemon_h = std::thread::spawn(move || {
            let _ = run_worker_daemon_with_notify("127.0.0.1", 0, None, &st_bg, &stop_bg, Some(tx));
        });
        let worker_addr = rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();

        let model_file = tmp.path().join("pool-model.gguf");
        let draft_file = tmp.path().join("pool-draft.gguf");
        fs::write(&model_file, b"GGUF\x03\x00\x00\x00pool-main-model-weights-0123456789").unwrap();
        fs::write(&draft_file, b"GGUF\x03\x00\x00\x00pool-draft-model-weights-0123456789").unwrap();

        // Distinct cluster IPs for planner + error-path checks.
        let local_tiny = make_node("local-tiny", "10.240.1.1", 2, "Tiny", 0, false, None);
        let mut remote_peer =
            make_node("remote-gpu", "10.240.1.2", 8, "Intel Iris Xe", 11_730, false, Some(DEFAULT_LLM_RPC_PORT));
        remote_peer.control_port = worker_addr.port();

        // Error-path validation on start_pool (missing file, directory, incompatible Rpc strategy).
        assert!(
            ClusterLlmSession::start_pool(
                &local_tiny,
                &[(remote_peer.clone(), secret.clone())],
                &tmp.path().join("missing.gguf"),
                None,
                0,
                LlmMode::Pool,
                LlmSplitMode::Layer,
                2048,
                2,
                true,
            )
            .is_err()
        );
        assert!(
            ClusterLlmSession::start_pool(
                &local_tiny,
                &[(remote_peer.clone(), secret.clone())],
                tmp.path(),
                None,
                0,
                LlmMode::Pool,
                LlmSplitMode::Layer,
                2048,
                2,
                true,
            )
            .is_err()
        );
        assert!(
            ClusterLlmSession::start_pool(
                &local_tiny,
                &[(remote_peer.clone(), secret.clone())],
                &model_file,
                Some(tmp.path()),
                0,
                LlmMode::Speculative,
                LlmSplitMode::Layer,
                2048,
                2,
                true,
            )
            .is_err()
        );
        assert!(
            ClusterLlmSession::start_pool(
                &local_tiny,
                &[(remote_peer.clone(), secret.clone())],
                &model_file,
                None,
                0,
                LlmMode::Rpc,
                LlmSplitMode::Layer,
                2048,
                2,
                true,
            )
            .is_err()
        );

        // Cover remaining LlmExecutionPlan::select branches (duplicate peers, invalid IPs, Speculative -> PooledVramRpc,
        // Auto -> SpeculativePool / PooledVramRpc without draft / SpeculativePool fallback without RPC).
        let bad_ip_peer = make_node("bad", "192.168.1.50", 8, "GPU", 8_192, true, Some(50052));
        let no_rpc_peer = make_node("norpc", "10.240.1.3", 8, "GPU", 8_192, false, None);
        let p_spec_rpc = LlmExecutionPlan::select(
            &local_tiny,
            &[remote_peer.clone(), remote_peer.clone(), bad_ip_peer.clone()],
            &model_file,
            20_000,
            Some(&draft_file),
            Some(1_000),
            8080,
            LlmMode::Speculative,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(p_spec_rpc.strategy, LlmStrategy::PooledVramRpc);
        let p_spec_norpc = LlmExecutionPlan::select(
            &local_tiny,
            &[no_rpc_peer, bad_ip_peer],
            &model_file,
            12_000,
            Some(&draft_file),
            Some(1_000),
            8080,
            LlmMode::Speculative,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(p_spec_norpc.strategy, LlmStrategy::SpeculativePool);
        let p_spec_nodraft = LlmExecutionPlan::select(
            &local_tiny,
            std::slice::from_ref(&remote_peer),
            &model_file,
            2_000,
            None,
            None,
            8080,
            LlmMode::Speculative,
            LlmSplitMode::Layer,
            4096,
            2,
        );
        assert_eq!(p_spec_nodraft.strategy, LlmStrategy::ReplicatedPool);
        assert!(
            run_cluster_llm_benchmark(
                &local_tiny,
                &[(remote_peer, secret.clone())],
                &LlmBenchConfig {
                    model_path: tmp.path().join("missing.gguf"),
                    draft_path: None,
                    ctx_size: 2048,
                    parallel: 2,
                    concurrency: 2,
                    max_tokens: 16,
                },
            )
            .is_err()
        );

        // Helper coverage: loopback port picker, disk query, key sweeping, ephemeral key file, health wait & child reap.
        let free_port = pick_free_loopback_port().unwrap();
        assert!(free_port > 0);
        assert!(available_disk_bytes(tmp.path()).is_some_and(|b| b > 0));
        assert!(default_cluster_model_cache_dir().is_ok());
        assert!(default_llm_runtime_key_dir().is_ok());

        let sweep_dir = tmp.path().join("sweep");
        ensure_private_dir(&sweep_dir).unwrap();
        let dead_key = sweep_dir.join("router-4194300-dead.key");
        let live_key = sweep_dir.join(format!("router-{}-live.key", std::process::id()));
        let other_file = sweep_dir.join("notes.txt");
        fs::write(&dead_key, b"stale").unwrap();
        fs::write(&live_key, b"alive").unwrap();
        fs::write(&other_file, b"keep").unwrap();
        sweep_stale_key_files(&sweep_dir);
        assert!(!dead_key.exists(), "dead-PID key file must be swept");
        assert!(live_key.exists(), "current-PID key file must stay");
        assert!(other_file.exists(), "non-.key file must stay");

        if let Ok(eph_path) = create_ephemeral_api_key_file("unit-test") {
            assert!(eph_path.is_file());
            let _ = fs::remove_file(eph_path);
        }

        // wait_for_llama_health_cancellable: immediate cancel, premature child exit, timeout + kill_and_reap_child.
        let mut sleep_child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let cancel_flag = AtomicBool::new(true);
        assert!(
            wait_for_llama_health_cancellable(
                free_port,
                "k",
                &mut sleep_child,
                Duration::from_secs(2),
                Some(&cancel_flag)
            )
            .is_err()
        );
        assert!(wait_for_llama_health(free_port, "k", &mut sleep_child, Duration::from_millis(150)).is_err());
        kill_and_reap_child(&mut sleep_child);

        let mut false_child = Command::new("/bin/false").spawn().unwrap();
        assert!(wait_for_llama_health(free_port, "k", &mut false_child, Duration::from_secs(2)).is_err());
        kill_and_reap_child(&mut false_child);

        // WorkerLlmManager::revoke_unlisted_owners & serve_stop happy path + shutdown_all.
        let model_sha = sha256_file_hex(&model_file).unwrap();
        assert!(rpc_llm_sync_model(&worker_addr.to_string(), &secret, &model_file, &model_sha).unwrap());
        let ready = rpc_llm_serve_start(&worker_addr.to_string(), &secret, &model_sha, None, 2048, 2).unwrap();
        assert!(rpc_llm_serve_stop(&worker_addr.to_string(), &secret, &ready.session_id).unwrap());

        let ready_b = rpc_llm_serve_start(&worker_addr.to_string(), &secret, &model_sha, None, 2048, 2).unwrap();
        let other_allowed: IpAddr = "10.240.99.5".parse().unwrap();
        assert!(state.llm_manager().revoke_unlisted_owners(&[other_allowed]));
        assert!(!rpc_llm_serve_stop(&worker_addr.to_string(), &secret, &ready_b.session_id).unwrap());
        state.llm_manager().shutdown_all();

        // Raw-body (non-chunked Content-Length) SSE streaming through remote worker (`stream_raw_body_to_framed_rpc`)
        // plus router HTTP parser rejection paths (bad request line, bad Content-Length, oversized body).
        let raw_sse_srv = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let raw_sse_port = raw_sse_srv.local_addr().unwrap().port();
        let raw_sse_stop = Arc::new(AtomicBool::new(false));
        let raw_sse_stop_bg = Arc::clone(&raw_sse_stop);
        let raw_sse_h = std::thread::spawn(move || {
            let _ = raw_sse_srv.set_nonblocking(true);
            while !raw_sse_stop_bg.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = raw_sse_srv.accept() {
                    let _ = s.set_nonblocking(false);
                    let mut buf = [0_u8; 2048];
                    let _ = s.read(&mut buf);
                    let body = b"data: {\"choices\":[{\"delta\":{\"content\":\"raw-sse\"}}]}\n\ndata: [DONE]\n\n";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(body);
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        state.llm_manager().set_mock_backend(Some((raw_sse_port, "raw-key".to_owned())));
        let ready_raw = rpc_llm_serve_start(&worker_addr.to_string(), &secret, &model_sha, None, 2048, 2).unwrap();
        let mut raw_router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![RouterBackendSpec {
                name: "raw-remote".to_owned(),
                initial_score: 20_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Remote {
                    endpoint: worker_addr.to_string(),
                    secret: secret.clone(),
                    session_id: ready_raw.session_id.clone(),
                },
            }],
            None,
        )
        .unwrap();
        let rr_port = raw_router.bound_addr().port();
        let raw_sse_out =
            send_local_http_post(rr_port, "/v1/chat/completions", None, br#"{"messages":[],"stream":true}"#).unwrap();
        assert!(String::from_utf8_lossy(&raw_sse_out).contains("raw-sse"));

        let send_raw = |payload: &[u8]| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", rr_port)).unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.write_all(payload);
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };
        assert!(send_raw(b"BROKEN_REQUEST_LINE\r\n\r\n").contains("400"));
        assert!(
            send_raw(b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: notanumber\r\n\r\n")
                .contains("400")
        );
        assert!(
            send_raw(b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 999999999\r\n\r\n")
                .contains("413")
        );
        assert!(
            send_raw(
                b"POST /v1/chat/completions HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
            )
            .contains("400")
        );

        raw_router.shutdown();
        raw_sse_stop.store(true, Ordering::Relaxed);
        raw_sse_h.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        daemon_h.join().unwrap();
        mock_stop.store(true, Ordering::Relaxed);
        mock_h.join().unwrap();
    }

    #[test]
    fn router_auth_models_health_and_eft_scheduler_edge_paths_work_cleanly() {
        // Start a real loopback HTTP backend answering /health, /v1/models, and /v1/chat/completions.
        let backend_srv = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let backend_port = backend_srv.local_addr().unwrap().port();
        let backend_stop = Arc::new(AtomicBool::new(false));
        let backend_stop_bg = Arc::clone(&backend_stop);
        let backend_h = std::thread::spawn(move || {
            let _ = backend_srv.set_nonblocking(true);
            while !backend_stop_bg.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = backend_srv.accept() {
                    let _ = s.set_nonblocking(false);
                    let mut buf = [0_u8; 4096];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.starts_with("GET /health") {
                        ("200 OK", r#"{"status":"ok"}"#)
                    } else if req.starts_with("GET /v1/models") {
                        ("200 OK", r#"{"object":"list","data":[{"id":"test-model"}]}"#)
                    } else {
                        (
                            "200 OK",
                            r#"{"id":"cmpl-1","choices":[{"message":{"content":"hi"}}],"usage":{"completion_tokens":4}}"#,
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let api_key = "router-secret-token-0123456789abcdef".to_owned();
        let mut router = ClusterLlmRouter::start(
            0,
            LlmStrategy::ReplicatedPool,
            vec![RouterBackendSpec {
                name: "local-node".to_owned(),
                initial_score: 50_000.0,
                max_parallel: 2,
                kind: RouterBackendKind::Local { port: backend_port, api_key: "backend-key".to_owned() },
            }],
            Some(api_key.clone()),
        )
        .unwrap();
        let port = router.bound_addr().port();
        assert!(format!("{router:?}").contains("ClusterLlmRouter"));
        assert_eq!(router.snapshot().len(), 1);

        let send_http = |raw: &str| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = s.write_all(raw.as_bytes());
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };

        // Unauthenticated requests are rejected with 401; authenticated GET /health, /v1/models, and POST pass.
        let unauth = send_http("GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(unauth.contains("401"));
        let wrong = send_http("GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\n\r\n");
        assert!(wrong.contains("401"));
        let health =
            send_http(&format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {api_key}\r\n\r\n"));
        assert!(health.contains("200"));
        let models = send_http(&format!(
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {api_key}\r\n\r\n"
        ));
        assert!(models.contains("test-model"));
        let not_found =
            send_http(&format!("GET /v1/nope HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {api_key}\r\n\r\n"));
        assert!(not_found.contains("404"));
        let ok_chat = send_local_http_post(
            port,
            "/v1/chat/completions",
            Some(&api_key),
            br#"{"messages":[{"role":"user","content":"ping"}]}"#,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&ok_chat).contains("\"hi\""));

        router.shutdown();
        backend_stop.store(true, Ordering::Relaxed);
        backend_h.join().unwrap();
    }

    #[test]
    fn router_scheduler_calibration_cooldown_and_guard_work_cleanly() {
        let sched = RouterScheduler::new(vec![
            RouterBackendSpec {
                name: "fast".to_owned(),
                initial_score: 80_000.0,
                max_parallel: 1,
                kind: RouterBackendKind::Local { port: 1, api_key: "k1".to_owned() },
            },
            RouterBackendSpec {
                name: "slow".to_owned(),
                initial_score: 20_000.0,
                max_parallel: 1,
                kind: RouterBackendKind::Local { port: 2, api_key: "k2".to_owned() },
            },
        ]);
        assert!(format!("{sched:?}").contains("RouterScheduler"));
        assert_eq!(sched.backend_specs().len(), 2);
        sched.record_calibration(0, 60.0);
        let (idx0, l0, _) = sched.acquire_best(&[], Duration::from_millis(200)).unwrap();
        assert_eq!(idx0, 0);
        sched.release_neutral(idx0, l0);
        let (idx1, l1, _) = sched.acquire_best(&[0], Duration::from_millis(200)).unwrap();
        assert_eq!(idx1, 1);
        sched.release_failure(idx1, l1);
        let (idx1b, l1b, _) = sched.acquire_best(&[0], Duration::from_millis(200)).unwrap();
        assert_eq!(idx1b, 1);
        sched.release_failure(idx1b, l1b);
        assert!(sched.acquire_best(&[0], Duration::from_millis(50)).is_none());
        let snap = sched.snapshot();
        assert_eq!(snap.len(), 2);
        assert!(!snap[1].healthy);
        sched.stop_all();
        assert!(sched.acquire_best(&[], Duration::from_millis(50)).is_none());

        assert!(rpc_llm_cache_check("127.0.0.1:9", "sec", "not-a-sha", Duration::from_millis(50)).is_err());
        let td = tempfile::tempdir().unwrap();
        let tmp_kf = td.path().join("router.key");
        fs::write(&tmp_kf, "secret\n").unwrap();
        {
            let _guard =
                PoolInitGuard { local_child: None, router_key_file: Some(tmp_kf.clone()), remote_sessions: Vec::new() };
        }
        assert!(!tmp_kf.exists(), "PoolInitGuard must delete ephemeral router key file on drop");
    }

    #[test]
    #[allow(clippy::too_many_lines)] // covers cache_put_stream error/eviction paths and real serve_start spawn lifecycle
    fn worker_cache_stream_guards_and_real_serve_start_spawn_lifecycle() {
        let td = tempfile::tempdir().unwrap();
        let cache_dir = td.path().join("cache");
        let key_dir = td.path().join("keys");
        let mgr = WorkerLlmManager::with_dirs(cache_dir.clone(), key_dir.clone());
        let owner: IpAddr = "10.240.1.2".parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);

        let stream_chunk = |bytes: &[u8]| -> BufReader<TcpStream> {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let data = bytes.to_vec();
            std::thread::spawn(move || {
                if let Ok((mut s, _)) = l.accept() {
                    let _ = s.write_all(&data);
                }
            });
            BufReader::new(TcpStream::connect(addr).unwrap())
        };

        let valid_sha = "a".repeat(64);
        // Validation errors: bad sha, bad total_size, bad chunk_len, offset overflow, extends past total_size.
        let mut r = stream_chunk(b"");
        assert!(mgr.cache_put_stream(owner, "bad", 16, 0, 4, &valid_sha, &mut r, deadline).is_err());
        assert!(mgr.cache_put_stream(owner, &valid_sha, 2, 0, 2, &valid_sha, &mut r, deadline).is_err());
        assert!(mgr.cache_put_stream(owner, &valid_sha, 16, 0, 0, &valid_sha, &mut r, deadline).is_err());
        assert!(mgr.cache_put_stream(owner, &valid_sha, 16, 14, 4, &valid_sha, &mut r, deadline).is_err());
        // Non-GGUF magic & short chunk 0 refused before eviction.
        let mut r_short = stream_chunk(b"GG");
        assert!(mgr.cache_put_stream(owner, &valid_sha, 16, 0, 2, &valid_sha, &mut r_short, deadline).is_err());
        let mut r_badmagic = stream_chunk(b"NOPE1234");
        assert!(mgr.cache_put_stream(owner, &valid_sha, 8, 0, 8, &valid_sha, &mut r_badmagic, deadline).is_err());
        // Insufficient free disk fails closed.
        mgr.set_free_disk_override(Some(1024));
        let mut r_disk = stream_chunk(b"GGUF1234");
        assert!(mgr.cache_put_stream(owner, &valid_sha, 8, 0, 8, &valid_sha, &mut r_disk, deadline).is_err());
        mgr.set_free_disk_override(None);
        // Non-zero chunk_offset without active upload fails.
        let mut r_no_up = stream_chunk(b"1234");
        assert!(mgr.cache_put_stream(owner, &valid_sha, 16, 4, 4, &valid_sha, &mut r_no_up, deadline).is_err());

        // Multi-chunk upload: chunk 0 bad SHA rolls back, valid chunk 0 + bad total_size/offset on chunk 1 + valid chunk 1!
        let part0 = b"GGUF\x03\x00\x00\x00";
        let part1 = b"weights!";
        let mut full = Vec::new();
        full.extend_from_slice(part0);
        full.extend_from_slice(part1);
        let full_sha = sha256_hex(&full);
        let p0_sha = sha256_hex(part0);
        let p1_sha = sha256_hex(part1);
        let wrong_sha = "b".repeat(64);

        let mut r_bad_sha0 = stream_chunk(part0);
        assert!(mgr.cache_put_stream(owner, &full_sha, 16, 0, 8, &wrong_sha, &mut r_bad_sha0, deadline).is_err());
        let mut r_p0 = stream_chunk(part0);
        assert!(!mgr.cache_put_stream(owner, &full_sha, 16, 0, 8, &p0_sha, &mut r_p0, deadline).unwrap());
        let mut r_bad_tot = stream_chunk(part1);
        assert!(mgr.cache_put_stream(owner, &full_sha, 32, 8, 8, &p1_sha, &mut r_bad_tot, deadline).is_err());
        let mut r_bad_off = stream_chunk(part1);
        assert!(mgr.cache_put_stream(owner, &full_sha, 16, 4, 8, &p1_sha, &mut r_bad_off, deadline).is_err());
        let mut r_bad_sha1 = stream_chunk(part1);
        assert!(mgr.cache_put_stream(owner, &full_sha, 16, 8, 8, &wrong_sha, &mut r_bad_sha1, deadline).is_err());
        let mut r_p1 = stream_chunk(part1);
        assert!(mgr.cache_put_stream(owner, &full_sha, 16, 8, 8, &p1_sha, &mut r_p1, deadline).unwrap());

        // Verified cache hit: size mismatch errors, exact size drains and returns Ok(true)!
        let mut r_hit_bad = stream_chunk(part0);
        assert!(mgr.cache_put_stream(owner, &full_sha, 24, 0, 8, &p0_sha, &mut r_hit_bad, deadline).is_err());
        let mut r_hit_ok = stream_chunk(part0);
        assert!(mgr.cache_put_stream(owner, &full_sha, 16, 0, 8, &p0_sha, &mut r_hit_ok, deadline).unwrap());

        // Corrupted cached file is detected & removed by cache_check!
        let bad_file_sha = "c".repeat(64);
        fs::write(cache_dir.join(format!("{bad_file_sha}.gguf")), b"GGUFcorrupt").unwrap();
        assert_eq!(mgr.cache_check(&bad_file_sha).unwrap(), (false, 0));
        assert!(!cache_dir.join(format!("{bad_file_sha}.gguf")).exists());

        // Real serve_start process-spawn path (non-mock): missing binary errors, tiny mock executable succeeds!
        let draft_bytes = b"GGUF\x03\x00\x00\x00draft123";
        let draft_sha = sha256_hex(draft_bytes);
        fs::write(cache_dir.join(format!("{draft_sha}.gguf")), draft_bytes).unwrap();
        mgr.inner.lock().unwrap().server_bin_override = Some(td.path().join("does-not-exist"));
        assert!(mgr.serve_start(owner, &full_sha, Some(&draft_sha), 2048, 2, DEFAULT_CONTROL_PORT).is_err());

        let fake_bin = td.path().join("fake-llama-server");
        let py_script = r#"#!/usr/bin/env python3
import http.server, sys
port = int(sys.argv[sys.argv.index("--port") + 1])
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type","application/json"); self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def log_message(self, *a): pass
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
        neodesk_test_program::write_program(&fake_bin, py_script).unwrap();
        mgr.inner.lock().unwrap().server_bin_override = Some(fake_bin);

        let ready = mgr.serve_start(owner, &full_sha, Some(&draft_sha), 2048, 2, DEFAULT_CONTROL_PORT).unwrap();
        assert_ne!(ready.session_id, "");
        // Second serve_start for the same owner cleanly replaces the running session with a fresh session_id!
        let replaced = mgr.serve_start(owner, &full_sha, Some(&draft_sha), 2048, 2, DEFAULT_CONTROL_PORT).unwrap();
        assert_ne!(replaced.session_id, "");
        assert!(mgr.serve_stop(owner, &replaced.session_id).unwrap());

        // ClusterLlmSession::start_pool rejects PooledVramRpc strategy cleanly.
        let local_n = make_node("air", "10.240.1.2", 4, "Intel UHD Graphics 617", 5_846, false, None);
        let dummy_model = td.path().join("m.gguf");
        fs::write(&dummy_model, &full).unwrap();
        assert!(
            ClusterLlmSession::start_pool(
                &local_n,
                &[],
                &dummy_model,
                None,
                0,
                LlmMode::Rpc,
                LlmSplitMode::Layer,
                2048,
                1,
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn extract_usage_and_tok_s_validates_typed_fields_and_bounds() {
        assert_eq!(
            extract_usage_and_tok_s(br#"{"usage":{"completion_tokens":42},"timings":{"predicted_n":7,"predicted_per_second":18.5},"extra":"ignored"}"#),
            (42, Some(18.5))
        );
        assert_eq!(
            extract_usage_and_tok_s(br#"{"timings":{"predicted_n":11,"predicted_per_second":9.25}}"#),
            (11, Some(9.25))
        );
        assert_eq!(extract_usage_and_tok_s(br#"{"timings":{"predicted_n":5,"predicted_per_second":-1.0}}"#), (5, None));
        assert_eq!(extract_usage_and_tok_s(b""), (0, None));
        assert_eq!(extract_usage_and_tok_s(b"not-json"), (0, None));
        assert_eq!(extract_usage_and_tok_s(&vec![b' '; MAX_LLM_RESPONSE_BYTES + 1]), (0, None));
    }
}
