// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privacy-sanitized OS, hardware, and compatibility diagnostics dumper (`neodesk diag` / `H262`).
//!
//! Generates a ready-to-paste GitHub Markdown block (`--markdown`), copies it directly to the
//! Wayland clipboard (`--copy`), or writes a clean `.tar.gz` troubleshooting bundle (`--bundle`)
//! with automatic redaction of usernames, `$HOME` paths, hostnames, MAC/IP addresses, emails,
//! passwords, tokens, cookies, and private keys.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_core::devices::{DeviceCategory, DeviceInventory};
use neodesk_core::paths::XdgDirs;

/// Optional `.tar.gz` bundle export mode for `neodesk diag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleTarget {
    /// Save to `~/Downloads/neodesk-diag-<timestamp>.tar.gz`.
    DefaultDownloads,
    /// Save to a caller-supplied path.
    Custom(PathBuf),
}

/// Parsed CLI options for `neodesk diag` (and `neodesk support-bundle`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagOptions {
    /// Wrap output in a collapsible GitHub Markdown `<details>` block.
    pub markdown: bool,
    /// Copy the generated summary to the Wayland clipboard via `wl-copy`.
    pub copy: bool,
    /// Include full PCI/USB/Audio/Bluetooth/Input/Firewall hardware tables.
    pub hardware: bool,
    /// Optional application name/package filter for targeted troubleshooting.
    pub app: Option<String>,
    /// Export a `.tar.gz` support bundle when set.
    pub bundle: Option<BundleTarget>,
}

/// Parse arguments after `neodesk diag`.
pub fn parse_options(args: &[&str]) -> Option<DiagOptions> {
    let mut opts = DiagOptions::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx] {
            "--markdown" | "-m" => opts.markdown = true,
            "--copy" | "-c" => opts.copy = true,
            "--hardware" | "--hw" => opts.hardware = true,
            "--app" => {
                let val = args.get(idx + 1)?;
                if val.is_empty() || val.starts_with('-') {
                    return None;
                }
                opts.app = Some((*val).to_owned());
                idx += 1;
            }
            arg if arg.starts_with("--app=") => {
                let val = arg.strip_prefix("--app=")?;
                if val.is_empty() {
                    return None;
                }
                opts.app = Some(val.to_owned());
            }
            "--bundle" => {
                if let Some(next) = args.get(idx + 1)
                    && !next.starts_with('-')
                {
                    opts.bundle = Some(BundleTarget::Custom(PathBuf::from(*next)));
                    idx += 1;
                } else {
                    opts.bundle = Some(BundleTarget::DefaultDownloads);
                }
            }
            arg if arg.starts_with("--bundle=") => {
                let val = arg.strip_prefix("--bundle=")?;
                if val.is_empty() {
                    return None;
                }
                opts.bundle = Some(BundleTarget::Custom(PathBuf::from(val)));
            }
            _ => return None,
        }
        idx += 1;
    }
    Some(opts)
}

/// Collected sanitized diagnostic sections ready for Markdown output or `.tar.gz` bundling.
struct CollectedDiag {
    system: String,
    graphics: String,
    hardware: String,
    hardware_json: String,
    runtimes: String,
    app_context: String,
    journal: String,
}

/// Run a read-only external probe safely and return bounded UTF-8 output (or an informative fallback).
fn probe_cmd(prog: &str, args: &[&str], max_lines: usize) -> String {
    let Ok(out) = Command::new(prog).args(args).stdin(Stdio::null()).output() else {
        return format!("({prog} not installed)");
    };
    let text = if out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stderr).into_owned()
    } else {
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let lines: Vec<&str> = text.lines().take(max_lines).collect();
    if lines.is_empty() { "(no output)".to_owned() } else { lines.join("\n") }
}

fn read_cpu_and_memory_line() -> String {
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| v.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown CPU".to_owned());
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let mem = fs::read_to_string("/proc/meminfo").ok().unwrap_or_default();
    let total_mib = mem
        .lines()
        .find(|l| l.starts_with("MemTotal:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(0, |kib| kib / 1024);
    let avail_mib = mem
        .lines()
        .find(|l| l.starts_with("MemAvailable:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(0, |kib| kib / 1024);
    format!("{cpu} ({cores} threads) · RAM {avail_mib} MiB avail / {total_mib} MiB total")
}

fn collect_system_section(inv: &DeviceInventory) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "NeoDesk CLI: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "Kernel: Linux {} ({})", inv.kernel, inv.firmware);
    let _ = writeln!(out, "CPU / Memory: {}", read_cpu_and_memory_line());
    let pkgs = probe_cmd("pacman", &["-Q", "neodesk", "wine-neodesk", "waydroid", "python-pyclip", "mesa"], 20);
    let _ = writeln!(out, "Core Packages:\n{pkgs}");
    let disk = probe_cmd("df", &["-h", "/"], 4);
    let _ = writeln!(out, "Root Storage:\n{disk}");
    out
}

fn collect_graphics_section() -> String {
    let mut out = String::new();
    let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "(unset)".to_owned());
    let sess = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "(unset)".to_owned());
    let _ = writeln!(out, "Session: {sess} · WAYLAND_DISPLAY={wayland}");
    if let Some(comp) = NeoDeskComp::from_env()
        && let Ok(monitors) = comp.monitors()
    {
        for m in monitors {
            let _ = writeln!(
                out,
                "Monitor {}: {}x{}@{:.1}Hz scale={:.2} vrr={} primary={} ({})",
                m.name, m.mode.width, m.mode.height, m.mode.refresh_hz, m.scale, m.vrr, m.primary, m.description
            );
        }
    }
    let gpu_pci: Vec<String> = probe_cmd("lspci", &["-nn"], 120)
        .lines()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("vga") || low.contains("3d controller") || low.contains("display controller")
        })
        .map(str::to_owned)
        .collect();
    if !gpu_pci.is_empty() {
        let _ = writeln!(out, "GPUs:\n{}", gpu_pci.join("\n"));
    }
    let vk_raw = probe_cmd("vulkaninfo", &["--summary"], 180);
    let vk: Vec<&str> = vk_raw
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with("Vulkan Instance")
                || t.starts_with("GPU")
                || t.starts_with("apiVersion")
                || t.starts_with("driverVersion")
                || t.starts_with("vendorID")
                || t.starts_with("deviceID")
                || t.starts_with("deviceType")
                || t.starts_with("deviceName")
                || t.starts_with("driverName")
                || t.starts_with("driverInfo")
        })
        .take(24)
        .collect();
    if !vk.is_empty() {
        let _ = writeln!(out, "Vulkan GPUs:\n{}", vk.join("\n"));
    }
    out
}

fn collect_hardware_section(inv: &DeviceInventory, verbose: bool) -> String {
    let mut out = String::new();
    let matched = inv.filtered(false, "");
    for cat in DeviceCategory::ALL {
        let entries: Vec<_> = matched.iter().filter(|d| d.category == cat).collect();
        if entries.is_empty() {
            continue;
        }
        let _ = writeln!(out, "[{}] ({})", cat.label(), entries.len());
        for dev in entries.iter().take(if verbose { 40 } else { 8 }) {
            let drv = dev.driver.as_deref().unwrap_or("none");
            let _ = writeln!(
                out,
                "  - {} ({}) driver={drv} status={}",
                dev.name,
                dev.manufacturer,
                dev.health.short_label()
            );
        }
    }
    let _ = writeln!(out, "\nUSB Peripherals:\n{}", probe_cmd("lsusb", &[], if verbose { 60 } else { 20 }));
    if verbose {
        let _ = writeln!(out, "\nPCI Devices:\n{}", probe_cmd("lspci", &["-nn"], 80));
        let _ = writeln!(out, "\nPipeWire Audio:\n{}", probe_cmd("wpctl", &["status"], 50));
        let _ = writeln!(out, "\nFirewall Zones:\n{}", probe_cmd("firewall-cmd", &["--get-active-zones"], 20));
    }
    out
}

fn collect_runtimes_section(dirs: &XdgDirs) -> String {
    let mut out = String::new();
    let win_dir = dirs.data_home.join("neodesk/compat/windows");
    let win_count = fs::read_dir(&win_dir).map_or(0, |rd| rd.flatten().filter(|e| e.path().is_dir()).count());
    let apps_dir = dirs.data_home.join("applications");
    let android_count = fs::read_dir(&apps_dir).map_or(0, |rd| {
        rd.flatten()
            .filter(|e| {
                e.file_name().to_str().is_some_and(|n| n.starts_with("neodesk-android-") && n.ends_with(".desktop"))
            })
            .count()
    });
    let _ = writeln!(out, "Installed Apps: Windows={win_count}, Android={android_count}");
    let _ =
        writeln!(out, "Android I/O Config: {}", Path::new("/var/lib/waydroid/lxc/waydroid/config_neodesk").is_file());
    let _ = writeln!(
        out,
        "Android USB Host Overlay: {}",
        Path::new("/var/lib/waydroid/overlay/vendor/etc/permissions/android.hardware.usb.host.xml").is_file()
    );
    let _ = writeln!(
        out,
        "Android BLE HAL Overlay: {}",
        Path::new("/var/lib/waydroid/overlay/vendor/bin/hw/android.hardware.bluetooth@1.1-service.neodesk").is_file()
    );
    let _ = writeln!(
        out,
        "Firewalld Android Zone: {}",
        Path::new("/usr/lib/firewalld/zones/neodesk-android.xml").is_file()
    );
    out
}

/// Keep only safe, non-secret metadata fields from a Windows `manifest.toml` so custom user
/// environment variables or launch arguments can never leak credentials into diagnostics (`M8`).
fn sanitize_app_manifest_for_diag(body: &str) -> String {
    const SAFE_KEYS: &[&str] = &[
        "app_id",
        "name",
        "engine",
        "driver",
        "runtime_verbs",
        "dpi",
        "arch",
        "version",
        "source",
        "categories",
        "windows_version",
        "gpu_preference",
        "wayland",
        "scale",
        "display_name",
    ];
    let mut out = String::new();
    let mut in_env_section = false;
    let mut redacted_env_count = 0_usize;
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_env_section = trimmed.eq_ignore_ascii_case("[env]") || trimmed.eq_ignore_ascii_case("[extra_env]");
            continue;
        }
        if in_env_section {
            redacted_env_count += 1;
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=') {
            let k = key.trim();
            if SAFE_KEYS.iter().any(|allowed| k.eq_ignore_ascii_case(allowed)) {
                let _ = writeln!(out, "{k} = {}", val.trim());
            } else if k.eq_ignore_ascii_case("executable") {
                let unquoted = val.trim().trim_matches('"');
                let base = Path::new(unquoted).file_name().and_then(|s| s.to_str()).unwrap_or("<redacted>");
                let _ = writeln!(out, "executable = \"{base}\"");
            }
        }
    }
    if redacted_env_count > 0 {
        let _ = writeln!(out, "[env] ({redacted_env_count} entries redacted)");
    }
    out
}

fn collect_app_context(dirs: &XdgDirs, query: Option<&str>) -> String {
    let Some(app_q) = query else {
        return String::new();
    };
    let needle = app_q.to_ascii_lowercase();
    let mut out = format!("Requested App Filter: {app_q}\n");
    let mut found = false;

    let win_dir = dirs.data_home.join("neodesk/compat/windows");
    if let Ok(entries) = fs::read_dir(&win_dir) {
        for entry in entries.flatten() {
            let manifest = entry.path().join("manifest.toml");
            if let Ok(body) = fs::read_to_string(&manifest)
                && (entry.file_name().to_string_lossy().to_ascii_lowercase().contains(&needle)
                    || body.to_ascii_lowercase().contains(&needle))
            {
                found = true;
                let safe_body = sanitize_app_manifest_for_diag(&body);
                let _ = writeln!(
                    out,
                    "\n--- Windows Manifest ({}) ---\n{}",
                    entry.file_name().to_string_lossy(),
                    safe_body
                );
            }
        }
    }

    let apps_dir = dirs.data_home.join("applications");
    if let Ok(entries) = fs::read_dir(&apps_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with("neodesk-android-")
                && fname.ends_with(".desktop")
                && let Ok(body) = fs::read_to_string(entry.path())
                && (fname.to_ascii_lowercase().contains(&needle) || body.to_ascii_lowercase().contains(&needle))
            {
                found = true;
                let _ = writeln!(out, "\n--- Android Launcher ({fname}) ---\n{body}");
            }
        }
    }
    if !found {
        let _ = writeln!(out, "(no locally installed Windows or Android entry matched {app_q:?})");
    }
    out
}

fn collect_journal_section() -> String {
    probe_cmd(
        "journalctl",
        &[
            "--user",
            "-n",
            "60",
            "--no-pager",
            "-o",
            "short-iso",
            "-u",
            "neodesk-warm.service",
            "-u",
            "neodesk-bar.service",
            "-u",
            "neodesk-ble-bridge.service",
            "-u",
            "neodesk-android-sync.service",
            "-u",
            "neodesk-android-session.service",
        ],
        65,
    )
}

fn is_word_char(b: u8, include_punct: bool) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || (include_punct && matches!(b, b'-' | b'.'))
}

/// Replace occurrences of `needle` in `text` only when bounded on both sides by non-word characters.
/// When `include_punct` is true, `-`, `_`, and `.` count as word characters (so hostname `"neodesk"`
/// or `"work"` never corrupts package names like `wine-neodesk` or `neodesk-shell`).
fn replace_whole_word(text: &str, needle: &str, replacement: &str, include_punct: bool) -> String {
    if needle.is_empty() || !text.contains(needle) {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let nlen = needle.len();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0_usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + nlen;
        let left_ok = start == 0 || !is_word_char(bytes[start - 1], include_punct);
        let right_ok = end == bytes.len() || !is_word_char(bytes[end], include_punct);
        if left_ok && right_ok {
            out.push_str(&text[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            out.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Scrub private user identifiers, MAC/IP addresses, emails, secret key=value assignments,
/// known token prefixes, and PEM private key blocks so diagnostics are safe to post publicly.
#[must_use]
pub fn redact_sensitive_text(
    input: &str,
    home_dir: Option<&Path>,
    username: Option<&str>,
    hostname: Option<&str>,
) -> String {
    let mut text = input.to_owned();
    if let Some(home) = home_dir {
        let home_str = home.to_string_lossy();
        if home_str.len() > 1 {
            text = text.replace(home_str.as_ref(), "~");
        }
    }
    if let Some(user) = username
        && user.len() >= 3
    {
        text = text.replace(&format!("/home/{user}"), "~");
        text = text.replace(&format!("user={user}"), "user=<user>");
        // Scrub `username@hostname` (e.g. PipeWire `wpctl status` lines) BEFORE hostname redaction
        // so single-label hostnames like `tester@neodesk` never leak the username (`#110`).
        if let Some(host) = hostname
            && !host.is_empty()
        {
            text = replace_whole_word(&text, &format!("{user}@{host}"), "<user>@<host>", false);
        }
        text = replace_whole_word(&text, &format!("{user}@<host>"), "<user>@<host>", false);
        text = replace_whole_word(&text, user, "<user>", false);
    }
    if let Some(host) = hostname
        && host.len() >= 3
        && !host.eq_ignore_ascii_case("localhost")
        && !host.eq_ignore_ascii_case("neodesk")
    {
        text = replace_whole_word(&text, host, "<host>", true);
    }

    let mut out_lines = Vec::new();
    let mut in_pem_secret = false;
    for line in text.lines() {
        if line.contains("BEGIN") && line.contains("PRIVATE KEY") {
            in_pem_secret = true;
            out_lines.push("<REDACTED_PRIVATE_KEY>".to_owned());
            continue;
        }
        if in_pem_secret {
            if line.contains("END") && line.contains("PRIVATE KEY") {
                in_pem_secret = false;
            }
            continue;
        }
        out_lines.push(redact_line_tokens(line));
    }
    out_lines.join("\n")
}

fn is_sensitive_key_name(raw_key: &str) -> bool {
    let trimmed = raw_key.trim().trim_matches(|c: char| matches!(c, '"' | '\'')).trim_start_matches('-');
    if trimmed.is_empty() {
        return false;
    }
    let norm: String = trimmed.chars().map(|c| if c == '-' { '_' } else { c.to_ascii_lowercase() }).collect();
    matches!(norm.as_str(), "authorization" | "cookie" | "set_cookie" | "bearer" | "passwd")
        || norm.contains("password")
        || norm.contains("passwd")
        || norm.contains("secret")
        || norm.contains("token")
        || norm.contains("api_key")
        || norm.contains("apikey")
        || norm.contains("private_key")
        || norm.contains("access_key")
        || norm.contains("credential")
}

fn redact_line_tokens(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    for (i, tok) in line.split(' ').enumerate() {
        if i > 0 {
            result.push(' ');
        }
        result.push_str(&redact_word(tok));
    }
    // Scan left-to-right across every `=` / `:` delimiter so the earliest sensitive key on the line
    // always wins (preventing `token=AAA password=BBB` from leaving `AAA` unredacted) (`M2`).
    let bytes = result.as_bytes();
    for (delim_idx, &b) in bytes.iter().enumerate() {
        if b != b'=' && b != b':' {
            continue;
        }
        let before = result[..delim_idx].trim_end();
        let key_start = before
            .char_indices()
            .rfind(|&(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '"' | '\'')))
            .map_or(0, |(pos, c)| pos + c.len_utf8());
        let key = &before[key_start..];
        if is_sensitive_key_name(key) {
            return format!("{} <REDACTED>", &result[..=delim_idx]);
        }
    }
    result
}

fn redact_word(word: &str) -> String {
    if let Some((prefix, val)) = word.split_once('=') {
        let scrubbed_val = redact_atom(val);
        if scrubbed_val != val {
            return format!("{prefix}={scrubbed_val}");
        }
    }
    redact_atom(word)
}

fn redact_atom(word: &str) -> String {
    let trimmed = word.trim_matches(|c: char| matches!(c, ',' | ';' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>'));
    if trimmed.is_empty() {
        return word.to_owned();
    }
    if is_mac_address(trimmed) {
        return word.replace(trimmed, "<REDACTED_MAC>");
    }
    if is_non_loopback_ipv4(trimmed) || is_non_loopback_ipv6(trimmed) {
        return word.replace(trimmed, "<REDACTED_IP>");
    }
    if looks_like_email(trimmed) {
        return word.replace(trimmed, "<REDACTED_EMAIL>");
    }
    if trimmed.starts_with("ghp_")
        || trimmed.starts_with("gho_")
        || trimmed.starts_with("github_pat_")
        || trimmed.starts_with("sk-")
        || trimmed.starts_with("AIza")
        || trimmed.starts_with("ya29.")
        || (trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 && trimmed.len() > 30)
    {
        return word.replace(trimmed, "<REDACTED_TOKEN>");
    }
    word.to_owned()
}

fn is_non_loopback_ipv6(s: &str) -> bool {
    let addr = s.split('/').next().unwrap_or(s).split('%').next().unwrap_or(s);
    if !addr.contains(':') || addr == "::1" || addr == "::" {
        return false;
    }
    addr.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

fn is_mac_address(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_non_loopback_ipv4(s: &str) -> bool {
    let addr = s.split('/').next().unwrap_or(s);
    let parts: Vec<&str> = addr.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let octets: Option<Vec<u8>> = parts.iter().map(|p| p.parse::<u8>().ok()).collect();
    let Some(octets) = octets else { return false };
    !(octets[0] == 127 || octets == [0, 0, 0, 0])
}

fn looks_like_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else { return false };
    let Some((host, tld)) = domain.rsplit_once('.') else { return false };
    !local.is_empty()
        && !host.is_empty()
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && !host.bytes().all(|b| b.is_ascii_digit())
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
        && domain.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn render_summary(diag: &CollectedDiag, markdown: bool) -> String {
    let mut body = String::new();
    let _ = writeln!(body, "### System\n```\n{}\n```\n", diag.system.trim());
    let _ = writeln!(body, "### Graphics & Displays\n```\n{}\n```\n", diag.graphics.trim());
    let _ = writeln!(body, "### Hardware & Peripherals\n```\n{}\n```\n", diag.hardware.trim());
    let _ = writeln!(body, "### App Runtimes\n```\n{}\n```", diag.runtimes.trim());
    if !diag.app_context.trim().is_empty() {
        let _ = writeln!(body, "\n### App Context\n```\n{}\n```", diag.app_context.trim());
    }
    if markdown {
        format!(
            "<details>\n<summary>NeoDesk OS Privacy-Sanitized Diagnostics (v{})</summary>\n\n{}\n\n</details>",
            env!("CARGO_PKG_VERSION"),
            body.trim()
        )
    } else {
        body
    }
}

fn write_bundle(diag: &CollectedDiag, summary_md: &str, out_path: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create output directory {}: {err}", parent.display()))?;
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let staging = std::env::temp_dir().join(format!("neodesk-diag-stage-{}-{stamp}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::DirBuilder::new().mode(0o700).create(&staging).map_err(|err| format!("create staging dir: {err}"))?;

    let write_res = (|| -> io::Result<()> {
        fs::write(staging.join("summary.md"), summary_md)?;
        fs::write(staging.join("system.txt"), &diag.system)?;
        fs::write(staging.join("graphics.txt"), &diag.graphics)?;
        fs::write(staging.join("hardware.txt"), &diag.hardware)?;
        fs::write(staging.join("hardware.json"), &diag.hardware_json)?;
        fs::write(staging.join("runtimes.txt"), &diag.runtimes)?;
        fs::write(staging.join("journal.txt"), &diag.journal)?;
        if !diag.app_context.trim().is_empty() {
            fs::write(staging.join("app-context.txt"), &diag.app_context)?;
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("stage diagnostics: {err}"));
    }

    let status = Command::new("tar")
        .args(["-czf"])
        .arg(out_path)
        .args(["-C"])
        .arg(&staging)
        .arg(".")
        .stdin(Stdio::null())
        .status();
    let _ = fs::remove_dir_all(&staging);

    match status {
        Ok(s) if s.success() => {
            let _ = fs::set_permissions(out_path, fs::Permissions::from_mode(0o600));
            Ok(out_path.to_path_buf())
        }
        Ok(s) => Err(format!("tar exited with status {s}")),
        Err(err) => Err(format!("run tar: {err}")),
    }
}

fn copy_to_wayland_clipboard(text: &str) -> Result<(), String> {
    let mut child = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("wl-copy unavailable: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(|err| format!("write clipboard: {err}"))?;
    }
    let status = child.wait().map_err(|err| format!("wait wl-copy: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("wl-copy exited with {status}")) }
}

/// Execute `neodesk diag` and return a POSIX exit code.
pub fn run_diag(dirs: &XdgDirs, opts: &DiagOptions) -> u8 {
    let inv = DeviceInventory::scan_system();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let user = std::env::var("USER").ok();
    let host = Some(inv.hostname.as_str());
    let scrub = |raw: String| redact_sensitive_text(&raw, home.as_deref(), user.as_deref(), host);

    let verbose_hw = opts.hardware || opts.bundle.is_some();
    let hw_json_raw = serde_json::to_string_pretty(&inv).unwrap_or_else(|_| "{}".to_owned());
    let collected = CollectedDiag {
        system: scrub(collect_system_section(&inv)),
        graphics: scrub(collect_graphics_section()),
        hardware: scrub(collect_hardware_section(&inv, verbose_hw)),
        hardware_json: scrub(hw_json_raw),
        runtimes: scrub(collect_runtimes_section(dirs)),
        app_context: scrub(collect_app_context(dirs, opts.app.as_deref())),
        journal: scrub(collect_journal_section()),
    };

    let summary = render_summary(&collected, opts.markdown || opts.copy || opts.bundle.is_some());
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    if let Some(target) = &opts.bundle {
        let dest = match target {
            BundleTarget::Custom(path) => path.clone(),
            BundleTarget::DefaultDownloads => {
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                home.as_deref()
                    .unwrap_or_else(|| Path::new("/tmp"))
                    .join("Downloads")
                    .join(format!("neodesk-diag-{stamp}.tar.gz"))
            }
        };
        match write_bundle(&collected, &summary, &dest) {
            Ok(saved) => {
                let _ = writeln!(stdout, "Saved privacy-sanitized diagnostics bundle: {}", saved.display());
            }
            Err(err) => {
                let _ = writeln!(stderr, "neodesk: failed to create diagnostics bundle: {err}");
                return 1;
            }
        }
    }

    if opts.copy {
        match copy_to_wayland_clipboard(&summary) {
            Ok(()) => {
                let _ = writeln!(
                    stdout,
                    "Copied privacy-sanitized Markdown diagnostics to clipboard (ready to paste into GitHub)."
                );
            }
            Err(err) => {
                let _ = writeln!(stderr, "neodesk: clipboard copy failed ({err}); printing diagnostics instead:\n");
                let _ = writeln!(stdout, "{summary}");
            }
        }
    } else if opts.bundle.is_none() {
        let _ = writeln!(stdout, "{summary}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_diag_flags_cleanly() {
        assert_eq!(parse_options(&[]), Some(DiagOptions::default()));
        assert_eq!(
            parse_options(&["--markdown", "--copy", "--hardware", "--app", "VLC"]),
            Some(DiagOptions { markdown: true, copy: true, hardware: true, app: Some("VLC".to_owned()), bundle: None })
        );
        assert_eq!(
            parse_options(&["--app=Photoshop", "--bundle", "/tmp/out.tar.gz"]),
            Some(DiagOptions {
                markdown: false,
                copy: false,
                hardware: false,
                app: Some("Photoshop".to_owned()),
                bundle: Some(BundleTarget::Custom(PathBuf::from("/tmp/out.tar.gz"))),
            })
        );
        assert_eq!(
            parse_options(&["--bundle"]),
            Some(DiagOptions { bundle: Some(BundleTarget::DefaultDownloads), ..DiagOptions::default() })
        );
        assert_eq!(parse_options(&["--app"]), None);
        assert_eq!(parse_options(&["--bogus"]), None);
    }

    #[test]
    fn redacts_paths_macs_ips_emails_secrets_and_pem_blocks() {
        let fake_tok = ["ghp", "0000000000000000"].join("_");
        let pem_begin = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let pem_end = ["-----END ", "PRIVATE KEY-----"].concat();
        let raw = format!(
            "path=/home/alex/Downloads/app.apk host=alex-laptop\n\
             Monitor eDP-1: 2560x1600@60.0Hz scale=2.00\n\
             bt=F0:18:98:92:76:C7 ip=192.168.1.42/24 loop=127.0.0.1\n\
             email=alex.smith@example.com token={fake_tok}\n\
             Authorization: Bearer demo_placeholder_only\n\
             {pem_begin}\n\
             FAKE_PEM_BODY_LINE_FOR_REDACTION_TEST\n\
             {pem_end}\n\
             ok_line=still_here"
        );
        let scrubbed = redact_sensitive_text(&raw, Some(Path::new("/home/alex")), Some("alex"), Some("alex-laptop"));
        assert!(scrubbed.contains("2560x1600@60.0Hz"), "monitor mode must not be redacted as email: {scrubbed}");
        assert!(!scrubbed.contains("/home/alex"), "home path leaked: {scrubbed}");
        assert!(!scrubbed.contains("alex-laptop"), "hostname leaked: {scrubbed}");
        assert!(!scrubbed.contains("F0:18:98:92:76:C7"), "MAC leaked: {scrubbed}");
        assert!(!scrubbed.contains("192.168.1.42"), "IP leaked: {scrubbed}");
        assert!(scrubbed.contains("127.0.0.1"), "loopback should remain visible");
        assert!(!scrubbed.contains("alex.smith@example.com"), "email leaked: {scrubbed}");
        assert!(!scrubbed.contains(&fake_tok), "token leaked: {scrubbed}");
        assert!(!scrubbed.contains("demo_placeholder_only"), "bearer leaked: {scrubbed}");
        assert!(!scrubbed.contains("FAKE_PEM_BODY_LINE"), "PEM key leaked: {scrubbed}");
        assert!(scrubbed.contains("ok_line=still_here"));
    }

    #[test]
    fn redacts_ipv6_spaced_toml_json_secrets_oauth_tokens_and_manifest_env() {
        let fake_jwt =
            ["eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "signatureplaceholder123"]
                .join(".");
        let fake_google = ["ya29", "a0AfH6SMFakeTokenPayload"].join(".");
        let raw = format!(
            "v6=2001:db8:85a3::8a2e:370:7334/64 ll=fe80::1ff:fe23:4567:890a%wlan0 lo=::1\n\
             password = \"super_secret_pw\"\n\
             secret = top_secret_val\n\
             {{\"client_secret\": \"cs_12345\", \"refresh_token\": \"rt_99999\"}}\n\
             --api-key=LEAK_FLAG\n\
             password: LEAK_YAML\n\
             {{\"api_key\": \"LEAK_JSON_API\"}}\n\
             MY_SECRET_KEY=LEAK_ENV\n\
             token=AAA111 password=hunter2\n\
             Größe: 5\n\
             Café_token=UTF8_LEAK\n\
             日本語: ok\n\
             gtok={fake_google} jwt={fake_jwt}\n"
        );
        let scrubbed = redact_sensitive_text(&raw, None, None, None);
        assert!(scrubbed.contains("Größe: 5"), "benign UTF-8 line altered: {scrubbed}");
        assert!(scrubbed.contains("日本語: ok"), "benign CJK line altered: {scrubbed}");
        assert!(!scrubbed.contains("UTF8_LEAK"), "UTF-8 prefixed token leaked: {scrubbed}");
        assert!(!scrubbed.contains("2001:db8"), "IPv6 leaked: {scrubbed}");
        assert!(!scrubbed.contains("fe80::1ff"), "link-local IPv6 leaked: {scrubbed}");
        assert!(scrubbed.contains("::1"), "IPv6 loopback should remain visible: {scrubbed}");
        assert!(!scrubbed.contains("super_secret_pw"), "spaced password leaked: {scrubbed}");
        assert!(!scrubbed.contains("top_secret_val"), "spaced secret leaked: {scrubbed}");
        assert!(!scrubbed.contains("cs_12345"), "JSON client_secret leaked: {scrubbed}");
        assert!(!scrubbed.contains("rt_99999"), "JSON refresh_token leaked: {scrubbed}");
        assert!(!scrubbed.contains("LEAK_FLAG"), "--api-key leaked: {scrubbed}");
        assert!(!scrubbed.contains("LEAK_YAML"), "YAML password leaked: {scrubbed}");
        assert!(!scrubbed.contains("LEAK_JSON_API"), "JSON api_key leaked: {scrubbed}");
        assert!(!scrubbed.contains("LEAK_ENV"), "MY_SECRET_KEY leaked: {scrubbed}");
        assert!(!scrubbed.contains("AAA111"), "earliest token on multi-secret line leaked: {scrubbed}");
        assert!(!scrubbed.contains("hunter2"), "second secret on multi-secret line leaked: {scrubbed}");
        assert!(!scrubbed.contains(&fake_google), "ya29 token leaked: {scrubbed}");
        assert!(!scrubbed.contains("signatureplaceholder123"), "JWT leaked: {scrubbed}");

        let manifest = "\
            app_id = \"demo\"\n\
            engine = \"wine11\"\n\
            executable = \"/home/alex/secret_dir/app.exe\"\n\
            args = [\"--api-key=leak_me\"]\n\
            [env]\n\
            MY_CUSTOM_TOKEN = \"do_not_leak\"\n";
        let safe = sanitize_app_manifest_for_diag(manifest);
        assert!(safe.contains("app_id = \"demo\""));
        assert!(safe.contains("engine = \"wine11\""));
        assert!(safe.contains("executable = \"app.exe\""));
        assert!(!safe.contains("leak_me"));
        assert!(!safe.contains("do_not_leak"));
        assert!(safe.contains("[env] (1 entries redacted)"));
    }

    #[test]
    fn redacts_pipewire_user_at_host_and_preserves_neodesk_package_names() {
        let sample = "\
PipeWire 'pipewire-0' [1.6.12, tester@neodesk, cookie: 2948102341]\n\
    32. pipewire                            [1.6.12, tester@neodesk, pid:810]\n\
Packages: neodesk 0.2.10-1, wine-neodesk 11.10.272-3, neodesk-shell\n";
        let scrubbed = redact_sensitive_text(sample, Some(Path::new("/home/tester")), Some("tester"), Some("neodesk"));
        assert!(!scrubbed.contains("tester"), "username leaked in PipeWire output: {scrubbed}");
        assert!(scrubbed.contains("<user>@<host>"), "expected <user>@<host> placeholder: {scrubbed}");
        assert!(scrubbed.contains("neodesk 0.2.10-1"), "default hostname clobbered package name: {scrubbed}");
        assert!(scrubbed.contains("wine-neodesk 11.10.272-3"), "default hostname clobbered wine-neodesk: {scrubbed}");
        assert!(scrubbed.contains("neodesk-shell"), "default hostname clobbered neodesk-shell: {scrubbed}");

        let custom_host =
            "Host: workbox\nPackages: workbox-tools 1.0, my.workbox.pkg\nPipeWire [1.6.12, tester@workbox]\n";
        let scrubbed2 = redact_sensitive_text(custom_host, None, Some("tester"), Some("workbox"));
        assert!(!scrubbed2.contains("tester"), "username leaked with custom host: {scrubbed2}");
        assert!(scrubbed2.contains("Host: <host>"), "standalone custom hostname should redact: {scrubbed2}");
        assert!(scrubbed2.contains("workbox-tools 1.0"), "hyphenated package name must stay intact: {scrubbed2}");
        assert!(scrubbed2.contains("my.workbox.pkg"), "dotted package name must stay intact: {scrubbed2}");
        assert!(scrubbed2.contains("<user>@<host>"), "user@custom-host must redact: {scrubbed2}");
    }

    #[test]
    fn writes_clean_tar_gz_bundle_and_cleans_staging() {
        let dir = std::env::temp_dir().join(format!("neodesk-diag-ut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("tempdir");
        let out = dir.join("test-diag.tar.gz");
        let diag = CollectedDiag {
            system: "NeoDesk 0.2.8".to_owned(),
            graphics: "Mesa Intel".to_owned(),
            hardware: "USB 001".to_owned(),
            hardware_json: "{}".to_owned(),
            runtimes: "Windows=1, Android=2".to_owned(),
            app_context: "Requested App Filter: VLC".to_owned(),
            journal: "clean".to_owned(),
        };
        let md = render_summary(&diag, true);
        assert!(md.contains("<details>"));
        assert!(md.contains("Requested App Filter: VLC"));
        let saved = write_bundle(&diag, &md, &out).expect("bundle");
        assert!(saved.is_file());
        let list = Command::new("tar").args(["-tzf"]).arg(&saved).output().expect("tar list");
        let listing = String::from_utf8_lossy(&list.stdout);
        assert!(listing.contains("summary.md"));
        assert!(listing.contains("hardware.json"));
        assert!(listing.contains("app-context.txt"));
        let _ = fs::remove_dir_all(&dir);
    }
}
