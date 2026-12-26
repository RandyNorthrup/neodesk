// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native on-demand Internet speed test (ping, jitter, download, upload) using `libsoup3`.
//!
//! Runs against Cloudflare's global anycast speed-test endpoints (`speed.cloudflare.com`) over HTTPS with zero
//! external CLI dependencies or API keys.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use soup::prelude::*;

const PING_URL: &str = "https://speed.cloudflare.com/__down?bytes=0";
const DOWN_PROBE_URL: &str = "https://speed.cloudflare.com/__down?bytes=2000000";
const DOWN_FAST_URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000";
const DOWN_MED_URL: &str = "https://speed.cloudflare.com/__down?bytes=10000000";
const UP_URL: &str = "https://speed.cloudflare.com/__up";
const UP_MED_BYTES: usize = 4_000_000;
const UP_FAST_BYTES: usize = 10_000_000;
const PING_SAMPLES: usize = 5;
const REQUEST_TIMEOUT_S: u32 = 20;
const FAST_PROBE_THRESHOLD_MS: u128 = 350;
const SLOW_PROBE_THRESHOLD_MS: u128 = 2500;
const FAST_UPLOAD_THRESHOLD_MBPS: f64 = 100.0;

/// Active phase of a running speed test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedStage {
    /// Measuring round-trip latency and jitter.
    Latency,
    /// Measuring download throughput.
    Download,
    /// Measuring upload throughput.
    Upload,
}

/// Incremental progress update emitted while a speed test is running.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeedProgress {
    /// Current test phase.
    pub stage: SpeedStage,
    /// Overall completion fraction in `0.0..=1.0`.
    pub fraction: f64,
    /// Human-readable status text.
    pub label: String,
    /// Measured median ping in milliseconds (once latency finishes).
    pub ping_ms: Option<f64>,
    /// Measured jitter in milliseconds (once latency finishes).
    pub jitter_ms: Option<f64>,
    /// Measured download throughput in Mbps (once download finishes).
    pub download_mbps: Option<f64>,
    /// Measured upload throughput in Mbps (once upload finishes).
    pub upload_mbps: Option<f64>,
}

/// Final result of a completed Internet speed test.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeedResult {
    /// Median round-trip latency in milliseconds.
    pub ping_ms: f64,
    /// Mean consecutive latency variation (jitter) in milliseconds.
    pub jitter_ms: f64,
    /// Download speed in megabits per second (Mbps, base-10).
    pub download_mbps: f64,
    /// Upload speed in megabits per second (Mbps, base-10).
    pub upload_mbps: f64,
    /// Edge server label (e.g. `"Cloudflare (SEA)"` or `"Cloudflare"`).
    pub server: String,
}

/// Compute megabits per second (base-10 Mbps) for transferring `bytes` in `elapsed`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn compute_mbps(bytes: usize, elapsed: Duration) -> f64 {
    let secs = elapsed.as_secs_f64();
    if bytes == 0 || secs <= 0.0 {
        return 0.0;
    }
    (bytes as f64 * 8.0) / (secs * 1_000_000.0)
}

/// Compute `(median_ping_ms, jitter_ms)` from a slice of RTT samples in milliseconds.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn compute_ping_jitter(samples_ms: &[f64]) -> (f64, f64) {
    if samples_ms.is_empty() {
        return (0.0, 0.0);
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) { f64::midpoint(sorted[mid - 1], sorted[mid]) } else { sorted[mid] };
    let jitter = if samples_ms.len() >= 2 {
        let sum: f64 = samples_ms.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        sum / (samples_ms.len() - 1) as f64
    } else {
        0.0
    };
    (median, jitter)
}

/// Extract the Cloudflare edge IATA colo code from a `CF-Ray` header (e.g. `"89abcdef01234567-SEA"` → `"SEA"`).
#[must_use]
pub fn parse_cf_ray_colo(header: &str) -> Option<String> {
    let colo = header.trim().rsplit_once('-')?.1.trim();
    if colo.len() == 3 && colo.bytes().all(|b| b.is_ascii_uppercase()) { Some(colo.to_owned()) } else { None }
}

/// Format a speed value cleanly (`"1.25 Gbps"`, `"428.4 Mbps"`, `"9.82 Mbps"`).
#[must_use]
pub fn format_mbps(mbps: f64) -> String {
    if mbps >= 1000.0 {
        format!("{:.2} Gbps", mbps / 1000.0)
    } else if mbps >= 100.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{mbps:.2} Mbps")
    }
}

/// Format a compact single-line summary for notifications, clipboard, and Settings.
#[must_use]
pub fn format_summary(result: &SpeedResult) -> String {
    format!(
        "Down {} \u{00b7} Up {} \u{00b7} Ping {:.1} ms (Jitter {:.1} ms)",
        format_mbps(result.download_mbps),
        format_mbps(result.upload_mbps),
        result.ping_ms,
        result.jitter_ms,
    )
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) { Err("Speed test cancelled".to_owned()) } else { Ok(()) }
}

fn send_request(
    session: &soup::Session,
    method: &str,
    url: &str,
    body: Option<&glib::Bytes>,
) -> Result<(usize, Duration, Option<String>), String> {
    let msg = soup::Message::new(method, url).map_err(|e| format!("Invalid speed test URL: {e}"))?;
    if let Some(headers) = msg.request_headers() {
        headers.append("Cache-Control", "no-store");
        headers.append("User-Agent", concat!("NeoDesk-SpeedTest/", env!("CARGO_PKG_VERSION")));
    }
    if let Some(payload) = body {
        msg.set_request_body_from_bytes(Some("application/octet-stream"), Some(payload));
    }
    let start = Instant::now();
    let reply =
        session.send_and_read(&msg, gio::Cancellable::NONE).map_err(|e| format!("Network request failed: {e}"))?;
    let elapsed = start.elapsed();
    let status = msg.status_code();
    if !(200..300).contains(&status) {
        return Err(format!("Speed test server returned HTTP {status}"));
    }
    let colo = msg.response_headers().and_then(|h| h.one("CF-Ray")).and_then(|v| parse_cf_ray_colo(v.as_str()));
    let transferred = body.map_or_else(|| reply.len(), |b| b.len());
    Ok((transferred, elapsed, colo))
}

/// Run an end-to-end Internet speed test synchronously (call from a worker thread so UI stays responsive).
///
/// # Errors
/// Returns a user-facing error message if offline, cancelled, or the test server cannot be reached.
pub fn run_speed_test(
    cancel: &Arc<AtomicBool>,
    mut on_progress: impl FnMut(SpeedProgress),
) -> Result<SpeedResult, String> {
    check_cancelled(cancel)?;
    let session = soup::Session::builder().timeout(REQUEST_TIMEOUT_S).build();

    on_progress(SpeedProgress {
        stage: SpeedStage::Latency,
        fraction: 0.06,
        label: "Connecting to speed test server…".to_owned(),
        ping_ms: None,
        jitter_ms: None,
        download_mbps: None,
        upload_mbps: None,
    });

    // Warm up DNS + TLS + HTTP/2 keep-alive before timing RTT samples.
    let (_, _, mut colo) = send_request(&session, "GET", PING_URL, None)?;
    check_cancelled(cancel)?;

    let mut rtts = Vec::with_capacity(PING_SAMPLES);
    for idx in 0..PING_SAMPLES {
        check_cancelled(cancel)?;
        let (_, elapsed, seen_colo) = send_request(&session, "GET", PING_URL, None)?;
        if colo.is_none() {
            colo = seen_colo;
        }
        rtts.push(elapsed.as_secs_f64() * 1000.0);
        #[allow(clippy::cast_precision_loss)]
        let frac = 0.10 + 0.18 * ((idx + 1) as f64 / PING_SAMPLES as f64);
        let (p, j) = compute_ping_jitter(&rtts);
        on_progress(SpeedProgress {
            stage: SpeedStage::Latency,
            fraction: frac,
            label: format!("Measuring latency… {p:.1} ms"),
            ping_ms: Some(p),
            jitter_ms: Some(j),
            download_mbps: None,
            upload_mbps: None,
        });
    }
    let (ping_ms, jitter_ms) = compute_ping_jitter(&rtts);

    check_cancelled(cancel)?;
    on_progress(SpeedProgress {
        stage: SpeedStage::Download,
        fraction: 0.34,
        label: "Testing download speed…".to_owned(),
        ping_ms: Some(ping_ms),
        jitter_ms: Some(jitter_ms),
        download_mbps: None,
        upload_mbps: None,
    });

    // Adaptive download probe: 2 MB probe first, then 25 MB on fast links or 10 MB on medium links so TCP saturates.
    let (probe_bytes, probe_elapsed, seen_colo) = send_request(&session, "GET", DOWN_PROBE_URL, None)?;
    if colo.is_none() {
        colo = seen_colo;
    }
    let probe_mbps = compute_mbps(probe_bytes, probe_elapsed);
    let download_mbps = if probe_elapsed.as_millis() >= SLOW_PROBE_THRESHOLD_MS {
        probe_mbps
    } else {
        check_cancelled(cancel)?;
        on_progress(SpeedProgress {
            stage: SpeedStage::Download,
            fraction: 0.50,
            label: format!("Testing download speed… {}", format_mbps(probe_mbps)),
            ping_ms: Some(ping_ms),
            jitter_ms: Some(jitter_ms),
            download_mbps: Some(probe_mbps),
            upload_mbps: None,
        });
        let url = if probe_elapsed.as_millis() <= FAST_PROBE_THRESHOLD_MS { DOWN_FAST_URL } else { DOWN_MED_URL };
        let (bytes, elapsed, _) = send_request(&session, "GET", url, None)?;
        compute_mbps(bytes, elapsed)
    };

    check_cancelled(cancel)?;
    on_progress(SpeedProgress {
        stage: SpeedStage::Upload,
        fraction: 0.72,
        label: "Testing upload speed…".to_owned(),
        ping_ms: Some(ping_ms),
        jitter_ms: Some(jitter_ms),
        download_mbps: Some(download_mbps),
        upload_mbps: None,
    });

    let upload_size = if download_mbps >= FAST_UPLOAD_THRESHOLD_MBPS { UP_FAST_BYTES } else { UP_MED_BYTES };
    let payload = glib::Bytes::from_owned(vec![0x55_u8; upload_size]);
    let (up_bytes, up_elapsed, _) = send_request(&session, "POST", UP_URL, Some(&payload))?;
    let upload_mbps = compute_mbps(up_bytes, up_elapsed);

    check_cancelled(cancel)?;
    on_progress(SpeedProgress {
        stage: SpeedStage::Upload,
        fraction: 1.0,
        label: "Speed test complete".to_owned(),
        ping_ms: Some(ping_ms),
        jitter_ms: Some(jitter_ms),
        download_mbps: Some(download_mbps),
        upload_mbps: Some(upload_mbps),
    });

    let server = match colo {
        Some(code) => format!("Cloudflare ({code})"),
        None => "Cloudflare".to_owned(),
    };
    Ok(SpeedResult { ping_ms, jitter_ms, download_mbps, upload_mbps, server })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbps_ping_jitter_and_formatting_math() {
        // 12.5 MB in 1 second = 100 Mbps.
        let mbps = compute_mbps(12_500_000, Duration::from_secs(1));
        assert!((mbps - 100.0).abs() < 1e-6);
        assert_eq!(compute_mbps(0, Duration::from_secs(1)), 0.0);
        assert_eq!(compute_mbps(1000, Duration::ZERO), 0.0);

        let (ping, jitter) = compute_ping_jitter(&[10.0, 14.0, 12.0, 16.0, 12.0]);
        assert!((ping - 12.0).abs() < 1e-6);
        // |14-10| + |12-14| + |16-12| + |12-16| = 4 + 2 + 4 + 4 = 14 / 4 = 3.5
        assert!((jitter - 3.5).abs() < 1e-6);

        assert_eq!(parse_cf_ray_colo("8e71a9c012345678-SEA"), Some("SEA".to_owned()));
        assert_eq!(parse_cf_ray_colo("invalid"), None);
        assert_eq!(format_mbps(42.356), "42.36 Mbps");
        assert_eq!(format_mbps(612.84), "612.8 Mbps");
        assert_eq!(format_mbps(1250.0), "1.25 Gbps");

        let summary = format_summary(&SpeedResult {
            ping_ms: 11.4,
            jitter_ms: 1.2,
            download_mbps: 512.3,
            upload_mbps: 480.7,
            server: "Cloudflare (SEA)".to_owned(),
        });
        assert_eq!(summary, "Down 512.3 Mbps \u{00b7} Up 480.7 Mbps \u{00b7} Ping 11.4 ms (Jitter 1.2 ms)");
    }
}
