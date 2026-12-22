// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persistent Wi-Fi Hotspot profiles (`$XDG_CONFIG_HOME/neodesk/hotspot-profiles.toml`).
//!
//! Ships two carefully tuned built-in presets out of the box — **`Guest`** (isolated Internet-only
//! firewall zone, client-to-client AP isolation, bandwidth caps, max client & session limits) and
//! **`Private`** (full trusted LAN access, universal 2.4 GHz AP band, unlimited thresholds) — while
//! letting users edit them or create unlimited custom profiles shared seamlessly between the Top Bar
//! Network flyout and Settings → Network.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{self, XdgDirs};

/// Filename inside `$XDG_CONFIG_HOME/neodesk/`.
pub const FILE_NAME: &str = "hotspot-profiles.toml";
/// Built-in Guest profile identifier.
pub const GUEST_ID: &str = "guest";
/// Built-in Private profile identifier.
pub const PRIVATE_ID: &str = "private";
/// Maximum Wi-Fi SSID byte length (IEEE 802.11).
pub const MAX_SSID_BYTES: usize = 32;
/// Maximum configurable bandwidth threshold in Mbps (`0` = unlimited).
pub const MAX_BANDWIDTH_MBPS: u32 = 10_000;

/// One saved Wi-Fi Hotspot profile with security, privacy, and threshold limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotspotProfile {
    /// Stable slug identifier (`"guest"`, `"private"`, or slugified custom name).
    pub id: String,
    /// Human-readable display name shown in the flyout & Settings.
    pub name: String,
    /// Built-in profiles (`guest`, `private`) can be edited or reset, never deleted.
    pub builtin: bool,
    /// Broadcast Wi-Fi SSID (network name).
    pub ssid: String,
    /// Passphrase for WPA2/WPA3 (empty generates one automatically on start).
    pub passphrase: String,
    /// `"wpa2"`, `"wpa3"`, or `"open"`.
    pub security: String,
    /// `"auto"`, `"a"` (5 GHz), or `"bg"` (2.4 GHz).
    pub band: String,
    /// Hide SSID beacon (stealth network).
    pub hidden_ssid: bool,
    /// Prevent connected Wi-Fi clients from talking directly to each other (`ap-isolation`).
    pub ap_isolation: bool,
    /// Privacy & `firewalld` access level: `"isolated"`, `"lan"`, or `"trusted"`.
    pub access_level: String,
    /// Downstream cap toward connected clients in Mbps (`0` = unlimited).
    pub download_mbps: u32,
    /// Upstream cap from connected clients in Mbps (`0` = unlimited).
    pub upload_mbps: u32,
    /// Maximum simultaneous connected devices (`0` = unlimited).
    pub max_clients: u32,
    /// Auto-stop timer in minutes (`0` = no time limit).
    pub auto_stop_minutes: u32,
}

impl Default for HotspotProfile {
    fn default() -> Self {
        Self::private("NeoDesk")
    }
}

impl HotspotProfile {
    /// Built-in **`Guest`** preset: isolated Internet-only access, AP client isolation, 25/10 Mbps cap,
    /// max 5 devices, 120-minute auto-stop.
    #[must_use]
    pub fn guest(host: &str) -> Self {
        let ssid: String = format!("{host}-Guest").chars().take(MAX_SSID_BYTES).collect();
        Self {
            id: GUEST_ID.to_owned(),
            name: "Guest".to_owned(),
            builtin: true,
            ssid,
            passphrase: String::new(),
            security: "wpa2".to_owned(),
            band: "auto".to_owned(),
            hidden_ssid: false,
            ap_isolation: true,
            access_level: "isolated".to_owned(),
            download_mbps: 25,
            upload_mbps: 10,
            max_clients: 5,
            auto_stop_minutes: 120,
        }
    }

    /// Built-in **`Private`** preset: full trusted LAN permissions, universal 2.4 GHz AP band
    /// (always beacons cleanly under default `00` regulatory domain), zero caps.
    #[must_use]
    pub fn private(host: &str) -> Self {
        let ssid: String = format!("{host}-Private").chars().take(MAX_SSID_BYTES).collect();
        Self {
            id: PRIVATE_ID.to_owned(),
            name: "Private".to_owned(),
            builtin: true,
            ssid,
            passphrase: String::new(),
            security: "wpa2".to_owned(),
            band: "bg".to_owned(),
            hidden_ssid: false,
            ap_isolation: false,
            access_level: "trusted".to_owned(),
            download_mbps: 0,
            upload_mbps: 0,
            max_clients: 0,
            auto_stop_minutes: 0,
        }
    }

    /// Concise human-readable summary of this profile's permissions and active limits.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let access = match self.access_level.as_str() {
            "trusted" => "Full access",
            "lan" => "Home LAN",
            _ => "Isolated",
        };
        parts.push(access.to_owned());
        if self.ap_isolation {
            parts.push("Client isolation".to_owned());
        }
        match self.band.as_str() {
            "a" => parts.push("5 GHz".to_owned()),
            "bg" => parts.push("2.4 GHz".to_owned()),
            _ => {}
        }
        if self.download_mbps > 0 || self.upload_mbps > 0 {
            let down = if self.download_mbps > 0 { format!("{}M↓", self.download_mbps) } else { "∞↓".to_owned() };
            let up = if self.upload_mbps > 0 { format!("{}M↑", self.upload_mbps) } else { "∞↑".to_owned() };
            parts.push(format!("{down}/{up}"));
        } else {
            parts.push("Unlimited speed".to_owned());
        }
        if self.max_clients > 0 {
            parts.push(format!("Max {} devices", self.max_clients));
        }
        if self.auto_stop_minutes > 0 {
            parts.push(format!("{}m limit", self.auto_stop_minutes));
        }
        parts.join(" · ")
    }

    /// Validate fields and clamp out-of-range values; returns a human error message when invalid.
    ///
    /// # Errors
    /// Returns a human-readable validation error string.
    pub fn validate(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("enter a profile name first".to_owned());
        }
        let ssid = self.ssid.trim();
        if ssid.is_empty() {
            return Err("enter a Wi-Fi network name (SSID) first".to_owned());
        }
        if ssid.len() > MAX_SSID_BYTES {
            return Err(format!("Wi-Fi network name must be at most {MAX_SSID_BYTES} bytes"));
        }
        if !matches!(self.security.as_str(), "wpa2" | "wpa3" | "open") {
            return Err("security must be wpa2, wpa3, or open".to_owned());
        }
        if self.security != "open" && !self.passphrase.is_empty() {
            let len = self.passphrase.chars().count();
            if !(8..=63).contains(&len) {
                return Err("Wi-Fi passphrase must be 8 to 63 characters (or blank to auto-generate)".to_owned());
            }
        }
        if !matches!(self.band.as_str(), "auto" | "a" | "bg") {
            return Err("band must be auto, a (5 GHz), or bg (2.4 GHz)".to_owned());
        }
        if !matches!(self.access_level.as_str(), "isolated" | "lan" | "trusted") {
            return Err("access level must be isolated, lan, or trusted".to_owned());
        }
        if self.download_mbps > MAX_BANDWIDTH_MBPS || self.upload_mbps > MAX_BANDWIDTH_MBPS {
            return Err(format!("bandwidth limits must be 0–{MAX_BANDWIDTH_MBPS} Mbps"));
        }
        Ok(())
    }
}

/// Convert a custom profile display name into a clean filesystem/TOML-safe slug ID.
#[must_use]
pub fn slugify_profile_id(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-').to_owned();
    if trimmed.is_empty() { "custom".to_owned() } else { trimmed }
}

/// Persistent collection of built-in and custom Wi-Fi Hotspot profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotspotProfileStore {
    /// Currently selected / most recently used profile ID.
    pub active_profile_id: String,
    /// Ordered list of profiles (`Guest`, `Private`, followed by custom profiles).
    pub profiles: Vec<HotspotProfile>,
}

impl Default for HotspotProfileStore {
    fn default() -> Self {
        Self::defaults_for_host(&local_hostname())
    }
}

fn local_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "NeoDesk".to_owned())
}

impl HotspotProfileStore {
    /// Built-in default store (`Guest` + `Private`) customised with `host`.
    #[must_use]
    pub fn defaults_for_host(host: &str) -> Self {
        Self {
            active_profile_id: PRIVATE_ID.to_owned(),
            profiles: vec![HotspotProfile::guest(host), HotspotProfile::private(host)],
        }
    }

    /// Canonical path to `$XDG_CONFIG_HOME/neodesk/hotspot-profiles.toml`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join(paths::APP_NAME).join(FILE_NAME)
    }

    /// Load profiles from `path`, ensuring built-in `Guest` and `Private` always exist.
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        let host = local_hostname();
        let mut store = fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_else(|| Self::defaults_for_host(&host));
        if !store.profiles.iter().any(|p| p.id == GUEST_ID) {
            store.profiles.insert(0, HotspotProfile::guest(&host));
        }
        if !store.profiles.iter().any(|p| p.id == PRIVATE_ID) {
            let pos = usize::from(store.profiles.first().is_some_and(|p| p.id == GUEST_ID));
            store.profiles.insert(pos, HotspotProfile::private(&host));
        }
        if !store.profiles.iter().any(|p| p.id == store.active_profile_id) {
            PRIVATE_ID.clone_into(&mut store.active_profile_id);
        }
        store
    }

    /// Atomically persist profiles to `path` with `0600` permissions (since passphrases may be saved).
    ///
    /// # Errors
    /// Returns an I/O or serialization error string.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| format!("could not serialize hotspot profiles: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        let _ = fs::remove_file(&tmp);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        file.write_all(body.as_bytes()).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        drop(file);
        fs::rename(&tmp, path).map_err(|e| format!("could not save {}: {e}", path.display()))
    }

    /// Find a profile by `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&HotspotProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Currently active/selected profile (always falls back to the first profile).
    #[must_use]
    pub fn active(&self) -> &HotspotProfile {
        self.get(&self.active_profile_id).unwrap_or(&self.profiles[0])
    }

    /// Insert or update `profile` (auto-generating a unique slug ID if empty) and return its final ID.
    ///
    /// # Errors
    /// Returns a validation error if `profile` is invalid.
    pub fn upsert(&mut self, mut profile: HotspotProfile) -> Result<String, String> {
        profile.validate()?;
        if profile.id.trim().is_empty() {
            let base = slugify_profile_id(&profile.name);
            let mut candidate = base.clone();
            let mut n = 2_u32;
            while self.profiles.iter().any(|p| p.id == candidate) {
                candidate = format!("{base}-{n}");
                n += 1;
            }
            profile.id = candidate;
            profile.builtin = false;
        }
        let id = profile.id.clone();
        if let Some(slot) = self.profiles.iter_mut().find(|p| p.id == id) {
            profile.builtin = slot.builtin;
            *slot = profile;
        } else {
            self.profiles.push(profile);
        }
        self.active_profile_id.clone_from(&id);
        Ok(id)
    }

    /// Delete a custom profile by `id` (refuses built-in `Guest` / `Private` profiles).
    ///
    /// # Errors
    /// Returns an error if the profile is built-in or does not exist.
    pub fn delete(&mut self, id: &str) -> Result<String, String> {
        let Some(pos) = self.profiles.iter().position(|p| p.id == id) else {
            return Err("hotspot profile not found".to_owned());
        };
        if self.profiles[pos].builtin {
            return Err("built-in Guest and Private profiles cannot be deleted (you can edit them instead)".to_owned());
        }
        let removed = self.profiles.remove(pos);
        if self.active_profile_id == id {
            PRIVATE_ID.clone_into(&mut self.active_profile_id);
        }
        Ok(removed.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_ship_guest_with_limits_and_private_with_full_performance() {
        let store = HotspotProfileStore::defaults_for_host("NeoBox");
        let guest = store.get(GUEST_ID).expect("guest profile");
        assert_eq!(guest.ssid, "NeoBox-Guest");
        assert_eq!(guest.access_level, "isolated");
        assert!(guest.ap_isolation);
        assert_eq!((guest.download_mbps, guest.upload_mbps, guest.max_clients), (25, 10, 5));
        assert!(guest.summary().contains("Isolated"));
        assert!(guest.summary().contains("25M↓/10M↑"));

        let priv_p = store.get(PRIVATE_ID).expect("private profile");
        assert_eq!(priv_p.ssid, "NeoBox-Private");
        assert_eq!(priv_p.access_level, "trusted");
        assert!(!priv_p.ap_isolation);
        assert_eq!(priv_p.band, "bg");
        assert_eq!((priv_p.download_mbps, priv_p.upload_mbps, priv_p.max_clients), (0, 0, 0));
        assert!(priv_p.summary().contains("Full access"));
        assert!(priv_p.summary().contains("Unlimited speed"));
    }

    #[test]
    fn custom_profiles_persist_round_trip_with_0600_mode_and_protect_builtins() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("neodesk/hotspot-profiles.toml");
        let mut store = HotspotProfileStore::load_or_default(&path);

        let custom = HotspotProfile {
            id: String::new(),
            name: "Gaming LAN".to_owned(),
            builtin: false,
            ssid: "NeoDesk-LAN".to_owned(),
            passphrase: "GamePass2026".to_owned(),
            security: "wpa3".to_owned(),
            band: "a".to_owned(),
            hidden_ssid: false,
            ap_isolation: false,
            access_level: "lan".to_owned(),
            download_mbps: 100,
            upload_mbps: 50,
            max_clients: 8,
            auto_stop_minutes: 0,
        };
        let id = store.upsert(custom).expect("upsert custom");
        assert_eq!(id, "gaming-lan");
        store.save(&path).expect("save");

        let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let reloaded = HotspotProfileStore::load_or_default(&path);
        assert_eq!(reloaded.active_profile_id, "gaming-lan");
        let loaded = reloaded.get("gaming-lan").expect("reloaded custom");
        assert_eq!(loaded.download_mbps, 100);
        assert_eq!(loaded.security, "wpa3");

        let mut mutable = reloaded;
        assert!(mutable.delete(GUEST_ID).is_err());
        assert_eq!(mutable.delete("gaming-lan"), Ok("Gaming LAN".to_owned()));
        assert!(mutable.get("gaming-lan").is_none());
    }
}
