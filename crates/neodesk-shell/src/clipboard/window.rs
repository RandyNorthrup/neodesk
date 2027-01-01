// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass Clipboard History overlay (`neodesk clipboard`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use futures_util::StreamExt as _;
use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_core::paths::XdgDirs;
use neodesk_services::clipboard::{ClipEntry, ClipKind, ClipboardService, default_db_path, now_millis};

use crate::ui::overlay::close_on_switching;
use crate::ui::{layer, style};

const NAMESPACE: &str = "neodesk-clipboard";
const TITLE: &str = "Clipboard History";
const PANEL_WIDTH: i32 = 460;
const PANEL_HEIGHT: i32 = 520;
const LIST_LIMIT: usize = 120;
const THUMB_WIDTH: i32 = 52;
const THUMB_HEIGHT: i32 = 36;

const CSS: &str = "
.neodesk-clipboard-panel {
  min-width: 440px;
  padding: 18px 20px 16px 20px;
}
.neodesk-clipboard-header {
  margin-bottom: 10px;
}
.neodesk-clipboard-title {
  font-size: 15px;
  font-weight: 700;
}
.neodesk-clipboard-count {
  font-size: 12px;
  opacity: 0.72;
}
.neodesk-clipboard-search {
  border-radius: 12px;
  padding: 6px 10px;
  margin-bottom: 10px;
}
.neodesk-clipboard-list {
  background: transparent;
}
.neodesk-clipboard-list row {
  border-radius: 12px;
  padding: 8px 10px;
  margin: 2px 0;
  background: rgba(255, 255, 255, 0.03);
}
.neodesk-clipboard-list row:hover {
  background: rgba(255, 255, 255, 0.08);
}
.neodesk-clipboard-list row:selected {
  background: rgba(255, 255, 255, 0.14);
}
.neodesk-clipboard-preview {
  font-size: 13px;
}
.neodesk-clipboard-meta {
  font-size: 11px;
  opacity: 0.68;
}
.neodesk-clipboard-thumb {
  border-radius: 6px;
}
.neodesk-glass .neodesk-clipboard-action {
  min-width: 28px;
  min-height: 28px;
  padding: 4px;
  border-radius: 8px;
  background: transparent;
  border: none;
}
.neodesk-glass .neodesk-clipboard-action:hover {
  background: rgba(255, 255, 255, 0.12);
}
.neodesk-glass .neodesk-clipboard-pinned {
  color: @accent_color;
}
.neodesk-clipboard-empty {
  opacity: 0.65;
  padding: 48px 16px;
  font-size: 13px;
}
";

use super::typer::ClipboardTyper;

struct Inner {
    service: ClipboardService,
    typer: ClipboardTyper,
    window: gtk::Window,
    search: gtk::SearchEntry,
    count_label: gtk::Label,
    content_stack: gtk::Stack,
    list: gtk::ListBox,
    empty_label: gtk::Label,
    entries: RefCell<Vec<ClipEntry>>,
    shown: Cell<bool>,
    shown_target: RefCell<Option<layer::ActiveTarget>>,
    _css: gtk::CssProvider,
}

/// Resident Clipboard History overlay and background Wayland clipboard watcher.
#[derive(Clone)]
pub struct ClipboardOverlay {
    inner: Rc<Inner>,
}

impl ClipboardOverlay {
    /// Start the clipboard store/monitor and construct the hidden frosted-glass overlay.
    ///
    /// # Errors
    /// Returns an error if the SQLite store cannot be opened or secured.
    pub fn start(dirs: &XdgDirs) -> Result<Self, String> {
        let db = default_db_path(&dirs.data_home);
        let (service, mut changed_rx) = ClipboardService::start(&db)?;
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);

        let window = gtk::Window::builder()
            .title(TITLE)
            .default_width(PANEL_WIDTH)
            .default_height(PANEL_HEIGHT)
            .resizable(false)
            .build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &[], &[]);
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .css_classes(["neodesk-glass", "neodesk-sheet", "neodesk-clipboard-panel"])
            .width_request(PANEL_WIDTH)
            .height_request(PANEL_HEIGHT)
            .build();

        let (header, count_label, clear_btn) = build_header();
        panel.append(&header);

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search Clipboard…")
            .hexpand(true)
            .css_classes(["neodesk-clipboard-search"])
            .build();
        search.update_property(&[gtk::accessible::Property::Label("Search Clipboard")]);
        panel.append(&search);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .css_classes(["neodesk-clipboard-list"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label("Clipboard entries")]);

        let empty_label = gtk::Label::builder()
            .label("Nothing copied yet")
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["neodesk-clipboard-empty"])
            .build();

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&list)
            .build();

        let content_stack = gtk::Stack::builder().hexpand(true).vexpand(true).build();
        content_stack.add_named(&scroll, Some("list"));
        content_stack.add_named(&empty_label, Some("empty"));
        content_stack.set_visible_child_name("empty");
        panel.append(&content_stack);

        window.set_child(Some(&panel));

        let overlay = Self {
            inner: Rc::new(Inner {
                service,
                typer: ClipboardTyper::new(),
                window,
                search,
                count_label,
                content_stack,
                list,
                empty_label,
                entries: RefCell::new(Vec::new()),
                shown: Cell::new(false),
                shown_target: RefCell::new(None),
                _css: css,
            }),
        };
        overlay.connect(&clear_btn);

        let weak = Rc::downgrade(&overlay.inner);
        glib::MainContext::default().spawn_local(async move {
            while changed_rx.next().await.is_some() {
                if let Some(inner) = weak.upgrade() {
                    let this = Self { inner };
                    if this.inner.shown.get() {
                        this.refresh();
                    }
                } else {
                    break;
                }
            }
        });

        Ok(overlay)
    }

    /// Toggle visibility of the clipboard overlay (relocating onto the active monitor/workspace if open elsewhere).
    pub fn toggle(&self) {
        if self.inner.shown.get()
            && !layer::should_relocate(self.inner.shown_target.borrow().as_ref(), &layer::active_target())
        {
            self.hide();
        } else {
            self.open();
        }
    }

    /// Open and focus the clipboard overlay with fresh history.
    pub fn open(&self) {
        self.inner.search.set_text("");
        self.refresh();
        layer::place_on_active_target(&self.inner.window, &mut self.inner.shown_target.borrow_mut());
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();
        self.inner.search.grab_focus();
    }

    /// Hide the clipboard overlay.
    pub fn hide(&self) {
        *self.inner.shown_target.borrow_mut() = None;
        self.inner.shown.set(false);
        self.inner.window.set_visible(false);
    }

    /// Underlying overlay window (for latency timing).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Whether the overlay is currently visible.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.shown.get()
    }

    /// Dispatch a warm-socket `clipboard` request (`toggle`, `open`, `close`, `clear`, `clear-all`, `copy`, `list`).
    ///
    /// # Errors
    /// Returns an error if the action is unknown or the clipboard store fails.
    pub fn handle_request(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let action = args.get("action").and_then(serde_json::Value::as_str).unwrap_or("toggle");
        match action {
            "" | "toggle" => {
                self.toggle();
                Ok(serde_json::json!({"open": self.is_open()}))
            }
            "open" => {
                self.open();
                Ok(serde_json::json!({"open": true}))
            }
            "close" => {
                self.hide();
                Ok(serde_json::json!({"open": false}))
            }
            "type" => self.inner.typer.trigger(),
            "stop" => Ok(serde_json::json!({"stopped": self.inner.typer.stop()})),
            "clear" => {
                let removed = self.inner.service.clear(false)?;
                if self.is_open() {
                    self.refresh();
                }
                Ok(serde_json::json!({"cleared": removed, "open": self.is_open()}))
            }
            "clear-all" => {
                let removed = self.inner.service.clear(true)?;
                if self.is_open() {
                    self.refresh();
                }
                Ok(serde_json::json!({"cleared": removed, "open": self.is_open()}))
            }
            "copy" => {
                let text = args.get("text").and_then(serde_json::Value::as_str).unwrap_or("");
                let id = self.inner.service.copy_text(text)?;
                if self.is_open() {
                    self.refresh();
                }
                Ok(serde_json::json!({"id": id, "open": self.is_open()}))
            }
            "list" => {
                let query = args.get("query").and_then(serde_json::Value::as_str).unwrap_or("");
                let entries = self.inner.service.list(query, LIST_LIMIT)?;
                let rows: Vec<serde_json::Value> = entries
                    .into_iter()
                    .map(|e| {
                        serde_json::json!({
                            "id": e.id,
                            "kind": e.kind.as_str(),
                            "preview": e.preview,
                            "pinned": e.pinned,
                        })
                    })
                    .collect();
                Ok(serde_json::json!({"entries": rows, "open": self.is_open()}))
            }
            other => Err(format!(
                "clipboard: unknown action {} (toggle, open, close, type, stop, clear, clear-all, copy, list)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }

    /// Access the underlying clipboard store/service (for IPC commands).
    #[must_use]
    pub fn service(&self) -> &ClipboardService {
        &self.inner.service
    }

    /// Re-query SQLite and repopulate the visible list if open.
    pub fn refresh(&self) {
        let query = self.inner.search.text().to_string();
        let entries = match self.inner.service.list(&query, LIST_LIMIT) {
            Ok(list) => list,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "clipboard list failed: {err}");
                Vec::new()
            }
        };
        while let Some(child) = self.inner.list.first_child() {
            self.inner.list.remove(&child);
        }
        let now = now_millis();
        self.inner.count_label.set_label(&format_count(entries.len()));
        self.inner.empty_label.set_label(if query.trim().is_empty() {
            "Nothing copied yet"
        } else {
            "No matching clipboard items"
        });
        for entry in &entries {
            let row = self.build_row(entry, now);
            self.inner.list.append(&row);
        }
        if let Some(first) = self.inner.list.row_at_index(0) {
            self.inner.list.select_row(Some(&first));
        }
        self.inner.content_stack.set_visible_child_name(if entries.is_empty() { "empty" } else { "list" });
        self.inner.entries.replace(entries);
    }

    fn build_row(&self, entry: &ClipEntry, now_ms: i64) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        let hbox = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk::Align::Center)
            .build();

        match entry.kind {
            ClipKind::Image => {
                let thumb = make_thumbnail(entry.image_bytes.as_deref());
                hbox.append(&thumb);
            }
            ClipKind::Text => {
                let icon = gtk::Image::builder()
                    .icon_name(if entry.pinned { "view-pin-symbolic" } else { "edit-paste-symbolic" })
                    .pixel_size(18)
                    .build();
                hbox.append(&icon);
            }
        }

        let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let preview = gtk::Label::builder()
            .label(&entry.preview)
            .use_markup(false)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(2)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["neodesk-clipboard-preview"])
            .build();
        let meta = gtk::Label::builder()
            .label(format_meta(entry, now_ms))
            .use_markup(false)
            .xalign(0.0)
            .css_classes(["neodesk-clipboard-meta"])
            .build();
        text_col.append(&preview);
        text_col.append(&meta);
        hbox.append(&text_col);

        let pin_btn = gtk::Button::builder()
            .icon_name("view-pin-symbolic")
            .tooltip_text(if entry.pinned { "Unpin" } else { "Pin" })
            .valign(gtk::Align::Center)
            .css_classes(if entry.pinned {
                vec!["neodesk-clipboard-action", "neodesk-clipboard-pinned"]
            } else {
                vec!["neodesk-clipboard-action"]
            })
            .build();
        pin_btn.update_property(&[gtk::accessible::Property::Label(if entry.pinned {
            "Unpin entry"
        } else {
            "Pin entry"
        })]);

        let del_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Remove")
            .valign(gtk::Align::Center)
            .css_classes(["neodesk-clipboard-action"])
            .build();
        del_btn.update_property(&[gtk::accessible::Property::Label("Delete entry")]);

        let entry_id = entry.id;
        let weak_pin = Rc::downgrade(&self.inner);
        pin_btn.connect_clicked(move |_| {
            Self::with(&weak_pin, |this| {
                if let Err(err) = this.inner.service.toggle_pin(entry_id) {
                    glib::g_warning!("neodesk-shell", "clipboard pin failed: {err}");
                }
                this.refresh();
            });
        });

        let weak_del = Rc::downgrade(&self.inner);
        del_btn.connect_clicked(move |_| {
            Self::with(&weak_del, |this| {
                if let Err(err) = this.inner.service.delete(entry_id) {
                    glib::g_warning!("neodesk-shell", "clipboard delete failed: {err}");
                }
                this.refresh();
            });
        });

        hbox.append(&pin_btn);
        hbox.append(&del_btn);
        row.set_child(Some(&hbox));
        row
    }

    fn connect(&self, clear_btn: &gtk::Button) {
        let weak = Rc::downgrade(&self.inner);
        self.inner.search.connect_search_changed(move |_| {
            Self::with(&weak, Self::refresh);
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.list.connect_row_activated(move |_, row| {
            Self::with(&weak, |this| {
                this.activate_index(row.index());
            });
        });

        let weak = Rc::downgrade(&self.inner);
        clear_btn.connect_clicked(move |btn| {
            let shift = btn
                .display()
                .default_seat()
                .and_then(|seat| seat.keyboard())
                .is_some_and(|kb| kb.modifier_state().contains(gtk::gdk::ModifierType::SHIFT_MASK));
            Self::with(&weak, |this| {
                if let Err(err) = this.inner.service.clear(shift) {
                    glib::g_warning!("neodesk-shell", "clipboard clear failed: {err}");
                }
                this.refresh();
            });
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let this = Self { inner };
            match key {
                gtk::gdk::Key::Escape => {
                    this.hide();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Down => {
                    this.move_selection(1);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Up => {
                    this.move_selection(-1);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    let idx = this.inner.list.selected_row().map_or(0, |r| r.index());
                    this.activate_index(idx);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::p | gtk::gdk::Key::P if mods.contains(gtk::gdk::ModifierType::CONTROL_MASK) => {
                    if let Some(id) = this.selected_entry_id() {
                        let _ = this.inner.service.toggle_pin(id);
                        this.refresh();
                    }
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Delete if !this.inner.search.has_focus() || this.inner.search.text().is_empty() => {
                    if let Some(id) = this.selected_entry_id() {
                        let _ = this.inner.service.delete(id);
                        this.refresh();
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.inner.window.add_controller(keys);

        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::hide);
            glib::Propagation::Stop
        });
        close_on_switching(&self.inner.window);
    }

    fn selected_entry_id(&self) -> Option<i64> {
        let idx = usize::try_from(self.inner.list.selected_row()?.index()).ok()?;
        self.inner.entries.borrow().get(idx).map(|e| e.id)
    }

    fn move_selection(&self, delta: i32) {
        let len = i32::try_from(self.inner.entries.borrow().len()).unwrap_or(0);
        if len == 0 {
            return;
        }
        let current = self.inner.list.selected_row().map_or(0, |r| r.index());
        let next = (current + delta).clamp(0, len - 1);
        if let Some(row) = self.inner.list.row_at_index(next) {
            self.inner.list.select_row(Some(&row));
            row.grab_focus();
            self.inner.search.grab_focus();
        }
    }

    fn activate_index(&self, index: i32) {
        let Ok(idx) = usize::try_from(index) else { return };
        let id = self.inner.entries.borrow().get(idx).map(|e| e.id);
        let Some(id) = id else { return };
        if let Err(err) = self.inner.service.select(id) {
            glib::g_warning!("neodesk-shell", "clipboard select failed: {err}");
        }
        self.hide();
    }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self { inner });
        }
    }
}

fn build_header() -> (gtk::Box, gtk::Label, gtk::Button) {
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["neodesk-clipboard-header"])
        .build();
    let title_label = gtk::Label::builder().label(TITLE).xalign(0.0).css_classes(["neodesk-clipboard-title"]).build();
    let count_label =
        gtk::Label::builder().label("").xalign(0.0).hexpand(true).css_classes(["neodesk-clipboard-count"]).build();
    let clear_btn = gtk::Button::builder()
        .label("Clear")
        .tooltip_text("Clear Unpinned Clipboard History (Shift+Click Clears Pinned)")
        .css_classes(["neodesk-chip"])
        .build();
    clear_btn.update_property(&[gtk::accessible::Property::Label("Clear Clipboard History")]);
    header.append(&title_label);
    header.append(&count_label);
    header.append(&clear_btn);
    (header, count_label, clear_btn)
}

fn make_thumbnail(bytes: Option<&[u8]>) -> gtk::Widget {
    if let Some(raw) = bytes
        && let Ok(texture) = gtk::gdk::Texture::from_bytes(&glib::Bytes::from(raw))
    {
        let pic = gtk::Picture::builder()
            .paintable(&texture)
            .content_fit(gtk::ContentFit::Cover)
            .width_request(THUMB_WIDTH)
            .height_request(THUMB_HEIGHT)
            .css_classes(["neodesk-clipboard-thumb"])
            .build();
        return pic.upcast();
    }
    gtk::Image::builder()
        .icon_name("image-x-generic-symbolic")
        .pixel_size(24)
        .width_request(THUMB_WIDTH)
        .height_request(THUMB_HEIGHT)
        .build()
        .upcast()
}

fn format_count(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 item".to_owned(),
        other => format!("{other} items"),
    }
}

fn format_meta(entry: &ClipEntry, now_ms: i64) -> String {
    let age = relative_age(now_ms.saturating_sub(entry.used_at));
    let kind_info = match entry.kind {
        ClipKind::Text => format!("Text · {} B", entry.byte_len),
        ClipKind::Image => match entry.image_size {
            Some((w, h)) => format!("PNG · {w}×{h}"),
            None => format!("PNG · {} B", entry.byte_len),
        },
    };
    if entry.pinned { format!("Pinned · {kind_info} · {age}") } else { format!("{kind_info} · {age}") }
}

/// Human-friendly relative timestamp for clipboard items.
#[must_use]
pub fn relative_age(elapsed_ms: i64) -> String {
    let secs = elapsed_ms.max(0) / 1000;
    if secs < 45 {
        "Just now".to_owned()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_age_formats_clean_buckets() {
        assert_eq!(relative_age(0), "Just now");
        assert_eq!(relative_age(44_000), "Just now");
        assert_eq!(relative_age(120_000), "2m ago");
        assert_eq!(relative_age(7_200_000), "2h ago");
        assert_eq!(relative_age(172_800_000), "2d ago");
    }
}
