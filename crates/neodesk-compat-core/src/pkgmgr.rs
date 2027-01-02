// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Windows package manager core for native `winget` and `choco` (`Chocolatey`) support.
//!
//! Provides zero-`unsafe`, dependency-light parsers and data models:
//! - Microsoft `winget-pkgs` YAML manifest (`*.installer.yaml`, `*.yaml`, `*.locale.*.yaml`) parser,
//!   URL builder, architecture/type ranking, and silent-switch synthesizer.
//! - Chocolatey `OData` v2 Atom XML feed & `NuGet` `.nuspec` XML parser with entity unescaping and
//!   Windows-only extension/runtime dependency classification.
//! - PowerShell `neodesk-choco-helpers.psm1` structured execution plan (`ChocoPlan`) schema.
//! - Atomic persistent installed-package ledger (`packages.toml`, `0600` permissions).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use neodesk_core::paths::{self, XdgDirs};
use serde::{Deserialize, Serialize};

/// Upstream `winget` SQLite catalog MSIX URL published by Microsoft CDN.
pub const WINGET_SOURCE_MSIX_URL: &str = "https://cdn.winget.microsoft.com/cache/source2.msix";
/// Upstream raw manifest base URL for `microsoft/winget-pkgs`.
pub const WINGET_MANIFESTS_BASE_URL: &str = "https://raw.githubusercontent.com/microsoft/winget-pkgs/master/manifests";
/// Upstream Chocolatey Community Repository `OData` v2 API root.
pub const CHOCO_API_BASE_URL: &str = "https://community.chocolatey.org/api/v2";

/// Package manager origin for an installed Windows package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PkgSource {
    /// Microsoft Windows Package Manager (`winget`).
    Winget,
    /// Chocolatey Community Repository (`choco`).
    Choco,
}

impl PkgSource {
    /// Canonical lowercase identifier (`"winget"` or `"choco"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Winget => "winget",
            Self::Choco => "choco",
        }
    }

    /// Short isolated-prefix slug prefix (`"wg"` or `"ch"`) preventing collisions across sources.
    #[must_use]
    pub const fn prefix_tag(self) -> &'static str {
        match self {
            Self::Winget => "wg",
            Self::Choco => "ch",
        }
    }
}

impl fmt::Display for PkgSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical `winget` installer delivery mechanism.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WingetInstallerType {
    /// Standalone portable `.exe`.
    Portable,
    /// Compressed archive containing either a portable app or a nested installer.
    Zip,
    /// Inno Setup installer.
    Inno,
    /// Nullsoft Scriptable Install System (NSIS).
    Nullsoft,
    /// Windows Installer `.msi`.
    Msi,
    /// `WiX` Toolset MSI wrapper.
    Wix,
    /// Generic `.exe` installer.
    Exe,
    /// `WiX` Burn bootstrapper bundle.
    Burn,
    /// MSIX / `AppX` package archive.
    Msix,
    /// Unclassified or custom type string.
    Other(String),
}

impl WingetInstallerType {
    /// Parse a manifest `InstallerType` or `NestedInstallerType` token case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "portable" => Self::Portable,
            "zip" => Self::Zip,
            "inno" => Self::Inno,
            "nullsoft" | "nsis" => Self::Nullsoft,
            "msi" => Self::Msi,
            "wix" => Self::Wix,
            "exe" => Self::Exe,
            "burn" => Self::Burn,
            "msix" | "appx" => Self::Msix,
            other => Self::Other(other.to_owned()),
        }
    }

    /// Lowercase display token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Portable => "portable",
            Self::Zip => "zip",
            Self::Inno => "inno",
            Self::Nullsoft => "nullsoft",
            Self::Msi => "msi",
            Self::Wix => "wix",
            Self::Exe => "exe",
            Self::Burn => "burn",
            Self::Msix => "msix",
            Self::Other(s) => s.as_str(),
        }
    }

    /// True when this type executes an installer rather than extracting/copying directly.
    #[must_use]
    pub const fn is_installer(&self) -> bool {
        matches!(self, Self::Inno | Self::Nullsoft | Self::Msi | Self::Wix | Self::Exe | Self::Burn)
    }
}

/// Nested executable entry inside a `winget` `zip` installer manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WingetNestedFile {
    /// Relative path inside the ZIP archive (e.g. `bin/tool.exe`).
    pub relative_file_path: String,
    /// Optional command alias exposed on `PATH` (e.g. `tool`).
    pub portable_command_alias: Option<String>,
}

/// Silent/custom installer CLI switches declared in a `winget` manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WingetSwitches {
    /// Silent switch string (`InstallerSwitches.Silent`).
    pub silent: Option<String>,
    /// Silent-with-progress switch string (`InstallerSwitches.SilentWithProgress`).
    pub silent_with_progress: Option<String>,
    /// Additional custom switch string (`InstallerSwitches.Custom`).
    pub custom: Option<String>,
    /// Optional custom install-location switch template (`InstallerSwitches.InstallLocation`).
    pub install_location: Option<String>,
}

impl WingetSwitches {
    /// Merge `self` (installer-specific) over `defaults` (manifest top-level).
    #[must_use]
    pub fn merge_over(&self, defaults: &Self) -> Self {
        Self {
            silent: self.silent.clone().or_else(|| defaults.silent.clone()),
            silent_with_progress: self.silent_with_progress.clone().or_else(|| defaults.silent_with_progress.clone()),
            custom: self.custom.clone().or_else(|| defaults.custom.clone()),
            install_location: self.install_location.clone().or_else(|| defaults.install_location.clone()),
        }
    }
}

/// One entry in a `winget` manifest's `Installers:` sequence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WingetInstaller {
    /// Target CPU architecture (`x64`, `x86`, `arm64`, `neutral`).
    pub architecture: String,
    /// Optional per-entry `InstallerType` override.
    pub installer_type: Option<String>,
    /// Optional per-entry `NestedInstallerType` override (for `zip` packages).
    pub nested_installer_type: Option<String>,
    /// Upstream HTTPS download URL.
    pub installer_url: String,
    /// Expected hex SHA-256 digest of the downloaded payload.
    pub installer_sha256: String,
    /// Optional install scope (`user` or `machine`).
    pub scope: Option<String>,
    /// Optional BCP-47 installer locale (e.g. `en-US`).
    pub installer_locale: Option<String>,
    /// Per-entry installer switches.
    pub switches: WingetSwitches,
    /// Per-entry nested files for `zip` packages.
    pub nested_files: Vec<WingetNestedFile>,
    /// Per-entry command aliases.
    pub commands: Vec<String>,
    /// Optional MSI `ProductCode` GUID.
    pub product_code: Option<String>,
}

/// Parsed `winget-pkgs` installer (or singleton) manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WingetManifest {
    /// Canonical `PackageIdentifier` (e.g. `7zip.7zip`).
    pub package_identifier: String,
    /// Canonical `PackageVersion` (e.g. `26.00`).
    pub package_version: String,
    /// Optional top-level `PackageName` (present in singleton manifests).
    pub package_name: Option<String>,
    /// Optional top-level `Publisher` (present in singleton manifests).
    pub publisher: Option<String>,
    /// Optional top-level `ShortDescription` (present in singleton manifests).
    pub short_description: Option<String>,
    /// Top-level default `InstallerType`.
    pub default_installer_type: Option<String>,
    /// Top-level default `NestedInstallerType`.
    pub default_nested_installer_type: Option<String>,
    /// Top-level default `Scope`.
    pub default_scope: Option<String>,
    /// Top-level default `InstallerLocale`.
    pub default_locale: Option<String>,
    /// Top-level default `InstallerSwitches`.
    pub default_switches: WingetSwitches,
    /// Top-level default `NestedInstallerFiles`.
    pub default_nested_files: Vec<WingetNestedFile>,
    /// Top-level default `Commands`.
    pub default_commands: Vec<String>,
    /// Top-level `MinimumOSVersion` if specified.
    pub minimum_os_version: Option<String>,
    /// Parsed `Installers:` entries.
    pub installers: Vec<WingetInstaller>,
}

/// Parsed `winget-pkgs` locale metadata (`*.locale.en-US.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WingetLocale {
    /// Display name (`PackageName`).
    pub package_name: Option<String>,
    /// Publisher name (`Publisher`).
    pub publisher: Option<String>,
    /// One-line summary (`ShortDescription`).
    pub short_description: Option<String>,
    /// License name (`License`).
    pub license: Option<String>,
    /// Project homepage (`PackageUrl`).
    pub package_url: Option<String>,
    /// Short alias (`Moniker`).
    pub moniker: Option<String>,
    /// Discovery tags (`Tags`).
    pub tags: Vec<String>,
}

/// Effective resolved installer choice with top-level manifest defaults already merged in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedWingetInstaller {
    /// Target architecture (`x64`, `neutral`, `x86`).
    pub architecture: String,
    /// Effective delivery type.
    pub installer_type: WingetInstallerType,
    /// Optional effective nested delivery type for `zip` payloads.
    pub nested_installer_type: Option<WingetInstallerType>,
    /// Download URL.
    pub installer_url: String,
    /// Lowercase 64-char SHA-256 hex digest (may be empty only in broken manifests).
    pub installer_sha256: String,
    /// Effective scope (`user`, `machine`, or `None`).
    pub scope: Option<String>,
    /// Merged installer switches.
    pub switches: WingetSwitches,
    /// Effective nested file declarations.
    pub nested_files: Vec<WingetNestedFile>,
    /// Effective CLI command aliases.
    pub commands: Vec<String>,
}

/// Candidate URLs for fetching a package's YAML manifests from `microsoft/winget-pkgs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WingetManifestUrls {
    /// Multi-file installer manifest (`<id>.installer.yaml`).
    pub installer_yaml: String,
    /// Singleton combined manifest (`<id>.yaml`) fallback.
    pub singleton_yaml: String,
    /// English locale metadata (`<id>.locale.en-US.yaml`).
    pub locale_yaml: String,
}

/// Construct the canonical raw GitHub manifest URLs for a `winget` package ID and version.
///
/// Follows the official `microsoft/winget-pkgs` directory sharding rule:
/// `manifests/<first_char_lower>/<id_dots_as_slashes>/<version>/<id>.<suffix>.yaml`.
#[must_use]
pub fn winget_manifest_urls(package_id: &str, version: &str) -> WingetManifestUrls {
    let clean_id = package_id.trim();
    let clean_ver = version.trim();
    let first = clean_id.chars().next().map_or('0', |c| c.to_ascii_lowercase());
    let subpath = clean_id.split('.').map(encode_github_path_segment).collect::<Vec<_>>().join("/");
    let ver_seg = encode_github_path_segment(clean_ver);
    let file_id = encode_github_path_segment(clean_id);
    let base = format!("{WINGET_MANIFESTS_BASE_URL}/{first}/{subpath}/{ver_seg}");
    WingetManifestUrls {
        installer_yaml: format!("{base}/{file_id}.installer.yaml"),
        singleton_yaml: format!("{base}/{file_id}.yaml"),
        locale_yaml: format!("{base}/{file_id}.locale.en-US.yaml"),
    }
}

fn encode_github_path_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for ch in seg.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '%' => out.push_str("%25"),
            _ => out.push(ch),
        }
    }
    out
}

fn strip_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        if trimmed.starts_with('\'') && trimmed.ends_with('\'') {
            return trimmed[1..trimmed.len() - 1].replace("''", "'");
        }
        if trimmed.starts_with('"') && trimmed.ends_with('"') {
            return unescape_yaml_double_quoted(&trimmed[1..trimmed.len() - 1]);
        }
    }
    // Strip unquoted trailing inline comment (` # ...`).
    if let Some(pos) = trimmed.find(" #") {
        return trimmed[..pos].trim_end().to_owned();
    }
    trimmed.to_owned()
}

fn unescape_yaml_double_quoted(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') | None => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn split_yaml_kv(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' && (idx + 1 == bytes.len() || bytes[idx + 1].is_ascii_whitespace()) {
            let key = line[..idx].trim();
            if !key.is_empty() && !key.starts_with('#') {
                let val = line[idx + 1..].trim();
                return Some((key, val));
            }
        }
    }
    None
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn is_block_scalar_indicator(val: &str) -> bool {
    matches!(val, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopSection {
    None,
    InstallerSwitches,
    Commands,
    NestedFiles,
    Installers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallerSub {
    None,
    Switches,
    Commands,
    NestedFiles,
    SkipOther,
}

/// Parse a `winget-pkgs` `*.installer.yaml` or singleton `*.yaml` document.
#[must_use]
#[allow(clippy::too_many_lines)] // straightforward line-by-line YAML schema state machine
pub fn parse_winget_manifest(yaml: &str) -> WingetManifest {
    let mut m = WingetManifest::default();
    let mut section = TopSection::None;
    let mut sub = InstallerSub::None;
    let mut sub_indent: usize = 0;
    let mut installers_item_indent: Option<usize> = None;
    let mut skip_block_indent: Option<usize> = None;

    for raw_line in yaml.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = leading_spaces(line);

        if let Some(block_indent) = skip_block_indent {
            if indent > block_indent {
                continue;
            }
            skip_block_indent = None;
        }

        // Top-level key (indent == 0 and does not start with "- ").
        if indent == 0 && !trimmed.starts_with("- ") && trimmed != "-" {
            section = TopSection::None;
            sub = InstallerSub::None;
            installers_item_indent = None;
            if let Some((key, val)) = split_yaml_kv(trimmed) {
                if is_block_scalar_indicator(val) {
                    skip_block_indent = Some(0);
                    continue;
                }
                match key {
                    "PackageIdentifier" => m.package_identifier = strip_yaml_scalar(val),
                    "PackageVersion" => m.package_version = strip_yaml_scalar(val),
                    "PackageName" => m.package_name = Some(strip_yaml_scalar(val)),
                    "Publisher" => m.publisher = Some(strip_yaml_scalar(val)),
                    "ShortDescription" => m.short_description = Some(strip_yaml_scalar(val)),
                    "InstallerType" => m.default_installer_type = Some(strip_yaml_scalar(val)),
                    "NestedInstallerType" => m.default_nested_installer_type = Some(strip_yaml_scalar(val)),
                    "Scope" => m.default_scope = Some(strip_yaml_scalar(val)),
                    "InstallerLocale" => m.default_locale = Some(strip_yaml_scalar(val)),
                    "MinimumOSVersion" => m.minimum_os_version = Some(strip_yaml_scalar(val)),
                    "InstallerSwitches" => section = TopSection::InstallerSwitches,
                    "Commands" => section = TopSection::Commands,
                    "NestedInstallerFiles" => section = TopSection::NestedFiles,
                    "Installers" => section = TopSection::Installers,
                    _ => {}
                }
            }
            continue;
        }

        match section {
            TopSection::None => {}
            TopSection::InstallerSwitches => {
                if let Some((key, val)) = split_yaml_kv(trimmed) {
                    apply_switch_kv(&mut m.default_switches, key, &strip_yaml_scalar(val));
                }
            }
            TopSection::Commands => {
                if let Some(rest) = trimmed.strip_prefix("- ") {
                    let cmd = strip_yaml_scalar(rest);
                    if !cmd.is_empty() {
                        m.default_commands.push(cmd);
                    }
                }
            }
            TopSection::NestedFiles => {
                apply_nested_file_line(&mut m.default_nested_files, trimmed);
            }
            TopSection::Installers => {
                let is_dash = trimmed.starts_with("- ") || trimmed == "-";
                let item_indent = *installers_item_indent.get_or_insert(if is_dash { indent } else { 0 });

                // Start of a new `Installers:` entry when dash is at the Installers item indent.
                if is_dash && indent == item_indent {
                    m.installers.push(WingetInstaller::default());
                    sub = InstallerSub::None;
                    sub_indent = 0;
                    if let Some(rest) = trimmed.strip_prefix("- ")
                        && let Some((key, val)) = split_yaml_kv(rest.trim())
                        && let Some(cur) = m.installers.last_mut()
                    {
                        if is_block_scalar_indicator(val) {
                            skip_block_indent = Some(indent);
                        } else {
                            apply_installer_kv(cur, key, val, indent, &mut sub, &mut sub_indent);
                        }
                    }
                    continue;
                }

                let Some(cur) = m.installers.last_mut() else {
                    continue;
                };

                // Leaving a nested sub-section when indentation drops back to installer field level.
                if sub != InstallerSub::None {
                    let stays_in_sub = match sub {
                        InstallerSub::NestedFiles | InstallerSub::Commands => {
                            indent > sub_indent
                                || (indent == sub_indent && (trimmed.starts_with("- ") || trimmed == "-"))
                        }
                        InstallerSub::Switches | InstallerSub::SkipOther => indent > sub_indent,
                        InstallerSub::None => false,
                    };
                    if !stays_in_sub {
                        sub = InstallerSub::None;
                    }
                }

                match sub {
                    InstallerSub::Switches => {
                        if let Some((key, val)) = split_yaml_kv(trimmed) {
                            apply_switch_kv(&mut cur.switches, key, &strip_yaml_scalar(val));
                        }
                    }
                    InstallerSub::Commands => {
                        if let Some(rest) = trimmed.strip_prefix("- ") {
                            let cmd = strip_yaml_scalar(rest);
                            if !cmd.is_empty() {
                                cur.commands.push(cmd);
                            }
                        }
                    }
                    InstallerSub::NestedFiles => {
                        apply_nested_file_line(&mut cur.nested_files, trimmed);
                    }
                    InstallerSub::SkipOther => {}
                    InstallerSub::None => {
                        if let Some((key, val)) = split_yaml_kv(trimmed) {
                            if is_block_scalar_indicator(val) {
                                skip_block_indent = Some(indent);
                            } else {
                                apply_installer_kv(cur, key, val, indent, &mut sub, &mut sub_indent);
                            }
                        }
                    }
                }
            }
        }
    }
    m
}

fn apply_switch_kv(switches: &mut WingetSwitches, key: &str, val: &str) {
    if val.is_empty() {
        return;
    }
    match key {
        "Silent" => switches.silent = Some(val.to_owned()),
        "SilentWithProgress" => switches.silent_with_progress = Some(val.to_owned()),
        "Custom" => switches.custom = Some(val.to_owned()),
        "InstallLocation" => switches.install_location = Some(val.to_owned()),
        _ => {}
    }
}

fn apply_nested_file_line(list: &mut Vec<WingetNestedFile>, trimmed: &str) {
    if let Some(rest) = trimmed.strip_prefix("- ") {
        let mut entry = WingetNestedFile::default();
        if let Some((k, v)) = split_yaml_kv(rest.trim()) {
            apply_nested_kv(&mut entry, k, &strip_yaml_scalar(v));
        }
        list.push(entry);
    } else if trimmed == "-" {
        list.push(WingetNestedFile::default());
    } else if let Some((k, v)) = split_yaml_kv(trimmed)
        && let Some(last) = list.last_mut()
    {
        apply_nested_kv(last, k, &strip_yaml_scalar(v));
    }
}

fn apply_nested_kv(entry: &mut WingetNestedFile, key: &str, val: &str) {
    match key {
        "RelativeFilePath" => val.clone_into(&mut entry.relative_file_path),
        "PortableCommandAlias" if !val.is_empty() => entry.portable_command_alias = Some(val.to_owned()),
        _ => {}
    }
}

fn apply_installer_kv(
    cur: &mut WingetInstaller,
    key: &str,
    val: &str,
    indent: usize,
    sub: &mut InstallerSub,
    sub_indent: &mut usize,
) {
    match key {
        "Architecture" => cur.architecture = strip_yaml_scalar(val),
        "InstallerType" => cur.installer_type = Some(strip_yaml_scalar(val)),
        "NestedInstallerType" => cur.nested_installer_type = Some(strip_yaml_scalar(val)),
        "InstallerUrl" => cur.installer_url = strip_yaml_scalar(val),
        "InstallerSha256" => cur.installer_sha256 = strip_yaml_scalar(val),
        "Scope" => cur.scope = Some(strip_yaml_scalar(val)),
        "InstallerLocale" => cur.installer_locale = Some(strip_yaml_scalar(val)),
        "ProductCode" => cur.product_code = Some(strip_yaml_scalar(val)),
        "InstallerSwitches" => {
            *sub = InstallerSub::Switches;
            *sub_indent = indent;
        }
        "Commands" => {
            *sub = InstallerSub::Commands;
            *sub_indent = indent;
        }
        "NestedInstallerFiles" => {
            *sub = InstallerSub::NestedFiles;
            *sub_indent = indent;
        }
        "AppsAndFeaturesEntries" | "Dependencies" | "Markets" | "ExpectedReturnCodes" => {
            *sub = InstallerSub::SkipOther;
            *sub_indent = indent;
        }
        _ if val.is_empty() => {
            *sub = InstallerSub::SkipOther;
            *sub_indent = indent;
        }
        _ => {}
    }
}

/// Parse a `winget-pkgs` `*.locale.en-US.yaml` metadata file.
#[must_use]
pub fn parse_winget_locale(yaml: &str) -> WingetLocale {
    let mut loc = WingetLocale::default();
    let mut in_tags = false;
    let mut skip_block_indent: Option<usize> = None;

    for raw_line in yaml.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            continue;
        }
        let indent = leading_spaces(line);
        if let Some(block_indent) = skip_block_indent {
            if indent > block_indent {
                continue;
            }
            skip_block_indent = None;
        }
        if indent == 0 && !trimmed.starts_with("- ") {
            in_tags = false;
            if let Some((key, val)) = split_yaml_kv(trimmed) {
                if is_block_scalar_indicator(val) {
                    skip_block_indent = Some(0);
                    continue;
                }
                match key {
                    "PackageName" => loc.package_name = Some(strip_yaml_scalar(val)),
                    "Publisher" => loc.publisher = Some(strip_yaml_scalar(val)),
                    "ShortDescription" => loc.short_description = Some(strip_yaml_scalar(val)),
                    "License" => loc.license = Some(strip_yaml_scalar(val)),
                    "PackageUrl" => loc.package_url = Some(strip_yaml_scalar(val)),
                    "Moniker" => loc.moniker = Some(strip_yaml_scalar(val)),
                    "Tags" => in_tags = true,
                    _ => {}
                }
            }
        } else if in_tags && let Some(rest) = trimmed.strip_prefix("- ") {
            let tag = strip_yaml_scalar(rest);
            if !tag.is_empty() {
                loc.tags.push(tag);
            }
        }
    }
    loc
}

/// Rank and select the best x86_64-compatible installer entry from a parsed `winget` manifest.
///
/// Prefers `x64 > neutral > x86`, English/neutral locale, and fast self-contained formats
/// (`portable > zip(portable) > nullsoft > inno > msi > wix > exe > burn > msix`).
#[must_use]
pub fn select_best_winget_installer(
    manifest: &WingetManifest,
    preferred_arch: Option<&str>,
) -> Option<ResolvedWingetInstaller> {
    let mut best: Option<(i32, ResolvedWingetInstaller)> = None;

    for entry in &manifest.installers {
        if entry.installer_url.trim().is_empty() {
            continue;
        }
        let arch = entry.architecture.trim().to_ascii_lowercase();
        if arch == "arm64" || arch == "arm" {
            continue;
        }
        if let Some(req_arch) = preferred_arch
            && !arch.eq_ignore_ascii_case(req_arch)
            && arch != "neutral"
        {
            continue;
        }

        let raw_type = entry
            .installer_type
            .as_deref()
            .or(manifest.default_installer_type.as_deref())
            .unwrap_or_else(|| infer_installer_type_from_url(&entry.installer_url));
        let inst_type = WingetInstallerType::parse(raw_type);
        if matches!(inst_type, WingetInstallerType::Other(ref s) if s == "msstore" || s == "pwa" || s == "font") {
            continue;
        }

        let nested_type = entry
            .nested_installer_type
            .as_deref()
            .or(manifest.default_nested_installer_type.as_deref())
            .map(WingetInstallerType::parse);

        let locale = entry.installer_locale.as_deref().or(manifest.default_locale.as_deref()).unwrap_or("");
        let scope = entry.scope.clone().or_else(|| manifest.default_scope.clone());

        let mut rank: i32 = 0;
        rank += match arch.as_str() {
            "x64" => 100,
            "neutral" | "" => 80,
            "x86" => 50,
            _ => 10,
        };
        if locale.is_empty() || locale.eq_ignore_ascii_case("en-us") || locale.eq_ignore_ascii_case("en") {
            rank += 30;
        } else if locale.to_ascii_lowercase().starts_with("en-") {
            rank += 20;
        }
        rank += match (&inst_type, &nested_type) {
            (WingetInstallerType::Portable, _) => 48,
            (WingetInstallerType::Zip, Some(WingetInstallerType::Portable) | None) => 45,
            (WingetInstallerType::Zip, _) => 35,
            (WingetInstallerType::Nullsoft, _) => 40,
            (WingetInstallerType::Inno, _) => 38,
            (WingetInstallerType::Msi, _) => 34,
            (WingetInstallerType::Wix, _) => 32,
            (WingetInstallerType::Exe, _) => 28,
            (WingetInstallerType::Burn, _) => 20,
            (WingetInstallerType::Msix, _) => 14,
            (WingetInstallerType::Other(_), _) => 10,
        };
        rank += match scope.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("user") => 8,
            None => 6,
            Some("machine") => 4,
            _ => 2,
        };

        let nested_files = if entry.nested_files.is_empty() {
            manifest.default_nested_files.clone()
        } else {
            entry.nested_files.clone()
        };
        let commands =
            if entry.commands.is_empty() { manifest.default_commands.clone() } else { entry.commands.clone() };

        let resolved = ResolvedWingetInstaller {
            architecture: if arch.is_empty() { "x64".to_owned() } else { arch },
            installer_type: inst_type,
            nested_installer_type: nested_type,
            installer_url: entry.installer_url.trim().to_owned(),
            installer_sha256: entry.installer_sha256.trim().to_ascii_lowercase(),
            scope,
            switches: entry.switches.merge_over(&manifest.default_switches),
            nested_files,
            commands,
        };

        if best.as_ref().is_none_or(|(best_rank, _)| rank > *best_rank) {
            best = Some((rank, resolved));
        }
    }

    best.map(|(_, r)| r)
}

/// Infer a fallback installer type from URL file extension when a manifest omits `InstallerType`.
#[must_use]
pub fn infer_installer_type_from_url(url: &str) -> &'static str {
    let path_only = url.split(['?', '#']).next().unwrap_or(url);
    let ext = Path::new(path_only).extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case("msi") {
        "msi"
    } else if ext.eq_ignore_ascii_case("zip") {
        "zip"
    } else if ext.eq_ignore_ascii_case("msix")
        || ext.eq_ignore_ascii_case("appx")
        || ext.eq_ignore_ascii_case("msixbundle")
    {
        "msix"
    } else {
        "exe"
    }
}

/// Split a Windows command-line string following `CommandLineToArgvW` quoting rules.
///
/// Only double quotes (`"`) delimit quoted spans, and backslashes act as escapes only when
/// immediately preceding `"`; apostrophes (`'`) and other backslashes remain literal characters.
#[must_use]
pub fn split_windows_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let mut slashes = 1_usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    in_arg = true;
                    for _ in 0..(slashes / 2) {
                        cur.push('\\');
                    }
                    if slashes % 2 == 1 {
                        chars.next();
                        cur.push('"');
                    }
                } else {
                    in_arg = true;
                    for _ in 0..slashes {
                        cur.push('\\');
                    }
                }
            }
            '"' => {
                in_arg = true;
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            c if !in_quotes && c.is_ascii_whitespace() => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            c => {
                in_arg = true;
                cur.push(c);
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    args
}

/// Default silent installer arguments for a given `WingetInstallerType` when manifest switches are empty.
#[must_use]
pub fn default_silent_switches(inst_type: &WingetInstallerType) -> Vec<String> {
    match inst_type {
        WingetInstallerType::Inno => {
            vec!["/VERYSILENT".to_owned(), "/SUPPRESSMSGBOXES".to_owned(), "/NORESTART".to_owned(), "/SP-".to_owned()]
        }
        WingetInstallerType::Nullsoft | WingetInstallerType::Exe => vec!["/S".to_owned()],
        WingetInstallerType::Burn => vec!["/quiet".to_owned(), "/norestart".to_owned()],
        _ => Vec::new(),
    }
}

/// Dependency entry inside a Chocolatey `.nuspec` or `OData` `<d:Dependencies>` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChocoDependency {
    /// Target Chocolatey package ID (e.g. `7zip.install`).
    pub id: String,
    /// Optional `NuGet` version range (e.g. `[26.00]`).
    pub version_range: Option<String>,
}

/// Package metadata parsed from Chocolatey `OData` v2 Atom XML or a `.nuspec` file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChocoPackageInfo {
    /// Canonical package ID (e.g. `7zip`, `notepadplusplus.install`, `jq`).
    pub id: String,
    /// Package version string.
    pub version: String,
    /// Human-readable display title.
    pub title: String,
    /// One-line summary.
    pub summary: String,
    /// Detailed description.
    pub description: String,
    /// Authors string.
    pub authors: String,
    /// Space-delimited tags list.
    pub tags: Vec<String>,
    /// Upstream homepage URL.
    pub project_url: Option<String>,
    /// Cumulative download counter from Chocolatey Community Repository.
    pub download_count: u64,
    /// Optional Base64/hex package hash from `OData` v2.
    pub package_hash: Option<String>,
    /// Hash algorithm name (typically `SHA512`).
    pub package_hash_algorithm: Option<String>,
    /// Direct `.nupkg` download URL (`<content src="..."/>`).
    pub download_url: Option<String>,
    /// Parsed package dependencies.
    pub dependencies: Vec<ChocoDependency>,
}

/// Unescape standard XML character & numeric entities.
#[must_use]
pub fn xml_unescape(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                num if num.starts_with("#x") || num.starts_with("#X") => {
                    if let Ok(code) = u32::from_str_radix(&num[2..], 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
                num if num.starts_with('#') => {
                    if let Ok(code) = num[1..].parse::<u32>()
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn extract_xml_tag_text(xml: &str, tag_names: &[&str]) -> Option<String> {
    for &tag in tag_names {
        let open_exact = format!("<{tag}>");
        let open_attr = format!("<{tag} ");
        let close = format!("</{tag}>");

        let start = xml.find(&open_exact).map(|p| (p + open_exact.len(), false)).or_else(|| {
            xml.find(&open_attr).and_then(|p| {
                let tail = &xml[p..];
                let gt = tail.find('>')?;
                if tail[..gt].ends_with('/') {
                    // Self-closing tag like `<d:Summary m:null="true" />`.
                    return None;
                }
                Some((p + gt + 1, false))
            })
        });

        if let Some((content_start, _)) = start
            && let Some(rel_end) = xml[content_start..].find(&close)
        {
            let raw = xml[content_start..content_start + rel_end].trim();
            if !raw.is_empty() {
                return Some(xml_unescape(raw));
            }
        }
    }
    None
}

fn extract_xml_attr(tag_slice: &str, attr_name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{attr_name}={quote}");
        if let Some(pos) = tag_slice.find(&needle) {
            let val_start = pos + needle.len();
            if let Some(end) = tag_slice[val_start..].find(quote) {
                return Some(xml_unescape(&tag_slice[val_start..val_start + end]));
            }
        }
    }
    None
}

/// Parse Chocolatey `OData` v2 `<d:Dependencies>` pipe-separated list (`id:version:target|...`).
#[must_use]
pub fn parse_choco_odata_dependencies(raw: &str) -> Vec<ChocoDependency> {
    let mut deps = Vec::new();
    for item in raw.split('|') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split(':');
        let id = parts.next().unwrap_or("").trim();
        if id.is_empty() {
            continue;
        }
        let ver = parts.next().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        deps.push(ChocoDependency { id: id.to_owned(), version_range: ver });
    }
    deps
}

/// Parse a Chocolatey `OData` v2 Atom XML `<feed>` or single `<entry>` response.
#[must_use]
pub fn parse_choco_atom_feed(xml: &str) -> Vec<ChocoPackageInfo> {
    let mut entries = Vec::new();
    let mut cursor = xml;
    while let Some(start) = cursor.find("<entry") {
        let after_start = &cursor[start..];
        let Some(end_rel) = after_start.find("</entry>") else {
            break;
        };
        let block = &after_start[..end_rel + "</entry>".len()];
        cursor = &after_start[end_rel + "</entry>".len()..];

        let id = extract_xml_tag_text(block, &["d:Id", "title"]).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let version = extract_xml_tag_text(block, &["d:Version"]).unwrap_or_default();
        let title = extract_xml_tag_text(block, &["d:Title", "title"]).unwrap_or_else(|| id.clone());
        let summary = extract_xml_tag_text(block, &["d:Summary", "summary"]).unwrap_or_default();
        let description = extract_xml_tag_text(block, &["d:Description"]).unwrap_or_default();
        let authors = extract_xml_tag_text(block, &["d:Authors", "name"]).unwrap_or_default();
        let tags: Vec<String> = extract_xml_tag_text(block, &["d:Tags"])
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let project_url = extract_xml_tag_text(block, &["d:ProjectUrl"]);
        let download_count =
            extract_xml_tag_text(block, &["d:DownloadCount"]).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let package_hash = extract_xml_tag_text(block, &["d:PackageHash"]);
        let package_hash_algorithm = extract_xml_tag_text(block, &["d:PackageHashAlgorithm"]);
        let dependencies = extract_xml_tag_text(block, &["d:Dependencies"])
            .map_or_else(Vec::new, |raw| parse_choco_odata_dependencies(&raw));
        let download_url = block.find("<content ").and_then(|p| {
            let tag_end = block[p..].find('>')?;
            extract_xml_attr(&block[p..=(p + tag_end)], "src")
        });

        entries.push(ChocoPackageInfo {
            id,
            version,
            title,
            summary,
            description,
            authors,
            tags,
            project_url,
            download_count,
            package_hash,
            package_hash_algorithm,
            download_url,
            dependencies,
        });
    }
    entries
}

/// Parse a Chocolatey / `NuGet` `.nuspec` XML manifest extracted from a `.nupkg` archive.
///
/// # Errors
/// Returns an error if the `<id>` field is missing.
pub fn parse_nuspec(xml: &str) -> Result<ChocoPackageInfo, String> {
    let id = extract_xml_tag_text(xml, &["id"]).ok_or_else(|| "nuspec missing <id> element".to_owned())?;
    let version = extract_xml_tag_text(xml, &["version"]).unwrap_or_default();
    let title = extract_xml_tag_text(xml, &["title"]).unwrap_or_else(|| id.clone());
    let summary = extract_xml_tag_text(xml, &["summary"]).unwrap_or_default();
    let description = extract_xml_tag_text(xml, &["description"]).unwrap_or_default();
    let authors = extract_xml_tag_text(xml, &["authors"]).unwrap_or_default();
    let tags = extract_xml_tag_text(xml, &["tags"]).unwrap_or_default().split_whitespace().map(str::to_owned).collect();
    let project_url = extract_xml_tag_text(xml, &["projectUrl"]);

    let mut dependencies = Vec::new();
    let mut cursor = xml;
    while let Some(pos) = cursor.find("<dependency ") {
        let tail = &cursor[pos..];
        let Some(gt) = tail.find('>') else {
            break;
        };
        let tag = &tail[..=gt];
        if let Some(dep_id) = extract_xml_attr(tag, "id")
            && !dep_id.is_empty()
        {
            let ver = extract_xml_attr(tag, "version").filter(|s| !s.is_empty());
            if !dependencies.iter().any(|d: &ChocoDependency| d.id.eq_ignore_ascii_case(&dep_id)) {
                dependencies.push(ChocoDependency { id: dep_id, version_range: ver });
            }
        }
        cursor = &tail[gt + 1..];
    }

    Ok(ChocoPackageInfo {
        id,
        version,
        title,
        summary,
        description,
        authors,
        tags,
        project_url,
        download_count: 0,
        package_hash: None,
        package_hash_algorithm: None,
        download_url: None,
        dependencies,
    })
}

/// True when a Chocolatey dependency is an internal Chocolatey PowerShell extension, Windows Update
/// hotfix (`KB*`), or runtime redistributable already provided natively by NeoDesk OS.
#[must_use]
pub fn is_ignorable_choco_dep(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    if lower == "chocolatey"
        || lower.starts_with("chocolatey-")
        || lower.ends_with(".extension")
        || lower.starts_with("kb") && lower[2..].bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    choco_dep_to_runtime_verb(&lower).is_some()
        || lower.starts_with("dotnet-")
        || lower.starts_with("dotnetfx")
        || lower.starts_with("netfx-")
        || lower.starts_with("powershell")
        || lower == "autohotkey.portable"
}

/// Map a Windows runtime Chocolatey dependency (`vcredist*`, `dotnet4*`, `directx`) to NeoDesk's
/// native offline/cached runtime provisioning verb.
#[must_use]
pub fn choco_dep_to_runtime_verb(id: &str) -> Option<&'static str> {
    let lower = id.trim().to_ascii_lowercase();
    if lower.starts_with("vcredist140")
        || lower.starts_with("vcredist2015")
        || lower.starts_with("vcredist2017")
        || lower.starts_with("vcredist2019")
        || lower.starts_with("vcredist2022")
        || lower == "vcredist-all"
    {
        return Some("vcrun2022");
    }
    if lower.starts_with("dotnet4") || lower.starts_with("netfx-4") || lower == "dotnetfx" {
        return Some("dotnet48");
    }
    if lower == "directx" {
        return Some("d3dcompiler_47");
    }
    None
}

/// Structured execution action recorded by `neodesk-choco-helpers.psm1` when running
/// a package's real `tools/chocolateyInstall.ps1` under `/usr/bin/pwsh`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChocoPlanAction {
    /// Action kind (`install_package`, `install_local`, `zip_extracted`, `bin_file`, `shortcut`, `web_file`, `process`).
    pub kind: String,
    /// Resolved local file path (downloaded installer, local exe/msi, or bin target).
    #[serde(default)]
    pub file_path: Option<String>,
    /// Installer type (`exe`, `msi`, `msu`, `zip`, `7z`).
    #[serde(default)]
    pub file_type: Option<String>,
    /// Silent CLI switches requested by the Chocolatey script.
    #[serde(default)]
    pub silent_args: Option<String>,
    /// Extraction or target directory path.
    #[serde(default)]
    pub destination: Option<String>,
    /// Optional binary shim or shortcut name.
    #[serde(default)]
    pub name: Option<String>,
    /// True if SHA-256/SHA-512/MD5 checksum verification passed during download.
    #[serde(default)]
    pub checksum_verified: bool,
    /// Upstream download URL when fetched via `Get-ChocolateyWebFile`.
    #[serde(default)]
    pub url: Option<String>,
    /// Accepted installer exit codes (defaults to `[0, 3010, 1641]`).
    #[serde(default)]
    pub valid_exit_codes: Vec<i32>,
}

/// Complete JSON plan emitted by `neodesk-choco-helpers.psm1` for one `.nupkg` install script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChocoPlan {
    /// Ordered list of recorded Chocolatey helper actions.
    #[serde(default)]
    pub actions: Vec<ChocoPlanAction>,
}

/// Persistent ledger record for one Windows package installed via `winget` or `choco`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPackage {
    /// Package manager source (`winget` or `choco`).
    pub source: PkgSource,
    /// Canonical upstream package ID (`7zip.7zip`, `jq`, etc.).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Installed upstream package version string.
    pub version: String,
    /// Isolated NeoDesk prefix slug (`compat/windows/<app_id>/`).
    pub app_id: String,
    /// Primary executable path inside the isolated prefix.
    pub executable: String,
    /// Detected PE subsystem (`gui`, `console`, `other`).
    #[serde(default)]
    pub subsystem: String,
    /// Effective installer/delivery mechanism (`portable`, `zip`, `inno`, `nullsoft`, `msi`, etc.).
    #[serde(default)]
    pub installer_type: String,
    /// CLI shim names created under `$XDG_DATA_HOME/neodesk/compat/bin/`.
    #[serde(default)]
    pub commands: Vec<String>,
    /// Unix epoch timestamp (seconds) when installed.
    #[serde(default)]
    pub installed_epoch: u64,
    /// True when cryptographic checksum verification succeeded during download.
    #[serde(default)]
    pub checksum_verified: bool,
    /// Optional upstream download URL recorded for provenance.
    #[serde(default)]
    pub source_url: Option<String>,
}

/// Persistent ledger stored at `$XDG_DATA_HOME/neodesk/compat/packages.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageLedger {
    /// All currently installed `winget` and `choco` packages.
    #[serde(default)]
    pub packages: Vec<InstalledPackage>,
}

/// Canonical path to the persistent package ledger (`$XDG_DATA_HOME/neodesk/compat/packages.toml`).
#[must_use]
pub fn package_ledger_path(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/packages.toml")
}

/// Canonical directory holding CLI shims for installed Windows console/portable tools
/// (`$XDG_DATA_HOME/neodesk/compat/bin`).
#[must_use]
pub fn compat_bin_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/bin")
}

/// Sanitized isolated prefix `app_id` for a package manager entry (e.g. `wg-7zip-7zip` or `ch-jq`).
#[must_use]
pub fn package_app_id(source: PkgSource, id: &str) -> String {
    let raw = format!("{}-{id}", source.prefix_tag());
    crate::prefix::sanitize_app_id(&raw)
}

impl PackageLedger {
    /// Load `packages.toml` (returning an empty ledger when the file does not exist yet).
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
        toml::from_str(&raw).map_err(|err| format!("parse {}: {err}", path.display()))
    }

    /// Atomically persist `packages.toml` with owner-only `0600` permissions.
    ///
    /// # Errors
    /// Returns an error on serialization or filesystem write failure.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        let serialized = toml::to_string_pretty(self).map_err(|err| format!("serialize ledger: {err}"))?;
        let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
        fs::write(&tmp, serialized).map_err(|err| format!("write {}: {err}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("commit {}: {err}", path.display())
        })
    }

    /// Insert or replace an installed package record matching `(source, id)` case-insensitively.
    pub fn upsert(&mut self, pkg: InstalledPackage) {
        if let Some(existing) =
            self.packages.iter_mut().find(|p| p.source == pkg.source && p.id.eq_ignore_ascii_case(&pkg.id))
        {
            *existing = pkg;
        } else {
            self.packages.push(pkg);
            self.packages
                .sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.id.to_lowercase().cmp(&b.id.to_lowercase())));
        }
    }

    /// Find an installed package by exact ID (case-insensitive) or fallback display name match.
    #[must_use]
    pub fn find(&self, source: PkgSource, query: &str) -> Option<&InstalledPackage> {
        let q = query.trim();
        self.packages
            .iter()
            .find(|p| p.source == source && p.id.eq_ignore_ascii_case(q))
            .or_else(|| self.packages.iter().find(|p| p.source == source && p.name.eq_ignore_ascii_case(q)))
    }

    /// Remove and return an installed package matching `(source, id_or_name)`.
    pub fn remove(&mut self, source: PkgSource, query: &str) -> Option<InstalledPackage> {
        let q = query.trim();
        let idx = self
            .packages
            .iter()
            .position(|p| p.source == source && p.id.eq_ignore_ascii_case(q))
            .or_else(|| self.packages.iter().position(|p| p.source == source && p.name.eq_ignore_ascii_case(q)))?;
        Some(self.packages.remove(idx))
    }

    /// Remove and return all installed package records sharing isolated prefix `app_id` (case-insensitively).
    pub fn remove_by_app_id(&mut self, app_id: &str) -> Vec<InstalledPackage> {
        let needle = app_id.trim();
        let mut removed = Vec::new();
        let mut idx = 0;
        while idx < self.packages.len() {
            if self.packages[idx].app_id.eq_ignore_ascii_case(needle) {
                removed.push(self.packages.remove(idx));
            } else {
                idx += 1;
            }
        }
        removed
    }

    /// Filter installed packages by optional source.
    #[must_use]
    pub fn list(&self, source: Option<PkgSource>) -> Vec<&InstalledPackage> {
        self.packages.iter().filter(|p| source.is_none_or(|s| p.source == s)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_official_winget_manifest_urls() {
        let urls = winget_manifest_urls("Notepad++.Notepad++", "8.9.9.1");
        assert_eq!(
            urls.installer_yaml,
            "https://raw.githubusercontent.com/microsoft/winget-pkgs/master/manifests/n/Notepad++/Notepad++/8.9.9.1/Notepad++.Notepad++.installer.yaml"
        );
        assert_eq!(
            urls.locale_yaml,
            "https://raw.githubusercontent.com/microsoft/winget-pkgs/master/manifests/n/Notepad++/Notepad++/8.9.9.1/Notepad++.Notepad++.locale.en-US.yaml"
        );
        let z = winget_manifest_urls("7zip.7zip", "26.00");
        assert!(z.installer_yaml.contains("/manifests/7/7zip/7zip/26.00/7zip.7zip.installer.yaml"));
    }

    #[test]
    fn parses_real_winget_manifest_with_defaults_and_nested_zip_files() {
        let yaml = r"
PackageIdentifier: BurntSushi.ripgrep.MSVC
PackageVersion: 14.1.1
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: ripgrep-14.1.1-x86_64-pc-windows-msvc/rg.exe
  PortableCommandAlias: rg
Commands:
- rg
Installers:
- Architecture: x86
  InstallerUrl: https://example.com/rg-x86.zip
  InstallerSha256: AAAA
- Architecture: arm64
  InstallerUrl: https://example.com/rg-arm64.zip
  InstallerSha256: BBBB
- Architecture: x64
  InstallerUrl: https://example.com/rg-x64.zip
  InstallerSha256: DEADBEEF
";
        let parsed = parse_winget_manifest(yaml);
        assert_eq!(parsed.package_identifier, "BurntSushi.ripgrep.MSVC");
        assert_eq!(parsed.package_version, "14.1.1");
        assert_eq!(parsed.installers.len(), 3);
        let best = select_best_winget_installer(&parsed, None).expect("best installer");
        assert_eq!(best.architecture, "x64");
        assert_eq!(best.installer_type, WingetInstallerType::Zip);
        assert_eq!(best.nested_installer_type, Some(WingetInstallerType::Portable));
        assert_eq!(best.installer_sha256, "deadbeef");
        assert_eq!(best.nested_files.len(), 1);
        assert_eq!(best.nested_files[0].portable_command_alias.as_deref(), Some("rg"));
        assert_eq!(best.commands, vec!["rg".to_owned()]);
    }

    #[test]
    fn parses_winget_inno_and_switches_overrides() {
        let yaml = r"
PackageIdentifier: Notepad++.Notepad++
PackageVersion: 8.9.9.1
InstallerType: nullsoft
Scope: machine
InstallerSwitches:
  Silent: /S
  SilentWithProgress: /S
Installers:
- Architecture: x64
  InstallerUrl: https://example.com/npp.8.9.9.1.Installer.x64.exe
  InstallerSha256: 0123456789ABCDEF
  InstallerSwitches:
    Custom: /noUpdater
";
        let parsed = parse_winget_manifest(yaml);
        let best = select_best_winget_installer(&parsed, None).expect("installer");
        assert_eq!(best.installer_type, WingetInstallerType::Nullsoft);
        assert_eq!(best.switches.silent.as_deref(), Some("/S"));
        assert_eq!(best.switches.custom.as_deref(), Some("/noUpdater"));
    }

    #[test]
    fn parses_choco_odata_atom_feed_and_nuspec() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
<feed>
  <entry>
    <title>7zip</title>
    <content type="application/zip" src="https://community.chocolatey.org/api/v2/package/7zip/26.0.0" />
    <m:properties>
      <d:Id>7zip</d:Id>
      <d:Version>26.0.0</d:Version>
      <d:Title>7-Zip &amp; Tools</d:Title>
      <d:Summary>File archiver</d:Summary>
      <d:Tags>7zip archiver zip</d:Tags>
      <d:DownloadCount m:type="Edm.Int32">99999</d:DownloadCount>
      <d:Dependencies>7zip.install:[26.0.0]:|chocolatey-core.extension:1.3.3:</d:Dependencies>
    </m:properties>
  </entry>
</feed>"#;
        let pkgs = parse_choco_atom_feed(atom);
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].id, "7zip");
        assert_eq!(pkgs[0].title, "7-Zip & Tools");
        assert_eq!(pkgs[0].download_count, 99999);
        assert_eq!(pkgs[0].dependencies.len(), 2);
        assert_eq!(pkgs[0].dependencies[0].id, "7zip.install");
        assert!(is_ignorable_choco_dep(&pkgs[0].dependencies[1].id));
        assert!(!is_ignorable_choco_dep(&pkgs[0].dependencies[0].id));

        let nuspec = r#"<?xml version="1.0"?>
<package xmlns="http://schemas.microsoft.com/packaging/2015/06/nuspec.xsd">
  <metadata>
    <id>jq</id>
    <version>1.8.1</version>
    <title>jq</title>
    <authors>Stephen Dolan</authors>
    <summary>Lightweight JSON processor</summary>
    <tags>jq json cli</tags>
    <dependencies>
      <dependency id="vcredist140" version="14.38.0" />
    </dependencies>
  </metadata>
</package>"#;
        let ns = parse_nuspec(nuspec).expect("nuspec");
        assert_eq!(ns.id, "jq");
        assert_eq!(ns.version, "1.8.1");
        assert_eq!(choco_dep_to_runtime_verb(&ns.dependencies[0].id), Some("vcrun2022"));
    }

    #[test]
    fn splits_windows_args_preserving_quotes() {
        let args = split_windows_args(r#"/VERYSILENT /DIR="C:\Program Files\My App" /NORESTART"#);
        assert_eq!(args, vec!["/VERYSILENT", "/DIR=C:\\Program Files\\My App", "/NORESTART"]);

        // Windows CommandLineToArgvW treats apostrophes as literal characters, never quotes.
        let apostrophe = split_windows_args(r"--profile C:\Users\O'Brien\profile --new-window");
        assert_eq!(apostrophe, vec!["--profile", r"C:\Users\O'Brien\profile", "--new-window"]);

        // Backslashes escape only immediately before double quotes; doubled quotes inside quotes are literal.
        let escaped = split_windows_args(r#"/DIR="C:\Users\O'Brien\App\\" /MSG="say \"hi\"" "a""b""#);
        assert_eq!(escaped, vec![r"/DIR=C:\Users\O'Brien\App\", r#"/MSG=say "hi""#, r#"a"b"#]);
    }

    #[test]
    fn ledger_round_trips_and_removes_atomically() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("packages.toml");
        let mut ledger = PackageLedger::load(&path).expect("empty load");
        assert_eq!(ledger.packages.len(), 0);

        ledger.upsert(InstalledPackage {
            source: PkgSource::Winget,
            id: "jqlang.jq".to_owned(),
            name: "jq".to_owned(),
            version: "1.8.2".to_owned(),
            app_id: package_app_id(PkgSource::Winget, "jqlang.jq"),
            executable: "/tmp/jq.exe".to_owned(),
            subsystem: "console".to_owned(),
            installer_type: "portable".to_owned(),
            commands: vec!["jq".to_owned()],
            installed_epoch: 1_700_000_000,
            checksum_verified: true,
            source_url: Some("https://example.com/jq.exe".to_owned()),
        });
        ledger.save(&path).expect("save");

        let mut loaded = PackageLedger::load(&path).expect("reload");
        assert_eq!(loaded.list(Some(PkgSource::Winget)).len(), 1);
        assert!(loaded.find(PkgSource::Winget, "JQLANG.JQ").is_some());
        let removed = loaded.remove(PkgSource::Winget, "jqlang.jq");
        assert!(removed.is_some());
        assert_eq!(loaded.packages.len(), 0);
    }

    #[test]
    fn resolves_winget_installer_ranking_switches_xml_unescape_and_choco_odata() {
        assert_eq!(infer_installer_type_from_url("https://x.test/app.msi?dl=1"), "msi");
        assert_eq!(infer_installer_type_from_url("https://x.test/app.ZIP#frag"), "zip");
        assert_eq!(infer_installer_type_from_url("https://x.test/app.msixbundle"), "msix");
        assert_eq!(infer_installer_type_from_url("https://x.test/setup.exe"), "exe");

        assert!(default_silent_switches(&WingetInstallerType::Inno).contains(&"/VERYSILENT".to_owned()));
        assert_eq!(default_silent_switches(&WingetInstallerType::Nullsoft), vec!["/S"]);
        assert_eq!(default_silent_switches(&WingetInstallerType::Burn), vec!["/quiet", "/norestart"]);
        assert_eq!(default_silent_switches(&WingetInstallerType::Msi), Vec::<String>::new());

        assert_eq!(
            xml_unescape("A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos; &#65; &#x42; &unknown; &unclosed"),
            "A & B <C> \"D\" 'E' A B &unknown; &unclosed"
        );

        let deps = parse_choco_odata_dependencies("7zip.install:[26.00]:| |vcredist140");
        assert_eq!(deps.len(), 2);
        assert_eq!(deps[0].id, "7zip.install");
        assert_eq!(deps[0].version_range.as_deref(), Some("[26.00]"));
        assert_eq!(deps[1].id, "vcredist140");

        let atom = r#"<feed>
            <entry>
                <title>7zip</title>
                <content type="application/zip" src="https://community.chocolatey.org/api/v2/package/7zip/26.00" />
                <m:properties>
                    <d:Id>7zip</d:Id>
                    <d:Version>26.00</d:Version>
                    <d:Title>7-Zip</d:Title>
                    <d:Summary m:null="true" />
                    <d:Description>Archiver &amp; file manager</d:Description>
                    <d:Tags> 7zip archive compression </d:Tags>
                    <d:DownloadCount m:type="Edm.Int32">9999</d:DownloadCount>
                    <d:Dependencies>7zip.install:[26.00]:</d:Dependencies>
                </m:properties>
            </entry>
        </feed>"#;
        let parsed = parse_choco_atom_feed(atom);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "7zip");
        assert_eq!(parsed[0].description, "Archiver & file manager");
        assert_eq!(parsed[0].download_count, 9999);
        assert_eq!(parsed[0].dependencies.len(), 1);

        // Ranking: filters out arm64 & msstore, prefers x64 portable/zip over x86/burn
        let manifest = WingetManifest {
            package_identifier: "Demo.App".into(),
            package_version: "1.0".into(),
            default_scope: Some("machine".into()),
            default_locale: Some("en-US".into()),
            installers: vec![
                WingetInstaller {
                    architecture: "arm64".into(),
                    installer_url: "https://example.com/arm64.exe".into(),
                    ..WingetInstaller::default()
                },
                WingetInstaller {
                    architecture: "x64".into(),
                    installer_type: Some("msstore".into()),
                    installer_url: "https://example.com/store".into(),
                    ..WingetInstaller::default()
                },
                WingetInstaller {
                    architecture: "x86".into(),
                    installer_type: Some("burn".into()),
                    installer_url: "https://example.com/x86.exe".into(),
                    ..WingetInstaller::default()
                },
                WingetInstaller {
                    architecture: "x64".into(),
                    installer_type: Some("portable".into()),
                    installer_locale: Some("en-GB".into()),
                    scope: Some("user".into()),
                    installer_url: "https://example.com/demo-x64.exe".into(),
                    installer_sha256: "AABB".into(),
                    ..WingetInstaller::default()
                },
            ],
            ..WingetManifest::default()
        };
        let chosen = select_best_winget_installer(&manifest, None).expect("resolved installer");
        assert_eq!(chosen.architecture, "x64");
        assert_eq!(chosen.installer_type, WingetInstallerType::Portable);
        assert_eq!(chosen.installer_sha256, "aabb");

        assert_eq!(encode_github_path_segment("My App #1?100%"), "My%20App%20%231%3F100%25");
        assert_eq!(strip_yaml_scalar("'it''s ok'"), "it's ok");
        assert_eq!(strip_yaml_scalar("\"a\\nb\\rc\\td\\\"e\\\\f\\x\""), "a\nb\rc\td\"e\\f\\x");
        assert_eq!(strip_yaml_scalar("value # inline comment"), "value");
    }

    #[test]
    fn parses_winget_manifest_block_scalars_and_locale_tags() {
        // Full YAML manifest with block scalars, top-level switches/commands/nested files & skipped sub-blocks.
        let full_yaml = "\
PackageIdentifier: Example.Tool
PackageVersion: 2.3.4
PackageName: Example Tool
Publisher: Example Corp
ShortDescription: |
  Multi-line description
  that should be skipped cleanly.
InstallerType: zip
NestedInstallerType: portable
Scope: user
InstallerLocale: en-US
MinimumOSVersion: 10.0.0.0
InstallerSwitches:
  Silent: /S
  SilentWithProgress: /SP
  Custom: /NORESTART
  InstallLocation: /D=
Commands:
  - extool
NestedInstallerFiles:
  - RelativeFilePath: bin/extool.exe
    PortableCommandAlias: extool
Installers:
  - Architecture: x64
    InstallerUrl: https://example.com/extool.zip
    InstallerSha256: 0123456789ABCDEF
    ProductCode: '{1111}'
    InstallerSwitches:
      Silent: /VERYSILENT
    Commands:
      - extool64
    NestedInstallerFiles:
      - RelativeFilePath: extool64.exe
        PortableCommandAlias: extool64
    AppsAndFeaturesEntries:
      - DisplayName: Example Tool
    UnknownSection:
      Nested: true
";
        let m = parse_winget_manifest(full_yaml);
        assert_eq!(m.package_identifier, "Example.Tool");
        assert_eq!(m.default_switches.silent.as_deref(), Some("/S"));
        assert_eq!(m.default_switches.install_location.as_deref(), Some("/D="));
        assert_eq!(m.default_commands, vec!["extool"]);
        assert_eq!(m.default_nested_files.len(), 1);
        assert_eq!(m.installers.len(), 1);
        assert_eq!(m.installers[0].commands, vec!["extool64"]);
        assert_eq!(m.installers[0].nested_files.len(), 1);

        let loc = parse_winget_locale(
            "PackageName: Example Tool\nPublisher: Example\nDescription: |\n  skipped block\nTags:\n  - cli\n  - util\n",
        );
        assert_eq!(loc.package_name.as_deref(), Some("Example Tool"));
        assert_eq!(loc.tags, vec!["cli", "util"]);
    }
}
