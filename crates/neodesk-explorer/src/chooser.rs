// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk File Explorer dialog for `org.freedesktop.impl.portal.FileChooser`.
//!
//! Reuses File Explorer's own [`Sidebar`], [`Tab`], [`Mica`] backdrop, icons and Fluent CSS tokens so every
//! application's Open / Save / Select Folder dialog looks and behaves identically to File Explorer itself.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_explorer_core::address::{self, Place};
use neodesk_explorer_core::drop::Effect;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::sidebar_mode;

use crate::chrome;
use crate::dialogs;
use crate::mica::Mica;
use crate::model::FilterFn;
use crate::portal::{
    self, ChoiceOption, ChooserKind, ChooserOutcome, ChooserPolicy, ChooserRequest, FileFilter, PathSyntax,
};
use crate::services::{Change, Services};
use crate::sidebar::{self, Entry, Sidebar};
use crate::strings;
use crate::tab::{Event, Layout, Tab};

const CHOOSER_WIDTH: i32 = 920;
const CHOOSER_HEIGHT: i32 = 620;

/// Live widget binding for one portal `choices` item.
enum ChoiceControl {
    Check { id: String, widget: gtk::CheckButton },
    DropDown { id: String, option_ids: Vec<String>, widget: gtk::DropDown },
}

impl ChoiceControl {
    fn value(&self) -> (String, String) {
        match self {
            Self::Check { id, widget } => {
                (id.clone(), if widget.is_active() { "true".to_owned() } else { "false".to_owned() })
            }
            Self::DropDown { id, option_ids, widget } => {
                let idx = usize::try_from(widget.selected()).unwrap_or(0);
                let chosen = option_ids.get(idx).cloned().unwrap_or_default();
                (id.clone(), chosen)
            }
        }
    }
}

type DoneCallback = Box<dyn FnOnce(ChooserOutcome)>;

/// One active File Chooser portal window.
pub struct ChooserWindow {
    window: gtk::ApplicationWindow,
    services: Rc<Services>,
    request: ChooserRequest,
    tab: Rc<Tab>,
    sidebar: RefCell<Option<Rc<Sidebar>>>,
    back_btn: gtk::Button,
    forward_btn: gtk::Button,
    up_btn: gtk::Button,
    crumb_scroller: gtk::ScrolledWindow,
    crumbs: gtk::Box,
    path_entry: gtk::Entry,
    search_entry: gtk::Entry,
    path_stack: gtk::Stack,
    name_entry: gtk::Entry,
    primary_btn: gtk::Button,
    active_filter: Cell<Option<usize>>,
    choice_controls: Vec<ChoiceControl>,
    mica: Rc<Mica>,
    done: RefCell<Option<DoneCallback>>,
    child_dialog: RefCell<Option<gtk::Window>>,
    closed_by_portal: Cell<bool>,
    name_edited_by_user: Cell<bool>,
    updating_name_entry: Cell<bool>,
    me: RefCell<Weak<ChooserWindow>>,
}

impl sidebar::Host for ChooserWindow {
    fn open(&self, place: Place, _new_tab: bool) {
        let target = match place {
            Place::Home => Place::path(&self.services.dirs.home),
            other => other,
        };
        self.tab.navigate(target);
    }

    fn open_file(&self, uri: &str) {
        if self.request.kind != ChooserKind::OpenFile || self.request.directory {
            return;
        }
        let file = gio::File::for_uri(uri);
        if let Some(parent) = file.parent() {
            self.tab.navigate_selecting(Place::Folder(parent.uri().to_string()), vec![uri.to_owned()]);
        }
    }

    fn mount_drive(&self, index: usize, _new_tab: bool) {
        let drives = self.services.drives.borrow();
        let Some(drive) = drives.get(index) else { return };
        if let Some(uri) = drive.root.clone() {
            drop(drives);
            self.tab.navigate(Place::Folder(uri));
        }
    }

    fn open_onedrive(&self, _new_tab: bool) {
        let status = self.services.onedrive_status();
        let _ = std::fs::create_dir_all(&status.local_root);
        self.tab.navigate(Place::path(&status.local_root));
    }

    fn entry_menu(&self, _entry: &Entry, _widget: &gtk::Widget, _x: f64, _y: f64) {}
    fn sidebar_menu(&self, _widget: &gtk::Widget, _x: f64, _y: f64) {}
    fn open_settings(&self) {}
    fn card_menu(&self, _entry: &Entry, _widget: &gtk::Widget, _x: f64, _y: f64) {}
    fn home_menu(&self, _widget: &gtk::Widget, _x: f64, _y: f64) {}
    fn dropped(&self, _files: Vec<String>, _destination: String, _effect: Effect) {}
}

struct HeaderWidgets {
    bar: gtk::Box,
    back_btn: gtk::Button,
    forward_btn: gtk::Button,
    up_btn: gtk::Button,
    crumb_scroller: gtk::ScrolledWindow,
    crumbs: gtk::Box,
    path_entry: gtk::Entry,
    search_entry: gtk::Entry,
    path_stack: gtk::Stack,
    search_btn: gtk::Button,
    new_folder_btn: Option<gtk::Button>,
    layout_btn: gtk::Button,
}

struct FooterWidgets {
    bar: gtk::Box,
    name_entry: gtk::Entry,
    filter_drop: Option<gtk::DropDown>,
    cancel_btn: gtk::Button,
    primary_btn: gtk::Button,
    choice_controls: Vec<ChoiceControl>,
}

impl ChooserWindow {
    /// Open and present a File Chooser dialog for `request`, invoking `on_done` exactly once when finished.
    pub fn open(
        app: &gtk::Application,
        services: &Rc<Services>,
        request: ChooserRequest,
        on_done: impl FnOnce(ChooserOutcome) + 'static,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(&request.title)
            .default_width(CHOOSER_WIDTH)
            .default_height(CHOOSER_HEIGHT)
            .modal(request.modal)
            .build();
        window.add_css_class("explorer");
        window.add_css_class("explorer-chooser");
        window.add_css_class(services.palette.get().class());

        let header = build_header(&request);
        let footer = build_footer(&request);

        let home_placeholder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let tab = Tab::new(services, home_placeholder.upcast_ref());

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_end_child(Some(&tab.page));
        paned.set_position(sidebar_mode::OPEN_PANE_LENGTH);
        paned.set_shrink_start_child(false);
        paned.set_resize_start_child(false);
        paned.set_vexpand(true);
        paned.set_hexpand(true);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("explorer-root");
        root.append(&header.bar);
        root.append(&paned);
        root.append(&footer.bar);

        let mica = Mica::new(services, false);
        let overlay = gtk::Overlay::builder().child(&mica.widget).build();
        overlay.add_overlay(&root);
        overlay.set_measure_overlay(&root, true);
        window.set_child(Some(&overlay));

        let active_filter = request.current_filter;
        let this = Rc::new(Self {
            window,
            services: Rc::clone(services),
            request,
            tab,
            sidebar: RefCell::default(),
            back_btn: header.back_btn,
            forward_btn: header.forward_btn,
            up_btn: header.up_btn,
            crumb_scroller: header.crumb_scroller,
            crumbs: header.crumbs,
            path_entry: header.path_entry,
            search_entry: header.search_entry,
            path_stack: header.path_stack,
            name_entry: footer.name_entry,
            primary_btn: footer.primary_btn,
            active_filter: Cell::new(active_filter),
            choice_controls: footer.choice_controls,
            mica,
            done: RefCell::new(Some(Box::new(on_done))),
            child_dialog: RefCell::default(),
            closed_by_portal: Cell::new(false),
            name_edited_by_user: Cell::new(false),
            updating_name_entry: Cell::new(false),
            me: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        this.mica.follow(this.window.upcast_ref());

        let sidebar = Sidebar::new(services, &this);
        paned.set_start_child(Some(&sidebar.widget));
        this.sidebar.replace(Some(sidebar));

        this.wire_controls(
            &header.search_btn,
            header.new_folder_btn,
            &header.layout_btn,
            footer.filter_drop,
            &footer.cancel_btn,
        );
        this.wire_events();
        this.apply_filter();
        this.wire_presentation();
        this
    }

    fn wire_presentation(self: &Rc<Self>) {
        let parent_handle = self.request.wayland_parent_handle().map(str::to_owned);
        let weak_map = Rc::downgrade(self);
        self.window.connect_map(move |win| {
            if let Some(handle) = parent_handle.as_deref() {
                let _ = attach_wayland_parent(win, handle);
            }
            if let Some(this) = weak_map.upgrade() {
                this.scroll_crumbs_to_end();
            }
        });
        if self.request.kind != ChooserKind::SaveFiles {
            let focused_once = Cell::new(false);
            let weak_active = Rc::downgrade(self);
            self.window.connect_is_active_notify(move |win| {
                if win.is_active()
                    && !focused_once.replace(true)
                    && let Some(this) = weak_active.upgrade()
                    && !this.name_edited_by_user.get()
                {
                    this.focus_name_entry();
                }
            });
        }

        let start_dir = self.request.initial_folder().unwrap_or_else(|| self.services.dirs.home.clone());
        self.tab.navigate(Place::path(&start_dir));
        self.sync_primary_sensitivity();
        if self.request.kind == ChooserKind::SaveFiles {
            self.window.present();
            self.tab.focus_view();
        } else {
            // Set initial focus before and after `present()` so typing immediately lands in
            // "File name:" / "Folder:" for Open, Save, and folder picker dialogs alike.
            self.focus_name_entry();
            self.window.present();
            self.focus_name_entry();
        }
    }

    /// Close the window (and any open child alert/prompt) because the portal invoked `Request.Close()` or caller exited.
    pub fn close_from_portal(&self) {
        self.closed_by_portal.set(true);
        self.done.borrow_mut().take();
        self.close_child_dialog();
        self.window.set_visible(false);
        self.window.close();
    }

    fn close_child_dialog(&self) {
        let child = self.child_dialog.borrow_mut().take();
        if let Some(child) = child {
            child.set_visible(false);
            child.close();
        }
    }

    fn track_child_dialog(&self, dialog_win: gtk::Window) {
        self.close_child_dialog();
        let weak = self.me.borrow().clone();
        let tracked = dialog_win.downgrade();
        dialog_win.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                let mut slot = this.child_dialog.borrow_mut();
                if let (Some(current), Some(closed)) = (slot.as_ref(), tracked.upgrade())
                    && current == &closed
                {
                    *slot = None;
                }
            }
            glib::Propagation::Proceed
        });
        self.child_dialog.replace(Some(dialog_win));
    }

    fn wire_controls(
        self: &Rc<Self>,
        search_btn: &gtk::Button,
        new_folder_btn: Option<gtk::Button>,
        layout_btn: &gtk::Button,
        filter_drop: Option<gtk::DropDown>,
        cancel_btn: &gtk::Button,
    ) {
        let weak = Rc::downgrade(self);
        self.back_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.tab.go_back(1);
            }
        });
        let weak = Rc::downgrade(self);
        self.forward_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.tab.go_forward(1);
            }
        });
        let weak = Rc::downgrade(self);
        self.up_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.tab.go_up();
            }
        });
        let weak = Rc::downgrade(self);
        search_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if this.path_stack.visible_child_name().as_deref() == Some("search") {
                    this.path_stack.set_visible_child_name("crumbs");
                    this.tab.focus_view();
                } else {
                    this.begin_search();
                }
            }
        });
        let weak = Rc::downgrade(self);
        layout_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let next = if this.tab.layout.get() == Layout::Details { Layout::Grid } else { Layout::Details };
                this.tab.set_layout(next);
            }
        });
        if let Some(btn) = new_folder_btn {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.prompt_new_folder();
                }
            });
        }
        if let Some(drop_down) = filter_drop {
            let weak = Rc::downgrade(self);
            drop_down.connect_selected_notify(move |dd| {
                if let Some(this) = weak.upgrade() {
                    let idx = usize::try_from(dd.selected()).ok();
                    this.active_filter.set(idx.filter(|&i| i < this.request.filters.len()));
                    this.apply_filter();
                }
            });
        }
        let weak = Rc::downgrade(self);
        cancel_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cancel();
            }
        });
        let weak = Rc::downgrade(self);
        self.primary_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.confirm();
            }
        });
        let weak = Rc::downgrade(self);
        self.name_entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.confirm();
            }
        });
        let weak = Rc::downgrade(self);
        self.name_entry.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                if !this.updating_name_entry.get() {
                    this.name_edited_by_user.set(true);
                }
                this.sync_primary_sensitivity();
            }
        });
        self.wire_path_and_search();
    }

    fn wire_path_and_search(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.path_entry.connect_activate(move |entry| {
            if let Some(this) = weak.upgrade() {
                let raw = entry.text();
                let trimmed = raw.trim();
                let resolved = address::resolve(
                    trimmed,
                    &this.tab.place(),
                    &this.services.drives.borrow(),
                    &this.services.dirs.home,
                );
                if let Some(target) = resolved.and_then(|place| chooser_nav_target(place, &this.services.dirs.home)) {
                    this.tab.navigate(target);
                }
                this.path_stack.set_visible_child_name("crumbs");
            }
        });
        let weak = Rc::downgrade(self);
        self.search_entry.connect_activate(move |entry| {
            if let Some(this) = weak.upgrade() {
                let query = entry.text().trim().to_owned();
                if query.is_empty() {
                    this.path_stack.set_visible_child_name("crumbs");
                    return;
                }
                let root = match this.tab.place() {
                    Place::Search { root, .. } | Place::Folder(root) => root,
                    _ => gio::File::for_path(&this.services.dirs.home).uri().to_string(),
                };
                this.tab.navigate(Place::Search { root, query });
                this.path_stack.set_visible_child_name("crumbs");
                this.tab.focus_view();
            }
        });
    }

    fn wire_events(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.tab.on_event(move |_, event| {
            let Some(this) = weak.upgrade() else { return };
            match event {
                Event::Moved => this.on_moved(),
                Event::Selection => this.on_selection(),
                Event::Activated(items) => this.on_activated(&items),
                Event::NewTab(place) => this.tab.navigate(place),
                Event::Home
                | Event::Menu(..)
                | Event::Rename(..)
                | Event::Resize(_)
                | Event::Drop(_)
                | Event::MountSmb(_) => {}
            }
        });

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            if key == gdk::Key::Escape {
                if matches!(this.path_stack.visible_child_name().as_deref(), Some("edit" | "search")) {
                    this.path_stack.set_visible_child_name("crumbs");
                    this.tab.focus_view();
                } else {
                    this.cancel();
                }
                return glib::Propagation::Stop;
            }
            if state.contains(gdk::ModifierType::CONTROL_MASK) && matches!(key, gdk::Key::l | gdk::Key::L) {
                this.begin_path_edit();
                return glib::Propagation::Stop;
            }
            if (state.contains(gdk::ModifierType::CONTROL_MASK) && matches!(key, gdk::Key::f | gdk::Key::F))
                || key == gdk::Key::F3
            {
                this.begin_search();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);

        let weak = Rc::downgrade(self);
        self.services.listen(move |change| {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            if change == Change::Theme {
                this.window.remove_css_class("fluent-dark");
                this.window.remove_css_class("fluent-light");
                this.window.add_css_class(this.services.palette.get().class());
            }
            glib::ControlFlow::Continue
        });

        // Keep Rc<ChooserWindow> alive until the GTK window actually closes.
        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            if !keep.closed_by_portal.get() {
                let display = WidgetExt::display(&keep.window);
                keep.window.set_visible(false);
                display.flush();
                keep.finish(ChooserOutcome::Cancelled);
            }
            glib::Propagation::Proceed
        });
    }

    fn apply_filter(&self) {
        let predicate: Option<FilterFn> = if self.request.directory || self.request.kind == ChooserKind::SaveFiles {
            Some(Rc::new(|item: &Item| item.is_dir))
        } else if let Some(filter) = self.current_filter() {
            Some(Rc::new(move |item: &Item| item.is_dir || filter.matches(&item.name, &item.content_type)))
        } else {
            None
        };
        self.tab.model.set_filter(predicate);
    }

    fn current_filter(&self) -> Option<FileFilter> {
        self.active_filter.get().and_then(|idx| self.request.filters.get(idx).cloned())
    }

    fn current_dir(&self) -> PathBuf {
        match self.tab.place() {
            Place::Folder(uri) | Place::Search { root: uri, .. } => {
                gio::File::for_uri(&uri).path().unwrap_or_else(|| self.services.dirs.home.clone())
            }
            _ => self.services.dirs.home.clone(),
        }
    }

    fn on_moved(&self) {
        let (can_back, can_forward) = self.tab.can_go();
        self.back_btn.set_sensitive(can_back);
        self.forward_btn.set_sensitive(can_forward);
        self.up_btn.set_sensitive(self.tab.can_go_up());
        let place = self.tab.place();
        if let Some(sidebar) = self.sidebar.borrow().as_ref() {
            sidebar.select(&place);
        }
        self.rebuild_breadcrumbs();
        if self.request.directory {
            let dir = self.current_dir();
            let label = dir
                .file_name()
                .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            self.name_entry.set_placeholder_text(Some(&label));
            if !self.name_edited_by_user.get() {
                self.set_name_entry_auto("");
            }
        } else if self.request.kind == ChooserKind::SaveFiles && !self.name_edited_by_user.get() {
            let dir = self.current_dir();
            let label = dir
                .file_name()
                .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            self.set_name_entry_auto(&label);
        }
        self.sync_primary_sensitivity();
    }

    fn set_name_entry_auto(&self, text: &str) {
        self.updating_name_entry.set(true);
        self.name_entry.set_text(text);
        self.updating_name_entry.set(false);
        self.name_edited_by_user.set(false);
    }

    fn rebuild_breadcrumbs(&self) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }
        let steps = address::steps(&self.tab.place(), &self.services.drives.borrow());
        for (idx, step) in steps.into_iter().enumerate() {
            if idx > 0 {
                let sep = gtk::Image::from_icon_name(&crate::icons::name("glyph.chevron"));
                sep.add_css_class("explorer-crumb-chevron");
                self.crumbs.append(&sep);
            }
            let btn = gtk::Button::with_label(&step.name);
            btn.add_css_class("explorer-crumb");
            let dest = step.place;
            let weak = self.me.borrow().clone();
            btn.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.tab.navigate(dest.clone());
                }
            });
            self.crumbs.append(&btn);
        }
        self.scroll_crumbs_to_end();
    }

    fn scroll_crumbs_to_end(&self) {
        let scroller = self.crumb_scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = scroller.hadjustment();
            let target = (adj.upper() - adj.page_size()).max(adj.lower());
            adj.set_value(target);
        });
    }

    fn begin_path_edit(&self) {
        let place = self.tab.place();
        self.path_entry.set_text(&address::text(&place, &self.services.drives.borrow()));
        self.path_stack.set_visible_child_name("edit");
        self.path_entry.grab_focus();
        self.path_entry.select_region(0, -1);
    }

    fn begin_search(&self) {
        self.path_stack.set_visible_child_name("search");
        self.search_entry.grab_focus();
        self.search_entry.select_region(0, -1);
    }

    fn on_selection(&self) {
        let selected = self.tab.selected();
        match self.request.kind {
            ChooserKind::OpenFile if self.request.directory => {
                if let Some(folder) = selected.iter().find(|i| i.is_dir) {
                    self.set_name_entry_auto(&folder.name);
                } else if !self.name_edited_by_user.get() {
                    self.set_name_entry_auto("");
                }
            }
            ChooserKind::OpenFile => {
                let files: Vec<&str> = selected.iter().filter(|i| !i.is_dir).map(|i| i.name.as_str()).collect();
                if files.len() == 1 {
                    self.set_name_entry_auto(files[0]);
                } else if files.len() > 1 {
                    let quoted: Vec<String> = files.iter().map(|n| format!("\"{n}\"")).collect();
                    self.set_name_entry_auto(&quoted.join(" "));
                }
            }
            ChooserKind::SaveFile => {
                if let Some(file) = selected.iter().find(|i| !i.is_dir) {
                    self.set_name_entry_auto(&file.name);
                }
            }
            ChooserKind::SaveFiles => {
                if let Some(folder) = selected.iter().find(|i| i.is_dir) {
                    self.set_name_entry_auto(&folder.name);
                }
            }
        }
        self.sync_primary_sensitivity();
    }

    fn on_activated(&self, items: &[Rc<Item>]) {
        let [item] = items else {
            self.confirm();
            return;
        };
        if item.is_dir {
            let target = item.target_uri.clone().unwrap_or_else(|| item.uri.clone());
            if let Some(place) = chooser_nav_target(Place::Folder(target), &self.services.dirs.home) {
                self.tab.navigate(place);
            }
            return;
        }
        if self.request.kind == ChooserKind::OpenFile
            && !self.request.directory
            && let Some(path) = &item.path
        {
            self.accept_paths(std::slice::from_ref(path), false);
        } else if self.request.kind == ChooserKind::SaveFile {
            self.set_name_entry_auto(&item.name);
            if let Some(path) = &item.path {
                self.confirm_save_path(path.clone(), false);
            } else {
                self.confirm();
            }
        }
    }

    fn sync_primary_sensitivity(&self) {
        let ready = match self.request.kind {
            ChooserKind::OpenFile if self.request.directory => true,
            ChooserKind::OpenFile => !self.tab.selected().is_empty() || !self.name_entry.text().trim().is_empty(),
            ChooserKind::SaveFile => !self.name_entry.text().trim().is_empty(),
            ChooserKind::SaveFiles => true,
        };
        self.primary_btn.set_sensitive(ready);
    }

    fn focus_name_entry(&self) {
        let text = self.name_entry.text();
        let sel_end = if self.request.kind == ChooserKind::SaveFile {
            text.rfind('.')
                .filter(|&dot| dot > 0)
                .and_then(|dot| i32::try_from(text[..dot].chars().count()).ok())
                .unwrap_or(-1)
        } else {
            -1
        };
        GtkWindowExt::set_focus(&self.window, Some(&self.name_entry));
        self.name_entry.grab_focus();
        self.name_entry.select_region(0, sel_end);
    }

    fn confirm(&self) {
        match self.request.kind {
            ChooserKind::OpenFile if self.request.directory => self.confirm_open_directory(),
            ChooserKind::OpenFile => self.confirm_open_file(),
            ChooserKind::SaveFile => self.confirm_save_file(),
            ChooserKind::SaveFiles => self.confirm_save_files(),
        }
    }

    fn resolve_typed(&self, raw: &str) -> Option<PathBuf> {
        resolve_entry_path(&self.current_dir(), raw, &self.request.policy)
    }

    fn show_missing_alert(&self, title: &str, message: &str) {
        let body = gtk::Label::new(Some(message));
        body.set_wrap(true);
        body.set_xalign(0.0);
        let weak = self.me.borrow().clone();
        let alert = dialogs::staying(self.window.upcast_ref(), title, body.upcast_ref(), &[("OK", true)], move |_| {
            if let Some(this) = weak.upgrade() {
                this.focus_name_entry();
            }
            true
        });
        self.track_child_dialog(alert);
    }

    fn confirm_open_directory(&self) {
        let typed = self.name_entry.text();
        let trimmed = typed.trim();
        if self.name_edited_by_user.get() && !trimmed.is_empty() {
            let (tokens, quoted) = parse_typed_names(trimmed, self.request.multiple);
            if tokens.is_empty() {
                return;
            }
            let Some(resolved) = tokens.iter().map(|tok| self.resolve_typed(tok)).collect::<Option<Vec<PathBuf>>>()
            else {
                self.show_missing_alert(
                    "Folder not found",
                    &format!("The path \"{trimmed}\" does not exist. Check the folder name and try again."),
                );
                return;
            };
            if self.request.policy.allow_nonexistent || resolved.iter().all(|p| p.is_dir()) {
                self.accept_paths(&resolved, quoted);
            } else {
                self.show_missing_alert(
                    "Folder not found",
                    &format!("The folder \"{trimmed}\" does not exist. Check the folder name and try again."),
                );
            }
            return;
        }
        let selected_dirs: Vec<PathBuf> =
            self.tab.selected().into_iter().filter(|item| item.is_dir).filter_map(|item| item.path.clone()).collect();
        let paths = if selected_dirs.is_empty() {
            vec![self.current_dir()]
        } else if self.request.multiple {
            selected_dirs
        } else {
            vec![selected_dirs[0].clone()]
        };
        self.accept_paths(&paths, false);
    }

    fn confirm_open_file(&self) {
        let typed = self.name_entry.text();
        let trimmed = typed.trim();
        if self.name_edited_by_user.get() && !trimmed.is_empty() {
            self.confirm_open_typed(trimmed);
            return;
        }
        let selected = self.tab.selected();
        let selected_files: Vec<PathBuf> =
            selected.iter().filter(|i| !i.is_dir).filter_map(|i| i.path.clone()).collect();
        if !selected_files.is_empty() {
            let paths = if self.request.multiple { selected_files } else { vec![selected_files[0].clone()] };
            self.accept_paths(&paths, false);
            return;
        }
        if selected.len() == 1 && selected[0].is_dir {
            let target = selected[0].target_uri.clone().unwrap_or_else(|| selected[0].uri.clone());
            if let Some(place) = chooser_nav_target(Place::Folder(target), &self.services.dirs.home) {
                self.tab.navigate(place);
            }
            return;
        }
        if !trimmed.is_empty() {
            self.confirm_open_typed(trimmed);
        }
    }

    fn confirm_open_typed(&self, trimmed: &str) {
        let (tokens, quoted) = parse_typed_names(trimmed, self.request.multiple);
        if tokens.is_empty() {
            return;
        }
        let filter = self.current_filter();
        if tokens.len() == 1 {
            let Some(candidate) = self.resolve_typed(&tokens[0]) else {
                self.show_missing_alert(
                    "File not found",
                    &format!("\"{}\" could not be found. Check the path and try again.", tokens[0]),
                );
                return;
            };
            if candidate.is_dir() {
                self.set_name_entry_auto("");
                self.tab.navigate(Place::path(&candidate));
                self.focus_name_entry();
                return;
            }
            if candidate.exists() {
                self.accept_paths(&[candidate], quoted);
                return;
            }
            if !quoted
                && let Some(with_ext) = resolve_open_with_extensions(
                    &candidate,
                    filter.as_ref(),
                    self.request.policy.default_ext.as_deref(),
                    &self.request.policy,
                )
            {
                self.accept_paths(&[with_ext], false);
                return;
            }
            if self.request.policy.allow_nonexistent {
                self.accept_paths(&[candidate], quoted);
                return;
            }
            self.show_missing_alert(
                "File not found",
                &format!("\"{}\" could not be found. Check the file name and try again.", tokens[0]),
            );
            return;
        }
        let Some(resolved) = tokens
            .iter()
            .map(|tok| {
                let path = self.resolve_typed(tok)?;
                if path.exists() || quoted {
                    Some(path)
                } else {
                    resolve_open_with_extensions(
                        &path,
                        filter.as_ref(),
                        self.request.policy.default_ext.as_deref(),
                        &self.request.policy,
                    )
                    .or(Some(path))
                }
            })
            .collect::<Option<Vec<PathBuf>>>()
        else {
            self.show_missing_alert(
                "File not found",
                &format!("One or more paths in \"{trimmed}\" are invalid. Check the names and try again."),
            );
            return;
        };
        if self.request.policy.allow_nonexistent || resolved.iter().all(|p| p.exists() && !p.is_dir()) {
            self.accept_paths(&resolved, quoted);
        } else {
            self.show_missing_alert(
                "File not found",
                &format!("One or more files in \"{trimmed}\" could not be found. Check the names and try again."),
            );
        }
    }

    fn confirm_save_file(&self) {
        let typed = self.name_entry.text();
        let trimmed = typed.trim();
        if trimmed.is_empty() {
            return;
        }
        let (tokens, quoted) = parse_typed_names(trimmed, false);
        let Some(clean) = tokens.first() else { return };
        let selected = self.tab.selected();
        let selected_file =
            selected.iter().find(|i| !i.is_dir).and_then(|i| i.path.as_deref().map(|p| (i.name.as_str(), p)));
        let filter = self.current_filter();
        let default_ext = if self.request.policy.caller_handles_extension || quoted {
            None
        } else {
            filter.as_ref().and_then(FileFilter::default_extension)
        };
        let Some(candidate) = resolve_save_candidate(
            matches!(self.tab.place(), Place::Search { .. }),
            &self.current_dir(),
            selected_file,
            clean,
            default_ext,
            &self.request.policy,
        ) else {
            self.show_missing_alert(
                "Path not found",
                &format!("The path \"{clean}\" is invalid or the drive does not exist. Check the name and try again."),
            );
            return;
        };
        self.confirm_save_path(candidate, quoted);
    }

    fn confirm_save_path(&self, candidate: PathBuf, quoted: bool) {
        if candidate.is_dir() {
            self.set_name_entry_auto("");
            self.tab.navigate(Place::path(&candidate));
            self.focus_name_entry();
            return;
        }
        if self.request.policy.caller_handles_overwrite {
            self.accept_paths(&[candidate], quoted);
            return;
        }
        if !save_candidate_parent_exists(&candidate) {
            let missing = candidate
                .parent()
                .map_or_else(|| candidate.to_string_lossy().into_owned(), |d| d.to_string_lossy().into_owned());
            self.show_missing_alert(
                "Folder not found",
                &format!("The folder \"{missing}\" does not exist. Choose an existing folder and try again."),
            );
            return;
        }
        if candidate.exists() {
            let file_name = candidate
                .file_name()
                .map_or_else(|| candidate.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let body = gtk::Label::new(Some(&format!(
                "\"{file_name}\" already exists in this folder. Do you want to replace it?"
            )));
            body.set_wrap(true);
            body.set_xalign(0.0);
            let weak = self.me.borrow().clone();
            let target = candidate.clone();
            let prompt = dialogs::staying(
                self.window.upcast_ref(),
                "Replace existing file?",
                body.upcast_ref(),
                &[("Cancel", false), ("Replace", true)],
                move |pressed| {
                    if pressed == Some(1)
                        && let Some(this) = weak.upgrade()
                    {
                        this.accept_paths(std::slice::from_ref(&target), quoted);
                    }
                    true
                },
            );
            self.track_child_dialog(prompt);
            return;
        }
        self.accept_paths(&[candidate], quoted);
    }

    fn confirm_save_files(&self) {
        let folder = self
            .tab
            .selected()
            .into_iter()
            .find(|item| item.is_dir)
            .and_then(|item| item.path.clone())
            .unwrap_or_else(|| self.current_dir());
        let resolved = portal::resolve_save_files(&folder, &self.request.save_files);
        self.accept_paths(&resolved, false);
    }

    fn prompt_new_folder(&self) {
        let entry = gtk::Entry::builder().placeholder_text("Folder name").hexpand(true).build();
        let weak = self.me.borrow().clone();
        let entry_ref = entry.clone();
        let prompt = dialogs::staying(
            self.window.upcast_ref(),
            "New Folder",
            entry.upcast_ref(),
            &[("Cancel", false), ("Create", true)],
            move |pressed| {
                if pressed != Some(1) {
                    return true;
                }
                let name = entry_ref.text();
                let trimmed = name.trim();
                if trimmed.is_empty() || trimmed.contains('/') {
                    return false;
                }
                if let Some(this) = weak.upgrade() {
                    let target = this.current_dir().join(trimmed);
                    if std::fs::create_dir(&target).is_ok() {
                        this.tab.navigate(Place::path(&target));
                    }
                }
                true
            },
        );
        self.track_child_dialog(prompt);
    }

    fn accept_paths(&self, paths: &[PathBuf], quoted: bool) {
        let uris = portal::normalize_file_uris(paths);
        if uris.is_empty() {
            return;
        }
        let choices = self.choice_controls.iter().map(ChoiceControl::value).collect();
        let outcome = ChooserOutcome::Accepted {
            uris,
            current_filter: self.current_filter(),
            choices,
            writable: self.request.kind == ChooserKind::OpenFile,
            quoted,
        };
        self.finish_and_close(outcome);
    }

    fn cancel(&self) {
        self.finish_and_close(ChooserOutcome::Cancelled);
    }

    /// Hide and destroy the Wayland toplevel before emitting the D-Bus reply so the compositor
    /// immediately returns keyboard focus to the calling app's parent window.
    fn finish_and_close(&self, outcome: ChooserOutcome) {
        let done = self.done.borrow_mut().take();
        self.closed_by_portal.set(true);
        self.close_child_dialog();
        let display = WidgetExt::display(&self.window);
        self.window.set_visible(false);
        self.window.close();
        display.flush();
        if let Some(done) = done {
            done(outcome);
        }
    }

    fn finish(&self, outcome: ChooserOutcome) {
        if let Some(done) = self.done.borrow_mut().take() {
            done(outcome);
        }
    }
}

#[allow(unsafe_code)] // two GTK 4 Wayland C API calls guarded by GType check and NUL-free CString
fn attach_wayland_parent(window: &gtk::ApplicationWindow, handle: &str) -> bool {
    use std::ffi::{CString, c_char, c_void};

    use gtk::glib::translate::ToGlibPtr;

    unsafe extern "C" {
        fn gdk_wayland_toplevel_get_type() -> glib::ffi::GType;
        fn gdk_wayland_toplevel_set_transient_for_exported(
            toplevel: *mut c_void,
            parent_handle_str: *const c_char,
        ) -> glib::ffi::gboolean;
    }

    let Some(surface) = window.surface() else { return false };
    let Ok(c_handle) = CString::new(handle) else { return false };
    let ptr: *mut gdk::ffi::GdkSurface = surface.to_glib_none().0;
    // SAFETY: `ptr` is a live `GdkSurface` owned by `surface` for the duration of this call; we verify its
    // runtime GType is `GdkWaylandToplevel` before passing it with a NUL-terminated UTF-8 handle string.
    unsafe {
        let wl_type = gdk_wayland_toplevel_get_type();
        if glib::gobject_ffi::g_type_check_instance_is_a(ptr.cast(), wl_type) == 0 {
            return false;
        }
        gdk_wayland_toplevel_set_transient_for_exported(ptr.cast(), c_handle.as_ptr()) != 0
    }
}

/// Parse user-typed filename text into one or more path tokens plus whether double quotes were used.
fn parse_typed_names(trimmed: &str, allow_multiple: bool) -> (Vec<String>, bool) {
    if trimmed.is_empty() {
        return (Vec::new(), false);
    }
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && !inner.contains('"')
    {
        let clean = inner.trim();
        return if clean.is_empty() { (Vec::new(), true) } else { (vec![clean.to_owned()], true) };
    }
    if allow_multiple && trimmed.starts_with('"') {
        let mut tokens = Vec::new();
        let mut chars = trimmed.chars().peekable();
        let mut ok = true;
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() {
                chars.next();
                continue;
            }
            if ch != '"' {
                ok = false;
                break;
            }
            chars.next();
            let mut item = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '"' {
                    closed = true;
                    break;
                }
                item.push(next);
            }
            if !closed {
                ok = false;
                break;
            }
            if !item.is_empty() {
                tokens.push(item);
            }
        }
        if ok && !tokens.is_empty() {
            return (tokens, true);
        }
    }
    (vec![trimmed.to_owned()], false)
}

fn infer_dosdevices(current_dir: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        let nested = dir.join("dosdevices");
        if nested.is_dir() {
            return Some(nested);
        }
        if dir.is_dir() {
            return Some(dir.to_path_buf());
        }
    }
    for ancestor in current_dir.ancestors() {
        if ancestor.file_name().is_some_and(|n| n == "drive_c")
            && let Some(parent) = ancestor.parent()
        {
            let dos = parent.join("dosdevices");
            if dos.is_dir() {
                return Some(dos);
            }
        }
    }
    None
}

fn drive_root_for(drive: char, current_dir: &Path, wine_dosdevices: Option<&Path>) -> Option<PathBuf> {
    let lower = drive.to_ascii_lowercase();
    if let Some(dos) = infer_dosdevices(current_dir, wine_dosdevices) {
        let link = dos.join(format!("{lower}:"));
        if let Ok(target) = std::fs::canonicalize(&link) {
            return Some(target);
        }
        if let Ok(raw_target) = std::fs::read_link(&link) {
            let joined = if raw_target.is_absolute() { raw_target } else { dos.join(raw_target) };
            return Some(normalize_lexical(&joined));
        }
    }
    if lower == 'z' {
        return Some(PathBuf::from("/"));
    }
    None
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::RootDir => out.push("/"),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let _ = out.pop();
            }
            std::path::Component::Normal(seg) => out.push(seg),
            std::path::Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("/") } else { out }
}

fn resolve_windows_segments(base: &Path, segments: &[&str]) -> PathBuf {
    let mut cur = normalize_lexical(base);
    let mut idx = 0;
    while idx < segments.len() {
        let seg = segments[idx];
        idx += 1;
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            let _ = cur.pop();
            continue;
        }
        let exact = cur.join(seg);
        if exact.symlink_metadata().is_ok() {
            cur = exact;
            continue;
        }
        let matched = std::fs::read_dir(&cur).ok().and_then(|entries| {
            entries.flatten().find_map(|entry| {
                let name = entry.file_name();
                let name_str = name.to_str()?;
                if name_str.eq_ignore_ascii_case(seg) || name_str.to_lowercase() == seg.to_lowercase() {
                    Some(entry.path())
                } else {
                    None
                }
            })
        });
        if let Some(found) = matched {
            cur = found;
        } else {
            cur.push(seg);
            for rest in &segments[idx..] {
                if !rest.is_empty() && *rest != "." {
                    if *rest == ".." {
                        let _ = cur.pop();
                    } else {
                        cur.push(rest);
                    }
                }
            }
            break;
        }
    }
    cur
}

fn resolve_entry_path(current_dir: &Path, typed: &str, policy: &ChooserPolicy) -> Option<PathBuf> {
    if policy.path_syntax == PathSyntax::Windows {
        let wine_dosdevices = policy.wine_dosdevices.as_deref();
        let bytes = typed.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = char::from(bytes[0]);
            let rest = &typed[2..];
            if rest.contains(':') {
                return None;
            }
            let rooted = rest.starts_with('\\') || rest.starts_with('/');
            let root = drive_root_for(drive, current_dir, wine_dosdevices)?;
            let base = if rooted || !current_dir.starts_with(&root) { root } else { current_dir.to_path_buf() };
            let segs: Vec<&str> = rest.split(['\\', '/']).collect();
            return Some(resolve_windows_segments(&base, &segs));
        }
        if typed.contains(':') {
            return None;
        }
        if let Some(rest) = typed.strip_prefix('\\') {
            let root = current_dir
                .ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == "drive_c"))
                .map(Path::to_path_buf)
                .or_else(|| drive_root_for('c', current_dir, wine_dosdevices))
                .unwrap_or_else(|| PathBuf::from("/"));
            let segs: Vec<&str> = rest.split(['\\', '/']).collect();
            return Some(resolve_windows_segments(&root, &segs));
        }
        if !typed.starts_with('/') {
            let segs: Vec<&str> = typed.split(['\\', '/']).collect();
            return Some(resolve_windows_segments(current_dir, &segs));
        }
    }
    let path = Path::new(typed);
    let joined = if path.is_absolute() { path.to_path_buf() } else { current_dir.join(path) };
    Some(normalize_lexical(&joined))
}

/// Try appending the active filter's concrete extensions (e.g. `*.txt`) and optional caller `default_ext`
/// when an unquoted Open filename does not exist as typed, matching Windows 11 `GetOpenFileName` / `IFileOpenDialog`.
fn resolve_open_with_extensions(
    candidate: &Path,
    filter: Option<&FileFilter>,
    default_ext: Option<&str>,
    policy: &ChooserPolicy,
) -> Option<PathBuf> {
    let parent = candidate.parent()?;
    let name = candidate.file_name()?.to_str()?;
    if name.is_empty() || name.ends_with('.') {
        return None;
    }
    let mut exts: Vec<&str> = filter.map_or_default(FileFilter::concrete_extensions);
    if let Some(def) = default_ext.map(|e| e.trim().trim_start_matches('.')).filter(|e| !e.is_empty())
        && !exts.iter().any(|existing| existing.eq_ignore_ascii_case(def))
    {
        exts.push(def);
    }
    for ext in exts {
        let with_ext_name = format!("{name}.{ext}");
        let trial = if policy.path_syntax == PathSyntax::Windows {
            resolve_windows_segments(parent, &[&with_ext_name])
        } else {
            parent.join(&with_ext_name)
        };
        if trial.is_file() {
            return Some(trial);
        }
    }
    None
}

fn build_header(request: &ChooserRequest) -> HeaderWidgets {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.add_css_class("explorer-navbar");
    bar.add_css_class("explorer-chooser-header");

    let back_btn = chrome::icon_button("NavBack", strings::BACK, None);
    let forward_btn = chrome::icon_button("NavForward", strings::FORWARD, None);
    let up_btn = chrome::icon_button("NavUp", strings::UP, None);
    for btn in [&back_btn, &forward_btn, &up_btn] {
        btn.add_css_class("explorer-nav-button");
        bar.append(btn);
    }

    let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    crumbs.add_css_class("explorer-breadcrumbs");
    crumbs.set_valign(gtk::Align::Center);
    let crumb_scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .child(&crumbs)
        .build();

    let path_entry = gtk::Entry::builder().placeholder_text(strings::PATH_PLACEHOLDER).hexpand(true).build();
    let search_entry = gtk::Entry::builder().placeholder_text("Search this folder").hexpand(true).build();
    let path_stack = gtk::Stack::new();
    path_stack.add_css_class("explorer-omnibar");
    path_stack.set_hexpand(true);
    path_stack.set_valign(gtk::Align::Center);
    path_stack.add_named(&crumb_scroller, Some("crumbs"));
    path_stack.add_named(&path_entry, Some("edit"));
    path_stack.add_named(&search_entry, Some("search"));
    bar.append(&path_stack);

    let search_btn = chrome::icon_button("Omnibar.Search", strings::SEARCH, None);
    search_btn.add_css_class("explorer-nav-button");
    bar.append(&search_btn);

    let new_folder_btn = if request.kind != ChooserKind::OpenFile || request.directory {
        let btn = chrome::icon_button("New.Item", "New Folder", None);
        btn.add_css_class("explorer-nav-button");
        bar.append(&btn);
        Some(btn)
    } else {
        None
    };

    let layout_btn = chrome::icon_button("IconLayout.Grid", "Switch View", None);
    layout_btn.add_css_class("explorer-nav-button");
    bar.append(&layout_btn);

    HeaderWidgets {
        bar,
        back_btn,
        forward_btn,
        up_btn,
        crumb_scroller,
        crumbs,
        path_entry,
        search_entry,
        path_stack,
        search_btn,
        new_folder_btn,
        layout_btn,
    }
}

fn build_footer(request: &ChooserRequest) -> FooterWidgets {
    let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bar.add_css_class("explorer-chooser-footer");

    let choice_controls = build_choices_row(&bar, &request.choices);

    let input_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let field_label =
        if request.directory || request.kind == ChooserKind::SaveFiles { "Folder:" } else { "File name:" };
    let label = gtk::Label::new(Some(field_label));
    label.add_css_class("explorer-chooser-label");
    input_row.append(&label);

    let name_entry = gtk::Entry::builder().hexpand(true).build();
    name_entry.update_property(&[gtk::accessible::Property::Label(field_label)]);
    if let Some(initial) = request.initial_name() {
        name_entry.set_text(&initial);
    }
    if request.kind == ChooserKind::SaveFiles {
        name_entry.set_editable(false);
    }
    input_row.append(&name_entry);

    let filter_drop = if !request.filters.is_empty() && !request.directory && request.kind != ChooserKind::SaveFiles {
        let names: Vec<&str> = request.filters.iter().map(|f| f.name.as_str()).collect();
        let drop_down = gtk::DropDown::from_strings(&names);
        drop_down.add_css_class("explorer-chooser-filter");
        neodesk_core::a11y::label_dropdown(&drop_down, "File filter", None);
        if let Some(idx) = request.current_filter.and_then(|i| u32::try_from(i).ok()) {
            drop_down.set_selected(idx);
        }
        input_row.append(&drop_down);
        Some(drop_down)
    } else {
        None
    };

    bar.append(&input_row);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.add_css_class("explorer-chooser-button");
    let primary_btn = gtk::Button::with_label(request.primary_label());
    primary_btn.add_css_class("explorer-chooser-button");
    primary_btn.add_css_class("suggested-action");
    buttons.append(&cancel_btn);
    buttons.append(&primary_btn);
    bar.append(&buttons);

    FooterWidgets { bar, name_entry, filter_drop, cancel_btn, primary_btn, choice_controls }
}

fn build_choices_row(bar: &gtk::Box, choices: &[ChoiceOption]) -> Vec<ChoiceControl> {
    if choices.is_empty() {
        return Vec::new();
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("explorer-chooser-choices");
    let mut controls = Vec::with_capacity(choices.len());
    for choice in choices {
        if choice.options.is_empty() {
            let check = gtk::CheckButton::with_label(&choice.label);
            check.set_active(choice.initial.eq_ignore_ascii_case("true"));
            row.append(&check);
            controls.push(ChoiceControl::Check { id: choice.id.clone(), widget: check });
        } else {
            let lbl = gtk::Label::new(Some(&choice.label));
            lbl.add_css_class("explorer-chooser-label");
            let labels: Vec<&str> = choice.options.iter().map(|(_, l)| l.as_str()).collect();
            let ids: Vec<String> = choice.options.iter().map(|(id, _)| id.clone()).collect();
            let dd = gtk::DropDown::from_strings(&labels);
            neodesk_core::a11y::label_dropdown_with(&dd, &lbl, None);
            if let Some(pos) = ids.iter().position(|id| id == &choice.initial).and_then(|i| u32::try_from(i).ok()) {
                dd.set_selected(pos);
            }
            row.append(&lbl);
            row.append(&dd);
            controls.push(ChoiceControl::DropDown { id: choice.id.clone(), option_ids: ids, widget: dd });
        }
    }
    bar.append(&row);
    controls
}

fn resolve_save_candidate(
    in_search: bool,
    current_dir: &Path,
    selected_file: Option<(&str, &Path)>,
    trimmed: &str,
    default_ext: Option<&str>,
    policy: &ChooserPolicy,
) -> Option<PathBuf> {
    if in_search
        && let Some((sel_name, sel_path)) = selected_file
        && sel_name == trimmed
    {
        return Some(sel_path.to_path_buf());
    }
    let mut candidate = resolve_entry_path(current_dir, trimmed, policy)?;
    if !candidate.is_dir()
        && candidate.extension().is_none()
        && !trimmed.ends_with('.')
        && let Some(ext) = default_ext
        && let Some(name) = candidate.file_name().and_then(|n| n.to_str())
    {
        candidate.set_file_name(format!("{name}.{ext}"));
    }
    Some(candidate)
}

fn is_local_dir_uri(uri: &str) -> bool {
    gio::File::for_uri(uri).path().is_some_and(|path| path.is_dir())
}

fn chooser_nav_target(place: Place, home: &Path) -> Option<Place> {
    match place {
        Place::Home => home.is_dir().then(|| Place::path(home)),
        Place::Folder(uri) => is_local_dir_uri(&uri).then_some(Place::Folder(uri)),
        Place::Search { root, query } => is_local_dir_uri(&root).then_some(Place::Search { root, query }),
        Place::Settings | Place::Network(_) => None,
    }
}

fn save_candidate_parent_exists(candidate: &Path) -> bool {
    candidate.parent().is_some_and(Path::is_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_save_candidate_preserves_search_result_parent_and_applies_default_ext() {
        let root = Path::new("/tmp/docs");
        let nested = Path::new("/tmp/docs/A/report.txt");
        let posix = ChooserPolicy::default();
        let win = ChooserPolicy { path_syntax: PathSyntax::Windows, ..ChooserPolicy::default() };

        assert_eq!(
            resolve_save_candidate(true, root, Some(("report.txt", nested)), "report.txt", Some("txt"), &posix),
            Some(nested.to_path_buf())
        );
        assert_eq!(
            resolve_save_candidate(true, root, Some(("report.txt", nested)), "other", Some("txt"), &posix),
            Some(PathBuf::from("/tmp/docs/other.txt"))
        );
        assert_eq!(
            resolve_save_candidate(false, root, None, "draft", Some("md"), &posix),
            Some(PathBuf::from("/tmp/docs/draft.md"))
        );
        assert_eq!(
            resolve_save_candidate(false, root, None, "draft.", Some("md"), &posix),
            Some(PathBuf::from("/tmp/docs/draft."))
        );
        assert_eq!(resolve_save_candidate(false, root, None, "new", None, &win), Some(PathBuf::from("/tmp/docs/new")));
    }

    #[test]
    fn parse_typed_names_handles_single_and_multi_quotes() {
        assert_eq!(parse_typed_names("\"quoted.zz\"", false), (vec!["quoted.zz".to_owned()], true));
        assert_eq!(parse_typed_names("two words.txt", true), (vec!["two words.txt".to_owned()], false));
        assert_eq!(
            parse_typed_names("\"one.txt\" \"two words.txt\"", true),
            (vec!["one.txt".to_owned(), "two words.txt".to_owned()], true)
        );
        assert_eq!(parse_typed_names("\"\"", false), (Vec::<String>::new(), true));
    }

    #[test]
    fn resolve_entry_path_handles_windows_relative_drive_missing_drive_and_colons() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive_c = dir.path().join("drive_c");
        let dosdevices = dir.path().join("dosdevices");
        let win_dir = drive_c.join("windows");
        let work_dir = drive_c.join("fdq").join("fdt");
        std::fs::create_dir_all(&win_dir).expect("mkdir windows");
        std::fs::create_dir_all(&work_dir).expect("mkdir fdt");
        std::fs::create_dir_all(&dosdevices).expect("mkdir dosdevices");
        std::fs::write(win_dir.join("win.ini"), b"[fonts]\n").expect("write win.ini");
        std::fs::write(work_dir.join("one.txt"), b"one\n").expect("write one.txt");
        std::os::unix::fs::symlink("../drive_c", dosdevices.join("c:")).expect("symlink c:");

        let policy = ChooserPolicy {
            path_syntax: PathSyntax::Windows,
            wine_dosdevices: Some(dosdevices),
            ..ChooserPolicy::default()
        };

        assert_eq!(resolve_entry_path(&work_dir, r"..\up", &policy), Some(drive_c.join("fdq").join("up")));
        assert_eq!(resolve_entry_path(&work_dir, r"C:\Windows\win.ini", &policy), Some(win_dir.join("win.ini")));
        assert_eq!(resolve_entry_path(&work_dir, "NEW.TXT", &policy), Some(work_dir.join("NEW.TXT")));
        assert_eq!(resolve_entry_path(&work_dir, "new.", &policy), Some(work_dir.join("new.")));
        assert_eq!(resolve_entry_path(&work_dir, r"Q:\x.txt", &policy), None);
        assert_eq!(resolve_entry_path(&work_dir, "bad:name.txt", &policy), None);
        assert_eq!(resolve_entry_path(&work_dir, r"C:\bad:name.txt", &policy), None);

        // Even if the prefix root itself is passed instead of prefix/dosdevices, infer_dosdevices finds dosdevices.
        let prefix_policy = ChooserPolicy {
            path_syntax: PathSyntax::Windows,
            wine_dosdevices: Some(dir.path().to_path_buf()),
            ..ChooserPolicy::default()
        };
        assert_eq!(resolve_entry_path(&work_dir, r"C:\windows\win.ini", &prefix_policy), Some(win_dir.join("win.ini")));

        // Open extension fallback finds existing one.txt when user types "one" with *.txt filter or default_ext.
        let txt_filter = FileFilter {
            name: "Text files (*.txt)".to_owned(),
            rules: vec![portal::FilterRule::Glob("*.txt".to_owned())],
        };
        assert_eq!(
            resolve_open_with_extensions(&work_dir.join("one"), Some(&txt_filter), None, &policy),
            Some(work_dir.join("one.txt"))
        );
        assert_eq!(
            resolve_open_with_extensions(&work_dir.join("ONE"), None, Some("txt"), &policy),
            Some(work_dir.join("one.txt"))
        );
        assert_eq!(resolve_open_with_extensions(&work_dir.join("missing"), Some(&txt_filter), None, &policy), None);
    }

    #[test]
    fn chooser_nav_target_rejects_nonlocal_and_missing_folders() {
        let dir = std::env::temp_dir();
        let valid_uri = gio::File::for_path(&dir).uri().to_string();

        assert_eq!(chooser_nav_target(Place::Home, &dir), Some(Place::path(&dir)));
        assert_eq!(chooser_nav_target(Place::Folder(valid_uri.clone()), &dir), Some(Place::Folder(valid_uri.clone())));
        assert_eq!(
            chooser_nav_target(Place::Search { root: valid_uri.clone(), query: "q".into() }, &dir),
            Some(Place::Search { root: valid_uri, query: "q".into() })
        );
        assert_eq!(chooser_nav_target(Place::Folder("smb://server/share".into()), &dir), None);
        assert_eq!(chooser_nav_target(Place::Folder("trash:///".into()), &dir), None);
        assert_eq!(
            chooser_nav_target(Place::Search { root: "smb://server/share".into(), query: "q".into() }, &dir),
            None
        );
        assert_eq!(chooser_nav_target(Place::Folder("file:///nonexistent-neodesk-chooser-dir".into()), &dir), None);
        assert_eq!(chooser_nav_target(Place::Settings, &dir), None);
    }

    #[test]
    fn save_candidate_parent_exists_rejects_missing_parent_dirs() {
        let dir = std::env::temp_dir();
        assert!(save_candidate_parent_exists(&dir.join("report.txt")));
        assert!(!save_candidate_parent_exists(&dir.join("nonexistent-neodesk-subdir/report.txt")));
    }
}
