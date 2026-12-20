// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! CUPS printers & print-queue backend for `Settings → Printers & scanners`.

use std::process::Command;

use crate::settings::controls::{Res, SettingError};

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

/// Validate a CUPS device URI (`ipp://`, `ipps://`, `socket://`, `usb://`, `lpd://`).
#[must_use]
pub fn is_valid_printer_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    ["ipp://", "ipps://", "socket://", "usb://", "lpd://"].iter().any(|p| trimmed.starts_with(p))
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
    /// Remove a configured printer.
    ///
    /// # Errors
    /// Invalid name or `lpadmin` failed.
    fn remove_printer(&self, name: &str) -> Res<String>;
}

/// Live CUPS CLI backend.
#[derive(Default)]
pub struct CupsBackend;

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
        Ok(format!("Cancelled print job {id}"))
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

        let jobs = parse_jobs("Brother_HL-42 randy 2048 Thu 04 Dec 2026 09:05:00 AM\n");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "Brother_HL-42");
        assert_eq!(jobs[0].owner, "randy");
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
