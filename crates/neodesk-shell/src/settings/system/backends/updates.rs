//! Arch Linux system updates backend for `Settings → System updates`.
//!
//! Uses non-root `checkupdates` (with `pacman -Qu` fallback) to list pending package upgrades without touching the
//! system pacman database, and opens an interactive terminal for transparent user-confirmed `sudo pacman -Syu`.

use std::process::Command;

use crate::settings::controls::{Res, SettingError};

/// One upgradable Arch package parsed from `checkupdates` / `pacman -Qu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpdate {
    /// Package name (`"linux"`, `"hyprland"`, ...).
    pub package: String,
    /// Currently installed version.
    pub current: String,
    /// Available new version.
    pub next: String,
}

/// Parse lines of the form `<pkg> <old> -> <new>` produced by `checkupdates` or `pacman -Qu`.
#[must_use]
pub fn parse_updates_output(output: &str) -> Vec<PendingUpdate> {
    let mut out = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "->" {
            out.push(PendingUpdate {
                package: parts[0].to_owned(),
                current: parts[1].to_owned(),
                next: parts[3].to_owned(),
            });
        }
    }
    out.sort_by(|a, b| a.package.cmp(&b.package));
    out
}

/// Backend trait for `Settings → System updates`.
pub trait UpdatesBackend {
    /// Query pending package upgrades.
    ///
    /// # Errors
    /// Package manager query failed unexpectedly.
    fn pending_updates(&self) -> Res<Vec<PendingUpdate>>;
    /// Launch interactive terminal upgrade (`sudo pacman -Syu`).
    ///
    /// # Errors
    /// Terminal could not be started.
    fn launch_upgrade(&self) -> Res<String>;
}

/// Live Arch Linux pacman backend.
#[derive(Default)]
pub struct ArchUpdatesBackend;

impl UpdatesBackend for ArchUpdatesBackend {
    fn pending_updates(&self) -> Res<Vec<PendingUpdate>> {
        // Prefer `checkupdates` (non-root safe, uses a temp sync copy). Exit code 2 means up to date.
        if let Ok(out) = Command::new("checkupdates").output() {
            let code = out.status.code().unwrap_or(1);
            if code == 0 {
                return Ok(parse_updates_output(&String::from_utf8_lossy(&out.stdout)));
            }
            if code == 2 {
                return Ok(Vec::new());
            }
        }
        // Fallback: local `pacman -Qu` (exit code 1 with empty stderr means up to date).
        let out = Command::new("pacman")
            .arg("-Qu")
            .output()
            .map_err(|err| SettingError(format!("pacman is not available: {err}")))?;
        if out.status.success() {
            Ok(parse_updates_output(&String::from_utf8_lossy(&out.stdout)))
        } else {
            Ok(Vec::new())
        }
    }

    fn launch_upgrade(&self) -> Res<String> {
        let argv = ["neodesk-terminal", "-e", "sudo", "pacman", "-Syu"].map(str::to_owned);
        neodesk_core::launching::spawn_here(&argv)
            .or_else(|_| Command::new("neodesk-terminal").args(["-e", "sudo", "pacman", "-Syu"]).spawn().map(|_| ()))
            .map_err(|err| SettingError(format!("could not open NeoDesk Terminal for system upgrade: {err}")))?;
        Ok("Opened NeoDesk Terminal to run system update".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_updates_extracts_sorted_package_versions() {
        let sample = "\
mesa 25.0.1-1 -> 25.0.2-1
hyprland 0.56.1-1 -> 0.56.2-1
ignoring malformed line
";
        let updates = parse_updates_output(sample);
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates[0],
            PendingUpdate {
                package: "hyprland".to_owned(),
                current: "0.56.1-1".to_owned(),
                next: "0.56.2-1".to_owned(),
            }
        );
        assert_eq!(updates[1].package, "mesa");
    }
}
