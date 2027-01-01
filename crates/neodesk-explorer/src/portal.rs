// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `org.freedesktop.impl.portal.FileChooser` backend served directly by the resident `neodesk-explorer` process.
//!
//! Owns `org.freedesktop.impl.portal.desktop.neodesk` on the session bus and exports `/org/freedesktop/portal/desktop`
//! (`OpenFile`, `SaveFile`, `SaveFiles`, property `version`) plus a per-call `org.freedesktop.impl.portal.Request`
//! object on the caller's handle path so `xdg-desktop-portal` can cancel any open chooser via `Request.Close()`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::app::Explorer;
use crate::chooser::ChooserWindow;

/// D-Bus name owned by NeoDesk's File Chooser portal backend.
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.neodesk";
/// D-Bus object path exported for portal backend interfaces.
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// `FileChooser` backend interface name.
pub const FILE_CHOOSER_INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";
/// Request cancellation interface exported at each call's handle path.
pub const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";
/// Implemented `org.freedesktop.impl.portal.FileChooser` version.
pub const PORTAL_VERSION: u32 = 4;
/// Extended NeoDesk chooser interface exported alongside the standard XDG backend so
/// trusted host components (such as Wine's `comdlg32`) can pass Windows dialog options
/// that `xdg-desktop-portal` strips (non-existent Open paths, caller-side extension and
/// overwrite handling, initial Open filename, and Windows path resolution).
pub const NEODESK_CHOOSER_INTERFACE: &str = "org.neodesk.FileChooser";
/// Per-request interface exported for each `org.neodesk.FileChooser.Choose` call.
pub const NEODESK_REQUEST_INTERFACE: &str = "org.neodesk.FileChooser.Request";
/// Implemented `org.neodesk.FileChooser` version.
pub const NEODESK_CHOOSER_VERSION: u32 = 1;

/// Portal response code: user accepted the chooser.
pub const RESPONSE_OK: u32 = 0;
/// Portal response code: user cancelled the chooser.
pub const RESPONSE_CANCELLED: u32 = 1;
/// Portal response code: ended for another reason (e.g. `Request.Close()`).
pub const RESPONSE_OTHER: u32 = 2;

const FILTER_TYPE_GLOB: u32 = 0;
const FILTER_TYPE_MIME: u32 = 1;

const FILE_CHOOSER_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const REQUEST_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>"#;

const NEODESK_CHOOSER_XML: &str = r#"<node>
  <interface name="org.neodesk.FileChooser">
    <method name="Choose">
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const NEODESK_REQUEST_XML: &str = r#"<node>
  <interface name="org.neodesk.FileChooser.Request">
    <method name="Close"/>
    <signal name="Response">
      <arg type="u" name="response"/>
      <arg type="a{sv}" name="results"/>
    </signal>
  </interface>
</node>"#;

static NEXT_NEODESK_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Which `FileChooser` method was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChooserKind {
    /// Choose one or more existing items (or folders when `directory` is true).
    OpenFile,
    /// Choose a destination file path to save.
    SaveFile,
    /// Choose a destination folder for saving multiple named items.
    SaveFiles,
}

/// One matching rule inside a portal [`FileFilter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterRule {
    /// Shell glob pattern (`0`), matched case-insensitively against file names.
    Glob(String),
    /// MIME / content type (`1`), supporting exact types, `type/*`, `*/*`, and GIO subtype inheritance.
    Mime(String),
}

/// A named file filter passed in `filters` or `current_filter` (`(sa(us))`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    /// Human-readable label shown in the filter selector.
    pub name: String,
    /// Any matching rule accepts the file.
    pub rules: Vec<FilterRule>,
}

impl FileFilter {
    /// Decode one `(sa(us))` filter variant.
    #[must_use]
    pub fn from_variant(variant: &glib::Variant) -> Option<Self> {
        let (name, raw_rules) = variant.get::<(String, Vec<(u32, String)>)>()?;
        let rules = raw_rules
            .into_iter()
            .filter_map(|(kind, pattern)| match kind {
                FILTER_TYPE_GLOB => Some(FilterRule::Glob(pattern)),
                FILTER_TYPE_MIME => Some(FilterRule::Mime(pattern)),
                _ => None,
            })
            .collect();
        Some(Self { name, rules })
    }

    /// Encode as an exact `(sa(us))` D-Bus variant.
    #[must_use]
    pub fn to_variant(&self) -> glib::Variant {
        let rules: Vec<(u32, String)> = self
            .rules
            .iter()
            .map(|rule| match rule {
                FilterRule::Glob(pat) => (FILTER_TYPE_GLOB, pat.clone()),
                FilterRule::Mime(mime) => (FILTER_TYPE_MIME, mime.clone()),
            })
            .collect();
        (self.name.clone(), rules).to_variant()
    }

    /// Whether a file with `file_name` and `content_type` satisfies this filter.
    #[must_use]
    pub fn matches(&self, file_name: &str, content_type: &str) -> bool {
        if self.rules.is_empty() {
            return true;
        }
        self.rules.iter().any(|rule| match rule {
            FilterRule::Glob(pattern) => glob_matches(pattern, file_name),
            FilterRule::Mime(pattern) => mime_matches(pattern, content_type),
        })
    }

    /// First literal file extension (without leading `.`) from glob rules such as `*.txt`.
    /// Returns `None` for catch-all filters (`*`, `*.*`) or wildcards in the extension.
    #[must_use]
    pub fn default_extension(&self) -> Option<&str> {
        self.concrete_extensions().into_iter().next()
    }

    /// All literal file extensions (without leading `.`) from glob rules such as `*.txt;*.md`.
    #[must_use]
    pub fn concrete_extensions(&self) -> Vec<&str> {
        self.rules
            .iter()
            .filter_map(|rule| {
                let FilterRule::Glob(pat) = rule else { return None };
                let ext = pat.strip_prefix("*.")?;
                if ext.is_empty()
                    || ext.contains('*')
                    || ext.contains('?')
                    || ext.contains('[')
                    || ext.contains('/')
                    || ext.contains('\\')
                    || ext.contains('.')
                {
                    return None;
                }
                Some(ext)
            })
            .collect()
    }
}

/// An extra choice widget requested by the calling app (`a(ssa(ss)s)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    /// Opaque choice identifier returned verbatim in `results["choices"]`.
    pub id: String,
    /// User-facing label.
    pub label: String,
    /// Empty means a boolean checkbox (`"true"` / `"false"`); non-empty means `(id, label)` dropdown options.
    pub options: Vec<(String, String)>,
    /// Initial selected option id (or `"true"` / `"false"` for a checkbox).
    pub initial: String,
}

/// Path syntax interpreted in the chooser's `"File name:"` / `"Folder:"` input box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PathSyntax {
    /// Standard Unix paths (`/dir/file`, `../file`).
    #[default]
    Posix,
    /// Also interpret Windows drive letters (`C:\Windows\win.ini`) and backslashes (`..\up`),
    /// resolving existing segments case-insensitively.
    Windows,
}

/// Optional host-dialog policy flags supplied via `org.neodesk.FileChooser.Choose`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChooserPolicy {
    /// Whether `OpenFile` may accept a typed path that does not yet exist on disk.
    pub allow_nonexistent: bool,
    /// Whether the caller performs parent validation and overwrite confirmation itself.
    pub caller_handles_overwrite: bool,
    /// Whether the caller applies its own save-extension rules instead of the chooser appending filter globs.
    pub caller_handles_extension: bool,
    /// How typed path separators and drive roots are interpreted.
    pub path_syntax: PathSyntax,
    /// Optional Wine `dosdevices` directory used to resolve typed Windows drive letters (e.g. `C:\Windows\win.ini`).
    pub wine_dosdevices: Option<PathBuf>,
    /// Optional caller default extension (without leading `.`) tried for Open when an unquoted name is not found as typed.
    pub default_ext: Option<String>,
}

/// Parsed, validated portal `FileChooser` request ready to present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooserRequest {
    /// Open, save, or save-multiple.
    pub kind: ChooserKind,
    /// Optional portal parent window identifier (e.g. `"wayland:<handle>"`).
    pub parent_window: Option<String>,
    /// Dialog window title.
    pub title: String,
    /// Optional custom accept button label (mnemonics stripped).
    pub accept_label: Option<String>,
    /// Whether the dialog should be modal.
    pub modal: bool,
    /// Whether `OpenFile` allows picking multiple items.
    pub multiple: bool,
    /// Whether `OpenFile` picks directories instead of regular files.
    pub directory: bool,
    /// Filters supplied by the caller.
    pub filters: Vec<FileFilter>,
    /// Selected index into `filters`, when `filters` is non-empty.
    pub current_filter: Option<usize>,
    /// Optional extra choice controls.
    pub choices: Vec<ChoiceOption>,
    /// Starting directory, if supplied and valid.
    pub current_folder: Option<PathBuf>,
    /// Suggested file name for `SaveFile`.
    pub current_name: Option<String>,
    /// Suggested existing file path for `SaveFile`.
    pub current_file: Option<PathBuf>,
    /// File names to save for `SaveFiles`.
    pub save_files: Vec<String>,
    /// Host-dialog policy (all defaults for standard XDG portal requests).
    pub policy: ChooserPolicy,
}

impl ChooserRequest {
    /// Validated `xdg-foreign` Wayland parent handle when `parent_window` is `"wayland:<handle>"`.
    #[must_use]
    pub fn wayland_parent_handle(&self) -> Option<&str> {
        let raw = self.parent_window.as_deref()?;
        let handle = raw.strip_prefix("wayland:")?.trim();
        if handle.is_empty() || handle.contains('\0') { None } else { Some(handle) }
    }

    /// Label for the primary accept button.
    #[must_use]
    pub fn primary_label(&self) -> &str {
        if let Some(label) = self.accept_label.as_deref()
            && !label.is_empty()
        {
            return label;
        }
        match self.kind {
            ChooserKind::OpenFile if self.directory => "Select Folder",
            ChooserKind::OpenFile => "Open",
            ChooserKind::SaveFile | ChooserKind::SaveFiles => "Save",
        }
    }

    /// Initial folder to browse when the chooser opens.
    #[must_use]
    pub fn initial_folder(&self) -> Option<PathBuf> {
        if let Some(folder) = &self.current_folder
            && folder.is_dir()
        {
            return Some(folder.clone());
        }
        if let Some(file) = &self.current_file
            && let Some(parent) = file.parent()
            && parent.is_dir()
        {
            return Some(parent.to_path_buf());
        }
        None
    }

    /// Initial file name shown in the save entry.
    #[must_use]
    pub fn initial_name(&self) -> Option<String> {
        if let Some(name) = &self.current_name
            && !name.is_empty()
        {
            return Some(name.clone());
        }
        self.current_file.as_ref().and_then(|path| path.file_name()).map(|name| name.to_string_lossy().into_owned())
    }
}

/// Outcome returned from the chooser UI back to the pending D-Bus invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChooserOutcome {
    /// User confirmed a selection.
    Accepted {
        /// Normalized `file://` URIs.
        uris: Vec<String>,
        /// Active filter when confirmed, if any.
        current_filter: Option<FileFilter>,
        /// Selected choice `(id, value)` pairs.
        choices: Vec<(String, String)>,
        /// Whether write access is granted (used by `OpenFile`).
        writable: bool,
        /// Whether the user wrapped the typed filename in double quotes to force a literal name.
        quoted: bool,
    },
    /// User cancelled or closed the dialog.
    Cancelled,
    /// Calling portal invoked `org.freedesktop.impl.portal.Request.Close()`.
    Closed,
}

/// Strip GTK mnemonic underscores (`"_Open"` -> `"Open"`, `"Save__As"` -> `"Save_As"`).
#[must_use]
pub fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Decode a NUL-terminated `ay` byte array into a Unix [`PathBuf`].
#[must_use]
pub fn decode_byte_path(bytes: &[u8]) -> Option<PathBuf> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    if slice.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(slice)))
}

/// Decode a NUL-terminated `ay` byte array into a UTF-8 file name.
#[must_use]
pub fn decode_byte_name(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    if slice.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

/// Parse a `FileChooser` method call's arguments into a [`ChooserRequest`].
#[must_use]
pub fn parse_request(
    kind: ChooserKind,
    parent_window: &str,
    title: &str,
    options: &HashMap<String, glib::Variant>,
) -> ChooserRequest {
    let parent_trimmed = parent_window.trim();
    let parent_window = (!parent_trimmed.is_empty()).then(|| parent_trimmed.to_owned());
    let directory = kind == ChooserKind::OpenFile && option_bool(options, "directory").unwrap_or(false);
    let default_title = match kind {
        ChooserKind::OpenFile if directory => "Select Folder",
        ChooserKind::OpenFile => "Open",
        ChooserKind::SaveFile => "Save",
        ChooserKind::SaveFiles => "Save Location",
    };
    let resolved_title = if title.trim().is_empty() { default_title.to_owned() } else { title.to_owned() };
    let accept_label = option_string(options, "accept_label").map(|label| strip_mnemonic(&label));
    let modal = option_bool(options, "modal").unwrap_or(true);
    let multiple = kind == ChooserKind::OpenFile && option_bool(options, "multiple").unwrap_or(false);

    let mut filters = parse_filters(options.get("filters"));
    let current_filter = parse_current_filter(options.get("current_filter"), &mut filters);
    let choices = parse_choices(options.get("choices"));
    let current_folder = options.get("current_folder").and_then(variant_bytes).and_then(|b| decode_byte_path(&b));
    let current_name = option_string(options, "current_name");
    let current_file = options.get("current_file").and_then(variant_bytes).and_then(|b| decode_byte_path(&b));
    let save_files = parse_save_files(options.get("files"));

    ChooserRequest {
        kind,
        parent_window,
        title: resolved_title,
        accept_label,
        modal,
        multiple,
        directory,
        filters,
        current_filter,
        choices,
        current_folder,
        current_name,
        current_file,
        save_files,
        policy: ChooserPolicy::default(),
    }
}

/// Parse an `org.neodesk.FileChooser.Choose` call's arguments into a [`ChooserRequest`].
#[must_use]
pub fn parse_neodesk_request(
    parent_window: &str,
    title: &str,
    options: &HashMap<String, glib::Variant>,
) -> ChooserRequest {
    let kind =
        if option_bool(options, "is_save").unwrap_or(false) { ChooserKind::SaveFile } else { ChooserKind::OpenFile };
    let mut req = parse_request(kind, parent_window, title, options);
    req.policy = ChooserPolicy {
        allow_nonexistent: option_bool(options, "allow_nonexistent").unwrap_or(false),
        caller_handles_overwrite: option_bool(options, "caller_handles_overwrite").unwrap_or(false),
        caller_handles_extension: option_bool(options, "caller_handles_extension").unwrap_or(false),
        path_syntax: if option_bool(options, "windows_paths").unwrap_or(false) {
            PathSyntax::Windows
        } else {
            PathSyntax::Posix
        },
        wine_dosdevices: options
            .get("wine_dosdevices")
            .and_then(variant_bytes)
            .and_then(|b| decode_byte_path(&b))
            .filter(|p| p.is_dir()),
        default_ext: option_string(options, "default_ext")
            .map(|ext| ext.trim().trim_start_matches('.').to_owned())
            .filter(|ext| !ext.is_empty()),
    };
    req
}

fn option_bool(options: &HashMap<String, glib::Variant>, key: &str) -> Option<bool> {
    options.get(key).and_then(glib::Variant::get::<bool>)
}

fn option_string(options: &HashMap<String, glib::Variant>, key: &str) -> Option<String> {
    options.get(key).and_then(glib::Variant::get::<String>)
}

fn variant_bytes(variant: &glib::Variant) -> Option<Vec<u8>> {
    variant.get::<Vec<u8>>()
}

fn parse_filters(variant: Option<&glib::Variant>) -> Vec<FileFilter> {
    let Some(variant) = variant else { return Vec::new() };
    (0..variant.n_children()).filter_map(|i| FileFilter::from_variant(&variant.child_value(i))).collect()
}

fn parse_current_filter(variant: Option<&glib::Variant>, filters: &mut Vec<FileFilter>) -> Option<usize> {
    let requested = variant.and_then(FileFilter::from_variant);
    if let Some(target) = requested {
        if let Some(index) = filters.iter().position(|f| f == &target) {
            return Some(index);
        }
        filters.insert(0, target);
        return Some(0);
    }
    (!filters.is_empty()).then_some(0)
}

fn parse_choices(variant: Option<&glib::Variant>) -> Vec<ChoiceOption> {
    let Some(variant) = variant else { return Vec::new() };
    let Some(raw) = variant.get::<Vec<(String, String, Vec<(String, String)>, String)>>() else {
        return Vec::new();
    };
    raw.into_iter().map(|(id, label, options, initial)| ChoiceOption { id, label, options, initial }).collect()
}

fn parse_save_files(variant: Option<&glib::Variant>) -> Vec<String> {
    let Some(variant) = variant else { return Vec::new() };
    let Some(raw) = variant.get::<Vec<Vec<u8>>>() else { return Vec::new() };
    raw.into_iter().filter_map(|bytes| decode_byte_name(&bytes)).collect()
}

/// Normalize local filesystem paths into `file://` URIs, discarding anything non-local.
#[must_use]
pub fn normalize_file_uris(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| gio::File::for_path(path).uri().to_string())
        .filter(|uri| uri.starts_with("file://"))
        .collect()
}

/// Resolve destination paths for `SaveFiles` inside `folder`, keeping basenames safe and avoiding clobbering
/// existing files by appending ` (1)`, ` (2)`, … before the extension.
#[must_use]
pub fn resolve_save_files(folder: &Path, names: &[String]) -> Vec<PathBuf> {
    let mut reserved: Vec<PathBuf> = Vec::with_capacity(names.len());
    for raw in names {
        let safe_name =
            Path::new(raw).file_name().map_or_else(|| "untitled".to_owned(), |n| n.to_string_lossy().into_owned());
        let mut candidate = folder.join(&safe_name);
        if candidate.exists() || reserved.contains(&candidate) {
            let (stem, ext) = split_stem_ext(&safe_name);
            let mut counter: u32 = 1;
            loop {
                let next_name =
                    if ext.is_empty() { format!("{stem} ({counter})") } else { format!("{stem} ({counter}).{ext}") };
                candidate = folder.join(next_name);
                if !candidate.exists() && !reserved.contains(&candidate) {
                    break;
                }
                counter = counter.saturating_add(1);
            }
        }
        reserved.push(candidate);
    }
    reserved
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

/// Encode a [`ChooserOutcome`] into the exact `(ua{sv})` D-Bus return tuple.
#[must_use]
pub fn encode_response(outcome: &ChooserOutcome) -> glib::Variant {
    encode_response_inner(outcome, false)
}

/// Encode a [`ChooserOutcome`] for `org.neodesk.FileChooser.Request.Response`, including extended metadata.
#[must_use]
pub fn encode_neodesk_response(outcome: &ChooserOutcome) -> glib::Variant {
    encode_response_inner(outcome, true)
}

fn encode_response_inner(outcome: &ChooserOutcome, include_neodesk_fields: bool) -> glib::Variant {
    let dict = glib::VariantDict::new(None);
    let code = match outcome {
        ChooserOutcome::Accepted { uris, current_filter, choices, writable, quoted } => {
            dict.insert("uris", uris.as_slice());
            if let Some(filter) = current_filter {
                dict.insert_value("current_filter", &filter.to_variant());
            }
            if !choices.is_empty() {
                dict.insert("choices", choices.as_slice());
            }
            if *writable {
                dict.insert("writable", true);
            }
            if include_neodesk_fields && *quoted {
                dict.insert("quoted", true);
            }
            RESPONSE_OK
        }
        ChooserOutcome::Cancelled => RESPONSE_CANCELLED,
        ChooserOutcome::Closed => RESPONSE_OTHER,
    };
    // Embed `dict.end()` directly as `a{sv}` so GLib never wraps it as a variant `v`.
    glib::Variant::tuple_from_iter([code.to_variant(), dict.end()])
}

fn sanitize_dbus_segment(raw: &str, fallback: &str) -> String {
    let clean: String =
        raw.chars().take(64).map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' }).collect();
    if clean.is_empty() { fallback.to_owned() } else { clean }
}

fn build_neodesk_request_path(sender: &str, token: Option<&str>, seq: u64) -> String {
    let sender_seg = sanitize_dbus_segment(sender.trim_start_matches(':'), "caller");
    let token_seg = token.map_or_else(|| "req".to_owned(), |t| sanitize_dbus_segment(t, "req"));
    format!("/org/neodesk/FileChooser/request/{sender_seg}/{token_seg}_{seq}")
}

/// Case-insensitive shell glob matcher supporting `*`, `?`, and `[...]` character classes.
#[must_use]
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(pattern: &[char], text: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_p: Option<usize> = None;
    let mut star_t: usize = 0;

    while ti < text.len() {
        if pi < pattern.len() && pattern[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if pi < pattern.len() && pattern[pi] == '?' {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '[' {
            if let Some((matched, next_pi)) = match_char_class(&pattern[pi + 1..], text[ti])
                && matched
            {
                pi += 1 + next_pi;
                ti += 1;
                continue;
            }
            if let Some(sp) = star_p {
                pi = sp + 1;
                star_t += 1;
                ti = star_t;
            } else {
                return false;
            }
        } else if pi < pattern.len() && pattern[pi] == text[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

fn match_char_class(rest: &[char], ch: char) -> Option<(bool, usize)> {
    let mut idx = 0;
    let negate = rest.first().is_some_and(|&c| c == '!' || c == '^');
    if negate {
        idx += 1;
    }
    let mut matched = false;
    while idx < rest.len() {
        if rest[idx] == ']' && idx > usize::from(negate) {
            return Some((if negate { !matched } else { matched }, idx + 1));
        }
        if idx + 2 < rest.len() && rest[idx + 1] == '-' && rest[idx + 2] != ']' {
            if ch >= rest[idx] && ch <= rest[idx + 2] {
                matched = true;
            }
            idx += 3;
        } else {
            if ch == rest[idx] {
                matched = true;
            }
            idx += 1;
        }
    }
    None
}

/// Match a MIME pattern (`*/*`, `image/*`, `text/plain`) against an item's GIO content type.
#[must_use]
pub fn mime_matches(pattern: &str, content_type: &str) -> bool {
    if pattern == "*/*" || pattern == "*" {
        return true;
    }
    if content_type.is_empty() {
        return false;
    }
    if pattern.eq_ignore_ascii_case(content_type) {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        let lower_content = content_type.to_ascii_lowercase();
        let lower_prefix = format!("{}/", prefix.to_ascii_lowercase());
        if lower_content.starts_with(&lower_prefix) {
            return true;
        }
    }
    gio::content_type_is_a(content_type, pattern)
}

/// State of one live portal request, ensuring its D-Bus invocation is answered once and its `Request` object is
/// always unregistered.
struct ActiveRequest {
    connection: gio::DBusConnection,
    request_reg: RefCell<Option<gio::RegistrationId>>,
    invocation: RefCell<Option<gio::DBusMethodInvocation>>,
    window: RefCell<Option<Rc<ChooserWindow>>>,
}

impl ActiveRequest {
    fn finish(&self, outcome: &ChooserOutcome) {
        if let Some(reg) = self.request_reg.borrow_mut().take() {
            let _ = self.connection.unregister_object(reg);
        }
        self.window.borrow_mut().take();
        if let Some(invocation) = self.invocation.borrow_mut().take() {
            invocation.return_value(Some(&encode_response(outcome)));
        }
    }

    fn close_from_caller(&self) {
        if let Some(window) = self.window.borrow_mut().take() {
            window.close_from_portal();
        }
        self.finish(&ChooserOutcome::Closed);
    }
}

/// State of one live `org.neodesk.FileChooser` request, emitting a unicast `Response` signal to the
/// original caller and automatically closing if the caller invokes `Close()` or disconnects from the bus.
struct ActiveNeodeskRequest {
    connection: gio::DBusConnection,
    request_path: String,
    caller_sender: String,
    request_reg: RefCell<Option<gio::RegistrationId>>,
    watcher_id: RefCell<Option<gio::WatcherId>>,
    window: RefCell<Option<Rc<ChooserWindow>>>,
    finished: Cell<bool>,
}

impl ActiveNeodeskRequest {
    fn finish(&self, outcome: &ChooserOutcome) {
        if self.finished.replace(true) {
            return;
        }
        if let Some(watcher) = self.watcher_id.borrow_mut().take() {
            gio::bus_unwatch_name(watcher);
        }
        if let Some(reg) = self.request_reg.borrow_mut().take() {
            let _ = self.connection.unregister_object(reg);
        }
        self.window.borrow_mut().take();
        let _ = self.connection.emit_signal(
            Some(&self.caller_sender),
            &self.request_path,
            NEODESK_REQUEST_INTERFACE,
            "Response",
            Some(&encode_neodesk_response(outcome)),
        );
    }

    fn close_from_caller(&self) {
        if let Some(window) = self.window.borrow_mut().take() {
            window.close_from_portal();
        }
        self.finish(&ChooserOutcome::Closed);
    }
}

/// Flags used to own `PORTAL_BUS_NAME`: refuse replacement so another session-bus peer cannot
/// hijack `org.freedesktop.impl.portal.desktop.neodesk` while File Explorer is serving it.
const PORTAL_BUS_OWNER_FLAGS: gio::BusNameOwnerFlags = gio::BusNameOwnerFlags::DO_NOT_QUEUE;

/// Own `org.freedesktop.impl.portal.desktop.neodesk` on the session bus and handle `FileChooser` requests.
pub fn serve(explorer: &Rc<Explorer>) -> Option<gio::OwnerId> {
    let chooser_node = gio::DBusNodeInfo::for_xml(FILE_CHOOSER_XML).ok()?;
    let chooser_iface = chooser_node.lookup_interface(FILE_CHOOSER_INTERFACE)?;
    let request_node = gio::DBusNodeInfo::for_xml(REQUEST_XML).ok()?;
    let request_iface = request_node.lookup_interface(REQUEST_INTERFACE)?;
    let neodesk_chooser_node = gio::DBusNodeInfo::for_xml(NEODESK_CHOOSER_XML).ok()?;
    let neodesk_chooser_iface = neodesk_chooser_node.lookup_interface(NEODESK_CHOOSER_INTERFACE)?;
    let neodesk_request_node = gio::DBusNodeInfo::for_xml(NEODESK_REQUEST_XML).ok()?;
    let neodesk_request_iface = neodesk_request_node.lookup_interface(NEODESK_REQUEST_INTERFACE)?;

    let weak = Rc::downgrade(explorer);
    let registered: Rc<RefCell<Option<gio::RegistrationId>>> = Rc::default();
    let neodesk_registered: Rc<RefCell<Option<gio::RegistrationId>>> = Rc::default();
    let extra_regs: Rc<RefCell<Option<crate::portal_extras::ExtraPortalRegistrations>>> = Rc::default();
    let keep = Rc::clone(&registered);
    let keep_neodesk = Rc::clone(&neodesk_registered);
    let keep_extras = Rc::clone(&extra_regs);

    let id = gio::bus_own_name(
        gio::BusType::Session,
        PORTAL_BUS_NAME,
        PORTAL_BUS_OWNER_FLAGS,
        move |connection, _| {
            if let Ok(reg) = register_standard_chooser(&connection, &chooser_iface, &request_iface, weak.clone()) {
                keep.replace(Some(reg));
            }
            if let Ok(reg) =
                register_neodesk_chooser(&connection, &neodesk_chooser_iface, &neodesk_request_iface, weak.clone())
            {
                keep_neodesk.replace(Some(reg));
            }
            keep_extras.replace(Some(crate::portal_extras::register(&connection, &request_iface)));
        },
        |_, _| {},
        |_, _| {},
    );
    drop(registered);
    drop(neodesk_registered);
    drop(extra_regs);
    Some(id)
}

fn register_standard_chooser(
    connection: &gio::DBusConnection,
    chooser_iface: &gio::DBusInterfaceInfo,
    request_iface: &gio::DBusInterfaceInfo,
    weak: std::rc::Weak<Explorer>,
) -> Result<gio::RegistrationId, glib::Error> {
    let request_iface = request_iface.clone();
    connection
        .register_object(PORTAL_OBJECT_PATH, chooser_iface)
        .method_call(move |conn, _, _, _, method, parameters, invocation| {
            let Some(explorer) = weak.upgrade() else {
                invocation.return_error(gio::IOErrorEnum::Cancelled, "File Explorer is closing");
                return;
            };
            let kind = match method {
                "OpenFile" => ChooserKind::OpenFile,
                "SaveFile" => ChooserKind::SaveFile,
                "SaveFiles" => ChooserKind::SaveFiles,
                _ => {
                    invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown FileChooser method");
                    return;
                }
            };
            let Some((handle, _app_id, parent, title, options)) =
                parameters.get::<(glib::variant::ObjectPath, String, String, String, HashMap<String, glib::Variant>)>()
            else {
                invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (osssa{sv})");
                return;
            };
            let request = parse_request(kind, &parent, &title, &options);
            dispatch_request(&explorer, &conn, &request_iface, handle.as_str(), request, invocation);
        })
        .property(move |_, _, _, _, prop| match prop {
            "version" => PORTAL_VERSION.to_variant(),
            _ => 0u32.to_variant(),
        })
        .build()
}

fn register_neodesk_chooser(
    connection: &gio::DBusConnection,
    chooser_iface: &gio::DBusInterfaceInfo,
    request_iface: &gio::DBusInterfaceInfo,
    weak: std::rc::Weak<Explorer>,
) -> Result<gio::RegistrationId, glib::Error> {
    let request_iface = request_iface.clone();
    connection
        .register_object(PORTAL_OBJECT_PATH, chooser_iface)
        .method_call(move |conn, sender, _, _, method, parameters, invocation| {
            let Some(explorer) = weak.upgrade() else {
                invocation.return_error(gio::IOErrorEnum::Cancelled, "File Explorer is closing");
                return;
            };
            if method != "Choose" {
                invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown FileChooser method");
                return;
            }
            let Some(caller) = sender.map(str::to_owned).filter(|s| !s.is_empty()) else {
                invocation.return_error(gio::IOErrorEnum::PermissionDenied, "missing D-Bus sender");
                return;
            };
            let Some((parent, title, options)) = parameters.get::<(String, String, HashMap<String, glib::Variant>)>()
            else {
                invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (ssa{sv})");
                return;
            };
            let token = option_string(&options, "handle_token");
            let request = parse_neodesk_request(&parent, &title, &options);
            dispatch_neodesk_request(&explorer, &conn, &request_iface, &caller, token.as_deref(), request, invocation);
        })
        .property(move |_, _, _, _, prop| match prop {
            "version" => NEODESK_CHOOSER_VERSION.to_variant(),
            _ => 0u32.to_variant(),
        })
        .build()
}

fn dispatch_neodesk_request(
    explorer: &Rc<Explorer>,
    connection: &gio::DBusConnection,
    request_iface: &gio::DBusInterfaceInfo,
    caller_sender: &str,
    token: Option<&str>,
    request: ChooserRequest,
    invocation: gio::DBusMethodInvocation,
) {
    let seq = NEXT_NEODESK_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let request_path = build_neodesk_request_path(caller_sender, token, seq);
    let Ok(obj_path) = glib::variant::ObjectPath::try_from(request_path.as_str()) else {
        invocation.return_error(gio::IOErrorEnum::Failed, "invalid request handle path");
        return;
    };

    let active = Rc::new(ActiveNeodeskRequest {
        connection: connection.clone(),
        request_path: request_path.clone(),
        caller_sender: caller_sender.to_owned(),
        request_reg: RefCell::new(None),
        watcher_id: RefCell::new(None),
        window: RefCell::new(None),
        finished: Cell::new(false),
    });

    let closer = Rc::clone(&active);
    let expected_sender = caller_sender.to_owned();
    let Ok(reg) = connection
        .register_object(&request_path, request_iface)
        .method_call(move |_, sender, _, _, method, _, req_inv| {
            if sender != Some(expected_sender.as_str()) {
                req_inv.return_error(gio::IOErrorEnum::PermissionDenied, "only the caller may close this request");
                return;
            }
            if method == "Close" {
                closer.close_from_caller();
                req_inv.return_value(None);
            } else {
                req_inv.return_error(gio::IOErrorEnum::NotSupported, "unknown Request method");
            }
        })
        .build()
    else {
        invocation.return_error(gio::IOErrorEnum::Failed, "failed to register chooser request");
        return;
    };
    active.request_reg.replace(Some(reg));

    let vanished = Rc::clone(&active);
    let watcher = gio::bus_watch_name_on_connection(
        connection,
        caller_sender,
        gio::BusNameWatcherFlags::NONE,
        |_, _, _| {},
        move |_, _| vanished.close_from_caller(),
    );
    active.watcher_id.replace(Some(watcher));

    // Reply with the request object path before presenting the chooser so the caller can never
    // receive `Response` before seeing `Choose`'s reply.
    invocation.return_value(Some(&(obj_path,).to_variant()));

    let finisher = Rc::clone(&active);
    let chooser = ChooserWindow::open(explorer.application(), explorer.services(), request, move |outcome| {
        finisher.finish(&outcome);
    });
    active.window.replace(Some(chooser));
}

fn dispatch_request(
    explorer: &Rc<Explorer>,
    connection: &gio::DBusConnection,
    request_iface: &gio::DBusInterfaceInfo,
    handle: &str,
    request: ChooserRequest,
    invocation: gio::DBusMethodInvocation,
) {
    let active = Rc::new(ActiveRequest {
        connection: connection.clone(),
        request_reg: RefCell::new(None),
        invocation: RefCell::new(Some(invocation)),
        window: RefCell::new(None),
    });

    if handle.starts_with('/') {
        let closer = Rc::clone(&active);
        if let Ok(reg) = connection
            .register_object(handle, request_iface)
            .method_call(move |_, _, _, _, method, _, req_inv| {
                if method == "Close" {
                    closer.close_from_caller();
                    req_inv.return_value(None);
                } else {
                    req_inv.return_error(gio::IOErrorEnum::NotSupported, "unknown Request method");
                }
            })
            .build()
        {
            active.request_reg.replace(Some(reg));
        }
    }

    let finisher = Rc::clone(&active);
    let chooser = ChooserWindow::open(explorer.application(), explorer.services(), request, move |outcome| {
        finisher.finish(&outcome);
    });
    active.window.replace(Some(chooser));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_mnemonic_removes_single_underscores_and_keeps_escaped_ones() {
        assert_eq!(strip_mnemonic("_Open"), "Open");
        assert_eq!(strip_mnemonic("Save _As"), "Save As");
        assert_eq!(strip_mnemonic("Export__CSV"), "Export_CSV");
    }

    #[test]
    fn glob_and_mime_filters_match_expected_files_and_reject_others() {
        let images = FileFilter {
            name: "Images".to_owned(),
            rules: vec![FilterRule::Glob("*.png".to_owned()), FilterRule::Mime("image/jpeg".to_owned())],
        };
        assert!(images.matches("photo.png", "application/octet-stream"));
        assert!(images.matches("PHOTO.PNG", "application/octet-stream"));
        assert!(images.matches("camera.jpg", "image/jpeg"));
        assert!(!images.matches("notes.txt", "text/plain"));

        let wild_mime =
            FileFilter { name: "Any image".to_owned(), rules: vec![FilterRule::Mime("image/*".to_owned())] };
        assert!(wild_mime.matches("x.webp", "image/webp"));
        assert!(!wild_mime.matches("x.pdf", "application/pdf"));

        assert!(glob_matches("report_[0-9]?.txt", "report_4a.txt"));
        assert!(!glob_matches("report_[0-9]?.txt", "report_aa.txt"));
    }

    #[test]
    fn parse_request_decodes_options_filters_choices_and_nul_byte_paths() {
        let mut options: HashMap<String, glib::Variant> = HashMap::new();
        options.insert("accept_label".to_owned(), "_Choose".to_variant());
        options.insert("multiple".to_owned(), true.to_variant());
        options.insert("current_folder".to_owned(), b"/tmp/example\0".to_vec().to_variant());
        options.insert("current_name".to_owned(), "draft.md".to_variant());

        let filter_a = FileFilter { name: "Markdown".to_owned(), rules: vec![FilterRule::Glob("*.md".to_owned())] };
        let filter_b = FileFilter { name: "All".to_owned(), rules: vec![FilterRule::Glob("*".to_owned())] };
        let raw_filters = vec![
            (filter_a.name.clone(), vec![(0u32, "*.md".to_owned())]),
            (filter_b.name.clone(), vec![(0u32, "*".to_owned())]),
        ];
        options.insert("filters".to_owned(), raw_filters.to_variant());
        options.insert("current_filter".to_owned(), filter_b.to_variant());
        options.insert(
            "choices".to_owned(),
            vec![(
                "encoding".to_owned(),
                "Encoding".to_owned(),
                vec![("utf8".to_owned(), "UTF-8".to_owned())],
                "utf8".to_owned(),
            )]
            .to_variant(),
        );

        let req = parse_request(ChooserKind::OpenFile, "wayland:handle-42", "Pick docs", &options);
        assert_eq!(req.parent_window.as_deref(), Some("wayland:handle-42"));
        assert_eq!(req.wayland_parent_handle(), Some("handle-42"));
        assert_eq!(req.title, "Pick docs");
        assert_eq!(req.primary_label(), "Choose");
        assert!(req.multiple);
        assert!(!req.directory);
        assert_eq!(req.current_folder, Some(PathBuf::from("/tmp/example")));
        assert_eq!(req.current_name.as_deref(), Some("draft.md"));
        assert_eq!(req.filters.len(), 2);
        assert_eq!(req.current_filter, Some(1));
        assert_eq!(req.choices.len(), 1);
        assert_eq!(req.choices[0].id, "encoding");

        let empty_parent = parse_request(ChooserKind::OpenFile, "", "Open", &HashMap::new());
        assert_eq!(empty_parent.parent_window, None);
        assert_eq!(empty_parent.wayland_parent_handle(), None);

        let x11_parent = parse_request(ChooserKind::OpenFile, "x11:0x1234", "Open", &HashMap::new());
        assert_eq!(x11_parent.wayland_parent_handle(), None);

        let nul_parent = parse_request(ChooserKind::OpenFile, "wayland:bad\0handle", "Open", &HashMap::new());
        assert_eq!(nul_parent.wayland_parent_handle(), None);
    }

    #[test]
    fn encode_response_produces_exact_dbus_tuple_without_variant_boxing() {
        let filter = FileFilter { name: "PNG".to_owned(), rules: vec![FilterRule::Glob("*.png".to_owned())] };
        let outcome = ChooserOutcome::Accepted {
            uris: vec!["file:///tmp/a.png".to_owned()],
            current_filter: Some(filter.clone()),
            choices: vec![("fmt".to_owned(), "png".to_owned())],
            writable: true,
            quoted: true,
        };
        let encoded = encode_response(&outcome);
        assert_eq!(encoded.type_().as_str(), "(ua{sv})");
        let (code, dict) = encoded.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid (ua{sv})");
        assert_eq!(code, RESPONSE_OK);
        assert_eq!(
            dict.get("uris").and_then(glib::Variant::get::<Vec<String>>),
            Some(vec!["file:///tmp/a.png".to_owned()])
        );
        assert_eq!(dict.get("writable").and_then(glib::Variant::get::<bool>), Some(true));
        assert!(!dict.contains_key("quoted"));
        assert_eq!(
            dict.get("choices").and_then(glib::Variant::get::<Vec<(String, String)>>),
            Some(vec![("fmt".to_owned(), "png".to_owned())])
        );
        assert_eq!(dict.get("current_filter").and_then(FileFilter::from_variant), Some(filter));

        let nd_encoded = encode_neodesk_response(&outcome);
        let (nd_code, nd_dict) = nd_encoded.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid (ua{sv})");
        assert_eq!(nd_code, RESPONSE_OK);
        assert_eq!(nd_dict.get("quoted").and_then(glib::Variant::get::<bool>), Some(true));

        let cancelled = encode_response(&ChooserOutcome::Cancelled);
        assert_eq!(cancelled.type_().as_str(), "(ua{sv})");
        let (code, dict) = cancelled.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid (ua{sv})");
        assert_eq!(code, RESPONSE_CANCELLED);
        assert!(dict.is_empty());
    }

    #[test]
    fn default_extension_extracts_literal_glob_and_skips_wildcards() {
        let text = FileFilter {
            name: "Text".to_owned(),
            rules: vec![FilterRule::Glob("*.txt".to_owned()), FilterRule::Glob("*.log".to_owned())],
        };
        assert_eq!(text.default_extension(), Some("txt"));

        let all = FileFilter { name: "All".to_owned(), rules: vec![FilterRule::Glob("*".to_owned())] };
        assert_eq!(all.default_extension(), None);

        let all_dot = FileFilter { name: "All".to_owned(), rules: vec![FilterRule::Glob("*.*".to_owned())] };
        assert_eq!(all_dot.default_extension(), None);

        let mime_then_glob = FileFilter {
            name: "Markdown".to_owned(),
            rules: vec![FilterRule::Mime("text/markdown".to_owned()), FilterRule::Glob("*.md".to_owned())],
        };
        assert_eq!(mime_then_glob.default_extension(), Some("md"));
    }

    #[test]
    fn resolve_save_files_sanitizes_paths_and_avoids_overwriting_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("report.pdf"), b"existing").expect("write");
        let resolved = resolve_save_files(
            dir.path(),
            &["../report.pdf".to_owned(), "report.pdf".to_owned(), "fresh.txt".to_owned()],
        );
        assert_eq!(
            resolved,
            vec![dir.path().join("report (1).pdf"), dir.path().join("report (2).pdf"), dir.path().join("fresh.txt"),]
        );
    }

    #[test]
    fn portal_bus_name_flags_disallow_replacement() {
        assert!(!PORTAL_BUS_OWNER_FLAGS.contains(gio::BusNameOwnerFlags::ALLOW_REPLACEMENT));
        assert!(!PORTAL_BUS_OWNER_FLAGS.contains(gio::BusNameOwnerFlags::REPLACE));
        assert!(PORTAL_BUS_OWNER_FLAGS.contains(gio::BusNameOwnerFlags::DO_NOT_QUEUE));
    }

    #[test]
    fn parse_neodesk_request_reads_extended_options_and_sanitizes_request_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut options: HashMap<String, glib::Variant> = HashMap::new();
        options.insert("is_save".to_owned(), false.to_variant());
        options.insert("allow_nonexistent".to_owned(), true.to_variant());
        options.insert("caller_handles_overwrite".to_owned(), true.to_variant());
        options.insert("caller_handles_extension".to_owned(), true.to_variant());
        options.insert("windows_paths".to_owned(), true.to_variant());
        let mut dos_bytes = dir.path().as_os_str().as_bytes().to_vec();
        dos_bytes.push(0);
        options.insert("wine_dosdevices".to_owned(), dos_bytes.to_variant());

        let req = parse_neodesk_request("wayland:abc", "Open File", &options);
        assert_eq!(req.kind, ChooserKind::OpenFile);
        assert!(req.policy.allow_nonexistent);
        assert!(req.policy.caller_handles_overwrite);
        assert!(req.policy.caller_handles_extension);
        assert_eq!(req.policy.path_syntax, PathSyntax::Windows);
        assert_eq!(req.policy.wine_dosdevices.as_deref(), Some(dir.path()));

        let path = build_neodesk_request_path(":1.42", Some("tok-1/bad"), 7);
        assert_eq!(path, "/org/neodesk/FileChooser/request/1_42/tok_1_bad_7");
        assert!(glib::variant::ObjectPath::try_from(path.as_str()).is_ok());
    }
}
