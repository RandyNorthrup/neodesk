// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Spacebar **Quick Look** frosted-glass preview overlay for File Explorer.
//!
//! Pressing `Space` on any selected item opens an instant preview card inside the File Explorer window:
//! - Images (PNG, JPEG, WebP, GIF, BMP, SVG, AVIF, TIFF) rendered crisp with dimensions & size.
//! - Text, code, Markdown, JSON, TOML, and config files rendered in a scrollable monospaced plain-text preview
//!   (capped at 128 KiB so large logs stay instantaneous).
//! - Folders and binary files rendered as a rich metadata summary card.
//!
//! `Up`/`Down`/`Left`/`Right` steps through adjacent files; `Return` opens the item; `Space`/`Escape` or clicking
//! the scrim dismisses immediately.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, pango};

use neodesk_explorer_core::size;

use crate::display;

/// Maximum text bytes read into the Quick Look preview buffer (128 KiB).
pub const MAX_TEXT_BYTES: usize = 128 * 1024;
const SNIFF_BYTES: usize = 4096;
const IMAGE_MAX_WIDTH: i32 = 760;
const IMAGE_MAX_HEIGHT: i32 = 460;

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "avif", "tif", "tiff", "ico"];
const TEXT_EXTS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "rs",
    "py",
    "js",
    "ts",
    "tsx",
    "jsx",
    "json",
    "toml",
    "yaml",
    "yml",
    "xml",
    "html",
    "htm",
    "css",
    "scss",
    "sh",
    "bash",
    "zsh",
    "fish",
    "lua",
    "c",
    "h",
    "cpp",
    "hpp",
    "cc",
    "go",
    "java",
    "kt",
    "rb",
    "php",
    "sql",
    "conf",
    "ini",
    "cfg",
    "log",
    "csv",
    "tsv",
    "env",
    "gitignore",
    "desktop",
    "service",
    "timer",
    "nix",
    "zig",
    "vue",
    "svelte",
];
const TEXT_NAMES: &[&str] = &["makefile", "dockerfile", "pkgbuild", "license", "readme", "changelog", "justfile"];

/// Preview mode chosen for a file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// Image rendered via `gdk-pixbuf` / `gtk::Picture`.
    Image,
    /// UTF-8 plain text / source code preview.
    Text,
    /// Directory summary (item count & metadata).
    Directory,
    /// Generic binary or unsupported file metadata summary.
    Binary,
}

/// Determine how Quick Look should preview `path`.
#[must_use]
pub fn classify_preview(path: &Path) -> PreviewKind {
    if path.is_dir() {
        return PreviewKind::Directory;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) {
        if IMAGE_EXTS.contains(&ext.as_str()) {
            return PreviewKind::Image;
        }
        if TEXT_EXTS.contains(&ext.as_str()) {
            return PreviewKind::Text;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_ascii_lowercase)
        && TEXT_NAMES.contains(&name.as_str())
    {
        return PreviewKind::Text;
    }
    // Sniff up to 4 KiB to detect extensionless UTF-8 text files cleanly.
    if let Ok(mut file) = File::open(path) {
        let mut buf = [0_u8; SNIFF_BYTES];
        if let Ok(n) = file.read(&mut buf)
            && n > 0
            && !buf[..n].contains(&0)
            && std::str::from_utf8(&buf[..n]).is_ok()
        {
            return PreviewKind::Text;
        }
    }
    PreviewKind::Binary
}

/// Read up to `max_bytes` of UTF-8 plain text from `path`, returning `(content, was_truncated)`.
///
/// # Errors
/// File could not be opened, read, or is not valid UTF-8 text.
pub fn read_text_preview(path: &Path, max_bytes: usize) -> Result<(String, bool), String> {
    let mut file = File::open(path).map_err(|err| format!("could not open {}: {err}", path.display()))?;
    let mut buf = Vec::new();
    let limit = u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX);
    file.by_ref()
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| format!("could not read {}: {err}", path.display()))?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    if buf.contains(&0) {
        return Err("binary file".to_owned());
    }
    // Trim any trailing incomplete UTF-8 sequence caused by byte truncation.
    while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
        buf.pop();
    }
    let text = String::from_utf8(buf).map_err(|_| "file is not valid UTF-8 text".to_owned())?;
    Ok((text, truncated))
}

/// Callback invoked when the user presses `Return` or clicks **Open** inside Quick Look.
pub type OpenCallback = Rc<dyn Fn(&Path)>;
/// Callback invoked when the user steps with arrow keys (`-1` previous, `+1` next).
pub type StepCallback = Rc<dyn Fn(i32)>;

/// Floating frosted-glass Quick Look overlay mounted inside a File Explorer `Window`.
pub struct QuickLook {
    /// Root overlay widget (hidden when closed so zero pixels change).
    pub root: gtk::Box,
    card: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    body: gtk::Box,
    current_path: RefCell<Option<PathBuf>>,
    on_open: OpenCallback,
    on_step: StepCallback,
}

impl QuickLook {
    /// Create a hidden Quick Look overlay ready to attach to the window's `gtk::Overlay`.
    #[must_use]
    pub fn new(on_open: OpenCallback, on_step: StepCallback) -> Rc<Self> {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .visible(false)
            .build();
        root.add_css_class("explorer-quicklook-scrim");

        let center = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();

        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .width_request(760)
            .height_request(520)
            .build();
        card.add_css_class("explorer-quicklook-card");

        // Header row: filename + metadata + Open + Close buttons
        let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        header.add_css_class("explorer-quicklook-header");
        let titles = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let title = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        title.add_css_class("explorer-quicklook-title");
        let subtitle = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        subtitle.add_css_class("explorer-quicklook-sub");
        titles.append(&title);
        titles.append(&subtitle);
        header.append(&titles);

        let open_btn = gtk::Button::with_label("Open");
        open_btn.add_css_class("explorer-quicklook-btn");
        open_btn.set_tooltip_text(Some("Open with default application (Enter)"));
        let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("explorer-quicklook-close");
        close_btn.set_tooltip_text(Some("Close Quick Look (Space or Esc)"));
        close_btn.update_property(&[gtk::accessible::Property::Label("Close Quick Look")]);
        header.append(&open_btn);
        header.append(&close_btn);
        card.append(&header);

        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).build();
        body.add_css_class("explorer-quicklook-body");
        card.append(&body);

        let hint = gtk::Label::builder()
            .label("Space / Esc to close  ·  ← → to step  ·  Enter to open")
            .halign(gtk::Align::Center)
            .justify(gtk::Justification::Center)
            .wrap(true)
            .build();
        hint.add_css_class("explorer-quicklook-hint");
        card.append(&hint);

        center.append(&card);
        root.append(&center);

        let ql = Rc::new(Self {
            root: root.clone(),
            card: card.clone(),
            title,
            subtitle,
            body,
            current_path: RefCell::new(None),
            on_open,
            on_step,
        });

        let weak = Rc::downgrade(&ql);
        close_btn.connect_clicked(move |_| {
            if let Some(ql) = weak.upgrade() {
                ql.close();
            }
        });

        let weak = Rc::downgrade(&ql);
        open_btn.connect_clicked(move |_| {
            if let Some(ql) = weak.upgrade() {
                ql.open_current();
            }
        });

        // Clicking outside the card dismisses Quick Look.
        let scrim_click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&ql);
        let card_ref = card.clone();
        scrim_click.connect_released(move |_, _, x, y| {
            let Some(ql) = weak.upgrade() else { return };
            let inside = card_ref.compute_bounds(&ql.root).is_some_and(|b| {
                let bx = f64::from(b.x());
                let by = f64::from(b.y());
                x >= bx && x <= bx + f64::from(b.width()) && y >= by && y <= by + f64::from(b.height())
            });
            if !inside {
                ql.close();
            }
        });
        root.add_controller(scrim_click);

        ql
    }

    /// Whether the Quick Look overlay is currently visible.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    /// Hide Quick Look.
    pub fn close(&self) {
        self.root.set_visible(false);
        self.current_path.replace(None);
        clear_box(&self.body);
    }

    /// Handle a key press while Quick Look is visible (`true` = handled).
    pub fn handle_key(&self, key: gdk::Key) -> bool {
        if !self.is_open() {
            return false;
        }
        match key {
            gdk::Key::Escape | gdk::Key::space => {
                self.close();
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.open_current();
                true
            }
            gdk::Key::Left | gdk::Key::Up => {
                (self.on_step)(-1);
                true
            }
            gdk::Key::Right | gdk::Key::Down => {
                (self.on_step)(1);
                true
            }
            _ => false,
        }
    }

    fn open_current(&self) {
        if let Some(path) = self.current_path.borrow().clone() {
            self.close();
            (self.on_open)(&path);
        }
    }

    /// Resize the preview card cleanly so it never clips outside portrait, narrow, or zoomed windows.
    pub fn fit_viewport(&self, avail_w: i32, avail_h: i32) {
        if avail_w <= 0 || avail_h <= 0 {
            return;
        }
        let (w, h) = neodesk_core::responsive::overlay_sheet_size(avail_w, avail_h, 760, 520, 260, 240);
        self.card.set_size_request(w, h);
    }

    /// Show Quick Look for `path`.
    pub fn show(&self, path: &Path) {
        self.fit_viewport(self.root.width(), self.root.height());
        self.current_path.replace(Some(path.to_path_buf()));
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.title.set_label(&name);
        clear_box(&self.body);

        let meta = fs::metadata(path).ok();
        let size_str = meta.as_ref().map_or_else(String::new, |m| {
            if m.is_dir() {
                "Folder".to_owned()
            } else {
                size::size_string(i64::try_from(m.len()).unwrap_or(i64::MAX), display::size_unit())
            }
        });
        let kind = classify_preview(path);

        match kind {
            PreviewKind::Image => self.render_image(path, &size_str),
            PreviewKind::Text => self.render_text(path, &size_str),
            PreviewKind::Directory => self.render_directory(path),
            PreviewKind::Binary => self.render_metadata(path, &size_str, "Binary / file"),
        }
        self.root.set_visible(true);
    }

    fn render_image(&self, path: &Path, size_str: &str) {
        match gdk_pixbuf::Pixbuf::from_file(path) {
            Ok(pixbuf) => {
                let (w, h) = (pixbuf.width(), pixbuf.height());
                let oriented = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
                let scaled = if oriented.width() > IMAGE_MAX_WIDTH || oriented.height() > IMAGE_MAX_HEIGHT {
                    let scale = f64::min(
                        f64::from(IMAGE_MAX_WIDTH) / f64::from(oriented.width().max(1)),
                        f64::from(IMAGE_MAX_HEIGHT) / f64::from(oriented.height().max(1)),
                    );
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "scaled image dimensions are bounded by IMAGE_MAX_WIDTH and IMAGE_MAX_HEIGHT"
                    )]
                    let nw = (f64::from(oriented.width()) * scale).round().max(1.0) as i32;
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "scaled image dimensions are bounded by IMAGE_MAX_WIDTH and IMAGE_MAX_HEIGHT"
                    )]
                    let nh = (f64::from(oriented.height()) * scale).round().max(1.0) as i32;
                    oriented.scale_simple(nw, nh, gdk_pixbuf::InterpType::Bilinear).unwrap_or(oriented)
                } else {
                    oriented
                };
                let Some(bytes) = scaled.pixel_bytes() else {
                    self.render_metadata(path, size_str, "Image (no pixel buffer)");
                    return;
                };
                let texture = gdk::MemoryTexture::new(
                    scaled.width(),
                    scaled.height(),
                    if scaled.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 },
                    &bytes,
                    usize::try_from(scaled.rowstride()).unwrap_or(0),
                );
                let picture = gtk::Picture::for_paintable(&texture);
                picture.set_can_shrink(true);
                picture.set_content_fit(gtk::ContentFit::Contain);
                picture.set_halign(gtk::Align::Center);
                picture.set_valign(gtk::Align::Center);
                picture.set_hexpand(true);
                picture.set_vexpand(true);
                self.body.append(&picture);
                self.subtitle.set_label(&format!("Image  ·  {w} × {h}  ·  {size_str}"));
            }
            Err(_) => self.render_metadata(path, size_str, "Image (could not decode preview)"),
        }
    }

    fn render_text(&self, path: &Path, size_str: &str) {
        match read_text_preview(path, MAX_TEXT_BYTES) {
            Ok((content, truncated)) => {
                let lines = content.lines().count();
                let suffix = if truncated { "  ·  first 128 KiB" } else { "" };
                self.subtitle.set_label(&format!("Text  ·  {lines} lines  ·  {size_str}{suffix}"));
                let view = gtk::TextView::builder()
                    .editable(false)
                    .cursor_visible(false)
                    .monospace(true)
                    .wrap_mode(gtk::WrapMode::WordChar)
                    .top_margin(10)
                    .bottom_margin(10)
                    .left_margin(12)
                    .right_margin(12)
                    .build();
                view.add_css_class("explorer-quicklook-text");
                view.buffer().set_text(&content);
                let scroller = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).child(&view).build();
                self.body.append(&scroller);
            }
            Err(_) => self.render_metadata(path, size_str, "File"),
        }
    }

    fn render_directory(&self, path: &Path) {
        let count = fs::read_dir(path).map_or(0, |entries| entries.flatten().count());
        let summary = format!("{count} item{}", if count == 1 { "" } else { "s" });
        self.render_metadata(path, &summary, "Folder");
    }

    fn render_metadata(&self, path: &Path, size_str: &str, kind_label: &str) {
        self.subtitle.set_label(&format!("{kind_label}  ·  {size_str}"));
        let box_v = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        let icon_name = if path.is_dir() { "folder-symbolic" } else { "text-x-generic-symbolic" };
        let icon = gtk::Image::builder().icon_name(icon_name).pixel_size(64).build();
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let name_lbl = gtk::Label::builder().label(&name).build();
        name_lbl.add_css_class("explorer-quicklook-title");
        let detail = gtk::Label::builder()
            .label(format!("{kind_label}  ·  {size_str}\n{}", path.display()))
            .justify(gtk::Justification::Center)
            .wrap(true)
            .build();
        detail.add_css_class("explorer-quicklook-sub");
        box_v.append(&icon);
        box_v.append(&name_lbl);
        box_v.append(&detail);
        self.body.append(&box_v);
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_preview_distinguishes_images_text_dirs_and_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        assert_eq!(classify_preview(root), PreviewKind::Directory);

        let img = root.join("photo.PNG");
        fs::write(&img, b"\x89PNG\r\n\x1a\n").expect("write png");
        assert_eq!(classify_preview(&img), PreviewKind::Image);

        let rs = root.join("main.rs");
        fs::write(&rs, "fn main() {}\n").expect("write rs");
        assert_eq!(classify_preview(&rs), PreviewKind::Text);

        let no_ext_text = root.join("NOTES");
        fs::write(&no_ext_text, "hello plain text").expect("write notes");
        assert_eq!(classify_preview(&no_ext_text), PreviewKind::Text);

        let bin = root.join("blob.bin");
        fs::write(&bin, [0_u8, 1, 2, 255, 0, 42]).expect("write bin");
        assert_eq!(classify_preview(&bin), PreviewKind::Binary);
    }

    #[test]
    fn read_text_preview_caps_size_cleanly_on_utf8_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("notes.txt");
        let body = "é".repeat(100); // 200 bytes
        fs::write(&path, &body).expect("write");

        let (text, truncated) = read_text_preview(&path, 51).expect("read");
        assert!(truncated);
        assert!(text.len() <= 51);
        assert!(text.chars().all(|c| c == 'é'));

        let (full, trunc_full) = read_text_preview(&path, 1024).expect("read full");
        assert!(!trunc_full);
        assert_eq!(full, body);
    }
}
