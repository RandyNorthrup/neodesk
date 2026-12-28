// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! CUPS printers & print-queue backend for `Settings → Printers & scanners`.

use std::cell::RefCell;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt as _;

use crate::settings::controls::{Res, SettingError};

const DISCOVER_CACHE_TTL: Duration = Duration::from_secs(15);
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(3);

/// A configured CUPS printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    /// CUPS queue name (e.g. `"Brother_HL"`).
    pub name: String,
    /// Human-readable status summary (`"Idle"`, `"Printing"`, `"Paused"`).
    pub status: String,
    /// Whether the queue is currently enabled.
    pub enabled: bool,
    /// Whether this printer is the user/system default.
    pub is_default: bool,
}

/// An active CUPS print job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintJob {
    /// Job identifier (e.g. `"Brother_HL-42"`).
    pub id: String,
    /// Owner username.
    pub owner: String,
    /// Job size in bytes (display text).
    pub size: String,
}

/// Validate a CUPS printer name (`[A-Za-z0-9._-]+`, 1..=64 chars).
#[must_use]
pub fn is_valid_printer_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// A printer discovered automatically on the local network or USB (`lpinfo -v`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPrinter {
    /// Clean suggested CUPS queue name (valid per [`is_valid_printer_name`]).
    pub queue_name: String,
    /// Human-friendly printer label.
    pub label: String,
    /// Device URI (`ipp://`, `ipps://`, `dnssd://`, `socket://`, `usb://`).
    pub uri: String,
}

/// Validate a CUPS device URI (`ipp://`, `ipps://`, `dnssd://`, `socket://`, `usb://`, `lpd://`).
#[must_use]
pub fn is_valid_printer_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    ["ipp://", "ipps://", "dnssd://", "socket://", "usb://", "lpd://"].iter().any(|p| trimmed.starts_with(p))
}

fn sanitize_queue_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_us = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            if out.is_empty() && ch == '-' {
                continue;
            }
            out.push(ch);
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() { "Network_Printer".to_owned() } else { trimmed }
}

fn decode_uri_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
            && (val.is_ascii_graphic() || val == b' ')
        {
            out.push(char::from(val));
            i += 3;
            continue;
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    out
}

/// Parse `lpinfo -v` output into concrete network/USB [`DiscoveredPrinter`]s (ignoring bare scheme stubs).
#[must_use]
pub fn parse_discovered_printers(output: &str) -> Vec<DiscoveredPrinter> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(class), Some(uri)) = (parts.next(), parts.next()) else { continue };
        if !matches!(class, "network" | "direct") || !is_valid_printer_uri(uri) {
            continue;
        }
        // Skip generic backend stubs like `network ipp` (already excluded by `://`) or bare `ipp://`
        let after_scheme = uri.split_once("://").map_or("", |(_, r)| r);
        if after_scheme.is_empty() || !seen.insert(uri.to_owned()) {
            continue;
        }
        let raw_label = if uri.starts_with("dnssd://") {
            decode_uri_label(after_scheme.split("._").next().unwrap_or(after_scheme))
        } else if uri.starts_with("usb://") {
            decode_uri_label(after_scheme.split('?').next().unwrap_or(after_scheme)).replace('/', " ")
        } else {
            after_scheme.split('/').next().unwrap_or(after_scheme).to_owned()
        };
        let label = raw_label.trim().to_owned();
        let display = if label.is_empty() { uri.to_owned() } else { label };
        let queue_name = sanitize_queue_name(&display);
        out.push(DiscoveredPrinter { queue_name, label: display, uri: uri.to_owned() });
    }
    out
}

/// Parse `lpstat -p -d` output into a list of [`Printer`]s.
#[must_use]
pub fn parse_printers(output: &str) -> Vec<Printer> {
    let mut default_name: Option<String> = None;
    let mut printers = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("system default destination:") {
            let name = rest.trim();
            if !name.is_empty() {
                default_name = Some(name.to_owned());
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("printer ") {
            let mut parts = rest.split_whitespace();
            let Some(name) = parts.next() else { continue };
            let rest_lower = rest.to_ascii_lowercase();
            let enabled = !rest_lower.contains("disabled");
            let status = if !enabled {
                "Paused".to_owned()
            } else if rest_lower.contains("now printing") {
                "Printing".to_owned()
            } else {
                "Idle".to_owned()
            };
            printers.push(Printer { name: name.to_owned(), status, enabled, is_default: false });
        }
    }
    if let Some(def) = default_name {
        for p in &mut printers {
            if p.name == def {
                p.is_default = true;
            }
        }
    }
    printers
}

/// Parse `lpstat -o` output into active [`PrintJob`]s.
#[must_use]
pub fn parse_jobs(output: &str) -> Vec<PrintJob> {
    let mut jobs = Vec::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(id), Some(owner), Some(size)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        jobs.push(PrintJob { id: id.to_owned(), owner: owner.to_owned(), size: format!("{size} B") });
    }
    jobs
}

/// Backend operations for `Settings → Printers & scanners`.
pub trait PrintersBackend {
    /// Configured CUPS printers.
    ///
    /// # Errors
    /// CUPS is not installed or unreachable.
    fn printers(&self) -> Res<Vec<Printer>>;
    /// Active print jobs.
    ///
    /// # Errors
    /// CUPS is unreachable.
    fn jobs(&self) -> Res<Vec<PrintJob>>;
    /// Set default destination.
    ///
    /// # Errors
    /// Printer name invalid or CUPS refused.
    fn set_default(&self, name: &str) -> Res<String>;
    /// Enable or pause a queue.
    ///
    /// # Errors
    /// Printer name invalid or CUPS refused.
    fn set_enabled(&self, name: &str, enabled: bool) -> Res<String>;
    /// Submit a CUPS test page.
    ///
    /// # Errors
    /// Printer name invalid or test print failed.
    fn print_test_page(&self, name: &str) -> Res<String>;
    /// Cancel a print job.
    ///
    /// # Errors
    /// Job ID invalid or cancel failed.
    fn cancel_job(&self, id: &str) -> Res<String>;
    /// Add an IPP/network printer using driverless `everywhere` PPD.
    ///
    /// # Errors
    /// Invalid name/URI or `lpadmin` failed.
    fn add_printer(&self, name: &str, uri: &str) -> Res<String>;
    /// Printers discovered on the local network or USB (`lpinfo -v`).
    ///
    /// # Errors
    /// Discovery tool unavailable.
    fn discovered_printers(&self) -> Res<Vec<DiscoveredPrinter>> {
        Ok(Vec::new())
    }
    /// Remove a configured printer.
    ///
    /// # Errors
    /// Invalid name or `lpadmin` failed.
    fn remove_printer(&self, name: &str) -> Res<String>;
}

/// Live CUPS CLI backend.
#[derive(Default)]
pub struct CupsBackend {
    discovery_cache: RefCell<Option<(Instant, Vec<DiscoveredPrinter>)>>,
}

fn run_cmd(program: &str, args: &[&str]) -> Res<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|err| SettingError(format!("CUPS tool `{program}` is not installed: {err}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        if detail.contains("No destinations added") {
            return Ok(String::new());
        }
        return Err(SettingError(if detail.is_empty() {
            format!("`{program}` exited with status {}", out.status)
        } else {
            detail
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl PrintersBackend for CupsBackend {
    fn printers(&self) -> Res<Vec<Printer>> {
        let out = run_cmd("lpstat", &["-p", "-d"])?;
        Ok(parse_printers(&out))
    }

    fn jobs(&self) -> Res<Vec<PrintJob>> {
        let out = run_cmd("lpstat", &["-o"])?;
        Ok(parse_jobs(&out))
    }

    fn set_default(&self, name: &str) -> Res<String> {
        if !is_valid_printer_name(name) {
            return Err(SettingError::new("invalid printer name"));
        }
        run_cmd("lpoptions", &["-d", name])?;
        Ok(format!("{name} set as default printer"))
    }

    fn set_enabled(&self, name: &str, enabled: bool) -> Res<String> {
        if !is_valid_printer_name(name) {
            return Err(SettingError::new("invalid printer name"));
        }
        let tool = if enabled { "cupsenable" } else { "cupsdisable" };
        run_cmd(tool, &[name])?;
        Ok(format!("{name} {}", if enabled { "resumed" } else { "paused" }))
    }

    fn print_test_page(&self, name: &str) -> Res<String> {
        if !is_valid_printer_name(name) {
            return Err(SettingError::new("invalid printer name"));
        }
        run_cmd("lp", &["-d", name, "/usr/share/cups/data/testprint"])?;
        Ok(format!("Sent test page to {name}"))
    }

    fn cancel_job(&self, id: &str) -> Res<String> {
        if !is_valid_printer_name(id) {
            return Err(SettingError::new("invalid job id"));
        }
        run_cmd("cancel", &[id])?;
        Ok(format!("Canceled print job {id}"))
    }

    fn add_printer(&self, name: &str, uri: &str) -> Res<String> {
        if !is_valid_printer_name(name) {
            return Err(SettingError::new("printer name may contain only letters, digits, ., _, and -"));
        }
        if !is_valid_printer_uri(uri) {
            return Err(SettingError::new("printer URI must start with ipp://, ipps://, socket://, usb://, or lpd://"));
        }
        run_cmd("lpadmin", &["-p", name, "-E", "-v", uri.trim(), "-m", "everywhere"])?;
        Ok(format!("Added printer {name}"))
    }

    fn discovered_printers(&self) -> Res<Vec<DiscoveredPrinter>> {
        if let Some((when, cached)) = self.discovery_cache.borrow().as_ref()
            && when.elapsed() < DISCOVER_CACHE_TTL
        {
            return Ok(cached.clone());
        }
        let mut child = Command::new("lpinfo")
            .args(["--timeout", "2", "-v"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| SettingError(format!("CUPS tool `lpinfo` is not installed: {err}")))?;
        let found = match child.wait_timeout(DISCOVER_TIMEOUT) {
            Ok(Some(status)) if status.success() => {
                let mut buf = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut out, &mut buf);
                }
                parse_discovered_printers(&buf)
            }
            Ok(Some(_)) => Vec::new(),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Vec::new()
            }
        };
        self.discovery_cache.replace(Some((Instant::now(), found.clone())));
        Ok(found)
    }

    fn remove_printer(&self, name: &str) -> Res<String> {
        if !is_valid_printer_name(name) {
            return Err(SettingError::new("invalid printer name"));
        }
        run_cmd("lpadmin", &["-x", name])?;
        Ok(format!("Removed printer {name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lpstat_parsers_extract_default_status_and_jobs() {
        let raw = "\
printer Brother_HL is idle.  enabled since Thu 04 Dec 2026 09:00:00 AM
printer Office_Laser disabled since Thu 04 Dec 2026 08:00:00 AM -
\tPaused
system default destination: Brother_HL
";
        let list = parse_printers(raw);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Brother_HL");
        assert!(list[0].is_default);
        assert!(list[0].enabled);
        assert_eq!(list[1].name, "Office_Laser");
        assert!(!list[1].enabled);
        assert_eq!(list[1].status, "Paused");

        let jobs = parse_jobs("Brother_HL-42 alex 2048 Thu 04 Dec 2026 09:05:00 AM\n");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "Brother_HL-42");
        assert_eq!(jobs[0].owner, "alex");
    }

    #[test]
    fn printer_name_and_uri_validators_reject_injection() {
        assert!(is_valid_printer_name("Brother_HL-2350"));
        assert!(!is_valid_printer_name("-x"));
        assert!(!is_valid_printer_name("foo; rm -rf /"));
        assert!(is_valid_printer_uri("ipp://192.168.1.50/ipp/print"));
        assert!(!is_valid_printer_uri("file:///etc/passwd"));
    }
}
