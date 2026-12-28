// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Apple Notes-style 3-pane frosted-glass GTK 4 window for NeoDesk Notes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::responsive::{self, WidthTier};
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::store::{
    CHECKBOX_CHECKED, DB_FILENAME, Folder, FolderFilter, Note, NoteStore, export_markdown, format_timestamp, stats,
    toggle_checklist_line,
};

const DEFAULT_WIDTH: i32 = 1040;
const DEFAULT_HEIGHT: i32 = 680;
const SIDEBAR_WIDTH: i32 = 210;
const LIST_WIDTH: i32 = 265;
const AUTOSAVE_MS: u64 = 400;

const NOTES_MENU_PATH: &str = "/org/neodesk/Notes/Menu";
const NOTES_APP_ID: &str = "org.neodesk.Notes";
const NOTES_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New Note", shortcut: Some(&["Control", "n"]) },
            MenuEntry::Action { id: 102, label: "Copy as Markdown", shortcut: None },
            MenuEntry::Separator { id: 103 },
            MenuEntry::Action { id: 104, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Search Notes", shortcut: Some(&["Control", "f"]) },
            MenuEntry::Action { id: 202, label: "Pin / Unpin Note", shortcut: None },
            MenuEntry::Separator { id: 203 },
            MenuEntry::Action { id: 204, label: "Move to Trash", shortcut: None },
        ],
    },
    MenuSection {
        id: 30,
        label: "_Format",
        items: &[
            MenuEntry::Action { id: 301, label: "Checklist Item", shortcut: None },
            MenuEntry::Action { id: 302, label: "Heading", shortcut: None },
            MenuEntry::Action { id: 303, label: "Bold", shortcut: None },
            MenuEntry::Action { id: 304, label: "Italic", shortcut: None },
        ],
    },
    MenuSection {
        id: 40,
        label: "_View",
        items: &[MenuEntry::Action { id: 401, label: "Toggle Folders Sidebar", shortcut: None }],
    },
];

const CSS: &str = r#"
window.notes-app { background: #140c0f; color: #f0d4cf; }
.notes-toolbar button {
    background: transparent; color: #e0bfb8; border: 1px solid transparent; border-radius: 8px;
    box-shadow: none; min-height: 28px; min-width: 28px; padding: 2px 8px;
}
.notes-toolbar button:hover {
    background: rgba(224, 191, 184, 0.12); border-color: rgba(224, 191, 184, 0.22);
}
window.notes-app headerbar button.accent-btn, .notes-toolbar button.accent-btn {
    background: #b76e79; color: #1a0f12; font-weight: bold; border-color: #b76e79;
}
window.notes-app headerbar button.accent-btn:hover, .notes-toolbar button.accent-btn:hover {
    background: #c98591; color: #1a0f12;
}
window.notes-app button.pinned-active { background: rgba(183, 110, 121, 0.32); color: #f5e0dc; }
window.notes-app button.danger-btn:hover { background: rgba(232, 115, 124, 0.25); color: #f7c4c8; }

.notes-sidebar { background: rgba(28, 16, 20, 0.92); border-right: 1px solid rgba(183, 110, 121, 0.22); padding: 10px 8px; }
.notes-list-pane { background: rgba(22, 13, 16, 0.94); border-right: 1px solid rgba(183, 110, 121, 0.22); }
.notes-editor-pane { background: #140c0f; }

.notes-section-header { font-size: 8.5pt; font-weight: bold; letter-spacing: 0.08em; color: rgba(224, 191, 184, 0.55);
                        padding: 8px 10px 4px 10px; }
.folder-row, .note-row { border-radius: 9px; padding: 7px 10px; margin: 2px 4px; background: transparent;
                         color: #f5e0dc; border: 1px solid transparent; }
.folder-row label, .folder-row image { color: #f5e0dc; }
.folder-row:hover, .note-row:hover { background: rgba(224, 191, 184, 0.08); }
.folder-row.selected, .note-row.selected { background: rgba(183, 110, 121, 0.28);
                                           border-color: rgba(183, 110, 121, 0.45); }
.folder-count { font-size: 9pt; color: rgba(224, 191, 184, 0.55); font-feature-settings: "tnum"; }
.note-title { font-weight: bold; font-size: 10.5pt; color: #f5e0dc; }
.note-date { font-size: 8.5pt; color: rgba(224, 191, 184, 0.62); font-feature-settings: "tnum"; }
.note-snippet { font-size: 9pt; color: rgba(224, 191, 184, 0.58); }

.notes-search { margin: 10px 10px 6px 10px; background: rgba(255, 255, 255, 0.06); color: #f5e0dc;
                border: 1px solid rgba(183, 110, 121, 0.28); border-radius: 9px; padding: 4px 8px; }
.notes-search:focus-within, .new-folder-entry:focus-within {
    outline-color: rgba(183, 110, 121, 0.45);
    border-color: #d4949f;
}
.notes-toolbar { padding: 6px 14px; border-bottom: 1px solid rgba(183, 110, 121, 0.18);
                 background: rgba(28, 16, 20, 0.65); }
.notes-timestamp { font-size: 9pt; color: rgba(224, 191, 184, 0.58); padding: 8px 0 2px 0; }
.notes-editor { background: transparent; color: #f5e0dc; font-size: 11.5pt; padding: 14px 28px 28px 28px; }
.notes-editor text { background: transparent; color: #f5e0dc; caret-color: #d4949f; }
.notes-status { padding: 6px 18px; font-size: 8.5pt; color: rgba(224, 191, 184, 0.55);
                border-top: 1px solid rgba(183, 110, 121, 0.16); font-feature-settings: "tnum"; }
.notes-empty { color: rgba(224, 191, 184, 0.52); font-size: 12pt; }
.new-folder-box { padding: 6px 4px 2px 4px; }
.new-folder-entry { background: rgba(255, 255, 255, 0.06); color: #f5e0dc;
                    border: 1px solid rgba(183, 110, 121, 0.30); border-radius: 8px; }
window.notes-app.tier-compact .notes-editor { padding: 10px 14px 18px 14px; font-size: 10.5pt; }
window.notes-app.tier-compact .notes-toolbar { padding: 4px 8px; }
window.notes-app.tier-ultrawide .notes-editor { padding: 18px 48px 32px 48px; }
"#;

/// Install the unified NeoDesk app chrome and theme-recoloured Notes stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| "slate".to_owned(), |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name).or_else(|_| theme_model::builtin("slate")).ok();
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
    let css = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Top-level 3-pane NeoDesk Notes window controller.
pub struct NotesWindow {
    window: gtk::ApplicationWindow,
    store: RefCell<NoteStore>,
    filter: Cell<FolderFilter>,
    selected_note: Cell<Option<i64>>,
    suppress_changes: Cell<bool>,
    autosave_source: RefCell<Option<glib::SourceId>>,

    folders_box: gtk::Box,
    notes_box: gtk::Box,
    sidebar_widget: gtk::Box,
    list_widget: gtk::Box,
    editor_pane: gtk::Box,
    folders_toggle_btn: gtk::ToggleButton,
    compact_back_btn: gtk::Button,
    new_note_btn: gtk::Button,
    layout_tier: Cell<WidthTier>,
    compact_view: Cell<u8>,
    search_entry: gtk::SearchEntry,
    editor_stack: gtk::Stack,
    timestamp_label: gtk::Label,
    status_label: gtk::Label,
    text_view: gtk::TextView,
    buffer: gtk::TextBuffer,
    pin_button: gtk::Button,
    trash_button: gtk::Button,
    restore_button: gtk::Button,
    purge_button: gtk::Button,
    export_button: gtk::Button,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl NotesWindow {
    /// Create and present the Notes window backed by `$XDG_DATA_HOME/neodesk/notes.db`.
    pub fn open(app: &gtk::Application) {
        let Ok(dirs) = paths::resolve() else {
            glib::g_warning!("neodesk-notes", "could not resolve XDG directories");
            return;
        };
        let db_path = dirs.data_home.join("neodesk").join(DB_FILENAME);
        let Ok(store) = NoteStore::open(&db_path) else {
            glib::g_warning!("neodesk-notes", "could not open notes database at {}", db_path.display());
            return;
        };
        let state = Self::build(app, store);
        state.wire_signals();
        state.wire_app_menu();
        state.ensure_welcome_note_if_empty();
        state.refresh_all();
        state.window.present();
        state.text_view.grab_focus();
        neodesk_core::memory::settle();
    }

    fn build(app: &gtk::Application, store: NoteStore) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Notes")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .css_classes(["notes-app", APP_CHROME_CLASS])
            .build();

        let header = gtk::HeaderBar::new();
        let folders_toggle_btn = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Toggle Folders Sidebar")
            .visible(false)
            .build();
        folders_toggle_btn.update_property(&[gtk::accessible::Property::Label("Toggle folders sidebar")]);
        let compact_back_btn = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text("Back to Notes List")
            .visible(false)
            .build();
        compact_back_btn.update_property(&[gtk::accessible::Property::Label("Back")]);
        let title_label = gtk::Label::builder()
            .label("Notes")
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .css_classes(["note-title"])
            .build();
        header.set_title_widget(Some(&title_label));
        let new_note_btn = gtk::Button::builder()
            .label("+ New Note")
            .tooltip_text("Create New Note (Ctrl+N)")
            .css_classes(["accent-btn"])
            .build();
        new_note_btn.update_property(&[gtk::accessible::Property::Label("+ New Note")]);
        header.pack_start(&compact_back_btn);
        header.pack_start(&folders_toggle_btn);
        header.pack_start(&new_note_btn);
        window.set_titlebar(Some(&header));

        let (sidebar_widget, folders_box, new_folder_entry, add_folder_btn) = build_sidebar();
        let (list_widget, search_entry, notes_box) = build_list_pane();
        let editor_parts = build_editor_pane();

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.append(&sidebar_widget);
        root.append(&list_widget);
        root.append(&editor_parts.pane);
        window.set_child(Some(&root));

        let toolbar_btns =
            (editor_parts.checklist_btn, editor_parts.heading_btn, editor_parts.bold_btn, editor_parts.italic_btn);
        let state = Rc::new(Self {
            window,
            store: RefCell::new(store),
            filter: Cell::new(FolderFilter::All),
            selected_note: Cell::new(None),
            suppress_changes: Cell::new(false),
            autosave_source: RefCell::new(None),
            folders_box,
            notes_box,
            sidebar_widget,
            list_widget,
            editor_pane: editor_parts.pane,
            folders_toggle_btn,
            compact_back_btn,
            new_note_btn: new_note_btn.clone(),
            layout_tier: Cell::new(WidthTier::Wide),
            compact_view: Cell::new(2),
            search_entry,
            editor_stack: editor_parts.stack,
            timestamp_label: editor_parts.timestamp,
            status_label: editor_parts.status,
            text_view: editor_parts.text_view,
            buffer: editor_parts.buffer,
            pin_button: editor_parts.pin_btn,
            trash_button: editor_parts.trash_btn,
            restore_button: editor_parts.restore_btn,
            purge_button: editor_parts.purge_btn,
            export_button: editor_parts.export_btn,
            menu_reg: RefCell::default(),
        });

        wire_header_and_folder_controls(&state, &new_note_btn, &new_folder_entry, &add_folder_btn, &toolbar_btns);
        state.wire_responsive_layout();
        state
    }

    fn wire_signals(self: &Rc<Self>) {
        let s = Rc::clone(self);
        self.search_entry.connect_search_changed(move |_| s.refresh_notes_list());

        let s = Rc::clone(self);
        self.buffer.connect_changed(move |_| {
            if s.suppress_changes.get() {
                return;
            }
            s.apply_live_styles();
            s.update_stats_label();
            s.schedule_autosave();
        });

        let s = Rc::clone(self);
        self.pin_button.connect_clicked(move |_| s.toggle_pin_current());

        let s = Rc::clone(self);
        self.trash_button.connect_clicked(move |_| s.trash_current());

        let s = Rc::clone(self);
        self.restore_button.connect_clicked(move |_| s.restore_current());

        let s = Rc::clone(self);
        self.purge_button.connect_clicked(move |_| s.purge_current());

        let s = Rc::clone(self);
        self.export_button.connect_clicked(move |_| s.copy_markdown_current());

        let s = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            s.flush_autosave();
            s.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });

        self.install_shortcuts();
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            NOTES_APP_ID,
            NOTES_MENU_PATH,
            NOTES_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.create_new_note(),
                    102 => this.copy_markdown_current(),
                    104 => this.window.close(),
                    201 => {
                        this.search_entry.grab_focus();
                    }
                    202 => this.toggle_pin_current(),
                    204 => this.trash_current(),
                    301 => this.toggle_checklist_at_cursor(),
                    302 => this.prefix_current_line("# "),
                    303 => this.wrap_selection("**"),
                    304 => this.wrap_selection("*"),
                    401 => this.folders_toggle_btn.set_active(!this.folders_toggle_btn.is_active()),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn wire_responsive_layout(self: &Rc<Self>) {
        let s = Rc::clone(self);
        self.folders_toggle_btn.connect_toggled(move |btn| {
            let tier = s.layout_tier.get();
            if tier == WidthTier::Compact {
                s.compact_view.set(u8::from(!btn.is_active()));
            }
            s.sync_pane_visibility();
        });

        let s = Rc::clone(self);
        self.compact_back_btn.connect_clicked(move |_| {
            if s.layout_tier.get() == WidthTier::Compact {
                let cur = s.compact_view.get();
                s.compact_view.set(u8::from(cur >= 2));
                s.folders_toggle_btn.set_active(s.compact_view.get() == 0);
                s.sync_pane_visibility();
            }
        });

        let s = Rc::clone(self);
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let state = Rc::clone(&s);
                let last = Cell::new((0_i32, 0_i32));
                surface.connect_layout(move |surf, w, h| {
                    let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                        let g = mon.geometry();
                        (w.min(g.width().max(320)), h.min(g.height().max(300)))
                    });
                    if eff_w > 0 && eff_h > 0 && last.get() != (eff_w, eff_h) {
                        last.set((eff_w, eff_h));
                        state.apply_responsive_layout(eff_w, eff_h);
                    }
                });
            }
        });

        let s_map = Rc::clone(self);
        self.window.connect_map(move |win| {
            let w_ref = win.clone();
            let state = Rc::clone(&s_map);
            glib::idle_add_local_once(move || {
                let w = w_ref.width();
                let h = w_ref.height();
                if w > 0 && h > 0 {
                    state.apply_responsive_layout(w, h);
                }
                if state.selected_note.get().is_some() {
                    state.text_view.grab_focus();
                }
            });
        });
    }

    fn apply_responsive_layout(&self, w: i32, h: i32) {
        let tier = WidthTier::for_width(w);
        self.layout_tier.set(tier);
        for cls in responsive::ALL_LAYOUT_CLASSES {
            self.window.remove_css_class(cls);
        }
        self.window.add_css_class(tier.css_class());
        self.window.add_css_class(responsive::Density::for_size(w, h).css_class());
        self.window.add_css_class(responsive::Orientation::for_size(w, h).css_class());

        match tier {
            WidthTier::Compact => {
                self.sidebar_widget.set_width_request(-1);
                self.sidebar_widget.set_hexpand(true);
                self.list_widget.set_width_request(-1);
                self.list_widget.set_hexpand(true);
            }
            WidthTier::Medium => {
                self.sidebar_widget.set_width_request(180);
                self.sidebar_widget.set_hexpand(false);
                self.list_widget.set_width_request(220);
                self.list_widget.set_hexpand(false);
            }
            WidthTier::Wide | WidthTier::Ultrawide => {
                self.sidebar_widget.set_width_request(SIDEBAR_WIDTH);
                self.sidebar_widget.set_hexpand(false);
                self.list_widget.set_width_request(LIST_WIDTH);
                self.list_widget.set_hexpand(false);
            }
        }
        if w < 360 {
            if self.new_note_btn.icon_name().as_deref() != Some("list-add-symbolic") {
                self.new_note_btn.set_icon_name("list-add-symbolic");
                self.new_note_btn.update_property(&[gtk::accessible::Property::Label("+ New Note")]);
            }
        } else if self.new_note_btn.label().as_deref() != Some("+ New Note") {
            self.new_note_btn.set_label("+ New Note");
        }
        self.sync_pane_visibility();
    }

    fn sync_pane_visibility(&self) {
        match self.layout_tier.get() {
            WidthTier::Wide | WidthTier::Ultrawide => {
                self.folders_toggle_btn.set_visible(false);
                self.compact_back_btn.set_visible(false);
                self.sidebar_widget.set_visible(true);
                self.list_widget.set_visible(true);
                self.editor_pane.set_visible(true);
            }
            WidthTier::Medium => {
                self.folders_toggle_btn.set_visible(true);
                self.compact_back_btn.set_visible(false);
                self.sidebar_widget.set_visible(self.folders_toggle_btn.is_active());
                self.list_widget.set_visible(true);
                self.editor_pane.set_visible(true);
            }
            WidthTier::Compact => {
                let view = self.compact_view.get();
                self.folders_toggle_btn.set_visible(true);
                self.compact_back_btn.set_visible(view > 0);
                self.sidebar_widget.set_visible(view == 0);
                self.list_widget.set_visible(view == 1);
                self.editor_pane.set_visible(view >= 2);
            }
        }
    }

    fn install_shortcuts(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let s = Rc::clone(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            if !ctrl {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::n | gdk::Key::N => s.create_new_note(),
                gdk::Key::f | gdk::Key::F => {
                    s.search_entry.grab_focus();
                }
                gdk::Key::p | gdk::Key::P => s.toggle_pin_current(),
                gdk::Key::b | gdk::Key::B => s.wrap_selection("**"),
                gdk::Key::i | gdk::Key::I => s.wrap_selection("*"),
                gdk::Key::l | gdk::Key::L if shift => s.toggle_checklist_at_cursor(),
                gdk::Key::h | gdk::Key::H if shift => s.prefix_current_line("# "),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
    }

    fn ensure_welcome_note_if_empty(&self) {
        let Ok(counts) = self.store.borrow().smart_counts() else { return };
        if counts.all == 0 && counts.deleted == 0 {
            let welcome = "Welcome to NeoDesk Notes\n\n\
                           Keep quick thoughts, meeting notes, and checklists right on your desktop.\n\n\
                           ☐ Press Ctrl+N to create a new note\n\
                           ☐ Press Ctrl+Shift+L (or click ☑) to toggle a checklist item\n\
                           ☐ Use folders and search on the left to stay organized\n\
                           ☑ Only you can read your notes";
            if let Ok(note) = self.store.borrow().create_note(None, welcome) {
                self.selected_note.set(Some(note.id));
            }
        }
    }

    fn refresh_all(self: &Rc<Self>) {
        self.refresh_folders();
        self.refresh_notes_list();
    }

    fn refresh_folders(self: &Rc<Self>) {
        clear_children(&self.folders_box);
        let counts = self.store.borrow().smart_counts().unwrap_or_default();
        let folders = self.store.borrow().list_folders().unwrap_or_default();

        self.append_folder_button("All Notes", "folder-documents-symbolic", counts.all, FolderFilter::All, None);
        self.append_folder_button("Pinned", "view-pin-symbolic", counts.pinned, FolderFilter::Pinned, None);
        self.append_folder_button(
            "Recently Deleted",
            "user-trash-symbolic",
            counts.deleted,
            FolderFilter::RecentlyDeleted,
            None,
        );

        let header = gtk::Label::builder()
            .label("FOLDERS")
            .halign(gtk::Align::Start)
            .css_classes(["notes-section-header"])
            .build();
        self.folders_box.append(&header);

        for folder in folders {
            let name = folder.name.clone();
            let count = folder.note_count;
            let fid = folder.id;
            self.append_folder_button(&name, "folder-symbolic", count, FolderFilter::Custom(fid), Some(folder));
        }
    }

    fn append_folder_button(
        self: &Rc<Self>,
        title: &str,
        icon_name: &str,
        count: usize,
        target: FolderFilter,
        custom: Option<Folder>,
    ) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_hexpand(true);
        let icon = gtk::Image::from_icon_name(icon_name);
        let name_lbl = gtk::Label::builder()
            .label(title)
            .halign(gtk::Align::Start)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let count_lbl = gtk::Label::builder().label(count.to_string()).css_classes(["folder-count"]).build();
        row.append(&icon);
        row.append(&name_lbl);
        row.append(&count_lbl);

        let btn = gtk::Button::builder().child(&row).css_classes(["folder-row"]).build();
        btn.update_property(&[gtk::accessible::Property::Label(title)]);
        if self.filter.get() == target {
            btn.add_css_class("selected");
        }
        let s = Rc::clone(self);
        btn.connect_clicked(move |_| {
            s.flush_autosave();
            s.filter.set(target);
            if s.layout_tier.get() == WidthTier::Compact {
                s.compact_view.set(1);
                s.folders_toggle_btn.set_active(false);
                s.sync_pane_visibility();
            }
            s.refresh_all();
        });

        if let Some(folder) = custom {
            let holder = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            btn.set_hexpand(true);
            holder.append(&btn);
            let del = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text("Delete Folder (Keeps Notes)")
                .css_classes(["folder-row", "danger-btn"])
                .build();
            del.update_property(&[gtk::accessible::Property::Label(&format!("Delete folder {}", folder.name))]);
            let s_del = Rc::clone(self);
            let fid = folder.id;
            del.connect_clicked(move |_| {
                let _ = s_del.store.borrow().delete_folder(fid);
                if s_del.filter.get() == FolderFilter::Custom(fid) {
                    s_del.filter.set(FolderFilter::All);
                }
                s_del.refresh_all();
            });
            holder.append(&del);
            self.folders_box.append(&holder);
        } else {
            self.folders_box.append(&btn);
        }
    }

    fn refresh_notes_list(self: &Rc<Self>) {
        clear_children(&self.notes_box);
        let query = self.search_entry.text().to_string();
        let notes = self.store.borrow().list_notes(self.filter.get(), &query).unwrap_or_default();

        if notes.is_empty() {
            let empty = gtk::Label::builder()
                .label(if query.trim().is_empty() { "No Notes Here" } else { "No Matching Notes" })
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["notes-empty"])
                .margin_top(36)
                .build();
            self.notes_box.append(&empty);
            self.selected_note.set(None);
            self.load_editor(None);
            return;
        }

        let current_id = self.selected_note.get();
        let selected_still_present = current_id.is_some_and(|id| notes.iter().any(|n| n.id == id));
        let active_id = if selected_still_present { current_id } else { Some(notes[0].id) };
        self.selected_note.set(active_id);

        let has_pinned = notes.iter().any(|n| n.pinned);
        let mut emitted_pinned_hdr = false;
        let mut emitted_notes_hdr = false;
        for note in &notes {
            if has_pinned && note.pinned && !emitted_pinned_hdr {
                emitted_pinned_hdr = true;
                self.notes_box.append(
                    &gtk::Label::builder()
                        .label("PINNED")
                        .halign(gtk::Align::Start)
                        .css_classes(["notes-section-header"])
                        .build(),
                );
            } else if has_pinned && !note.pinned && !emitted_notes_hdr {
                emitted_notes_hdr = true;
                self.notes_box.append(
                    &gtk::Label::builder()
                        .label("NOTES")
                        .halign(gtk::Align::Start)
                        .css_classes(["notes-section-header"])
                        .build(),
                );
            }
            self.append_note_card(note, Some(note.id) == active_id);
        }

        let active_note = active_id.and_then(|id| notes.into_iter().find(|n| n.id == id));
        self.load_editor(active_note.as_ref());
    }

    fn append_note_card(self: &Rc<Self>, note: &Note, selected: bool) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 3);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = gtk::Label::builder()
            .label(&note.title)
            .halign(gtk::Align::Start)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["note-title"])
            .build();
        let date = gtk::Label::builder().label(format_timestamp(note.updated_at)).css_classes(["note-date"]).build();
        top.append(&title);
        top.append(&date);

        let snippet = gtk::Label::builder()
            .label(note.snippet())
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["note-snippet"])
            .build();
        card.append(&top);
        card.append(&snippet);

        let btn = gtk::Button::builder().child(&card).css_classes(["note-row"]).build();
        btn.update_property(&[gtk::accessible::Property::Label(&note.title)]);
        if selected {
            btn.add_css_class("selected");
        }
        let s = Rc::clone(self);
        let note_id = note.id;
        btn.connect_clicked(move |_| {
            let changed = s.selected_note.get() != Some(note_id);
            if changed {
                s.flush_autosave();
                s.selected_note.set(Some(note_id));
                s.refresh_notes_list();
            }
            if s.layout_tier.get() == WidthTier::Compact {
                s.compact_view.set(2);
                s.sync_pane_visibility();
            }
            s.text_view.grab_focus();
        });
        self.notes_box.append(&btn);
    }

    fn load_editor(&self, note: Option<&Note>) {
        let Some(note) = note else {
            self.editor_stack.set_visible_child_name("empty");
            self.status_label.set_label("");
            return;
        };
        self.editor_stack.set_visible_child_name("editor");
        let in_trash = note.deleted_at.is_some();
        self.text_view.set_editable(!in_trash);
        self.trash_button.set_visible(!in_trash);
        self.pin_button.set_visible(!in_trash);
        self.restore_button.set_visible(in_trash);
        self.purge_button.set_visible(in_trash);
        if note.pinned {
            self.pin_button.add_css_class("pinned-active");
        } else {
            self.pin_button.remove_css_class("pinned-active");
        }
        self.timestamp_label.set_label(&format!("Edited {}", format_timestamp(note.updated_at)));

        let current_text = buffer_text(&self.buffer);
        if current_text != note.body {
            self.suppress_changes.set(true);
            self.buffer.set_text(&note.body);
            self.suppress_changes.set(false);
        }
        self.apply_live_styles();
        self.update_stats_label();
    }

    fn create_new_note(self: &Rc<Self>) {
        self.flush_autosave();
        let target_folder = match self.filter.get() {
            FolderFilter::Custom(fid) => Some(fid),
            FolderFilter::RecentlyDeleted => {
                self.filter.set(FolderFilter::All);
                None
            }
            FolderFilter::All | FolderFilter::Pinned => None,
        };
        if let Ok(note) = self.store.borrow().create_note(target_folder, "") {
            self.selected_note.set(Some(note.id));
            self.search_entry.set_text("");
            self.refresh_all();
            self.text_view.grab_focus();
        }
    }

    fn schedule_autosave(self: &Rc<Self>) {
        if let Some(old) = self.autosave_source.borrow_mut().take() {
            old.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(AUTOSAVE_MS), move || {
            if let Some(s) = weak.upgrade() {
                s.autosave_source.borrow_mut().take();
                s.persist_current();
            }
        });
        self.autosave_source.replace(Some(id));
    }

    fn flush_autosave(&self) {
        if let Some(old) = self.autosave_source.borrow_mut().take() {
            old.remove();
            self.persist_current();
        }
    }

    fn persist_current(&self) {
        let Some(id) = self.selected_note.get() else { return };
        let body = buffer_text(&self.buffer);
        if let Ok(updated) = self.store.borrow().update_body(id, &body) {
            self.timestamp_label.set_label(&format!("Edited {}", format_timestamp(updated.updated_at)));
        }
    }

    fn toggle_pin_current(self: &Rc<Self>) {
        self.flush_autosave();
        let Some(id) = self.selected_note.get() else { return };
        if let Ok(Some(note)) = self.store.borrow().get_note(id) {
            let _ = self.store.borrow().set_pinned(id, !note.pinned);
            self.refresh_all();
        }
    }

    fn trash_current(self: &Rc<Self>) {
        self.flush_autosave();
        let Some(id) = self.selected_note.get() else { return };
        let _ = self.store.borrow().soft_delete_note(id);
        self.selected_note.set(None);
        self.refresh_all();
    }

    fn restore_current(self: &Rc<Self>) {
        let Some(id) = self.selected_note.get() else { return };
        let _ = self.store.borrow().restore_note(id);
        self.selected_note.set(None);
        self.refresh_all();
    }

    fn purge_current(self: &Rc<Self>) {
        let Some(id) = self.selected_note.get() else { return };
        let _ = self.store.borrow().delete_permanently(id);
        self.selected_note.set(None);
        self.refresh_all();
    }

    fn copy_markdown_current(&self) {
        self.flush_autosave();
        let Some(id) = self.selected_note.get() else { return };
        if let Ok(Some(note)) = self.store.borrow().get_note(id) {
            let md = export_markdown(&note);
            self.window.clipboard().set_text(&md);
            self.status_label.set_label("Copied note as Markdown");
        }
    }

    fn toggle_checklist_at_cursor(&self) {
        if !self.text_view.is_editable() {
            return;
        }
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let line_idx = cursor.line();
        let Some(mut start) = self.buffer.iter_at_line(line_idx) else { return };
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        let current = self.buffer.text(&start, &end, false).to_string();
        let toggled = toggle_checklist_line(&current);
        self.buffer.delete(&mut start, &mut end);
        self.buffer.insert(&mut start, &toggled);
        self.text_view.grab_focus();
    }

    fn prefix_current_line(&self, prefix: &str) {
        if !self.text_view.is_editable() {
            return;
        }
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let Some(mut start) = self.buffer.iter_at_line(cursor.line()) else { return };
        self.buffer.insert(&mut start, prefix);
        self.text_view.grab_focus();
    }

    fn wrap_selection(&self, marker: &str) {
        if !self.text_view.is_editable() {
            return;
        }
        if let Some((mut start, mut end)) = self.buffer.selection_bounds() {
            let selected = self.buffer.text(&start, &end, false).to_string();
            let wrapped = format!("{marker}{selected}{marker}");
            self.buffer.delete(&mut start, &mut end);
            self.buffer.insert(&mut start, &wrapped);
        } else {
            let mut iter = self.buffer.iter_at_mark(&self.buffer.get_insert());
            self.buffer.insert(&mut iter, &format!("{marker}{marker}"));
        }
        self.text_view.grab_focus();
    }

    fn apply_live_styles(&self) {
        let (start, end) = self.buffer.bounds();
        self.buffer.remove_all_tags(&start, &end);
        let total_lines = self.buffer.line_count();
        for line_idx in 0..total_lines {
            let Some(line_start) = self.buffer.iter_at_line(line_idx) else { continue };
            let mut line_end = line_start;
            if !line_end.ends_line() {
                line_end.forward_to_line_end();
            }
            let text = self.buffer.text(&line_start, &line_end, false);
            let trimmed = text.trim_start();
            if line_idx == 0 || trimmed.starts_with('#') {
                self.buffer.apply_tag_by_name("heading", &line_start, &line_end);
            } else if trimmed.starts_with(CHECKBOX_CHECKED) {
                self.buffer.apply_tag_by_name("checked", &line_start, &line_end);
            }
        }
    }

    fn update_stats_label(&self) {
        let body = buffer_text(&self.buffer);
        let (words, chars) = stats(&body);
        self.status_label.set_label(&format!("{words} words · {chars} characters"));
    }
}

struct EditorParts {
    pane: gtk::Box,
    stack: gtk::Stack,
    timestamp: gtk::Label,
    status: gtk::Label,
    text_view: gtk::TextView,
    buffer: gtk::TextBuffer,
    checklist_btn: gtk::Button,
    heading_btn: gtk::Button,
    bold_btn: gtk::Button,
    italic_btn: gtk::Button,
    pin_btn: gtk::Button,
    export_btn: gtk::Button,
    trash_btn: gtk::Button,
    restore_btn: gtk::Button,
    purge_btn: gtk::Button,
}

fn build_sidebar() -> (gtk::Box, gtk::Box, gtk::Entry, gtk::Button) {
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 6);
    sidebar.add_css_class("notes-sidebar");

    let folders_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .vexpand(true)
        .child(&folders_box)
        .build();

    let new_folder_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    new_folder_box.add_css_class("new-folder-box");
    let new_folder_entry = gtk::Entry::builder()
        .placeholder_text("New Folder…")
        .hexpand(true)
        .width_chars(6)
        .css_classes(["new-folder-entry"])
        .build();
    new_folder_entry.update_property(&[gtk::accessible::Property::Label("New folder name")]);
    let add_folder_btn = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Create Folder")
        .css_classes(["folder-row"])
        .build();
    add_folder_btn.update_property(&[gtk::accessible::Property::Label("Create folder")]);
    new_folder_box.append(&new_folder_entry);
    new_folder_box.append(&add_folder_btn);

    sidebar.append(&scroll);
    sidebar.append(&new_folder_box);
    (sidebar, folders_box, new_folder_entry, add_folder_btn)
}

fn build_list_pane() -> (gtk::Box, gtk::SearchEntry, gtk::Box) {
    let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    pane.add_css_class("notes-list-pane");

    let search_entry =
        gtk::SearchEntry::builder().placeholder_text("Search Notes…").css_classes(["notes-search"]).build();
    search_entry.update_property(&[gtk::accessible::Property::Label("Search notes")]);
    let notes_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    notes_box.set_margin_bottom(12);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .vexpand(true)
        .child(&notes_box)
        .build();

    pane.append(&search_entry);
    pane.append(&scroll);
    (pane, search_entry, notes_box)
}

fn build_notes_text_view() -> (gtk::TextBuffer, gtk::TextView, gtk::ScrolledWindow) {
    let buffer = gtk::TextBuffer::new(None);
    buffer.create_tag(Some("heading"), &[("weight", &pango::Weight::Bold.into_glib()), ("scale", &1.32_f64)]);
    buffer.create_tag(Some("checked"), &[("strikethrough", &true), ("foreground", &"#9c8287")]);
    let text_view = gtk::TextView::builder()
        .buffer(&buffer)
        .wrap_mode(gtk::WrapMode::WordChar)
        .vexpand(true)
        .hexpand(true)
        .css_classes(["notes-editor"])
        .build();
    text_view.update_property(&[gtk::accessible::Property::Label("Note editor")]);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&text_view)
        .build();
    (buffer, text_view, scroll)
}

fn build_editor_pane() -> EditorParts {
    let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    pane.set_hexpand(true);
    pane.add_css_class("notes-editor-pane");

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    toolbar.add_css_class("notes-toolbar");
    let checklist_btn = gtk::Button::builder().label("☑").tooltip_text("Toggle Checklist (Ctrl+Shift+L)").build();
    checklist_btn.update_property(&[gtk::accessible::Property::Label("Toggle checklist")]);
    let heading_btn = gtk::Button::builder().label("H").tooltip_text("Heading (Ctrl+Shift+H)").build();
    heading_btn.update_property(&[gtk::accessible::Property::Label("Heading")]);
    let bold_btn = gtk::Button::builder().label("B").tooltip_text("Bold (Ctrl+B)").build();
    bold_btn.update_property(&[gtk::accessible::Property::Label("Bold")]);
    let italic_btn = gtk::Button::builder().label("I").tooltip_text("Italic (Ctrl+I)").build();
    italic_btn.update_property(&[gtk::accessible::Property::Label("Italic")]);
    let spacer = gtk::Box::builder().hexpand(true).build();
    let pin_btn = gtk::Button::builder().icon_name("view-pin-symbolic").tooltip_text("Pin Note (Ctrl+P)").build();
    pin_btn.update_property(&[gtk::accessible::Property::Label("Pin note")]);
    let export_btn = gtk::Button::builder().label("Copy MD").tooltip_text("Copy as Markdown").build();
    export_btn.update_property(&[gtk::accessible::Property::Label("Copy note as Markdown")]);
    let trash_btn = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Move to Recently Deleted")
        .css_classes(["danger-btn"])
        .build();
    trash_btn.update_property(&[gtk::accessible::Property::Label("Move note to Recently Deleted")]);
    let restore_btn = gtk::Button::builder().label("Restore").css_classes(["accent-btn"]).visible(false).build();
    let purge_btn = gtk::Button::builder().label("Delete Forever").css_classes(["danger-btn"]).visible(false).build();

    for w in [&checklist_btn, &heading_btn, &bold_btn, &italic_btn] {
        toolbar.append(w);
    }
    toolbar.append(&spacer);
    for w in [&pin_btn, &export_btn, &trash_btn, &restore_btn, &purge_btn] {
        toolbar.append(w);
    }

    let (buffer, text_view, scroll) = build_notes_text_view();
    let timestamp = gtk::Label::builder().halign(gtk::Align::Center).css_classes(["notes-timestamp"]).build();

    let toolbar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .child(&toolbar)
        .build();

    let editor_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    editor_body.append(&toolbar_scroll);
    editor_body.append(&timestamp);
    editor_body.append(&scroll);

    let empty = gtk::Label::builder()
        .label("Select a note or press Ctrl+N to create one")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .margin_start(16)
        .margin_end(16)
        .css_classes(["notes-empty"])
        .vexpand(true)
        .build();

    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    stack.add_named(&editor_body, Some("editor"));
    stack.add_named(&empty, Some("empty"));

    let status = gtk::Label::builder()
        .halign(gtk::Align::Fill)
        .xalign(1.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .css_classes(["notes-status"])
        .build();
    pane.append(&stack);
    pane.append(&status);

    EditorParts {
        pane,
        stack,
        timestamp,
        status,
        text_view,
        buffer,
        checklist_btn,
        heading_btn,
        bold_btn,
        italic_btn,
        pin_btn,
        export_btn,
        trash_btn,
        restore_btn,
        purge_btn,
    }
}

fn wire_header_and_folder_controls(
    state: &Rc<NotesWindow>,
    new_note_btn: &gtk::Button,
    new_folder_entry: &gtk::Entry,
    add_folder_btn: &gtk::Button,
    toolbar: &(gtk::Button, gtk::Button, gtk::Button, gtk::Button),
) {
    let s = Rc::clone(state);
    new_note_btn.connect_clicked(move |_| s.create_new_note());

    let create_folder = {
        let s = Rc::clone(state);
        let entry = new_folder_entry.clone();
        move || {
            let name = entry.text().to_string();
            if let Ok(folder) = s.store.borrow().create_folder(&name) {
                entry.set_text("");
                s.filter.set(FolderFilter::Custom(folder.id));
                s.refresh_all();
            }
        }
    };
    let cf_btn = create_folder.clone();
    add_folder_btn.connect_clicked(move |_| cf_btn());
    new_folder_entry.connect_activate(move |_| create_folder());

    let s = Rc::clone(state);
    toolbar.0.connect_clicked(move |_| s.toggle_checklist_at_cursor());
    let s = Rc::clone(state);
    toolbar.1.connect_clicked(move |_| s.prefix_current_line("# "));
    let s = Rc::clone(state);
    toolbar.2.connect_clicked(move |_| s.wrap_selection("**"));
    let s = Rc::clone(state);
    toolbar.3.connect_clicked(move |_| s.wrap_selection("*"));
}

fn buffer_text(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false).to_string()
}

fn clear_children(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_or_glyph_button_and_input_exposes_atspi_accessible_label() {
        let src = include_str!("window.rs");
        for widget_var in [
            "folders_toggle_btn",
            "compact_back_btn",
            "new_note_btn",
            "new_folder_entry",
            "add_folder_btn",
            "del",
            "search_entry",
            "checklist_btn",
            "heading_btn",
            "bold_btn",
            "italic_btn",
            "pin_btn",
            "export_btn",
            "trash_btn",
            "text_view",
        ] {
            let needle = format!("{widget_var}.update_property(&[gtk::accessible::Property::Label(");
            assert!(src.contains(&needle), "neodesk-notes widget '{widget_var}' is missing an AT-SPI accessible label");
        }
    }
}
