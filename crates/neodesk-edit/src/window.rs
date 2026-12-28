// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass tabbed Text & Codepad Editor window (`neodesk-edit`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::responsive::WidthTier;
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::menubar::{MenuAction, MenuRegistration};
use crate::syntax::{self, Language, TokenKind};

const DEFAULT_WIDTH: i32 = 960;
const DEFAULT_HEIGHT: i32 = 660;
const DEFAULT_FONT_PT: i32 = 11;
const MIN_FONT_PT: i32 = 8;
const MAX_FONT_PT: i32 = 24;
const MAX_HIGHLIGHT_BYTES: usize = 256 * 1024;

const CSS: &str = r#"
window.neodesk-edit { background: #120b0d; color: #f0d4cf; }
window.neodesk-edit headerbar button.save-btn {
  background: #b76e79;
  color: #1a0f12;
  font-weight: 700;
  padding: 0 10px;
}
window.neodesk-edit.tier-compact headerbar button.save-btn {
  padding: 0 6px;
  min-width: 24px;
}
window.neodesk-edit headerbar button.save-btn:hover { background: #c98591; color: #1a0f12; }
window.neodesk-edit notebook header {
  background: #180f12;
  border-bottom: 1px solid rgba(183, 110, 121, 0.22);
}
window.neodesk-edit notebook tab {
  padding: 4px 10px;
  color: rgba(224, 191, 184, 0.72);
}
window.neodesk-edit notebook tab:checked {
  color: #f8ebe8;
  border-bottom: 2px solid #b76e79;
}
window.neodesk-edit notebook tab button {
  min-width: 20px;
  min-height: 20px;
  padding: 0;
  border-radius: 5px;
}
textview.editor-view, textview.editor-view text {
  background: #0f090b;
  color: #f2ded9;
  caret-color: #d4949f;
}
.find-bar {
  background: rgba(28, 16, 20, 0.94);
  border-bottom: 1px solid rgba(183, 110, 121, 0.28);
  padding: 6px 12px;
}
window.neodesk-edit.tier-compact .find-bar {
  padding: 6px 8px;
}
.status-bar {
  background: #160d10;
  border-top: 1px solid rgba(183, 110, 121, 0.24);
  padding: 4px 12px;
  font-size: 9pt;
  color: rgba(224, 191, 184, 0.76);
  font-feature-settings: "tnum";
}
"#;

/// Install the unified NeoDesk app chrome and recoloured Text Editor stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    let theme = theme_model::builtin(&theme_name)
        .or_else(|_| theme_model::builtin(&config::Config::default().appearance.theme))
        .ok();
    let scheme = if theme.as_ref().is_some_and(|t| t.bg.luminance() > 0.4) {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
    if let Some(theme) = theme.as_ref() {
        let chrome = gtk::CssProvider::new();
        chrome.load_from_string(&neodesk_css::render_app_chrome(theme));
        gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let styled = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

struct TabDoc {
    scroller: gtk::ScrolledWindow,
    view: gtk::TextView,
    buffer: gtk::TextBuffer,
    tab_label: gtk::Label,
    path: RefCell<Option<PathBuf>>,
    lang: Cell<Language>,
    dirty: Cell<bool>,
}

/// One NeoDesk Text & Codepad Editor window.
pub struct EditorWindow {
    window: gtk::ApplicationWindow,
    header_title: gtk::Label,
    notebook: gtk::Notebook,
    tabs: RefCell<Vec<Rc<TabDoc>>>,
    find_revealer: gtk::Revealer,
    find_entry: gtk::Entry,
    replace_entry: gtk::Entry,
    status_pos: gtk::Label,
    status_lang: gtk::Label,
    status_msg: gtk::Label,
    wrap_toggle: gtk::ToggleButton,
    font_pt: Cell<i32>,
    font_css: gtk::CssProvider,
    menu_reg: RefCell<Option<MenuRegistration>>,
}

impl EditorWindow {
    /// Open the Text Editor window with zero or more initial files.
    #[must_use]
    pub fn open(app: &gtk::Application, initial_files: &[PathBuf]) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Text Editor")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("neodesk-edit");

        let header = gtk::HeaderBar::new();
        let header_title =
            gtk::Label::builder().label("Text Editor").ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        header.set_title_widget(Some(&header_title));
        let new_btn = gtk::Button::builder().icon_name("tab-new-symbolic").tooltip_text("New Tab (Ctrl+T)").build();
        new_btn.update_property(&[gtk::accessible::Property::Label("New Tab")]);
        let open_btn = gtk::Button::builder().icon_name("document-open-symbolic").tooltip_text("Open (Ctrl+O)").build();
        open_btn.update_property(&[gtk::accessible::Property::Label("Open File")]);
        header.pack_start(&new_btn);
        header.pack_start(&open_btn);

        let save_icon = gtk::Image::from_icon_name("document-save-symbolic");
        let save_lbl = gtk::Label::new(Some("Save"));
        let save_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        save_content.append(&save_icon);
        save_content.append(&save_lbl);
        let save_btn =
            gtk::Button::builder().child(&save_content).tooltip_text("Save (Ctrl+S)").css_classes(["save-btn"]).build();
        save_btn.update_property(&[gtk::accessible::Property::Label("Save")]);
        let find_btn = gtk::ToggleButton::builder()
            .icon_name("edit-find-symbolic")
            .tooltip_text("Find & Replace (Ctrl+F)")
            .build();
        find_btn.update_property(&[gtk::accessible::Property::Label("Find and Replace")]);
        let wrap_toggle = gtk::ToggleButton::builder()
            .icon_name("format-justify-left-symbolic")
            .tooltip_text("Word Wrap")
            .active(true)
            .build();
        wrap_toggle.update_property(&[gtk::accessible::Property::Label("Word Wrap")]);
        header.pack_end(&save_btn);
        header.pack_end(&find_btn);
        header.pack_end(&wrap_toggle);
        window.set_titlebar(Some(&header));

        let (find_revealer, find_bar, find_entry, replace_entry, find_next_btn, replace_btn, replace_all_btn) =
            build_find_bar();
        let notebook = gtk::Notebook::builder().scrollable(true).hexpand(true).vexpand(true).build();
        let (status_bar, status_pos, status_lang, status_msg) = build_status_bar();

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&find_revealer);
        root.append(&notebook);
        root.append(&status_bar);
        window.set_child(Some(&root));

        let font_css = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &font_css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
            );
        }

        let this = Rc::new(Self {
            window,
            header_title,
            notebook,
            tabs: RefCell::new(Vec::new()),
            find_revealer,
            find_entry,
            replace_entry,
            status_pos,
            status_lang,
            status_msg,
            wrap_toggle,
            font_pt: Cell::new(DEFAULT_FONT_PT),
            font_css,
            menu_reg: RefCell::new(None),
        });
        this.apply_font();
        this.wire(&new_btn, &open_btn, &save_btn, &find_btn, &find_next_btn, &replace_btn, &replace_all_btn);
        this.wire_responsive(&status_bar, &find_bar, &save_lbl);
        this.register_menubar(&find_btn);

        if initial_files.is_empty() {
            this.add_tab(None);
        } else {
            for path in initial_files {
                this.add_tab(Some(path));
            }
        }
        this.window.present();
        this
    }

    /// Open `path` in a new tab (or focus it if already open).
    pub fn open_file(self: &Rc<Self>, path: &Path) {
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(pos) = self.tabs.borrow().iter().position(|t| t.path.borrow().as_ref() == Some(&abs))
            && let Ok(idx) = u32::try_from(pos)
        {
            self.notebook.set_current_page(Some(idx));
            return;
        }
        self.add_tab(Some(&abs));
    }

    #[allow(clippy::too_many_arguments)] // fixed editor action buttons
    fn wire(
        self: &Rc<Self>,
        new_btn: &gtk::Button,
        open_btn: &gtk::Button,
        save_btn: &gtk::Button,
        find_btn: &gtk::ToggleButton,
        find_next_btn: &gtk::Button,
        replace_btn: &gtk::Button,
        replace_all_btn: &gtk::Button,
    ) {
        let w = Rc::downgrade(self);
        new_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.add_tab(None);
            }
        });
        let w = Rc::downgrade(self);
        open_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.choose_open();
            }
        });
        let w = Rc::downgrade(self);
        save_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.save_current(false);
            }
        });
        let rev = self.find_revealer.clone();
        let entry = self.find_entry.clone();
        find_btn.connect_toggled(move |btn| {
            let show = btn.is_active();
            rev.set_reveal_child(show);
            if show {
                entry.grab_focus();
            }
        });
        let w = Rc::downgrade(self);
        find_next_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.find_next();
            }
        });
        let w = Rc::downgrade(self);
        self.find_entry.connect_activate(move |_| {
            if let Some(this) = w.upgrade() {
                this.find_next();
            }
        });
        let w = Rc::downgrade(self);
        replace_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.replace_current();
            }
        });
        let w = Rc::downgrade(self);
        replace_all_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.replace_all();
            }
        });
        let w = Rc::downgrade(self);
        self.wrap_toggle.connect_toggled(move |btn| {
            if let Some(this) = w.upgrade() {
                let mode = if btn.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None };
                for tab in this.tabs.borrow().iter() {
                    tab.view.set_wrap_mode(mode);
                }
            }
        });
        let w = Rc::downgrade(self);
        self.notebook.connect_switch_page(move |_, _, page_num| {
            if let Some(this) = w.upgrade() {
                this.update_status_for_index(page_num as usize);
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        let find_toggle = find_btn.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(this) = w.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key(key, mods, &find_toggle) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            keep.menu_reg.borrow_mut().take();
            keep.tabs.borrow_mut().clear();
            glib::Propagation::Proceed
        });
    }

    fn register_menubar(self: &Rc<Self>, find_btn: &gtk::ToggleButton) {
        let weak = Rc::downgrade(self);
        let find = find_btn.clone();
        let reg = MenuRegistration::register(Rc::new(move |action| {
            let Some(this) = weak.upgrade() else { return };
            match action {
                MenuAction::NewTab => this.add_tab(None),
                MenuAction::Open => this.choose_open(),
                MenuAction::Save => this.save_current(false),
                MenuAction::SaveAs => this.save_current(true),
                MenuAction::CloseTab => this.close_current_tab(),
                MenuAction::FindReplace => {
                    find.set_active(true);
                    this.find_entry.grab_focus();
                }
                MenuAction::ToggleWrap => this.wrap_toggle.set_active(!this.wrap_toggle.is_active()),
                MenuAction::ZoomIn => {
                    this.font_pt.set((this.font_pt.get() + 1).min(MAX_FONT_PT));
                    this.apply_font();
                }
                MenuAction::ZoomOut => {
                    this.font_pt.set((this.font_pt.get() - 1).max(MIN_FONT_PT));
                    this.apply_font();
                }
                MenuAction::ZoomReset => {
                    this.font_pt.set(DEFAULT_FONT_PT);
                    this.apply_font();
                }
            }
        }));
        self.menu_reg.replace(reg);
    }

    fn wire_responsive(&self, status_bar: &gtk::Box, find_bar: &gtk::Box, save_lbl: &gtk::Label) {
        let win_ref = self.window.clone();
        let bar = status_bar.clone();
        let fbar = find_bar.clone();
        let slbl = save_lbl.clone();
        let apply = Rc::new(move |w: i32| {
            let compact = matches!(WidthTier::for_width(w), WidthTier::Compact);
            if compact {
                win_ref.add_css_class("tier-compact");
            } else {
                win_ref.remove_css_class("tier-compact");
            }
            bar.set_spacing(if compact { 6 } else { 18 });
            fbar.set_orientation(if compact { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            slbl.set_visible(w >= 540);
        });
        let apply_realize = Rc::clone(&apply);
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let prev = Cell::new(0_i32);
                let cb = Rc::clone(&apply_realize);
                surface.connect_layout(move |surf, w, _| {
                    let eff_w =
                        surf.display().monitor_at_surface(surf).map_or(w, |mon| w.min(mon.geometry().width().max(320)));
                    if eff_w > 0 && prev.get() != eff_w {
                        prev.set(eff_w);
                        cb(eff_w);
                    }
                });
            }
        });
        self.window.connect_map(move |win| {
            let w_ref = win.clone();
            let cb = Rc::clone(&apply);
            glib::idle_add_local_once(move || {
                let w = w_ref.width();
                if w > 0 {
                    cb(w);
                }
            });
        });
    }

    fn on_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType, find_btn: &gtk::ToggleButton) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        match key {
            gdk::Key::t | gdk::Key::T if ctrl => {
                self.add_tab(None);
                true
            }
            gdk::Key::w | gdk::Key::W if ctrl => {
                self.close_current_tab();
                true
            }
            gdk::Key::o | gdk::Key::O if ctrl => {
                self.choose_open();
                true
            }
            gdk::Key::s | gdk::Key::S if ctrl => {
                self.save_current(shift);
                true
            }
            gdk::Key::f | gdk::Key::F if ctrl => {
                find_btn.set_active(true);
                self.find_entry.grab_focus();
                true
            }
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add if ctrl => {
                self.font_pt.set((self.font_pt.get() + 1).min(MAX_FONT_PT));
                self.apply_font();
                true
            }
            gdk::Key::minus | gdk::Key::KP_Subtract if ctrl => {
                self.font_pt.set((self.font_pt.get() - 1).max(MIN_FONT_PT));
                self.apply_font();
                true
            }
            gdk::Key::Escape if self.find_revealer.reveals_child() => {
                find_btn.set_active(false);
                if let Some(tab) = self.current_tab() {
                    tab.view.grab_focus();
                }
                true
            }
            _ => false,
        }
    }

    fn apply_font(&self) {
        let pt = self.font_pt.get();
        self.font_css
            .load_from_string(&format!("textview.editor-view {{ font-family: monospace; font-size: {pt}pt; }}"));
    }

    fn current_tab(&self) -> Option<Rc<TabDoc>> {
        let idx = usize::try_from(self.notebook.current_page()?).ok()?;
        self.tabs.borrow().get(idx).cloned()
    }

    fn add_tab(self: &Rc<Self>, path: Option<&Path>) {
        let buffer = gtk::TextBuffer::new(None::<&gtk::TextTagTable>);
        install_syntax_tags(&buffer);

        let initial_text = path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let lang = Language::from_path(path);
        buffer.set_text(&initial_text);
        apply_highlighting(&buffer, lang);

        let view = gtk::TextView::builder()
            .buffer(&buffer)
            .monospace(true)
            .left_margin(14)
            .right_margin(14)
            .top_margin(10)
            .bottom_margin(14)
            .wrap_mode(if self.wrap_toggle.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None })
            .css_classes(["editor-view"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label("Document text")]);

        let scroller = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).child(&view).build();
        let tab_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let tab_label = gtk::Label::builder()
            .label(tab_title(path, false))
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(12)
            .max_width_chars(24)
            .build();
        let close_tab = gtk::Button::builder().icon_name("window-close-symbolic").has_frame(false).build();
        close_tab.update_property(&[gtk::accessible::Property::Label("Close Tab")]);
        tab_box.append(&tab_label);
        tab_box.append(&close_tab);

        let doc = Rc::new(TabDoc {
            scroller: scroller.clone(),
            view: view.clone(),
            buffer: buffer.clone(),
            tab_label,
            path: RefCell::new(path.map(Path::to_path_buf)),
            lang: Cell::new(lang),
            dirty: Cell::new(false),
        });

        let w = Rc::downgrade(self);
        let d = Rc::downgrade(&doc);
        buffer.connect_changed(move |buf| {
            if let (Some(this), Some(doc)) = (w.upgrade(), d.upgrade()) {
                doc.dirty.set(true);
                doc.tab_label.set_text(&tab_title(doc.path.borrow().as_deref(), true));
                apply_highlighting(buf, doc.lang.get());
                this.update_status(&doc);
            }
        });
        let w = Rc::downgrade(self);
        let d = Rc::downgrade(&doc);
        buffer.connect_cursor_position_notify(move |_| {
            if let (Some(this), Some(doc)) = (w.upgrade(), d.upgrade()) {
                this.update_status(&doc);
            }
        });

        let w = Rc::downgrade(self);
        let scroller_ref = scroller.clone();
        close_tab.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.close_tab_widget(&scroller_ref);
            }
        });

        let page_num = self.notebook.append_page(&scroller, Some(&tab_box));
        self.tabs.borrow_mut().push(Rc::clone(&doc));
        self.notebook.set_current_page(Some(page_num));
        self.update_status(&doc);
        view.grab_focus();
    }

    fn close_current_tab(&self) {
        if let Some(tab) = self.current_tab() {
            self.close_tab_widget(&tab.scroller);
        }
    }

    fn close_tab_widget(&self, scroller: &gtk::ScrolledWindow) {
        let pos = self.tabs.borrow().iter().position(|t| &t.scroller == scroller);
        if let Some(pos) = pos {
            self.tabs.borrow_mut().remove(pos);
            if let Ok(idx) = u32::try_from(pos) {
                self.notebook.remove_page(Some(idx));
            }
            neodesk_core::memory::settle();
        }
        if self.tabs.borrow().is_empty() {
            self.window.close();
        } else if let Some(cur) = self.current_tab() {
            self.update_status(&cur);
        }
    }

    fn choose_open(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Open Text File").modal(true).build();
        let w = Rc::downgrade(self);
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
                && let Some(this) = w.upgrade()
            {
                this.open_file(&path);
            }
        });
    }

    fn save_current(self: &Rc<Self>, save_as: bool) {
        let Some(doc) = self.current_tab() else { return };
        let existing = doc.path.borrow().clone();
        if let Some(path) = existing
            && !save_as
        {
            self.write_doc(&doc, &path);
            return;
        }
        let dialog = gtk::FileDialog::builder().title("Save File").modal(true).build();
        let w = Rc::downgrade(self);
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
                && let Some(this) = w.upgrade()
            {
                this.write_doc(&doc, &path);
            }
        });
    }

    fn write_doc(&self, doc: &TabDoc, path: &Path) {
        let text = doc.buffer.text(&doc.buffer.start_iter(), &doc.buffer.end_iter(), false);
        match atomic_write_text(path, text.as_str()) {
            Ok(()) => {
                let lang = Language::from_path(Some(path));
                doc.path.replace(Some(path.to_path_buf()));
                doc.lang.set(lang);
                doc.dirty.set(false);
                doc.tab_label.set_text(&tab_title(Some(path), false));
                apply_highlighting(&doc.buffer, lang);
                self.update_status(doc);
                self.status_msg.set_text(&format!(
                    "Saved {}",
                    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                ));
            }
            Err(err) => self.status_msg.set_text(&format!("Save failed: {err}")),
        }
    }

    fn find_next(&self) {
        let Some(doc) = self.current_tab() else { return };
        let needle = self.find_entry.text();
        if needle.is_empty() {
            return;
        }
        let cursor = doc.buffer.iter_at_offset(doc.buffer.cursor_position());
        let found =
            cursor.forward_search(needle.as_str(), gtk::TextSearchFlags::CASE_INSENSITIVE, None).or_else(|| {
                doc.buffer.start_iter().forward_search(needle.as_str(), gtk::TextSearchFlags::CASE_INSENSITIVE, None)
            });
        if let Some((mut start, end)) = found {
            doc.buffer.select_range(&start, &end);
            doc.view.scroll_to_iter(&mut start, 0.2, false, 0.0, 0.0);
            self.status_msg.set_text("");
        } else {
            self.status_msg.set_text("No match found");
        }
    }

    fn replace_current(&self) {
        let Some(doc) = self.current_tab() else { return };
        let needle = self.find_entry.text();
        if needle.is_empty() {
            return;
        }
        let replacement = self.replace_entry.text();
        if let Some((mut s, mut e)) = doc.buffer.selection_bounds()
            && doc.buffer.text(&s, &e, false).eq_ignore_ascii_case(needle.as_str())
        {
            doc.buffer.delete(&mut s, &mut e);
            doc.buffer.insert(&mut s, replacement.as_str());
        }
        self.find_next();
    }

    fn replace_all(&self) {
        let Some(doc) = self.current_tab() else { return };
        let needle = self.find_entry.text();
        if needle.is_empty() {
            return;
        }
        let replacement = self.replace_entry.text();
        let full = doc.buffer.text(&doc.buffer.start_iter(), &doc.buffer.end_iter(), false);
        let count = full.matches(needle.as_str()).count();
        if count > 0 {
            let replaced = full.replace(needle.as_str(), replacement.as_str());
            doc.buffer.set_text(&replaced);
            self.status_msg.set_text(&format!("Replaced {count} occurrence(s)"));
        } else {
            self.status_msg.set_text("No match found");
        }
    }

    fn update_status_for_index(&self, idx: usize) {
        if let Some(doc) = self.tabs.borrow().get(idx).cloned() {
            self.update_status(&doc);
        }
    }

    fn update_status(&self, doc: &TabDoc) {
        let iter = doc.buffer.iter_at_offset(doc.buffer.cursor_position());
        let line = iter.line() + 1;
        let col = iter.line_offset() + 1;
        self.status_pos.set_text(&format!("Ln {line}, Col {col}"));
        self.status_lang.set_text(&format!("{}  \u{00b7}  UTF-8", doc.lang.get().label()));
        let title = tab_title(doc.path.borrow().as_deref(), doc.dirty.get());
        let full_title = format!("{title} \u{2014} Text Editor");
        self.header_title.set_text(&full_title);
        self.window.set_title(Some(&full_title));
    }
}

fn tab_title(path: Option<&Path>, dirty: bool) -> String {
    let base =
        path.and_then(|p| p.file_name()).map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned());
    if dirty { format!("\u{25cf} {base}") } else { base }
}

fn atomic_write_text(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp =
        path.with_extension(format!("{}.neodesk-tmp", path.extension().and_then(|e| e.to_str()).unwrap_or("txt")));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn install_syntax_tags(buffer: &gtk::TextBuffer) {
    let table = buffer.tag_table();
    let add = |name: &str, color: &str, bold: bool, italic: bool| {
        let tag = gtk::TextTag::builder()
            .name(name)
            .foreground(color)
            .weight(if bold { 700 } else { 400 })
            .style(if italic { pango::Style::Italic } else { pango::Style::Normal })
            .build();
        table.add(&tag);
    };
    add(TokenKind::Keyword.tag_name(), "#e58fa0", true, false);
    add(TokenKind::StringLit.tag_name(), "#98d4a8", false, false);
    add(TokenKind::Comment.tag_name(), "#8a7579", false, true);
    add(TokenKind::Number.tag_name(), "#f0be74", false, false);
    add(TokenKind::Heading.tag_name(), "#f3b0bc", true, false);
}

fn apply_highlighting(buffer: &gtk::TextBuffer, lang: Language) {
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    buffer.remove_all_tags(&start, &end);
    if lang == Language::Plain {
        return;
    }
    let text = buffer.text(&start, &end, false);
    if text.len() > MAX_HIGHLIGHT_BYTES {
        return;
    }
    for span in syntax::tokenize(text.as_str(), lang) {
        let s_chars = text[..span.start].chars().count();
        let e_chars = s_chars + text[span.start..span.end].chars().count();
        if let (Ok(si), Ok(ei)) = (i32::try_from(s_chars), i32::try_from(e_chars)) {
            let s_it = buffer.iter_at_offset(si);
            let e_it = buffer.iter_at_offset(ei);
            buffer.apply_tag_by_name(span.kind.tag_name(), &s_it, &e_it);
        }
    }
}

#[allow(clippy::type_complexity)] // fixed tuple of find/replace bar widgets
fn build_find_bar() -> (gtk::Revealer, gtk::Box, gtk::Entry, gtk::Entry, gtk::Button, gtk::Button, gtk::Button) {
    let bar =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).css_classes(["find-bar"]).build();
    let entries = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    entries.set_hexpand(true);
    let find_entry = gtk::Entry::builder().placeholder_text("Find\u{2026}").hexpand(true).width_chars(6).build();
    find_entry.update_property(&[gtk::accessible::Property::Label("Find text")]);
    let replace_entry = gtk::Entry::builder().placeholder_text("Replace\u{2026}").hexpand(true).width_chars(6).build();
    replace_entry.update_property(&[gtk::accessible::Property::Label("Replace text")]);
    entries.append(&find_entry);
    entries.append(&replace_entry);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let next_btn = gtk::Button::with_label("Next");
    let replace_btn = gtk::Button::with_label("Replace");
    let all_btn = gtk::Button::with_label("All");
    actions.append(&next_btn);
    actions.append(&replace_btn);
    actions.append(&all_btn);
    bar.append(&entries);
    bar.append(&actions);
    let rev = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .reveal_child(false)
        .child(&bar)
        .build();
    (rev, bar, find_entry, replace_entry, next_btn, replace_btn, all_btn)
}

fn build_status_bar() -> (gtk::Box, gtk::Label, gtk::Label, gtk::Label) {
    let bar =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(18).css_classes(["status-bar"]).build();
    let pos = gtk::Label::builder().label("Ln 1, Col 1").halign(gtk::Align::Start).build();
    let msg = gtk::Label::builder()
        .hexpand(true)
        .halign(gtk::Align::Center)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .build();
    let lang = gtk::Label::builder()
        .label("Plain Text  \u{00b7}  UTF-8")
        .halign(gtk::Align::End)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .build();
    bar.append(&pos);
    bar.append(&msg);
    bar.append(&lang);
    (bar, pos, lang, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_file_without_leaving_temp_file() {
        let dir = tempfile::tempdir().ok();
        let Some(dir) = dir else { return };
        let path = dir.path().join("note.toml");
        assert!(atomic_write_text(&path, "theme = \"rose-gold\"\n").is_ok());
        assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), Some("theme = \"rose-gold\"\n"));
        assert!(!path.with_extension("toml.neodesk-tmp").exists());
    }

    #[test]
    fn every_icon_button_input_and_modal_dialog_exposes_atspi_accessible_label() {
        let src = include_str!("window.rs");
        for widget_var in [
            "new_btn",
            "open_btn",
            "save_btn",
            "find_btn",
            "wrap_toggle",
            "view",
            "close_tab",
            "find_entry",
            "replace_entry",
        ] {
            let needle = format!("{widget_var}.update_property(&[gtk::accessible::Property::Label(");
            assert!(src.contains(&needle), "neodesk-edit widget '{widget_var}' is missing an AT-SPI accessible label");
        }
        assert!(src.contains("FileDialog::builder().title(\"Open Text File\").modal(true)"));
        assert!(src.contains("FileDialog::builder().title(\"Save File\").modal(true)"));
    }
}
