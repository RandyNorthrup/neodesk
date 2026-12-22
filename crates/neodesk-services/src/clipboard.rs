// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Wayland clipboard history watcher, selection persistence, and `0600` SQLite store.
//!
//! Uses `ext-data-control-v1` when the compositor advertises it (Hyprland, modern wlroots) and falls back to
//! `zwlr-data-control-unstable-v1` (Sway / older wlroots). Password-manager clipboard offers carrying
//! `x-kde-passwordManagerHint` or similar secret MIME markers are ignored before reading the offer pipe.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_channel::mpsc as async_mpsc;
use nix::fcntl::OFlag;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::unistd::{pipe2, read as unix_read, write as unix_write};
use rusqlite::{Connection, OptionalExtension, params};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection as WlConnection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

/// Maximum number of unpinned clipboard entries retained in SQLite.
pub const MAX_UNPINNED_ENTRIES: usize = 100;
/// Maximum UTF-8 text clipboard size recorded (1 MiB).
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Maximum PNG image clipboard size recorded (8 MiB).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum preview characters stored for list display.
pub const PREVIEW_CHARS: usize = 160;
/// Timeout waiting for a source client to stream a clipboard offer.
const OFFER_READ_TIMEOUT: Duration = Duration::from_millis(1500);
/// Short debounce before re-claiming an empty Wayland selection after a client clears it.
/// Prevents racing apps (especially Wine's `EmptyClipboard()` -> `SetClipboardData()` sequence on
/// `XWayland`) that briefly clear the selection milliseconds before claiming it with new data.
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(60);
/// File permissions for the clipboard database (owner read/write only).
const DB_FILE_MODE: u32 = 0o600;
/// Directory permissions when creating the data folder.
const DB_DIR_MODE: u32 = 0o700;
/// Text MIME preference order (includes legacy X11 `STRING`/`TEXT` for `XWayland` & Wine interoperability).
const TEXT_MIMES: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// Image MIME preference order.
const IMAGE_MIMES: &[&str] = &["image/png"];
/// MIME substrings that mark a clipboard offer as sensitive / from a password manager.
const SENSITIVE_MIME_MARKERS: &[&str] = &[
    "x-kde-passwordmanagerhint",
    "x-gnome-password",
    "application/x-bitwarden",
    "application/x-keepass",
    "keepassxc",
    "passwordmanager",
];

/// What kind of payload a clipboard entry holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    /// UTF-8 plain text.
    Text,
    /// PNG-encoded image bytes.
    Image,
}

impl ClipKind {
    /// Wire/database label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
        }
    }

    fn from_db(raw: &str) -> Self {
        if raw == "image" { Self::Image } else { Self::Text }
    }
}

/// Summary row shown in the clipboard overlay list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEntry {
    /// SQLite row identifier.
    pub id: i64,
    /// Text or image.
    pub kind: ClipKind,
    /// Canonical MIME type.
    pub mime: String,
    /// Single-line trimmed plain-text preview (or `"Image W×H"`).
    pub preview: String,
    /// Character count for text, or byte size for images.
    pub byte_len: usize,
    /// Image dimensions `(width, height)` when `kind == ClipKind::Image`.
    pub image_size: Option<(u32, u32)>,
    /// Optional raw PNG bytes for thumbnail display.
    pub image_bytes: Option<Vec<u8>>,
    /// Whether the entry is pinned above unpinned history and protected from eviction.
    pub pinned: bool,
    /// Epoch milliseconds when first captured.
    pub created_at: i64,
    /// Epoch milliseconds when last copied or re-selected.
    pub used_at: i64,
}

/// Full clipboard payload restored onto the Wayland selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPayload {
    /// UTF-8 text payload.
    Text {
        /// Preferred MIME type (always also advertised as `text/plain;charset=utf-8`, `text/plain`, `UTF8_STRING`).
        mime: String,
        /// Full text bytes.
        text: String,
    },
    /// Raw PNG image bytes.
    Image {
        /// MIME type (`image/png`).
        mime: String,
        /// PNG bytes.
        bytes: Vec<u8>,
    },
}

impl ClipPayload {
    /// SHA-256 hex digest of the payload bytes (matching the database deduplication key).
    #[must_use]
    pub fn digest(&self) -> String {
        match self {
            Self::Text { text, .. } => sha256_hex(b"text:", text.as_bytes()),
            Self::Image { bytes, .. } => sha256_hex(b"image:", bytes),
        }
    }

    fn offered_mimes(&self) -> Vec<&'static str> {
        match self {
            Self::Text { .. } => vec!["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"],
            Self::Image { .. } => vec!["image/png"],
        }
    }

    fn bytes_for_mime(&self, mime: &str) -> Option<Vec<u8>> {
        match self {
            Self::Text { text, .. } if TEXT_MIMES.contains(&mime) => Some(text.as_bytes().to_vec()),
            Self::Image { bytes, .. } if IMAGE_MIMES.contains(&mime) => Some(bytes.clone()),
            _ => None,
        }
    }
}

/// Returns `true` when any advertised MIME type marks the offer as sensitive (e.g. a password manager).
#[must_use]
pub fn is_sensitive_offer(mimes: &[String]) -> bool {
    mimes.iter().any(|mime| {
        let lower = mime.to_ascii_lowercase();
        SENSITIVE_MIME_MARKERS.iter().any(|marker| lower.contains(marker))
    })
}

/// Choose the highest-priority MIME type we know how to capture, or `None` if unsupported or sensitive.
#[must_use]
pub fn pick_capture_mime(mimes: &[String]) -> Option<(ClipKind, String)> {
    if is_sensitive_offer(mimes) {
        return None;
    }
    for wanted in TEXT_MIMES {
        if let Some(found) = mimes.iter().find(|m| m.eq_ignore_ascii_case(wanted)) {
            return Some((ClipKind::Text, found.clone()));
        }
    }
    for wanted in IMAGE_MIMES {
        if let Some(found) = mimes.iter().find(|m| m.eq_ignore_ascii_case(wanted)) {
            return Some((ClipKind::Image, found.clone()));
        }
    }
    None
}

/// Parse PNG dimensions `(width, height)` directly from a PNG IHDR chunk without decoding pixels.
#[must_use]
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

/// Collapse whitespace and truncate a text clip to a single clean preview line.
#[must_use]
pub fn text_preview(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && count < PREVIEW_CHARS {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if count >= PREVIEW_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }
    out.trim_end().to_owned()
}

/// Current wall-clock timestamp in epoch milliseconds.
#[must_use]
pub fn now_millis() -> i64 {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    i64::try_from(millis).unwrap_or(i64::MAX)
}

/// Default database path under `$XDG_DATA_HOME/neodesk/clipboard.sqlite`.
#[must_use]
pub fn default_db_path(data_home: &Path) -> PathBuf {
    data_home.join("neodesk").join("clipboard.sqlite")
}

/// Persistent SQLite store for clipboard history (`0600` file permissions).
pub struct ClipboardStore {
    conn: Connection,
    max_unpinned: usize,
}

impl ClipboardStore {
    /// Open or create the on-disk clipboard database with `0600` permissions.
    ///
    /// # Errors
    /// Returns an error if the directory cannot be created, permissions cannot be hardened, or SQLite fails.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create clipboard dir {}: {err}", parent.display()))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(DB_DIR_MODE));
        }
        if !path.exists() {
            // Create empty file with 0600 BEFORE SQLite opens it so there is never a world-readable window.
            let file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)
                .map_err(|err| format!("create clipboard db {}: {err}", path.display()))?;
            file.set_permissions(fs::Permissions::from_mode(DB_FILE_MODE))
                .map_err(|err| format!("chmod 0600 {}: {err}", path.display()))?;
        }
        let conn = Connection::open(path).map_err(|err| format!("open clipboard db {}: {err}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(DB_FILE_MODE))
            .map_err(|err| format!("enforce 0600 {}: {err}", path.display()))?;
        Self::init(conn, MAX_UNPINNED_ENTRIES)
    }

    /// Open an in-memory clipboard database for tests.
    ///
    /// # Errors
    /// Returns an error if SQLite fails to initialize the schema.
    pub fn open_in_memory(max_unpinned: usize) -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| format!("open in-memory clipboard db: {err}"))?;
        Self::init(conn, max_unpinned)
    }

    fn init(conn: Connection, max_unpinned: usize) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 text_content TEXT,
                 preview TEXT NOT NULL,
                 byte_len INTEGER NOT NULL,
                 image_w INTEGER,
                 image_h INTEGER,
                 blob BLOB,
                 sha256 TEXT NOT NULL UNIQUE,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL,
                 used_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_entries_order ON entries(pinned DESC, used_at DESC);",
        )
        .map_err(|err| format!("init clipboard schema: {err}"))?;
        Ok(Self { conn, max_unpinned })
    }

    /// Record a text clipboard entry; deduplicates by content hash and enforces the unpinned cap.
    /// Returns `Ok(None)` when the text is empty/whitespace-only or exceeds [`MAX_TEXT_BYTES`].
    ///
    /// # Errors
    /// Returns an error if the SQLite transaction fails.
    pub fn record_text(&self, text: &str, mime: &str, now_ms: i64) -> Result<Option<i64>, String> {
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Ok(None);
        }
        let digest = sha256_hex(b"text:", text.as_bytes());
        let preview = text_preview(text);
        let byte_len = i64::try_from(text.len()).unwrap_or(i64::MAX);
        self.upsert_entry(ClipKind::Text, mime, Some(text), &preview, byte_len, None, None, &digest, now_ms).map(Some)
    }

    /// Record a PNG image clipboard entry; deduplicates by content hash and enforces the unpinned cap.
    /// Returns `Ok(None)` when bytes are empty, invalid PNG, or exceed [`MAX_IMAGE_BYTES`].
    ///
    /// # Errors
    /// Returns an error if the SQLite transaction fails.
    pub fn record_image(&self, bytes: &[u8], mime: &str, now_ms: i64) -> Result<Option<i64>, String> {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return Ok(None);
        }
        let Some((w, h)) = png_dimensions(bytes) else {
            return Ok(None);
        };
        let digest = sha256_hex(b"image:", bytes);
        let preview = format!("Image {w}×{h}");
        let byte_len = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        self.upsert_entry(ClipKind::Image, mime, None, &preview, byte_len, Some((w, h)), Some(bytes), &digest, now_ms)
            .map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_entry(
        &self,
        kind: ClipKind,
        mime: &str,
        text_content: Option<&str>,
        preview: &str,
        byte_len: i64,
        image_size: Option<(u32, u32)>,
        blob: Option<&[u8]>,
        digest: &str,
        now_ms: i64,
    ) -> Result<i64, String> {
        let existing: Option<i64> = self
            .conn
            .query_row("SELECT id FROM entries WHERE sha256 = ?1", params![digest], |row| row.get(0))
            .optional()
            .map_err(|err| format!("lookup clipboard entry: {err}"))?;
        let id = if let Some(id) = existing {
            self.conn
                .execute("UPDATE entries SET used_at = ?1, mime = ?2 WHERE id = ?3", params![now_ms, mime, id])
                .map_err(|err| format!("bump clipboard entry: {err}"))?;
            id
        } else {
            let (w, h) = image_size.map_or((None, None), |(w, h)| (Some(i64::from(w)), Some(i64::from(h))));
            self.conn
                .execute(
                    "INSERT INTO entries (kind, mime, text_content, preview, byte_len, image_w, image_h, blob, sha256, pinned, created_at, used_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?10)",
                    params![kind.as_str(), mime, text_content, preview, byte_len, w, h, blob, digest, now_ms],
                )
                .map_err(|err| format!("insert clipboard entry: {err}"))?;
            self.conn.last_insert_rowid()
        };
        self.prune_unpinned()?;
        Ok(id)
    }

    fn prune_unpinned(&self) -> Result<(), String> {
        let keep = i64::try_from(self.max_unpinned).unwrap_or(i64::MAX);
        self.conn
            .execute(
                "DELETE FROM entries WHERE pinned = 0 AND id NOT IN (
                     SELECT id FROM entries WHERE pinned = 0 ORDER BY used_at DESC, id DESC LIMIT ?1
                 )",
                params![keep],
            )
            .map_err(|err| format!("prune clipboard entries: {err}"))?;
        Ok(())
    }

    /// List entries ordered with pinned first, then most recently used, optionally filtered by substring `query`.
    ///
    /// # Errors
    /// Returns an error if the SQLite query fails.
    pub fn list(&self, query: &str, limit: usize) -> Result<Vec<ClipEntry>, String> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let trimmed = query.trim();
        let mut entries = Vec::new();
        if trimmed.is_empty() {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, kind, mime, preview, byte_len, image_w, image_h, blob, pinned, created_at, used_at
                     FROM entries
                     ORDER BY pinned DESC, used_at DESC, id DESC
                     LIMIT ?1",
                )
                .map_err(|err| format!("prepare list clipboard: {err}"))?;
            let rows =
                stmt.query_map(params![limit_i64], map_entry).map_err(|err| format!("query list clipboard: {err}"))?;
            for row in rows {
                entries.push(row.map_err(|err| format!("read clipboard row: {err}"))?);
            }
        } else {
            let pattern = format!("%{}%", escape_like(&trimmed.to_lowercase()));
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, kind, mime, preview, byte_len, image_w, image_h, blob, pinned, created_at, used_at
                     FROM entries
                     WHERE LOWER(COALESCE(text_content, preview)) LIKE ?1 ESCAPE '\\'
                     ORDER BY pinned DESC, used_at DESC, id DESC
                     LIMIT ?2",
                )
                .map_err(|err| format!("prepare search clipboard: {err}"))?;
            let rows = stmt
                .query_map(params![pattern, limit_i64], map_entry)
                .map_err(|err| format!("query search clipboard: {err}"))?;
            for row in rows {
                entries.push(row.map_err(|err| format!("read clipboard row: {err}"))?);
            }
        }
        Ok(entries)
    }

    /// Fetch the full payload for `id` (and bump its `used_at` timestamp when `touch` is `true`).
    ///
    /// # Errors
    /// Returns an error if the SQLite query fails.
    pub fn get_payload(&self, id: i64, touch_ms: Option<i64>) -> Result<Option<ClipPayload>, String> {
        let row: Option<PayloadRow> = self
            .conn
            .query_row("SELECT kind, mime, text_content, blob FROM entries WHERE id = ?1", params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(|err| format!("load clipboard payload: {err}"))?;
        let Some((kind, mime, text, blob)) = row else {
            return Ok(None);
        };
        if let Some(ts) = touch_ms {
            let _ = self.conn.execute("UPDATE entries SET used_at = ?1 WHERE id = ?2", params![ts, id]);
        }
        let payload = match ClipKind::from_db(&kind) {
            ClipKind::Text => ClipPayload::Text { mime, text: text.unwrap_or_default() },
            ClipKind::Image => ClipPayload::Image { mime, bytes: blob.unwrap_or_default() },
        };
        Ok(Some(payload))
    }

    /// Toggle pin state for `id`, returning the new pin state (`None` if row does not exist).
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn toggle_pin(&self, id: i64) -> Result<Option<bool>, String> {
        let current: Option<i64> = self
            .conn
            .query_row("SELECT pinned FROM entries WHERE id = ?1", params![id], |r| r.get(0))
            .optional()
            .map_err(|err| format!("read pin state: {err}"))?;
        let Some(cur) = current else { return Ok(None) };
        let next = cur == 0;
        self.conn
            .execute("UPDATE entries SET pinned = ?1 WHERE id = ?2", params![i64::from(next), id])
            .map_err(|err| format!("update pin state: {err}"))?;
        Ok(Some(next))
    }

    /// Delete one entry by `id`, returning whether a row was removed.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn delete(&self, id: i64) -> Result<bool, String> {
        let n = self
            .conn
            .execute("DELETE FROM entries WHERE id = ?1", params![id])
            .map_err(|err| format!("delete clipboard entry: {err}"))?;
        Ok(n > 0)
    }

    /// Remove all unpinned entries (keeping pinned items), returning the number deleted.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn clear_unpinned(&self) -> Result<usize, String> {
        self.conn
            .execute("DELETE FROM entries WHERE pinned = 0", [])
            .map_err(|err| format!("clear unpinned clipboard entries: {err}"))
    }

    /// Remove every entry including pinned ones, returning the number deleted.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn clear_all(&self) -> Result<usize, String> {
        self.conn.execute("DELETE FROM entries", []).map_err(|err| format!("clear all clipboard entries: {err}"))
    }
}

type PayloadRow = (String, String, Option<String>, Option<Vec<u8>>);

fn map_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipEntry> {
    let kind = ClipKind::from_db(&row.get::<_, String>(1)?);
    let byte_len_raw: i64 = row.get(4)?;
    let image_w: Option<i64> = row.get(5)?;
    let image_h: Option<i64> = row.get(6)?;
    let image_size = match (image_w, image_h) {
        (Some(w), Some(h)) => Some((u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0))),
        _ => None,
    };
    Ok(ClipEntry {
        id: row.get(0)?,
        kind,
        mime: row.get(2)?,
        preview: row.get(3)?,
        byte_len: usize::try_from(byte_len_raw).unwrap_or(0),
        image_size,
        image_bytes: row.get(7)?,
        pinned: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        used_at: row.get(10)?,
    })
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Round constants for FIPS 180-4 SHA-256.
const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Pure-Rust SHA-256 (FIPS 180-4) for collision-free clipboard deduplication without extra crates.
fn sha256_hex(prefix: &[u8], data: &[u8]) -> String {
    let mut state: [u32; 8] =
        [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19];
    let total_len = prefix.len().saturating_add(data.len());
    let bit_len = (total_len as u64).wrapping_mul(8);
    let mut buf = Vec::with_capacity(total_len + 72);
    buf.extend_from_slice(prefix);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in buf.as_chunks::<64>().0 {
        let mut sched = [0_u32; 64];
        for (idx, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            sched[idx] = u32::from_be_bytes(*word);
        }
        for idx in 16..64 {
            let s0 = sched[idx - 15].rotate_right(7) ^ sched[idx - 15].rotate_right(18) ^ (sched[idx - 15] >> 3);
            let s1 = sched[idx - 2].rotate_right(17) ^ sched[idx - 2].rotate_right(19) ^ (sched[idx - 2] >> 10);
            sched[idx] = sched[idx - 16].wrapping_add(s0).wrapping_add(sched[idx - 7]).wrapping_add(s1);
        }
        let [mut ra, mut rb, mut rc, mut rd, mut re, mut rf, mut rg, mut rh] = state;
        for idx in 0..64 {
            let s1 = re.rotate_right(6) ^ re.rotate_right(11) ^ re.rotate_right(25);
            let ch = (re & rf) ^ ((!re) & rg);
            let t1 = rh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[idx]).wrapping_add(sched[idx]);
            let s0 = ra.rotate_right(2) ^ ra.rotate_right(13) ^ ra.rotate_right(22);
            let maj = (ra & rb) ^ (ra & rc) ^ (rb & rc);
            let t2 = s0.wrapping_add(maj);
            rh = rg;
            rg = rf;
            rf = re;
            re = rd.wrapping_add(t1);
            rd = rc;
            rc = rb;
            rb = ra;
            ra = t1.wrapping_add(t2);
        }
        for (slot, delta) in state.iter_mut().zip([ra, rb, rc, rd, re, rf, rg, rh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in state {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

// ---------------------------------------------------------------------------
// Native Wayland Data Control Monitor & Selection Owner
// ---------------------------------------------------------------------------

enum MonitorCmd {
    SetSelection(ClipPayload),
    ClearPersisted,
    Shutdown,
}

/// Shared handle to the clipboard store and background Wayland data-control watcher.
pub struct ClipboardService {
    store: Arc<Mutex<ClipboardStore>>,
    cmd_tx: Option<mpsc::Sender<MonitorCmd>>,
    wake_wr: Option<OwnedFd>,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardService {
    /// Start the clipboard store and (when a Wayland display is reachable) the native data-control watcher.
    /// Returns the service plus an async notification stream that fires whenever the history changes.
    ///
    /// # Errors
    /// Returns an error if the SQLite database cannot be opened or secured.
    pub fn start(db_path: &Path) -> Result<(Self, async_mpsc::UnboundedReceiver<()>), String> {
        let store = Arc::new(Mutex::new(ClipboardStore::open(db_path)?));
        let (changed_tx, changed_rx) = async_mpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (wake_rd, wake_wr) = pipe2(OFlag::O_CLOEXEC | OFlag::O_NONBLOCK)
            .map_err(|err| format!("create clipboard wakeup pipe: {err}"))?;

        let worker_store = Arc::clone(&store);
        let thread = thread::Builder::new()
            .name("neodesk-clipboard".to_owned())
            .spawn(move || run_wayland_monitor(worker_store, &cmd_rx, &wake_rd, changed_tx))
            .map_err(|err| format!("spawn clipboard monitor thread: {err}"))?;

        Ok((Self { store, cmd_tx: Some(cmd_tx), wake_wr: Some(wake_wr), thread: Some(thread) }, changed_rx))
    }

    /// List entries matching `query`.
    ///
    /// # Errors
    /// Returns an error if the store lock is poisoned or SQLite fails.
    pub fn list(&self, query: &str, limit: usize) -> Result<Vec<ClipEntry>, String> {
        let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
        guard.list(query, limit)
    }

    /// Record a text entry manually (used by CLI/tests and internal copy paths) and place it on the selection.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn copy_text(&self, text: &str) -> Result<Option<i64>, String> {
        let id = {
            let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
            guard.record_text(text, "text/plain;charset=utf-8", now_millis())?
        };
        if id.is_some() {
            self.set_selection(ClipPayload::Text {
                mime: "text/plain;charset=utf-8".to_owned(),
                text: text.to_owned(),
            });
        }
        Ok(id)
    }

    /// Restore entry `id` onto the active Wayland clipboard selection and bump its timestamp.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn select(&self, id: i64) -> Result<bool, String> {
        let payload = {
            let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
            guard.get_payload(id, Some(now_millis()))?
        };
        if let Some(payload) = payload {
            self.set_selection(payload);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Toggle pin state on `id`.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn toggle_pin(&self, id: i64) -> Result<Option<bool>, String> {
        let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
        guard.toggle_pin(id)
    }

    /// Delete one entry by `id`.
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn delete(&self, id: i64) -> Result<bool, String> {
        let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
        guard.delete(id)
    }

    /// Clear unpinned entries (or every entry when `include_pinned` is `true`).
    ///
    /// # Errors
    /// Returns an error if SQLite fails.
    pub fn clear(&self, include_pinned: bool) -> Result<usize, String> {
        let removed = {
            let guard = self.store.lock().map_err(|_| "clipboard store lock poisoned".to_owned())?;
            if include_pinned { guard.clear_all() } else { guard.clear_unpinned() }
        }?;
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(MonitorCmd::ClearPersisted);
        }
        self.wake();
        Ok(removed)
    }

    fn set_selection(&self, payload: ClipPayload) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(MonitorCmd::SetSelection(payload));
        }
        self.wake();
    }

    fn wake(&self) {
        if let Some(fd) = &self.wake_wr {
            let _ = unix_write(fd, &[1_u8]);
        }
    }
}

impl Drop for ClipboardService {
    fn drop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(MonitorCmd::Shutdown);
        }
        self.wake();
        self.wake_wr = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

enum ActiveSource {
    Ext(ExtDataControlSourceV1, ClipPayload),
    Wlr(ZwlrDataControlSourceV1, ClipPayload),
}

struct MonitorState {
    seat: Option<WlSeat>,
    ext_mgr: Option<ExtDataControlManagerV1>,
    ext_dev: Option<ExtDataControlDeviceV1>,
    ext_offers: HashMap<ObjectId, (ExtDataControlOfferV1, Vec<String>)>,
    wlr_mgr: Option<ZwlrDataControlManagerV1>,
    wlr_dev: Option<ZwlrDataControlDeviceV1>,
    wlr_offers: HashMap<ObjectId, (ZwlrDataControlOfferV1, Vec<String>)>,
    active_source: Option<ActiveSource>,
    own_digest: Option<String>,
    /// Most recent non-sensitive clipboard payload captured from any client, re-offered automatically
    /// if the originating app closes so copy/paste never goes blank after closing a window.
    last_captured: Arc<Mutex<Option<ClipPayload>>>,
    /// Set whenever a password manager / sensitive offer is active so we never persist secrets.
    last_was_sensitive: bool,
    /// Deferred timestamp to re-offer `last_captured` after `Selection(None)` (cancelled if another
    /// client claims the selection within [`PERSIST_DEBOUNCE`], e.g. Wine `EmptyClipboard` -> `SetClipboardData`).
    pending_persist_at: Option<Instant>,
    store: Arc<Mutex<ClipboardStore>>,
    changed_tx: async_mpsc::UnboundedSender<()>,
}

impl MonitorState {
    fn ensure_device(&mut self, qh: &QueueHandle<Self>) {
        let Some(seat) = &self.seat else { return };
        if self.ext_dev.is_none()
            && let Some(mgr) = &self.ext_mgr
        {
            self.ext_dev = Some(mgr.get_data_device(seat, qh, ()));
            return;
        }
        if self.ext_dev.is_none()
            && self.wlr_dev.is_none()
            && let Some(mgr) = &self.wlr_mgr
        {
            self.wlr_dev = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    fn set_selection(&mut self, payload: ClipPayload, qh: &QueueHandle<Self>) {
        let digest = payload.digest();
        let mimes = payload.offered_mimes();
        if let (Some(mgr), Some(dev)) = (&self.ext_mgr, &self.ext_dev) {
            let src = mgr.create_data_source(qh, ());
            for mime in mimes {
                src.offer(mime.to_owned());
            }
            dev.set_selection(Some(&src));
            self.own_digest = Some(digest);
            if let Some(prev) = self.active_source.replace(ActiveSource::Ext(src, payload)) {
                destroy_source(prev);
            }
        } else if let (Some(mgr), Some(dev)) = (&self.wlr_mgr, &self.wlr_dev) {
            let src = mgr.create_data_source(qh, ());
            for mime in mimes {
                src.offer(mime.to_owned());
            }
            dev.set_selection(Some(&src));
            self.own_digest = Some(digest);
            if let Some(prev) = self.active_source.replace(ActiveSource::Wlr(src, payload)) {
                destroy_source(prev);
            }
        }
    }

    fn spawn_reader(&self, kind: ClipKind, mime: String, read_fd: OwnedFd) {
        let store = Arc::clone(&self.store);
        let last_captured = Arc::clone(&self.last_captured);
        let changed = self.changed_tx.clone();
        let skip_digest = self.own_digest.clone();
        let _ = thread::Builder::new().name("neodesk-clip-read".to_owned()).spawn(move || {
            let limit = match kind {
                ClipKind::Text => MAX_TEXT_BYTES,
                ClipKind::Image => MAX_IMAGE_BYTES,
            };
            let Some(bytes) = read_fd_bounded(&read_fd, limit, OFFER_READ_TIMEOUT) else {
                return;
            };
            match kind {
                ClipKind::Text => {
                    let Ok(text) = String::from_utf8(bytes) else { return };
                    if !text.is_empty()
                        && let Ok(mut slot) = last_captured.lock()
                    {
                        *slot = Some(ClipPayload::Text { mime: mime.clone(), text: text.clone() });
                    }
                    if skip_digest.as_deref() == Some(sha256_hex(b"text:", text.as_bytes()).as_str()) {
                        return;
                    }
                    let Ok(guard) = store.lock() else { return };
                    if guard.record_text(&text, &mime, now_millis()).ok().flatten().is_some() {
                        let _ = changed.unbounded_send(());
                    }
                }
                ClipKind::Image => {
                    if !bytes.is_empty()
                        && let Ok(mut slot) = last_captured.lock()
                    {
                        *slot = Some(ClipPayload::Image { mime: mime.clone(), bytes: bytes.clone() });
                    }
                    if skip_digest.as_deref() == Some(sha256_hex(b"image:", &bytes).as_str()) {
                        return;
                    }
                    let Ok(guard) = store.lock() else { return };
                    if guard.record_image(&bytes, &mime, now_millis()).ok().flatten().is_some() {
                        let _ = changed.unbounded_send(());
                    }
                }
            }
        });
    }

    fn schedule_persist_after_owner_exit(&mut self) {
        if self.active_source.is_some() || self.last_was_sensitive {
            self.pending_persist_at = None;
            return;
        }
        self.pending_persist_at = Some(Instant::now() + PERSIST_DEBOUNCE);
    }

    fn flush_pending_persist(&mut self, conn: &WlConnection, qh: &QueueHandle<Self>) {
        let Some(deadline) = self.pending_persist_at else {
            return;
        };
        if Instant::now() < deadline {
            return;
        }
        self.pending_persist_at = None;
        self.persist_after_owner_exit(conn, qh);
    }

    fn persist_after_owner_exit(&mut self, conn: &WlConnection, qh: &QueueHandle<Self>) {
        if self.active_source.is_some() || self.last_was_sensitive {
            return;
        }
        let payload = self.last_captured.lock().ok().and_then(|slot| slot.clone());
        if let Some(payload) = payload {
            self.set_selection(payload, qh);
            let _ = conn.flush();
        }
    }
}

fn destroy_source(src: ActiveSource) {
    match src {
        ActiveSource::Ext(s, _) => s.destroy(),
        ActiveSource::Wlr(s, _) => s.destroy(),
    }
}

fn serve_send(payload: &ClipPayload, mime: &str, fd: OwnedFd) {
    let Some(bytes) = payload.bytes_for_mime(mime) else { return };
    let _ = thread::Builder::new().name("neodesk-clip-send".to_owned()).spawn(move || {
        let mut file = File::from(fd);
        let _ = file.write_all(&bytes);
    });
}

fn read_fd_bounded(fd: &OwnedFd, max_bytes: usize, timeout: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let wait_ms = u16::try_from(remaining.as_millis()).unwrap_or(u16::MAX);
        let mut pfd = [PollFd::new(fd.as_fd(), PollFlags::POLLIN)];
        match poll(&mut pfd, PollTimeout::from(wait_ms)) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return None,
        }
        match unix_read(fd, &mut chunk) {
            Ok(0) => return Some(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return None;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(nix::errno::Errno::EINTR) => {}
            Err(_) => return None,
        }
    }
}

fn drain_pipe(fd: &OwnedFd) {
    let mut buf = [0_u8; 64];
    while unix_read(fd, &mut buf).is_ok_and(|n| n > 0) {}
}

fn run_wayland_monitor(
    store: Arc<Mutex<ClipboardStore>>,
    cmd_rx: &mpsc::Receiver<MonitorCmd>,
    wake_rd: &OwnedFd,
    changed_tx: async_mpsc::UnboundedSender<()>,
) {
    let Ok(conn) = WlConnection::connect_to_env() else {
        return; // Headless / no Wayland display: store stays usable without Wayland watcher
    };
    let mut queue = conn.new_event_queue::<MonitorState>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = MonitorState {
        seat: None,
        ext_mgr: None,
        ext_dev: None,
        ext_offers: HashMap::new(),
        wlr_mgr: None,
        wlr_dev: None,
        wlr_offers: HashMap::new(),
        active_source: None,
        own_digest: None,
        last_captured: Arc::new(Mutex::new(None)),
        last_was_sensitive: false,
        pending_persist_at: None,
        store,
        changed_tx,
    };
    if queue.roundtrip(&mut state).is_err() {
        return;
    }
    state.ensure_device(&qh);
    if state.ext_dev.is_none() && state.wlr_dev.is_none() {
        return;
    }
    let _ = queue.roundtrip(&mut state);

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                MonitorCmd::SetSelection(payload) => {
                    state.last_was_sensitive = false;
                    state.pending_persist_at = None;
                    if let Ok(mut slot) = state.last_captured.lock() {
                        *slot = Some(payload.clone());
                    }
                    state.set_selection(payload, &qh);
                }
                MonitorCmd::ClearPersisted => {
                    state.last_was_sensitive = false;
                    state.pending_persist_at = None;
                    if let Ok(mut slot) = state.last_captured.lock() {
                        *slot = None;
                    }
                }
                MonitorCmd::Shutdown => return,
            }
        }
        if queue.dispatch_pending(&mut state).is_err() {
            return;
        }
        state.flush_pending_persist(&conn, &qh);
        if conn.flush().is_err() {
            return;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let wl_fd = guard.connection_fd();
        let mut fds = [PollFd::new(wl_fd, PollFlags::POLLIN), PollFd::new(wake_rd.as_fd(), PollFlags::POLLIN)];
        let timeout = state.pending_persist_at.map_or(PollTimeout::NONE, |deadline| {
            let remaining_ms = deadline.saturating_duration_since(Instant::now()).as_millis();
            PollTimeout::from(u16::try_from(remaining_ms).unwrap_or(u16::MAX).max(1))
        });
        match poll(&mut fds, timeout) {
            Ok(0) => {
                drop(guard);
                state.flush_pending_persist(&conn, &qh);
            }
            Ok(_) => {
                let wl_ready = fds[0].revents().is_some_and(|r| r.contains(PollFlags::POLLIN));
                let wl_err = fds[0].revents().is_some_and(|r| r.intersects(PollFlags::POLLERR | PollFlags::POLLHUP));
                let wake_ready = fds[1].revents().is_some_and(|r| r.contains(PollFlags::POLLIN));
                if wl_ready {
                    if guard.read().is_err() {
                        return;
                    }
                } else {
                    drop(guard);
                }
                if wl_err {
                    return;
                }
                if wake_ready {
                    drain_pipe(wake_rd);
                }
            }
            Err(nix::errno::Errno::EINTR) => drop(guard),
            Err(_) => return,
        }
    }
}

impl Dispatch<WlRegistry, ()> for MonitorState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &WlConnection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_data_control_manager_v1" if state.ext_mgr.is_none() => {
                    state.ext_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_data_control_manager_v1" if state.wlr_mgr.is_none() => {
                    state.wlr_mgr = Some(registry.bind(name, version.min(2), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        conn: &WlConnection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.ext_offers.insert(id.id(), (id, Vec::new()));
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                let selected_id = id.as_ref().map(Proxy::id);
                let mut selected = None;
                for (oid, (offer, mimes)) in state.ext_offers.drain() {
                    if Some(oid) == selected_id {
                        selected = Some((offer, mimes));
                    } else {
                        offer.destroy();
                    }
                }
                if let Some((offer, mimes)) = selected {
                    state.pending_persist_at = None;
                    if is_sensitive_offer(&mimes) {
                        state.last_was_sensitive = true;
                        if let Ok(mut slot) = state.last_captured.lock() {
                            *slot = None;
                        }
                    } else {
                        state.last_was_sensitive = false;
                        if let Some((kind, mime)) = pick_capture_mime(&mimes)
                            && let Ok((rd, wr)) = pipe2(OFlag::O_CLOEXEC)
                        {
                            offer.receive(mime.clone(), wr.as_fd());
                            drop(wr);
                            let _ = conn.flush();
                            state.spawn_reader(kind, mime, rd);
                        }
                    }
                    offer.destroy();
                } else {
                    state.schedule_persist_after_owner_exit();
                }
            }
            ext_data_control_device_v1::Event::Finished => {
                for (_, (offer, _)) in state.ext_offers.drain() {
                    offer.destroy();
                }
                if state.ext_dev.as_ref() == Some(device) {
                    device.destroy();
                    state.ext_dev = None;
                }
            }
            _ => {}
        }
    }

    event_created_child!(MonitorState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.ext_offers.get_mut(&offer.id())
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some(ActiveSource::Ext(active, payload)) = &state.active_source
                    && active == source
                {
                    serve_send(payload, &mime_type, fd);
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                if matches!(&state.active_source, Some(ActiveSource::Ext(active, _)) if active == source) {
                    state.active_source = None;
                    state.own_digest = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        device: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        (): &(),
        conn: &WlConnection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.wlr_offers.insert(id.id(), (id, Vec::new()));
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                let selected_id = id.as_ref().map(Proxy::id);
                let mut selected = None;
                for (oid, (offer, mimes)) in state.wlr_offers.drain() {
                    if Some(oid) == selected_id {
                        selected = Some((offer, mimes));
                    } else {
                        offer.destroy();
                    }
                }
                if let Some((offer, mimes)) = selected {
                    state.pending_persist_at = None;
                    if is_sensitive_offer(&mimes) {
                        state.last_was_sensitive = true;
                        if let Ok(mut slot) = state.last_captured.lock() {
                            *slot = None;
                        }
                    } else {
                        state.last_was_sensitive = false;
                        if let Some((kind, mime)) = pick_capture_mime(&mimes)
                            && let Ok((rd, wr)) = pipe2(OFlag::O_CLOEXEC)
                        {
                            offer.receive(mime.clone(), wr.as_fd());
                            drop(wr);
                            let _ = conn.flush();
                            state.spawn_reader(kind, mime, rd);
                        }
                    }
                    offer.destroy();
                } else {
                    state.schedule_persist_after_owner_exit();
                }
            }
            zwlr_data_control_device_v1::Event::Finished => {
                for (_, (offer, _)) in state.wlr_offers.drain() {
                    offer.destroy();
                }
                if state.wlr_dev.as_ref() == Some(device) {
                    device.destroy();
                    state.wlr_dev = None;
                }
            }
            _ => {}
        }
    }

    event_created_child!(MonitorState, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.wlr_offers.get_mut(&offer.id())
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for MonitorState {
    fn event(
        state: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some(ActiveSource::Wlr(active, payload)) = &state.active_source
                    && active == source
                {
                    serve_send(payload, &mime_type, fd);
                }
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                if matches!(&state.active_source, Some(ActiveSource::Wlr(active, _)) if active == source) {
                    state.active_source = None;
                    state.own_digest = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for MonitorState {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as Proxy>::Event,
                (): &(),
                _: &WlConnection,
                _: &QueueHandle<Self>,
            ) {}
        }
    )*};
}

ignore_events!(WlSeat, ExtDataControlManagerV1, ZwlrDataControlManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        out.extend_from_slice(&13_u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out
    }

    #[test]
    fn sensitive_password_manager_offers_are_ignored() {
        assert!(is_sensitive_offer(&["text/plain;charset=utf-8".to_owned(), "x-kde-passwordManagerHint".to_owned(),]));
        assert!(
            pick_capture_mime(&["text/plain;charset=utf-8".to_owned(), "x-kde-passwordManagerHint".to_owned(),])
                .is_none()
        );
        assert!(pick_capture_mime(&["UTF8_STRING".to_owned(), "application/x-keepass".to_owned(),]).is_none());
        assert_eq!(
            pick_capture_mime(&["text/html".to_owned(), "text/plain;charset=utf-8".to_owned()]),
            Some((ClipKind::Text, "text/plain;charset=utf-8".to_owned()))
        );
        assert_eq!(pick_capture_mime(&["image/png".to_owned()]), Some((ClipKind::Image, "image/png".to_owned())));
    }

    #[test]
    fn store_deduplicates_orders_pins_and_prunes_unpinned_only() {
        let store = ClipboardStore::open_in_memory(2).unwrap();
        let a = store.record_text("first clip", "text/plain;charset=utf-8", 100).unwrap().unwrap();
        let b = store.record_text("second clip", "text/plain;charset=utf-8", 200).unwrap().unwrap();
        assert_eq!(store.toggle_pin(a).unwrap(), Some(true));
        // Recording a third & fourth unpinned clip evicts `b` (oldest unpinned) while keeping pinned `a`.
        let c = store.record_text("third clip", "text/plain;charset=utf-8", 300).unwrap().unwrap();
        let d = store.record_text("fourth clip", "text/plain;charset=utf-8", 400).unwrap().unwrap();
        // Re-copying `c` deduplicates instead of creating a duplicate row and bumps it above `d`.
        let c_dup = store.record_text("third clip", "text/plain;charset=utf-8", 500).unwrap().unwrap();
        assert_eq!(c_dup, c);

        let items = store.list("", 20).unwrap();
        let ids: Vec<i64> = items.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![a, c, d], "pinned first, then newest unpinned; `b` evicted");
        assert!(!ids.contains(&b));

        // Search filters case-insensitively.
        let found = store.list("FOURTH", 20).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, d);

        // clear_unpinned leaves pinned entries intact.
        assert_eq!(store.clear_unpinned().unwrap(), 2);
        let remaining = store.list("", 20).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, a);
    }

    #[test]
    fn store_records_images_and_enforces_0600_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let db = default_db_path(dir.path());
        let store = ClipboardStore::open(&db).unwrap();
        let mode = fs::metadata(&db).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "clipboard sqlite must be owner-only 0600");

        let img = tiny_png(640, 480);
        let id = store.record_image(&img, "image/png", 1000).unwrap().unwrap();
        let entries = store.list("", 10).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, ClipKind::Image);
        assert_eq!(entries[0].image_size, Some((640, 480)));
        assert_eq!(entries[0].preview, "Image 640×480");
        assert_eq!(
            store.get_payload(id, None).unwrap(),
            Some(ClipPayload::Image { mime: "image/png".to_owned(), bytes: img })
        );
        // Rejects non-PNG garbage and whitespace-only text.
        assert!(store.record_image(b"not a png", "image/png", 1100).unwrap().is_none());
        assert!(store.record_text("   \n\t  ", "text/plain", 1200).unwrap().is_none());
    }

    #[test]
    fn sha256_matches_standard_fips_vector() {
        assert_eq!(sha256_hex(b"", b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
