// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native desktop notification service (`org.freedesktop.Notifications` v1.2 + `org.neodesk.Notifications`).
//!
//! Pure protocol parsing, policy (timeouts, Do Not Disturb, per-app mute, urgency, replacement, history ring) and
//! serialisable state snapshots live here so every rule is unit-tested without a display or D-Bus daemon.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::SystemTime;

use neodesk_core::config::NotificationsConfig;
use serde::{Deserialize, Serialize};

/// Freedesktop Desktop Notifications bus name.
pub const FDO_BUS: &str = "org.freedesktop.Notifications";
/// Freedesktop Desktop Notifications object path.
pub const FDO_PATH: &str = "/org/freedesktop/Notifications";
/// Freedesktop Desktop Notifications interface name.
pub const FDO_INTERFACE: &str = "org.freedesktop.Notifications";

/// NeoDesk notification control bus name (used by the bar, Settings and CLI).
pub const NEODESK_BUS: &str = "org.neodesk.Notifications";
/// NeoDesk notification control object path.
pub const NEODESK_PATH: &str = "/org/neodesk/Notifications";
/// NeoDesk notification control interface name.
pub const NEODESK_INTERFACE: &str = "org.neodesk.Notifications";

/// `NotificationClosed` reason: the notification expired.
pub const CLOSE_EXPIRED: u32 = 1;
/// `NotificationClosed` reason: dismissed by the user.
pub const CLOSE_DISMISSED: u32 = 2;
/// `NotificationClosed` reason: closed via `CloseNotification`.
pub const CLOSE_CALL: u32 = 3;
/// `NotificationClosed` reason: undefined / reserved.
pub const CLOSE_UNDEFINED: u32 = 4;

/// Default anchor position when `[notifications] position` is empty.
pub const DEFAULT_POSITION: &str = "top-right";
/// Default timeout in seconds when `[notifications] timeout_seconds` is `-1`.
pub const DEFAULT_TIMEOUT_SECONDS: i64 = 6;
/// Default history ring capacity when `[notifications] history` is `-1`.
pub const DEFAULT_HISTORY_SIZE: usize = 20;
/// Maximum explicit expire timeout accepted from an application (10 minutes).
pub const MAX_EXPIRE_TIMEOUT_MS: u32 = 600_000;
/// Maximum number of active toasts shown simultaneously on screen.
pub const MAX_VISIBLE_TOASTS: usize = 5;
/// Maximum image width/height accepted over `image-data` (guards against OOM).
pub const MAX_IMAGE_DIM: i32 = 512;
/// Maximum decoded pixel payload size accepted over `image-data` (512 × 512 × 4 bytes = 1 MiB).
pub const MAX_IMAGE_BYTES: usize = 512 * 512 * 4;
/// Milliseconds per second.
const MS_PER_SECOND: i64 = 1000;

/// Server capabilities advertised by `GetCapabilities`.
///
/// `"body-markup"` is intentionally omitted: untrusted notification text is always rendered as plain text.
pub const CAPABILITIES: &[&str] = &["actions", "body", "icon-static", "persistence"];
/// Server identity returned by `GetServerInformation`.
pub const SERVER_NAME: &str = "NeoDesk";
/// Server vendor returned by `GetServerInformation`.
pub const SERVER_VENDOR: &str = "NeoDesk";
/// Server version returned by `GetServerInformation`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Desktop Notifications specification version implemented.
pub const SPEC_VERSION: &str = "1.2";

/// D-Bus introspection XML for `org.freedesktop.Notifications`.
pub const FDO_XML: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities">
      <arg type="as" name="capabilities" direction="out"/>
    </method>
    <method name="Notify">
      <arg type="s" name="app_name" direction="in"/>
      <arg type="u" name="replaces_id" direction="in"/>
      <arg type="s" name="app_icon" direction="in"/>
      <arg type="s" name="summary" direction="in"/>
      <arg type="s" name="body" direction="in"/>
      <arg type="as" name="actions" direction="in"/>
      <arg type="a{sv}" name="hints" direction="in"/>
      <arg type="i" name="expire_timeout" direction="in"/>
      <arg type="u" name="id" direction="out"/>
    </method>
    <method name="CloseNotification">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="GetServerInformation">
      <arg type="s" name="name" direction="out"/>
      <arg type="s" name="vendor" direction="out"/>
      <arg type="s" name="version" direction="out"/>
      <arg type="s" name="spec_version" direction="out"/>
    </method>
    <signal name="NotificationClosed">
      <arg type="u" name="id"/>
      <arg type="u" name="reason"/>
    </signal>
    <signal name="ActionInvoked">
      <arg type="u" name="id"/>
      <arg type="s" name="action_key"/>
    </signal>
  </interface>
</node>
"#;

/// D-Bus introspection XML for `org.neodesk.Notifications`.
pub const NEODESK_XML: &str = r#"
<node>
  <interface name="org.neodesk.Notifications">
    <method name="GetState">
      <arg type="s" name="state_json" direction="out"/>
    </method>
    <method name="SetDnd">
      <arg type="b" name="on" direction="in"/>
    </method>
    <method name="Dismiss">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="DismissAll"/>
    <method name="RemoveHistory">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="ClearHistory"/>
    <method name="MarkRead"/>
    <method name="RestoreLast">
      <arg type="b" name="restored" direction="out"/>
    </method>
    <method name="InvokeAction">
      <arg type="u" name="id" direction="in"/>
      <arg type="s" name="action_key" direction="in"/>
    </method>
    <signal name="Changed"/>
  </interface>
</node>
"#;

/// Notification urgency level per Desktop Notifications Specification v1.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    /// Low urgency (0).
    Low = 0,
    /// Normal urgency (1, default).
    #[default]
    Normal = 1,
    /// Critical urgency (2 — never auto-expires unless caller specifies an explicit timeout).
    Critical = 2,
}

impl Urgency {
    /// Parse a D-Bus urgency byte (unknown values fall back to [`Urgency::Normal`]).
    #[must_use]
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Low,
            2 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

/// Screen anchor where toast popups stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnchorPosition {
    /// Top-right corner (default).
    #[default]
    TopRight,
    /// Top-centre edge.
    TopCenter,
    /// Top-left corner.
    TopLeft,
    /// Bottom-right corner.
    BottomRight,
    /// Bottom-centre edge.
    BottomCenter,
    /// Bottom-left corner.
    BottomLeft,
}

impl AnchorPosition {
    /// Parse a `[notifications] position` string (empty or unknown falls back to `TopRight`).
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "top-center" => Self::TopCenter,
            "top-left" => Self::TopLeft,
            "bottom-right" => Self::BottomRight,
            "bottom-center" => Self::BottomCenter,
            "bottom-left" => Self::BottomLeft,
            _ => Self::TopRight,
        }
    }

    /// Canonical config string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::TopCenter => "top-center",
            Self::TopLeft => "top-left",
            Self::BottomRight => "bottom-right",
            Self::BottomCenter => "bottom-center",
            Self::BottomLeft => "bottom-left",
        }
    }
}

/// Validated raw pixel buffer from the `image-data` / `icon_data` hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    /// Pixel width (`1..=MAX_IMAGE_DIM`).
    pub width: i32,
    /// Pixel height (`1..=MAX_IMAGE_DIM`).
    pub height: i32,
    /// Bytes per row.
    pub rowstride: i32,
    /// Whether an alpha channel is present (4 channels when true, 3 when false).
    pub has_alpha: bool,
    /// Bits per sample (only 8-bit samples are accepted).
    pub bits_per_sample: i32,
    /// Channel count (`3` for RGB, `4` for RGBA).
    pub channels: i32,
    /// Raw pixel bytes.
    pub data: Vec<u8>,
}

impl ImageData {
    /// Validate dimensions, channel layout, rowstride and payload size at the D-Bus boundary.
    ///
    /// # Errors
    /// Rejects non-positive or oversized dimensions, unsupported channel/bit-depth layouts, or truncated buffers.
    pub fn validate(self) -> Result<Self, String> {
        if self.width <= 0 || self.height <= 0 || self.width > MAX_IMAGE_DIM || self.height > MAX_IMAGE_DIM {
            return Err(format!("image dimensions {}x{} out of range", self.width, self.height));
        }
        if self.bits_per_sample != 8 {
            return Err(format!("unsupported bits_per_sample {}", self.bits_per_sample));
        }
        let expected_channels = if self.has_alpha { 4 } else { 3 };
        if self.channels != expected_channels {
            return Err(format!("channels {} disagrees with has_alpha={}", self.channels, self.has_alpha));
        }
        let min_row = self.width.checked_mul(self.channels).ok_or_else(|| "row overflow".to_owned())?;
        if self.rowstride < min_row {
            return Err(format!("rowstride {} smaller than row bytes {min_row}", self.rowstride));
        }
        let rows_before_last = usize::try_from(self.height - 1).map_err(|_| "invalid height".to_owned())?;
        let stride = usize::try_from(self.rowstride).map_err(|_| "invalid rowstride".to_owned())?;
        let last_row = usize::try_from(min_row).map_err(|_| "invalid row bytes".to_owned())?;
        let required = rows_before_last
            .checked_mul(stride)
            .and_then(|n| n.checked_add(last_row))
            .ok_or_else(|| "image size overflow".to_owned())?;
        if self.data.len() < required || self.data.len() > MAX_IMAGE_BYTES {
            return Err(format!("image data length {} outside {}..={MAX_IMAGE_BYTES}", self.data.len(), required));
        }
        Ok(self)
    }
}

/// An interactive action button on a notification (`key` is returned in `ActionInvoked`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    /// Action identifier returned to the sender.
    pub key: String,
    /// Human-readable button label.
    pub label: String,
}

/// Parse the flat `[key0, label0, key1, label1, ...]` D-Bus actions array into pairs.
#[must_use]
pub fn parse_actions(raw: &[String]) -> Vec<Action> {
    raw.as_chunks::<2>()
        .0
        .iter()
        .filter(|[key, _]| !key.is_empty())
        .map(|[key, label]| Action { key: key.clone(), label: label.clone() })
        .collect()
}

/// Strip simple HTML/Pango notification tags and unescape basic XML entities into safe plain text.
#[must_use]
pub fn strip_markup(input: &str) -> String {
    let mut no_tags = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            let mut tag = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '>' {
                    closed = true;
                    break;
                }
                tag.push(next);
            }
            if closed {
                let lower = tag.trim().to_ascii_lowercase();
                if lower == "br" || lower == "br/" || lower == "br /" {
                    no_tags.push('\n');
                }
            } else {
                // Lone '<' without closing '>': preserve literally so math/code like "a < b" survives.
                no_tags.push('<');
                no_tags.push_str(&tag);
            }
        } else {
            no_tags.push(c);
        }
    }
    unescape_entities(&no_tags)
}

fn unescape_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 8
        {
            let entity = &after[..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with('#') => parse_numeric_entity(&entity[1..]),
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn parse_numeric_entity(code: &str) -> Option<char> {
    let num = if let Some(hex) = code.strip_prefix('x').or_else(|| code.strip_prefix('X')) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        code.parse::<u32>().ok()?
    };
    char::from_u32(num)
}

/// Incoming notification payload parsed from `org.freedesktop.Notifications.Notify`.
#[derive(Debug, Clone, Default)]
pub struct IncomingNotification {
    /// Sender application name.
    pub app_name: String,
    /// Existing notification ID to replace (`0` = allocate a new ID).
    pub replaces_id: u32,
    /// Theme icon name or `file://` URI.
    pub app_icon: String,
    /// Headline summary.
    pub summary: String,
    /// Optional body text.
    pub body: String,
    /// Action pairs `(key, label)`.
    pub actions: Vec<Action>,
    /// Urgency hint.
    pub urgency: Urgency,
    /// Optional progress value (`0..=100`, from the `value` hint).
    pub progress: Option<i32>,
    /// Do not retain in history after closing (`transient` hint).
    pub transient: bool,
    /// Keep open after an action is clicked (`resident` hint).
    pub resident: bool,
    /// Optional desktop entry ID (`desktop-entry` hint).
    pub desktop_entry: Option<String>,
    /// Optional image path or icon name (`image-path` / `image_path` hint).
    pub image_path: Option<String>,
    /// Optional validated raw image pixels (`image-data` / `icon_data` hint).
    pub image_data: Option<ImageData>,
    /// Optional replacement tag (`x-canonical-private-synchronous` / `synchronous` hint).
    pub synchronous_tag: Option<String>,
    /// Requested timeout in ms (`< 0` = server default, `0` = never expire, `> 0` = explicit ms).
    pub expire_timeout: i32,
}

/// A stored notification (active popup or history entry).
#[derive(Debug, Clone)]
pub struct Notification {
    /// Unique notification ID (`>= 1`).
    pub id: u32,
    /// Sender application name (plain text).
    pub app_name: String,
    /// Icon name / URI from `app_icon`.
    pub app_icon: String,
    /// Optional desktop entry ID.
    pub desktop_entry: Option<String>,
    /// Optional image path / icon name from hints.
    pub image_path: Option<String>,
    /// Optional decoded image pixels (retained for active popups; omitted in JSON snapshots).
    pub image_data: Option<ImageData>,
    /// Plain-text summary.
    pub summary: String,
    /// Plain-text body (markup stripped).
    pub body: String,
    /// Interactive actions.
    pub actions: Vec<Action>,
    /// Urgency level.
    pub urgency: Urgency,
    /// Optional progress percentage (`0..=100`).
    pub progress: Option<i32>,
    /// Transient notifications skip history.
    pub transient: bool,
    /// Resident notifications remain open when an action is invoked.
    pub resident: bool,
    /// Optional synchronous replacement tag.
    pub synchronous_tag: Option<String>,
    /// Effective auto-expiry timeout in milliseconds (`0` = stays until dismissed).
    pub timeout_ms: u32,
    /// Unix timestamp (seconds) when received/updated.
    pub timestamp_s: i64,
    /// Whether the user has seen it in the Notification Centre.
    pub read: bool,
}

impl Notification {
    /// Whether this notification has a `"default"` click action.
    #[must_use]
    pub fn has_default_action(&self) -> bool {
        self.actions.iter().any(|a| a.key == "default")
    }

    /// Button actions (all actions except `"default"`, which triggers on clicking the toast itself).
    pub fn button_actions(&self) -> impl Iterator<Item = &Action> {
        self.actions.iter().filter(|a| a.key != "default" && !a.label.is_empty())
    }

    /// Whether icons should be suppressed for this notification (matches the owner's `[app-name=kitty] icons=0`).
    #[must_use]
    pub fn suppress_icon(&self) -> bool {
        self.app_name.eq_ignore_ascii_case("kitty")
    }

    /// Serialisable wire summary for `org.neodesk.Notifications.GetState`.
    #[must_use]
    pub fn wire(&self) -> WireNotification {
        WireNotification {
            id: self.id,
            app_name: self.app_name.clone(),
            app_icon: self.app_icon.clone(),
            summary: self.summary.clone(),
            body: self.body.clone(),
            actions: self.actions.clone(),
            urgency: self.urgency,
            progress: self.progress,
            timestamp_s: self.timestamp_s,
            read: self.read,
        }
    }
}

/// JSON wire representation of a notification returned by `org.neodesk.Notifications.GetState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireNotification {
    /// Notification ID.
    pub id: u32,
    /// Application name.
    pub app_name: String,
    /// Application icon name or path.
    pub app_icon: String,
    /// Plain-text summary.
    pub summary: String,
    /// Plain-text body.
    pub body: String,
    /// Interactive actions.
    pub actions: Vec<Action>,
    /// Urgency level.
    pub urgency: Urgency,
    /// Optional progress value (`0..=100`).
    pub progress: Option<i32>,
    /// Unix timestamp in seconds.
    pub timestamp_s: i64,
    /// Whether marked read.
    pub read: bool,
}

/// JSON wire snapshot returned by `org.neodesk.Notifications.GetState`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StateSnapshot {
    /// Whether Do Not Disturb is active.
    pub dnd: bool,
    /// Count of unread notifications across active + history.
    pub unread: usize,
    /// Currently visible popup notifications (newest first).
    pub active: Vec<WireNotification>,
    /// Dismissed/expired/suppressed history (newest first).
    pub history: Vec<WireNotification>,
}

/// Outcome of accepting a notification in [`NotificationStore::notify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyOutcome {
    /// Assigned or replaced notification ID.
    pub id: u32,
    /// Whether a popup toast should be shown on screen (`false` under DND or muted app).
    pub show_toast: bool,
    /// Effective auto-expiry timeout in milliseconds (`0` = stays until dismissed).
    pub timeout_ms: u32,
    /// Whether an existing active toast was replaced in place.
    pub replaced: bool,
    /// Whether the notification was silently dropped (e.g. background Android system-package noise `#126`).
    pub dropped: bool,
}

/// Built-in Android / `LineageOS` / `GApps` system packages whose background OS notifications
/// (`Android System`, `Android Setup`, `'Hey Google' model update`, etc.) are silently dropped so
/// first-run Play Store setup never leaks internal phone-OS noise onto the desktop (`#126`).
#[must_use]
pub fn is_static_android_system_package(pkg: &str) -> bool {
    const EXACT_SYSTEM: &[&str] = &[
        "android",
        "com.android.vending",
        "com.google.android.gms",
        "com.google.android.gsf",
        "com.google.android.gsf.login",
        "com.google.android.setupwizard",
        "com.google.android.apps.setupwizard.searchselector",
        "com.google.android.packageinstaller",
        "com.google.android.permissioncontroller",
        "com.google.android.webview",
        "com.google.android.googlequicksearchbox",
        "com.google.android.marvin.talkback",
        "com.google.android.tts",
        "com.google.android.syncadapters.contacts",
        "com.google.android.syncadapters.calendar",
        "com.google.android.partnersetup",
        "com.google.android.feedback",
        "com.google.android.backuptransport",
        "com.google.android.configupdater",
        "com.google.android.onetimeinitializer",
        "com.google.android.printservice.recommendation",
        "com.google.android.inputmethod.latin",
        "com.google.android.apps.messaging",
        "com.google.android.contacts",
        "com.google.android.apps.restore",
        "org.chromium.webview_shell",
        "org.microg.gms.droidguard",
    ];
    if pkg == "com.android.chrome" {
        return false;
    }
    if EXACT_SYSTEM.contains(&pkg) {
        return true;
    }
    [
        "com.android.",
        "org.lineageos.",
        "android.",
        "lineageos.",
        "com.google.android.ext.",
        "com.google.android.overlay.",
        "com.google.android.modulemetadata",
        "com.google.android.networkstack",
        "com.google.android.captiveportallogin",
        "com.google.android.cellbroadcast",
        "com.google.android.documentsui",
        "com.google.android.providers.",
        "com.google.android.as",
    ]
    .iter()
    .any(|prefix| pkg.starts_with(prefix))
}

/// Pure in-memory notification state machine: active popups, history ring, DND, mute list, timeouts.
#[derive(Debug, Clone)]
pub struct NotificationStore {
    next_id: u32,
    active: Vec<Notification>,
    history: Vec<Notification>,
    dnd: bool,
    config: NotificationsConfig,
    android_system_packages_path: Option<PathBuf>,
    android_system_packages_mtime: Option<SystemTime>,
    android_system_packages: HashSet<String>,
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self::new(NotificationsConfig::default())
    }
}

impl NotificationStore {
    /// Create a new store governed by `config`.
    #[must_use]
    pub fn new(config: NotificationsConfig) -> Self {
        Self {
            next_id: 1,
            active: Vec::new(),
            history: Vec::new(),
            dnd: false,
            config,
            android_system_packages_path: None,
            android_system_packages_mtime: None,
            android_system_packages: HashSet::new(),
        }
    }

    /// Configure the persisted dynamic Android system-package list (`pm list packages -s`) used to
    /// drop background Android system notifications (`#126`).
    pub fn set_android_system_packages_path(&mut self, path: PathBuf) {
        self.android_system_packages_path = Some(path);
        self.android_system_packages_mtime = None;
        self.reload_android_system_packages_if_changed();
    }

    fn reload_android_system_packages_if_changed(&mut self) {
        let Some(ref path) = self.android_system_packages_path else {
            return;
        };
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        let mtime = meta.modified().ok();
        if mtime.is_some() && mtime == self.android_system_packages_mtime {
            return;
        }
        if let Ok(content) = std::fs::read_to_string(path) {
            self.android_system_packages =
                content.lines().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
            self.android_system_packages_mtime = mtime;
        }
    }

    /// Whether an incoming notification comes from an internal Android system package that should
    /// be dropped completely (neither shown as a toast nor added to Notification Center history).
    ///
    /// User-relevant Google Play Store notices (`waydroid.com.android.vending`) and user-installed
    /// Android apps are preserved (`#126`).
    fn should_drop_android_system(&mut self, incoming: &IncomingNotification) -> bool {
        let Some(pkg) = incoming.desktop_entry.as_deref().and_then(|d| d.strip_prefix("waydroid.")) else {
            return false;
        };
        // Keep Google Play Store download/install notifications that the user initiated.
        if pkg == "com.android.vending" {
            return false;
        }
        self.reload_android_system_packages_if_changed();
        self.android_system_packages.contains(pkg) || is_static_android_system_package(pkg)
    }

    /// Update configuration live (re-applies history cap immediately).
    pub fn apply_config(&mut self, config: NotificationsConfig) {
        self.config = config;
        self.trim_history();
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> &NotificationsConfig {
        &self.config
    }

    /// Effective screen anchor position.
    #[must_use]
    pub fn anchor(&self) -> AnchorPosition {
        AnchorPosition::parse(&self.config.position)
    }

    /// Effective default timeout in seconds (`0` = never expire).
    #[must_use]
    pub fn effective_timeout_seconds(&self) -> i64 {
        if self.config.timeout_seconds >= 0 { self.config.timeout_seconds } else { DEFAULT_TIMEOUT_SECONDS }
    }

    /// Effective history ring capacity.
    #[must_use]
    pub fn effective_history_size(&self) -> usize {
        if self.config.history >= 0 {
            usize::try_from(self.config.history).unwrap_or(DEFAULT_HISTORY_SIZE)
        } else {
            DEFAULT_HISTORY_SIZE
        }
    }

    /// Whether Do Not Disturb is active.
    #[must_use]
    pub fn dnd(&self) -> bool {
        self.dnd
    }

    /// Turn Do Not Disturb on or off.
    pub fn set_dnd(&mut self, on: bool) {
        self.dnd = on;
    }

    /// Whether `app_name` is muted in `[notifications] muted`.
    #[must_use]
    pub fn is_muted(&self, app_name: &str) -> bool {
        !app_name.is_empty() && self.config.muted.iter().any(|m| m == app_name)
    }

    /// Currently active popup notifications (newest first).
    #[must_use]
    pub fn active(&self) -> &[Notification] {
        &self.active
    }

    /// Stored history notifications (newest first).
    #[must_use]
    pub fn history(&self) -> &[Notification] {
        &self.history
    }

    /// Find an active notification by ID.
    #[must_use]
    pub fn active_by_id(&self, id: u32) -> Option<&Notification> {
        self.active.iter().find(|n| n.id == id)
    }

    /// Number of unread notifications (active + history).
    #[must_use]
    pub fn unread_count(&self) -> usize {
        self.active.iter().filter(|n| !n.read).count() + self.history.iter().filter(|n| !n.read).count()
    }

    /// Compute the effective expiry timeout in milliseconds (`0` = never expire).
    #[must_use]
    pub fn compute_timeout_ms(&self, expire_timeout: i32, urgency: Urgency) -> u32 {
        if expire_timeout > 0 {
            return u32::try_from(expire_timeout).unwrap_or(MAX_EXPIRE_TIMEOUT_MS).min(MAX_EXPIRE_TIMEOUT_MS);
        }
        if expire_timeout == 0 {
            return 0;
        }
        // Server default (`expire_timeout < 0`): critical notifications never auto-expire.
        if urgency == Urgency::Critical {
            return 0;
        }
        let secs = self.effective_timeout_seconds();
        if secs <= 0 {
            0
        } else {
            u32::try_from(secs.saturating_mul(MS_PER_SECOND))
                .unwrap_or(MAX_EXPIRE_TIMEOUT_MS)
                .min(MAX_EXPIRE_TIMEOUT_MS)
        }
    }

    fn allocate_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    /// Accept a new (or replacement) notification and update active/history state.
    pub fn notify(&mut self, incoming: IncomingNotification, now_s: i64) -> NotifyOutcome {
        if self.should_drop_android_system(&incoming) {
            let id = if incoming.replaces_id > 0 { incoming.replaces_id } else { self.allocate_id() };
            if id >= self.next_id {
                self.next_id = id.checked_add(1).unwrap_or(1);
            }
            return NotifyOutcome { id, show_toast: false, timeout_ms: 0, replaced: false, dropped: true };
        }

        let timeout_ms = self.compute_timeout_ms(incoming.expire_timeout, incoming.urgency);
        let suppressed = self.dnd || self.is_muted(&incoming.app_name);

        // Determine whether we are replacing an existing active notification by ID or synchronous tag.
        let existing_pos = if incoming.replaces_id > 0 {
            self.active.iter().position(|n| n.id == incoming.replaces_id)
        } else if let Some(tag) = &incoming.synchronous_tag {
            self.active.iter().position(|n| n.synchronous_tag.as_deref() == Some(tag.as_str()))
        } else {
            None
        };

        let (id, replaced) = match existing_pos {
            Some(pos) => (self.active[pos].id, true),
            None => (if incoming.replaces_id > 0 { incoming.replaces_id } else { self.allocate_id() }, false),
        };
        if id >= self.next_id {
            self.next_id = id.checked_add(1).unwrap_or(1);
        }

        let note = Notification {
            id,
            app_name: incoming.app_name,
            app_icon: incoming.app_icon,
            desktop_entry: incoming.desktop_entry,
            image_path: incoming.image_path,
            image_data: incoming.image_data,
            summary: strip_markup(&incoming.summary),
            body: strip_markup(&incoming.body),
            actions: incoming.actions,
            urgency: incoming.urgency,
            progress: incoming.progress.map(|v| v.clamp(0, 100)),
            transient: incoming.transient,
            resident: incoming.resident,
            synchronous_tag: incoming.synchronous_tag,
            timeout_ms,
            timestamp_s: now_s,
            read: false,
        };

        if let Some(pos) = existing_pos {
            self.active.remove(pos);
        }

        if suppressed {
            if !note.transient {
                self.push_history(note);
            }
            return NotifyOutcome { id, show_toast: false, timeout_ms: 0, replaced, dropped: false };
        }

        self.active.insert(0, note);
        while self.active.len() > MAX_VISIBLE_TOASTS {
            if let Some(overflow) = self.active.pop()
                && !overflow.transient
            {
                self.push_history(overflow);
            }
        }
        NotifyOutcome { id, show_toast: true, timeout_ms, replaced, dropped: false }
    }

    /// Close an active notification and move it into history (unless transient).
    pub fn close_active(&mut self, id: u32) -> Option<Notification> {
        let pos = self.active.iter().position(|n| n.id == id)?;
        let mut note = self.active.remove(pos);
        // Drop large raw pixel payload once archived to history to keep memory bounded.
        note.image_data = None;
        let ret = note.clone();
        if !note.transient {
            self.push_history(note);
        }
        Some(ret)
    }

    /// Dismiss every active popup into history and return their IDs.
    pub fn dismiss_all(&mut self) -> Vec<u32> {
        let drained: Vec<Notification> = std::mem::take(&mut self.active);
        let ids: Vec<u32> = drained.iter().map(|n| n.id).collect();
        for mut note in drained.into_iter().rev() {
            note.image_data = None;
            if !note.transient {
                self.push_history(note);
            }
        }
        ids
    }

    /// Pop the most recent history entry and show it again as an active popup.
    pub fn restore_last(&mut self, now_s: i64) -> Option<Notification> {
        let mut note = self.history.first().cloned()?;
        self.history.remove(0);
        note.timestamp_s = now_s;
        note.timeout_ms = self.compute_timeout_ms(-1, note.urgency);
        self.active.insert(0, note.clone());
        while self.active.len() > MAX_VISIBLE_TOASTS {
            if let Some(overflow) = self.active.pop()
                && !overflow.transient
            {
                self.push_history(overflow);
            }
        }
        Some(note)
    }

    /// Remove one notification from history by ID.
    pub fn remove_history(&mut self, id: u32) -> bool {
        if let Some(pos) = self.history.iter().position(|n| n.id == id) {
            self.history.remove(pos);
            true
        } else {
            false
        }
    }

    /// Remove all notifications from history and mark active ones read.
    pub fn clear_history(&mut self) {
        self.history.clear();
        for note in &mut self.active {
            note.read = true;
        }
    }

    /// Mark all active and historical notifications as read.
    pub fn mark_read(&mut self) {
        for note in &mut self.active {
            note.read = true;
        }
        for note in &mut self.history {
            note.read = true;
        }
    }

    /// Build a JSON-serialisable snapshot for `org.neodesk.Notifications.GetState`.
    #[must_use]
    pub fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            dnd: self.dnd,
            unread: self.unread_count(),
            active: self.active.iter().map(Notification::wire).collect(),
            history: self.history.iter().map(Notification::wire).collect(),
        }
    }

    fn push_history(&mut self, mut note: Notification) {
        note.image_data = None;
        self.history.retain(|existing| existing.id != note.id);
        self.history.insert(0, note);
        self.trim_history();
    }

    fn trim_history(&mut self) {
        let cap = self.effective_history_size();
        if self.history.len() > cap {
            self.history.truncate(cap);
        }
    }
}

/// Format a notification's age relative to `now_s` (e.g. `"Just now"`, `"5m ago"`, `"2h ago"`, `"3d ago"`).
#[must_use]
pub fn relative_age(timestamp_s: i64, now_s: i64) -> String {
    let delta = now_s.saturating_sub(timestamp_s).max(0);
    if delta < 60 {
        "Just now".to_owned()
    } else if delta < 3600 {
        let mut s = String::new();
        let _ = write!(s, "{}m ago", delta / 60);
        s
    } else if delta < 86_400 {
        let mut s = String::new();
        let _ = write!(s, "{}h ago", delta / 3600);
        s
    } else {
        let mut s = String::new();
        let _ = write!(s, "{}d ago", delta / 86_400);
        s
    }
}

/// Parse the 8-tuple `Notify(susssasa{sv}i)` parameters from a GLib `Variant`.
///
/// # Errors
/// Returns an error string when the D-Bus tuple does not match the expected signature.
pub fn parse_notify_variant(params: &glib::Variant) -> Result<IncomingNotification, String> {
    if params.n_children() != 8 {
        return Err(format!("Notify expected 8 arguments, got {}", params.n_children()));
    }
    let str_at = |i: usize| -> Result<String, String> {
        params.child_value(i).get::<String>().ok_or_else(|| format!("Notify arg {i} is not a string"))
    };
    let app_name = str_at(0)?;
    let replaces_id = params.child_value(1).get::<u32>().ok_or_else(|| "Notify arg 1 is not u32".to_owned())?;
    let app_icon = str_at(2)?;
    let summary = str_at(3)?;
    let body = str_at(4)?;
    let raw_actions =
        params.child_value(5).get::<Vec<String>>().ok_or_else(|| "Notify arg 5 is not string array".to_owned())?;
    let hints_var = params.child_value(6);
    let expire_timeout = params.child_value(7).get::<i32>().ok_or_else(|| "Notify arg 7 is not i32".to_owned())?;

    let mut hints: HashMap<String, glib::Variant> = HashMap::new();
    for idx in 0..hints_var.n_children() {
        let entry = hints_var.child_value(idx);
        if entry.n_children() == 2
            && let Some(key) = entry.child_value(0).get::<String>()
        {
            let boxed = entry.child_value(1);
            let inner = boxed.get::<glib::Variant>().unwrap_or(boxed);
            hints.insert(key, inner);
        }
    }

    let urgency = hints
        .get("urgency")
        .and_then(|v| v.get::<u8>().or_else(|| v.get::<i32>().and_then(|n| u8::try_from(n).ok())))
        .map_or(Urgency::Normal, Urgency::from_byte);
    let progress =
        hints.get("value").and_then(|v| v.get::<i32>().or_else(|| v.get::<u32>().and_then(|n| i32::try_from(n).ok())));
    let transient = hints.get("transient").and_then(glib::Variant::get::<bool>).unwrap_or(false);
    let resident = hints.get("resident").and_then(glib::Variant::get::<bool>).unwrap_or(false);
    let desktop_entry = hints.get("desktop-entry").and_then(glib::Variant::get::<String>).filter(|s| !s.is_empty());
    let image_path = hints
        .get("image-path")
        .or_else(|| hints.get("image_path"))
        .and_then(glib::Variant::get::<String>)
        .filter(|s| !s.is_empty());
    let synchronous_tag = hints
        .get("x-canonical-private-synchronous")
        .or_else(|| hints.get("synchronous"))
        .and_then(glib::Variant::get::<String>)
        .filter(|s| !s.is_empty());
    let image_data = hints
        .get("image-data")
        .or_else(|| hints.get("image_data"))
        .or_else(|| hints.get("icon_data"))
        .and_then(parse_image_data_variant);

    Ok(IncomingNotification {
        app_name,
        replaces_id,
        app_icon,
        summary,
        body,
        actions: parse_actions(&raw_actions),
        urgency,
        progress,
        transient,
        resident,
        desktop_entry,
        image_path,
        image_data,
        synchronous_tag,
        expire_timeout,
    })
}

fn parse_image_data_variant(v: &glib::Variant) -> Option<ImageData> {
    if v.n_children() != 7 {
        return None;
    }
    let width = v.child_value(0).get::<i32>()?;
    let height = v.child_value(1).get::<i32>()?;
    let rowstride = v.child_value(2).get::<i32>()?;
    let has_alpha = v.child_value(3).get::<bool>()?;
    let bits_per_sample = v.child_value(4).get::<i32>()?;
    let channels = v.child_value(5).get::<i32>()?;
    let data = v.child_value(6).fixed_array::<u8>().ok()?.to_vec();
    ImageData { width, height, rowstride, has_alpha, bits_per_sample, channels, data }.validate().ok()
}

/// Validate an app name for `[notifications] muted` (non-empty, single line, bounded length).
#[must_use]
pub fn is_valid_app_name(app: &str) -> bool {
    !app.is_empty() && app.len() <= 100 && !app.contains('\n') && !app.contains('\r')
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::ToVariant;

    fn sample(app: &str, summary: &str) -> IncomingNotification {
        IncomingNotification {
            app_name: app.to_owned(),
            summary: summary.to_owned(),
            body: "Body text".to_owned(),
            expire_timeout: -1,
            ..Default::default()
        }
    }

    #[test]
    fn strip_markup_removes_tags_and_unescapes_entities_safely() {
        assert_eq!(strip_markup("<b>Hello</b> &amp; <i>world</i>"), "Hello & world");
        assert_eq!(strip_markup("line1<br/>line2<br>line3"), "line1\nline2\nline3");
        assert_eq!(strip_markup("2 &lt; 3 &amp;&amp; 5 &gt; 4"), "2 < 3 && 5 > 4");
        assert_eq!(strip_markup("a < b and c"), "a < b and c");
        assert_eq!(strip_markup("&quot;ok&quot; &#39;hi&#39; &#x21;"), "\"ok\" 'hi' !");
    }

    #[test]
    fn parse_actions_pairs_keys_and_labels_and_drops_trailing_orphan() {
        let raw =
            vec!["default".to_owned(), "Open".to_owned(), "reply".to_owned(), "Reply".to_owned(), "orphan".to_owned()];
        assert_eq!(
            parse_actions(&raw),
            vec![
                Action { key: "default".to_owned(), label: "Open".to_owned() },
                Action { key: "reply".to_owned(), label: "Reply".to_owned() },
            ]
        );
    }

    #[test]
    fn image_data_validation_accepts_valid_and_rejects_malformed_payloads() {
        let ok = ImageData {
            width: 2,
            height: 2,
            rowstride: 8,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data: vec![0; 16],
        };
        assert!(ok.validate().is_ok());

        let too_big = ImageData {
            width: MAX_IMAGE_DIM + 1,
            height: 1,
            rowstride: (MAX_IMAGE_DIM + 1) * 4,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data: vec![0; 4096],
        };
        assert!(too_big.validate().is_err());

        let truncated = ImageData {
            width: 4,
            height: 4,
            rowstride: 16,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data: vec![0; 10],
        };
        assert!(truncated.validate().is_err());

        let bad_channels = ImageData {
            width: 2,
            height: 2,
            rowstride: 8,
            has_alpha: false,
            bits_per_sample: 8,
            channels: 4,
            data: vec![0; 16],
        };
        assert!(bad_channels.validate().is_err());
    }

    #[test]
    fn timeouts_follow_explicit_critical_and_config_rules() {
        let mut store = NotificationStore::default();
        assert_eq!(store.compute_timeout_ms(2500, Urgency::Normal), 2500);
        assert_eq!(store.compute_timeout_ms(0, Urgency::Normal), 0);
        assert_eq!(store.compute_timeout_ms(-1, Urgency::Critical), 0, "critical never auto-expires by default");
        assert_eq!(store.compute_timeout_ms(-1, Urgency::Normal), 6000, "default 6s");
        store.apply_config(NotificationsConfig { timeout_seconds: 10, ..Default::default() });
        assert_eq!(store.compute_timeout_ms(-1, Urgency::Normal), 10_000);
        store.apply_config(NotificationsConfig { timeout_seconds: 0, ..Default::default() });
        assert_eq!(store.compute_timeout_ms(-1, Urgency::Normal), 0);
    }

    #[test]
    fn notify_replace_dismiss_restore_and_history_cap() {
        let mut store = NotificationStore::new(NotificationsConfig { history: 2, ..Default::default() });
        let first = store.notify(sample("Mail", "One"), 100);
        assert_eq!(first.id, 1);
        assert!(first.show_toast);
        assert!(!first.replaced);

        let mut replacement = sample("Mail", "One updated");
        replacement.replaces_id = 1;
        let second = store.notify(replacement, 105);
        assert_eq!(second.id, 1);
        assert!(second.replaced);
        assert_eq!(store.active().len(), 1);
        assert_eq!(store.active()[0].summary, "One updated");

        assert!(store.close_active(1).is_some());
        assert!(store.active().is_empty());
        assert_eq!(store.history().len(), 1);

        let third = store.notify(sample("Chat", "Two"), 110);
        let fourth = store.notify(sample("Build", "Three"), 120);
        assert!(store.close_active(third.id).is_some());
        assert!(store.close_active(fourth.id).is_some());
        assert_eq!(store.history().len(), 2, "history capped to config.history");
        assert_eq!(store.history()[0].summary, "Three");
        assert_eq!(store.history()[1].summary, "Two");

        let restored = store.restore_last(130).expect("restores newest history item");
        assert_eq!(restored.summary, "Three");
        assert_eq!(store.active().len(), 1);
        assert_eq!(store.history().len(), 1);
    }

    #[test]
    fn dnd_and_muted_apps_suppress_toasts_and_keep_unread_history() {
        let mut store =
            NotificationStore::new(NotificationsConfig { muted: vec!["Noisy".to_owned()], ..Default::default() });
        let muted = store.notify(sample("Noisy", "Ping"), 10);
        assert!(!muted.show_toast);
        assert!(store.active().is_empty());
        assert_eq!(store.history().len(), 1);
        assert_eq!(store.unread_count(), 1);

        store.set_dnd(true);
        let during_dnd = store.notify(sample("Mail", "Important"), 20);
        assert!(!during_dnd.show_toast);
        assert!(store.active().is_empty());
        assert_eq!(store.history().len(), 2);
        assert_eq!(store.unread_count(), 2);

        store.mark_read();
        assert_eq!(store.unread_count(), 0);
        store.clear_history();
        assert!(store.history().is_empty());
    }

    #[test]
    fn transient_notifications_never_enter_history() {
        let mut store = NotificationStore::default();
        let mut transient = sample("OSD", "Brightness");
        transient.transient = true;
        let out = store.notify(transient, 10);
        assert!(out.show_toast);
        assert!(store.close_active(out.id).is_some());
        assert!(store.history().is_empty());
    }

    #[test]
    fn synchronous_tag_replaces_in_place() {
        let mut store = NotificationStore::default();
        let mut a = sample("Audio", "Volume 40%");
        a.synchronous_tag = Some("vol".to_owned());
        a.progress = Some(40);
        let first = store.notify(a, 1);

        let mut b = sample("Audio", "Volume 60%");
        b.synchronous_tag = Some("vol".to_owned());
        b.progress = Some(60);
        let second = store.notify(b, 2);

        assert_eq!(second.id, first.id);
        assert!(second.replaced);
        assert_eq!(store.active().len(), 1);
        assert_eq!(store.active()[0].progress, Some(60));
    }

    #[test]
    fn parse_notify_variant_decodes_all_fields_and_hints() {
        let mut hints: HashMap<String, glib::Variant> = HashMap::new();
        hints.insert("urgency".to_owned(), 2_u8.to_variant());
        hints.insert("value".to_owned(), 75_i32.to_variant());
        hints.insert("transient".to_owned(), true.to_variant());
        hints.insert("desktop-entry".to_owned(), "org.neodesk.Mail".to_variant());
        let params = (
            "Mail",
            0_u32,
            "mail-unread",
            "<b>Hi</b>",
            "Body &amp; more",
            vec!["default".to_owned(), "Open".to_owned()],
            hints,
            5000_i32,
        )
            .to_variant();
        let parsed = parse_notify_variant(&params).expect("valid Notify tuple");
        assert_eq!(parsed.app_name, "Mail");
        assert_eq!(parsed.urgency, Urgency::Critical);
        assert_eq!(parsed.progress, Some(75));
        assert!(parsed.transient);
        assert_eq!(parsed.desktop_entry.as_deref(), Some("org.neodesk.Mail"));
        assert_eq!(parsed.actions.len(), 1);
        assert_eq!(parsed.expire_timeout, 5000);
    }

    #[test]
    fn relative_age_formats_sensibly() {
        assert_eq!(relative_age(100, 120), "Just now");
        assert_eq!(relative_age(100, 400), "5m ago");
        assert_eq!(relative_age(100, 7300), "2h ago");
        assert_eq!(relative_age(100, 200_000), "2d ago");
    }

    #[test]
    fn drops_android_system_notifications_while_keeping_play_store_and_user_apps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let baseline = dir.path().join("android-system-packages.txt");
        std::fs::write(&baseline, "com.vendor.preinstalled.noise\ncom.google.android.apps.restore\n").unwrap();

        let mut store = NotificationStore::default();
        store.set_android_system_packages_path(baseline);

        // Static + dynamic Android system packages are dropped completely (neither toast nor history).
        for (app, entry) in [
            ("Android System", "waydroid.android"),
            ("Android Setup", "waydroid.com.google.android.setupwizard"),
            ("Google", "waydroid.com.google.android.googlequicksearchbox"),
            ("Android Switch", "waydroid.com.google.android.apps.restore"),
            ("Contacts", "waydroid.com.google.android.contacts"),
            ("Vendor Noise", "waydroid.com.vendor.preinstalled.noise"),
        ] {
            let mut n = sample(app, "Finishing system update");
            n.desktop_entry = Some(entry.to_owned());
            let out = store.notify(n, 100);
            assert!(out.dropped, "expected {entry} to be dropped");
            assert!(!out.show_toast, "expected {entry} not to show toast");
        }
        assert!(store.active().is_empty());
        assert!(store.history().is_empty());

        // Google Play Store download notices and user-installed Android apps pass through cleanly.
        let mut play = sample("Google Play Store", "Downloading Spotify");
        play.desktop_entry = Some("waydroid.com.android.vending".to_owned());
        let out_play = store.notify(play, 101);
        assert!(!out_play.dropped);
        assert!(out_play.show_toast);

        let mut user_app = sample("Signal", "New message");
        user_app.desktop_entry = Some("waydroid.org.thoughtcrime.securesms".to_owned());
        let out_user = store.notify(user_app, 102);
        assert!(!out_user.dropped);
        assert!(out_user.show_toast);
        assert_eq!(store.active().len(), 2);
    }
}
