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
use crate::portal::{self, ChoiceOption, ChooserKind, ChooserOutcome, ChooserRequest, FileFilter};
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
    closed_by_portal: Cell<bool>,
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
            closed_by_portal: Cell::new(false),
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

        if let Some(parent_handle) = this.request.wayland_parent_handle().map(str::to_owned) {
            this.window.connect_map(move |win| {
                let _ = attach_wayland_parent(win, &parent_handle);
            });
        }

        let start_dir = this.request.initial_folder().unwrap_or_else(|| this.services.dirs.home.clone());
        this.tab.navigate(Place::path(&start_dir));
        this.sync_primary_sensitivity();
        this.window.present();
        if this.request.kind == ChooserKind::SaveFile {
            this.focus_save_name();
        } else {
            this.tab.focus_view();
        }
        this
    }

    /// Close the window because the portal invoked `org.freedesktop.impl.portal.Request.Close()`.
    pub fn close_from_portal(&self) {
        self.closed_by_portal.set(true);
        self.done.borrow_mut().take();
        self.window.close();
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
                Event::Activated(item) => this.on_activated(&item),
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
        if self.request.directory || self.request.kind == ChooserKind::SaveFiles {
            let dir = self.current_dir();
            let label = dir
                .file_name()
                .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            self.name_entry.set_text(&label);
        }
        self.sync_primary_sensitivity();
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
                    self.name_entry.set_text(&folder.name);
                } else {
                    let dir = self.current_dir();
                    let label = dir
                        .file_name()
                        .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                    self.name_entry.set_text(&label);
                }
            }
            ChooserKind::OpenFile => {
                let files: Vec<&str> = selected.iter().filter(|i| !i.is_dir).map(|i| i.name.as_str()).collect();
                if files.len() == 1 {
                    self.name_entry.set_text(files[0]);
                } else if files.len() > 1 {
                    let quoted: Vec<String> = files.iter().map(|n| format!("\"{n}\"")).collect();
                    self.name_entry.set_text(&quoted.join(" "));
                }
            }
            ChooserKind::SaveFile => {
                if let Some(file) = selected.iter().find(|i| !i.is_dir) {
                    self.name_entry.set_text(&file.name);
                }
            }
            ChooserKind::SaveFiles => {
                if let Some(folder) = selected.iter().find(|i| i.is_dir) {
                    self.name_entry.set_text(&folder.name);
                }
            }
        }
        self.sync_primary_sensitivity();
    }

    fn on_activated(&self, item: &Rc<Item>) {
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
            self.accept_paths(std::slice::from_ref(path));
        } else if self.request.kind == ChooserKind::SaveFile {
            self.name_entry.set_text(&item.name);
            if let Some(path) = &item.path {
                self.confirm_save_path(path.clone());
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

    fn focus_save_name(&self) {
        let text = self.name_entry.text();
        let stem_end = text
            .rfind('.')
            .filter(|&dot| dot > 0)
            .and_then(|dot| i32::try_from(text[..dot].chars().count()).ok())
            .unwrap_or(-1);
        self.name_entry.grab_focus();
        self.name_entry.select_region(0, stem_end);
    }

    fn confirm(&self) {
        match self.request.kind {
            ChooserKind::OpenFile if self.request.directory => self.confirm_open_directory(),
            ChooserKind::OpenFile => self.confirm_open_file(),
            ChooserKind::SaveFile => self.confirm_save_file(),
            ChooserKind::SaveFiles => self.confirm_save_files(),
        }
    }

    fn confirm_open_directory(&self) {
        let selected_dirs: Vec<PathBuf> =
            self.tab.selected().into_iter().filter(|item| item.is_dir).filter_map(|item| item.path.clone()).collect();
        let paths = if selected_dirs.is_empty() {
            vec![self.current_dir()]
        } else if self.request.multiple {
            selected_dirs
        } else {
            vec![selected_dirs[0].clone()]
        };
        self.accept_paths(&paths);
    }

    fn confirm_open_file(&self) {
        let selected = self.tab.selected();
        let selected_files: Vec<PathBuf> =
            selected.iter().filter(|i| !i.is_dir).filter_map(|i| i.path.clone()).collect();
        if !selected_files.is_empty() {
            let paths = if self.request.multiple { selected_files } else { vec![selected_files[0].clone()] };
            self.accept_paths(&paths);
            return;
        }
        if selected.len() == 1 && selected[0].is_dir {
            let target = selected[0].target_uri.clone().unwrap_or_else(|| selected[0].uri.clone());
            if let Some(place) = chooser_nav_target(Place::Folder(target), &self.services.dirs.home) {
                self.tab.navigate(place);
            }
            return;
        }
        let typed = self.name_entry.text();
        let trimmed = typed.trim();
        if trimmed.is_empty() {
            return;
        }
        let candidate = resolve_entry_path(&self.current_dir(), trimmed);
        if candidate.is_dir() {
            self.tab.navigate(Place::path(&candidate));
        } else if candidate.exists() {
            self.accept_paths(&[candidate]);
        }
    }

    fn confirm_save_file(&self) {
        let typed = self.name_entry.text();
        let trimmed = typed.trim();
        if trimmed.is_empty() {
            return;
        }
        let selected = self.tab.selected();
        let selected_file =
            selected.iter().find(|i| !i.is_dir).and_then(|i| i.path.as_deref().map(|p| (i.name.as_str(), p)));
        let filter = self.current_filter();
        let default_ext = filter.as_ref().and_then(FileFilter::default_extension);
        let candidate = resolve_save_candidate(
            matches!(self.tab.place(), Place::Search { .. }),
            &self.current_dir(),
            selected_file,
            trimmed,
            default_ext,
        );
        self.confirm_save_path(candidate);
    }

    fn confirm_save_path(&self, candidate: PathBuf) {
        if candidate.is_dir() {
            self.tab.navigate(Place::path(&candidate));
            return;
        }
        if !save_candidate_parent_exists(&candidate) {
            let missing = candidate
                .parent()
                .map_or_else(|| candidate.to_string_lossy().into_owned(), |d| d.to_string_lossy().into_owned());
            let body = gtk::Label::new(Some(&format!(
                "The folder \"{missing}\" does not exist. Choose an existing folder and try again."
            )));
            body.set_wrap(true);
            body.set_xalign(0.0);
            dialogs::staying(self.window.upcast_ref(), "Folder not found", body.upcast_ref(), &[("OK", true)], |_| {
                true
            });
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
            dialogs::staying(
                self.window.upcast_ref(),
                "Replace existing file?",
                body.upcast_ref(),
                &[("Cancel", false), ("Replace", true)],
                move |pressed| {
                    if pressed == Some(1)
                        && let Some(this) = weak.upgrade()
                    {
                        this.accept_paths(std::slice::from_ref(&target));
                    }
                    true
                },
            );
            return;
        }
        self.accept_paths(&[candidate]);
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
        self.accept_paths(&resolved);
    }

    fn prompt_new_folder(&self) {
        let entry = gtk::Entry::builder().placeholder_text("Folder name").hexpand(true).build();
        let weak = self.me.borrow().clone();
        let entry_ref = entry.clone();
        dialogs::staying(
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
    }

    fn accept_paths(&self, paths: &[PathBuf]) {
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
        };
        self.finish(outcome);
        self.window.close();
    }

    fn cancel(&self) {
        self.finish(ChooserOutcome::Cancelled);
        self.window.close();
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

fn resolve_entry_path(current_dir: &Path, typed: &str) -> PathBuf {
    let path = Path::new(typed);
    if path.is_absolute() { path.to_path_buf() } else { current_dir.join(path) }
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
        .hscrollbar_policy(gtk::PolicyType::Automatic)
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
    if request.directory || request.kind == ChooserKind::SaveFiles {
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
) -> PathBuf {
    if in_search
        && let Some((sel_name, sel_path)) = selected_file
        && sel_name == trimmed
    {
        return sel_path.to_path_buf();
    }
    let mut candidate = resolve_entry_path(current_dir, trimmed);
    if !candidate.is_dir()
        && candidate.extension().is_none()
        && !trimmed.ends_with('.')
        && let Some(ext) = default_ext
        && let Some(name) = candidate.file_name().and_then(|n| n.to_str())
    {
        candidate.set_file_name(format!("{name}.{ext}"));
    }
    candidate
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

        assert_eq!(
            resolve_save_candidate(true, root, Some(("report.txt", nested)), "report.txt", Some("txt")),
            nested.to_path_buf()
        );
        assert_eq!(
            resolve_save_candidate(true, root, Some(("report.txt", nested)), "other", Some("txt")),
            PathBuf::from("/tmp/docs/other.txt")
        );
        assert_eq!(resolve_save_candidate(false, root, None, "draft", Some("md")), PathBuf::from("/tmp/docs/draft.md"));
        assert_eq!(resolve_save_candidate(false, root, None, "draft.", Some("md")), PathBuf::from("/tmp/docs/draft."));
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
