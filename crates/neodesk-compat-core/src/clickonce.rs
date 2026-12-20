// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Microsoft `ClickOnce` deployment manifest (`.application`), shortcut (`.appref-ms`),
//! application manifest (`.exe.manifest`), and Visual Studio `setup.exe` bootstrapper parser (`H55`).
//!
//! Replaces Windows' fragile `dfsvc.exe` / `dfshim.dll` deployment service with a deterministic,
//! zero-VM native parser so notorious `ClickOnce` apps such as **Magic: The Gathering Online (MTGO)**
//! install, update, and launch natively in one click.

use std::path::Path;

use crate::prefix::sanitize_app_id;

/// Parsed metadata from a `ClickOnce` deployment manifest (`.application`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickOnceDeployment {
    /// Friendly product name (e.g. `"Magic The Gathering Online"`).
    pub name: String,
    /// Publisher name (e.g. `"Daybreak Game Company LLC"`).
    pub publisher: String,
    /// Deployment version string (e.g. `"3.4.161.4724"`).
    pub version: String,
    /// Sanitized NeoDesk `app_id` slug.
    pub app_id: String,
    /// Canonical remote `.application` URL from `<deploymentProvider codebase="..."/>`.
    pub deployment_url: String,
    /// Relative path to the application manifest (e.g. `"3.4.161.4724.../MTGO.exe.manifest"`).
    pub manifest_codebase: String,
    /// Whether the server appends `.deploy` to payload file URLs (`mapFileExtensions="true"`).
    pub map_file_extensions: bool,
    /// Minimum `.NET Framework` target version if declared (e.g. `"4.7.2"`).
    pub target_framework: Option<String>,
}

/// One payload file or dependent assembly declared in a `ClickOnce` `.exe.manifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickOnceFile {
    /// Safe relative Unix path (backslashes normalized, never containing `..` or leading `/`).
    pub relative_path: String,
    /// Declared uncompressed byte size.
    pub size: u64,
    /// Base64-encoded SHA-256 digest when `<dsig:DigestMethod>` is SHA-256.
    pub sha256_b64: Option<String>,
    /// Base64-encoded SHA-1 digest when `<dsig:DigestMethod>` is SHA-1.
    pub sha1_b64: Option<String>,
}

/// Parsed payload list and entry point from a `ClickOnce` `.exe.manifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickOnceApplicationManifest {
    /// Entry-point executable relative path (e.g. `"MTGO.exe"`).
    pub entry_exe: String,
    /// Optional command-line arguments from `<commandLine parameters="..."/>`.
    pub entry_args: String,
    /// Every installable assembly and data file declared in the manifest.
    pub files: Vec<ClickOnceFile>,
}

/// Return `true` if `path` has a `ClickOnce` extension (`.application` or `.appref-ms`).
#[must_use]
pub fn is_clickonce_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("application") || e.eq_ignore_ascii_case("appref-ms"))
}

/// Decode UTF-8, UTF-16LE, or UTF-16BE text (stripping any BOM).
#[must_use]
pub fn decode_manifest_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(stripped).into_owned()
}

/// Parse a `.appref-ms` shortcut (`<url>#<assemblyIdentity>`) and return the remote `.application` URL.
#[must_use]
pub fn parse_appref_ms(bytes: &[u8]) -> Option<String> {
    let text = decode_manifest_text(bytes);
    let url = text.trim().split('#').next()?.trim();
    if is_http_url(url) { Some(url.to_owned()) } else { None }
}

/// Scan a Windows PE `setup.exe` bootstrapper for Visual Studio's embedded UTF-16LE `ClickOnce`
/// configuration (`Begin Application` / `UrlName="*.application"` + base HTTP/HTTPS URL).
#[must_use]
pub fn extract_bootstrapper_application_url(pe_bytes: &[u8]) -> Option<String> {
    // Only inspect binaries carrying the UTF-16LE ClickOnce `Begin Application` or `dfshim` signature.
    let utf16_strings = extract_utf16le_strings(pe_bytes, 8);
    let has_clickonce_marker = utf16_strings
        .iter()
        .any(|s| s.contains("dfshim") || s.contains("Begin Application") || s.contains(".application"));
    if !has_clickonce_marker {
        return None;
    }

    // 1. Look for a direct `.application` URL first.
    for s in &utf16_strings {
        let trimmed = s.trim();
        if is_http_url(trimmed) && trimmed.to_ascii_lowercase().ends_with(".application") {
            return Some(trimmed.to_owned());
        }
    }

    // 2. Standard Visual Studio `setup.exe` stores base URL and `Begin Application ... UrlName="Foo.application"`
    //    in adjacent UTF-16LE string resources.
    let mut url_name: Option<String> = None;
    for s in &utf16_strings {
        if let Some(val) = extract_xml_attr(s, "UrlName").or_else(|| extract_xml_attr(s, "Name"))
            && val.to_ascii_lowercase().ends_with(".application")
        {
            url_name = Some(val);
            break;
        }
    }
    let app_file = url_name?;
    for s in &utf16_strings {
        let trimmed = s.trim();
        if is_http_url(trimmed)
            && !trimmed.contains("fwlink")
            && !trimmed.contains("microsoft.com")
            && !trimmed.contains("digicert.com")
            && !trimmed.contains("verisign.com")
            && !trimmed.contains("w3.org")
            && !trimmed.contains("schemas.")
        {
            let base = trimmed.trim_end_matches('/');
            return Some(format!("{base}/{app_file}"));
        }
    }
    None
}

/// Parse a `ClickOnce` `.application` deployment manifest XML.
///
/// # Errors
/// Returns a descriptive error string if no installable `.exe.manifest` dependency is declared.
pub fn parse_deployment_manifest(
    xml_bytes: &[u8],
    fallback_url: Option<&str>,
    fallback_name: &str,
) -> Result<ClickOnceDeployment, String> {
    let text = decode_manifest_text(xml_bytes);
    let mut name = String::new();
    let mut publisher = String::new();
    let mut version = String::new();
    let mut deployment_url = fallback_url.unwrap_or_default().trim().to_owned();
    let mut manifest_codebase = String::new();
    let mut map_file_extensions = false;
    let mut target_framework: Option<String> = None;

    for tag in iter_xml_tags(&text) {
        let local = tag_local_name(tag);
        match local {
            "assemblyIdentity" if version.is_empty() => {
                if let Some(v) = extract_xml_attr(tag, "version") {
                    version = v;
                }
                if name.is_empty()
                    && let Some(n) = extract_xml_attr(tag, "name")
                {
                    n.trim_end_matches(".application").trim().clone_into(&mut name);
                }
            }
            "description" => {
                if let Some(p) = extract_xml_attr(tag, "asmv2:product").or_else(|| extract_xml_attr(tag, "product")) {
                    let clean = p.trim();
                    if !clean.is_empty() {
                        clean.clone_into(&mut name);
                    }
                }
                if let Some(pub_name) =
                    extract_xml_attr(tag, "asmv2:publisher").or_else(|| extract_xml_attr(tag, "publisher"))
                {
                    pub_name.trim().clone_into(&mut publisher);
                }
            }
            "deployment" => {
                if let Some(m) = extract_xml_attr(tag, "mapFileExtensions") {
                    map_file_extensions = m.eq_ignore_ascii_case("true");
                }
            }
            "deploymentProvider" => {
                if let Some(cb) = extract_xml_attr(tag, "codebase")
                    && is_http_url(cb.trim())
                {
                    cb.trim().clone_into(&mut deployment_url);
                }
            }
            "framework" if target_framework.is_none() => {
                if let Some(tv) = extract_xml_attr(tag, "targetVersion") {
                    target_framework = Some(tv);
                }
            }
            "dependentAssembly" if manifest_codebase.is_empty() => {
                let dep_type = extract_xml_attr(tag, "dependencyType").unwrap_or_default();
                if (dep_type.is_empty() || dep_type.eq_ignore_ascii_case("install"))
                    && let Some(cb) = extract_xml_attr(tag, "codebase")
                    && let Some(clean) = sanitize_relative_path(&cb)
                {
                    manifest_codebase = clean;
                }
            }
            _ => {}
        }
    }

    if manifest_codebase.is_empty() {
        return Err("ClickOnce deployment manifest is missing an installable dependentAssembly codebase".to_owned());
    }
    if name.trim().is_empty() {
        fallback_name.trim().clone_into(&mut name);
    }
    if name.is_empty() {
        "ClickOnce Application".clone_into(&mut name);
    }
    let app_id = sanitize_app_id(&name);
    Ok(ClickOnceDeployment {
        name,
        publisher,
        version,
        app_id,
        deployment_url,
        manifest_codebase,
        map_file_extensions,
        target_framework,
    })
}

/// Parse a `ClickOnce` `.exe.manifest` application manifest XML into entry point + payload files.
///
/// # Errors
/// Returns a descriptive error string if the manifest lists no entry point and no files.
#[allow(clippy::too_many_lines)] // single linear XML state machine over manifest tags
pub fn parse_application_manifest(xml_bytes: &[u8]) -> Result<ClickOnceApplicationManifest, String> {
    let text = decode_manifest_text(xml_bytes);
    let mut entry_exe = String::new();
    let mut entry_args = String::new();
    let mut files: Vec<ClickOnceFile> = Vec::new();

    // Track the currently open `<file>` or `<dependentAssembly>` block so its nested
    // `<dsig:DigestMethod>` and `<dsig:DigestValue>` bind to the right file entry.
    let mut current: Option<(ClickOnceFile, Option<bool>)> = None; // bool: true = sha256, false = sha1

    let mut pos = 0;
    let bytes = text.as_bytes();
    while let Some(rel_lt) = text[pos..].find('<') {
        let start = pos + rel_lt;
        let Some(rel_gt) = text[start..].find('>') else {
            break;
        };
        let end = start + rel_gt + 1;
        let raw_tag = &text[start..end];
        pos = end;

        if raw_tag.starts_with("<!--") || raw_tag.starts_with("<?") {
            continue;
        }
        let is_closing = raw_tag.starts_with("</");
        let self_closing = raw_tag.ends_with("/>");
        let local = tag_local_name(raw_tag);

        if is_closing {
            if matches!(local, "file" | "dependentAssembly")
                && let Some((f, _)) = current.take()
            {
                files.push(f);
            }
            continue;
        }

        match local {
            "commandLine" if entry_exe.is_empty() => {
                if let Some(f) = extract_xml_attr(raw_tag, "file").and_then(|s| sanitize_relative_path(&s)) {
                    entry_exe = f;
                }
                if let Some(p) = extract_xml_attr(raw_tag, "parameters") {
                    entry_args = p;
                }
            }
            "dependentAssembly" => {
                if let Some((prev, _)) = current.take() {
                    files.push(prev);
                }
                let dep_type = extract_xml_attr(raw_tag, "dependencyType").unwrap_or_default();
                if dep_type.eq_ignore_ascii_case("install")
                    && let Some(cb) = extract_xml_attr(raw_tag, "codebase").and_then(|s| sanitize_relative_path(&s))
                {
                    let size = extract_xml_attr(raw_tag, "size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                    let item = ClickOnceFile { relative_path: cb, size, sha256_b64: None, sha1_b64: None };
                    if self_closing {
                        files.push(item);
                    } else {
                        current = Some((item, None));
                    }
                }
            }
            "file" => {
                if let Some((prev, _)) = current.take() {
                    files.push(prev);
                }
                if let Some(name) = extract_xml_attr(raw_tag, "name").and_then(|s| sanitize_relative_path(&s)) {
                    let size = extract_xml_attr(raw_tag, "size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                    let item = ClickOnceFile { relative_path: name, size, sha256_b64: None, sha1_b64: None };
                    if self_closing {
                        files.push(item);
                    } else {
                        current = Some((item, None));
                    }
                }
            }
            "DigestMethod" => {
                if let Some((_, ref mut is_sha256)) = current
                    && let Some(alg) = extract_xml_attr(raw_tag, "Algorithm")
                {
                    let lower = alg.to_ascii_lowercase();
                    if lower.contains("sha256") {
                        *is_sha256 = Some(true);
                    } else if lower.contains("sha1") {
                        *is_sha256 = Some(false);
                    }
                }
            }
            "DigestValue" if !self_closing => {
                if let Some((ref mut item, is_sha256)) = current
                    && let Some(rel_close) = text[pos..].find('<')
                {
                    let val = text[pos..pos + rel_close].trim();
                    if !val.is_empty() {
                        match is_sha256 {
                            Some(true) => item.sha256_b64 = Some(val.to_owned()),
                            Some(false) => item.sha1_b64 = Some(val.to_owned()),
                            None => {}
                        }
                    }
                }
            }
            _ => {
                let _ = bytes;
            }
        }
    }
    if let Some((f, _)) = current.take() {
        files.push(f);
    }

    if entry_exe.is_empty() {
        // Fallback: first `.exe` assembly in the manifest.
        if let Some(first_exe) = files.iter().find(|f| f.relative_path.to_ascii_lowercase().ends_with(".exe")) {
            entry_exe.clone_from(&first_exe.relative_path);
        }
    }
    if entry_exe.is_empty() && files.is_empty() {
        return Err("ClickOnce application manifest contained no entry point or payload files".to_owned());
    }
    Ok(ClickOnceApplicationManifest { entry_exe, entry_args, files })
}

/// Resolve a `ClickOnce` relative codebase path against a base manifest URL, normalizing backslashes
/// and percent-encoding spaces cleanly.
#[must_use]
pub fn resolve_relative_url(base_manifest_url: &str, relative_path: &str) -> String {
    let dir = match base_manifest_url.rfind('/') {
        Some(idx) => &base_manifest_url[..=idx],
        None => base_manifest_url,
    };
    let clean = relative_path.replace('\\', "/");
    let encoded: String = clean
        .trim_start_matches('/')
        .bytes()
        .map(|b| match b {
            b' ' => "%20".to_owned(),
            b'#' => "%23".to_owned(),
            b'%' => "%25".to_owned(),
            _ => (b as char).to_string(),
        })
        .collect();
    format!("{dir}{encoded}")
}

/// Sanitize a `ClickOnce` relative file path, rejecting traversal (`..`), absolute paths, or NUL bytes.
#[must_use]
pub fn sanitize_relative_path(raw: &str) -> Option<String> {
    let normalized = raw.trim().replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') || normalized.contains('\0') || normalized.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

fn is_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

fn iter_xml_tags(xml: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel_lt) = xml[pos..].find('<') {
        let start = pos + rel_lt;
        let Some(rel_gt) = xml[start..].find('>') else {
            break;
        };
        let end = start + rel_gt + 1;
        out.push(&xml[start..end]);
        pos = end;
    }
    out
}

fn tag_local_name(raw_tag: &str) -> &str {
    let inner = raw_tag.trim_start_matches('<').trim_start_matches('/').trim_end_matches('>').trim_end_matches('/');
    let full = inner.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or("");
    full.rsplit_once(':').map_or(full, |(_, local)| local)
}

fn extract_xml_attr(tag: &str, attr_name: &str) -> Option<String> {
    let needle = format!("{attr_name}=");
    let mut search_start = 0;
    while let Some(idx) = tag[search_start..].find(&needle) {
        let abs = search_start + idx;
        let prev_ok = abs == 0 || tag.as_bytes()[abs - 1].is_ascii_whitespace() || tag.as_bytes()[abs - 1] == b':';
        search_start = abs + needle.len();
        if !prev_ok {
            continue;
        }
        let rest = tag[search_start..].trim_start();
        let quote = rest.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        let after = &rest[1..];
        let end = after.find(quote as char)?;
        return Some(xml_unescape(&after[..end]));
    }
    None
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">")
}

fn extract_utf16le_strings(bytes: &[u8], min_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    for parity in 0..2 {
        let mut cur = String::new();
        let mut i = parity;
        while i + 1 < bytes.len() {
            let unit = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
            if (0x20..=0x7E).contains(&unit) || unit == 0x09 || unit == 0x0A || unit == 0x0D {
                #[allow(clippy::cast_possible_truncation)] // bounded to ASCII 0x09..=0x7E
                cur.push(unit as u8 as char);
            } else if cur.len() >= min_chars {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            i += 2;
        }
        if cur.len() >= min_chars {
            out.push(cur);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MTGO_APPLICATION: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<asmv1:assembly manifestVersion="1.0" xmlns:asmv1="urn:schemas-microsoft-com:asm.v1" xmlns:asmv2="urn:schemas-microsoft-com:asm.v2">
  <assemblyIdentity name="MTGO.application" version="3.4.161.4724" language="neutral" processorArchitecture="msil" />
  <description asmv2:publisher="Daybreak Game Company LLC" asmv2:product="Magic The Gathering Online ">Magic The Gathering Online </description>
  <deployment install="true" minimumRequiredVersion="3.4.161.4724">
    <deploymentProvider codebase="http://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application" />
  </deployment>
  <compatibleFrameworks xmlns="urn:schemas-microsoft-com:clickonce.v2">
    <framework targetVersion="4.7.2" profile="Full" supportedRuntime="4.0.30319" />
  </compatibleFrameworks>
  <dependency>
    <dependentAssembly dependencyType="install" codebase="3.4.161.4724.20261217140141\MTGO.exe.manifest" size="475292" />
  </dependency>
</asmv1:assembly>"#;

    const SAMPLE_EXE_MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<asmv1:assembly manifestVersion="1.0">
  <entryPoint>
    <commandLine file="MTGO.exe" parameters="--skip-check" />
  </entryPoint>
  <dependency>
    <dependentAssembly dependencyType="install" codebase="MTGO.exe" size="15071864">
      <hash>
        <dsig:DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha256" />
        <dsig:DigestValue>abc123==</dsig:DigestValue>
      </hash>
    </dependentAssembly>
  </dependency>
  <dependency>
    <dependentAssembly dependencyType="install" codebase="Sub Dir\Card.dll" size="226529912">
      <hash>
        <dsig:DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha256" />
        <dsig:DigestValue>def456==</dsig:DigestValue>
      </hash>
    </dependentAssembly>
  </dependency>
  <file name="Assets\logo.png" size="1024">
    <hash>
      <dsig:DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha1" />
      <dsig:DigestValue>sha1xyz=</dsig:DigestValue>
    </hash>
  </file>
  <file name="..\..\evil.dll" size="10" />
</asmv1:assembly>"#;

    #[test]
    fn parses_real_mtgo_deployment_and_application_manifests() {
        let dep = parse_deployment_manifest(SAMPLE_MTGO_APPLICATION.as_bytes(), None, "MTGO").expect("parse dep");
        assert_eq!(dep.name, "Magic The Gathering Online");
        assert_eq!(dep.publisher, "Daybreak Game Company LLC");
        assert_eq!(dep.version, "3.4.161.4724");
        assert_eq!(dep.app_id, "magic-the-gathering-online");
        assert_eq!(dep.deployment_url, "http://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application");
        assert_eq!(dep.manifest_codebase, "3.4.161.4724.20261217140141/MTGO.exe.manifest");
        assert!(!dep.map_file_extensions);
        assert_eq!(dep.target_framework.as_deref(), Some("4.7.2"));

        let app = parse_application_manifest(SAMPLE_EXE_MANIFEST.as_bytes()).expect("parse app");
        assert_eq!(app.entry_exe, "MTGO.exe");
        assert_eq!(app.entry_args, "--skip-check");
        assert_eq!(app.files.len(), 3, "path-traversal entry must be rejected");
        assert_eq!(app.files[0].relative_path, "MTGO.exe");
        assert_eq!(app.files[0].sha256_b64.as_deref(), Some("abc123=="));
        assert_eq!(app.files[1].relative_path, "Sub Dir/Card.dll");
        assert_eq!(app.files[2].relative_path, "Assets/logo.png");
        assert_eq!(app.files[2].sha1_b64.as_deref(), Some("sha1xyz="));

        assert_eq!(
            resolve_relative_url(&dep.deployment_url, &dep.manifest_codebase),
            "http://mtgo.patch.daybreakgames.com/patch/mtg/live/client/3.4.161.4724.20261217140141/MTGO.exe.manifest"
        );
        assert_eq!(
            resolve_relative_url("https://example.com/app/MTGO.exe.manifest", "Sub Dir/Card.dll"),
            "https://example.com/app/Sub%20Dir/Card.dll"
        );
    }

    #[test]
    fn parses_utf16le_appref_ms_and_visual_studio_bootstrapper() {
        let mut appref = vec![0xFF, 0xFE];
        for u in "https://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application#MTGO.application, Culture=neutral"
            .encode_utf16()
        {
            appref.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(
            parse_appref_ms(&appref).as_deref(),
            Some("https://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application")
        );

        let mut fake_pe = b"MZ\x90\x00".to_vec();
        for s in [
            "Launching application manifest via dfshim",
            "http://mtgo.patch.daybreakgames.com/patch/mtg/live/client",
            "Begin Application\r\n\tName=\"MTGO.application\"\r\n\tUrlName=\"MTGO.application\"\r\nEnd Application",
        ] {
            for u in s.encode_utf16() {
                fake_pe.extend_from_slice(&u.to_le_bytes());
            }
            fake_pe.extend_from_slice(&[0, 0]);
        }
        assert_eq!(
            extract_bootstrapper_application_url(&fake_pe).as_deref(),
            Some("http://mtgo.patch.daybreakgames.com/patch/mtg/live/client/MTGO.application")
        );
    }

    #[test]
    fn rejects_path_traversal_and_drive_paths() {
        assert_eq!(sanitize_relative_path("../../Windows/System32/cmd.exe"), None);
        assert_eq!(sanitize_relative_path("C:\\evil.dll"), None);
        assert_eq!(sanitize_relative_path("/etc/passwd"), None);
        assert_eq!(sanitize_relative_path("Assets\\Cards\\alpha.png").as_deref(), Some("Assets/Cards/alpha.png"));
        assert_eq!(sanitize_relative_path("a\0b"), None);

        // Malformed / adversarial ClickOnce manifests (issue #93)
        assert!(parse_application_manifest(b"<assembly></assembly>").is_err());
        let sha1_xml = r#"<assembly>
            <dependentAssembly dependencyType="install" codebase="bin\Tool.exe" size="128">
                <dsig:DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha1" />
                <dsig:DigestValue>ABC123==</dsig:DigestValue>
            </dependentAssembly>
            <file name="data\cfg.xml" size="64" />
        </assembly>"#;
        let parsed = parse_application_manifest(sha1_xml.as_bytes()).expect("sha1 + self-closing file");
        assert_eq!(parsed.entry_exe, "bin/Tool.exe");
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].sha1_b64.as_deref(), Some("ABC123=="));
        assert_eq!(
            resolve_relative_url("https://dl.test/app/a.manifest", "sub\\my #1%file.dll"),
            "https://dl.test/app/sub/my%20%231%25file.dll"
        );
    }
}
