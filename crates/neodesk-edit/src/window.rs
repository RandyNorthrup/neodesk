// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass tabbed Text & Codepad Editor window (`neodesk-edit`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::app_theme;
use neodesk_core::config;
use neodesk_core::question;
use neodesk_core::responsive::WidthTier;
use neodesk_core::theme::render::neodesk_css::APP_CHROME_CLASS;

use crate::document::{self, Encoding, LineEnding, LoadError, Loaded, Stamp};
use crate::drafts::{Draft, Drafts};
use crate::menubar::{MenuAction, MenuRegistration};
use crate::syntax::{self, Language, TokenKind};

const DEFAULT_WIDTH: i32 = 960;
const DEFAULT_HEIGHT: i32 = 660;
const DEFAULT_FONT_PT: i32 = 11;
const MIN_FONT_PT: i32 = 8;
const MAX_FONT_PT: i32 = 24;
const MAX_HIGHLIGHT_BYTES: usize = 256 * 1024;
/// The folder for unsaved text in NeoDesk's state folder.
const DRAFTS_DIR_NAME: &str = "text-editor";
/// Unsaved text is kept this long after a change...
const DRAFT_DELAY: Duration = Duration::from_secs(1);
/// ... or later if it is so long that keeping it takes more than this part of the time.
const DRAFT_SHARE: u32 = 20;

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
  background: none;
  box-shadow: none;
}
window.neodesk-edit notebook tab:hover:not(:checked) {
  background: rgba(183, 110, 121, 0.14);
  color: #f0d4cf;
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
    app_theme::install(display, CSS, &config::Config::default().appearance.theme, "neodesk-edit");
}

struct TabDoc {
    scroller: gtk::ScrolledWindow,
    view: gtk::TextView,
    buffer: gtk::TextBuffer,
    tab_label: gtk::Label,
    path: RefCell<Option<PathBuf>>,
    lang: Cell<Language>,
    encoding: Cell<Encoding>,
    line_ending: Cell<LineEnding>,
    /// The file as it was last read or written.
    stamp: Cell<Option<Stamp>>,
    /// Where its unsaved text is kept.
    draft: RefCell<Option<PathBuf>>,
    keeping: RefCell<Option<glib::SourceId>>,
    /// How long keeping it took the last time.
    keeping_took: Cell<Duration>,
}

impl TabDoc {
    fn text(&self) -> glib::GString {
        self.buffer.text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
    }

    /// Whether there is anything to lose: an unsaved change, other than in a new document that is empty again.
    fn is_unsaved(&self) -> bool {
        self.buffer.is_modified() && (self.path.borrow().is_some() || self.buffer.char_count() > 0)
    }

    fn name(&self) -> String {
        file_label(self.path.borrow().as_deref())
    }
}

/// What to do once a document is saved.
type Then = Box<dyn FnOnce(&Rc<EditorWindow>)>;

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
    drafts: Option<Drafts>,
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
            drafts: neodesk_core::paths::resolve().ok().map(|dirs| Drafts::new(dirs.state_dir().join(DRAFTS_DIR_NAME))),
        });
        this.apply_font();
        this.wire(&new_btn, &open_btn, &save_btn, &find_btn, &find_next_btn, &replace_btn, &replace_all_btn);
        this.wire_responsive(&status_bar, &find_bar, &save_lbl);
        this.register_menubar(&find_btn);

        this.window.present();
        for (file, draft) in this.drafts.as_ref().map_or_default(Drafts::left_over) {
            this.restore(file, draft);
        }
        for path in initial_files {
            this.open_file(path);
        }
        if this.tabs.borrow().is_empty() {
            this.new_document();
        }
        this
    }

    /// Bring the window to the front.
    pub fn present(&self) {
        self.window.present();
    }

    /// Close the window. Unsaved text is kept for the next time.
    pub fn close(&self) {
        self.window.close();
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
        match document::load(&abs) {
            Ok(loaded) => {
                let blank = self.current_tab().filter(|tab| tab.path.borrow().is_none() && !tab.is_unsaved());
                self.add_tab(Some(&abs), &loaded);
                if let Some(blank) = blank {
                    self.remove_tab(&blank);
                }
            }
            Err(err) => {
                if self.tabs.borrow().is_empty() {
                    self.new_document();
                }
                let reason = match err {
                    LoadError::NotText => {
                        "It is not a text file. Open it from File Explorer to use the app that it belongs to."
                            .to_owned()
                    }
                    LoadError::Io(err) => config::strerror(&err),
                };
                let title = format!("Cannot open \u{201c}{}\u{201d}", file_label(Some(&abs)));
                question::ask(&self.window, &title, &reason, &["_OK"], |_| {});
            }
        }
    }

    fn new_document(self: &Rc<Self>) {
        let empty = Loaded { text: String::new(), encoding: Encoding::NEW, line_ending: LineEnding::Lf, stamp: None };
        self.add_tab(None, &empty);
    }

    /// Go on with unsaved text from the last time.
    fn restore(self: &Rc<Self>, file: PathBuf, draft: Draft) {
        let Draft { path, text, encoding, line_ending, stamp, cursor } = draft;
        let path = path.map(PathBuf::from);
        let doc = self.add_tab(path.as_deref(), &Loaded { text, encoding, line_ending, stamp });
        doc.draft.replace(Some(file));
        doc.buffer.place_cursor(&doc.buffer.iter_at_offset(cursor));
        doc.buffer.set_modified(true);
        let view = doc.view.clone();
        glib::idle_add_local_once(move || {
            view.scroll_to_mark(&view.buffer().get_insert(), 0.2, false, 0.0, 0.0);
        });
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
                this.new_document();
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
                this.status_msg.set_text(""); // it was about the other document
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
            let lost = keep.tabs.borrow().iter().find(|doc| !keep.keep(doc)).cloned();
            if let Some(doc) = lost {
                keep.ask_then_close(&doc, Box::new(|this| this.close()));
                return glib::Propagation::Stop;
            }
            keep.menu_reg.borrow_mut().take();
            keep.tabs.borrow_mut().clear();
            glib::Propagation::Proceed
        });
    }

    /// Keep the unsaved text of `doc` for the next time (`false`: it could not be written).
    fn keep(&self, doc: &TabDoc) -> bool {
        if let Some(waiting) = doc.keeping.take() {
            waiting.remove();
        }
        if !doc.is_unsaved() {
            Self::forget(doc);
            return true;
        }
        let Some(drafts) = &self.drafts else { return false };
        let started = Instant::now();
        let file = doc.draft.borrow_mut().get_or_insert_with(|| drafts.new_file()).clone();
        let draft = Draft {
            path: doc.path.borrow().clone().map(PathBuf::into_os_string),
            text: doc.text().into(),
            encoding: doc.encoding.get(),
            line_ending: doc.line_ending.get(),
            stamp: doc.stamp.get(),
            cursor: doc.buffer.cursor_position(),
        };
        let kept = Drafts::keep(&file, &draft).is_ok();
        doc.keeping_took.set(started.elapsed());
        kept
    }

    fn keep_soon(self: &Rc<Self>, doc: &Rc<TabDoc>) {
        if doc.keeping.borrow().is_some() {
            return;
        }
        let (this, waiting) = (Rc::downgrade(self), Rc::downgrade(doc));
        let delay = DRAFT_DELAY.max(doc.keeping_took.get() * DRAFT_SHARE);
        doc.keeping.replace(Some(glib::timeout_add_local_once(delay, move || {
            if let (Some(this), Some(doc)) = (this.upgrade(), waiting.upgrade()) {
                doc.keeping.replace(None);
                this.keep(&doc);
            }
        })));
    }

    fn forget(doc: &TabDoc) {
        if let Some(waiting) = doc.keeping.take() {
            waiting.remove();
        }
        if let Some(file) = doc.draft.take() {
            Drafts::forget(&file);
        }
    }

    fn register_menubar(self: &Rc<Self>, find_btn: &gtk::ToggleButton) {
        let weak = Rc::downgrade(self);
        let find = find_btn.clone();
        let reg = MenuRegistration::register(Rc::new(move |action| {
            let Some(this) = weak.upgrade() else { return };
            match action {
                MenuAction::NewTab => this.new_document(),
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
                self.new_document();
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

    fn add_tab(self: &Rc<Self>, path: Option<&Path>, loaded: &Loaded) -> Rc<TabDoc> {
        let buffer = gtk::TextBuffer::new(None::<&gtk::TextTagTable>);
        install_syntax_tags(&buffer);

        let lang = Language::from_path(path);
        buffer.set_text(&loaded.text);
        buffer.set_modified(false);
        buffer.place_cursor(&buffer.start_iter());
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
            encoding: Cell::new(loaded.encoding),
            line_ending: Cell::new(loaded.line_ending),
            stamp: Cell::new(loaded.stamp),
            draft: RefCell::new(None),
            keeping: RefCell::new(None),
            keeping_took: Cell::new(Duration::ZERO),
        });

        let w = Rc::downgrade(self);
        let d = Rc::downgrade(&doc);
        buffer.connect_changed(move |buf| {
            if let (Some(this), Some(doc)) = (w.upgrade(), d.upgrade()) {
                apply_highlighting(buf, doc.lang.get());
                this.update_status(&doc);
                this.keep_soon(&doc);
            }
        });
        let w = Rc::downgrade(self);
        let d = Rc::downgrade(&doc);
        buffer.connect_modified_changed(move |buf| {
            if let (Some(this), Some(doc)) = (w.upgrade(), d.upgrade()) {
                doc.tab_label.set_text(&tab_title(doc.path.borrow().as_deref(), buf.is_modified()));
                this.update_status(&doc);
                if !buf.is_modified() {
                    Self::forget(&doc);
                }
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
        let d = Rc::downgrade(&doc);
        close_tab.connect_clicked(move |_| {
            if let (Some(this), Some(doc)) = (w.upgrade(), d.upgrade()) {
                this.close_tab(&doc);
            }
        });

        let page_num = self.notebook.append_page(&scroller, Some(&tab_box));
        self.tabs.borrow_mut().push(Rc::clone(&doc));
        self.notebook.set_current_page(Some(page_num));
        self.update_status(&doc);
        view.grab_focus();
        doc
    }

    fn close_current_tab(self: &Rc<Self>) {
        if let Some(tab) = self.current_tab() {
            self.close_tab(&tab);
        }
    }

    fn close_tab(self: &Rc<Self>, doc: &Rc<TabDoc>) {
        if doc.is_unsaved() {
            self.ask_then_close(doc, Box::new(|_| {}));
        } else {
            self.remove_tab(doc);
        }
    }

    /// Ask what to do with the unsaved text of `doc`, close its tab unless it was canceled, and go on with `then`.
    fn ask_then_close(self: &Rc<Self>, doc: &Rc<TabDoc>, then: Then) {
        const SAVE: usize = 0;
        const DO_NOT_SAVE: usize = 1;

        if let Some(page) = self.notebook.page_num(&doc.scroller) {
            self.notebook.set_current_page(Some(page));
        }
        let title = format!("Do you want to save the changes to \u{201c}{}\u{201d}?", doc.name());
        let (this, closing) = (Rc::clone(self), Rc::clone(doc));
        question::ask(
            &self.window,
            &title,
            "If you don't save them, they will be lost.",
            &["_Save", "Do_n't Save", "_Cancel"],
            move |answer| match answer {
                Some(SAVE) => {
                    let saved = Rc::clone(&closing);
                    this.save(
                        &closing,
                        false,
                        Box::new(move |this| {
                            this.remove_tab(&saved);
                            then(this);
                        }),
                    );
                }
                Some(DO_NOT_SAVE) => {
                    this.remove_tab(&closing);
                    then(&this);
                }
                _ => {}
            },
        );
    }

    fn remove_tab(&self, doc: &Rc<TabDoc>) {
        Self::forget(doc);
        let pos = self.tabs.borrow().iter().position(|t| Rc::ptr_eq(t, doc));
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
        if let Some(doc) = self.current_tab() {
            self.save(&doc, save_as, Box::new(|_| {}));
        }
    }

    /// Save `doc`, to a file that the user chooses if it has none yet or for `save_as`; `then` runs once it is saved.
    fn save(self: &Rc<Self>, doc: &Rc<TabDoc>, save_as: bool, then: Then) {
        let existing = doc.path.borrow().clone();
        if let Some(path) = existing.as_ref()
            && !save_as
        {
            self.save_unless_changed(doc, path, then);
            return;
        }
        let dialog = gtk::FileDialog::builder().title("Save File").modal(true).build();
        match &existing {
            Some(path) => dialog.set_initial_file(Some(&gio::File::for_path(path))),
            None => dialog.set_initial_name(Some("Untitled.txt")),
        }
        let (this, doc) = (Rc::clone(self), Rc::clone(doc));
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                this.write_doc(&doc, &path, then);
            }
        });
    }

    /// Save `doc` to its own file; if another program has changed that file, only when the user wants to.
    fn save_unless_changed(self: &Rc<Self>, doc: &Rc<TabDoc>, path: &Path, then: Then) {
        let now = Stamp::of(path);
        if now.is_none() || now == doc.stamp.get() {
            self.write_doc(doc, path, then);
            return;
        }
        let title = format!("Another program has changed \u{201c}{}\u{201d}", doc.name());
        let (this, doc, path) = (Rc::clone(self), Rc::clone(doc), path.to_path_buf());
        question::ask(
            &self.window,
            &title,
            "If you save it here, the changes made by the other program will be lost.",
            &["_Save", "_Cancel"],
            move |answer| {
                if answer == Some(0) {
                    this.write_doc(&doc, &path, then);
                }
            },
        );
    }

    fn write_doc(self: &Rc<Self>, doc: &Rc<TabDoc>, path: &Path, then: Then) {
        let text = doc.text();
        let (encoding, bytes) = document::encode(&text, doc.encoding.get(), doc.line_ending.get()).map_or_else(
            || (Encoding::NEW, document::encode(&text, Encoding::NEW, doc.line_ending.get()).unwrap_or_default()),
            |bytes| (doc.encoding.get(), bytes),
        );
        match document::save(path, &bytes) {
            Ok(stamp) => {
                let lang = Language::from_path(Some(path));
                doc.path.replace(Some(path.to_path_buf()));
                doc.lang.set(lang);
                doc.stamp.set(stamp);
                doc.tab_label.set_text(&tab_title(Some(path), false));
                apply_highlighting(&doc.buffer, lang);
                doc.buffer.set_modified(false);
                let before = doc.encoding.replace(encoding);
                self.update_status(doc);
                self.status_msg.set_text(&if before == encoding {
                    format!("Saved {}", doc.name())
                } else {
                    format!("Saved {} as UTF-8: {} does not have all of its characters", doc.name(), before.label())
                });
                then(self);
            }
            Err(err) => {
                let title = format!("Cannot save \u{201c}{}\u{201d}", file_label(Some(path)));
                let (this, doc) = (Rc::clone(self), Rc::clone(doc));
                question::ask(
                    &self.window,
                    &title,
                    &config::strerror(&err),
                    &["Save _As\u{2026}", "_Cancel"],
                    move |answer| {
                        if answer == Some(0) {
                            this.save(&doc, true, then);
                        }
                    },
                );
            }
        }
    }

    fn find_next(&self) {
        let Some(doc) = self.current_tab() else { return };
        let needle = self.find_entry.text();
        if needle.is_empty() {
            return;
        }
        // After the hit that is selected, or from the cursor
        let from = doc
            .buffer
            .selection_bounds()
            .map_or_else(|| doc.buffer.iter_at_offset(doc.buffer.cursor_position()), |(_, end)| end);
        let found = search(&from, needle.as_str()).or_else(|| search(&doc.buffer.start_iter(), needle.as_str()));
        if let Some((mut start, end)) = found {
            doc.buffer.select_range(&end, &start); // the cursor goes behind the match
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
            && search(&s, needle.as_str()).is_some_and(|hit| hit == (s, e))
        {
            doc.buffer.begin_user_action();
            doc.buffer.delete(&mut s, &mut e);
            doc.buffer.insert(&mut s, replacement.as_str());
            doc.buffer.end_user_action();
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
        self.status_msg.set_text(&match replace_everywhere(&doc.buffer, needle.as_str(), replacement.as_str()) {
            0 => "No match found".to_owned(),
            1 => "Replaced 1 match".to_owned(),
            count => format!("Replaced {count} matches"),
        });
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
        self.status_lang.set_text(&format!(
            "{}  \u{00b7}  {}  \u{00b7}  {}",
            doc.lang.get().label(),
            doc.encoding.get().label(),
            doc.line_ending.get().label()
        ));
        let title = tab_title(doc.path.borrow().as_deref(), doc.buffer.is_modified());
        let full_title = format!("{title} \u{2014} Text Editor");
        self.header_title.set_text(&full_title);
        self.window.set_title(Some(&full_title));
    }
}

fn file_label(path: Option<&Path>) -> String {
    path.and_then(Path::file_name).map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn tab_title(path: Option<&Path>, unsaved: bool) -> String {
    let base = file_label(path);
    if unsaved { format!("\u{25cf} {base}") } else { base }
}

/// The next `needle` from `from` on, in upper or lower case.
fn search(from: &gtk::TextIter, needle: &str) -> Option<(gtk::TextIter, gtk::TextIter)> {
    from.forward_search(needle, gtk::TextSearchFlags::CASE_INSENSITIVE, None)
}

/// Replace every `needle` that [`search`] finds, as one step to undo. Returns how many there were.
fn replace_everywhere(buffer: &gtk::TextBuffer, needle: &str, replacement: &str) -> usize {
    let mut hits = Vec::new();
    let mut from = buffer.start_iter();
    while let Some((start, end)) = search(&from, needle) {
        hits.push((start.offset(), end.offset()));
        from = end;
    }
    let (Some(&(first, _)), Some(&(_, last))) = (hits.first(), hits.last()) else { return 0 };
    // One change from the first to the last: each change colors the whole text again
    let mut replaced = String::new();
    let mut at = first;
    for &(start, end) in &hits {
        replaced.push_str(&buffer.text(&buffer.iter_at_offset(at), &buffer.iter_at_offset(start), true));
        replaced.push_str(replacement);
        at = end;
    }
    buffer.begin_user_action();
    let (mut start, mut end) = (buffer.iter_at_offset(first), buffer.iter_at_offset(last));
    buffer.delete(&mut start, &mut end);
    buffer.insert(&mut start, &replaced);
    buffer.end_user_action();
    hits.len()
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
    let msg =
        gtk::Label::builder().hexpand(true).xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
    let lang =
        gtk::Label::builder().halign(gtk::Align::End).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
    bar.append(&pos);
    bar.append(&msg);
    bar.append(&lang);
    (bar, pos, lang, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_marks_what_is_not_saved() {
        assert_eq!(tab_title(Some(Path::new("/home/me/a.txt")), true), "\u{25cf} a.txt");
        assert_eq!(tab_title(Some(Path::new("/home/me/a.txt")), false), "a.txt");
        assert_eq!(tab_title(None, false), "Untitled");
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
