// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust native Scoop package manifest & bucket parser (`#186`).
//!
//! Parses official upstream Scoop bucket JSON manifests (`ScoopInstaller/Main`, `Extras`,
//! `Versions`, `Java`, `Games`, `Nerd-Fonts`, or custom git buckets) into typed download,
//! hash-verification, archive extraction, CLI shim (`bin`), and GUI launcher (`shortcuts`) plans.

use std::path::{Path, PathBuf};

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Official well-known Scoop buckets.
pub const KNOWN_BUCKETS: &[(&str, &str)] = &[
    ("main", "https://github.com/ScoopInstaller/Main"),
    ("extras", "https://github.com/ScoopInstaller/Extras"),
    ("versions", "https://github.com/ScoopInstaller/Versions"),
    ("java", "https://github.com/ScoopInstaller/Java"),
    ("games", "https://github.com/Calinou/scoop-games"),
    ("nerd-fonts", "https://github.com/matthewjberger/scoop-nerd-fonts"),
    ("nonportable", "https://github.com/ScoopInstaller/Nonportable"),
    ("php", "https://github.com/ScoopInstaller/PHP"),
];

/// Configured Scoop bucket entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoopBucket {
    /// Short lowercase bucket name (e.g. `"main"`, `"extras"`).
    pub name: String,
    /// Git repository URL.
    pub repo_url: String,
}

/// Persisted Scoop bucket registry (`$XDG_CONFIG_HOME/neodesk/scoop-buckets.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoopBucketConfig {
    /// Enabled buckets in search order.
    pub buckets: Vec<ScoopBucket>,
}

impl Default for ScoopBucketConfig {
    fn default() -> Self {
        Self {
            buckets: vec![
                ScoopBucket { name: "main".to_owned(), repo_url: "https://github.com/ScoopInstaller/Main".to_owned() },
                ScoopBucket {
                    name: "extras".to_owned(),
                    repo_url: "https://github.com/ScoopInstaller/Extras".to_owned(),
                },
            ],
        }
    }
}

impl ScoopBucketConfig {
    /// Config path (`$XDG_CONFIG_HOME/neodesk/scoop-buckets.toml`).
    #[must_use]
    pub fn config_path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join("neodesk/scoop-buckets.toml")
    }

    /// Local cached buckets directory (`$XDG_DATA_HOME/neodesk/compat/scoop/buckets`).
    #[must_use]
    pub fn buckets_dir(dirs: &XdgDirs) -> PathBuf {
        dirs.data_home.join("neodesk/compat/scoop/buckets")
    }

    /// Load configured buckets or return defaults (`main` + `extras`).
    ///
    /// # Errors
    /// Returns an error if the config exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
    }

    /// Persist bucket configuration atomically.
    ///
    /// # Errors
    /// Returns an error if writing fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| format!("serialize scoop buckets: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
    }
}

/// Supported Scoop cryptographic hash algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoopHashAlgo {
    /// SHA-256 (default when no algorithm prefix is present).
    Sha256,
    /// SHA-512 (`sha512:<hex>`).
    Sha512,
    /// SHA-1 (`sha1:<hex>`).
    Sha1,
    /// MD5 (`md5:<hex>`).
    Md5,
}

/// Parsed hash expectation from a Scoop manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopHash {
    /// Digest algorithm.
    pub algo: ScoopHashAlgo,
    /// Lowercase hex digest.
    pub hex: String,
}

/// Parse a Scoop hash string (`"<sha256>"` or `"sha512:<hex>"` / `"sha1:<hex>"` / `"md5:<hex>"`).
///
/// # Errors
/// Returns an error if the algorithm is unknown or hex length does not match.
pub fn parse_scoop_hash(raw: &str) -> Result<ScoopHash, String> {
    let trimmed = raw.trim();
    let (algo, hex_part, expected_len) = if let Some((prefix, rest)) = trimmed.split_once(':') {
        match prefix.to_ascii_lowercase().as_str() {
            "sha256" => (ScoopHashAlgo::Sha256, rest, 64),
            "sha512" => (ScoopHashAlgo::Sha512, rest, 128),
            "sha1" => (ScoopHashAlgo::Sha1, rest, 40),
            "md5" => (ScoopHashAlgo::Md5, rest, 32),
            other => return Err(format!("unsupported scoop hash algorithm {other:?}")),
        }
    } else {
        (ScoopHashAlgo::Sha256, trimmed, 64)
    };
    let hex = hex_part.trim().to_ascii_lowercase();
    if hex.len() != expected_len || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid scoop hash digest {raw:?}"));
    }
    Ok(ScoopHash { algo, hex })
}

/// Single downloadable artifact declared in a Scoop manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopDownload {
    /// Download URL (with optional `#/rename.ext` Scoop fragment stripped cleanly).
    pub url: String,
    /// Optional explicit filename override from Scoop's `#/name.ext` fragment.
    pub rename_to: Option<String>,
    /// Expected cryptographic hash (if provided by the manifest).
    pub hash: Option<ScoopHash>,
    /// Optional archive subdirectory to strip on extraction (`extract_dir`).
    pub extract_dir: Option<String>,
    /// Optional target subdirectory (`extract_to`).
    pub extract_to: Option<String>,
}

/// CLI binary shim declared in a Scoop manifest (`bin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopBin {
    /// Relative path to executable inside the extracted app folder (e.g. `"rg.exe"` or `"bin/jq.exe"`).
    pub target: String,
    /// Command alias exposed on PATH (e.g. `"rg"`).
    pub alias: String,
    /// Extra default arguments if specified in 3-element array form.
    pub args: Option<String>,
}

/// Graphical shortcut declared in a Scoop manifest (`shortcuts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopShortcut {
    /// Relative executable path inside the extracted app folder.
    pub target: String,
    /// Display name for the desktop launcher.
    pub name: String,
    /// Optional launch arguments.
    pub args: Option<String>,
}

/// Parsed, architecture-resolved Scoop package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopManifest {
    /// Package slug (filename stem, e.g. `"ripgrep"`).
    pub id: String,
    /// Bucket name (e.g. `"main"` or `"extras"`).
    pub bucket: String,
    /// Upstream version string.
    pub version: String,
    /// Description text.
    pub description: String,
    /// Homepage URL.
    pub homepage: String,
    /// License identifier or URL.
    pub license: String,
    /// Resolved download files for the chosen Windows architecture (`64bit` preferred, fallback `32bit`).
    pub downloads: Vec<ScoopDownload>,
    /// CLI shims to install into `$XDG_DATA_HOME/neodesk/compat/bin`.
    pub bins: Vec<ScoopBin>,
    /// Desktop shortcuts to install into `~/.local/share/applications`.
    pub shortcuts: Vec<ScoopShortcut>,
    /// Scoop dependency package IDs.
    pub depends: Vec<String>,
    /// Whether the download is an Inno Setup installer (`"innosetup": true`).
    pub innosetup: bool,
}

fn value_to_string_vec(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn parse_bins(v: Option<&Value>) -> Vec<ScoopBin> {
    let Some(val) = v else { return Vec::new() };
    let mut out = Vec::new();
    match val {
        Value::String(s) => {
            if let Some(b) = bin_from_target(s, None, None) {
                out.push(b);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(s) => {
                        if let Some(b) = bin_from_target(s, None, None) {
                            out.push(b);
                        }
                    }
                    Value::Array(tuple) => {
                        let target = tuple.first().and_then(Value::as_str).unwrap_or("");
                        let alias = tuple.get(1).and_then(Value::as_str);
                        let args = tuple.get(2).and_then(Value::as_str);
                        if let Some(b) = bin_from_target(target, alias, args) {
                            out.push(b);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out
}

fn bin_from_target(target: &str, alias: Option<&str>, args: Option<&str>) -> Option<ScoopBin> {
    let norm = target.trim().replace('\\', "/");
    if norm.is_empty() || norm.contains("..") {
        return None;
    }
    let derived_alias = alias.map(str::trim).filter(|s| !s.is_empty()).map_or_else(
        || Path::new(&norm).file_stem().and_then(|s| s.to_str()).unwrap_or(&norm).to_owned(),
        str::to_owned,
    );
    Some(ScoopBin {
        target: norm,
        alias: derived_alias,
        args: args.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
    })
}

fn parse_shortcuts(v: Option<&Value>) -> Vec<ScoopShortcut> {
    let Some(Value::Array(arr)) = v else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let Some(tuple) = item.as_array() else { continue };
        let target = tuple.first().and_then(Value::as_str).unwrap_or("").trim().replace('\\', "/");
        let name = tuple.get(1).and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if target.is_empty() || target.contains("..") || name.is_empty() {
            continue;
        }
        let args = tuple.get(2).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        out.push(ScoopShortcut { target, name, args });
    }
    out
}

/// Parse a Scoop manifest JSON string for a 64-bit Windows target (falling back to 32-bit if 64-bit absent).
///
/// # Errors
/// Returns an error if the JSON is invalid or has no downloadable URLs.
pub fn parse_scoop_manifest(bucket: &str, id: &str, raw: &str) -> Result<ScoopManifest, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("parse scoop manifest {id}: {e}"))?;
    let version = root
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("scoop manifest {id} missing version"))?
        .to_owned();
    let description = root.get("description").and_then(Value::as_str).unwrap_or("").to_owned();
    let homepage = root.get("homepage").and_then(Value::as_str).unwrap_or("").to_owned();
    let license = match root.get("license") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(map)) => map.get("identifier").and_then(Value::as_str).unwrap_or("").to_owned(),
        _ => String::new(),
    };
    let innosetup = root.get("innosetup").and_then(Value::as_bool).unwrap_or(false);
    let depends = value_to_string_vec(root.get("depends"));

    let arch_obj = root.get("architecture").and_then(|a| a.get("64bit").or_else(|| a.get("32bit")));

    let urls = {
        let arch_urls = value_to_string_vec(arch_obj.and_then(|a| a.get("url")));
        if arch_urls.is_empty() { value_to_string_vec(root.get("url")) } else { arch_urls }
    };
    if urls.is_empty() {
        return Err(format!("scoop manifest {id} has no download URL for x86_64/x86"));
    }
    let hashes = {
        let arch_h = value_to_string_vec(arch_obj.and_then(|a| a.get("hash")));
        if arch_h.is_empty() { value_to_string_vec(root.get("hash")) } else { arch_h }
    };
    let extract_dirs = {
        let arch_ed = value_to_string_vec(arch_obj.and_then(|a| a.get("extract_dir")));
        if arch_ed.is_empty() { value_to_string_vec(root.get("extract_dir")) } else { arch_ed }
    };
    let extract_tos = {
        let arch_et = value_to_string_vec(arch_obj.and_then(|a| a.get("extract_to")));
        if arch_et.is_empty() { value_to_string_vec(root.get("extract_to")) } else { arch_et }
    };

    let mut downloads = Vec::with_capacity(urls.len());
    for (i, raw_url) in urls.iter().enumerate() {
        let (url, rename_to) = if let Some((base, frag)) = raw_url.split_once("#/") {
            let clean_name = frag.trim_start_matches('/').to_owned();
            (base.to_owned(), (!clean_name.is_empty() && !clean_name.contains("..")).then_some(clean_name))
        } else {
            (raw_url.clone(), None)
        };
        if !url.starts_with("https://") {
            return Err(format!("scoop manifest {id} uses non-HTTPS download URL: {url}"));
        }
        let hash = match hashes.get(i) {
            Some(h) if !h.trim().is_empty() => Some(parse_scoop_hash(h)?),
            _ => None,
        };
        downloads.push(ScoopDownload {
            url,
            rename_to,
            hash,
            extract_dir: extract_dirs.get(i).cloned(),
            extract_to: extract_tos.get(i).cloned(),
        });
    }

    let mut bins = parse_bins(root.get("bin"));
    if let Some(arch_bins) = arch_obj.map(|a| parse_bins(a.get("bin")))
        && !arch_bins.is_empty()
    {
        bins = arch_bins;
    }

    let mut shortcuts = parse_shortcuts(root.get("shortcuts"));
    if let Some(arch_sc) = arch_obj.map(|a| parse_shortcuts(a.get("shortcuts")))
        && !arch_sc.is_empty()
    {
        shortcuts = arch_sc;
    }

    Ok(ScoopManifest {
        id: id.to_owned(),
        bucket: bucket.to_owned(),
        version,
        description,
        homepage,
        license,
        downloads,
        bins,
        shortcuts,
        depends,
        innosetup,
    })
}

/// Validate a Scoop package or bucket identifier (`[a-zA-Z0-9._+-]{1,96}`).
#[must_use]
pub fn is_valid_scoop_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_ripgrep_manifest_and_hashes() {
        let json = r#"{
            "version": "16.0.0",
            "description": "Recursively searches directories for a regex pattern.",
            "homepage": "https://github.com/BurntSushi/ripgrep",
            "license": "MIT",
            "architecture": {
                "64bit": {
                    "url": "https://github.com/BurntSushi/ripgrep/releases/download/16.0.0/ripgrep-16.0.0-x86_64-pc-windows-msvc.zip",
                    "hash": "f418ae83e63046a94a7b5f3a44bf3a169f66e689164856ecee02547131c73931",
                    "extract_dir": "ripgrep-16.0.0-x86_64-pc-windows-msvc"
                }
            },
            "bin": "rg.exe"
        }"#;
        let m = parse_scoop_manifest("main", "ripgrep", json).expect("manifest");
        assert_eq!(m.version, "16.0.0");
        assert_eq!(m.downloads.len(), 1);
        assert_eq!(m.downloads[0].extract_dir.as_deref(), Some("ripgrep-16.0.0-x86_64-pc-windows-msvc"));
        assert_eq!(m.downloads[0].hash.as_ref().expect("hash").algo, ScoopHashAlgo::Sha256);
        assert_eq!(m.bins.len(), 1);
        assert_eq!(m.bins[0].alias, "rg");
        assert_eq!(m.bins[0].target, "rg.exe");
    }

    #[test]
    fn parses_rename_fragment_shortcuts_and_prefixed_hash() {
        let json = r#"{
            "version": "8.8.1",
            "url": "https://example.com/npp.zip#/dl.7z",
            "hash": "sha512:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "shortcuts": [["notepad++.exe", "Notepad++"]],
            "bin": [["notepad++.exe", "npp", "-multiInst"]]
        }"#;
        let m = parse_scoop_manifest("extras", "notepadplusplus", json).expect("manifest");
        assert_eq!(m.downloads[0].url, "https://example.com/npp.zip");
        assert_eq!(m.downloads[0].rename_to.as_deref(), Some("dl.7z"));
        assert_eq!(m.downloads[0].hash.as_ref().expect("hash").algo, ScoopHashAlgo::Sha512);
        assert_eq!(m.shortcuts.len(), 1);
        assert_eq!(m.shortcuts[0].name, "Notepad++");
        assert_eq!(m.bins[0].alias, "npp");
        assert_eq!(m.bins[0].args.as_deref(), Some("-multiInst"));
    }

    #[test]
    fn covers_bucket_config_hashes_arrays_depends_and_validation() {
        let tmp = std::env::temp_dir().join(format!("neodesk-scoop-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dirs = XdgDirs {
            home: tmp.clone(),
            config_home: tmp.join("cfg"),
            data_home: tmp.join("data"),
            cache_home: tmp.join("cache"),
            state_home: tmp.join("state"),
            runtime_dir: Some(tmp.join("rt")),
        };
        let cfg_path = ScoopBucketConfig::config_path(&dirs);
        assert!(ScoopBucketConfig::buckets_dir(&dirs).ends_with("neodesk/compat/scoop/buckets"));
        let def = ScoopBucketConfig::load(&cfg_path).expect("default");
        assert_eq!(def.buckets.len(), 2);
        def.save(&cfg_path).expect("save");
        assert_eq!(ScoopBucketConfig::load(&cfg_path).expect("reload"), def);
        std::fs::write(&cfg_path, "not valid [[ toml").expect("write bad");
        assert!(ScoopBucketConfig::load(&cfg_path).is_err());
        let _ = std::fs::remove_dir_all(&tmp);

        assert!(is_valid_scoop_name("ripgrep-1.0_x+2"));
        assert!(!is_valid_scoop_name(""));
        assert!(!is_valid_scoop_name("../evil"));
        assert!(!is_valid_scoop_name("bad name"));

        // Multi-file manifest with sha1/md5 hashes, license object, depends array, 32bit fallback, innosetup.
        let json = r#"{
            "version": "2.1.0",
            "license": {"identifier": "Apache-2.0"},
            "innosetup": true,
            "depends": ["7zip", "extras/vcredist2022"],
            "architecture": {
                "32bit": {
                    "url": ["https://example.com/a.zip", "https://example.com/b.zip"],
                    "hash": [
                        "sha1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "md5:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    ],
                    "extract_dir": ["dirA", "dirB"],
                    "extract_to": ["subA", "subB"]
                }
            },
            "bin": ["bin/toolA.exe", ["bin/toolB.exe", "tb"]],
            "shortcuts": [["bin/gui.exe", "My GUI", "--flag"]]
        }"#;
        let m = parse_scoop_manifest("extras", "multi", json).expect("multi");
        assert_eq!(m.license, "Apache-2.0");
        assert!(m.innosetup);
        assert_eq!(m.depends, vec!["7zip", "extras/vcredist2022"]);
        assert_eq!(m.downloads.len(), 2);
        assert_eq!(m.downloads[0].hash.as_ref().expect("sha1").algo, ScoopHashAlgo::Sha1);
        assert_eq!(m.downloads[1].hash.as_ref().expect("md5").algo, ScoopHashAlgo::Md5);
        assert_eq!(m.downloads[0].extract_to.as_deref(), Some("subA"));
        assert_eq!(m.bins.len(), 2);
        assert_eq!(m.bins[0].alias, "toolA");
        assert_eq!(m.bins[1].alias, "tb");
        assert_eq!(m.shortcuts[0].args.as_deref(), Some("--flag"));

        // Error cases: bad JSON, missing version, non-HTTPS URL, bad hash.
        assert!(parse_scoop_manifest("main", "bad", "{").is_err());
        assert!(parse_scoop_manifest("main", "nov", r#"{"url":"https://example.com/a.zip"}"#).is_err());
        assert!(
            parse_scoop_manifest("main", "http", r#"{"version":"1","url":"http://insecure.example/a.zip"}"#).is_err()
        );
        assert!(parse_scoop_manifest("main", "nourl", r#"{"version":"1"}"#).is_err());
    }
}
