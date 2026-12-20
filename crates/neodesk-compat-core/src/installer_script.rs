// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native OS Scripted Game Installer Engine & Community Catalog Parser.
//!
//! Brings full Lutris-class scripted game installation natively into NeoDesk OS with zero external
//! Lutris binary dependency:
//! - Parses community game catalog search responses (`CatalogGame`) and installer script JSON
//!   (`InstallScript`) as well as local `.yml` / `.yaml` Lutris-compatible installer scripts via a
//!   zero-dependency pure-Rust YAML subset parser.
//! - Provides verified built-in 1-click installer scripts for major PC game storefronts
//!   (Battle.net, EA App, Ubisoft Connect, Epic Games Store, GOG Galaxy, Rockstar, `HoYoPlay`,
//!   Star Citizen, Wargaming.net) so users never get bounced to a browser or third-party app.
//! - Enforces strict path containment (`$GAMEDIR` / `$CACHE`) on every file extraction, move, merge,
//!   copy, write, and execution step so scripts can never escape the game's isolated sandbox.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One community game search result returned by the catalog API or built-in registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogGame {
    /// Human-readable game or storefront title.
    pub name: String,
    /// Stable URL slug (e.g. `"battlenet"`, `"diablo-iv"`).
    pub slug: String,
    /// Release year, when known.
    pub year: Option<u32>,
    /// Landscape banner image URL, when available.
    pub banner_url: Option<String>,
    /// Portrait cover art URL, when available.
    pub coverart: Option<String>,
    /// Square icon URL, when available.
    pub icon_url: Option<String>,
    /// Supported platforms reported by the catalog (e.g. `["Windows"]`).
    pub platforms: Vec<String>,
    /// True when backed by a verified built-in NeoDesk script (available even offline).
    pub builtin: bool,
}

/// Source for one named file declared in an installer script's `files:` list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptFileSource {
    /// Direct HTTP(S) download URL with optional explicit filename.
    Url {
        /// Official download URL.
        url: String,
        /// Filename to store inside `$CACHE`.
        filename: String,
    },
    /// User-supplied local file prompt (e.g. `N/A:Select the Windows setup.exe file`).
    LocalPrompt {
        /// Prompt message shown in the file picker.
        prompt: String,
    },
}

/// One declared file input in an installer script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptFile {
    /// Variable identifier referenced by later installer steps (e.g. `"setup"`).
    pub id: String,
    /// Download URL or local file prompt.
    pub source: ScriptFileSource,
}

/// Target game launch metadata produced by an installer script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptGameConfig {
    /// Target executable path (relative to `$GAMEDIR` / `pfx` or containing `$GAMEDIR`).
    pub exe: String,
    /// Optional command-line arguments.
    pub args: Vec<String>,
    /// Optional working directory.
    pub working_dir: Option<String>,
    /// Architecture (`"win64"` or `"win32"`).
    pub arch: String,
    /// Optional GOG product ID.
    pub gogid: Option<String>,
}

/// Wine / Proton graphics & override settings requested by an installer script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // mirrors script schema toggle flags
pub struct ScriptWineConfig {
    /// Optional requested runner version tag.
    pub version: Option<String>,
    /// Enable DXVK (DirectX 8/9/10/11 → Vulkan).
    pub dxvk: bool,
    /// Enable VKD3D-Proton (DirectX 12 → Vulkan).
    pub vkd3d: bool,
    /// Enable Esync.
    pub esync: bool,
    /// Enable Fsync.
    pub fsync: bool,
    /// Explicit Wine DLL overrides (`dll -> mode`).
    pub overrides: BTreeMap<String, String>,
}

impl Default for ScriptWineConfig {
    fn default() -> Self {
        Self { version: None, dxvk: true, vkd3d: true, esync: true, fsync: true, overrides: BTreeMap::new() }
    }
}

/// System-level performance & environment settings requested by an installer script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSystemConfig {
    /// Extra environment variables passed at launch.
    pub env: BTreeMap<String, String>,
    /// Request Game Mode (`gamemoderun` + `scx_lavd` + compositor Game Mode).
    pub gamemode: bool,
    /// Request Gamescope microcompositor.
    pub gamescope: bool,
    /// Request `MangoHud` overlay.
    pub mangohud: bool,
}

/// One typed action inside an installer script's `installer:` sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptStep {
    /// Initialize an isolated Windows prefix (`create_prefix`).
    CreatePrefix {
        /// `"win64"` or `"win32"`.
        arch: String,
        /// Optional user-facing progress message.
        description: Option<String>,
    },
    /// Execute a Windows `.exe` or `.msi` inside the isolated prefix (`wineexec`).
    WineExec {
        /// File ID (from `files:`) or path inside `$GAMEDIR` / `$CACHE`.
        executable: String,
        /// Optional argument string.
        args: Option<String>,
        /// Optional working directory.
        working_dir: Option<String>,
        /// Optional progress description.
        description: Option<String>,
        /// Whether to wait for the installer process to exit before proceeding.
        blocking: bool,
    },
    /// Install Wine runtime components via `winetricks` / native cached runtimes.
    Winetricks {
        /// Space-separated verb list (e.g. `"vcrun2022 d3dcompiler_47"`).
        app: String,
        /// Optional progress description.
        description: Option<String>,
    },
    /// Apply one Windows Registry key/value cleanly via headless `regedit /s`.
    SetRegedit {
        /// Registry key path (e.g. `HKEY_CURRENT_USER\Software\Wine\DXVA2`).
        path: String,
        /// Value name.
        key: String,
        /// Value data.
        value: String,
        /// Optional registry value type (`REG_SZ`, `REG_DWORD`).
        value_type: Option<String>,
        /// Optional progress description.
        description: Option<String>,
    },
    /// Wait for or terminate background prefix services (`wineserver`).
    WineServer {
        /// Optional flag (`"-w"` or `"-k"`).
        args: Option<String>,
    },
    /// Extract an archive (`.zip`, `.tar.*`, `.7z`, `.rar`, Inno Setup) into `$GAMEDIR`.
    Extract {
        /// File ID or path inside `$GAMEDIR` / `$CACHE`.
        file: String,
        /// Destination directory inside `$GAMEDIR`.
        dst: String,
        /// Optional extractor format hint (`"innoextract"`, `"zip"`, `"7z"`, `"tar"`).
        format: Option<String>,
        /// Optional progress description.
        description: Option<String>,
    },
    /// Move a file or directory safely within `$GAMEDIR` / `$CACHE`.
    Move {
        /// Source file ID or path.
        src: String,
        /// Destination path inside `$GAMEDIR`.
        dst: String,
    },
    /// Merge directory contents safely into `$GAMEDIR`.
    Merge {
        /// Source file ID or directory.
        src: String,
        /// Destination directory inside `$GAMEDIR`.
        dst: String,
    },
    /// Copy a file or directory safely into `$GAMEDIR`.
    Copy {
        /// Source file ID or path.
        src: String,
        /// Destination path inside `$GAMEDIR`.
        dst: String,
    },
    /// Mark a file inside `$GAMEDIR` executable (`chmod +x`).
    ChmodX {
        /// Target file inside `$GAMEDIR`.
        file: String,
    },
    /// Write UTF-8 text content to a file inside `$GAMEDIR`.
    WriteFile {
        /// Destination file path inside `$GAMEDIR`.
        file: String,
        /// File content.
        content: String,
    },
    /// Write or shallow-merge a JSON configuration file inside `$GAMEDIR`.
    WriteJson {
        /// Destination JSON path inside `$GAMEDIR`.
        file: String,
        /// JSON object payload.
        data: Value,
        /// When true, merge top-level keys into existing JSON if present.
        merge: bool,
    },
    /// Write an INI section/key/value entry inside `$GAMEDIR`.
    WriteConfig {
        /// Destination `.ini` / `.cfg` file path inside `$GAMEDIR`.
        file: String,
        /// INI section header (without brackets).
        section: String,
        /// Key name.
        key: String,
        /// Value text.
        value: String,
    },
    /// Run a local executable inside `$GAMEDIR` / `$CACHE` (never invokes arbitrary shell commands).
    Execute {
        /// Executable file ID or path inside `$GAMEDIR` / `$CACHE`.
        file: String,
        /// Optional argument list.
        args: Vec<String>,
        /// Optional working directory inside `$GAMEDIR`.
        working_dir: Option<String>,
    },
}

/// A complete, self-contained game or storefront installation script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallScript {
    /// Human-readable game or storefront name.
    pub name: String,
    /// Stable game slug (e.g. `"battlenet"`).
    pub game_slug: String,
    /// Installer variant slug (e.g. `"battlenet-standard"`).
    pub slug: String,
    /// Installer variant label (e.g. `"Standard"`, `"Official Windows Client"`).
    pub version: String,
    /// Runner family (`"wine"`, `"linux"`, `"dosbox"`, `"scummvm"`, `"libretro"`).
    pub runner: String,
    /// Short description of this installer variant.
    pub description: String,
    /// Optional helpful user notes.
    pub notes: String,
    /// Optional cover or banner image URL.
    pub cover_url: Option<String>,
    /// Files to download or prompt the user to select.
    pub files: Vec<ScriptFile>,
    /// Final game launch configuration.
    pub game: ScriptGameConfig,
    /// Wine / Proton tuning configuration.
    pub wine: ScriptWineConfig,
    /// System / Game Mode / Gamescope configuration.
    pub system: ScriptSystemConfig,
    /// Ordered installation steps.
    pub steps: Vec<ScriptStep>,
}

/// Substitution variables available while resolving script paths and arguments.
#[derive(Debug, Clone)]
pub struct ScriptVars {
    /// Isolated game prefix root (`$GAMEDIR`).
    pub gamedir: PathBuf,
    /// Per-install temporary download cache (`$CACHE`).
    pub cache: PathBuf,
    /// User home directory (`$HOME`).
    pub home: PathBuf,
    /// Current username (`$USER`).
    pub user: String,
    /// Primary display logical width (`$RESOLUTION_WIDTH`).
    pub resolution_width: u32,
    /// Primary display logical height (`$RESOLUTION_HEIGHT`).
    pub resolution_height: u32,
    /// Resolved paths for declared `files:` IDs.
    pub files: BTreeMap<String, PathBuf>,
}

impl ScriptVars {
    /// Expand known Lutris/NeoDesk placeholders inside `raw`.
    #[must_use]
    pub fn expand(&self, raw: &str) -> String {
        if let Some(exact_file) = self.files.get(raw.trim()) {
            return exact_file.to_string_lossy().into_owned();
        }
        let mut out = raw
            .replace("$GAMEDIR", &self.gamedir.to_string_lossy())
            .replace("${GAMEDIR}", &self.gamedir.to_string_lossy())
            .replace("$CACHE", &self.cache.to_string_lossy())
            .replace("${CACHE}", &self.cache.to_string_lossy())
            .replace("$HOME", &self.home.to_string_lossy())
            .replace("$USER", &self.user)
            .replace("$RESOLUTION_WIDTH", &self.resolution_width.to_string())
            .replace("$RESOLUTION_HEIGHT", &self.resolution_height.to_string());
        for (id, path) in &self.files {
            let token = format!("${id}");
            if out.contains(&token) {
                out = out.replace(&token, &path.to_string_lossy());
            }
            let braced = format!("${{{id}}}");
            if out.contains(&braced) {
                out = out.replace(&braced, &path.to_string_lossy());
            }
        }
        out
    }

    /// Resolve a destination path and verify it stays strictly within `self.gamedir` (or `self.cache`
    /// when `allow_cache` is true). Rejects any `..` traversal or absolute path outside the sandbox.
    ///
    /// # Errors
    /// Returns an error if the resolved path escapes the allowed sandbox roots.
    pub fn resolve_contained(&self, raw: &str, allow_cache: bool) -> Result<PathBuf, String> {
        let expanded = self.expand(raw.trim());
        if expanded.is_empty() {
            return Err("script path cannot be empty".to_owned());
        }
        let candidate =
            if Path::new(&expanded).is_absolute() { PathBuf::from(&expanded) } else { self.gamedir.join(&expanded) };
        let normalized = lexical_normalize(&candidate)?;
        let game_root = lexical_normalize(&self.gamedir)?;
        let cache_root = lexical_normalize(&self.cache)?;
        if normalized.starts_with(&game_root) || (allow_cache && normalized.starts_with(&cache_root)) {
            Ok(normalized)
        } else {
            Err(format!(
                "refused unsafe script path '{}' outside isolated game directory '{}'",
                normalized.display(),
                game_root.display()
            ))
        }
    }
}

fn lexical_normalize(path: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(format!("path '{}' traverses above root", path.display()));
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Ok(out)
}

/// Split an argument string into argv tokens respecting single and double quotes.
#[must_use]
pub fn split_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Parse the JSON body returned by `https://lutris.net/api/games?search=...`.
#[must_use]
pub fn parse_catalog_search_json(raw: &str) -> Vec<CatalogGame> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(results) = val.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(results.len());
    for item in results {
        let Some(name) = non_empty_str(item.get("name")) else {
            continue;
        };
        let Some(slug) = non_empty_str(item.get("slug")) else {
            continue;
        };
        let year = item.get("year").and_then(Value::as_u64).and_then(|y| u32::try_from(y).ok());
        let platforms = item
            .get("platforms")
            .and_then(Value::as_array)
            .map_or_default(|arr| arr.iter().filter_map(|p| non_empty_str(p.get("name"))).collect());
        out.push(CatalogGame {
            name,
            slug,
            year,
            banner_url: non_empty_str(item.get("banner_url")),
            coverart: non_empty_str(item.get("coverart")),
            icon_url: non_empty_str(item.get("icon_url")),
            platforms,
            builtin: false,
        });
    }
    out
}

/// Parse either a community installer API response (`{"results": [...]}`) or a single script JSON
/// document into one or more validated [`InstallScript`] entries.
///
/// # Errors
/// Returns a human-readable error string if the JSON is malformed or contains no valid installers.
pub fn parse_installer_api_json(raw: &str) -> Result<Vec<InstallScript>, String> {
    let val: Value = serde_json::from_str(raw).map_err(|err| format!("invalid installer JSON: {err}"))?;
    if let Some(results) = val.get("results").and_then(Value::as_array) {
        let mut scripts = Vec::new();
        for item in results {
            if let Ok(script) = decode_script_value(item) {
                scripts.push(script);
            }
        }
        if scripts.is_empty() {
            return Err("no supported installer scripts found for this title".to_owned());
        }
        return Ok(scripts);
    }
    Ok(vec![decode_script_value(&val)?])
}

/// Parse a local Lutris-compatible `.yml` / `.yaml` (or `.json`) installer script file.
///
/// # Errors
/// Returns a human-readable error if the script cannot be parsed or lacks required fields.
pub fn parse_script_file(raw: &str) -> Result<InstallScript, String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let mut list = parse_installer_api_json(trimmed)?;
        return list.drain(..).next().ok_or_else(|| "installer JSON contained no script".to_owned());
    }
    let yaml_val = parse_yaml_to_json(raw)?;
    decode_script_value(&yaml_val)
}

fn decode_script_value(root: &Value) -> Result<InstallScript, String> {
    let script_obj = root.get("script").filter(|v| v.is_object()).unwrap_or(root);
    let name = non_empty_str(root.get("name"))
        .or_else(|| non_empty_str(script_obj.get("name")))
        .ok_or_else(|| "installer script is missing 'name'".to_owned())?;
    let game_slug = non_empty_str(root.get("game_slug"))
        .or_else(|| non_empty_str(root.get("slug")))
        .or_else(|| non_empty_str(script_obj.get("game_slug")))
        .unwrap_or_else(|| crate::prefix::sanitize_app_id(&name));
    let slug = non_empty_str(root.get("slug")).unwrap_or_else(|| game_slug.clone());
    let version = non_empty_str(root.get("version")).unwrap_or_else(|| "Standard".to_owned());
    let runner = non_empty_str(root.get("runner"))
        .or_else(|| non_empty_str(script_obj.get("runner")))
        .unwrap_or_else(|| "wine".to_owned())
        .to_ascii_lowercase();
    let description = non_empty_str(root.get("description")).unwrap_or_else(|| name.clone());
    let notes = non_empty_str(root.get("notes")).unwrap_or_default();
    let cover_url = non_empty_str(root.get("coverart")).or_else(|| non_empty_str(root.get("banner_url")));

    let files = parse_script_files(script_obj.get("files"));
    let game = parse_script_game(script_obj.get("game"));
    let wine = parse_script_wine(script_obj.get("wine"));
    let system = parse_script_system(script_obj.get("system"));
    let steps = parse_script_steps(script_obj.get("installer"));

    Ok(InstallScript {
        name,
        game_slug,
        slug,
        version,
        runner,
        description,
        notes,
        cover_url,
        files,
        game,
        wine,
        system,
        steps,
    })
}

fn parse_script_files(node: Option<&Value>) -> Vec<ScriptFile> {
    let Some(arr) = node.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(map) = entry.as_object() else {
            continue;
        };
        for (id, spec) in map {
            if let Some(raw_str) = spec.as_str() {
                if let Some(prompt) = raw_str.strip_prefix("N/A:") {
                    out.push(ScriptFile {
                        id: id.clone(),
                        source: ScriptFileSource::LocalPrompt { prompt: prompt.trim().to_owned() },
                    });
                } else if raw_str.starts_with("http://") || raw_str.starts_with("https://") {
                    let filename = infer_filename_from_url(raw_str, id);
                    out.push(ScriptFile {
                        id: id.clone(),
                        source: ScriptFileSource::Url { url: raw_str.to_owned(), filename },
                    });
                }
            } else if let Some(obj) = spec.as_object()
                && let Some(url) = non_empty_str(obj.get("url"))
            {
                let filename = non_empty_str(obj.get("filename")).unwrap_or_else(|| infer_filename_from_url(&url, id));
                out.push(ScriptFile { id: id.clone(), source: ScriptFileSource::Url { url, filename } });
            }
        }
    }
    out
}

fn infer_filename_from_url(url: &str, fallback_id: &str) -> String {
    let stripped = url.split('?').next().unwrap_or(url);
    if let Some(seg) = stripped.rsplit('/').next()
        && !seg.is_empty()
        && seg.contains('.')
    {
        return sanitize_filename(seg);
    }
    format!("{}.bin", crate::prefix::sanitize_app_id(fallback_id))
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." { "installer.bin".to_owned() } else { cleaned }
}

fn parse_script_game(node: Option<&Value>) -> ScriptGameConfig {
    let Some(obj) = node.and_then(Value::as_object) else {
        return ScriptGameConfig { arch: "win64".to_owned(), ..ScriptGameConfig::default() };
    };
    let exe = non_empty_str(obj.get("exe")).or_else(|| non_empty_str(obj.get("main_file"))).unwrap_or_default();
    let args = non_empty_str(obj.get("args")).map_or_default(|s| split_args(&s));
    let working_dir = non_empty_str(obj.get("working_dir"));
    let arch = non_empty_str(obj.get("arch")).unwrap_or_else(|| "win64".to_owned());
    let gogid = obj.get("gogid").and_then(|v| match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    ScriptGameConfig { exe, args, working_dir, arch, gogid }
}

fn parse_script_wine(node: Option<&Value>) -> ScriptWineConfig {
    let mut cfg = ScriptWineConfig::default();
    let Some(obj) = node.and_then(Value::as_object) else {
        return cfg;
    };
    cfg.version = non_empty_str(obj.get("version"));
    if let Some(b) = value_as_bool(obj.get("dxvk")) {
        cfg.dxvk = b;
    }
    if let Some(b) = value_as_bool(obj.get("vkd3d")) {
        cfg.vkd3d = b;
    }
    if let Some(b) = value_as_bool(obj.get("esync")) {
        cfg.esync = b;
    }
    if let Some(b) = value_as_bool(obj.get("fsync")) {
        cfg.fsync = b;
    }
    if let Some(ovr) = obj.get("overrides").and_then(Value::as_object) {
        for (k, v) in ovr {
            if let Some(val) = v.as_str() {
                let mapped = match val.trim().to_ascii_lowercase().as_str() {
                    "disabled" => String::new(),
                    "native" => "n".to_owned(),
                    "builtin" => "b".to_owned(),
                    "native,builtin" | "n,b" => "n,b".to_owned(),
                    "builtin,native" | "b,n" => "b,n".to_owned(),
                    other => other.to_owned(),
                };
                cfg.overrides.insert(k.clone(), mapped);
            }
        }
    }
    cfg
}

fn parse_script_system(node: Option<&Value>) -> ScriptSystemConfig {
    let mut cfg = ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() };
    let Some(obj) = node.and_then(Value::as_object) else {
        return cfg;
    };
    if let Some(env_map) = obj.get("env").and_then(Value::as_object) {
        for (k, v) in env_map {
            let rendered = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => if *b { "1" } else { "0" }.to_owned(),
                _ => continue,
            };
            cfg.env.insert(k.clone(), rendered);
        }
    }
    if let Some(b) = value_as_bool(obj.get("gamemode")) {
        cfg.gamemode = b;
    }
    if let Some(b) = value_as_bool(obj.get("gamescope")) {
        cfg.gamescope = b;
    }
    if let Some(b) = value_as_bool(obj.get("mangohud")) {
        cfg.mangohud = b;
    }
    cfg
}

#[allow(clippy::too_many_lines)] // maps each Lutris installer action variant cleanly in one place
fn parse_script_steps(node: Option<&Value>) -> Vec<ScriptStep> {
    let Some(arr) = node.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for entry in arr {
        let Some(map) = entry.as_object() else {
            continue;
        };
        if let Some(task) = map.get("task").and_then(Value::as_object) {
            let kind = non_empty_str(task.get("name")).unwrap_or_default().to_ascii_lowercase();
            let description = non_empty_str(task.get("description"));
            match kind.as_str() {
                "create_prefix" => {
                    let arch = non_empty_str(task.get("arch")).unwrap_or_else(|| "win64".to_owned());
                    steps.push(ScriptStep::CreatePrefix { arch, description });
                }
                "wineexec" => {
                    if let Some(executable) = non_empty_str(task.get("executable")) {
                        steps.push(ScriptStep::WineExec {
                            executable,
                            args: non_empty_str(task.get("args")),
                            working_dir: non_empty_str(task.get("working_dir")),
                            description,
                            blocking: value_as_bool(task.get("blocking")).unwrap_or(true),
                        });
                    }
                }
                "winetricks" => {
                    if let Some(app) = non_empty_str(task.get("app")) {
                        steps.push(ScriptStep::Winetricks { app, description });
                    }
                }
                "set_regedit" => {
                    if let (Some(path), Some(key)) = (non_empty_str(task.get("path")), non_empty_str(task.get("key"))) {
                        let value = task.get("value").map_or_default(|v| match v {
                            Value::String(s) => s.clone(),
                            Value::Number(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => String::new(),
                        });
                        steps.push(ScriptStep::SetRegedit {
                            path,
                            key,
                            value,
                            value_type: non_empty_str(task.get("type")),
                            description,
                        });
                    }
                }
                "wineserver" | "winekill" => {
                    steps.push(ScriptStep::WineServer { args: non_empty_str(task.get("args")) });
                }
                _ => {}
            }
        } else if let Some(ext) = map.get("extract").and_then(Value::as_object) {
            if let Some(file) = non_empty_str(ext.get("file")).or_else(|| non_empty_str(ext.get("src"))) {
                let dst = non_empty_str(ext.get("dst")).unwrap_or_else(|| "$GAMEDIR".to_owned());
                steps.push(ScriptStep::Extract {
                    file,
                    dst,
                    format: non_empty_str(ext.get("format")),
                    description: non_empty_str(ext.get("description")),
                });
            }
        } else if let Some(mv) = map.get("move").and_then(Value::as_object) {
            if let (Some(src), Some(dst)) = (non_empty_str(mv.get("src")), non_empty_str(mv.get("dst"))) {
                steps.push(ScriptStep::Move { src, dst });
            }
        } else if let Some(mg) = map.get("merge").and_then(Value::as_object) {
            if let (Some(src), Some(dst)) = (non_empty_str(mg.get("src")), non_empty_str(mg.get("dst"))) {
                steps.push(ScriptStep::Merge { src, dst });
            }
        } else if let Some(cp) = map.get("copy").and_then(Value::as_object) {
            if let (Some(src), Some(dst)) = (non_empty_str(cp.get("src")), non_empty_str(cp.get("dst"))) {
                steps.push(ScriptStep::Copy { src, dst });
            }
        } else if let Some(file) = map.get("chmodx").and_then(Value::as_str) {
            steps.push(ScriptStep::ChmodX { file: file.trim().to_owned() });
        } else if let Some(wf) = map.get("write_file").and_then(Value::as_object) {
            if let Some(file) = non_empty_str(wf.get("file")) {
                let content = wf.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
                steps.push(ScriptStep::WriteFile { file, content });
            }
        } else if let Some(wj) = map.get("write_json").and_then(Value::as_object) {
            if let (Some(file), Some(data)) = (non_empty_str(wj.get("file")), wj.get("data")) {
                steps.push(ScriptStep::WriteJson {
                    file,
                    data: data.clone(),
                    merge: value_as_bool(wj.get("merge")).unwrap_or(true),
                });
            }
        } else if let Some(wc) = map.get("write_config").and_then(Value::as_object) {
            if let (Some(file), Some(section), Some(key)) =
                (non_empty_str(wc.get("file")), non_empty_str(wc.get("section")), non_empty_str(wc.get("key")))
            {
                let value = wc.get("value").map_or_default(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => String::new(),
                });
                steps.push(ScriptStep::WriteConfig { file, section, key, value });
            }
        } else if let Some(ex) = map.get("execute").and_then(Value::as_object)
            && let Some(file) = non_empty_str(ex.get("file"))
        {
            let args = non_empty_str(ex.get("args")).map_or_default(|s| split_args(&s));
            steps.push(ScriptStep::Execute { file, args, working_dir: non_empty_str(ex.get("working_dir")) });
        }
    }
    steps
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

fn value_as_bool(val: Option<&Value>) -> Option<bool> {
    match val? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(true),
            "false" | "no" | "0" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        _ => None,
    }
}

/// Verified built-in 1-click PC storefront & publisher client installer scripts built directly
/// into NeoDesk OS (so every major PC game client installs natively with 1 click, zero external
/// Lutris or manual browser downloads).
#[must_use]
#[allow(clippy::too_many_lines)] // complete curated table of major PC storefront installer scripts
pub fn builtin_storefront_scripts() -> Vec<InstallScript> {
    vec![
        InstallScript {
            name: "Battle.net".to_owned(),
            game_slug: "battle-net".to_owned(),
            slug: "neodesk-battle-net".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Blizzard Battle.net client for World of Warcraft, Diablo IV, Overwatch 2, and StarCraft"
                .to_owned(),
            notes: "Games install cleanly into the isolated library so runtime repairs never lose downloads.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://www.battle.net/download/getInstallerForGame?os=win&version=LIVE&gameProgram=BATTLENET_APP"
                        .to_owned(),
                    filename: "Battle.net-Setup.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files (x86)/Battle.net/Battle.net Launcher.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files (x86)/Battle.net".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig {
                overrides: BTreeMap::from([("locationapi".to_owned(), String::new())]),
                ..ScriptWineConfig::default()
            },
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Battle.net runtime…".to_owned()),
                },
                ScriptStep::SetRegedit {
                    path: "HKEY_CURRENT_USER\\Software\\Wine\\DXVA2".to_owned(),
                    key: "backend".to_owned(),
                    value: "va".to_owned(),
                    value_type: Some("REG_SZ".to_owned()),
                    description: Some("Optimizing hardware video acceleration…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official Battle.net installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Epic Games Store".to_owned(),
            game_slug: "epic-games-store".to_owned(),
            slug: "neodesk-epic-games-store".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Official Epic Games Store client with Vulkan rendering and isolated game library".to_owned(),
            notes: "Includes -opengl and -SkipBuildPatchPrereq for smooth launcher rendering.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://launcher-public-service-prod06.ol.epicgames.com/launcher/api/installer/download/EpicGamesLauncherInstaller.msi"
                        .to_owned(),
                    filename: "EpicGamesLauncherInstaller.msi".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files (x86)/Epic Games/Launcher/Portal/Binaries/Win32/EpicGamesLauncher.exe"
                    .to_owned(),
                args: vec!["-opengl".to_owned(), "-SkipBuildPatchPrereq".to_owned()],
                working_dir: Some(
                    "drive_c/Program Files (x86)/Epic Games/Launcher/Portal/Binaries/Win32".to_owned(),
                ),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Epic Games runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: Some("/q".to_owned()),
                    working_dir: None,
                    description: Some("Installing Epic Games Store…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "EA App".to_owned(),
            game_slug: "ea-app".to_owned(),
            slug: "neodesk-ea-app".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Electronic Arts client for EA Play, Mass Effect, Star Wars Jedi, and The Sims".to_owned(),
            notes: "Pre-provisions Visual C++ 2022 runtime automatically.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://origin-a.akamaihd.net/EA-Desktop-Client-Download/installer-releases/EAappInstaller.exe"
                        .to_owned(),
                    filename: "EAappInstaller.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files/Electronic Arts/EA Desktop/EA Desktop/EALauncher.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files/Electronic Arts/EA Desktop/EA Desktop".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated EA App runtime…".to_owned()),
                },
                ScriptStep::Winetricks {
                    app: "vcrun2022".to_owned(),
                    description: Some("Installing Visual C++ runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official EA App installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Ubisoft Connect".to_owned(),
            game_slug: "ubisoft-connect".to_owned(),
            slug: "neodesk-ubisoft-connect".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Ubisoft Connect client for Assassin's Creed, Far Cry, and Rainbow Six".to_owned(),
            notes: "Configured with Vulkan DirectX acceleration and isolated game storage.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://static3.cdn.ubi.com/orbit/launcher_installer/UbisoftConnectInstaller.exe".to_owned(),
                    filename: "UbisoftConnectInstaller.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/UbisoftConnect.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Ubisoft Connect runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official Ubisoft Connect installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "GOG Galaxy".to_owned(),
            game_slug: "gog-galaxy".to_owned(),
            slug: "neodesk-gog-galaxy".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "DRM-free GOG Galaxy client with cloud saves, achievements, and offline backup support"
                .to_owned(),
            notes: "You can also double-click any offline GOG setup_*.exe in File Explorer to install directly."
                .to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://webinstallers.gog-statics.com/download/GOG_Galaxy_2.0.exe".to_owned(),
                    filename: "GOG_Galaxy_2.0.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files (x86)/GOG Galaxy/GalaxyClient.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files (x86)/GOG Galaxy".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated GOG Galaxy runtime…".to_owned()),
                },
                ScriptStep::Winetricks {
                    app: "vcrun2022".to_owned(),
                    description: Some("Installing Visual C++ runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official GOG Galaxy installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Rockstar Games Launcher".to_owned(),
            game_slug: "rockstar-launcher".to_owned(),
            slug: "neodesk-rockstar-launcher".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK/VKD3D)".to_owned(),
            runner: "wine".to_owned(),
            description: "Rockstar client for Grand Theft Auto V and Red Dead Redemption 2 with Vulkan tuning"
                .to_owned(),
            notes: "Pre-tuned with DXVK, VKD3D-Proton, and Game Mode.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://gamedownloads.rockstargames.com/public/installer/Rockstar-Games-Launcher.exe"
                        .to_owned(),
                    filename: "Rockstar-Games-Launcher.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files/Rockstar Games/Launcher/LauncherPatcher.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files/Rockstar Games/Launcher".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Rockstar Games runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official Rockstar Games Launcher installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Amazon Games".to_owned(),
            game_slug: "amazon-games".to_owned(),
            slug: "neodesk-amazon-games".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Official Amazon Games / Prime Gaming PC client with isolated library".to_owned(),
            notes: "Games claimed via Prime Gaming install cleanly inside the isolated library.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://download.amazongames.com/AmazonGamesSetup.exe".to_owned(),
                    filename: "AmazonGamesSetup.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/users/steamuser/AppData/Local/Amazon Games/App/Amazon Games.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/users/steamuser/AppData/Local/Amazon Games/App".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Amazon Games runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official Amazon Games installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Star Citizen (RSI Launcher)".to_owned(),
            game_slug: "star-citizen".to_owned(),
            slug: "neodesk-star-citizen".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK/VKD3D)".to_owned(),
            runner: "wine".to_owned(),
            description: "Roberts Space Industries Launcher pre-tuned with high vm.max_map_count and Game Mode"
                .to_owned(),
            notes: "NeoDesk ships vm.max_map_count=2147483642 and scx_lavd out of the box for Star Citizen."
                .to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://install.robertsspaceindustries.com/rel/2/RSI%20Launcher-Setup-2.19.2.exe".to_owned(),
                    filename: "RSI-Launcher-Setup.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files/Roberts Space Industries/RSI Launcher/RSI Launcher.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files/Roberts Space Industries/RSI Launcher".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Star Citizen runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: Some("/S".to_owned()),
                    working_dir: None,
                    description: Some("Installing official RSI Launcher…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "HoYoPlay (HoYoverse)".to_owned(),
            game_slug: "hoyoplay".to_owned(),
            slug: "neodesk-hoyoplay".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "HoYoverse unified launcher for Genshin Impact, Honkai: Star Rail, and Zenless Zone Zero"
                .to_owned(),
            notes: "Pre-provisions Visual C++ 2019 and CoreFonts automatically; updates itself on first launch."
                .to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://download-porter.hoyoverse.com/download-porter/2025/02/21/VYTpXlbWo8_1.4.5.222_1_0_hyp_hoyoverse_prod_202502081529_XFGRLkBk.exe"
                        .to_owned(),
                    filename: "HoYoPlay-Setup.exe".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/Program Files/HoYoPlay/launcher.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/Program Files/HoYoPlay".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated HoYoPlay runtime…".to_owned()),
                },
                ScriptStep::Winetricks {
                    app: "vcrun2019 corefonts".to_owned(),
                    description: Some("Installing Visual C++ and font runtimes…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running official HoYoPlay installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "Wargaming.net Game Center".to_owned(),
            game_slug: "wargaming-center".to_owned(),
            slug: "neodesk-wargaming-center".to_owned(),
            version: "NeoDesk Native (GE-Proton + DXVK)".to_owned(),
            runner: "wine".to_owned(),
            description: "Wargaming.net Game Center for World of Tanks and World of Warships".to_owned(),
            notes: "Select the official Wargaming Game Center .exe from wargaming.net/en/wgc to install cleanly."
                .to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup".to_owned(),
                source: ScriptFileSource::LocalPrompt {
                    prompt: "Select the Wargaming Game Center installer (.exe from wargaming.net/en/wgc)".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "drive_c/ProgramData/Wargaming.net/GameCenter/wgc.exe".to_owned(),
                args: Vec::new(),
                working_dir: Some("drive_c/ProgramData/Wargaming.net/GameCenter".to_owned()),
                arch: "win64".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: true, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::CreatePrefix {
                    arch: "win64".to_owned(),
                    description: Some("Preparing isolated Wargaming.net runtime…".to_owned()),
                },
                ScriptStep::WineExec {
                    executable: "setup".to_owned(),
                    args: None,
                    working_dir: None,
                    description: Some("Running Wargaming.net Game Center installer…".to_owned()),
                    blocking: true,
                },
            ],
        },
        InstallScript {
            name: "itch.io (Native Linux)".to_owned(),
            game_slug: "itch-io".to_owned(),
            slug: "neodesk-itch-io".to_owned(),
            version: "Official Native Linux Client".to_owned(),
            runner: "linux".to_owned(),
            description: "Official itch.io indie games desktop client installed natively for Linux".to_owned(),
            notes: "Downloads the official Linux itch-setup launcher directly from broth.itch.zone.".to_owned(),
            cover_url: None,
            files: vec![ScriptFile {
                id: "setup_zip".to_owned(),
                source: ScriptFileSource::Url {
                    url: "https://broth.itch.zone/itch-setup/linux-amd64/LATEST/archive/default".to_owned(),
                    filename: "itch-setup.zip".to_owned(),
                },
            }],
            game: ScriptGameConfig {
                exe: "$GAMEDIR/itch-setup".to_owned(),
                args: Vec::new(),
                working_dir: Some("$GAMEDIR".to_owned()),
                arch: "linux".to_owned(),
                gogid: None,
            },
            wine: ScriptWineConfig::default(),
            system: ScriptSystemConfig { gamemode: false, ..ScriptSystemConfig::default() },
            steps: vec![
                ScriptStep::Extract {
                    file: "setup_zip".to_owned(),
                    dst: "$GAMEDIR".to_owned(),
                    format: Some("zip".to_owned()),
                    description: Some("Extracting official itch.io Linux client…".to_owned()),
                },
                ScriptStep::ChmodX { file: "$GAMEDIR/itch-setup".to_owned() },
            ],
        },
    ]
}

/// Find a verified built-in storefront installer script by slug or ID.
#[must_use]
pub fn builtin_script_by_slug(slug: &str) -> Option<InstallScript> {
    let needle = slug.trim().to_ascii_lowercase();
    builtin_storefront_scripts().into_iter().find(|s| s.game_slug == needle || s.slug == needle)
}

/// Convert all built-in storefront scripts into [`CatalogGame`] search cards (available offline).
#[must_use]
pub fn builtin_catalog_games(query: &str) -> Vec<CatalogGame> {
    let q = query.trim().to_ascii_lowercase();
    builtin_storefront_scripts()
        .into_iter()
        .filter(|s| {
            q.is_empty()
                || s.name.to_ascii_lowercase().contains(&q)
                || s.game_slug.contains(&q)
                || s.description.to_ascii_lowercase().contains(&q)
        })
        .map(|s| CatalogGame {
            name: s.name,
            slug: s.game_slug,
            year: None,
            banner_url: None,
            coverart: s.cover_url,
            icon_url: None,
            platforms: vec!["Windows".to_owned()],
            builtin: true,
        })
        .collect()
}

// ── Zero-dependency pure-Rust YAML subset parser (handles real Lutris YAML installer scripts) ──

#[derive(Debug, Clone)]
struct YamlLine {
    indent: usize,
    text: String,
}

/// Convert a Lutris-compatible YAML document into a `serde_json::Value` tree without external
/// YAML crate dependencies (keeps `--locked` dependency graph minimal and zero-bloat).
///
/// # Errors
/// Returns an error if the YAML document is empty or structurally invalid.
pub fn parse_yaml_to_json(raw: &str) -> Result<Value, String> {
    let lines = preprocess_yaml_lines(raw);
    if lines.is_empty() {
        return Err("YAML script is empty".to_owned());
    }
    let mut cursor = 0;
    parse_yaml_node(&lines, &mut cursor, lines[0].indent)
}

fn preprocess_yaml_lines(raw: &str) -> Vec<YamlLine> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let stripped = strip_yaml_comment(line);
        let trimmed = stripped.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = stripped.chars().take_while(|c| *c == ' ').count();
        out.push(YamlLine { indent, text: trimmed.to_owned() });
    }
    out
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_space = true;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double && prev_space => return &line[..idx],
            _ => {}
        }
        prev_space = ch.is_whitespace();
    }
    line
}

fn parse_yaml_node(lines: &[YamlLine], cursor: &mut usize, base_indent: usize) -> Result<Value, String> {
    if *cursor >= lines.len() {
        return Ok(Value::Null);
    }
    if lines[*cursor].text.starts_with("- ") || lines[*cursor].text == "-" {
        parse_yaml_sequence(lines, cursor, base_indent)
    } else if split_yaml_kv(&lines[*cursor].text).is_some() {
        parse_yaml_mapping(lines, cursor, base_indent)
    } else {
        let val = parse_yaml_scalar(&lines[*cursor].text);
        *cursor += 1;
        Ok(val)
    }
}

fn parse_yaml_sequence(lines: &[YamlLine], cursor: &mut usize, base_indent: usize) -> Result<Value, String> {
    let mut arr = Vec::new();
    while *cursor < lines.len() {
        let line = &lines[*cursor];
        if line.indent < base_indent {
            break;
        }
        if line.indent > base_indent || !(line.text.starts_with("- ") || line.text == "-") {
            break;
        }
        let rest = line.text.strip_prefix("- ").unwrap_or("").trim().to_owned();
        let item_indent = line.indent + 2;
        *cursor += 1;
        if rest.is_empty() {
            if *cursor < lines.len() && lines[*cursor].indent > base_indent {
                let next_indent = lines[*cursor].indent;
                arr.push(parse_yaml_node(lines, cursor, next_indent)?);
            } else {
                arr.push(Value::Null);
            }
        } else if let Some((k, v)) = split_yaml_kv(&rest) {
            let mut map = Map::new();
            let val = parse_yaml_inline_or_nested(lines, cursor, item_indent, &v)?;
            map.insert(k, val);
            while *cursor < lines.len() && lines[*cursor].indent >= item_indent {
                if lines[*cursor].indent > item_indent {
                    break;
                }
                if lines[*cursor].text.starts_with("- ") {
                    break;
                }
                if let Some((nk, nv)) = split_yaml_kv(&lines[*cursor].text) {
                    *cursor += 1;
                    let nval = parse_yaml_inline_or_nested(lines, cursor, item_indent, &nv)?;
                    map.insert(nk, nval);
                } else {
                    break;
                }
            }
            arr.push(Value::Object(map));
        } else {
            arr.push(parse_yaml_scalar(&rest));
        }
    }
    Ok(Value::Array(arr))
}

fn parse_yaml_mapping(lines: &[YamlLine], cursor: &mut usize, base_indent: usize) -> Result<Value, String> {
    let mut map = Map::new();
    while *cursor < lines.len() {
        let line = &lines[*cursor];
        if line.indent < base_indent {
            break;
        }
        if line.indent > base_indent || line.text.starts_with("- ") {
            break;
        }
        let Some((key, val_part)) = split_yaml_kv(&line.text) else {
            return Err(format!("expected YAML key: value near '{}'", line.text));
        };
        *cursor += 1;
        let val = parse_yaml_inline_or_nested(lines, cursor, base_indent, &val_part)?;
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

fn parse_yaml_inline_or_nested(
    lines: &[YamlLine],
    cursor: &mut usize,
    parent_indent: usize,
    val_part: &str,
) -> Result<Value, String> {
    if val_part == "|" || val_part == ">" || val_part == "|-" || val_part == ">-" {
        let folded = val_part.starts_with('>');
        let mut collected = Vec::new();
        while *cursor < lines.len() && lines[*cursor].indent > parent_indent {
            collected.push(lines[*cursor].text.clone());
            *cursor += 1;
        }
        let sep = if folded { " " } else { "\n" };
        return Ok(Value::String(collected.join(sep)));
    }
    if val_part.is_empty() {
        if *cursor < lines.len() && lines[*cursor].indent > parent_indent {
            let child_indent = lines[*cursor].indent;
            parse_yaml_node(lines, cursor, child_indent)
        } else {
            Ok(Value::Null)
        }
    } else {
        Ok(parse_yaml_scalar(val_part))
    }
}

fn split_yaml_kv(text: &str) -> Option<(String, String)> {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = text.as_bytes();
    for (idx, ch) in text.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ':' if !in_single && !in_double => {
                let next_is_boundary = idx + 1 == bytes.len() || bytes[idx + 1].is_ascii_whitespace();
                if next_is_boundary {
                    let key = unquote_yaml(text[..idx].trim());
                    let val = text[idx + 1..].trim().to_owned();
                    if !key.is_empty() {
                        return Some((key, val));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn unquote_yaml(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"')) || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    }
}

fn parse_yaml_scalar(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "~" {
        return Value::Null;
    }
    if ((trimmed.starts_with('{') && trimmed.ends_with('}')) || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        return parsed;
    }
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return Value::String(trimmed[1..trimmed.len() - 1].replace("\\n", "\n").replace("\\\"", "\""));
    }
    match trimmed {
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => {
            if let Ok(n) = trimmed.parse::<i64>() {
                Value::Number(n.into())
            } else {
                Value::String(trimmed.to_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_community_catalog_and_installer_api_json() {
        let catalog_json = r#"{
            "count": 1,
            "results": [{
                "name": "Battle.net",
                "slug": "battlenet",
                "year": 1996,
                "banner_url": "https://lutris.net/games/banner/battlenet.jpg",
                "coverart": "https://lutris.net/media/igdb/blizzard.jpg",
                "icon_url": "https://lutris.net/games/icon/battlenet.png",
                "platforms": [{"name": "Windows"}]
            }]
        }"#;
        let games = parse_catalog_search_json(catalog_json);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].slug, "battlenet");
        assert_eq!(games[0].year, Some(1996));
        assert_eq!(games[0].platforms, vec!["Windows"]);

        let installer_json = r#"{
            "count": 1,
            "results": [{
                "name": "Battle.net",
                "game_slug": "battlenet",
                "slug": "battlenet-standard",
                "version": "Standard",
                "runner": "wine",
                "description": "Battle.net",
                "script": {
                    "files": [{"setup": {"filename": "Battle.net-Setup.exe", "url": "https://www.battle.net/setup.exe"}}],
                    "game": {"arch": "win64", "exe": "drive_c/Program Files (x86)/Battle.net/Battle.net Launcher.exe"},
                    "wine": {"dxvk": true, "vkd3d": true, "overrides": {"locationapi": "disabled"}},
                    "system": {"env": {"DXVK_HUD": "fps"}, "gamemode": true},
                    "installer": [
                        {"task": {"name": "create_prefix", "arch": "win64", "prefix": "$GAMEDIR"}},
                        {"task": {"name": "set_regedit", "path": "HKEY_CURRENT_USER\\Software\\Wine\\DXVA2", "key": "backend", "value": "va"}},
                        {"write_json": {"file": "$GAMEDIR/config.json", "data": {"Client": {"Sound": false}}}},
                        {"task": {"name": "wineexec", "executable": "setup", "args": "--lang=enUS"}}
                    ]
                }
            }]
        }"#;
        let scripts = parse_installer_api_json(installer_json).expect("parse API JSON");
        assert_eq!(scripts.len(), 1);
        let s = &scripts[0];
        assert_eq!(s.name, "Battle.net");
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.wine.overrides.get("locationapi").map(String::as_str), Some(""));
        assert_eq!(s.system.env.get("DXVK_HUD").map(String::as_str), Some("fps"));
        assert_eq!(s.steps.len(), 4);
        assert!(matches!(s.steps[0], ScriptStep::CreatePrefix { .. }));
        assert!(matches!(s.steps[1], ScriptStep::SetRegedit { .. }));
        assert!(matches!(s.steps[2], ScriptStep::WriteJson { .. }));
        assert!(matches!(s.steps[3], ScriptStep::WineExec { .. }));
    }

    #[test]
    fn parses_local_yaml_installer_script_with_extract_winetricks_and_local_file_prompt() {
        let yaml = r#"
name: Classic RPG
game_slug: classic-rpg
version: GOG Offline Installer
runner: wine
description: Install from local GOG setup executable
files:
  - installer: "N/A:Select the GOG setup_classic_rpg.exe file"
game:
  arch: win64
  exe: drive_c/GOG Games/Classic RPG/game.exe
  args: "-fullscreen -dx11"
wine:
  dxvk: true
  vkd3d: false
  overrides:
    d3dcompiler_47: native,builtin
installer:
  - task:
      name: create_prefix
      arch: win64
  - extract:
      file: installer
      dst: $GAMEDIR/drive_c/GOG Games/Classic RPG
      format: innoextract
  - task:
      name: winetricks
      app: vcrun2022 d3dcompiler_47
  - write_config:
      file: $GAMEDIR/drive_c/GOG Games/Classic RPG/settings.ini
      section: Display
      key: Fullscreen
      value: 1
"#;
        let script = parse_script_file(yaml).expect("parse YAML");
        assert_eq!(script.name, "Classic RPG");
        assert_eq!(script.game.args, vec!["-fullscreen", "-dx11"]);
        assert!(!script.wine.vkd3d);
        assert_eq!(script.wine.overrides.get("d3dcompiler_47").map(String::as_str), Some("n,b"));
        assert!(matches!(
            script.files[0].source,
            ScriptFileSource::LocalPrompt { ref prompt } if prompt.contains("GOG")
        ));
        assert_eq!(script.steps.len(), 4);
        assert!(matches!(
            script.steps[1],
            ScriptStep::Extract { ref format, .. } if format.as_deref() == Some("innoextract")
        ));
        assert!(matches!(script.steps[3], ScriptStep::WriteConfig { .. }));
    }

    #[test]
    fn script_vars_expand_and_block_sandbox_escape() {
        let vars = ScriptVars {
            gamedir: PathBuf::from("/tmp/neodesk/game"),
            cache: PathBuf::from("/tmp/neodesk/cache"),
            home: PathBuf::from("/home/tester"),
            user: "tester".to_owned(),
            resolution_width: 2560,
            resolution_height: 1600,
            files: BTreeMap::from([("setup".to_owned(), PathBuf::from("/tmp/neodesk/cache/setup.exe"))]),
        };
        assert_eq!(vars.expand("setup"), "/tmp/neodesk/cache/setup.exe");
        assert_eq!(
            vars.resolve_contained("$GAMEDIR/drive_c/Games/cfg.ini", false).expect("inside gamedir"),
            PathBuf::from("/tmp/neodesk/game/drive_c/Games/cfg.ini")
        );
        assert!(vars.resolve_contained("$GAMEDIR/../../etc/passwd", false).is_err());
        assert!(vars.resolve_contained("/etc/shadow", true).is_err());
        assert!(vars.resolve_contained("$CACHE/archive.zip", false).is_err());
        assert!(vars.resolve_contained("$CACHE/archive.zip", true).is_ok());
    }

    #[test]
    fn builtin_storefront_scripts_cover_major_pc_clients() {
        let all = builtin_storefront_scripts();
        assert_eq!(all.len(), 11);
        for slug in [
            "battle-net",
            "epic-games-store",
            "ea-app",
            "ubisoft-connect",
            "gog-galaxy",
            "rockstar-launcher",
            "amazon-games",
            "star-citizen",
            "hoyoplay",
            "wargaming-center",
            "itch-io",
        ] {
            assert!(builtin_script_by_slug(slug).is_some(), "missing built-in storefront script '{slug}'");
        }

        let catalog_all = builtin_catalog_games("");
        assert_eq!(catalog_all.len(), 11);
        let battle = builtin_catalog_games("battle");
        assert_eq!(battle.len(), 1);
        assert_eq!(battle[0].slug, "battle-net");
    }

    #[test]
    fn yaml_parser_handles_sequences_block_scalars_inline_json_and_errors() {
        assert!(parse_yaml_to_json("   # comment only\n---\n...\n").is_err());

        let yaml = r#"
---
name: "Quoted \"App\" # not comment"
enabled: true
disabled: False
count: 42
nothing: null
empty_map:
inline_obj: {"a": 1, "b": true}
inline_arr: ["x", "y"]
literal: |
  line one
  line two
folded: >-
  part one
  part two
items:
  - first
  -
    nested_key: 'single quoted'
  - key1: val1
    key2: 7
"#;
        let val = parse_yaml_to_json(yaml).expect("valid yaml");
        assert_eq!(val["name"], "Quoted \"App\" # not comment");
        assert_eq!(val["enabled"], true);
        assert_eq!(val["disabled"], false);
        assert_eq!(val["count"], 42);
        assert!(val["nothing"].is_null());
        assert!(val["empty_map"].is_null());
        assert_eq!(val["inline_obj"]["a"], 1);
        assert_eq!(val["inline_arr"][1], "y");
        assert_eq!(val["literal"], "line one\nline two");
        assert_eq!(val["folded"], "part one part two");
        assert_eq!(val["items"][0], "first");
        assert_eq!(val["items"][1]["nested_key"], "single quoted");
        assert_eq!(val["items"][2]["key2"], 7);

        let top_seq = parse_yaml_to_json("- alpha\n- beta\n").expect("top-level sequence");
        assert_eq!(top_seq[1], "beta");
    }

    #[test]
    fn decodes_all_installer_step_variants_wine_overrides_and_system_env() {
        let doc = serde_json::json!({
            "name": "Full Test Game",
            "version": "1.2",
            "runner": "wine",
            "description": "Tests every installer action",
            "script": {
                "files": [
                    { "setup": "https://example.com/setup.exe?v=1" },
                    { "patch": { "url": "https://example.com/dl/noext", "filename": "patch.zip" } },
                    { "disc": "N/A:Please select disc image" }
                ],
                "game": {
                    "exe": "drive_c/Game/game.exe",
                    "args": "--fullscreen --lang=en",
                    "working_dir": "$GAMEDIR/drive_c/Game",
                    "gogid": 1_207_658_924
                },
                "wine": {
                    "version": "ge-proton",
                    "dxvk": true,
                    "vkd3d": false,
                    "esync": true,
                    "fsync": false,
                    "overrides": {
                        "d3d11": "native,builtin",
                        "dwrite": "disabled",
                        "msvcr120": "native",
                        "winemenubuilder.exe": "builtin",
                        "ole32": "builtin,native"
                    }
                },
                "system": {
                    "gamemode": true,
                    "gamescope": true,
                    "mangohud": true,
                    "env": { "STR": "val", "NUM": 42, "FLAG": true, "OFF": false }
                },
                "installer": [
                    { "task": { "name": "create_prefix", "arch": "win64" } },
                    { "task": { "name": "wineexec", "executable": "setup", "args": "/S", "blocking": false } },
                    { "task": { "name": "winetricks", "app": "vcrun2022" } },
                    { "task": { "name": "set_regedit", "path": "HKCU\\Software\\Test", "key": "Mode", "value": 1, "type": "REG_DWORD" } },
                    { "task": { "name": "wineserver", "args": "-k" } },
                    { "extract": { "file": "patch", "dst": "$GAMEDIR/patch", "format": "zip" } },
                    { "move": { "src": "$GAMEDIR/a", "dst": "$GAMEDIR/b" } },
                    { "merge": { "src": "$GAMEDIR/b", "dst": "$GAMEDIR/c" } },
                    { "copy": { "src": "$GAMEDIR/c", "dst": "$GAMEDIR/d" } },
                    { "chmodx": "$GAMEDIR/run.sh" },
                    { "write_file": { "file": "$GAMEDIR/cfg.txt", "content": "ok=1" } },
                    { "write_json": { "file": "$GAMEDIR/cfg.json", "data": { "k": "v" }, "merge": false } },
                    { "write_config": { "file": "$GAMEDIR/game.ini", "section": "Video", "key": "Width", "value": "1920" } }
                ]
            }
        });
        let script = decode_script_value(&doc).expect("decode full script");
        assert_eq!(script.files.len(), 3);
        assert_eq!(script.steps.len(), 13);
        assert_eq!(script.game.gogid.as_deref(), Some("1207658924"));
        assert_eq!(script.wine.overrides.get("dwrite").map(String::as_str), Some(""));
        assert_eq!(script.wine.overrides.get("msvcr120").map(String::as_str), Some("n"));
        assert_eq!(script.wine.overrides.get("ole32").map(String::as_str), Some("b,n"));
        assert_eq!(script.system.env.get("NUM").map(String::as_str), Some("42"));
        assert_eq!(script.system.env.get("FLAG").map(String::as_str), Some("1"));
        assert_eq!(script.system.env.get("OFF").map(String::as_str), Some("0"));
        assert!(script.system.gamescope && script.system.mangohud);
        assert_eq!(sanitize_filename(".."), "installer.bin");
    }
}
