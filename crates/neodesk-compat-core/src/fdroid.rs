// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust signed F-Droid & `IzzyOnDroid` (`index-v2.json` + `entry.jar`) repository engine (`#186`).
//!
//! Supports official F-Droid, `IzzyOnDroid`, Guardian Project, and user-added F-Droid v2 repos
//! using identical cryptographic verification:
//! 1. Signer X.509 certificate SHA-256 fingerprint pinned per repository.
//! 2. PKCS#7 CMS signature over `META-INF/*.SF` verified via `openssl cms -verify`.
//! 3. `MANIFEST.MF` SHA-256 digest checked against `SHA-256-Digest-Manifest` in `META-INF/*.SF`.
//! 4. `entry.json` SHA-256 digest checked against `MANIFEST.MF`.
//! 5. `index-v2.json` hex SHA-256 checked against `entry.json.index.sha256`.
//! 6. Downloaded `.apk` hex SHA-256 checked against the selected version's `file.sha256`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Official F-Droid repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const FDROID_CERT_SHA256: &str = "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab";
/// Official `IzzyOnDroid` repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const IZZYONDROID_CERT_SHA256: &str = "3bf0d6abfeae2f401707b6d966be743bf0eee49c2561b9ba39073711f628937a";
/// Official Guardian Project repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const GUARDIAN_CERT_SHA256: &str = "b7c2eefd8dac7806af67dfcd92eb18126bc08312a7f2d6f3862e46013c7a6135";

/// Configured F-Droid v2 repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepo {
    /// Short CLI identifier (e.g. `"fdroid"`, `"izzyondroid"`).
    pub id: String,
    /// Human-readable repository display name.
    pub name: String,
    /// Base HTTPS URL ending without a trailing slash (e.g. `"https://f-droid.org/repo"`).
    pub base_url: String,
    /// Pinned X.509 signing certificate SHA-256 fingerprint (64 lowercase hex chars).
    pub cert_sha256: String,
    /// Whether this repository is enabled for `update` / `search` / `install`.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Persisted list of configured F-Droid repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepoConfig {
    /// Repositories ordered by priority.
    pub repos: Vec<FdroidRepo>,
}

impl Default for FdroidRepoConfig {
    fn default() -> Self {
        Self {
            repos: vec![
                FdroidRepo {
                    id: "fdroid".to_owned(),
                    name: "F-Droid".to_owned(),
                    base_url: "https://f-droid.org/repo".to_owned(),
                    cert_sha256: FDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
                FdroidRepo {
                    id: "izzyondroid".to_owned(),
                    name: "IzzyOnDroid".to_owned(),
                    base_url: "https://apt.izzysoft.de/fdroid/repo".to_owned(),
                    cert_sha256: IZZYONDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
            ],
        }
    }
}

impl FdroidRepoConfig {
    /// Config file path under `$XDG_CONFIG_HOME/neodesk/fdroid-repos.toml`.
    #[must_use]
    pub fn config_path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join("neodesk/fdroid-repos.toml")
    }

    /// Cache directory for verified `index-v2.json` files (`$XDG_CACHE_HOME/neodesk/fdroid`).
    #[must_use]
    pub fn cache_dir(dirs: &XdgDirs) -> PathBuf {
        dirs.cache_home.join("neodesk/fdroid")
    }

    /// Load repository config, falling back to default F-Droid + `IzzyOnDroid` if missing.
    ///
    /// # Errors
    /// Returns an error if the config file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
    }

    /// Save repository config atomically.
    ///
    /// # Errors
    /// Returns an error if writing fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| format!("serialize fdroid repos: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
    }
}

/// Normalize a SHA-256 fingerprint (strip colons/whitespace, lowercase, validate 64 hex chars).
///
/// # Errors
/// Returns an error if the fingerprint is not 64 hex characters.
pub fn normalize_sha256(raw: &str) -> Result<String, String> {
    let cleaned: String =
        raw.chars().filter(|c| !matches!(c, ':' | ' ' | '\t' | '\r' | '\n')).map(|c| c.to_ascii_lowercase()).collect();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid SHA-256 hex digest: {raw:?}"));
    }
    Ok(cleaned)
}

/// Validate an F-Droid repo ID (`[a-z0-9_-]{1,48}`).
#[must_use]
pub fn is_valid_repo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Parsed `entry.json` inside a signed `entry.jar`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidEntry {
    /// Repository timestamp in milliseconds since Unix epoch.
    pub timestamp: u64,
    /// Relative index file path (e.g. `"/index-v2.json"`).
    pub index_name: String,
    /// Expected hex SHA-256 digest of the index file.
    pub index_sha256: String,
    /// Expected byte length of the index file.
    pub index_size: u64,
    /// Number of packages announced in the index.
    pub num_packages: u64,
}

/// Parse `entry.json` from an F-Droid v2 `entry.jar`.
///
/// # Errors
/// Returns an error if required fields (`index.name`, `index.sha256`) are missing or invalid.
pub fn parse_entry_json(raw: &str) -> Result<FdroidEntry, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("parse entry.json: {e}"))?;
    let timestamp = v.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
    let idx = v.get("index").ok_or_else(|| "entry.json missing 'index' object".to_owned())?;
    let index_name = idx
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !s.contains(".."))
        .ok_or_else(|| "entry.json missing valid index.name".to_owned())?
        .to_owned();
    let index_sha256 = normalize_sha256(
        idx.get("sha256").and_then(Value::as_str).ok_or_else(|| "entry.json missing index.sha256".to_owned())?,
    )?;
    let index_size = idx.get("size").and_then(Value::as_u64).unwrap_or(0);
    let num_packages = idx.get("numPackages").and_then(Value::as_u64).unwrap_or(0);
    Ok(FdroidEntry { timestamp, index_name, index_sha256, index_size, num_packages })
}

/// Extract a named header value from a JAR `MANIFEST.MF` or `*.SF` file (handling line continuations).
#[must_use]
pub fn parse_jar_manifest_header(text: &str, section_name: Option<&str>, header: &str) -> Option<String> {
    let mut current_section: Option<String> = None;
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(cont) = line.strip_prefix(' ') {
            if let Some(last) = lines.last_mut() {
                last.push_str(cont);
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    for line in lines {
        if line.is_empty() {
            current_section = Some(String::new());
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("Name") {
                current_section = Some(val.to_owned());
                continue;
            }
            let section_matches = match (section_name, current_section.as_deref()) {
                (None, None | Some("")) => true,
                (Some(want), Some(cur)) => cur == want,
                _ => false,
            };
            if section_matches && key.eq_ignore_ascii_case(header) {
                return Some(val.to_owned());
            }
        }
    }
    None
}

/// Single APK release entry in an F-Droid `index-v2.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidRelease {
    /// APK version name (e.g. `"3.4.3"`).
    pub version_name: String,
    /// Monotonic Android `versionCode`.
    pub version_code: i64,
    /// Relative download path inside the repo (e.g. `"/com.beemdevelopment.aegis_74.apk"`).
    pub file_name: String,
    /// Expected hex SHA-256 of the APK.
    pub sha256: String,
    /// Byte size of the APK.
    pub size: u64,
    /// Supported native ABIs (`empty` means architecture-independent / universal Java/Kotlin APK).
    pub native_abis: Vec<String>,
    /// Minimum Android API level.
    pub min_sdk: u32,
}

/// Summary of an application from an F-Droid v2 index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidPackage {
    /// Source repository ID (e.g. `"fdroid"` or `"izzyondroid"`).
    pub repo_id: String,
    /// Repository base URL for resolving `file_name`.
    pub repo_base_url: String,
    /// Android package ID (e.g. `"com.beemdevelopment.aegis"`).
    pub package_id: String,
    /// Localized display name.
    pub name: String,
    /// Localized short summary.
    pub summary: String,
    /// SPDX license string if present.
    pub license: String,
    /// Categories list.
    pub categories: Vec<String>,
    /// Optional relative icon path inside the repo (e.g. `"/icons/com.example.png"`).
    pub icon_name: Option<String>,
    /// Optional expected hex SHA-256 of the repository icon.
    pub icon_sha256: Option<String>,
    /// Available APK releases.
    pub releases: Vec<FdroidRelease>,
}

impl FdroidPackage {
    /// Select the best compatible release for `host_arch` (`"x86_64"` or `"aarch64"`).
    ///
    /// Prefers highest `version_code` whose `native_abis` is empty (pure Java/Kotlin universal)
    /// or contains the native host ABI, falling back to `x86` on `x86_64` or any ABI if none match.
    #[must_use]
    pub fn best_release(&self, host_arch: &str) -> Option<&FdroidRelease> {
        let preferred_abis: &[&str] = match host_arch {
            "aarch64" | "arm64" => &["arm64-v8a", "armeabi-v7a"],
            _ => &["x86_64", "x86"],
        };
        let mut sorted: Vec<&FdroidRelease> = self.releases.iter().collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.version_code));

        // 1. Universal (no native code) or exact primary host ABI.
        if let Some(best) = sorted.iter().copied().find(|r| {
            r.native_abis.is_empty() || preferred_abis.first().is_some_and(|abi| r.native_abis.iter().any(|a| a == abi))
        }) {
            return Some(best);
        }
        // 2. Secondary compatible ABI (e.g. 32-bit x86 / armeabi-v7a).
        if let Some(sec) =
            sorted.iter().copied().find(|r| preferred_abis.iter().any(|abi| r.native_abis.iter().any(|a| a == abi)))
        {
            return Some(sec);
        }
        // 3. Highest version_code fallback (e.g. arm64-v8a when running with translator).
        sorted.into_iter().next()
    }

    /// Build the full HTTPS download URL for a release.
    #[must_use]
    pub fn download_url(&self, release: &FdroidRelease) -> String {
        let base = self.repo_base_url.trim_end_matches('/');
        let rel = release.file_name.trim_start_matches('/');
        format!("{base}/{rel}")
    }

    /// Build the full HTTPS download URL for the package's repository icon, if announced.
    #[must_use]
    pub fn icon_url(&self) -> Option<String> {
        let rel = self.icon_name.as_deref()?.trim_start_matches('/');
        if rel.is_empty() {
            return None;
        }
        let base = self.repo_base_url.trim_end_matches('/');
        Some(format!("{base}/{rel}"))
    }
}

fn pick_localized_file(map: Option<&Value>) -> (Option<String>, Option<String>) {
    let Some(obj) = map.and_then(Value::as_object) else {
        return (None, None);
    };
    let extract = |entry: &Value| -> Option<(String, Option<String>)> {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && !s.contains(".."))?
            .trim()
            .to_owned();
        let sha = entry.get("sha256").and_then(Value::as_str).and_then(|s| normalize_sha256(s).ok());
        Some((name, sha))
    };
    for key in ["en-US", "en", "en-GB"] {
        if let Some(entry) = obj.get(key)
            && let Some((name, sha)) = extract(entry)
        {
            return (Some(name), sha);
        }
    }
    if let Some((name, sha)) = obj.values().find_map(extract) {
        return (Some(name), sha);
    }
    (None, None)
}

fn pick_localized(map: Option<&Value>) -> String {
    let Some(obj) = map.and_then(Value::as_object) else {
        return String::new();
    };
    for key in ["en-US", "en", "en-GB"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return s.trim().to_owned();
        }
    }
    obj.values().find_map(Value::as_str).map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// Parse an F-Droid `index-v2.json` document into searchable packages.
///
/// # Errors
/// Returns an error if the JSON is malformed or missing the `packages` map.
pub fn parse_index_v2(repo: &FdroidRepo, raw: &str) -> Result<Vec<FdroidPackage>, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("parse index-v2.json: {e}"))?;
    let packages_obj = root
        .get("packages")
        .and_then(Value::as_object)
        .ok_or_else(|| "index-v2.json missing 'packages' object".to_owned())?;

    let mut out = Vec::with_capacity(packages_obj.len());
    for (pkg_id, entry) in packages_obj {
        let meta = entry.get("metadata");
        let name = {
            let n = pick_localized(meta.and_then(|m| m.get("name")));
            if n.is_empty() { pkg_id.clone() } else { n }
        };
        let summary = pick_localized(meta.and_then(|m| m.get("summary")));
        let license = meta.and_then(|m| m.get("license")).and_then(Value::as_str).unwrap_or("").to_owned();
        let categories = meta
            .and_then(|m| m.get("categories"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let (icon_name, icon_sha256) = pick_localized_file(meta.and_then(|m| m.get("icon")));

        let mut releases = Vec::new();
        if let Some(versions) = entry.get("versions").and_then(Value::as_object) {
            for ver in versions.values() {
                let Some(file) = ver.get("file") else { continue };
                let Some(file_name) = file.get("name").and_then(Value::as_str) else { continue };
                let Some(sha_raw) = file.get("sha256").and_then(Value::as_str) else { continue };
                let Ok(sha256) = normalize_sha256(sha_raw) else { continue };
                let size = file.get("size").and_then(Value::as_u64).unwrap_or(0);
                let manifest = ver.get("manifest");
                let version_name =
                    manifest.and_then(|m| m.get("versionName")).and_then(Value::as_str).unwrap_or("").to_owned();
                let version_code = manifest.and_then(|m| m.get("versionCode")).and_then(Value::as_i64).unwrap_or(0);
                let min_sdk = manifest
                    .and_then(|m| m.get("usesSdk"))
                    .and_then(|u| u.get("minSdkVersion"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(1);
                let native_abis = manifest
                    .and_then(|m| m.get("nativecode"))
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                releases.push(FdroidRelease {
                    version_name,
                    version_code,
                    file_name: file_name.to_owned(),
                    sha256,
                    size,
                    native_abis,
                    min_sdk,
                });
            }
        }
        if releases.is_empty() {
            continue;
        }
        out.push(FdroidPackage {
            repo_id: repo.id.clone(),
            repo_base_url: repo.base_url.clone(),
            package_id: pkg_id.clone(),
            name,
            summary,
            license,
            categories,
            icon_name,
            icon_sha256,
            releases,
        });
    }
    Ok(out)
}

/// Search parsed F-Droid packages across one or more repos, deduplicating by `package_id`
/// (preferring the first repository in order, then sorting exact/prefix matches first).
#[must_use]
pub fn search_packages<'a>(packages: &'a [FdroidPackage], query: &str, limit: usize) -> Vec<&'a FdroidPackage> {
    let q = query.trim().to_ascii_lowercase();
    let mut seen: BTreeMap<&str, (u8, &'a FdroidPackage)> = BTreeMap::new();
    for pkg in packages {
        let id_low = pkg.package_id.to_ascii_lowercase();
        let name_low = pkg.name.to_ascii_lowercase();
        let sum_low = pkg.summary.to_ascii_lowercase();
        let rank = if q.is_empty() {
            2
        } else if id_low == q || name_low == q {
            0
        } else if name_low.starts_with(&q) || id_low.contains(&q) {
            1
        } else if name_low.contains(&q) || sum_low.contains(&q) {
            2
        } else {
            continue;
        };
        seen.entry(pkg.package_id.as_str()).or_insert((rank, pkg));
    }
    let mut hits: Vec<(u8, &'a FdroidPackage)> = seen.into_values().collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    hits.truncate(limit);
    hits.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entry_json_and_jar_manifest_digests() {
        let entry = parse_entry_json(
            r#"{
                "timestamp": 1798487695544,
                "version": 30000,
                "index": {
                    "name": "/index-v2.json",
                    "sha256": "c93fdba11e2c45be8677086e3b191931b7ba567133255398bb0905796e1d6ab5",
                    "size": 81248751,
                    "numPackages": 5221
                }
            }"#,
        )
        .expect("entry");
        assert_eq!(entry.index_name, "/index-v2.json");
        assert_eq!(entry.num_packages, 5221);

        let manifest = "Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: t6iMl5w/lOPlUvmZT24NtZA8XHUpzk7gvlLlaPbWc3Q=\r\n";
        assert_eq!(
            parse_jar_manifest_header(manifest, Some("entry.json"), "SHA-256-Digest").as_deref(),
            Some("t6iMl5w/lOPlUvmZT24NtZA8XHUpzk7gvlLlaPbWc3Q=")
        );
        let sf = "Signature-Version: 1.0\r\nSHA-256-Digest-Manifest: CyPR1gKh+3g8Koms2pWpzWqwpoZ0u5dSWTDz4ZPxOZE=\r\n";
        assert_eq!(
            parse_jar_manifest_header(sf, None, "SHA-256-Digest-Manifest").as_deref(),
            Some("CyPR1gKh+3g8Koms2pWpzWqwpoZ0u5dSWTDz4ZPxOZE=")
        );
    }

    #[test]
    fn parses_index_v2_selects_best_abi_and_searches() {
        let repo = FdroidRepoConfig::default().repos.remove(0);
        let json = r#"{
            "repo": {"address": "https://f-droid.org/repo"},
            "packages": {
                "com.beemdevelopment.aegis": {
                    "metadata": {
                        "name": {"en-US": "Aegis Authenticator"},
                        "summary": {"en-US": "Free, secure and open source 2FA app"},
                        "license": "GPL-3.0-only",
                        "categories": ["Security"]
                    },
                    "versions": {
                        "v1": {
                            "file": {"name": "/aegis_arm64.apk", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 100},
                            "manifest": {"versionName": "3.4.3", "versionCode": 75, "nativecode": ["arm64-v8a"]}
                        },
                        "v2": {
                            "file": {"name": "/aegis_x86_64.apk", "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 120},
                            "manifest": {"versionName": "3.4.3", "versionCode": 74, "nativecode": ["x86_64"]}
                        }
                    }
                }
            }
        }"#;
        let pkgs = parse_index_v2(&repo, json).expect("parse");
        assert_eq!(pkgs.len(), 1);
        let best_x64 = pkgs[0].best_release("x86_64").expect("x86_64 release");
        assert_eq!(best_x64.file_name, "/aegis_x86_64.apk");
        assert_eq!(pkgs[0].download_url(best_x64), "https://f-droid.org/repo/aegis_x86_64.apk");
        let best_arm = pkgs[0].best_release("aarch64").expect("arm64 release");
        assert_eq!(best_arm.file_name, "/aegis_arm64.apk");
        let hits = search_packages(&pkgs, "aegis", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].package_id, "com.beemdevelopment.aegis");
    }

    #[test]
    fn covers_config_roundtrip_icon_urls_abi_fallbacks_and_errors() {
        let tmp = std::env::temp_dir().join(format!("neodesk-fdroid-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dirs = XdgDirs {
            home: tmp.clone(),
            config_home: tmp.join("cfg"),
            data_home: tmp.join("data"),
            cache_home: tmp.join("cache"),
            state_home: tmp.join("state"),
            runtime_dir: Some(tmp.join("rt")),
        };
        let cfg_path = FdroidRepoConfig::config_path(&dirs);
        assert!(FdroidRepoConfig::cache_dir(&dirs).ends_with("neodesk/fdroid"));
        let def = FdroidRepoConfig::load(&cfg_path).expect("default config");
        assert_eq!(def.repos.len(), 2);
        def.save(&cfg_path).expect("save");
        assert_eq!(FdroidRepoConfig::load(&cfg_path).expect("reload"), def);
        std::fs::write(&cfg_path, "not valid [[ toml").expect("write bad");
        assert!(FdroidRepoConfig::load(&cfg_path).is_err());
        let _ = std::fs::remove_dir_all(&tmp);

        // SHA-256 normalization & repo ID validation.
        let colon_fp =
            "43:23:8D:51:2C:1E:5E:B2:D6:56:9F:4A:3A:FB:F5:52:34:18:B8:2E:0A:3E:D1:55:27:70:AB:B9:A9:C9:CC:AB";
        assert_eq!(normalize_sha256(colon_fp).expect("norm"), FDROID_CERT_SHA256);
        assert!(normalize_sha256("short").is_err());
        assert!(normalize_sha256(&"z".repeat(64)).is_err());
        assert!(is_valid_repo_id("my-repo_1"));
        assert!(!is_valid_repo_id(""));
        assert!(!is_valid_repo_id("Bad/Repo"));

        // entry.json error paths & JAR continuation lines.
        assert!(parse_entry_json("{").is_err());
        assert!(parse_entry_json("{}").is_err());
        assert!(parse_entry_json(r#"{"index":{"name":"../evil","sha256":"a"}}"#).is_err());
        let wrapped = "Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: abc\r\n def\r\n";
        assert_eq!(parse_jar_manifest_header(wrapped, Some("entry.json"), "SHA-256-Digest").as_deref(), Some("abcdef"));
        assert_eq!(parse_jar_manifest_header(wrapped, Some("other.json"), "SHA-256-Digest"), None);

        // Index v2 icons, fallback locales, secondary/fallback ABI selection, and search ranking.
        let repo = &def.repos[0];
        let json = r#"{
            "packages": {
                "org.example.x86only": {
                    "metadata": {
                        "name": {"de-DE": "Werkzeug"},
                        "summary": {"en": "Secondary x86 tool"},
                        "icon": {"de-DE": {"name": "/icons/tool.png", "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}}
                    },
                    "versions": {
                        "v1": {
                            "file": {"name": "/tool_x86.apk", "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd", "size": 50},
                            "manifest": {"versionName": "1.0", "versionCode": 1, "usesSdk": {"minSdkVersion": 24}, "nativecode": ["x86"]}
                        }
                    }
                },
                "org.example.armonly": {
                    "metadata": {
                        "name": {"en-US": "ArmOnly"},
                        "summary": {"en-US": "Fallback ABI"},
                        "icon": {"en-US": {"name": "/icons/arm.png", "sha256": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"}}
                    },
                    "versions": {
                        "v1": {
                            "file": {"name": "/arm.apk", "sha256": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", "size": 50},
                            "manifest": {"versionName": "2.0", "versionCode": 2, "nativecode": ["arm64-v8a"]}
                        }
                    }
                },
                "org.example.empty": {"metadata": {}, "versions": {}}
            }
        }"#;
        let pkgs = parse_index_v2(repo, json).expect("parse");
        assert_eq!(pkgs.len(), 2);
        let x86_pkg = pkgs.iter().find(|p| p.package_id == "org.example.x86only").expect("x86");
        assert_eq!(x86_pkg.icon_url().as_deref(), Some("https://f-droid.org/repo/icons/tool.png"));
        assert_eq!(x86_pkg.best_release("x86_64").expect("x86").file_name, "/tool_x86.apk");
        let arm_pkg = pkgs.iter().find(|p| p.package_id == "org.example.armonly").expect("arm");
        assert_eq!(arm_pkg.icon_url().as_deref(), Some("https://f-droid.org/repo/icons/arm.png"));
        assert_eq!(arm_pkg.best_release("x86_64").expect("arm fallback").file_name, "/arm.apk");
        assert_eq!(search_packages(&pkgs, "org.example.armonly", 5).len(), 1);
        assert_eq!(search_packages(&pkgs, "secondary", 5).len(), 1);
        assert_eq!(search_packages(&pkgs, "", 5).len(), 2);
        assert_eq!(search_packages(&pkgs, "nonexistent", 5).len(), 0);
        assert!(parse_index_v2(repo, "{}").is_err());
    }
}
