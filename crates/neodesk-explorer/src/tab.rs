// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! One tab: where it is, where it has been (NAV-01), and the page it shows: Home, a folder in Details or Grid
//! (VIEW-01, VIEW-05), search results (SRCH-01) or a message (VIEW-11). The folder is listed on a worker in chunks
//! and followed with a monitor, so items others add or remove appear by themselves (TRASH-05 for the Recycle Bin).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::address::Place;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::listing::{self, ListError};
use neodesk_explorer_core::options::{SortDirection, SortOption};
use neodesk_explorer_core::search::Search;
use neodesk_explorer_core::sorting::SortSettings;

use crate::model::ItemModel;
use crate::services::Services;
use crate::strings;
use crate::views::{self, Columns, RowHost};

/// How long typed letters add up to one name to jump to (VIEW-16), as Windows' type-ahead.
const TYPE_AHEAD: Duration = Duration::from_secs(1);

/// Details or Grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// VIEW-01.
    Details,
    /// VIEW-05.
    Grid,
}

/// What a tab tells its window.
pub enum Event {
    /// It is somewhere else now (or its listing finished): the title, breadcrumbs and buttons follow.
    Moved,
    /// The selection changed (the status bar and the toolbar follow).
    Selection,
    /// An item was opened (Enter, double click).
    Activated(Rc<Item>),
    /// Open this place in a new tab (middle click).
    NewTab(Place),
    /// The context menu for the current selection (None: empty space), at a point of `widget`.
    Menu(Option<Rc<Item>>, gtk::Widget, f64, f64),
    /// Renaming in place ended with a new name.
    Rename(Rc<Item>, String),
}

/// The Details view, its columns with the sort option each sets, and which set of columns it shows.
type Details = (gtk::ColumnView, Vec<(gtk::ColumnViewColumn, SortOption)>, Columns);
/// Where a tab's events go.
type EventHandler = Box<dyn Fn(&Rc<Tab>, Event)>;

/// A tab.
pub struct Tab {
    /// The page: "home", "folder" or "message".
    pub page: gtk::Stack,
    /// The folder's items.
    pub model: ItemModel,
    /// Their selection.
    pub selection: gtk::MultiSelection,
    scroller: gtk::ScrolledWindow,
    details: RefCell<Option<Details>>,
    grid: RefCell<Option<gtk::GridView>>,
    message: gtk::Label,
    /// Details or Grid.
    pub layout: Cell<Layout>,
    place: RefCell<Place>,
    back: RefCell<Vec<Place>>,
    forward: RefCell<Vec<Place>>,
    loading: RefCell<Option<gio::Cancellable>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    renaming: RefCell<Option<String>>,
    select_after: RefCell<Vec<String>>,
    typed: RefCell<(String, Option<std::time::Instant>)>,
    /// Whether the listing is complete.
    pub complete: Cell<bool>,
    services: Rc<Services>,
    events: RefCell<Option<EventHandler>>,
    me: RefCell<Weak<Tab>>,
}

impl RowHost for Tab {
    fn renaming(&self) -> Option<String> {
        self.renaming.borrow().clone()
    }

    fn rename_done(&self, item: &Rc<Item>, name: Option<String>) {
        if self.renaming.borrow().as_deref() != Some(item.uri.as_str()) {
            return; // already ended (Enter, then the entry lost its focus)
        }
        self.renaming.replace(None);
        if let Some(position) = self.model.position_of(&item.uri) {
            self.model.refresh(position);
        }
        self.focus_view();
        if let Some(name) = name.filter(|n| *n != item.edit_name && !n.trim().is_empty()) {
            self.emit(Event::Rename(Rc::clone(item), name));
        }
    }

    fn row_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64) {
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let item = self.model.get(position);
        self.emit(Event::Menu(item, widget.clone(), x, y));
    }

    fn row_middle(&self, position: u32) {
        if let Some(item) = self.model.get(position)
            && item.is_dir
        {
            self.emit(Event::NewTab(Place::Folder(item.target_uri.clone().unwrap_or_else(|| item.uri.clone()))));
        }
    }
}

impl Tab {
    /// A new tab showing `home` for the Home page.
    pub fn new(services: &Rc<Services>, home: &gtk::Widget) -> Rc<Self> {
        let model = ItemModel::default();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let scroller = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).build();
        scroller.add_css_class("explorer-layout");
        let message = gtk::Label::new(None);
        message.add_css_class("explorer-message");
        message.set_wrap(true);
        let page = gtk::Stack::new();
        page.set_hexpand(true);
        page.set_vexpand(true);
        page.add_named(home, Some("home"));
        page.add_named(&scroller, Some("folder"));
        page.add_named(&message, Some("message"));
        let tab = Rc::new(Self {
            page,
            model,
            selection,
            scroller,
            details: RefCell::default(),
            grid: RefCell::default(),
            message,
            layout: Cell::new(Layout::Details),
            place: RefCell::new(Place::Home),
            back: RefCell::default(),
            forward: RefCell::default(),
            loading: RefCell::default(),
            monitor: RefCell::default(),
            renaming: RefCell::default(),
            select_after: RefCell::default(),
            typed: RefCell::default(),
            complete: Cell::new(true),
            services: Rc::clone(services),
            events: RefCell::default(),
            me: RefCell::default(),
        });
        tab.me.replace(Rc::downgrade(&tab));
        let weak = Rc::downgrade(&tab);
        tab.selection.connect_selection_changed(move |_, _, _| {
            if let Some(tab) = weak.upgrade() {
                tab.emit(Event::Selection);
            }
        });
        tab.background_menu();
        tab.type_ahead();
        tab
    }

    /// Where its events go.
    pub fn on_event(&self, handler: impl Fn(&Rc<Tab>, Event) + 'static) {
        self.events.replace(Some(Box::new(handler)));
    }

    fn emit(&self, event: Event) {
        let Some(me) = self.me.borrow().upgrade() else { return };
        if let Some(handler) = self.events.borrow().as_ref() {
            handler(&me, event);
        }
    }

    /// Where it is.
    #[must_use]
    pub fn place(&self) -> Place {
        self.place.borrow().clone()
    }

    /// Whether Back and Forward can go anywhere.
    #[must_use]
    pub fn can_go(&self) -> (bool, bool) {
        (!self.back.borrow().is_empty(), !self.forward.borrow().is_empty())
    }

    /// The history for Back's or Forward's menu (NAV-01), nearest first.
    #[must_use]
    pub fn history(&self, back: bool) -> Vec<Place> {
        let list = if back { self.back.borrow() } else { self.forward.borrow() };
        list.iter().rev().cloned().collect()
    }

    /// Go to `place`, remembering where it was.
    pub fn navigate(&self, place: Place) {
        let here = self.place();
        if here == place {
            self.refresh();
            return;
        }
        self.back.borrow_mut().push(here);
        self.forward.borrow_mut().clear();
        self.show(place, Vec::new());
    }

    /// Go to `place` and select the items at `uris` once they are listed (`FileManager1`'s `ShowItems`, VIEW-22).
    pub fn navigate_selecting(&self, place: Place, uris: Vec<String>) {
        let here = self.place();
        if here != place {
            self.back.borrow_mut().push(here);
            self.forward.borrow_mut().clear();
        }
        self.show(place, uris);
    }

    /// Back (`steps` places).
    pub fn go_back(&self, steps: usize) {
        for _ in 0..steps.max(1) {
            let Some(previous) = self.back.borrow_mut().pop() else { break };
            self.forward.borrow_mut().push(self.place.replace(previous));
        }
        self.show(self.place(), Vec::new());
    }

    /// Forward (`steps` places).
    pub fn go_forward(&self, steps: usize) {
        for _ in 0..steps.max(1) {
            let Some(next) = self.forward.borrow_mut().pop() else { break };
            self.back.borrow_mut().push(self.place.replace(next));
        }
        self.show(self.place(), Vec::new());
    }

    /// Up (Alt+Up): the parent, selecting the folder it came from (VIEW-22).
    pub fn go_up(&self) {
        let here = self.place();
        let Some(file) = here.file().or_else(|| match &here {
            Place::Search { root, .. } => Some(gio::File::for_uri(root)),
            _ => None,
        }) else {
            return;
        };
        if matches!(here, Place::Search { .. }) {
            self.navigate(Place::Folder(file.uri().to_string()));
            return;
        }
        if let Some(parent) = file.parent() {
            self.navigate_selecting(Place::Folder(parent.uri().to_string()), vec![file.uri().to_string()]);
        }
    }

    /// Whether Up can go anywhere.
    #[must_use]
    pub fn can_go_up(&self) -> bool {
        match self.place() {
            Place::Home => false,
            Place::Search { .. } => true,
            Place::Folder(uri) => !Place::Folder(uri.clone()).is_trash() && gio::File::for_uri(&uri).parent().is_some(),
        }
    }

    /// List again (F5).
    pub fn refresh(&self) {
        let selected: Vec<String> = self.selected().iter().map(|i| i.uri.clone()).collect();
        self.show(self.place(), selected);
    }

    fn show(&self, place: Place, select: Vec<String>) {
        if let Some(cancel) = self.loading.replace(None) {
            cancel.cancel();
        }
        self.monitor.replace(None);
        self.renaming.replace(None);
        self.place.replace(place);
        self.select_after.replace(select);
        let place = self.place();
        match &place {
            Place::Home => {
                self.page.set_visible_child_name("home");
                self.complete.set(true);
                self.emit(Event::Moved);
            }
            Place::Folder(uri) => {
                let kind = if place.is_trash() { Columns::RecycleBin } else { Columns::Folder };
                self.use_columns(kind);
                self.model.set(Vec::new());
                self.page.set_visible_child_name("folder");
                self.list(gio::File::for_uri(uri));
            }
            Place::Search { root, query } => {
                self.use_columns(Columns::Search);
                self.model.set(Vec::new());
                self.page.set_visible_child_name("folder");
                self.search(root, query);
            }
        }
    }

    fn view_widget(&self) -> Option<gtk::Widget> {
        match self.layout.get() {
            Layout::Details => self.details.borrow().as_ref().map(|(v, _, _)| v.clone().upcast()),
            Layout::Grid => self.grid.borrow().as_ref().map(|v| v.clone().upcast()),
        }
    }

    /// Give the keyboard to the items.
    pub fn focus_view(&self) {
        if let Some(view) = self.view_widget() {
            view.grab_focus();
        }
    }

    fn use_columns(&self, kind: Columns) {
        let Some(me) = self.me.borrow().upgrade() else { return };
        let current = self.details.borrow().as_ref().map(|(_, _, k)| *k);
        if current != Some(kind) {
            let (view, columns) = views::details(&me, &self.selection, kind);
            let weak = Rc::downgrade(&me);
            view.connect_activate(move |_, position| {
                if let Some(tab) = weak.upgrade() {
                    tab.activate(position);
                }
            });
            if let Some(sorter) = view.sorter() {
                let weak = Rc::downgrade(&me);
                sorter.connect_changed(move |sorter, _| {
                    if let Some(tab) = weak.upgrade() {
                        tab.header_sorted(sorter);
                    }
                });
            }
            self.details.replace(Some((view, columns, kind)));
            self.show_sort_indicator();
        }
        if self.grid.borrow().is_none() {
            let grid = views::grid(&me, &self.selection);
            let weak = Rc::downgrade(&me);
            grid.connect_activate(move |_, position| {
                if let Some(tab) = weak.upgrade() {
                    tab.activate(position);
                }
            });
            self.grid.replace(Some(grid));
        }
        self.scroller.set_child(self.view_widget().as_ref());
    }

    /// Show the items as Details or Grid (Ctrl+Shift+1 / Ctrl+Shift+4).
    pub fn set_layout(&self, layout: Layout) {
        self.layout.set(layout);
        self.scroller.set_child(self.view_widget().as_ref());
        self.focus_view();
    }

    fn header_sorted(&self, sorter: &gtk::Sorter) {
        let Some(sorter) = sorter.downcast_ref::<gtk::ColumnViewSorter>() else { return };
        let Some(column) = sorter.primary_sort_column() else { return };
        let option = self
            .details
            .borrow()
            .as_ref()
            .and_then(|(_, columns, _)| columns.iter().find(|(c, _)| *c == column).map(|(_, o)| *o));
        let Some(option) = option else { return };
        let direction = if sorter.primary_sort_order() == gtk::SortType::Ascending {
            SortDirection::Ascending
        } else {
            SortDirection::Descending
        };
        let settings = SortSettings { option, direction, ..self.model.sort_settings() };
        if settings != self.model.sort_settings() {
            self.model.resort(settings);
        }
    }

    /// Sort with `settings` (the Sort menu), showing it in the column headers.
    pub fn sort(&self, settings: SortSettings) {
        self.model.resort(settings);
        self.show_sort_indicator();
    }

    fn show_sort_indicator(&self) {
        let settings = self.model.sort_settings();
        if let Some((view, columns, _)) = self.details.borrow().as_ref() {
            let order = if settings.direction == SortDirection::Ascending {
                gtk::SortType::Ascending
            } else {
                gtk::SortType::Descending
            };
            let column = columns.iter().find(|(_, o)| *o == settings.option).map(|(c, _)| c);
            view.sort_by_column(column, order);
        }
    }

    fn activate(&self, position: u32) {
        if let Some(item) = self.model.get(position) {
            self.emit(Event::Activated(item));
        }
    }

    /// The selected items.
    #[must_use]
    pub fn selected(&self) -> Vec<Rc<Item>> {
        let set = self.selection.selection();
        let mut found = Vec::new();
        if let Some((mut iter, first)) = gtk::BitsetIter::init_first(&set) {
            found.extend(self.model.get(first));
            for position in iter.by_ref() {
                found.extend(self.model.get(position));
            }
        }
        found
    }

    /// Select the items at `uris` (and scroll to the first).
    pub fn select_uris(&self, uris: &[String]) {
        let positions: Vec<u32> = uris.iter().filter_map(|u| self.model.position_of(u)).collect();
        if positions.is_empty() {
            return;
        }
        self.selection.unselect_all();
        for position in &positions {
            self.selection.select_item(*position, false);
        }
        let first = positions[0];
        match self.layout.get() {
            Layout::Details => {
                if let Some((view, _, _)) = self.details.borrow().as_ref() {
                    view.scroll_to(first, None, gtk::ListScrollFlags::FOCUS, None);
                }
            }
            Layout::Grid => {
                if let Some(view) = self.grid.borrow().as_ref() {
                    view.scroll_to(first, gtk::ListScrollFlags::FOCUS, None);
                }
            }
        }
    }

    /// Rename the item at `uri` in place (F2, VIEW-18).
    pub fn begin_rename(&self, uri: &str) {
        let Some(position) = self.model.position_of(uri) else { return };
        self.renaming.replace(Some(uri.to_owned()));
        self.select_uris(&[uri.to_owned()]);
        self.model.refresh(position);
    }

    fn finished_listing(&self) {
        self.complete.set(true);
        let wanted = self.select_after.take();
        if !wanted.is_empty() {
            self.select_uris(&wanted);
        }
        if self.model.len() == 0 {
            let text = if matches!(self.place(), Place::Search { .. }) {
                strings::NO_SEARCH_RESULTS
            } else {
                strings::EMPTY_FOLDER
            };
            self.show_message(text);
        }
        self.emit(Event::Moved);
    }

    fn show_message(&self, text: &str) {
        self.message.set_text(text);
        self.page.set_visible_child_name("message");
    }

    fn visible(&self, item: &Item) -> bool {
        item.visible(self.services.show_hidden.get(), self.services.show_dot_files.get())
    }

    fn list(&self, folder: gio::File) {
        let cancellable = gio::Cancellable::new();
        self.loading.replace(Some(cancellable.clone()));
        self.complete.set(false);
        self.emit(Event::Moved);
        let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Result<Vec<Item>, ListError>>();
        let worker_folder = folder.uri().to_string();
        let worker_cancel = cancellable.clone();
        std::thread::spawn(move || {
            let folder = gio::File::for_uri(&worker_folder);
            let chunks = sender.clone();
            let result = listing::list(&folder, &worker_cancel, |chunk| {
                let _ = chunks.unbounded_send(Ok(chunk)); // the tab moved on: nobody is listening
            });
            if let Err(err) = result {
                let _ = sender.unbounded_send(Err(err));
            }
        });
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            while let Some(message) = receiver.next().await {
                let Some(tab) = weak.upgrade() else { return };
                if cancellable.is_cancelled() {
                    return;
                }
                match message {
                    Ok(chunk) => {
                        let shown: Vec<Rc<Item>> = chunk.into_iter().filter(|i| tab.visible(i)).map(Rc::new).collect();
                        tab.model.extend(shown);
                    }
                    Err(ListError::Cancelled) => return,
                    Err(err) => {
                        tab.complete.set(true);
                        tab.show_message(&err.to_string());
                        tab.emit(Event::Moved);
                        return;
                    }
                }
            }
            if let Some(tab) = weak.upgrade()
                && !cancellable.is_cancelled()
            {
                tab.follow(&folder);
                tab.finished_listing();
            }
        });
    }

    fn follow(&self, folder: &gio::File) {
        let Ok(monitor) = folder.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else {
            return; // some locations cannot be followed; F5 still lists them again
        };
        let weak = self.me.borrow().clone();
        monitor.connect_changed(move |_, file, other, event| {
            let Some(tab) = weak.upgrade() else { return };
            tab.followed(file, other, event);
        });
        self.monitor.replace(Some(monitor));
    }

    fn followed(&self, file: &gio::File, other: Option<&gio::File>, event: gio::FileMonitorEvent) {
        let was_empty = self.model.len() == 0;
        match event {
            gio::FileMonitorEvent::Created
            | gio::FileMonitorEvent::MovedIn
            | gio::FileMonitorEvent::ChangesDoneHint
            | gio::FileMonitorEvent::AttributeChanged => {
                self.upsert(file);
            }
            gio::FileMonitorEvent::Deleted | gio::FileMonitorEvent::MovedOut | gio::FileMonitorEvent::Unmounted => {
                self.model.remove_uri(&file.uri());
            }
            gio::FileMonitorEvent::Renamed => {
                self.model.remove_uri(&file.uri());
                if let Some(other) = other {
                    self.upsert(other);
                }
            }
            _ => {}
        }
        if was_empty && self.model.len() > 0 {
            self.page.set_visible_child_name("folder");
        } else if self.model.len() == 0 && self.complete.get() {
            self.show_message(strings::EMPTY_FOLDER);
        }
        self.emit(Event::Selection);
    }

    fn upsert(&self, file: &gio::File) {
        match listing::item_at(file) {
            Ok(item) if self.visible(&item) => {
                self.model.upsert(Rc::new(item));
            }
            Ok(_) => self.model.remove_uri(&file.uri()),
            Err(_) => {} // gone again already
        }
    }

    fn search(&self, root: &str, query: &str) {
        let cancellable = gio::Cancellable::new();
        self.loading.replace(Some(cancellable.clone()));
        self.complete.set(false);
        self.emit(Event::Moved);
        let Some(path) = gio::File::for_uri(root).path() else {
            self.complete.set(true);
            self.show_message(strings::NO_SEARCH_RESULTS);
            return;
        };
        let search = Search {
            index: self.services.index_for(&path),
            root: path,
            query: query.to_owned(),
            show_hidden: self.services.show_hidden.get(),
            show_dot_files: self.services.show_dot_files.get(),
        };
        let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Vec<Item>>();
        let worker_cancel = cancellable.clone();
        std::thread::spawn(move || {
            search.run(&worker_cancel, |batch, _| {
                let _ = sender.unbounded_send(batch); // the tab moved on
            });
        });
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            while let Some(batch) = receiver.next().await {
                let Some(tab) = weak.upgrade() else { return };
                if cancellable.is_cancelled() {
                    return;
                }
                tab.model.extend(batch.into_iter().map(Rc::new).collect());
                tab.page.set_visible_child_name("folder");
            }
            if let Some(tab) = weak.upgrade()
                && !cancellable.is_cancelled()
            {
                tab.finished_listing();
            }
        });
    }

    fn background_menu(&self) {
        let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
        let weak = self.me.borrow().clone();
        let scroller = self.scroller.downgrade();
        secondary.connect_pressed(move |_, _, x, y| {
            if let (Some(tab), Some(scroller)) = (weak.upgrade(), scroller.upgrade()) {
                tab.selection.unselect_all();
                tab.emit(Event::Menu(None, scroller.upcast(), x, y));
            }
        });
        self.scroller.add_controller(secondary);
    }

    /// Type a name to jump to it (VIEW-16): letters typed within a second add up.
    fn type_ahead(&self) {
        let keys = gtk::EventControllerKey::new();
        let weak = self.me.borrow().clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(tab) = weak.upgrade() else { return glib::Propagation::Proceed };
            if tab.renaming.borrow().is_some()
                || modifiers.intersects(gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK)
            {
                return glib::Propagation::Proceed;
            }
            let Some(c) = key.to_unicode().filter(|c| !c.is_control() && (*c != ' ' || tab.typed.borrow().1.is_some()))
            else {
                return glib::Propagation::Proceed;
            };
            let now = std::time::Instant::now();
            let prefix = {
                let mut typed = tab.typed.borrow_mut();
                if typed.1.is_none_or(|at| now.duration_since(at) > TYPE_AHEAD) {
                    typed.0.clear();
                }
                typed.0.push(c);
                typed.1 = Some(now);
                typed.0.to_lowercase()
            };
            let found =
                tab.model.all().iter().find(|i| i.name.to_lowercase().starts_with(&prefix)).map(|i| i.uri.clone());
            if let Some(uri) = found {
                tab.select_uris(&[uri]);
            }
            glib::Propagation::Stop
        });
        self.scroller.add_controller(keys);
    }

    /// The tab's title: the folder's name, "Home", "Recycle Bin" or the search.
    #[must_use]
    pub fn title(&self) -> String {
        match self.place() {
            Place::Home => strings::HOME.to_owned(),
            Place::Search { query, .. } => strings::with_texts(strings::SEARCH_RESULTS_FOR, &[&query]),
            place if place.is_trash() => strings::RECYCLE_BIN.to_owned(),
            Place::Folder(uri) => {
                let file = gio::File::for_uri(&uri);
                file.query_info("standard::display-name", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                    .map(|i| i.display_name().to_string())
                    .ok()
                    .filter(|n| !n.is_empty() && n != "/")
                    .or_else(|| {
                        let drives = self.services.drives.borrow();
                        file.path().and_then(|p| {
                            neodesk_explorer_core::drives::drive_of(&drives, &p)
                                .filter(|d| d.mount_point.as_deref() == Some(p.as_path()))
                                .map(neodesk_explorer_core::drives::DriveInfo::display_name)
                        })
                    })
                    .unwrap_or_else(|| file.parse_name().to_string())
            }
        }
    }

    /// Apply changed view settings (hidden items, dot files) by listing again.
    pub fn view_settings_changed(&self) {
        if !matches!(self.place(), Place::Home) {
            self.refresh();
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(cancel) = self.loading.get_mut().take() {
            cancel.cancel();
        }
    }
}
