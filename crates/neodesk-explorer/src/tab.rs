// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! One tab: where it is, where it has been (NAV-01), and the page it shows: Home, a folder in Details or Grid
//! (VIEW-01, VIEW-05), search results (SRCH-01) or a message (VIEW-11). The folder is listed on a worker in chunks
//! and followed with a monitor, so items others add or remove appear by themselves (TRASH-05 for the Recycle Bin).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::address::Place;
use neodesk_explorer_core::drop;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::listing::{self, ListError};
use neodesk_explorer_core::location;
use neodesk_explorer_core::operations::Touched;
use neodesk_explorer_core::options::{SortDirection, SortOption};
use neodesk_explorer_core::search::Search;
use neodesk_explorer_core::sorting::SortSettings;

use neodesk_core::config::{Section, Value};
use neodesk_core::restrictions::AccountRestrictions;
use neodesk_explorer_core::columns::{self, ColumnId, ColumnLayout, Location};
use neodesk_explorer_core::layouts::{Mode, Prefs};

use crate::clock::Clock;
use crate::model::ItemModel;
use crate::selection_rectangle::Rectangles;
use crate::services::{Services, is_path_permitted, on_change, restriction_denied_message};
use crate::strings;
use crate::views::{self, RowHost, Tap};

/// A search is run again this long after the index or the searched folder last changed (a file created
/// meanwhile appears in well under a second, AC-FILES-1-5).
const SEARCH_SETTLE: Duration = Duration::from_millis(250);
/// The index's write-ahead log: SQLite writes every change here first.
const INDEX_LOG_SUFFIX: &str = "-wal";

/// A listing's first chunk when the items' area has no size yet (a new window): a typical window's worth.
const SCREENFUL_UNSIZED: usize = 64;

/// The frames a list takes at most to show an item it is scrolled to.
const SCROLL_FRAMES: u32 = 30;
/// How far into an item its menu is shown, opened from the keyboard.
const MENU_IN: f32 = 48.0;
/// Changes a folder's monitor reports within this are applied together.
const FOLLOW_SETTLE: Duration = Duration::from_millis(50);

/// How long typed letters add up to one name to jump to (VIEW-16), as Windows' type-ahead.
const TYPE_AHEAD: Duration = Duration::from_secs(1);
/// An item that has just become the only one selected is the one a second click renames this long after
/// (`BaseLayoutPage.SelectedItems`: "Tapped event must be executed first").
const SELECTED_SETTLES: Duration = Duration::from_millis(50);
/// A click on the item being renamed this soon after its renaming started by a click is a double click's second, which
/// opens it instead (`Constants.UI.RenameDoubleClickGuardDurationMs`).
const RENAME_GUARD: Duration = Duration::from_millis(150);

/// GTK's own double-click time, when its settings cannot be read.
const DOUBLE_CLICK_MS: i32 = 400;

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
    /// Home is on screen and is to have the keyboard.
    Home,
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
    /// Ctrl and the wheel: the layout's size up (true) or down (`PointerWheelChanged`, VIEW-08).
    Resize(bool),
    /// Items were dropped (OPS-16): what to do with them, and where.
    Drop(Dropped),
    /// An unmounted `smb://` URI was navigated to directly — window should authenticate & mount via GVFS (`H87`).
    MountSmb(String),
}

/// Items dropped on a folder, a program or the Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    /// Their URIs.
    pub files: Vec<String>,
    /// The folder they go into (the Recycle Bin's `trash:///`), or the program they open with.
    pub destination: String,
    /// What is done.
    pub effect: drop::Effect,
}

/// The Details view, its columns, the place whose columns it shows, and the columns it was made with.
type Details = (gtk::ColumnView, views::Made, Location, ColumnLayout);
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
    /// The dates shown.
    clock: Rc<Clock>,
    scroller: gtk::ScrolledWindow,
    /// The selection rectangle drawn over the items (VIEW-17).
    rectangles: Rc<Rectangles>,
    details: RefCell<Option<Details>>,
    /// Details' columns (`ColumnsViewModel`, COL-03): the folder's own, or the defaults.
    columns: Cell<ColumnLayout>,
    /// The wait before the columns are fitted to the items (`AutoSizeColumnsInDetailsLayout`).
    auto_fit: RefCell<Option<glib::SourceId>>,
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
    /// The item a second click on its name renames (Files' `preRenamingItem`), and the wait for a double click.
    pre_renaming: RefCell<Option<String>>,
    rename_wait: RefCell<Option<glib::SourceId>>,
    /// When renaming last started from a click (Files' `renameGuardStartTime`).
    renamed_by_click: Cell<Option<Instant>>,
    select_after: RefCell<Vec<String>>,
    typed: RefCell<(String, Option<Instant>)>,
    /// Whether the listing is complete.
    pub complete: Cell<bool>,
    /// The items take the keyboard once they are there (they were just gone to).
    wants_keys: Cell<bool>,
    /// The entry the user is done with (Enter in the address bar or the search box).
    leaving: RefCell<glib::WeakRef<gtk::Widget>>,
    started: Cell<Option<Instant>>,
    first_drawn: Cell<bool>,
    refollow: RefCell<Vec<gio::FileMonitor>>,
    changes: RefCell<Vec<(String, bool)>>,
    settling: RefCell<Option<glib::SourceId>>,
    rerun: RefCell<Option<glib::SourceId>>,
    services: Rc<Services>,
    /// Settings, once the tab has shown it.
    settings: RefCell<Option<Rc<crate::settings::SettingsPage>>>,
    /// Native Network neighborhood page, once the tab has shown it (`H87`).
    network: RefCell<Option<Rc<crate::network::NetworkPage>>>,
    /// Owning window UI callback for the Network page.
    network_host: RefCell<Option<Rc<dyn crate::network::NetworkHostUi>>>,
    events: RefCell<Option<EventHandler>>,
    /// Dragged items held over a folder open it after a while (`HoverToOpenTimespan`).
    hover: crate::dnd::Hover,
    /// Dragged items are over an item that takes them: the folder shown, around it, leaves it its caption.
    over_item: Cell<bool>,
    me: RefCell<Weak<Tab>>,
}

impl RowHost for Tab {
    fn clock(&self) -> Rc<Clock> {
        Rc::clone(&self.clock)
    }

    fn renaming(&self) -> Option<String> {
        self.renaming.borrow().clone()
    }

    fn made(&self, widget: &gtk::Widget, list_item: &gtk::ListItem) {
        self.rectangles.made(widget, list_item);
    }

    fn rename_done(&self, item: &Rc<Item>, name: Option<String>, by_key: bool) {
        if self.renaming.borrow().as_deref() != Some(item.uri.as_str()) {
            return; // already ended (Enter, then the entry lost its focus)
        }
        self.renaming.replace(None);
        if by_key {
            self.focus_view();
        }
        self.show_name(&item.uri);
        let current = if item.is_desktop_shortcut { &item.name } else { &item.edit_name };
        if let Some(name) = name.filter(|n| n != current && !n.trim().is_empty()) {
            self.emit(Event::Rename(Rc::clone(item), name));
        }
        if self.settling.borrow().is_none() {
            self.apply_changes(); // those kept while it was renamed
        }
    }

    fn rename_left(&self, item: &Rc<Item>, name: String) {
        // the tab itself, not a weak reference: closing it is one of the ways to leave the box
        let (tab, item) = (self.me.borrow().upgrade(), Rc::clone(item));
        glib::idle_add_local_once(move || {
            if let Some(tab) = tab {
                tab.rename_done(&item, Some(name), false);
            }
        });
    }

    /// The menu hangs from the list, not from the row it is of: GTK makes a row again when its item changes on disk
    /// (a download growing), and the menu would go with it.
    fn row_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation)] // widget coordinates
        let at = widget.compute_point(&self.scroller, &gtk::graphene::Point::new(x as f32, y as f32));
        let Some(at) = at else { return };
        let Some(item) = self.model.get(position) else { return };
        // a name being typed is kept first: the menu is of the items as they are then
        let renamed = self.renaming.borrow().as_deref() == Some(item.uri.as_str());
        self.commit_rename();
        let shown = if renamed { self.selected().into_iter().next() } else { Some(item) };
        let Some(position) = shown.and_then(|item| self.model.position_of(&item.uri)) else { return };
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let item = self.model.get(position);
        self.emit(Event::Menu(item, self.scroller.clone().upcast(), f64::from(at.x()), f64::from(at.y())));
    }

    fn row_middle(&self, position: u32) {
        if let Some(item) = self.model.get(position)
            && item.is_dir
        {
            self.emit(Event::NewTab(Place::Folder(item.target_uri.clone().unwrap_or_else(|| item.uri.clone()))));
        }
    }

    /// `FileList_ItemTapped`: one click opens an item when its setting says so (VIEW-19); otherwise a second click on
    /// the name of the item already selected renames it (VIEW-18), and one that soon after that renaming started is a
    /// double click's second, which cancels the renaming and opens the item.
    fn row_tapped(&self, position: u32, tap: Tap) {
        let Some(item) = self.model.get(position) else { return };
        if tap.modified {
            return; // Ctrl and Shift select
        }
        if self.opens_with_one_click(&item, tap.touch) {
            self.reset_rename_click();
            self.emit(Event::Activated(item));
            return;
        }
        let renaming = self.renaming.borrow().as_deref() == Some(item.uri.as_str());
        if renaming && self.renamed_by_click.get().is_some_and(|at| at.elapsed() <= RENAME_GUARD) {
            self.rename_done(&item, None, true);
            self.reset_rename_click();
            self.emit(Event::Activated(item));
        } else if tap.on_name {
            self.check_rename_click(&item);
        }
    }

    /// `FileList_DoubleTapped`: a double click ends a renaming a click is about to start; it opens the item, unless
    /// one click opened it already.
    fn row_double_pressed(&self, position: u32, touch: bool) -> bool {
        self.reset_rename_click();
        self.model.get(position).is_some_and(|item| self.opens_with_one_click(&item, touch))
    }

    /// `FileList_DragItemsStarting`: the selection when the item pressed is in it, else that item alone, in the order
    /// shown with the item pressed first; the selection stays as it is.
    fn drag_files(&self, position: u32) -> Vec<gio::File> {
        let Some(pressed) = self.model.get(position) else { return Vec::new() };
        let mut items = if self.selection.is_selected(position) { self.selected() } else { vec![Rc::clone(&pressed)] };
        if let Some(at) = items.iter().position(|item| item.uri == pressed.uri) {
            items.rotate_left(at);
        }
        items.iter().map(|item| gio::File::for_uri(&item.uri)).collect()
    }

    /// Folders not in the Recycle Bin take drops, and programs take items dragged from File Explorer itself
    /// (`ListedItem.AllowDrop`; from another app nothing is run).
    fn takes_drops(&self, item: &Item, drop: &gtk::gdk::Drop) -> bool {
        if self.place().is_trash() {
            return false;
        }
        item.is_dir || (drop.drag().is_some() && crate::window::program_kind(&gio::File::for_uri(&item.uri)).is_some())
    }

    fn drop_motion(&self, item: &Rc<Item>, target: &gtk::DropTarget) -> gtk::gdk::DragAction {
        let decision = self.item_decision(item, target);
        self.over_item.set(decision.is_some());
        let opens = decision.as_ref().is_some_and(|d| d.effect != drop::Effect::OpenWith);
        let (weak, opened) = (self.me.borrow().clone(), Rc::clone(item));
        // held over a folder for a while: it opens (`DragOverTimer`)
        self.hover.over(opens.then(|| item.uri.clone()), move || {
            if let Some(tab) = weak.upgrade() {
                tab.select_uris(std::slice::from_ref(&opened.uri));
                tab.emit(Event::Activated(opened));
            }
        });
        crate::dnd::answer(target, decision.as_ref())
    }

    fn drop_leave(&self, target: &gtk::DropTarget) {
        self.hover.stop();
        self.over_item.set(false);
        crate::dnd::left(target);
    }

    fn drop_on(&self, item: &Rc<Item>, target: &gtk::DropTarget, value: &glib::Value) -> bool {
        self.hover.stop();
        let Some(decision) = self.item_decision(item, target) else { return false };
        let destination = item.target_uri.clone().unwrap_or_else(|| item.uri.clone());
        self.emit(Event::Drop(Dropped { files: crate::dnd::files_of(value), destination, effect: decision.effect }));
        true
    }
}

impl Tab {
    /// What dropping the items `target` offers on `item` does (`Item_DragOver`).
    fn item_decision(&self, item: &Item, target: &gtk::DropTarget) -> Option<drop::Decision> {
        let (dragged, inside) = crate::dnd::offered(target)?;
        let destination = item.target_uri.clone().unwrap_or_else(|| item.uri.clone());
        let kind = if item.is_dir { drop::Kind::Folder } else { drop::Kind::Program };
        let name = crate::display::name(item);
        let device = crate::dnd::device_of(&gio::File::for_uri(&destination));
        let place = drop::Target { uri: &destination, name: &name, device, kind };
        let keys = crate::dnd::modifiers(&self.scroller);
        crate::dnd::allowed(target.current_drop().as_ref(), drop::on_item(&dragged, &place, keys, inside))
    }

    /// What dropping the items `target` offers on the folder shown does (`BaseLayoutViewModel.DragOverAsync`): no
    /// drop on search results, Home or Settings.
    pub fn folder_decision(&self, target: &gtk::DropTarget) -> Option<(String, drop::Decision)> {
        let Place::Folder(uri) = self.place() else { return None };
        let (dragged, _) = crate::dnd::offered(target)?;
        let kind = if self.place().is_trash() { drop::Kind::RecycleBin } else { drop::Kind::Folder };
        let name = self.title();
        let device = crate::dnd::device_of(&gio::File::for_uri(&uri));
        let place = drop::Target { uri: &uri, name: &name, device, kind };
        let keys = crate::dnd::modifiers(&self.scroller);
        let decision = crate::dnd::allowed(target.current_drop().as_ref(), drop::on_folder(&dragged, &place, keys))?;
        Some((uri, decision))
    }

    /// Items dropped on the folder shown, or on this tab's button, go into its folder (`DropAsync`).
    pub fn drop_into(&self, target: &gtk::DropTarget, value: &glib::Value) -> bool {
        self.hover.stop();
        let Some((destination, decision)) = self.folder_decision(target) else { return false };
        self.emit(Event::Drop(Dropped { files: crate::dnd::files_of(value), destination, effect: decision.effect }));
        true
    }

    /// The folder shown takes items dropped on its background (`FileList_Drop`).
    fn take_drops(&self) {
        let target = crate::dnd::file_target();
        let weak = self.me.borrow().clone();
        target.connect_motion(move |target, _, _| {
            let Some(tab) = weak.upgrade() else { return gtk::gdk::DragAction::empty() };
            if tab.over_item.get() {
                return gtk::gdk::DragAction::empty(); // the item under them has said what a drop does
            }
            let decision = tab.folder_decision(target).map(|(_, d)| d);
            crate::dnd::answer(target, decision.as_ref())
        });
        let weak = self.me.borrow().clone();
        target.connect_leave(move |target| {
            if let Some(tab) = weak.upgrade() {
                tab.drop_leave(target);
            }
        });
        let weak = self.me.borrow().clone();
        target.connect_drop(move |target, value, _, _| weak.upgrade().is_some_and(|tab| tab.drop_into(target, value)));
        self.scroller.add_controller(target);
    }

    /// The selection rectangle's release gives the list the keyboard (`SelectionRectangle_SelectionEnded`:
    /// `ListViewBase.Focus`).
    fn rectangles_end_on_the_list(&self) {
        let weak = self.me.borrow().clone();
        self.rectangles.on_ended(move || {
            if let Some(view) = weak.upgrade().and_then(|tab| tab.view_widget()) {
                view.grab_focus();
            }
        });
    }

    /// A new tab showing `home` for the Home page.
    pub fn new(services: &Rc<Services>, home: &gtk::Widget) -> Rc<Self> {
        let model = ItemModel::default();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let scroller = gtk::ScrolledWindow::builder().hexpand(true).vexpand(true).build();
        scroller.add_css_class("explorer-layout");
        let message = gtk::Label::new(None);
        message.add_css_class("explorer-message");
        views::wraps(&message);
        let (rectangles, folder) = Rectangles::new(&scroller, &selection, &model);
        let page = gtk::Stack::new();
        page.set_hexpand(true);
        page.set_vexpand(true);
        page.add_named(home, Some("home"));
        page.add_named(&folder, Some("folder"));
        page.add_named(&message, Some("message"));
        let tab = Rc::new(Self {
            page,
            clock: Clock::new(),
            model,
            selection,
            scroller,
            rectangles,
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
            pre_renaming: RefCell::default(),
            rename_wait: RefCell::default(),
            renamed_by_click: Cell::default(),
            select_after: RefCell::default(),
            typed: RefCell::default(),
            complete: Cell::new(true),
            leaving: RefCell::default(),
            wants_keys: Cell::new(false),
            started: Cell::default(),
            first_drawn: Cell::new(false),
            refollow: RefCell::default(),
            changes: RefCell::default(),
            settling: RefCell::default(),
            rerun: RefCell::default(),
            services: Rc::clone(services),
            settings: RefCell::default(),
            network: RefCell::default(),
            network_host: RefCell::default(),
            events: RefCell::default(),
            hover: crate::dnd::Hover::default(),
            over_item: Cell::new(false),
            columns: Cell::default(),
            auto_fit: RefCell::default(),
            me: RefCell::default(),
        });
        tab.me.replace(Rc::downgrade(&tab));
        tab.take_drops();
        tab.rectangles_end_on_the_list();
        tab.take_defaults();
        let weak = Rc::downgrade(&tab);
        tab.selection.connect_selection_changed(move |_, _, _| {
            if let Some(tab) = weak.upgrade() {
                tab.selected_for_rename();
                tab.emit(Event::Selection);
            }
        });
        // after the views have taken the change (they follow the selection, connected before this)
        let weak = Rc::downgrade(&tab);
        tab.model.connect_local("items-changed", true, move |_| {
            if let Some(tab) = weak.upgrade() {
                tab.rescue_focus();
                tab.record_orphaned_focus();
            }
            None
        });
        for shown in [tab.scroller.upcast_ref(), home] {
            let weak = Rc::downgrade(&tab);
            shown.connect_map(move |_| {
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(tab) = weak.upgrade() {
                        tab.give_keys(); // a window shown after its items came
                        tab.clock.wake();
                    }
                });
            });
        }
        let weak = Rc::downgrade(&tab);
        tab.scroller.hadjustment().connect_page_size_notify(move |_| {
            if let Some(tab) = weak.upgrade() {
                tab.fit_columns();
            }
        });
        tab.background_menu();
        tab.type_ahead();
        tab.wheel_resizes();
        tab
    }

    /// Ctrl and the wheel make the layout larger or smaller (`BaseLayoutViewModel.PointerWheelChanged`).
    fn wheel_resizes(&self) {
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.me.borrow().clone();
        wheel.connect_scroll(move |wheel, _, dy| {
            let ctrl = wheel.current_event_state().contains(gtk::gdk::ModifierType::CONTROL_MASK);
            match weak.upgrade() {
                Some(tab) if ctrl && dy != 0.0 => {
                    tab.emit(Event::Resize(dy < 0.0)); // the wheel turned up: larger
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.scroller.add_controller(wheel);
    }

    /// The Details or Grid size changed: the views are made again at it, the selection kept and shown.
    pub fn resized(&self) {
        let kind = self.location();
        self.details.replace(None);
        self.grid.replace(None);
        if let Some(kind) = kind {
            self.use_columns(kind);
        }
    }

    /// Let the Grid have as many columns as the page is wide, and no more ([`views::columns_that_fit`]).
    fn fit_columns(&self) {
        let width = self.page.width();
        if width > 0
            && let Some(grid) = self.grid.borrow().as_ref()
        {
            grid.set_max_columns(views::columns_that_fit(width, views::grid_width(self.services.grid_size())));
        }
    }

    /// Take the keyboard back when the widget that had it was just removed (the focused row's file went away). GTK
    /// moves the focus only at the next frame; until then the window's focus is a widget outside it, and a key
    /// pressed meanwhile goes to that widget alone and is lost to every shortcut (a Ctrl+L right after a delete).
    pub fn rescue_focus(&self) {
        let Some(window) = self.page.root().and_downcast::<gtk::Window>() else { return };
        let orphan = GtkWindowExt::focus(&window).is_some_and(|f| f.root().is_none());
        if orphan && !self.view_widget().is_some_and(|view| view.is_mapped() && view.grab_focus()) {
            GtkWindowExt::set_focus(&window, gtk::Widget::NONE); // the window itself hears the keys
        }
    }

    fn record_orphaned_focus(&self) {
        let orphan = self
            .page
            .root()
            .and_downcast::<gtk::Window>()
            .and_then(|window| GtkWindowExt::focus(&window))
            .is_some_and(|f| f.root().is_none());
        if orphan {
            self.services.orphaned_focus.set(self.services.orphaned_focus.get() + 1);
        }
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

    /// Attach the owning window callback interface used by the native Network page.
    pub fn set_network_host(&self, host_ui: Rc<dyn crate::network::NetworkHostUi>) {
        if let Some(net) = self.network.borrow().as_ref() {
            net.set_host(Rc::clone(&host_ui));
        }
        self.network_host.replace(Some(host_ui));
    }

    /// Up (Alt+Up): the parent, selecting the folder it came from (VIEW-22).
    pub fn go_up(&self) {
        let here = self.place();
        if matches!(here, Place::Network(Some(_))) {
            self.navigate(Place::Network(None));
            return;
        }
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
            Place::Home | Place::Network(None) | Place::Settings => false,
            Place::Network(Some(_)) | Place::Search { .. } => true,
            Place::Folder(uri) => !Place::Folder(uri.clone()).is_trash() && gio::File::for_uri(&uri).parent().is_some(),
        }
    }

    /// List again (F5).
    pub fn refresh(&self) {
        self.commit_rename(); // first: what is selected may have a new name then
        let selected: Vec<String> = self.selected().iter().map(|i| i.uri.clone()).collect();
        self.show(self.place(), selected);
    }

    fn show(&self, place: Place, select: Vec<String>) {
        self.commit_rename(); // while its item is still listed: the click that comes here can be faster than an idle
        if let Some(cancel) = self.loading.replace(None) {
            cancel.cancel();
        }
        self.monitor.replace(None);
        self.refollow.borrow_mut().clear();
        self.changes.replace(Vec::new());
        if let Some(id) = self.settling.take() {
            id.remove();
        }
        if let Some(id) = self.rerun.take() {
            id.remove();
        }
        self.renaming.replace(None);
        neodesk_core::memory::settle(); // the items of the place left are freed
        if *self.place.borrow() != place || self.model.len() == 0 {
            self.wants_keys.set(true); // a place gone to; F5 leaves the keyboard where it is
        }
        self.place.replace(place);
        self.select_after.replace(select);
        let place = self.place();
        match &place {
            Place::Home => {
                self.page.set_visible_child_name("home");
                self.complete.set(true);
                self.emit(Event::Moved);
                self.give_keys();
            }
            Place::Network(host) => self.show_network(host.as_deref()),
            Place::Settings => self.show_settings(),
            Place::Folder(uri) => {
                let file = gio::File::for_uri(uri);
                let policy = AccountRestrictions::load_current_user();
                if let Some(path) = file.path()
                    && !is_path_permitted(&policy, &path)
                {
                    self.model.set(Vec::new());
                    self.complete.set(true);
                    self.show_message(&restriction_denied_message(&path, &policy));
                    self.emit(Event::Moved);
                    return;
                }
                if file.uri_scheme().is_some_and(|s| s.eq_ignore_ascii_case("smb"))
                    && file.find_enclosing_mount(gio::Cancellable::NONE).is_err()
                {
                    self.complete.set(true);
                    self.show_message("Connecting to network share…");
                    self.emit(Event::Moved);
                    self.emit(Event::MountSmb(uri.clone()));
                    return;
                }
                self.take_folder_prefs(uri);
                let kind = if place.is_trash() { Location::RecycleBin } else { Location::Folder };
                self.use_columns(kind);
                self.model.set(Vec::new());
                self.page.set_visible_child_name("folder");
                self.list(file);
            }
            Place::Search { root, query } => {
                let policy = AccountRestrictions::load_current_user();
                if let Some(path) = gio::File::for_uri(root).path()
                    && !is_path_permitted(&policy, &path)
                {
                    self.model.set(Vec::new());
                    self.complete.set(true);
                    self.show_message(&restriction_denied_message(&path, &policy));
                    self.emit(Event::Moved);
                    return;
                }
                self.columns.set(default_columns(&self.services.options()));
                self.use_columns(Location::Search);
                self.model.set(Vec::new());
                self.page.set_visible_child_name("folder");
                self.search(root, query);
            }
        }
    }

    fn view_widget(&self) -> Option<gtk::Widget> {
        match self.layout.get() {
            Layout::Details => self.details.borrow().as_ref().map(|(v, ..)| v.clone().upcast()),
            Layout::Grid => self.grid.borrow().as_ref().map(|v| v.clone().upcast()),
        }
    }

    /// Where a menu opened from the keyboard (Menu, Shift+F10) is shown: below the selected item, or the top of the
    /// items (nothing is selected). It hangs from the items' scrolled area (a widget whose accessible children include
    /// the menu, so screen readers find it).
    #[must_use]
    pub fn menu_place(&self) -> (gtk::Widget, f64, f64) {
        let anchor: gtk::Widget = self.scroller.clone().upcast();
        let Some(bounds) = self.selected_row().and_then(|row| row.compute_bounds(&anchor)) else {
            return (anchor, 0.0, 0.0);
        };
        let x = (bounds.width() / 2.0).min(MENU_IN);
        (anchor, f64::from(bounds.x() + x), f64::from(bounds.y() + bounds.height()))
    }

    /// The first selected row or tile in view.
    fn selected_row(&self) -> Option<gtk::Widget> {
        let view = self.view_widget()?;
        let rows = match self.layout.get() {
            Layout::Details => view.last_child()?, // the rows, below the header
            Layout::Grid => view,
        };
        let (width, height) = (self.scroller.width(), self.scroller.height());
        std::iter::successors(rows.first_child(), gtk::Widget::next_sibling)
            .filter(|row| row.is_mapped() && row.state_flags().contains(gtk::StateFlags::SELECTED))
            .find(|row| {
                row.compute_bounds(&self.scroller).is_some_and(|b| {
                    #[allow(clippy::cast_precision_loss)] // a widget's size
                    let (w, h) = (width as f32, height as f32);
                    b.x() < w && b.y() < h && b.y() + b.height() > 0.0
                })
            })
    }

    /// The selected item in view (it may have been scrolled away), then `go`.
    pub fn show_selected(&self, go: impl FnOnce(&Tab) + 'static) {
        let first = self.selected().first().and_then(|item| self.model.position_of(&item.uri));
        if let (Some(position), None) = (first, self.selected_row()) {
            self.scroll_to(position, gtk::ListScrollFlags::NONE);
            let weak = self.me.borrow().clone();
            let go = Cell::new(Some(go));
            let waited = Cell::new(0);
            self.page.add_tick_callback(move |_, _| {
                let Some(tab) = weak.upgrade() else { return glib::ControlFlow::Break };
                // the rows there are made and placed by one of the next frames' layouts
                if tab.selected_row().is_none() && waited.replace(waited.get() + 1) < SCROLL_FRAMES {
                    return glib::ControlFlow::Continue;
                }
                if let Some(go) = go.take() {
                    go(&tab);
                }
                glib::ControlFlow::Break
            });
            return;
        }
        go(self);
    }

    /// Give the keyboard to the items.
    pub fn focus_view(&self) {
        self.wants_keys.set(true);
        let focus = self.page.root().and_downcast::<gtk::Window>().and_then(|w| GtkWindowExt::focus(&w));
        self.leaving.replace(focus.map_or_else(glib::WeakRef::new, |f| f.downgrade()));
        self.give_keys();
    }

    /// Give the items the keyboard if they are waiting for it and can take it: they are on screen, and the user is not
    /// typing somewhere else by now.
    fn give_keys(&self) {
        if !self.wants_keys.get() {
            return;
        }
        if matches!(*self.place.borrow(), Place::Home) {
            if self.page.child_by_name("home").is_some_and(|home| home.is_mapped()) {
                self.wants_keys.set(false);
                self.emit(Event::Home);
            }
            return;
        }
        let Some(view) = self.view_widget().filter(WidgetExt::is_mapped) else { return };
        let focus = view.root().and_downcast::<gtk::Window>().and_then(|w| GtkWindowExt::focus(&w));
        if self.model.len() == 0 && !self.complete.get() {
            return; // an empty list does not keep it
        }
        self.wants_keys.set(false);
        let leaving = self.leaving.take().upgrade();
        if focus.is_some_and(|f| f.is::<gtk::Text>() && f.is_mapped() && Some(&f) != leaving.as_ref()) {
            return;
        }
        view.grab_focus();
    }

    fn use_columns(&self, kind: Location) {
        let Some(me) = self.me.borrow().upgrade() else { return };
        let layout = self.columns.get();
        let current = self.details.borrow().as_ref().map(|(_, _, k, l)| (*k, *l));
        if current != Some((kind, layout)) {
            let size = self.services.details_size();
            let (view, columns) = views::details(&me, &self.selection, kind, size, &layout);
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
            let (menu, fit, changed) = (Rc::downgrade(&me), Rc::downgrade(&me), Rc::downgrade(&me));
            views::header_pointer(
                &view,
                &columns,
                move |widget, x, y| {
                    if let Some(tab) = menu.upgrade() {
                        tab.header_menu(widget, x, y);
                    }
                },
                move |id| {
                    if let Some(tab) = fit.upgrade() {
                        tab.fit_column(id);
                        tab.keep_folder_prefs();
                    }
                },
                move || {
                    // after GTK has finished the drag the button ends
                    let changed = changed.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(tab) = changed.upgrade() {
                            tab.columns_dragged();
                        }
                    });
                },
            );
            self.details.replace(Some((view, columns, kind, layout)));
            self.show_sort_indicator();
        }
        if self.grid.borrow().is_none() {
            let grid = views::grid(&me, &self.selection, self.services.grid_size());
            let weak = Rc::downgrade(&me);
            grid.connect_activate(move |_, position| {
                if let Some(tab) = weak.upgrade() {
                    tab.activate(position);
                }
            });
            self.grid.replace(Some(grid));
        }
        self.show_view();
    }

    /// Put the current layout's view on screen, and give the items only to it: a hidden `GridView` holding the
    /// model lays every item out on each change (GTK splits its unmapped tiles one by one, each refreshing the
    /// styles of all of them), which made a 10 000-item folder take half a minute to list in Details.
    fn show_view(&self) {
        let shown = self.layout.get();
        self.fit_columns();
        if let Some((view, ..)) = self.details.borrow().as_ref() {
            view.set_model((shown == Layout::Details).then_some(&self.selection));
        }
        if let Some(view) = self.grid.borrow().as_ref() {
            view.set_model((shown == Layout::Grid).then_some(&self.selection));
        }
        self.scroller.set_child(self.view_widget().as_ref());
        // the view taking the items starts at their top: the selection is brought into view, as Files keeps it
        if let Some(first) = self.selected().first().and_then(|i| self.model.position_of(&i.uri)) {
            self.scroll_to(first, gtk::ListScrollFlags::NONE);
        }
    }

    /// How many tiles the Grid has made when it is shown (0 in Details): GTK makes tiles only around what is shown,
    /// so a large folder's count stays far below its items (`stats` reports it).
    #[must_use]
    pub fn grid_tiles(&self) -> usize {
        if self.layout.get() != Layout::Grid {
            return 0;
        }
        let Some(grid) = self.grid.borrow().clone() else { return 0 };
        std::iter::successors(grid.first_child(), gtk::Widget::next_sibling).count()
    }

    /// Show the items as Details or Grid (Ctrl+Shift+1 / Ctrl+Shift+4).
    pub fn set_layout(&self, layout: Layout) {
        self.commit_rename(); // the box goes away with its row or tile
        let changed = self.layout.get() != layout;
        self.layout.set(layout);
        self.show_view();
        self.focus_view();
        if changed {
            self.keep_folder_prefs();
        }
    }

    fn header_sorted(&self, sorter: &gtk::Sorter) {
        let Some(sorter) = sorter.downcast_ref::<gtk::ColumnViewSorter>() else { return };
        let Some(column) = sorter.primary_sort_column() else { return };
        let option = self
            .details
            .borrow()
            .as_ref()
            .and_then(|(_, columns, ..)| columns.iter().find(|(c, _)| *c == column).map(|(_, id)| id.sort()));
        let Some(option) = option else { return };
        let direction = if sorter.primary_sort_order() == gtk::SortType::Ascending {
            SortDirection::Ascending
        } else {
            SortDirection::Descending
        };
        let settings = SortSettings { option, direction, ..self.model.sort_settings() };
        if settings != self.model.sort_settings() {
            self.model.resort(settings);
            self.keep_folder_prefs();
        }
    }

    /// Sort with `settings` (the Sort menu), showing it in the column headers.
    pub fn sort(&self, settings: SortSettings) {
        self.model.resort(settings);
        self.keep_folder_prefs();
        self.show_sort_indicator();
    }

    fn show_sort_indicator(&self) {
        let settings = self.model.sort_settings();
        if let Some((view, columns, ..)) = self.details.borrow().as_ref() {
            let order = if settings.direction == SortDirection::Ascending {
                gtk::SortType::Ascending
            } else {
                gtk::SortType::Descending
            };
            let column = columns.iter().find(|(_, id)| id.sort() == settings.option).map(|(c, _)| c);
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

    /// Step the selection by `delta` (`-1` previous, `+1` next), scroll it into view, and return the newly selected item.
    #[must_use]
    pub fn step_selection(&self, delta: i32) -> Option<Rc<Item>> {
        let count = self.model.n_items();
        if count == 0 {
            return None;
        }
        let current = gtk::BitsetIter::init_first(&self.selection.selection()).map_or(0, |(_, first)| first);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(u32::try_from(delta).unwrap_or(1)).min(count - 1)
        };
        self.selection.unselect_all();
        self.selection.select_item(next, true);
        self.scroll_to(next, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT);
        self.model.get(next)
    }

    /// Select the items at `uris` (and scroll to the first).
    pub fn select_uris(&self, uris: &[String]) {
        if let Some(first) = self.reselect(uris) {
            // the list's own selecting: Shift with an arrow then goes on from this item, as it does from a click
            let flags = if uris.len() == 1 {
                gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT
            } else {
                gtk::ListScrollFlags::FOCUS
            };
            self.scroll_to(first, flags);
        }
    }

    /// Select the items at `uris` where they are now, without scrolling; the first one's place.
    fn reselect(&self, uris: &[String]) -> Option<u32> {
        let positions: Vec<u32> = uris.iter().filter_map(|u| self.model.position_of(u)).collect();
        let first = *positions.first()?;
        self.selection.unselect_all();
        for position in &positions {
            self.selection.select_item(*position, false);
        }
        Some(first)
    }

    /// Bring the item at `position` into view in the shown layout.
    fn scroll_to(&self, position: u32, flags: gtk::ListScrollFlags) {
        match self.layout.get() {
            Layout::Details => {
                if let Some((view, ..)) = self.details.borrow().as_ref() {
                    view.scroll_to(position, None, flags, None);
                }
            }
            Layout::Grid => {
                if let Some(view) = self.grid.borrow().as_ref() {
                    view.scroll_to(position, flags, None);
                }
            }
        }
    }

    /// Whether the items are shown from the top (nobody has scrolled them).
    fn at_top(&self) -> bool {
        self.scroller.vadjustment().value() <= 0.0
    }

    /// Rename the item at `uri` in place (F2, VIEW-18); an item just made is listed first (the monitor may not have
    /// told yet), as Files starts renaming a new folder at once.
    pub fn begin_rename(&self, uri: &str) {
        if self.renaming.borrow().as_deref() == Some(uri) && self.typed_name().is_some() {
            return; // F2 again: what is typed stays
        }
        self.commit_rename();
        if self.model.position_of(uri).is_none() {
            self.upsert(&gio::File::for_uri(uri));
        }
        if self.model.position_of(uri).is_none() {
            return;
        }
        self.page.set_visible_child_name("folder"); // the first item of an empty folder
        self.renaming.replace(Some(uri.to_owned()));
        self.select_uris(&[uri.to_owned()]);
        self.show_name(uri); // a row not made yet shows the box once it is
    }

    /// Show the name of the item at `uri` in its row or tile again: its renaming has started or ended.
    fn show_name(&self, uri: &str) {
        if let Some((cell, list_item)) = self.rectangles.cell_of(uri) {
            views::show_name(&cell, &list_item, &self.me.borrow().clone());
        }
    }

    /// What the rename box says, while one is on screen.
    fn typed_name(&self) -> Option<String> {
        let (cell, _) = self.rectangles.cell_of(self.renaming.borrow().as_deref()?)?;
        views::typed_name(&cell)
    }

    /// End a renaming under way with the name typed so far.
    pub fn commit_rename(&self) {
        let Some(uri) = self.renaming.borrow().clone() else { return };
        let typed = self.typed_name();
        match self.model.position_of(&uri).and_then(|position| self.model.get(position)) {
            Some(item) => self.rename_done(&item, typed, false),
            None => _ = self.renaming.replace(None),
        }
    }

    /// Whether one click opens `item` (`OpenFilesWithSingleClick`, `OpenFoldersWithSingleClick`).
    fn opens_with_one_click(&self, item: &Item, touch: bool) -> bool {
        let options = self.services.options();
        let mode =
            if item.is_dir { &options.open_folders_with_single_click } else { &options.open_files_with_single_click };
        opens_with_one_click(mode, touch)
    }

    /// The selection changed: the item now selected alone is the one a second click renames (`SelectedItems`).
    fn selected_for_rename(&self) {
        if self.selection.selection().size() != 1 {
            self.reset_rename_click();
            return;
        }
        let weak = self.me.borrow().clone();
        glib::timeout_add_local_once(SELECTED_SETTLES, move || {
            if let Some(tab) = weak.upgrade()
                && let [item] = tab.selected().as_slice()
            {
                tab.pre_renaming.replace(Some(item.uri.clone()));
            }
        });
    }

    /// `CheckRenameDoubleClick`: a click on the name of the item a second click renames waits out the double-click
    /// time (a double click opens it instead), then renames it; a click on another item's name makes it the one.
    fn check_rename_click(&self, item: &Item) {
        self.stop_rename_wait();
        if self.pre_renaming.borrow().as_deref() != Some(item.uri.as_str()) {
            self.pre_renaming.replace(Some(item.uri.clone()));
            return;
        }
        if self.renaming.borrow().as_deref() == Some(item.uri.as_str()) {
            return;
        }
        let wait = gtk::Settings::default().map_or(DOUBLE_CLICK_MS, |s| s.gtk_double_click_time());
        let (weak, uri) = (self.me.borrow().clone(), item.uri.clone());
        let id = glib::timeout_add_local_once(Duration::from_millis(u64::try_from(wait).unwrap_or(0)), move || {
            let Some(tab) = weak.upgrade() else { return };
            tab.rename_wait.replace(None);
            if tab.pre_renaming.borrow().as_deref() == Some(uri.as_str()) && tab.renaming.borrow().is_none() {
                tab.renamed_by_click.set(Some(Instant::now()));
                tab.begin_rename(&uri);
            }
        });
        self.rename_wait.replace(Some(id));
    }

    /// `ResetRenameDoubleClick`.
    fn reset_rename_click(&self) {
        self.pre_renaming.replace(None);
        self.stop_rename_wait();
    }

    /// A second click on a name no longer renames it: something else came within the double-click time (a menu).
    pub fn stop_rename_wait(&self) {
        if let Some(id) = self.rename_wait.take() {
            id.remove();
        }
    }

    /// Select the item made at `uri` (shown at once: the monitor may not have told yet), unless another place is
    /// shown by now: unpacking an archive takes a while.
    pub fn select_made(&self, uri: &str) {
        if !self.place().lists(uri) {
            return;
        }
        if self.model.position_of(uri).is_none() {
            self.upsert(&gio::File::for_uri(uri));
        }
        self.select_uris(&[uri.to_owned()]);
    }

    /// The item at `old` was renamed to `new` here: shown so at once (the monitor may not have told yet). It stays
    /// selected, unless the click that ended the renaming has selected something else by now.
    pub fn renamed(&self, old: &str, new: &str) {
        if self.model.position_of(old).is_none() {
            return; // another place is shown by now
        }
        let item = listing::item_at(&gio::File::for_uri(new)).ok().filter(|item| self.visible(item)).map(Rc::new);
        let selected: Vec<String> =
            self.selected().iter().map(|i| if i.uri == old { new.to_owned() } else { i.uri.clone() }).collect();
        self.model.apply(item.into_iter().collect(), &[old.to_owned()]);
        if selected == [new] {
            self.select_uris(&selected);
        } else {
            self.reselect(&selected);
        }
    }

    /// Start timing a listing or search.
    fn start_timing(&self) {
        self.started.set(Some(Instant::now()));
        self.first_drawn.set(false);
    }

    /// Record when the next frame is drawn: the first items (`complete` false) or everything.
    fn time_frame(&self, complete: bool) {
        let Some(started) = self.started.get() else { return };
        let search = matches!(self.place(), Place::Search { .. });
        let services = Rc::clone(&self.services);
        let items = self.model.len();
        let record = move || {
            #[allow(clippy::cast_precision_loss)] // milliseconds of a listing
            let ms = started.elapsed().as_micros() as f64 / 1000.0;
            let mut timings = services.timings.get();
            let shown = if search { &mut timings.search } else { &mut timings.listing };
            if complete {
                shown.complete_ms = Some(ms);
                shown.items = items;
            } else {
                *shown = crate::services::Shown { first_ms: Some(ms), complete_ms: None, items };
            }
            services.timings.set(timings);
        };
        let Some(clock) = self.page.frame_clock() else {
            record(); // not on screen: nothing to wait for
            return;
        };
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let once = Rc::clone(&handler);
        let record = RefCell::new(Some(record));
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = once.borrow_mut().take() {
                clock.disconnect(id);
            }
            if let Some(record) = record.borrow_mut().take() {
                record();
            }
        });
        handler.replace(Some(id));
        self.page.queue_draw();
    }

    /// Items were added; true for the first of a listing (its first screen is then timed).
    fn items_arrived(&self) -> bool {
        self.give_keys();
        let first = !self.first_drawn.replace(true);
        if first {
            self.time_frame(false);
        }
        first
    }

    /// When the next frame has been drawn (at once when the page is not on screen).
    fn next_frame(&self) -> futures_channel::oneshot::Receiver<()> {
        let (sender, receiver) = futures_channel::oneshot::channel();
        let Some(clock) = self.page.frame_clock() else {
            let _ = sender.send(()); // nothing to wait for
            return receiver;
        };
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let once = Rc::clone(&handler);
        let sender = RefCell::new(Some(sender));
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = once.borrow_mut().take() {
                clock.disconnect(id);
            }
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(()); // the listing moved on
            }
        });
        handler.replace(Some(id));
        self.page.queue_draw();
        receiver
    }

    fn finished_listing(&self) {
        self.complete.set(true);
        self.fit_columns_if_wanted();
        self.give_keys();
        self.time_frame(true);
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

    /// How many items fill the items' area as it is now: a listing's first chunk, so its first screen is drawn
    /// without making the rows it does not show yet (GTK makes, styles and lays out a row for every item of the first
    /// chunk before drawing: with a 2 000-item first chunk it made 200 rows, and a large folder's first screen took
    /// 0.4 s). Rows of the Details size shown, as tall as they are: counted at Compact's 28 px, the default size's
    /// 36 px rows were 25 where 19 fit, and each made about a millisecond before the first screen.
    fn screenful(&self) -> usize {
        // the page the items are shown on: allocated even while Home or a message is showing in it
        let (width, height) = (self.page.width(), self.page.height());
        if width <= 0 || height <= 0 {
            return SCREENFUL_UNSIZED; // a new window, not laid out yet
        }
        let fit = |length: i32, step: i32| usize::try_from(length / step + 1).unwrap_or(1);
        match self.layout.get() {
            Layout::Details => fit(height, views::details_row(self.services.details_size())),
            Layout::Grid => {
                let tile = views::grid_width(self.services.grid_size());
                fit(width, tile) * fit(height, tile)
            }
        }
    }

    fn list(&self, folder: gio::File) {
        self.start_timing();
        let cancellable = gio::Cancellable::new();
        self.loading.replace(Some(cancellable.clone()));
        self.complete.set(false);
        // The worker starts reading first, while the window follows the move (its title, breadcrumbs, toolbar and
        // sidebar): a first screenful read meanwhile is in the first frame drawn, not one frame later.
        let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Result<Vec<Item>, ListError>>();
        let worker_folder = folder.uri().to_string();
        let first = self.screenful();
        let worker_cancel = cancellable.clone();
        // After the first screenful the worker waits until it is drawn (or the listing is dropped): reading on meanwhile
        // took a core's share from the frame being made, on a machine of two cores (and the rest is merged in only
        // after that frame anyway).
        let (resume, first_drawn) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let folder = gio::File::for_uri(&worker_folder);
            let chunks = sender.clone();
            let mut waited = false;
            let result = listing::list(&folder, &worker_cancel, first, |chunk| {
                let _ = chunks.unbounded_send(Ok(chunk)); // the tab moved on: nobody is listening
                if !std::mem::replace(&mut waited, true) {
                    let _ = first_drawn.recv(); // drawn, or the listing was dropped
                }
            });
            if let Err(err) = result {
                let _ = sender.unbounded_send(Err(err));
            }
        });
        self.emit(Event::Moved);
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
                        // items sorted in above the first shown would scroll a folder opened at its top away from
                        // it (GTK keeps the row it anchors on in place): it stays at the top unless scrolled
                        let at_top = tab.at_top();
                        tab.model.extend(shown);
                        if at_top && tab.model.len() > 0 {
                            tab.scroll_to(0, gtk::ListScrollFlags::NONE);
                        }
                        if tab.items_arrived() {
                            // the first screen is drawn before the rest of a large folder is merged in
                            let drawn = tab.next_frame();
                            drop(tab);
                            let _ = drawn.await; // a cancelled wait only means the tab went
                            let _ = resume.send(()); // the worker may have finished already
                        }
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
        on_change(&monitor, move |file, other, event| {
            let Some(tab) = weak.upgrade() else { return };
            match file {
                Some(file) => tab.followed(&file, other.as_ref(), event),
                None => tab.refresh(), // the location changed as a whole: list it again
            }
        });
        self.monitor.replace(Some(monitor));
    }

    /// A monitor's change: kept, and applied with the others that come within [`FOLLOW_SETTLE`] (a paste of
    /// thousands of files is thousands of changes, applied as one).
    fn followed(&self, file: &gio::File, other: Option<&gio::File>, event: gio::FileMonitorEvent) {
        let mut changes = self.changes.borrow_mut();
        match event {
            gio::FileMonitorEvent::Created
            | gio::FileMonitorEvent::MovedIn
            | gio::FileMonitorEvent::ChangesDoneHint
            | gio::FileMonitorEvent::AttributeChanged => changes.push((file.uri().to_string(), true)),
            gio::FileMonitorEvent::Deleted | gio::FileMonitorEvent::MovedOut | gio::FileMonitorEvent::Unmounted => {
                changes.push((file.uri().to_string(), false));
            }
            gio::FileMonitorEvent::Renamed => {
                changes.push((file.uri().to_string(), false));
                if let Some(other) = other {
                    changes.push((other.uri().to_string(), true));
                }
            }
            _ => return,
        }
        drop(changes);
        if self.settling.borrow().is_none() {
            let weak = self.me.borrow().clone();
            let id = glib::timeout_add_local_once(FOLLOW_SETTLE, move || {
                if let Some(tab) = weak.upgrade() {
                    tab.settling.replace(None);
                    tab.apply_changes();
                }
            });
            self.settling.replace(Some(id));
        }
    }

    /// Not while a name is typed: a change of it, or one that moves it, makes its row again, and the name being typed
    /// would be cut off there. They are applied as the renaming ends.
    fn apply_changes(&self) {
        if self.typed_name().is_some() || self.changes.borrow().is_empty() {
            return;
        }
        let changes = self.changes.take();
        // the folder's `.hidden` changed: which of its items are hidden changed with it (PROP-03, Q12), and those
        // hidden before may not be listed at all
        if let Place::Folder(folder) = self.place()
            && changes.iter().any(|(uri, _)| is_hidden_list_of(uri, &folder))
        {
            self.refresh();
            return;
        }
        // the last change of each item decides
        let mut last: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
        for (uri, present) in changes {
            last.insert(uri, present);
        }
        let was_empty = self.model.len() == 0;
        let selected: Vec<String> = self.selected().iter().map(|i| i.uri.clone()).collect();
        let mut upserts = Vec::new();
        let mut removals = Vec::new();
        for (uri, present) in last {
            match present.then(|| listing::item_at(&gio::File::for_uri(&uri))) {
                Some(Ok(item)) if self.visible(&item) => upserts.push(Rc::new(item)),
                _ => removals.push(uri), // gone (again), or hidden
            }
        }
        self.model.apply(upserts, &removals);
        self.reselect(&selected);
        if was_empty && self.model.len() > 0 {
            self.page.set_visible_child_name("folder");
        } else if self.model.len() == 0 && self.complete.get() {
            self.show_message(strings::EMPTY_FOLDER);
        }
        self.emit(Event::Selection);
    }

    /// An operation of this program changed `touched`: each listed item it covers is read again, as a monitor's
    /// change is (its Date modified, its size), keeping the selection. The folder's monitor is not told about a
    /// subfolder written into (inotify reports to a folder only its own entries); Windows is, and Files shows it.
    pub fn touched(&self, touched: &Touched) {
        let covered: Vec<String> = self
            .model
            .all()
            .iter()
            .filter(|item| touched.covers(&location::Location::from_uri(&item.uri)))
            .map(|item| item.uri.clone())
            .collect();
        if covered.is_empty() {
            return;
        }
        self.changes.borrow_mut().extend(covered.into_iter().map(|uri| (uri, true)));
        self.apply_changes();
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
        self.start_timing();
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
        let policy = AccountRestrictions::load_current_user();
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            while let Some(batch) = receiver.next().await {
                let Some(tab) = weak.upgrade() else { return };
                if cancellable.is_cancelled() {
                    return;
                }
                let allowed: Vec<Rc<Item>> = batch
                    .into_iter()
                    .filter(|item| gio::File::for_uri(&item.uri).path().is_none_or(|p| is_path_permitted(&policy, &p)))
                    .map(Rc::new)
                    .collect();
                if !allowed.is_empty() {
                    tab.model.extend(allowed);
                    tab.page.set_visible_child_name("folder");
                    tab.items_arrived();
                }
            }
            if let Some(tab) = weak.upgrade()
                && !cancellable.is_cancelled()
            {
                tab.finished_listing();
                tab.follow_search();
            }
        });
    }

    /// Search results follow changes (SRCH-01, "updating live"): when the index or the searched folder changes,
    /// the search runs again a moment later and the results are replaced.
    fn follow_search(&self) {
        let Place::Search { root, query } = self.place() else { return };
        let mut watched = Vec::new();
        if let Some(path) = gio::File::for_uri(&root).path()
            && let Some(db) = self.services.index_for(&path)
        {
            let mut log = db.clone().into_os_string();
            log.push(INDEX_LOG_SUFFIX);
            watched.push(gio::File::for_path(log));
            watched.push(gio::File::for_path(db));
        }
        let mut monitors = Vec::new();
        for file in watched {
            if let Ok(monitor) = file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
                monitors.push(monitor);
            }
        }
        if let Ok(monitor) =
            gio::File::for_uri(&root).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            monitors.push(monitor);
        }
        for monitor in &monitors {
            let (weak, root, query) = (self.me.borrow().clone(), root.clone(), query.clone());
            on_change(monitor, move |_, _, _| {
                let Some(tab) = weak.upgrade() else { return };
                if let Some(id) = tab.rerun.take() {
                    id.remove();
                }
                let (again, root, query) = (Rc::downgrade(&tab), root.clone(), query.clone());
                let id = glib::timeout_add_local_once(SEARCH_SETTLE, move || {
                    if let Some(tab) = again.upgrade() {
                        tab.rerun.replace(None);
                        tab.search_again(&root, &query);
                    }
                });
                tab.rerun.replace(Some(id));
            });
        }
        self.refollow.replace(monitors);
    }

    /// Run the search again, replacing the results once complete (the selection stays where it was).
    fn search_again(&self, root: &str, query: &str) {
        let Some(path) = gio::File::for_uri(root).path() else { return };
        let search = Search {
            index: self.services.index_for(&path),
            root: path,
            query: query.to_owned(),
            show_hidden: self.services.show_hidden.get(),
            show_dot_files: self.services.show_dot_files.get(),
        };
        let (sender, receiver) = futures_channel::oneshot::channel::<Vec<Item>>();
        let cancellable = gio::Cancellable::new();
        if let Some(previous) = self.loading.replace(Some(cancellable.clone())) {
            previous.cancel();
        }
        let worker_cancel = cancellable.clone();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            search.run(&worker_cancel, |batch, _| all.extend(batch));
            let _ = sender.send(all); // the tab moved on
        });
        let policy = AccountRestrictions::load_current_user();
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            let (Ok(all), Some(tab)) = (receiver.await, weak.upgrade()) else { return };
            if cancellable.is_cancelled() {
                return;
            }
            let selected: Vec<String> = tab.selected().iter().map(|i| i.uri.clone()).collect();
            let allowed: Vec<Rc<Item>> = all
                .into_iter()
                .filter(|item| gio::File::for_uri(&item.uri).path().is_none_or(|p| is_path_permitted(&policy, &p)))
                .map(Rc::new)
                .collect();
            tab.model.set(allowed);
            tab.select_uris(&selected);
            tab.page.set_visible_child_name(if tab.model.len() == 0 { "message" } else { "folder" });
            tab.emit(Event::Selection);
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
            let now = Instant::now();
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
            Place::Network(None) => strings::NETWORK.to_owned(),
            Place::Network(Some(host)) => host,
            Place::Settings => strings::SETTINGS.to_owned(),
            Place::Search { query, .. } => strings::with_texts(strings::SEARCH_RESULTS_FOR, &[&query]),
            Place::Folder(uri) if Place::Folder(uri.clone()).is_trash() => strings::RECYCLE_BIN.to_owned(),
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

/// Whether `uri` is the `.hidden` list of the folder at `folder`.
fn is_hidden_list_of(uri: &str, folder: &str) -> bool {
    let file = gio::File::for_uri(uri);
    file.basename().is_some_and(|name| name == std::path::Path::new(neodesk_explorer_core::hidden::HIDDEN_LIST))
        && file.parent().is_some_and(|parent| parent.equal(&gio::File::for_uri(folder)))
}

// ── Settings (SET-00, SET-LAY-02/03/05) ──────────────────────────────────────────────────────────────────────────

/// `[explorer] default_sort` as Files' `SortOption`.
fn sort_option(name: &str) -> SortOption {
    match name {
        "date-modified" => SortOption::DateModified,
        "date-created" => SortOption::DateCreated,
        "size" => SortOption::Size,
        "type" => SortOption::FileType,
        _ => SortOption::Name,
    }
}

/// A layout and sort as a folder's preferences.
fn prefs_of((layout, sort): (Layout, SortSettings), columns: ColumnLayout) -> Prefs {
    Prefs {
        mode: if layout == Layout::Grid { Mode::Grid } else { Mode::Details },
        sort: sort.option as u8,
        descending: sort.direction == SortDirection::Descending,
        alongside: sort.alongside,
        files_first: sort.files_first,
        columns,
    }
}

/// A folder's preferences as a layout and sort.
fn view_of(prefs: Prefs) -> (Layout, SortSettings) {
    let option = [
        SortOption::Name,
        SortOption::DateModified,
        SortOption::DateCreated,
        SortOption::Size,
        SortOption::FileType,
        SortOption::SyncStatus,
        SortOption::FileTag,
        SortOption::OriginalFolder,
        SortOption::DateDeleted,
        SortOption::Path,
    ]
    .into_iter()
    .find(|o| *o as u8 == prefs.sort)
    .unwrap_or(SortOption::Name);
    let layout = if prefs.mode == Mode::Grid { Layout::Grid } else { Layout::Details };
    let direction = if prefs.descending { SortDirection::Descending } else { SortDirection::Ascending };
    (layout, SortSettings { option, direction, alongside: prefs.alongside, files_first: prefs.files_first })
}

/// `[explorer] default_layout`'s name of `layout`.
fn layout_name(layout: Layout) -> &'static str {
    if layout == Layout::Grid { "grid" } else { "details" }
}

/// `[explorer] default_sort`'s name of `option`, for those that may be every folder's.
fn sort_name(option: SortOption) -> Option<&'static str> {
    Some(match option {
        SortOption::Name => "name",
        SortOption::DateModified => "date-modified",
        SortOption::DateCreated => "date-created",
        SortOption::Size => "size",
        SortOption::FileType => "type",
        _ => return None,
    })
}

/// The layout and order a new tab starts with: Settings › Layout's (`LayoutSettingsService.Default*`).
#[must_use]
pub fn default_view(options: &neodesk_core::config::ExplorerConfig) -> (Layout, SortSettings) {
    let layout = if options.default_layout == "grid" { Layout::Grid } else { Layout::Details };
    let direction = if options.default_sort_descending { SortDirection::Descending } else { SortDirection::Ascending };
    let sort = SortSettings {
        option: sort_option(&options.default_sort),
        direction,
        alongside: options.default_sort_priority == "together",
        files_first: options.default_sort_priority == "files-first",
    };
    (layout, sort)
}

/// The settings that keep a column's defaults (`LayoutSettingsService`): whether it is shown (Name always is) and its
/// width.
const fn column_keys(id: ColumnId) -> (Option<&'static str>, &'static str) {
    match id {
        ColumnId::Name => (None, "name_column_width"),
        ColumnId::Path => (Some("show_path_column"), "path_column_width"),
        ColumnId::OriginalPath => (Some("show_original_path_column"), "original_path_column_width"),
        ColumnId::DateDeleted => (Some("show_date_deleted_column"), "date_deleted_column_width"),
        ColumnId::DateModified => (Some("show_date_column"), "date_modified_column_width"),
        ColumnId::Type => (Some("show_type_column"), "type_column_width"),
        ColumnId::Size => (Some("show_size_column"), "size_column_width"),
    }
}

/// Details' columns for a folder with none of its own (`LayoutPreferencesItem()`: Settings' show flags, widths and
/// order).
#[must_use]
pub fn default_columns(options: &neodesk_core::config::ExplorerConfig) -> ColumnLayout {
    let get = |key: &str| options.get(key);
    let shown = columns::BUILT_IN.map(|id| match column_keys(id).0.and_then(get) {
        Some(Value::Bool(shown)) => shown,
        _ => true,
    });
    let widths = columns::BUILT_IN.map(|id| match get(column_keys(id).1) {
        Some(Value::Int(width)) => i32::try_from(width).unwrap_or_else(|_| id.default_width()),
        _ => id.default_width(),
    });
    let order: Vec<ColumnId> = options.column_order.iter().filter_map(|key| ColumnId::from_key(key)).collect();
    ColumnLayout::new(&order, widths, shown)
}

/// The settings that make `columns` the defaults (`SetDefaultLayoutPreferences`), where `location`'s columns are
/// the ones known (`SetLayoutPreferencesForPath` keeps a column hidden at the place, `IsHidden`, as it was). A width
/// is kept only for a column shown (`LayoutSettingsService`'s width setters).
fn default_column_settings(columns: &ColumnLayout, location: Option<Location>) -> Vec<(&'static str, Value)> {
    let mut settings = Vec::new();
    for id in columns::BUILT_IN {
        if location.is_some_and(|location| !columns::available(id, location)) {
            continue;
        }
        let (show, width) = column_keys(id);
        if let Some(show) = show {
            settings.push((show, Value::Bool(columns.shown(id))));
        }
        if columns.shown(id) {
            settings.push((width, Value::Int(i64::from(columns.width(id)))));
        }
    }
    let order = columns.order().iter().map(|id| id.key().to_owned()).collect();
    settings.push(("column_order", Value::List(order)));
    settings
}

/// Where a folder's preferences are kept: its path, or its URI for a place that has none (the Recycle Bin, as Files
/// keeps `Shell:RecycleBinFolder`'s).
fn folder_key(uri: &str) -> std::path::PathBuf {
    gio::File::for_uri(uri).path().unwrap_or_else(|| uri.into())
}

/// The header menu's actions: their group, and each action's name.
const COLUMN_ACTIONS: &str = "columns";
const FIT_ALL: &str = "fit-all";
const SET_DEFAULT: &str = "set-default";
const SHOW_COLUMN: &str = "show-";

/// How long Files waits after the items change before it fits the columns (`AutoFitColumnsIfEnabled`'s debounce).
const AUTO_FIT_WAIT: Duration = Duration::from_millis(250);

impl Tab {
    /// The folder at `uri`'s own layout, sort and columns (`LayoutPreferencesManager.GetLayoutPreferencesForPath`):
    /// the defaults when every folder shares them (`SyncFolderPreferencesAcrossDirectories`) or it has none of its
    /// own.
    fn take_folder_prefs(&self, uri: &str) {
        let prefs = {
            let options = self.services.options();
            let defaults = prefs_of(default_view(&options), default_columns(&options));
            let own = (!options.sync_folder_preferences)
                .then(|| folder_key(uri))
                .zip(self.services.layouts.as_ref())
                .and_then(|(path, book)| book.get(&path, defaults));
            own.unwrap_or(defaults)
        };
        let (layout, sort) = view_of(prefs);
        self.layout.set(layout);
        self.columns.set(prefs.columns);
        if self.model.sort_settings() != sort {
            self.model.resort(sort);
        }
        self.show_sort_indicator();
    }

    /// Keep the layout, sort and columns shown as the folder's own (`SetLayoutPreferencesForPath`), or as every
    /// folder's.
    fn keep_folder_prefs(&self) {
        let Place::Folder(uri) = self.place() else { return };
        let prefs = prefs_of((self.layout.get(), self.model.sort_settings()), self.columns.get());
        let (sync, defaults) = {
            let options = self.services.options();
            (options.sync_folder_preferences, prefs_of(default_view(&options), default_columns(&options)))
        };
        if sync {
            // every folder's: Settings' defaults (Path, Original folder and Date deleted are not kept as every folder's)
            let (layout, sort) = view_of(prefs);
            let mut settings = vec![
                ("default_layout", Value::Str(layout_name(layout).to_owned())),
                ("default_sort_descending", Value::Bool(sort.direction == SortDirection::Descending)),
            ];
            if let Some(name) = sort_name(sort.option) {
                settings.push(("default_sort", Value::Str(name.to_owned())));
            }
            let priority = if sort.alongside {
                "together"
            } else if sort.files_first {
                "files-first"
            } else {
                "folders-first"
            };
            settings.push(("default_sort_priority", Value::Str(priority.to_owned())));
            settings.extend(default_column_settings(&prefs.columns, self.location()));
            self.services.set_options(&settings);
            return;
        }
        let Some(book) = self.services.layouts.as_ref() else { return };
        let path = folder_key(&uri);
        if let Err(err) = book.set(&path, prefs, defaults) {
            glib::g_warning!("neodesk-explorer", "{}: its layout is not kept: {err}", path.display());
        }
    }

    /// The place whose columns Details shows.
    fn location(&self) -> Option<Location> {
        self.details.borrow().as_ref().map(|(_, _, location, _)| *location)
    }

    /// The Details size's icon (what the Name column draws besides Files' width of it).
    fn details_icon(&self) -> i32 {
        views::details_icon(self.services.details_size())
    }

    /// Details shows `columns` now (a change made in it, or to be made to it): kept as the tab's, and as what the view
    /// was made with when the view shows them already.
    fn columns_now(&self, columns: ColumnLayout) {
        self.columns.set(columns);
        if let Some((_, _, _, made_with)) = self.details.borrow_mut().as_mut() {
            *made_with = columns;
        }
    }

    /// A divider or a header was dragged (or only clicked): take the widths and order Details shows now
    /// (`GridSplitter_ManipulationCompleted`, `HeaderGrid_ReorderPointerReleased`).
    fn columns_dragged(&self) {
        let icon = self.details_icon();
        let (before, after, widths) = {
            let details = self.details.borrow();
            let Some((view, made, location, _)) = details.as_ref() else { return };
            views::keep_filler_last(view, made);
            (self.columns.get().visible(*location), views::shown_order(view, made), views::widths(view, made, icon))
        };
        let mut columns = self.columns.get();
        columns.follow_reorder(&before, &after);
        // the first column draws the row's padding: a move gives the widths their own again
        let moved = before != after;
        if !moved {
            for (id, width) in widths {
                columns.set_width(id, width);
            }
        }
        if columns == self.columns.get() {
            return;
        }
        self.columns_now(columns);
        if moved && let Some((view, made, ..)) = self.details.borrow().as_ref() {
            views::set_widths(view, made, &columns, icon);
        }
        self.keep_folder_prefs();
    }

    /// Fit the column `id` (`ResizeColumnToFit`), not kept yet.
    fn fit_column(&self, id: ColumnId) {
        let items = self.model.all();
        let width = {
            let details = self.details.borrow();
            let Some((view, ..)) = details.as_ref() else { return };
            views::fit_width(view, id, &items)
        };
        let Some(width) = width else { return };
        let mut columns = self.columns.get();
        columns.set_width(id, width);
        self.columns_now(columns);
        if let Some((view, made, ..)) = self.details.borrow().as_ref() {
            views::set_widths(view, made, &columns, self.details_icon());
        }
    }

    /// "Size all columns to fit" (`AutoFitColumns`): every column shown, fitted, not kept as the folder's.
    pub fn fit_all_columns(&self) {
        let shown = self.location().map_or_default(|location| self.columns.get().visible(location));
        for id in shown {
            self.fit_column(id);
        }
    }

    /// `AutoFitColumnsIfEnabled`: fit the columns a while after the items changed, when Settings says so
    /// (`AutoSizeColumnsInDetailsLayout`).
    fn fit_columns_if_wanted(&self) {
        if !crate::display::now().fit_columns || self.layout.get() != Layout::Details {
            return;
        }
        if let Some(id) = self.auto_fit.take() {
            id.remove();
        }
        let weak = self.me.borrow().clone();
        let id = glib::timeout_add_local_once(AUTO_FIT_WAIT, move || {
            if let Some(tab) = weak.upgrade() {
                tab.auto_fit.replace(None);
                tab.fit_all_columns();
            }
        });
        self.auto_fit.replace(Some(id));
    }

    /// Show or hide the column `id` (`SetColumnVisibility`), kept as the folder's.
    fn show_column(&self, id: ColumnId, shown: bool) {
        let mut columns = self.columns.get();
        columns.set_shown(id, shown);
        if columns == self.columns.get() {
            return;
        }
        self.columns_now(columns);
        if let Some((view, made, ..)) = self.details.borrow().as_ref() {
            for (column, _) in made.iter().filter(|(_, made_id)| *made_id == id) {
                column.set_visible(shown);
            }
            views::set_widths(view, made, &columns, self.details_icon());
        }
        self.keep_folder_prefs();
    }

    /// The header's menu (`HeaderGridMenuFlyout`): "Size all columns to fit", a check item for each column the place
    /// has but Name, in their order, and "Set as default". "More" (other properties' columns) is COL-07's.
    fn header_menu(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let Some(location) = self.location() else { return };
        let Some(me) = self.me.borrow().upgrade() else { return };
        let actions = gio::SimpleActionGroup::new();
        let fit = gio::SimpleAction::new(FIT_ALL, None);
        fit.set_enabled(self.model.len() > 0); // AutoFitColumnsAction.IsExecutable: HasItem
        let weak = Rc::downgrade(&me);
        fit.connect_activate(move |_, _| {
            if let Some(tab) = weak.upgrade() {
                tab.fit_all_columns();
            }
        });
        actions.add_action(&fit);
        let toggles = gio::Menu::new();
        let columns = self.columns.get();
        for id in columns.menu(location) {
            let name = format!("{SHOW_COLUMN}{}", id.key().replace('_', "-"));
            let action = gio::SimpleAction::new_stateful(&name, None, &columns.shown(id).to_variant());
            let weak = Rc::downgrade(&me);
            action.connect_activate(move |action, _| {
                let shown = !action.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
                action.set_state(&shown.to_variant());
                if let Some(tab) = weak.upgrade() {
                    tab.show_column(id, shown);
                }
            });
            actions.add_action(&action);
            let item = gio::MenuItem::new(Some(views::column(id).title), Some(&format!("{COLUMN_ACTIONS}.{name}")));
            item.set_attribute_value(crate::menu::CHECK, Some(&crate::menu::TOGGLE.to_variant()));
            toggles.append_item(&item);
        }
        let set_default = gio::SimpleAction::new(SET_DEFAULT, None);
        let weak = Rc::downgrade(&me);
        set_default.connect_activate(move |_, _| {
            if let Some(tab) = weak.upgrade() {
                let settings = default_column_settings(&tab.columns.get(), None);
                tab.services.set_options(&settings);
            }
        });
        actions.add_action(&set_default);
        widget.insert_action_group(COLUMN_ACTIONS, Some(&actions));
        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        first.append(Some(strings::SIZE_ALL_COLUMNS_TO_FIT), Some(&format!("{COLUMN_ACTIONS}.{FIT_ALL}")));
        menu.append_section(None, &first);
        menu.append_section(None, &toggles);
        let last = gio::Menu::new();
        last.append(Some(strings::SET_AS_DEFAULT), Some(&format!("{COLUMN_ACTIONS}.{SET_DEFAULT}")));
        menu.append_section(None, &last);
        // DetailsLayoutPage.xaml's HeaderGrid ContextFlyout: a MenuFlyout, unrolled
        crate::menu::popup(&menu, |_, _| None, widget, Some((x, y)), crate::menu::Opening::Unrolled);
    }

    /// Start in the default layout and order.
    fn take_defaults(&self) {
        let (layout, sort) = default_view(&self.services.options());
        self.layout.set(layout);
        self.model.resort(sort);
    }

    /// Show Settings in this tab (`SettingsPage.OnNavigatedTo`), made the first time.
    fn show_settings(&self) {
        let made = self.settings.borrow().clone();
        let settings = made.unwrap_or_else(|| {
            let settings = crate::settings::SettingsPage::new(&self.services);
            self.page.add_named(&settings.widget, Some(SETTINGS_PAGE));
            self.settings.replace(Some(Rc::clone(&settings)));
            settings
        });
        settings.apply_search("");
        self.page.set_visible_child_name(SETTINGS_PAGE);
        self.complete.set(true);
        self.emit(Event::Moved);
    }

    /// Show the native Network neighborhood (`host == None`) or a computer's SMB shares (`H87`).
    fn show_network(&self, host: Option<&str>) {
        let made = self.network.borrow().clone();
        let net = made.unwrap_or_else(|| {
            let net = crate::network::NetworkPage::new(&self.services);
            if let Some(ui) = self.network_host.borrow().clone() {
                net.set_host(ui);
            }
            self.page.add_named(&net.widget, Some(NETWORK_PAGE));
            self.network.replace(Some(Rc::clone(&net)));
            net
        });
        net.show(host);
        self.page.set_visible_child_name(NETWORK_PAGE);
        self.complete.set(true);
        self.emit(Event::Moved);
    }

    /// What the Omnibar's search finds when Settings is shown: settings. Whether it was shown.
    pub fn settings_search(&self, query: &str) -> bool {
        if !matches!(self.place(), Place::Settings) {
            return false;
        }
        if let Some(settings) = self.settings.borrow().as_ref() {
            settings.apply_search(query);
        }
        true
    }

    /// A setting changed: what is shown follows it at once (`ShellViewModel`'s `RefreshItems` for the folder
    /// settings; the columns are made again with the Details settings). The layout and order a tab has are its own,
    /// as in Files with per-folder preferences; a new tab takes the new defaults.
    pub fn options_changed(&self) {
        if matches!(self.place(), Place::Home | Place::Network(_) | Place::Settings) {
            return;
        }
        self.details.replace(None);
        self.refresh();
    }
}

/// Files' `SingleClickOpenMode.ShouldOpenWithSingleClick`: whether one click (or tap) on an item opens it.
#[must_use]
pub fn opens_with_one_click(mode: &str, touch: bool) -> bool {
    match mode {
        "always" => true,
        "mouse" => !touch, // a mouse, a pen, or a device not known
        "touch" => touch,
        _ => false,
    }
}

/// The name of the tab's Settings page in its stack.
const SETTINGS_PAGE: &str = "settings";
/// The name of the tab's Network neighborhood page in its stack.
const NETWORK_PAGE: &str = "network";

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(cancel) = self.loading.get_mut().take() {
            cancel.cancel();
        }
    }
}
