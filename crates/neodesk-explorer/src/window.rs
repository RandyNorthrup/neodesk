// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/Widgets/BaseWidgetViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/Widgets/QuickAccessWidgetViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/Widgets/DrivesWidgetViewModel.cs (MIT)

//! A File Explorer window (WIN-01, WIN-02, Files' `MainPage.xaml`): tabs in the title bar, the navigation toolbar,
//! the sidebar beside the command toolbar and the tab's page, and the status bar. Everything the user can do is a
//! window action (`win.*`), shared by the toolbar, the menus and the keys (KEY-01…41), so each works from the
//! keyboard (AC-FILES-1-10).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::restrictions::AccountRestrictions;
use neodesk_core::{launching, web_shortcut};
use neodesk_explorer_core::address::{self, Place, TRASH_URI};
use neodesk_explorer_core::drives::DriveKind;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::motion;
use neodesk_explorer_core::new_items;
use neodesk_explorer_core::operations::{self, Operation, Request, Touched};
use neodesk_explorer_core::options::{SortDirection, SortOption};
use neodesk_explorer_core::sidebar_mode::{self, DisplayMode, Dragged};
use neodesk_explorer_core::size;
use neodesk_explorer_core::sorting::SortSettings;
use neodesk_explorer_core::suggestions;

use crate::archive::{self, ArchiveError, ArchiveFormat};
use crate::chrome::{CommandBar, NavBar, StatusBar, TabButton, TitleBar};
use crate::dialogs;
use crate::display;
use crate::general_page;
use crate::home::HomePage;
use crate::icons;
use crate::jobs::{self, Purpose, StatusCenter};
use crate::menu::{self, Opening};
use crate::mica::Mica;
use crate::properties;
use crate::quicklook::QuickLook;
use crate::services::{
    Change, Palette, Services, drive_allowed_by_policy, is_path_permitted, restriction_denied_message,
};
use crate::sidebar::{self, Entry, Sidebar};
use crate::strings;
use crate::tab::{self, Layout, Tab};

const COPIED_FILES: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";
const CLIPBOARD_LIMIT: usize = 4 * 1024 * 1024;
/// How often the window polls an archive worker thread for its result.
const ARCHIVE_POLL: std::time::Duration = std::time::Duration::from_millis(60);
const TAB_KEYS: u32 = 9;
const DEFAULT_WIDTH: i32 = 1100;
const DEFAULT_HEIGHT: i32 = 700;
/// Files' adaptive trigger from which the navigation buttons are all shown (`NavigationToolbar.xaml`'s
/// `NavigationStates`, 540); the sidebar's (641) is `sidebar_mode::BESIDE_FROM`.
const BUTTONS_FROM: i32 = 540;
/// File Explorer's window has the floating pane's chrome (`MainPage.xaml`: `UseFloatingPaneStyle="True"`).
const FLOATING_PANE: bool = true;

const EXPLORER_MENU_PATH: &str = "/org/neodesk/FileExplorer/Menu";
const EXPLORER_APP_ID: &str = "org.neodesk.FileExplorer";
const EXPLORER_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New Tab", shortcut: Some(&["Control", "t"]) },
            MenuEntry::Action { id: 102, label: "New Window", shortcut: Some(&["Control", "n"]) },
            MenuEntry::Separator { id: 103 },
            MenuEntry::Action { id: 104, label: "New Folder", shortcut: Some(&["Control", "Shift", "n"]) },
            MenuEntry::Action { id: 105, label: "New File", shortcut: None },
            MenuEntry::Separator { id: 106 },
            MenuEntry::Action { id: 107, label: "Close Tab", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Cut", shortcut: Some(&["Control", "x"]) },
            MenuEntry::Action { id: 202, label: "Copy", shortcut: Some(&["Control", "c"]) },
            MenuEntry::Action { id: 203, label: "Paste", shortcut: Some(&["Control", "v"]) },
            MenuEntry::Separator { id: 204 },
            MenuEntry::Action { id: 205, label: "Rename", shortcut: Some(&["F2"]) },
            MenuEntry::Action { id: 206, label: "Delete", shortcut: Some(&["Delete"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Refresh", shortcut: Some(&["F5"]) },
            MenuEntry::Action { id: 302, label: "Home", shortcut: Some(&["Alt", "Home"]) },
            MenuEntry::Action { id: 303, label: "Search", shortcut: Some(&["Control", "f"]) },
            MenuEntry::Separator { id: 304 },
            MenuEntry::Action { id: 305, label: "Properties", shortcut: Some(&["Alt", "Return"]) },
        ],
    },
];

/// One tab of the window and what draws it.
struct Open {
    tab: Rc<Tab>,
    button: TabButton,
    home: HomePage,
}

/// Optional right-hand Dual-Pane Split View pane.
struct SecondaryPane {
    container: gtk::Box,
    tab: Rc<Tab>,
    path_label: gtk::Label,
    home: HomePage,
}

/// What a window asks the resident process for.
pub trait Owner: 'static {
    /// A new window showing `places` (Ctrl+N, "Open in new window").
    fn new_window(&self, places: Vec<Place>);
}

/// A File Explorer window.
#[allow(clippy::struct_field_names)] // `window.window`: the GTK window of a File Explorer window
pub struct Window {
    /// The GTK window.
    pub window: gtk::ApplicationWindow,
    services: Rc<Services>,
    titlebar: TitleBar,
    nav: NavBar,
    command: CommandBar,
    status: StatusBar,
    sidebar: RefCell<Option<Rc<Sidebar>>>,
    paned: gtk::Paned,
    over: gtk::Overlay,
    dismiss: gtk::Box,
    /// The window is narrower than `sidebar_mode::BESIDE_FROM`: the sidebar is Minimal, over the content.
    minimal: Cell<bool>,
    /// An Expanded sidebar's width (`OpenPaneLength`), kept while it is Compact.
    open_length: Cell<i32>,
    /// The sidebar's width is being set here, not dragged.
    placing: Cell<bool>,
    /// The Minimal pane is open (`IsPaneOpen`), and how far it is out of view (1: all of it) while it slides.
    pane_open: Cell<bool>,
    pane_away: Cell<f64>,
    center: Rc<StatusCenter>,
    split: gtk::Paned,
    pages: gtk::Stack,
    secondary: RefCell<Option<SecondaryPane>>,
    secondary_active: Cell<bool>,
    quicklook: RefCell<Option<Rc<QuickLook>>>,
    tabs: RefCell<Vec<Open>>,
    current: Cell<usize>,
    /// The tabs closed, last on top (`BaseTabBar.RecentlyClosedTabs`): each entry is reopened at once, a closed tab
    /// alone or the tabs of the last session.
    closed: RefCell<Vec<Vec<Place>>>,
    /// Dragged items held over a tab or a breadcrumb show it after a while (`HoverToOpenTimespan`).
    drop_hover: crate::dnd::Hover,
    owner: Weak<dyn Owner>,
    actions: gio::SimpleActionGroup,
    steps: RefCell<Vec<Place>>,
    shown: RefCell<Option<Place>>,
    mica: Rc<Mica>,
    /// The clipboard holds files (`App.AppModel.IsPasteEnabled`): Paste can be chosen.
    pastable: Cell<bool>,
    /// The window's height, for what the sidebar shows (`WindowHeightStates`).
    window_height: Cell<i32>,
    /// The address bar's suggestions (NAV-05): their list, its popover, and where each goes.
    suggestions: gtk::ListBox,
    suggestions_popover: gtk::Popover,
    shown_suggestions: RefCell<Vec<suggestions::Suggestion>>,
    asking: RefCell<suggestions::Asking>,
    me: RefCell<Weak<Window>>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

/// What a drop of what `target` is offered does on the breadcrumb of the folder `uri` (`on_breadcrumb`).
fn crumb_decision(target: &gtk::DropTarget, uri: &str) -> Option<neodesk_explorer_core::drop::Decision> {
    use neodesk_explorer_core::drop;
    let (dragged, _) = crate::dnd::offered(target)?;
    let file = gio::File::for_uri(uri);
    let name = file.basename().map_or_else(|| uri.to_owned(), |b| b.to_string_lossy().into_owned());
    let kind = if Place::Folder(uri.to_owned()).is_trash() { drop::Kind::RecycleBin } else { drop::Kind::Folder };
    let place = drop::Target { uri, name: &name, device: crate::dnd::device_of(&file), kind };
    crate::dnd::allowed(target.current_drop().as_ref(), drop::on_breadcrumb(&dragged, &place))
}

impl Window {
    /// A window showing `places` (Home when empty), each in its own tab.
    pub fn new(
        app: &gtk::Application,
        services: &Rc<Services>,
        owner: Weak<dyn Owner>,
        places: Vec<Place>,
    ) -> Rc<Self> {
        let window = build_application_window(app, services);
        let titlebar = TitleBar::new();
        let nav = NavBar::new();
        let command = CommandBar::new();
        let status = StatusBar::new();
        let pages = gtk::Stack::new();
        pages.set_vexpand(true);
        pages.set_hexpand(true);
        let split = build_split_paned(&pages);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("explorer-content");
        content.append(&command.widget);
        content.append(&split);
        content.append(&status.widget);
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_end_child(Some(&content));
        paned.set_position(sidebar_mode::OPEN_PANE_LENGTH);
        paned.set_shrink_start_child(false);
        paned.set_resize_start_child(false);
        let over = gtk::Overlay::builder().child(&paned).vexpand(true).build();
        over.add_css_class("explorer-sidebar-view"); // SidebarView: its PaneBackground is behind the pane and content
        let dismiss = gtk::Box::builder().visible(false).build(); // a click outside the sidebar closes it
        over.add_overlay(&dismiss);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("explorer-root");
        root.append(&titlebar.widget);
        root.append(&nav.widget);
        root.append(&over);
        let mica = Mica::new(services, false);
        let overlay = gtk::Overlay::builder().child(&mica.widget).build();
        overlay.add_overlay(&root);
        overlay.set_measure_overlay(&root, true);
        let sizer = gtk::DrawingArea::builder().can_target(false).accessible_role(gtk::AccessibleRole::None).build();
        overlay.add_overlay(&sizer);
        window.set_child(Some(&overlay));
        let center = StatusCenter::new(&nav.status, &nav.ring, services);
        let this = Rc::new(Self {
            window,
            services: Rc::clone(services),
            titlebar,
            nav,
            command,
            status,
            sidebar: RefCell::default(),
            paned,
            over,
            dismiss,
            minimal: Cell::new(false),
            open_length: Cell::new(sidebar_mode::OPEN_PANE_LENGTH),
            placing: Cell::new(false),
            pane_open: Cell::new(false),
            pane_away: Cell::new(1.0),
            center,
            split,
            pages,
            secondary: RefCell::default(),
            secondary_active: Cell::new(false),
            quicklook: RefCell::default(),
            tabs: RefCell::default(),
            current: Cell::new(0),
            closed: RefCell::default(),
            drop_hover: crate::dnd::Hover::default(),
            owner,
            actions: gio::SimpleActionGroup::new(),
            steps: RefCell::default(),
            shown: RefCell::default(),
            mica,
            pastable: Cell::new(false),
            window_height: Cell::new(DEFAULT_HEIGHT),
            suggestions: gtk::ListBox::new(),
            suggestions_popover: suggestions_popover(),
            shown_suggestions: RefCell::default(),
            asking: RefCell::default(),
            me: RefCell::default(),
            menu_reg: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        this.install_app_menu();
        this.install_quicklook(&overlay);
        this.install_primary_focus_click();
        this.mica.follow(this.window.upcast_ref());
        ring_for_keys_only(&this.window);
        this.install_sidebar(Sidebar::new(services, &this));
        this.history_menus();
        this.follow_width(&sizer);
        this.install_actions();
        this.install_keys();
        this.connect_omnibar();
        this.follow();
        this.follow_clipboard();
        if places.is_empty() {
            this.add_tab(Place::Home, true);
        }
        for (index, place) in places.into_iter().enumerate() {
            this.add_tab(place, index == 0);
        }
        this
    }

    /// Follow whether the clipboard holds files (`App.AppModel.IsPasteEnabled`, from the clipboard's `ContentChanged`).
    fn follow_clipboard(&self) {
        let clipboard = self.window.clipboard();
        let holds_files = |clipboard: &gdk::Clipboard| {
            let formats = clipboard.formats();
            formats.contain_mime_type(COPIED_FILES) || formats.contain_mime_type(URI_LIST)
        };
        self.pastable.set(holds_files(&clipboard));
        let weak = self.me.borrow().clone();
        clipboard.connect_changed(move |clipboard| {
            if let Some(window) = weak.upgrade() {
                window.pastable.set(holds_files(clipboard));
                window.selection_changed();
            }
        });
    }

    /// Follow what is shared between windows, and being maximised.
    fn follow(&self) {
        const DRIVE_USAGE_POLL_S: u32 = 5;
        let weak = self.me.borrow().clone();
        self.services.listen(move |change| {
            let Some(window) = weak.upgrade() else { return glib::ControlFlow::Break };
            window.shared_changed(change);
            glib::ControlFlow::Continue
        });
        let weak = self.me.borrow().clone();
        self.services.listen_touched(move |touched| {
            let Some(window) = weak.upgrade() else { return glib::ControlFlow::Break };
            for open in window.tabs.borrow().iter() {
                open.tab.touched(touched);
            }
            if let Some(pane) = window.secondary.borrow().as_ref() {
                pane.tab.touched(touched);
            }
            window.refresh_home_drives();
            glib::ControlFlow::Continue
        });
        let weak = self.me.borrow().clone();
        glib::timeout_add_seconds_local(DRIVE_USAGE_POLL_S, move || {
            let Some(window) = weak.upgrade() else { return glib::ControlFlow::Break };
            let home_visible = window.left_tab().is_some_and(|t| t.place() == Place::Home)
                || window.secondary.borrow().as_ref().is_some_and(|p| p.tab.place() == Place::Home);
            if window.window.is_visible() && home_visible {
                window.refresh_home_drives();
            }
            glib::ControlFlow::Continue
        });
        let weak = self.me.borrow().clone();
        self.window.connect_maximized_notify(move |w| {
            if let Some(window) = weak.upgrade() {
                window.titlebar.set_maximised(w.is_maximized());
            }
        });
    }

    fn me(&self) -> Option<Rc<Self>> {
        self.me.borrow().upgrade()
    }

    // ── Narrow windows and the sidebar's display modes (SB-02) ─────────────────────────────────────────────────

    /// Adapt to the width `sizer` (as wide as the window) is given, as Files' adaptive triggers do.
    fn follow_width(&self, sizer: &gtk::DrawingArea) {
        let weak = self.me.borrow().clone();
        sizer.connect_resize(move |_, width, height| {
            let weak = weak.clone();
            // after the layout that told the width: what is shown cannot change inside it
            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                if let Some(window) = weak.upgrade() {
                    window.nav.set_narrow(width < BUTTONS_FROM);
                    window.set_minimal(sidebar_mode::mode(width, true) == DisplayMode::Minimal);
                    window.window_height.set(height);
                    window.sidebar_room();
                    if let Some(ql) = window.quicklook.borrow().as_ref() {
                        ql.fit_viewport(width, height);
                    }
                }
                glib::ControlFlow::Break
            });
        });
        // `PaneLightDismissLayer`: a press beside the open pane closes it, and does nothing else
        let click = gtk::GestureClick::new();
        let weak = self.me.borrow().clone();
        click.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(window) = weak.upgrade() {
                window.show_sidebar(false);
            }
        });
        self.dismiss.add_controller(click);
        let weak = self.me.borrow().clone();
        self.nav.sidebar.connect_toggled(move |button| {
            if let Some(window) = weak.upgrade().filter(|w| w.minimal.get()) {
                window.show_sidebar(button.is_active());
            }
        });
        // the Minimal pane is `SidebarOpenPaneLength` wide (its column's CSS), as high as the content, and slid left
        // by the part of its width that is out of view
        let weak = self.me.borrow().clone();
        self.over.connect_get_child_position(move |over, child| {
            let window = weak.upgrade()?;
            let column = window.sidebar.borrow().as_ref().map(|s| s.widget.clone())?;
            if child != column.upcast_ref::<gtk::Widget>() {
                return None;
            }
            let (_, width, _, _) = column.measure(gtk::Orientation::Horizontal, -1);
            #[allow(clippy::cast_possible_truncation)] // a part of a widget's width
            let away = (f64::from(width) * window.pane_away.get()).round() as i32;
            Some(gdk::Rectangle::new(-away, 0, width, over.height()))
        });
    }

    /// Put `sidebar` beside the content as the user chose it, and follow its divider.
    fn install_sidebar(&self, sidebar: Rc<Sidebar>) {
        self.paned.set_start_child(Some(&sidebar.widget));
        self.sidebar.replace(Some(sidebar));
        self.place_docked_sidebar();
        self.follow_sidebar_width();
    }

    /// The sidebar's divider: dragged below 200 it makes the sidebar Compact, past 200 Expanded at that width, never
    /// wider than 480 (`UpdateDisplayModeForPaneWidth`); a double click switches Expanded and Compact
    /// (`SidebarResizer_DoubleTapped`). The sidebar is told its width.
    fn follow_sidebar_width(&self) {
        let weak = self.me.borrow().clone();
        self.paned.connect_position_notify(move |paned| {
            let Some(window) = weak.upgrade() else { return };
            if !window.placing.get() && !window.minimal.get() {
                window.sidebar_dragged(paned.position());
            }
            window.sidebar_room();
        });
        // The paned's drag claims every press on the divider, which ends a click gesture's count there at each press,
        // so the second press of a double click is told here by GTK's own double-click time and distance.
        let press = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = self.me.borrow().clone();
        let last: Cell<Option<(u32, f64, f64)>> = Cell::new(None);
        press.connect_pressed(move |gesture, _, x, y| {
            let Some(window) = weak.upgrade() else { return };
            if window.minimal.get() || !window.on_divider(x, y) {
                last.set(None);
                return;
            }
            let time = gesture.current_event_time();
            let settings = window.window.settings();
            let limit = u32::try_from(settings.gtk_double_click_time()).unwrap_or(0);
            let distance = f64::from(settings.gtk_double_click_distance());
            let second = last.take().is_some_and(|(before, x0, y0)| {
                time.wrapping_sub(before) <= limit && (x - x0).abs() <= distance && (y - y0).abs() <= distance
            });
            if second {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                window.toggle_sidebar();
            } else {
                last.set(Some((time, x, y)));
            }
        });
        // on the paned's parent, so that it sees the presses before the paned's drag claims them
        self.over.add_controller(press);
    }

    /// Whether (`x`, `y`) of the paned's parent is on the sidebar's divider (GTK's handle and the room around it that
    /// drags it).
    fn on_divider(&self, x: f64, y: f64) -> bool {
        #[allow(clippy::cast_possible_truncation)] // a pointer's place in a widget: far inside f32
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let Some(at) = self.over.compute_point(&self.paned, &point) else {
            return false;
        };
        let x = f64::from(at.x());
        let handle = std::iter::successors(self.paned.first_child(), gtk::Widget::next_sibling)
            .find(|child| child.css_name() == "separator")
            .and_then(|handle| handle.compute_bounds(&self.paned));
        handle.is_some_and(|b| {
            let (left, right) = (f64::from(b.x()), f64::from(b.x() + b.width()));
            x >= left - DIVIDER_GRIP && x <= right + DIVIDER_GRIP
        })
    }

    /// The divider was dragged to `width`.
    fn sidebar_dragged(&self, width: i32) {
        let expanded = self.services.options().sidebar_expanded;
        match sidebar_mode::dragged(width) {
            Dragged::Compact if expanded => self.set_sidebar_expanded(false),
            Dragged::Expanded(width) => {
                self.open_length.set(width);
                if expanded {
                    self.place_docked_sidebar(); // within the most
                } else {
                    self.set_sidebar_expanded(true);
                }
            }
            Dragged::Compact | Dragged::Unchanged => self.place_docked_sidebar(),
        }
    }

    /// Ctrl+B and a double click on the divider (`ToggleSidebarAction`): Expanded and Compact switch, for every window
    /// and the next start (`IsSidebarOpen`); nothing while Minimal.
    fn toggle_sidebar(&self) {
        let expanded = self.services.options().sidebar_expanded;
        let shown = sidebar_mode::mode(sidebar_mode::BESIDE_FROM, expanded);
        let shown = if self.minimal.get() { DisplayMode::Minimal } else { shown };
        if let Some(next) = sidebar_mode::toggled(shown) {
            self.set_sidebar_expanded(next == DisplayMode::Expanded);
        }
    }

    fn set_sidebar_expanded(&self, expanded: bool) {
        self.services.set_option("sidebar_expanded", &neodesk_core::config::Value::Bool(expanded));
    }

    /// The sidebar beside the content as the user chose it: Expanded at its width, or Compact.
    fn place_docked_sidebar(&self) {
        if self.minimal.get() {
            return;
        }
        let expanded = self.services.options().sidebar_expanded;
        if let Some(sidebar) = self.sidebar.borrow().as_ref() {
            sidebar.set_compact(!expanded);
        }
        let width = if expanded { self.open_length.get() } else { sidebar_mode::compact_length(FLOATING_PANE) };
        if self.paned.position() != width {
            self.placing.set(true);
            self.paned.set_position(width);
            self.placing.set(false);
        }
    }

    /// Tell the sidebar the room it has: its width (`SidebarWidth`) and the window's height.
    fn sidebar_room(&self) {
        if let Some(sidebar) = self.sidebar.borrow().as_ref() {
            sidebar.set_room(self.paned.position(), self.window_height.get());
        }
    }

    /// Keep the sidebar beside the content, or over it and closed (Files' `SidebarDisplayMode.Minimal`: the pane is
    /// always Expanded there, and Ctrl+B has nothing to do).
    fn set_minimal(&self, minimal: bool) {
        if self.minimal.replace(minimal) == minimal {
            return;
        }
        self.enable("toggle-sidebar", !minimal);
        let Some(sidebar) = self.sidebar.borrow().as_ref().map(Rc::clone) else { return };
        let column = sidebar.widget.clone();
        let had_keyboard = column.focus_child().is_some();
        self.pane_open.set(false);
        self.pane_away.set(1.0);
        self.placing.set(true); // the paned's position moves with its child: not a drag
        if minimal {
            self.paned.set_start_child(gtk::Widget::NONE);
            sidebar.set_compact(false);
            column.set_halign(gtk::Align::Start);
            column.set_visible(false);
            column.add_css_class(FLOATING);
            self.over.add_overlay(&column);
        } else {
            self.over.remove_overlay(&column);
            column.remove_css_class(FLOATING);
            column.set_halign(gtk::Align::Fill);
            column.set_visible(true);
            self.paned.set_start_child(Some(&column));
            self.dismiss.set_visible(false);
        }
        self.placing.set(false);
        self.place_docked_sidebar();
        self.nav.sidebar.set_active(false);
        self.nav.sidebar.set_visible(minimal);
        if had_keyboard && let Some(tab) = self.tab() {
            tab.focus_view();
        }
    }

    /// Open the Minimal pane over the content, giving it the keyboard, or close it (`IsPaneOpen`): it slides in and
    /// out as `MinimalCollapsed` ↔ `MinimalExpanded` do, at once when animations are off (THEME-08).
    fn show_sidebar(&self, shown: bool) {
        if !self.minimal.get() || self.pane_open.replace(shown) == shown {
            return;
        }
        let Some(sidebar) = self.sidebar.borrow().as_ref().map(Rc::clone) else { return };
        let column = sidebar.widget.clone();
        let had_keyboard = column.focus_child().is_some();
        self.dismiss.set_visible(shown);
        self.nav.sidebar.set_active(shown);
        if shown {
            column.set_visible(true);
            sidebar.take_keyboard();
        } else if had_keyboard && let Some(tab) = self.tab() {
            tab.focus_view();
        }
        self.slide(&column, shown);
    }

    /// Slide the Minimal pane `column` in (`shown`) or out over `SLIDE_MS` on its `KeySpline`, from where it is.
    fn slide(&self, column: &gtk::Box, shown: bool) {
        let target = if shown { 0.0 } else { 1.0 };
        if !self.window.settings().is_gtk_enable_animations() {
            self.pane_away.set(target);
            column.set_visible(shown);
            self.over.queue_allocate();
            return;
        }
        let from = self.pane_away.get();
        let started = column.frame_clock().map(|clock| clock.frame_time());
        let weak = self.me.borrow().clone();
        column.add_tick_callback(move |column, clock| {
            let Some(window) = weak.upgrade() else { return glib::ControlFlow::Break };
            if window.pane_open.get() != shown {
                return glib::ControlFlow::Break; // turned back: the newer slide moves it
            }
            let elapsed = clock.frame_time() - started.unwrap_or_else(|| clock.frame_time());
            #[allow(clippy::cast_precision_loss)] // microseconds of a slide
            let time = elapsed as f64 / (sidebar_mode::SLIDE_MS * MICROSECONDS_PER_MS) as f64;
            let gone = motion::spline(sidebar_mode::SLIDE_SPLINE, time);
            window.pane_away.set(from + (target - from) * gone);
            window.over.queue_allocate();
            if time < 1.0 {
                return glib::ControlFlow::Continue;
            }
            column.set_visible(shown);
            glib::ControlFlow::Break
        });
    }

    // ── Tabs ───────────────────────────────────────────────────────────────────────────────────────────────────

    /// The active pane's tab (the right split pane when it is active, otherwise the selected left tab).
    #[must_use]
    pub fn tab(&self) -> Option<Rc<Tab>> {
        if self.secondary_active.get()
            && let Some(pane) = self.secondary.borrow().as_ref()
        {
            return Some(Rc::clone(&pane.tab));
        }
        self.left_tab()
    }

    /// The selected tab of the left pane (what the tab strip owns).
    fn left_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().get(self.current.get()).map(|o| Rc::clone(&o.tab))
    }

    /// Open `place` in a new tab (selected when `select`).
    pub fn add_tab(&self, place: Place, select: bool) {
        let Some(me) = self.me() else { return };
        let home = HomePage::new();
        home.rebuild(&self.services, &me);
        let tab = Tab::new(&self.services, home.widget.upcast_ref());
        let net_host: Rc<dyn crate::network::NetworkHostUi> = Rc::<Self>::clone(&me);
        tab.set_network_host(net_host);
        let button = TabButton::new(strings::HOME);
        let weak = Rc::downgrade(&me);
        tab.on_event(move |tab, event| {
            if let Some(window) = weak.upgrade() {
                window.tab_event(tab, event);
            }
        });
        let click = gtk::GestureClick::builder().button(0).build();
        let (weak, key) = (Rc::downgrade(&me), Rc::downgrade(&tab));
        click.connect_pressed(move |gesture, _, _, _| {
            let (Some(window), Some(tab)) = (weak.upgrade(), key.upgrade()) else { return };
            match gesture.current_button() {
                gdk::BUTTON_MIDDLE => window.close_tab_of(&tab),
                gdk::BUTTON_PRIMARY => window.select_tab_of(&tab),
                _ => {}
            }
        });
        button.widget.add_controller(click);
        self.tab_drops(button.widget.upcast_ref(), &tab);
        let keys = gtk::EventControllerKey::new();
        let (weak, key) = (Rc::downgrade(&me), Rc::downgrade(&tab));
        keys.connect_key_pressed(move |_, pressed, _, _| {
            if matches!(pressed, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space)
                && let (Some(window), Some(tab)) = (weak.upgrade(), key.upgrade())
            {
                window.select_tab_of(&tab);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        button.widget.add_controller(keys);
        let (weak, key) = (Rc::downgrade(&me), Rc::downgrade(&tab));
        button.close.connect_clicked(move |_| {
            if let (Some(window), Some(tab)) = (weak.upgrade(), key.upgrade()) {
                window.close_tab_of(&tab);
            }
        });
        self.titlebar.tabs.append(&button.widget);
        self.pages.add_child(&tab.page);
        self.tabs.borrow_mut().push(Open { tab: Rc::clone(&tab), button, home });
        tab.navigate(place);
        if select || self.tabs.borrow().len() == 1 {
            self.select_tab(self.tabs.borrow().len() - 1);
        }
    }

    fn index_of(&self, tab: &Rc<Tab>) -> Option<usize> {
        self.tabs.borrow().iter().position(|o| Rc::ptr_eq(&o.tab, tab))
    }

    fn select_tab_of(&self, tab: &Rc<Tab>) {
        if let Some(index) = self.index_of(tab) {
            self.select_tab(index);
        }
    }

    fn select_tab(&self, index: usize) {
        let tabs = self.tabs.borrow();
        let Some(open) = tabs.get(index) else { return };
        self.current.set(index);
        for (i, other) in tabs.iter().enumerate() {
            other.button.set_selected(i == index);
        }
        self.pages.set_visible_child(&open.tab.page);
        self.titlebar.show_tab(open.button.widget.upcast_ref());
        let tab = Rc::clone(&open.tab);
        drop(tabs);
        self.secondary_active.set(false);
        if let Some(pane) = self.secondary.borrow().as_ref() {
            pane.container.remove_css_class("explorer-pane-active");
        }
        self.moved();
        tab.focus_view();
    }

    fn close_tab_of(&self, tab: &Rc<Tab>) {
        let Some(index) = self.index_of(tab) else { return };
        let open = self.tabs.borrow_mut().remove(index);
        self.closed.borrow_mut().push(vec![open.tab.place()]);
        self.titlebar.tabs.remove(&open.button.widget);
        self.pages.remove(&open.tab.page);
        let count = self.tabs.borrow().len();
        if count == 0 {
            self.window.close();
            return;
        }
        let current = self.current.get();
        self.select_tab(if current >= index { current.saturating_sub(1).min(count - 1) } else { current });
    }

    // ── What tabs report ───────────────────────────────────────────────────────────────────────────────────────

    fn tab_event(&self, tab: &Rc<Tab>, event: tab::Event) {
        let is_active = self.tab().is_some_and(|t| Rc::ptr_eq(&t, tab));
        match event {
            tab::Event::Home => {
                if let Some(index) = self.index_of(tab).filter(|_| is_active) {
                    let tabs = self.tabs.borrow();
                    tabs[index].home.refresh_drive_usage();
                    tabs[index].home.take_keys();
                }
            }
            tab::Event::Moved => {
                if let Some(index) = self.index_of(tab) {
                    let tabs = self.tabs.borrow();
                    tabs[index].button.set_title(&tab.title());
                    tabs[index].button.icon.set_from_gicon(&icons::largest(&self.place_icon(&tab.place())));
                    if tab.place() == Place::Home {
                        tabs[index].home.refresh_drive_usage();
                    }
                }
                self.keep_session();
                if is_active {
                    self.moved();
                }
            }
            tab::Event::Selection => {
                if is_active {
                    self.selection_changed();
                }
            }
            tab::Event::Activated(items) => self.open_items_in(tab, &items),
            tab::Event::NewTab(place) => self.add_tab(place, false),
            tab::Event::Menu(item, widget, x, y) => {
                self.set_secondary_active(false);
                self.item_menu(item.as_deref(), &widget, x, y);
            }
            tab::Event::Rename(item, name) => self.rename(tab, &item, &name),
            tab::Event::Resize(larger) => {
                self.set_secondary_active(false);
                self.resize_layout(larger);
            }
            tab::Event::Drop(dropped) => self.dropped(&dropped),
            tab::Event::MountSmb(uri) => self.mount_smb_in(tab, &uri),
        }
    }

    fn mount_smb_in(&self, tab: &Rc<Tab>, uri: &str) {
        if let Some((host, Some(share))) = neodesk_core::drives::parse_smb_target(uri) {
            let tab_weak = Rc::downgrade(tab);
            crate::network::connect_smb_and_open(
                self.window.upcast_ref(),
                &self.services,
                &host,
                &share,
                move |mounted_uri| {
                    if let Some(tab) = tab_weak.upgrade() {
                        tab.navigate(Place::Folder(mounted_uri));
                    }
                },
            );
        }
    }

    /// Carry out a drop (OPS-16, `FilesystemHelpers.PerformOperationTypeAsync`): into the Recycle Bin the items go to
    /// the Recycle Bin; a move or copy is an operation like any other (its clashes asked about, undone by Ctrl+Z); a
    /// link makes shortcuts; a program dropped on runs with the items.
    pub fn dropped(&self, dropped: &tab::Dropped) {
        use neodesk_explorer_core::drop::Effect;
        if dropped.files.is_empty() {
            return;
        }
        let sources: Vec<Location> = dropped.files.iter().map(|uri| Location::from_uri(uri)).collect();
        let destination = Location::from_uri(&dropped.destination);
        let into_bin = Place::Folder(dropped.destination.clone()).is_trash();
        match dropped.effect {
            Effect::Move | Effect::Copy if into_bin => {
                self.run(Request::new(Operation::Trash, sources, None));
            }
            Effect::Move => self.run(Request::new(Operation::Move, sources, Some(destination))),
            Effect::Copy => self.run(Request::new(Operation::Copy, sources, Some(destination))),
            Effect::Link => match operations::make_shortcuts(&sources, &destination) {
                Ok(_) => jobs::touched(&self.services, &Touched::in_folder(&destination)),
                Err(err) => dialogs::tell(self.window.upcast_ref(), strings::APP_NAME, &err.message),
            },
            Effect::OpenWith => self.open_program_with(&dropped.destination, &dropped.files),
            Effect::Pin => {}
        }
    }

    /// Run the program at `program` with `files` (`NavigationHelpers.OpenWithExecutable`), as a click runs it.
    fn open_program_with(&self, program: &str, files: &[String]) {
        let file = gio::File::for_uri(program);
        let paths: Vec<String> = files
            .iter()
            .map(|uri| gio::File::for_uri(uri).path().map_or_else(|| uri.clone(), |p| p.to_string_lossy().into_owned()))
            .collect();
        let result = match (file.path(), program_kind(&file)) {
            (Some(path), Some(Program::Launcher)) => {
                launching::launch_app(&path.to_string_lossy(), &mut launching::spawn_here, &paths)
            }
            (Some(path), Some(Program::Runs)) => {
                let folder = path.parent().map_or_else(|| std::path::PathBuf::from("/"), std::path::Path::to_owned);
                let mut argv = vec![path.to_string_lossy().into_owned()];
                argv.extend(paths);
                launching::spawn_in(&argv, &folder)
            }
            _ => return, // no longer a program: nothing is run
        };
        if let Err(err) = result {
            dialogs::tell(self.window.upcast_ref(), strings::OPEN, &err.to_string());
        }
    }

    /// Keep the tabs for a crash (WIN-08: `SaveSessionTabs` runs as tabs change, so a crash finds them).
    fn keep_session(&self) {
        let (places, shown) = self.places();
        if !places.is_empty() {
            self.services.session.keep(&places, shown);
        }
    }

    /// The current tab moved: title, breadcrumbs, buttons, sidebar.
    fn moved(&self) {
        self.keep_session();
        let Some(tab) = self.tab() else { return };
        let place = tab.place();
        self.window.set_title(Some(&format!("{} - {}", tab.title(), strings::APP_NAME)));
        let (back, forward) = tab.can_go();
        self.enable("back", back);
        self.enable("forward", forward);
        self.enable("up", tab.can_go_up());
        self.command.in_recycle_bin(place.is_trash());
        // MainPageViewModel.ShowToolbar: no command toolbar on Home, Network, or Settings
        self.command.widget.set_visible(!matches!(place, Place::Home | Place::Network(_) | Place::Settings));
        // NavigationToolbarViewModel.OmnibarSearchModePlaceholder: Settings' search finds settings
        let searching =
            if matches!(place, Place::Settings) { strings::SEARCH_SETTINGS } else { strings::SEARCH_PLACEHOLDER };
        self.nav.omnibar.search.set_placeholder_text(Some(searching));
        self.show_breadcrumbs(&place);
        if let Some(sidebar) = self.sidebar.borrow().as_ref() {
            sidebar.select(&place);
        }
        // Only a move somewhere else ends typing a path: a listing that finishes (or fails) later must not take the
        // address bar away from the user who just pressed Ctrl+L.
        let elsewhere = self.shown.replace(Some(place.clone())).as_ref() != Some(&place);
        if elsewhere && !matches!(self.nav.omnibar.mode.visible_child_name().as_deref(), Some("search")) {
            self.nav.omnibar.mode.set_visible_child_name("crumbs");
        }
        self.selection_changed();
        self.sync_sort_state();
        tab.rescue_focus(); // a breadcrumb that had the keyboard was made again
    }

    fn selection_changed(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let size = (!selected.is_empty() && selected.iter().all(|i| !i.is_dir)).then(|| {
            size::size_string(
                i64::try_from(selected.iter().map(|i| i.size).sum::<u64>()).unwrap_or(i64::MAX),
                display::size_unit(),
            )
        });
        let place = tab.place();
        let on_items = !matches!(place, Place::Home | Place::Network(_) | Place::Settings);
        let shown = self.services.options().show_status_bar; // SET-APP-10
        self.status.widget.set_visible(on_items && shown);
        let folders =
            self.services.count_files_and_folders().then(|| tab.model.all().iter().filter(|i| i.is_dir).count());
        self.status.show(tab.model.len(), folders, selected.len(), size);
        let any = !selected.is_empty();
        for name in ["cut", "copy", "delete", "delete-permanently", "copy-path", "copy-path-quoted", "open"] {
            self.enable(name, on_items && any);
        }
        let folder_shown = matches!(place, Place::Folder(_)) && !place.is_trash();
        let one_folder = matches!(selected.as_slice(), [item] if item.is_dir);
        let pastable = self.pastable.get(); // App.AppModel.IsPasteEnabled
        self.enable("paste-to-selection", pastable && folder_shown && (selected.is_empty() || one_folder));
        self.enable("open-terminal", folder_shown && (selected.is_empty() || selected.iter().any(|i| i.is_dir)));
        let has_pwsh = std::path::Path::new("/usr/bin/pwsh").is_file();
        self.enable(
            "open-powershell",
            has_pwsh && folder_shown && (selected.is_empty() || selected.iter().any(|i| i.is_dir)),
        );
        let one_ps1 =
            matches!(selected.as_slice(), [item] if !item.is_dir && item.name.to_ascii_lowercase().ends_with(".ps1"));
        self.enable("run-powershell", has_pwsh && on_items && one_ps1);
        self.enable("rename", on_items && selected.len() == 1 && !place.is_trash());
        self.enable("properties", any || matches!(place, Place::Folder(_)));
        self.enable("restore", place.is_trash() && any);
        self.enable("paste", pastable && folder_shown);
        for name in ["new-folder", "new-file", "add-item", "new-entry"] {
            self.enable(name, folder_shown);
        }
        for name in ["size-up", "size-down"] {
            self.enable(name, on_items);
        }
        let history = self.services.history.borrow();
        let (undo, redo) = (history.can_undo(), history.can_redo());
        drop(history);
        self.enable("undo", undo);
        self.enable("redo", redo);
    }

    fn show_breadcrumbs(&self, place: &Place) {
        let steps = address::steps(place, &self.services.drives.borrow());
        let names: Vec<String> = steps.iter().map(|s| s.name.clone()).collect();
        let places: Rc<Vec<Place>> = Rc::new(steps.into_iter().map(|s| s.place).collect());
        let (weak, targets) = (self.me.borrow().clone(), Rc::clone(&places));
        let on_step: Rc<dyn Fn(usize)> = Rc::new(move |index| {
            if let (Some(window), Some(place)) = (weak.upgrade(), targets.get(index))
                && let Some(tab) = window.tab()
            {
                tab.navigate(place.clone());
            }
        });
        let (weak, targets) = (self.me.borrow().clone(), Rc::clone(&places));
        let on_chevron: crate::chrome::ChevronClick = Rc::new(move |index, widget| {
            if let (Some(window), Some(place)) = (weak.upgrade(), targets.get(index)) {
                window.subfolder_menu(place, widget);
            }
        });
        let weak = self.me.borrow().clone();
        let last = places.len().saturating_sub(1);
        let each_step = |index: usize, step: &gtk::Widget| {
            if let Some(place) = places.get(index) {
                self.crumb_drops(step, place, index == last);
            }
        };
        self.nav.omnibar.show_steps(
            &names,
            &on_step,
            &on_chevron,
            move |widget| {
                if let Some(window) = weak.upgrade() {
                    window.root_menu(widget);
                }
            },
            &each_step,
        );
        self.steps.replace(places.to_vec());
    }

    /// A breadcrumb takes dropped items (`PathBoxItem_DragOver`, `PathBoxItem_Drop`): they move into its folder;
    /// held over one that is not the last, it is gone to after a while.
    fn crumb_drops(&self, step: &gtk::Widget, place: &Place, last: bool) {
        let Place::Folder(uri) = place.clone() else { return };
        let target = crate::dnd::file_target();
        let (weak, at) = (self.me.borrow().clone(), uri.clone());
        target.connect_motion(move |target, _, _| {
            let Some(window) = weak.upgrade() else { return gdk::DragAction::empty() };
            let decision = crumb_decision(target, &at);
            let (going, to) = (window.me.borrow().clone(), at.clone());
            let opens = decision.is_some() && !last;
            window.drop_hover.over(opens.then(|| at.clone()), move || {
                if let Some(tab) = going.upgrade().and_then(|w| w.tab()) {
                    tab.navigate(Place::Folder(to));
                }
            });
            crate::dnd::answer(target, decision.as_ref())
        });
        let weak = self.me.borrow().clone();
        target.connect_leave(move |target| {
            if let Some(window) = weak.upgrade() {
                window.drop_hover.stop();
            }
            crate::dnd::left(target);
        });
        let (weak, at) = (self.me.borrow().clone(), uri);
        target.connect_drop(move |target, value, _, _| {
            let Some(window) = weak.upgrade() else { return false };
            window.drop_hover.stop();
            let Some(decision) = crumb_decision(target, &at) else { return false };
            let files = crate::dnd::files_of(value);
            window.dropped(&tab::Dropped { files, destination: at.clone(), effect: decision.effect });
            true
        });
        step.add_controller(target);
    }

    /// A tab's button takes dropped items (`TabBar.TabViewItem_DragOver`): held over it, the tab is shown after a
    /// while; let go there, they go into its folder.
    fn tab_drops(&self, button: &gtk::Widget, tab: &Rc<Tab>) {
        const DROP_INTO: &str = "explorer-drop-into";
        let target = crate::dnd::file_target();
        let (weak, key) = (self.me.borrow().clone(), Rc::downgrade(tab));
        target.connect_motion(move |target, _, _| {
            let (Some(window), Some(tab)) = (weak.upgrade(), key.upgrade()) else { return gdk::DragAction::empty() };
            let decision = tab.folder_decision(target).map(|(_, d)| d);
            if let Some(widget) = target.widget() {
                if decision.is_some() { widget.add_css_class(DROP_INTO) } else { widget.remove_css_class(DROP_INTO) }
            }
            let (showing, shown) = (window.me.borrow().clone(), Rc::downgrade(&tab));
            let id = format!("{:p}", Rc::as_ptr(&tab));
            window.drop_hover.over(decision.is_some().then_some(id), move || {
                if let (Some(window), Some(tab)) = (showing.upgrade(), shown.upgrade()) {
                    window.select_tab_of(&tab);
                }
            });
            crate::dnd::answer(target, decision.as_ref())
        });
        let weak = self.me.borrow().clone();
        target.connect_leave(move |target| {
            if let Some(widget) = target.widget() {
                widget.remove_css_class(DROP_INTO);
            }
            if let Some(window) = weak.upgrade() {
                window.drop_hover.stop();
            }
            crate::dnd::left(target);
        });
        let (weak, key) = (self.me.borrow().clone(), Rc::downgrade(tab));
        target.connect_drop(move |target, value, _, _| {
            if let Some(widget) = target.widget() {
                widget.remove_css_class(DROP_INTO);
            }
            if let Some(window) = weak.upgrade() {
                window.drop_hover.stop();
            }
            key.upgrade().is_some_and(|tab| tab.drop_into(target, value))
        });
        button.add_controller(target);
    }

    /// The breadcrumbs' first chevron: Quick access and the drives (`BreadcrumbBar_ItemDropDownFlyoutOpening`).
    fn root_menu(&self, widget: &gtk::Widget) {
        let go = |name: &str, uri: &str, icon: &gio::Icon| {
            let item = gio::MenuItem::new(Some(name), None);
            item.set_action_and_target_value(Some("win.go-uri"), Some(&uri.to_variant()));
            item.set_icon(icon);
            item
        };
        let quick = gio::Menu::new();
        for pin in self.services.pins.folders().unwrap_or_default() {
            let file = gio::File::for_uri(&pin.uri);
            let name = pin.label.clone().or_else(|| file.basename().map(|b| b.to_string_lossy().into_owned()));
            quick.append_item(&go(
                &name.unwrap_or_else(|| pin.uri.clone()),
                &pin.uri,
                &icons::largest(&icons::of_folder(&pin.uri)),
            ));
        }
        let drives = gio::Menu::new();
        for drive in self.services.drives.borrow().iter() {
            if let Some(root) = &drive.root {
                drives.append_item(&go(&drive.display_name(), root, &drive_icon(drive)));
            }
        }
        let menu = gio::Menu::new();
        for part in [quick, drives].iter().filter(|part| part.n_items() > 0) {
            menu.append_section(None, part);
        }
        popup(&menu, widget, None, Opening::Unrolled); // PART_ItemChevronDropDownMenuFlyout
    }

    /// The icon of `place` (a tab's: Files' `GetIconForPathAsync`).
    fn place_icon(&self, place: &Place) -> gio::Icon {
        match place {
            Place::Home => gio::ThemedIcon::new(icons::HOME).upcast(),
            Place::Network(_) => gio::ThemedIcon::from_names(&["network-workgroup", "folder-remote"]).upcast(),
            Place::Settings => gio::ThemedIcon::new(&icons::name("Settings")).upcast(),
            p if p.is_trash() => gio::ThemedIcon::new("user-trash").upcast(),
            Place::Folder(uri) | Place::Search { root: uri, .. } => {
                let drives = self.services.drives.borrow();
                let drive = drives.iter().find(|drive| drive.root.as_ref() == Some(uri));
                drive.map_or_else(|| icons::of_folder(uri), drive_icon)
            }
        }
    }

    /// A breadcrumb's chevron: its subfolders (NAV-04).
    fn subfolder_menu(&self, place: &Place, widget: &gtk::Widget) {
        let Some(folder) = place.file() else { return };
        let menu = gio::Menu::new();
        if let Ok(children) = folder.enumerate_children(
            "standard::name,standard::display-name,standard::type,standard::is-hidden",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        ) {
            let mut found: Vec<(String, String)> = Vec::new();
            while let Ok(Some(info)) = children.next_file(gio::Cancellable::NONE) {
                if info.file_type() == gio::FileType::Directory
                    && (!info.is_hidden() || self.services.show_hidden.get())
                {
                    found.push((info.display_name().to_string(), folder.child(info.name()).uri().to_string()));
                }
            }
            found.sort_by(|a, b| neodesk_explorer_core::natural::compare(&a.0, &b.0));
            for (name, uri) in found {
                let item = gio::MenuItem::new(Some(&name), None);
                item.set_action_and_target_value(Some("win.go-uri"), Some(&uri.to_variant()));
                menu.append_item(&item);
            }
        }
        popup(&menu, widget, None, Opening::Unrolled); // PART_ItemChevronDropDownMenuFlyout
    }

    /// Back's and Forward's history on a right click (NAV-01).
    fn history_menus(&self) {
        for (button, back) in [(&self.nav.back, true), (&self.nav.forward, false)] {
            let secondary = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            let weak = self.me.borrow().clone();
            secondary.connect_pressed(move |gesture, _, _, _| {
                let (Some(window), Some(widget)) = (weak.upgrade(), gesture.widget()) else { return };
                let Some(tab) = window.tab() else { return };
                let menu = gio::Menu::new();
                for (steps, place) in tab.history(back).into_iter().enumerate() {
                    let name = address::steps(&place, &window.services.drives.borrow())
                        .last()
                        .map_or_default(|s| s.name.clone());
                    let item = gio::MenuItem::new(Some(&name), None);
                    let action = if back { "win.back-steps" } else { "win.forward-steps" };
                    item.set_action_and_target_value(
                        Some(action),
                        Some(&i32::try_from(steps + 1).unwrap_or(1).to_variant()),
                    );
                    menu.append_item(&item);
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                popup(&menu, &widget, None, Opening::AtOnce); // Back/ForwardHistoryFlyout
            });
            button.add_controller(secondary);
        }
    }

    fn sync_sort_state(&self) {
        let Some(tab) = self.tab() else { return };
        let settings = tab.model.sort_settings();
        let by = match settings.option {
            SortOption::DateModified => "modified",
            SortOption::DateCreated => "created",
            SortOption::FileType => "type",
            SortOption::Size => "size",
            _ => "name",
        };
        self.set_state("sort-by", by);
        self.set_state(
            "sort-direction",
            if settings.direction == SortDirection::Ascending { "ascending" } else { "descending" },
        );
        let folders = if settings.alongside {
            "together"
        } else if settings.files_first {
            "files"
        } else {
            "folders"
        };
        self.set_state("sort-folders", folders);
        let grid = tab.layout.get() == Layout::Grid;
        self.set_state("layout", if grid { "grid" } else { "details" });
        let (details_size, grid_size) = (self.services.details_size(), self.services.grid_size());
        self.set_size_state("details-size", details_size);
        self.set_size_state("grid-size", grid_size);
        self.command.show_layout(grid, details_size, grid_size);
    }

    fn set_size_state(&self, name: &str, size: usize) {
        if let Some(action) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            action.set_state(&i32::try_from(size).unwrap_or(0).to_variant());
        }
    }

    /// Ctrl+plus or Ctrl+minus, or Ctrl and the wheel (`LayoutIncreaseSizeAction`, `LayoutDecreaseSizeAction`): the
    /// layout shown a size larger or smaller, every window's; past its largest or smallest, the next layout at its
    /// smallest or the one before at its largest (`LayoutCycler`, over the layouts File Explorer has).
    fn resize_layout(&self, larger: bool) {
        let Some(tab) = self.tab() else { return };
        if matches!(tab.place(), Place::Home) {
            return; // IsExecutable: not on Home
        }
        let services = &self.services;
        let (size, last) = match tab.layout.get() {
            Layout::Details => (services.details_size(), crate::views::DETAILS_SIZES.len() - 1),
            Layout::Grid => (services.grid_size(), crate::views::GRID_WIDTHS.len() - 1),
        };
        let stepped = if larger { (size < last).then_some(size + 1) } else { size.checked_sub(1) };
        let set = |layout: Layout, size: usize| match layout {
            Layout::Details => services.set_details_size(size),
            Layout::Grid => services.set_grid_size(size),
        };
        if let Some(size) = stepped {
            set(tab.layout.get(), size);
            return;
        }
        let next = if tab.layout.get() == Layout::Details { Layout::Grid } else { Layout::Details };
        let last_of_next = match next {
            Layout::Details => crate::views::DETAILS_SIZES.len() - 1,
            Layout::Grid => crate::views::GRID_WIDTHS.len() - 1,
        };
        set(next, if larger { 0 } else { last_of_next });
        self.actions
            .activate_action("layout", Some(&(if next == Layout::Grid { "grid" } else { "details" }).to_variant()));
    }

    fn set_state(&self, name: &str, value: &str) {
        if let Some(action) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            action.set_state(&value.to_variant());
        }
    }

    fn enable(&self, name: &str, enabled: bool) {
        if let Some(action) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            action.set_enabled(enabled);
        }
    }

    fn refresh_home_drives(&self) {
        for open in self.tabs.borrow().iter() {
            open.home.refresh_drive_usage();
        }
        if let Some(pane) = self.secondary.borrow().as_ref() {
            pane.home.refresh_drive_usage();
        }
    }

    fn shared_changed(&self, change: Change) {
        match change {
            Change::Pins | Change::Drives => {
                if let (Some(me), Some(sidebar)) = (self.me(), self.sidebar.borrow().as_ref()) {
                    sidebar.rebuild(&self.services);
                    for open in self.tabs.borrow().iter() {
                        open.home.rebuild(&self.services, &me);
                    }
                    if let Some(pane) = self.secondary.borrow().as_ref() {
                        pane.home.rebuild(&self.services, &me);
                    }
                }
                if let Some(tab) = self.tab() {
                    self.show_breadcrumbs(&tab.place());
                }
            }
            Change::DriveUsage => self.refresh_home_drives(),
            Change::View => {
                for open in self.tabs.borrow().iter() {
                    open.tab.view_settings_changed();
                }
                if let Some(pane) = self.secondary.borrow().as_ref() {
                    pane.tab.view_settings_changed();
                }
            }
            Change::Theme => {
                let palette = self.services.palette.get();
                self.window.remove_css_class(Palette::Dark.class());
                self.window.remove_css_class(Palette::Light.class());
                self.window.add_css_class(palette.class());
                if let (Some(me), Some(sidebar)) = (self.me(), self.sidebar.borrow().as_ref()) {
                    sidebar.show_empty_picture();
                    sidebar.rebuild(&self.services);
                    for open in self.tabs.borrow().iter() {
                        open.home.rebuild(&self.services, &me);
                    }
                    if let Some(pane) = self.secondary.borrow().as_ref() {
                        pane.home.rebuild(&self.services, &me);
                    }
                }
                // the items' and tabs' drawings are the other palette's theme's files (`icons::largest`): made again
                for open in self.tabs.borrow().iter() {
                    open.button.icon.set_from_gicon(&icons::largest(&self.place_icon(&open.tab.place())));
                    open.tab.resized();
                }
                if let Some(pane) = self.secondary.borrow().as_ref() {
                    pane.tab.resized();
                }
            }
            Change::History => self.selection_changed(),
            Change::Size => {
                for open in self.tabs.borrow().iter() {
                    open.tab.resized();
                }
                if let Some(pane) = self.secondary.borrow().as_ref() {
                    pane.tab.resized();
                }
                self.sync_sort_state();
            }
            Change::Options => self.options_changed(),
            Change::Look => self.mica.look_changed(),
            Change::Sidebar => self.place_docked_sidebar(),
        }
    }

    // ── Opening ────────────────────────────────────────────────────────────────────────────────────────────────

    /// Open items as Enter does (OPS-18): folders in this tab, files with their default app.
    fn open_items(&self, items: &[Rc<Item>]) {
        let Some(tab) = self.tab() else { return };
        self.open_items_in(&tab, items);
    }

    fn open_items_in(&self, tab: &Rc<Tab>, items: &[Rc<Item>]) {
        let folders: Vec<&Rc<Item>> = items.iter().filter(|i| i.is_dir).collect();
        if let [folder] = folders.as_slice()
            && items.len() == 1
        {
            tab.navigate(Place::Folder(folder.target_uri.clone().unwrap_or_else(|| folder.uri.clone())));
            return;
        }
        for (index, folder) in folders.iter().enumerate() {
            let place = Place::Folder(folder.target_uri.clone().unwrap_or_else(|| folder.uri.clone()));
            if index == 0 && items.len() == folders.len() {
                tab.navigate(place);
            } else {
                self.add_tab(place, false);
            }
        }
        let files: Vec<&str> = items.iter().filter(|i| !i.is_dir).map(|i| i.uri.as_str()).collect();
        self.open_files(&files);
    }

    /// Open `uris`. An app gets all of its files at once and in this order: started once for each, it would take them
    /// in the order in which its copies happen to come up.
    fn open_files(&self, uris: &[&str]) {
        let policy = AccountRestrictions::load_current_user();
        let mut together: Vec<(gio::AppInfo, Vec<String>)> = Vec::new();
        let mut others = Vec::new();
        for &uri in uris {
            match app_of(uri, &policy) {
                Some(app) if uris.len() > 1 => match together.iter_mut().find(|(known, _)| known.equal(&app)) {
                    Some((_, files)) => files.push(uri.to_owned()),
                    None => together.push((app, vec![uri.to_owned()])),
                },
                _ => others.push(uri),
            }
        }
        for (app, files) in together {
            self.open_with(&app, &files);
        }
        self.select_app(&others.into_iter().filter(|uri| !self.open_known(uri)).collect::<Vec<_>>());
    }

    /// Open a file, or ask for an app when none is installed for it.
    fn open_file(&self, uri: &str) {
        if !self.open_known(uri) {
            self.select_app(&[uri]);
        }
    }

    /// Open a file (OPS-18, `OpenItemAction` → `NavigationHelpers.OpenPath`): disk images mount straight into File
    /// Explorer as virtual drives, programs run in their folder, launchers start their app, and everything else opens
    /// with its default app. `false` when no installed app opens it.
    fn open_known(&self, uri: &str) -> bool {
        let file = gio::File::for_uri(uri);
        let policy = AccountRestrictions::load_current_user();
        if let Some(path) = file.path() {
            if !is_path_permitted(&policy, &path) {
                dialogs::tell(
                    self.window.upcast_ref(),
                    "Access Restricted",
                    &restriction_denied_message(&path, &policy),
                );
                return true;
            }
            if path.is_file() && neodesk_core::drives::is_mountable_disk_image(&path) {
                if policy.enabled && !policy.files.allow_external_drives {
                    dialogs::tell(
                        self.window.upcast_ref(),
                        "Access Restricted",
                        "Mounting external or virtual disk images is disabled for this account by your administrator.",
                    );
                    return true;
                }
                self.mount_and_open_image(path);
                return true;
            }
            if path.is_file() && archive::is_archive(&path) {
                self.open_archive_path(path);
                return true;
            }
            // If a ZIP-subclassed document (.docx, .odt, .epub) falls back to File Explorer because
            // no office suite or e-book reader is installed yet, offer the App Store instead of looping (#123).
            if path.is_file() {
                let (ctype, _) = gio::content_type_guess(Some(&path), None);
                if gio::AppInfo::default_for_type(&ctype, false).is_some_and(|app| is_this_app(&app)) {
                    return false;
                }
            }
        }
        let result = match (file.path(), program_kind(&file)) {
            (Some(path), Some(Program::Launcher)) => {
                let id = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                if policy.enabled && !policy.is_app_allowed(id, None) {
                    dialogs::tell(
                        self.window.upcast_ref(),
                        "Access Restricted",
                        &format!("Launching '{id}' is restricted by your administrator."),
                    );
                    return true;
                }
                launching::launch_app(&path.to_string_lossy(), &mut launching::spawn_here, &[])
            }
            (Some(path), Some(Program::Runs)) => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                if policy.enabled && !policy.is_app_allowed(name, Some(name)) {
                    dialogs::tell(
                        self.window.upcast_ref(),
                        "Access Restricted",
                        &format!("Running '{name}' is restricted by your administrator."),
                    );
                    return true;
                }
                let folder = path.parent().map_or_else(|| std::path::PathBuf::from("/"), std::path::Path::to_owned);
                launching::spawn_in(&[path.to_string_lossy().into_owned()], &folder)
            }
            _ => launching::open_target(uri, &mut launching::spawn_here),
        };
        match result {
            Ok(()) => {}
            // an app is missing for the file itself, not for the address that a shortcut leads to
            Err(err)
                if err.kind() == std::io::ErrorKind::Unsupported
                    && !file.path().is_some_and(|path| web_shortcut::is_shortcut(&path)) =>
            {
                return false;
            }
            Err(err) => dialogs::tell(self.window.upcast_ref(), strings::OPEN, &err.to_string()),
        }
        true
    }

    /// No installed app opens the files at `uris`: choose one for each type of them, or look for one in the App Store.
    fn select_app(&self, uris: &[&str]) {
        let mut types: Vec<(String, Vec<&str>)> = Vec::new();
        for uri in uris {
            let content_type = opened_as(&gio::File::for_uri(uri)).unwrap_or_default();
            match types.iter_mut().find(|(known, _)| *known == content_type) {
                Some((_, same)) => same.push(uri),
                None => types.push((content_type, vec![uri])),
            }
        }
        for (content_type, same) in types {
            let name = gio::File::for_uri(same[0]).basename();
            let title = match name.as_deref().and_then(|name| name.extension()?.to_str()) {
                _ if same.len() > 1 => {
                    strings::with_texts(strings::SELECT_AN_APP_FOR_FILES, &[&same.len().to_string()])
                }
                Some(extension) => strings::with_texts(strings::SELECT_AN_APP_FOR, &[extension]),
                None => strings::SELECT_AN_APP.to_owned(),
            };
            self.choose_app(&title, &content_type, same.into_iter().map(str::to_owned).collect(), true);
        }
    }

    /// Open `files`, the first of which is of `content_type`, with an app that the user chooses (OPS-19).
    fn choose_app(&self, title: &str, content_type: &str, files: Vec<String>, store: bool) {
        let (weak, of_type) = (self.me.borrow().clone(), content_type.to_owned());
        dialogs::choose_app(self.window.upcast_ref(), title, content_type, store, move |chosen| match chosen {
            dialogs::Chosen::App { app, always } => {
                if always {
                    let _ = app.set_as_default_for_type(&of_type); // mimeapps.list: Windows' "Always use this app"
                }
                if let Some(window) = weak.upgrade() {
                    window.open_with(&app, &files);
                }
            }
            dialogs::Chosen::Store => {
                let _ = launching::spawn_here_for_app("org.neodesk.AppStore", &["neodesk-store".to_owned()]);
            }
        });
    }

    fn open_with(&self, app: &gio::AppInfo, files: &[String]) {
        let desktop_file = app.id().and_then(|id| gio_unix::DesktopAppInfo::new(&id)).and_then(|d| d.filename());
        let result = if let Some(path) = desktop_file {
            launching::launch_app(&path.to_string_lossy(), &mut launching::spawn_here, files).map_err(|e| e.to_string())
        } else {
            let uris: Vec<&str> = files.iter().map(String::as_str).collect();
            app.launch_uris(&uris, None::<&gio::AppLaunchContext>).map_err(|e| e.to_string())
        };
        if let Err(err) = result {
            dialogs::tell(self.window.upcast_ref(), strings::OPEN_WITH, &err);
        }
    }

    // ── File operations ────────────────────────────────────────────────────────────────────────────────────────

    fn locations(items: &[Rc<Item>]) -> Vec<Location> {
        items.iter().map(|i| Location::from_uri(&i.uri)).collect()
    }

    fn run(&self, request: Request) {
        let policy = AccountRestrictions::load_current_user();
        if policy.enabled && policy.files.read_only_files {
            dialogs::tell(
                self.window.upcast_ref(),
                "Read-Only Account",
                "Modifying, moving, or deleting files is restricted to read-only by your administrator.",
            );
            return;
        }
        jobs::run(self.window.upcast_ref(), &self.center, &self.services, request, Purpose::New);
    }

    fn delete(&self, permanently: bool) {
        let Some(tab) = self.tab() else { return };
        let items = tab.selected();
        if items.is_empty() {
            return;
        }
        let in_bin = tab.place().is_trash();
        let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
        let sources = Self::locations(&items);
        let deleted = sources.clone();
        // OPS-04 (`FilesystemHelpers.DeleteItemsAsync`): asked always, only before deleting for good, or never;
        // unasked, an item that cannot go to a Recycle Bin is deleted for good
        let to_bin = !in_bin && sources.first().is_some_and(can_go_to_bin);
        let permanent = permanently || !to_bin;
        let asked = match self.services.options().delete_confirmation.as_str() {
            "never" => false,
            "permanent-only" => permanent,
            _ => true,
        };
        if !asked {
            let operation = if permanent { Operation::DeletePermanently } else { Operation::Trash };
            self.run(Request::new(operation, deleted, None));
            return;
        }
        let weak = self.me.borrow().clone();
        dialogs::confirm_delete(
            self.window.upcast_ref(),
            &names,
            sources.first(),
            permanently || in_bin,
            move |answer| {
                let (Some(window), Some(permanently)) = (weak.upgrade(), answer) else { return };
                let operation = if permanently { Operation::DeletePermanently } else { Operation::Trash };
                window.run(Request::new(operation, deleted.clone(), None));
            },
        );
    }

    fn rename(&self, tab: &Rc<Tab>, item: &Rc<Item>, name: &str) {
        let policy = AccountRestrictions::load_current_user();
        if policy.enabled && policy.files.read_only_files {
            dialogs::tell(
                self.window.upcast_ref(),
                "Read-Only Account",
                "Renaming files is restricted to read-only by your administrator.",
            );
            return;
        }
        let weak = self.me.borrow().clone();
        if item.is_desktop_shortcut {
            let (item, name) = (Rc::clone(item), name.to_owned());
            match operations::rename_desktop_shortcut(&Location::from_uri(&item.uri), &name) {
                Ok((renamed, record)) => {
                    if let Some(record) = record {
                        jobs::record(&self.services, record);
                    }
                    tab.renamed(&item.uri, renamed.uri());
                }
                Err(err) => dialogs::tell(self.window.upcast_ref(), strings::RENAME_FAILED, &err.message),
            }
            return;
        }
        let old_extension = item.extension().to_owned();
        let new_extension = name.rfind('.').filter(|at| *at > 0).map_or("", |at| &name[at + 1..]).to_owned();
        let is_dir = item.is_dir;
        let (item, name, tab_weak) = (Rc::clone(item), name.to_owned(), Rc::downgrade(tab));
        let go = move || {
            let Some(window) = weak.upgrade() else { return };
            match operations::rename(&Location::from_uri(&item.uri), &name) {
                Ok((renamed, record)) => {
                    jobs::record(&window.services, record);
                    if let Some(tab) = tab_weak.upgrade() {
                        tab.renamed(&item.uri, renamed.uri());
                    }
                }
                Err(err) => dialogs::tell(window.window.upcast_ref(), strings::RENAME_FAILED, &err.message),
            }
        };
        // SET-FLD-11: Files asks before an extension changes
        let warn = self.services.options().show_file_extension_warning;
        if warn && !is_dir && !old_extension.eq_ignore_ascii_case(&new_extension) {
            dialogs::ask(self.window.upcast_ref(), strings::RENAME, strings::EXTENSION_CHANGE, move |yes| {
                if yes {
                    go();
                }
            });
        } else {
            go();
        }
    }

    fn new_folder(&self) {
        let policy = AccountRestrictions::load_current_user();
        if policy.enabled && policy.files.read_only_files {
            dialogs::tell(
                self.window.upcast_ref(),
                "Read-Only Account",
                "Creating folders is restricted to read-only by your administrator.",
            );
            return;
        }
        let Some(tab) = self.tab() else { return };
        let Place::Folder(uri) = tab.place() else { return };
        match operations::new_folder(&Location::from_uri(&uri)) {
            Ok((made, record)) => {
                jobs::record(&self.services, record);
                tab.begin_rename(made.uri()); // Files starts renaming a new folder
            }
            Err(err) => dialogs::tell(self.window.upcast_ref(), strings::NEW_FOLDER, &err.message),
        }
    }

    /// Ctrl+Shift+I (`AddItemAction`): "Create a new item", then its name.
    fn add_item(&self) {
        let entries = new_items::entries(templates().as_deref());
        let mut kinds = vec![
            dialogs::NewKind {
                icon: gio::ThemedIcon::new(&icons::name("glyph.folder")).upcast(),
                header: strings::FOLDER.to_owned(),
                subheader: strings::CREATES_AN_EMPTY_FOLDER.to_owned(),
            },
            dialogs::NewKind {
                icon: gio::ThemedIcon::new(&icons::name("glyph.file")).upcast(),
                header: strings::FILE.to_owned(),
                subheader: strings::CREATES_AN_EMPTY_FILE.to_owned(),
            },
        ];
        kinds.extend(entries.iter().map(|entry| dialogs::NewKind {
            icon: entry_icon(entry),
            header: entry.name.clone(),
            subheader: entry.extension.clone(),
        }));
        let weak = self.me.borrow().clone();
        dialogs::add_item(self.window.upcast_ref(), &kinds, move |index| {
            let Some(window) = weak.upgrade() else { return };
            let kind = match index {
                0 => Kind::Folder,
                1 => Kind::File,
                _ => match entries.get(index - 2) {
                    Some(entry) => Kind::Entry(entry.clone()),
                    None => return,
                },
            };
            // after the dialog has gone (ContentDialogs show one at a time)
            glib::idle_add_local_once(move || window.name_new(kind));
        });
    }

    /// `CreateFileFromDialogResultTypeAsync`: ask for the name ("Create new folder"), make it, and select it.
    fn name_new(&self, kind: Kind) {
        let policy = AccountRestrictions::load_current_user();
        if policy.enabled && policy.files.read_only_files {
            dialogs::tell(
                self.window.upcast_ref(),
                "Read-Only Account",
                "Creating new files or folders is restricted to read-only by your administrator.",
            );
            return;
        }
        let Some(tab) = self.tab() else { return };
        let Place::Folder(uri) = tab.place() else { return };
        let parent = Location::from_uri(&uri);
        let word = match &kind {
            Kind::Folder => strings::FOLDER.to_lowercase(),
            Kind::File | Kind::Entry(_) => strings::FILE.to_lowercase(),
        };
        let folder = parent.path();
        let valid = move |name: &str| operations::check_name(name, folder.as_deref()).is_ok();
        let weak = self.me.borrow().clone();
        let tab_weak = Rc::downgrade(&tab);
        dialogs::name_item(self.window.upcast_ref(), &word, valid, move |name| {
            let Some(window) = weak.upgrade() else { return };
            let made = match &kind {
                Kind::Folder => operations::new_folder_named(&parent, &name),
                Kind::File => operations::new_file(&parent, &name),
                Kind::Entry(entry) => new_items::make(&parent, entry, &name),
            };
            match made {
                Ok((made, record)) => {
                    jobs::record(&window.services, record);
                    if let Some(tab) = tab_weak.upgrade() {
                        tab.select_made(made.uri());
                    }
                }
                Err(err) => dialogs::tell(window.window.upcast_ref(), strings::CREATE_A_NEW_ITEM, &err.message),
            }
        });
    }

    fn new_file(&self) {
        let Some(tab) = self.tab() else { return };
        let Place::Folder(uri) = tab.place() else { return };
        match operations::new_file(&Location::from_uri(&uri), strings::NEW_FILE) {
            Ok((made, record)) => {
                jobs::record(&self.services, record);
                tab.begin_rename(made.uri());
            }
            Err(err) => dialogs::tell(self.window.upcast_ref(), strings::NEW_FILE, &err.message),
        }
    }

    fn to_clipboard(&self, cut: bool) {
        let Some(tab) = self.tab() else { return };
        let items = tab.selected();
        if items.is_empty() {
            return;
        }
        let uris: Vec<String> = items.iter().map(|i| i.uri.clone()).collect();
        let text = items.iter().map(|i| i.location.clone()).collect::<Vec<_>>().join("\n");
        self.files_to_clipboard(&uris, &text, cut);
    }

    /// Put the items at `uris` on the clipboard to be pasted (copied, or moved when `cut`), and `text` (their paths)
    /// for apps that take only text.
    fn files_to_clipboard(&self, uris: &[String], text: &str, cut: bool) {
        let copied = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
        let list: String = uris.iter().flat_map(|u| [u.as_str(), "\r\n"]).collect();
        let provider = gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_bytes(COPIED_FILES, &glib::Bytes::from_owned(copied.into_bytes())),
            gdk::ContentProvider::for_bytes(URI_LIST, &glib::Bytes::from_owned(list.into_bytes())),
            gdk::ContentProvider::for_value(&text.to_value()),
        ]);
        let _ = self.window.clipboard().set_content(Some(&provider)); // a refused clipboard keeps what it had
    }

    /// Paste into the folder shown (Ctrl+V), or into the selected folder (Ctrl+Shift+V: `PasteItemToSelectionAction`).
    fn paste(&self, to_selection: bool) {
        let Some(tab) = self.tab() else { return };
        let Place::Folder(here) = tab.place() else { return };
        let selected = tab.selected();
        let destination = match selected.as_slice() {
            [folder] if to_selection && folder.is_dir => {
                folder.target_uri.clone().unwrap_or_else(|| folder.uri.clone())
            }
            [] => here,
            _ if to_selection => return,
            _ => here,
        };
        let clipboard = self.window.clipboard();
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            let Ok((stream, mime)) = clipboard.read_future(&[COPIED_FILES, URI_LIST], glib::Priority::DEFAULT).await
            else {
                return;
            };
            let mut bytes = Vec::new();
            loop {
                let Ok(chunk) = stream.read_bytes_future(CLIPBOARD_LIMIT, glib::Priority::DEFAULT).await else {
                    return;
                };
                if chunk.is_empty() || bytes.len() > CLIPBOARD_LIMIT {
                    break;
                }
                bytes.extend_from_slice(&chunk);
            }
            let text = String::from_utf8_lossy(&bytes);
            let (cut, uris) = parse_clipboard(&text, mime.as_str() == COPIED_FILES);
            if uris.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else { return };
            let operation = if cut { Operation::Move } else { Operation::Copy };
            let sources = uris.iter().map(|u| Location::from_uri(u)).collect();
            window.run(Request::new(operation, sources, Some(Location::from_uri(&destination))));
            if cut {
                let _ = clipboard.set_content(None::<&gdk::ContentProvider>); // a cut is pasted once, as in Windows
            }
        });
    }

    /// Copy the selected items' paths, a line each (`CopyItemPathAction`), or each in quotes
    /// (`CopyItemPathWithQuotesAction`); with nothing selected, the folder's.
    fn copy_path(&self, quoted: bool) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let text = if selected.is_empty() {
            tab.place().file().map_or_default(|f| f.parse_name().to_string())
        } else if quoted {
            selected.iter().map(|i| format!("\"{}\"", i.location)).collect::<Vec<_>>().join("\n")
        } else {
            selected.iter().map(|i| i.location.clone()).collect::<Vec<_>>().join("\n")
        };
        self.window.clipboard().set_text(&text);
    }

    /// Open the desktop's terminal (OPS-22) in the selected folder, or in the folder shown (`OpenTerminalAction`).
    fn open_terminal(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let folder = if selected.is_empty() {
            tab.place().file().and_then(|f| f.path())
        } else {
            selected
                .iter()
                .find(|i| i.is_dir)
                .and_then(|i| Location::from_uri(i.target_uri.as_ref().unwrap_or(&i.uri)).path())
        };
        if let Some(folder) = folder {
            self.open_terminal_in(&folder);
        }
    }

    /// Start the desktop's terminal in `folder` (OPS-22).
    fn open_terminal_in(&self, folder: &std::path::Path) {
        let Some(terminal) = launching::default_terminal(&self.services.dirs.config_home) else {
            dialogs::tell(self.window.upcast_ref(), strings::OPEN_IN_TERMINAL, strings::NO_TERMINAL);
            return;
        };
        let entry = terminal.filename().map_or_default(|f| f.to_string_lossy().into_owned());
        let argv = vec!["gio".to_owned(), "launch".to_owned(), entry];
        if let Err(err) = launching::spawn_in(&argv, folder) {
            dialogs::tell(self.window.upcast_ref(), strings::OPEN_IN_TERMINAL, &err.to_string());
        }
    }

    /// Open Microsoft PowerShell 7 inside NeoDesk Terminal in the selected folder (or current folder).
    fn open_powershell(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let folder = if selected.is_empty() {
            tab.place().file().and_then(|f| f.path())
        } else {
            selected
                .iter()
                .find(|i| i.is_dir)
                .and_then(|i| Location::from_uri(i.target_uri.as_ref().unwrap_or(&i.uri)).path())
        };
        if let Some(folder) = folder {
            let argv = vec![
                "neodesk".to_owned(),
                "terminal".to_owned(),
                "--cwd".to_owned(),
                folder.to_string_lossy().into_owned(),
                "-e".to_owned(),
                "/usr/bin/pwsh".to_owned(),
                "-NoLogo".to_owned(),
            ];
            if let Err(err) = launching::spawn_in_for_app("org.neodesk.PowerShell", &argv, &folder) {
                dialogs::tell(self.window.upcast_ref(), strings::OPEN_IN_POWERSHELL, &err.to_string());
            }
        }
    }

    /// Execute the selected `.ps1` script inside an interactive PowerShell 7 NeoDesk Terminal window.
    fn run_powershell_script(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let Some(item) = selected.first() else { return };
        let Some(path) = Location::from_uri(item.target_uri.as_ref().unwrap_or(&item.uri)).path() else { return };
        let parent = path.parent().unwrap_or_else(|| std::path::Path::new("/"));
        let argv = vec![
            "neodesk".to_owned(),
            "terminal".to_owned(),
            "--cwd".to_owned(),
            parent.to_string_lossy().into_owned(),
            "-e".to_owned(),
            "/usr/bin/pwsh".to_owned(),
            "-NoLogo".to_owned(),
            "-NoExit".to_owned(),
            "-File".to_owned(),
            path.to_string_lossy().into_owned(),
        ];
        if let Err(err) = launching::spawn_in_for_app("org.neodesk.PowerShell", &argv, parent) {
            dialogs::tell(self.window.upcast_ref(), strings::RUN_WITH_POWERSHELL, &err.to_string());
        }
    }

    // ── Menus ──────────────────────────────────────────────────────────────────────────────────────────────────

    /// The context menu for the selection (or the folder itself) (CTX-01, CTX-02).
    fn item_menu(&self, item: Option<&Item>, widget: &gtk::Widget, x: f64, y: f64) {
        let Some(tab) = self.tab() else { return };
        let place = tab.place();
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str)]| {
            let part = gio::Menu::new();
            for (label, action) in items {
                part.append(Some(label), Some(action));
            }
            part
        };
        // ContentPageContextFlyoutFactory's IsPrimary commands, shown as FastContextFlyout's row of icons on top
        let primary = |items: &[(&str, &str)]| {
            let row = gio::MenuItem::new_section(None, &section(items));
            row.set_attribute_value("display-hint", Some(&menu::HORIZONTAL.to_variant()));
            menu.append_item(&row);
        };
        match item {
            Some(_) if place.is_trash() => {
                primary(&[(strings::DELETE, "win.delete"), (strings::PROPERTIES, "win.properties")]);
                menu.append_section(None, &section(&[(strings::RESTORE, "win.restore")]));
            }
            Some(item) => {
                primary(&[
                    (strings::CUT, "win.cut"),
                    (strings::COPY, "win.copy"),
                    (strings::PASTE_TO_SELECTED_FOLDER, "win.paste-to-selection"),
                    (strings::RENAME, "win.rename"),
                    (strings::DELETE, "win.delete"),
                    (strings::PROPERTIES, "win.properties"),
                ]);
                menu.append_section(None, &open_section(item, &place));
                append_item_superpower_sections(&menu, item, &tab.selected());
                let pinned = self.services.pins.is_pinned(&item.uri).unwrap_or(false);
                let favorite = self.services.pins.is_favorite(&item.uri).unwrap_or(false);
                let pin = match (item.is_dir, pinned, favorite) {
                    (true, true, _) => (strings::UNPIN_FROM_SIDEBAR, "win.unpin"),
                    (true, false, _) => (strings::PIN_TO_SIDEBAR, "win.pin"),
                    (false, _, true) => (strings::REMOVE_FROM_FAVORITES, "win.remove-favorite"),
                    (false, _, false) => (strings::ADD_TO_FAVORITES, "win.add-favorite"),
                };
                menu.append_section(None, &section(&[(strings::COPY_PATH, "win.copy-path"), pin]));
                // ContentPageContextFlyoutFactory: Open in Terminal when every item selected is a folder
                if tab.selected().iter().all(|i| i.is_dir) {
                    append_folder_shell_section(&menu);
                }
            }
            None if place.is_trash() => {
                menu.append_section(
                    None,
                    &section(&[
                        (strings::EMPTY_RECYCLE_BIN, "win.empty-bin"),
                        (strings::RESTORE_ALL, "win.restore-all"),
                    ]),
                );
                menu.append_section(None, &section(&[(strings::REFRESH, "win.refresh")]));
            }
            None => {
                // FastContextFlyout.Build: the primary row is the menu's first
                primary(&[
                    (strings::PASTE_TO_SELECTED_FOLDER, "win.paste-to-selection"),
                    (strings::PROPERTIES, "win.properties"),
                ]);
                // ContentPageContextFlyoutFactory: Layout's commands are toggles; Sort by, its options and direction
                let layout = gio::Menu::new();
                for (label, action) in [(strings::DETAILS, "win.layout::details"), (strings::GRID, "win.layout::grid")]
                {
                    let item = gio::MenuItem::new(Some(label), Some(action));
                    item.set_attribute_value(menu::CHECK, Some(&menu::TOGGLE.to_variant()));
                    layout.append_item(&item);
                }
                let split_section = gio::Menu::new();
                let split_item = gio::MenuItem::new(Some("Split pane"), Some("win.toggle-split"));
                split_item.set_attribute_value(menu::CHECK, Some(&menu::TOGGLE.to_variant()));
                split_section.append_item(&split_item);
                layout.append_section(None, &split_section);
                let view = gio::Menu::new();
                view.append_item(&submenu(strings::LAYOUT, &icons::name("glyph.viewall"), &layout));
                view.append_item(&submenu(
                    strings::SORT_BY,
                    &icons::layered("Sorting"),
                    &crate::chrome::sort_by_menu(),
                ));
                view.append(Some(strings::REFRESH), Some("win.refresh"));
                menu.append_section(None, &view);
                let new = new_menu();
                let edit = gio::Menu::new();
                edit.append(Some(strings::UNDO), Some("win.undo"));
                edit.append(Some(strings::REDO), Some("win.redo"));
                edit.append_item(&submenu(strings::NEW, &icons::layered("New.Item"), &new));
                menu.append_section(None, &edit);
                append_folder_shell_section(&menu);
            }
        }
        popup(&menu, widget, Some((x, y)), Opening::AtOnce); // FastContextFlyout
    }

    // ── Actions and keys ───────────────────────────────────────────────────────────────────────────────────────

    fn install_app_menu(&self) {
        let actions = self.actions.clone();
        let reg = AppMenuRegistration::register(
            EXPLORER_APP_ID,
            EXPLORER_MENU_PATH,
            EXPLORER_MENU,
            Rc::new(move |id| {
                let name = match id {
                    101 => Some("new-tab"),
                    102 => Some("new-window"),
                    104 => Some("new-folder"),
                    105 => Some("new-file"),
                    107 => Some("close-tab"),
                    201 => Some("cut"),
                    202 => Some("copy"),
                    203 => Some("paste"),
                    205 => Some("rename"),
                    206 => Some("delete"),
                    301 => Some("refresh"),
                    302 => Some("go-home"),
                    303 => Some("search"),
                    305 => Some("properties"),
                    _ => None,
                };
                if let Some(action_name) = name {
                    actions.activate_action(action_name, None);
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn add_action(&self, name: &str, run: impl Fn(&Rc<Self>) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let weak = self.me.borrow().clone();
        action.connect_activate(move |_, _| {
            if let Some(window) = weak.upgrade() {
                run(&window);
            }
        });
        self.actions.add_action(&action);
    }

    fn add_choice(&self, name: &str, initial: &str, run: impl Fn(&Rc<Self>, &str) + 'static) {
        let action = gio::SimpleAction::new_stateful(name, Some(glib::VariantTy::STRING), &initial.to_variant());
        let weak = self.me.borrow().clone();
        action.connect_activate(move |action, value| {
            if let (Some(window), Some(value)) = (weak.upgrade(), value.and_then(|v| v.str().map(str::to_owned))) {
                action.set_state(&value.to_variant());
                run(&window, &value);
            }
        });
        self.actions.add_action(&action);
    }

    fn add_toggle(&self, name: &str, initial: bool, run: impl Fn(&Rc<Self>, bool) + 'static) {
        let action = gio::SimpleAction::new_stateful(name, None, &initial.to_variant());
        let weak = self.me.borrow().clone();
        action.connect_activate(move |action, _| {
            let now = !action.state().and_then(|s| s.get::<bool>()).unwrap_or(false);
            action.set_state(&now.to_variant());
            if let Some(window) = weak.upgrade() {
                run(&window, now);
            }
        });
        self.actions.add_action(&action);
    }

    fn add_with_text(&self, name: &str, run: impl Fn(&Rc<Self>, String) + 'static) {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let weak = self.me.borrow().clone();
        action.connect_activate(move |_, value| {
            if let (Some(window), Some(value)) = (weak.upgrade(), value.and_then(|v| v.str().map(str::to_owned))) {
                run(&window, value);
            }
        });
        self.actions.add_action(&action);
    }

    #[allow(clippy::too_many_lines)] // the window's command table, one entry per command
    fn install_actions(&self) {
        let tab_do = |f: fn(&Tab)| {
            move |w: &Rc<Self>| {
                if let Some(tab) = w.tab() {
                    f(&tab);
                }
            }
        };
        self.add_action("back", tab_do(|t| t.go_back(1)));
        self.add_action("forward", tab_do(|t| t.go_forward(1)));
        self.add_action("up", tab_do(Tab::go_up));
        self.add_action("refresh", |w| {
            if let Some(tab) = w.tab() {
                if tab.place() == Place::Home {
                    if w.services.refresh_drives() {
                        w.services.notify(Change::Drives);
                    }
                    w.refresh_home_drives();
                } else {
                    tab.refresh();
                    w.refresh_home_drives();
                }
            }
        });
        self.add_action("new-tab", |w| w.add_tab(Place::Home, true));
        self.add_action("close-tab", |w| {
            if let Some(tab) = w.left_tab() {
                w.close_tab_of(&tab);
            }
        });
        self.add_action("reopen-tab", |w| {
            // ReopenClosedTabAsync: every tab of the entry, each a new tab
            let last = w.closed.borrow_mut().pop();
            for place in last.into_iter().flatten() {
                w.add_tab(place, true);
            }
        });
        self.add_action("next-tab", |w| {
            let count = w.tabs.borrow().len();
            if count > 0 {
                w.select_tab((w.current.get() + 1) % count);
            }
        });
        self.add_action("previous-tab", |w| {
            let count = w.tabs.borrow().len();
            if count > 0 {
                w.select_tab((w.current.get() + count - 1) % count);
            }
        });
        let go_tab = gio::SimpleAction::new("go-tab", Some(glib::VariantTy::INT32));
        let weak = self.me.borrow().clone();
        go_tab.connect_activate(move |_, value| {
            if let (Some(window), Some(n)) = (weak.upgrade(), value.and_then(glib::Variant::get::<i32>)) {
                let count = window.tabs.borrow().len();
                // Ctrl+9 is the last tab, as in browsers and Files
                let index = if n == 9 { count.saturating_sub(1) } else { usize::try_from(n - 1).unwrap_or(0) };
                if index < count {
                    window.select_tab(index);
                }
            }
        });
        self.actions.add_action(&go_tab);
        let go_step = gio::SimpleAction::new("go-step", Some(glib::VariantTy::INT32));
        let weak = self.me.borrow().clone();
        go_step.connect_activate(move |_, value| {
            if let (Some(window), Some(n)) = (weak.upgrade(), value.and_then(glib::Variant::get::<i32>)) {
                let place = window.steps.borrow().get(usize::try_from(n).unwrap_or(usize::MAX)).cloned();
                if let (Some(place), Some(tab)) = (place, window.tab()) {
                    tab.navigate(place);
                }
            }
        });
        self.actions.add_action(&go_step);
        for (name, back) in [("back-steps", true), ("forward-steps", false)] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::INT32));
            let weak = self.me.borrow().clone();
            action.connect_activate(move |_, value| {
                if let (Some(window), Some(n)) = (weak.upgrade(), value.and_then(glib::Variant::get::<i32>))
                    && let Some(tab) = window.tab()
                {
                    let steps = usize::try_from(n).unwrap_or(1);
                    if back { tab.go_back(steps) } else { tab.go_forward(steps) }
                }
            });
            self.actions.add_action(&action);
        }
        self.add_action("go-home", |w| {
            if let Some(tab) = w.tab() {
                tab.navigate(Place::Home);
            }
        });
        self.add_with_text("go-uri", |w, uri| {
            if let Some(tab) = w.tab() {
                tab.navigate(Place::Folder(uri));
            }
        });
        self.add_action("new-window", |w| {
            if let Some(owner) = w.owner.upgrade() {
                owner.new_window(Vec::new());
            }
        });
        self.add_action("edit-path", |w| w.edit_path());
        self.add_action("search", |w| w.start_search());
        self.add_action("escape", |w| {
            w.suggestions_popover.popdown();
            w.nav.omnibar.mode.set_visible_child_name("crumbs");
            if let Some(tab) = w.tab() {
                tab.focus_view();
            }
        });
        self.add_action("new-folder", |w| w.new_folder());
        self.add_action("new-file", |w| w.new_file());
        self.add_action("add-item", |w| w.add_item());
        let entry = gio::SimpleAction::new("new-entry", Some(glib::VariantTy::STRING));
        let weak = self.me.borrow().clone();
        entry.connect_activate(move |_, key| {
            let key = key.and_then(|k| k.str().map(str::to_owned)).unwrap_or_default();
            let found = new_items::entries(templates().as_deref()).into_iter().find(|e| entry_key(e) == key);
            if let (Some(window), Some(found)) = (weak.upgrade(), found) {
                window.name_new(Kind::Entry(found));
            }
        });
        self.actions.add_action(&entry);
        self.add_action("cut", |w| w.to_clipboard(true));
        self.add_action("copy", |w| w.to_clipboard(false));
        self.add_action("paste", |w| w.paste(false));
        self.add_action("paste-to-selection", |w| w.paste(true));
        self.add_action("copy-path", |w| w.copy_path(false));
        self.add_action("copy-path-quoted", |w| w.copy_path(true));
        self.add_action("close-all-tabs", |w| {
            // CloseAllTabsAction: every tab, and with the last the window
            let all: Vec<Rc<Tab>> = w.tabs.borrow().iter().map(|open| Rc::clone(&open.tab)).collect();
            for tab in all {
                w.close_tab_of(&tab);
            }
        });
        self.add_action("rename", |w| {
            if let Some(tab) = w.tab()
                && let [item] = tab.selected().as_slice()
            {
                tab.begin_rename(&item.uri);
            }
        });
        self.add_action("delete", |w| w.delete(false));
        self.add_action("delete-permanently", |w| w.delete(true));
        self.add_action("properties", |w| {
            let Some(tab) = w.tab() else { return };
            let mut items = tab.selected();
            if items.is_empty()
                && let Place::Folder(uri) = tab.place()
            {
                // FilePropertiesHelpers.OpenPropertiesWindow: the folder shown, or the drive when it is a drive's root
                let folder = gio::File::for_uri(&uri);
                let drive = w
                    .services
                    .drives
                    .borrow()
                    .iter()
                    .find(|d| d.root.as_ref().is_some_and(|root| gio::File::for_uri(root).equal(&folder)))
                    .cloned();
                if let Some(drive) = drive {
                    properties::show_drive(w.window.upcast_ref(), &w.services, &drive);
                    return;
                }
                if let Ok(item) = neodesk_explorer_core::listing::item_at(&folder) {
                    items.push(Rc::new(item));
                }
            }
            properties::show_items(w.window.upcast_ref(), &w.services, &items);
        });
        self.add_action("open", |w| {
            if let Some(tab) = w.tab() {
                w.open_items(&tab.selected());
            }
        });
        self.add_action("quick-look", |w| w.toggle_quicklook());
        self.add_action("compress-zip", |w| w.compress_selection(ArchiveFormat::Zip));
        self.add_action("compress-tar-zst", |w| w.compress_selection(ArchiveFormat::TarZst));
        self.add_action("extract-archive", |w| w.extract_selection());
        self.add_action("inspect-archive", |w| w.inspect_archive_selection());
        self.add_action("mount-image", |w| w.mount_selected_image());
        self.add_action("write-image", |w| w.write_selected_image());
        self.add_toggle("toggle-split", false, |w, on| w.set_split_open(on, None));
        self.add_action("open-in-split", |w| {
            let folder = w
                .tab()
                .and_then(|t| t.selected().into_iter().find(|i| i.is_dir))
                .map(|i| Place::Folder(i.target_uri.as_ref().unwrap_or(&i.uri).clone()));
            w.set_split_open(true, folder);
            if let Some(action) = w.actions.lookup_action("toggle-split").and_downcast::<gio::SimpleAction>() {
                action.set_state(&true.to_variant());
            }
        });
        self.add_action("open-new-tab", |w| {
            if let Some(tab) = w.tab() {
                for item in tab.selected().iter().filter(|i| i.is_dir) {
                    w.add_tab(Place::Folder(item.uri.clone()), false);
                }
            }
        });
        self.add_action("open-new-window", |w| {
            if let (Some(tab), Some(owner)) = (w.tab(), w.owner.upgrade()) {
                let places: Vec<Place> =
                    tab.selected().iter().filter(|i| i.is_dir).map(|i| Place::Folder(i.uri.clone())).collect();
                owner.new_window(places);
            }
        });
        self.add_action("open-location", |w| {
            if let Some(tab) = w.tab()
                && let [item] = tab.selected().as_slice()
                && let Some(parent) = gio::File::for_uri(&item.uri).parent()
            {
                tab.navigate_selecting(Place::Folder(parent.uri().to_string()), vec![item.uri.clone()]);
            }
        });
        self.add_with_text("open-with", |w, id| {
            if let (Some(tab), Some(app)) = (w.tab(), gio_unix::DesktopAppInfo::new(&id)) {
                w.open_with(app.upcast_ref(), &uris_of(&tab.selected()));
            }
        });
        self.add_action("choose-app", |w| {
            let Some(tab) = w.tab() else { return };
            let items = tab.selected();
            let Some(first) = items.first() else { return };
            let content_type = opened_as(&gio::File::for_uri(&first.uri)).unwrap_or_else(|| first.content_type.clone());
            w.choose_app(strings::CHOOSE_ANOTHER_APP, &content_type, uris_of(&items), false);
        });
        self.add_action("pin", |w| w.each_selected(|s, i| s.pins.pin(&i.uri)));
        self.add_action("unpin", |w| w.each_selected(|s, i| s.pins.unpin(&i.uri)));
        self.add_action("add-favorite", |w| w.each_selected(|s, i| s.pins.add_favorite(&i.uri)));
        self.add_action("remove-favorite", |w| w.each_selected(|s, i| s.pins.remove_favorite(&i.uri)));
        self.add_action("undo", |w| jobs::step(w.window.upcast_ref(), &w.center, &w.services, Purpose::Undo));
        self.add_action("redo", |w| jobs::step(w.window.upcast_ref(), &w.center, &w.services, Purpose::Redo));
        self.add_action("select-all", |w| {
            if let Some(tab) = w.tab() {
                tab.selection.select_all();
            }
        });
        self.add_action("clear-selection", |w| {
            if let Some(tab) = w.tab() {
                tab.selection.unselect_all();
            }
        });
        self.add_action("invert-selection", |w| {
            if let Some(tab) = w.tab() {
                let count = u32::try_from(tab.model.len()).unwrap_or(u32::MAX);
                let selected = tab.selection.selection();
                let inverted = gtk::Bitset::new_range(0, count);
                inverted.subtract(&selected);
                tab.selection.set_selection(&inverted, &gtk::Bitset::new_range(0, count));
            }
        });
        self.add_choice("sort-by", "name", |w, by| {
            let option = match by {
                "modified" => SortOption::DateModified,
                "created" => SortOption::DateCreated,
                "type" => SortOption::FileType,
                "size" => SortOption::Size,
                _ => SortOption::Name,
            };
            w.resort(|s| SortSettings { option, ..s });
        });
        self.add_choice("sort-direction", "ascending", |w, d| {
            let direction = if d == "descending" { SortDirection::Descending } else { SortDirection::Ascending };
            w.resort(|s| SortSettings { direction, ..s });
        });
        self.add_choice("sort-folders", "folders", |w, f| {
            w.resort(|s| SortSettings { alongside: f == "together", files_first: f == "files", ..s });
        });
        self.add_choice("layout", "details", |w, l| {
            if let Some(tab) = w.tab() {
                tab.set_layout(if l == "grid" { Layout::Grid } else { Layout::Details });
                w.sync_sort_state(); // the Layout button and its flyout follow
            }
        });
        let widgets: [WidgetSwitch; 3] = [
            ("show-quick-access-widget", "show_quick_access_widget", |o| o.show_quick_access_widget),
            ("show-drives-widget", "show_drives_widget", |o| o.show_drives_widget),
            ("show-favorites-widget", "show_favorites_widget", |o| o.show_favorites_widget),
        ];
        // the sidebar's menu (MainPage.xaml's SidebarContextMenu): each section shown or not (Show*Section)
        let sections: [WidgetSwitch; 3] = [
            ("show-pinned-section", "show_pinned_section", |o| o.show_pinned_section),
            ("show-favorites-section", "show_favorites_section", |o| o.show_favorites_section),
            ("show-drives-section", "show_drives_section", |o| o.show_drives_section),
        ];
        for (name, key, shown) in widgets.into_iter().chain(sections) {
            self.add_toggle(name, shown(&self.services.options()), move |w, on| {
                w.services.set_option(key, &neodesk_core::config::Value::Bool(on));
            });
        }
        self.add_action("size-up", |w| w.resize_layout(true));
        self.add_action("size-down", |w| w.resize_layout(false));
        for (name, size) in [("details-size", self.services.details_size()), ("grid-size", self.services.grid_size())] {
            let initial = i32::try_from(size).unwrap_or(0).to_variant();
            let action = gio::SimpleAction::new_stateful(name, Some(glib::VariantTy::INT32), &initial);
            let (weak, grid) = (self.me.borrow().clone(), name == "grid-size");
            action.connect_activate(move |_, value| {
                let size = value.and_then(glib::Variant::get::<i32>).and_then(|n| usize::try_from(n).ok());
                if let (Some(window), Some(size)) = (weak.upgrade(), size) {
                    if grid { window.services.set_grid_size(size) } else { window.services.set_details_size(size) }
                }
            });
            self.actions.add_action(&action);
        }
        self.add_toggle("show-hidden", self.services.show_hidden.get(), |w, on| {
            w.services.set_show_hidden(on);
        });
        // the Layout flyout's "File extensions" (`ToggleShowFileExtensionsAction`): Settings' "Show extensions for
        // known file types"
        let extensions = self.services.options().show_file_extensions;
        self.add_toggle("show-file-extensions", extensions, |w, on| {
            w.services.set_option("show_file_extensions", &neodesk_core::config::Value::Bool(on));
        });
        self.add_action("empty-bin", |w| {
            let weak = Rc::downgrade(w);
            dialogs::ask(w.window.upcast_ref(), strings::EMPTY_BIN_TITLE, strings::EMPTY_BIN_CONTENT, move |yes| {
                let Some(window) = weak.upgrade() else { return };
                if yes {
                    let items: Vec<Location> = neodesk_explorer_core::trash::list(&operations::Cancel::new())
                        .map_or_default(|l| l.into_iter().map(|t| t.location).collect());
                    if !items.is_empty() {
                        window.run(Request::new(Operation::DeletePermanently, items, None));
                    }
                }
            });
        });
        self.add_action("restore", |w| {
            if let Some(tab) = w.tab() {
                let sources = Self::locations(&tab.selected());
                if !sources.is_empty() {
                    w.run(Request::new(Operation::Restore, sources, None));
                }
            }
        });
        self.add_action("restore-all", |w| {
            let items: Vec<Location> = neodesk_explorer_core::trash::list(&operations::Cancel::new())
                .map_or_default(|l| l.into_iter().map(|t| t.location).collect());
            if !items.is_empty() {
                w.run(Request::new(Operation::Restore, items, None));
            }
        });
        self.add_action("toggle-theme", |w| w.services.toggle_palette());
        self.add_action("toggle-sidebar", |w| w.toggle_sidebar());
        self.add_action("open-terminal", |w| w.open_terminal());
        self.add_action("open-powershell", |w| w.open_powershell());
        self.add_action("run-powershell", |w| w.run_powershell_script());
        self.add_action("context-menu", |w| {
            // a sidebar item or a card of Home with the keyboard has its own menu
            if let Some(focus) = GtkWindowExt::focus(&w.window) {
                let below = f64::from(focus.height());
                let sidebar = w.sidebar.borrow().as_ref().and_then(|s| s.entry_of(&focus));
                if let Some(entry) = sidebar {
                    sidebar::Host::entry_menu(&**w, &entry, &focus, 0.0, below);
                    return;
                }
                let card = w
                    .tabs
                    .borrow()
                    .get(w.current.get())
                    .and_then(|open| open.home.entry_of(&focus))
                    .or_else(|| w.secondary.borrow().as_ref().and_then(|pane| pane.home.entry_of(&focus)));
                if let Some(entry) = card {
                    sidebar::Host::card_menu(&**w, &entry, &focus, 0.0, below);
                    return;
                }
            }
            if let Some(tab) = w.tab() {
                let weak = Rc::downgrade(w);
                tab.show_selected(move |tab| {
                    let Some(window) = weak.upgrade() else { return };
                    let item = tab.selected().into_iter().next();
                    let (widget, x, y) = tab.menu_place();
                    window.item_menu(item.as_deref(), &widget, x, y);
                });
            }
        });
        self.add_action("minimise", |w| w.minimise());
        self.install_settings_actions();
        self.add_action("toggle-maximised", |w| {
            if w.window.is_maximized() {
                w.window.unmaximize();
            } else {
                w.window.maximize();
            }
        });
        self.window.insert_action_group("win", Some(&self.actions));
    }

    fn each_selected(&self, change: impl Fn(&Services, &Item) -> std::io::Result<()>) {
        let Some(tab) = self.tab() else { return };
        for item in tab.selected() {
            if let Err(err) = change(&self.services, &item) {
                dialogs::tell(self.window.upcast_ref(), strings::PINNED, &err.to_string());
            }
        }
        self.services.notify(Change::Pins);
    }

    fn resort(&self, change: impl Fn(SortSettings) -> SortSettings) {
        if let Some(tab) = self.tab() {
            tab.sort(change(tab.model.sort_settings()));
            self.sync_sort_state();
        }
    }

    fn install_keys(&self) {
        let controller = gtk::ShortcutController::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Bubble);
        let first = gtk::ShortcutController::new(); // before the focused widget (TAB_SWITCH_KEYS)
        first.set_propagation_phase(gtk::PropagationPhase::Capture);
        let bind_to = |controller: &gtk::ShortcutController, keys: &str, action: &str| {
            if let (Some(trigger), Some(name)) = (gtk::ShortcutTrigger::parse_string(keys), Some(action)) {
                let (name, target) = name.split_once("::").map_or((name, None), |(n, t)| (n, Some(t.to_owned())));
                let shortcut = gtk::Shortcut::new(Some(trigger), Some(gtk::NamedAction::new(&format!("win.{name}"))));
                if let Some(target) = target {
                    let value = target.parse::<i32>().map_or_else(|_| target.to_variant(), |n| n.to_variant());
                    shortcut.set_arguments(Some(&value));
                }
                controller.add_shortcut(shortcut);
            }
        };
        for (keys, action) in KEYS {
            bind_to(&controller, keys, action);
        }
        for n in 1..=TAB_KEYS {
            bind_to(&controller, &format!("<Control>{n}"), &format!("go-tab::{n}"));
        }
        for (keys, action) in TAB_SWITCH_KEYS {
            bind_to(&first, keys, action);
        }
        self.window.add_controller(first);
        self.window.add_controller(controller);
        // Spacebar Quick Look capture handler (only when focus is not inside text editing or a button/checkbox).
        let ql_keys = gtk::EventControllerKey::new();
        ql_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.me.borrow().clone();
        ql_keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(window) = weak.upgrade() else { return glib::Propagation::Proceed };
            if let Some(ql) = window.quicklook.borrow().as_ref()
                && ql.is_open()
                && ql.handle_key(key)
            {
                return glib::Propagation::Stop;
            }
            let no_mods = !mods.intersects(
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK,
            );
            if key == gdk::Key::space
                && no_mods
                && !is_text_or_button_focus(&window.window)
                && window.try_open_quicklook()
            {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(ql_keys);
        // the mouse's back and forward buttons (NAV-03)
        let buttons = gtk::GestureClick::builder().button(0).build();
        let weak = self.me.borrow().clone();
        buttons.connect_pressed(move |gesture, _, _, _| {
            let Some(window) = weak.upgrade() else { return };
            let action = match gesture.current_button() {
                MOUSE_BACK => "back",
                MOUSE_FORWARD => "forward",
                _ => return,
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            window.actions.activate_action(action, None);
        });
        self.window.add_controller(buttons);
    }

    /// The address bar's suggestions (NAV-05, `PathModeSuggestionItems`): a list under it while a path is typed, which
    /// the keys move in (Up, Down) and a click or Enter goes to; the entry keeps the keyboard.
    fn connect_suggestions(&self) {
        let entry = &self.nav.omnibar.path;
        self.suggestions.add_css_class("explorer-suggestions");
        self.suggestions.update_property(&[gtk::accessible::Property::Label(strings::EDIT_PATH)]);
        self.suggestions_popover.set_child(Some(&self.suggestions));
        self.suggestions_popover.set_parent(entry);
        // a popover is not a child GTK takes down with its parent: the window closing takes it off first
        let popover = self.suggestions_popover.downgrade();
        entry.connect_destroy(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.unparent();
            }
        });
        let weak = self.me.borrow().clone();
        entry.connect_changed(move |entry| {
            if let Some(window) = weak.upgrade().filter(|_| entry.has_focus() || entry.focus_child().is_some()) {
                window.suggest(&entry.text());
            }
        });
        let weak = self.me.borrow().clone();
        self.suggestions.connect_row_activated(move |_, row| {
            if let Some(window) = weak.upgrade()
                && let Some(path) = window.suggested_path(row)
            {
                window.nav.omnibar.path.set_text(&path);
                window.suggestions.unselect_all();
                window.nav.omnibar.path.emit_activate();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.me.borrow().clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(window) = weak.upgrade().filter(|w| w.suggestions_popover.is_visible()) else {
                return glib::Propagation::Proceed;
            };
            let count = i32::try_from(window.shown_suggestions.borrow().len()).unwrap_or(0);
            let at = window.suggestions.selected_row().map_or(-1, |row| row.index());
            let to = match key {
                gdk::Key::Down => (at + 1).min(count - 1),
                gdk::Key::Up => at - 1,
                _ => return glib::Propagation::Proceed,
            };
            match window.suggestions.row_at_index(to) {
                Some(row) => window.suggestions.select_row(Some(&row)),
                None => window.suggestions.unselect_all(),
            }
            glib::Propagation::Stop
        });
        entry.add_controller(keys);
    }

    /// Show what `typed` suggests (`PopulateOmnibarSuggestionsForPathMode`), or nothing: listed on a worker, shown when
    /// it comes if `typed` is still what is typed.
    fn suggest(&self, typed: &str) {
        let Some(tab) = self.tab() else { return };
        let resolved = address::resolve(typed, &tab.place(), &self.services.drives.borrow(), &self.services.dirs.home);
        let path = resolved.and_then(|place| place.file()).and_then(|f| f.path());
        let state_home = self.services.dirs.state_home.clone();
        let ticket = self.asking.borrow_mut().ask(typed);
        let (sender, receiver) = futures_channel::oneshot::channel();
        let asked = typed.to_owned();
        std::thread::spawn(move || {
            let history = suggestions::history(&state_home);
            let _ = sender.send(suggestions::suggest(&asked, path.as_deref(), &history)); // the window went
        });
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            let (Ok(found), Some(window)) = (receiver.await, weak.upgrade()) else { return };
            let current = window.asking.borrow().answer(&ticket, found);
            if let Some(found) = current {
                window.show_suggestions(found);
            }
        });
    }

    fn show_suggestions(&self, found: Vec<suggestions::Suggestion>) {
        menu::clear_rows(&self.suggestions);
        for suggestion in &found {
            let label = gtk::Label::new(Some(&suggestion.shown));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            label.add_css_class("explorer-suggestion");
            self.suggestions.append(&label);
        }
        let shown = !found.is_empty() && self.nav.omnibar.path.is_mapped();
        self.shown_suggestions.replace(found);
        if shown {
            self.suggestions_popover.set_size_request(self.nav.omnibar.path.width(), -1);
            self.suggestions_popover.popup();
            self.suggestions_popover.present(); // a shown popover takes its new list's height only when presented again
        } else {
            self.suggestions_popover.popdown();
        }
    }

    /// Where the suggestion at `row` goes.
    fn suggested_path(&self, row: &gtk::ListBoxRow) -> Option<String> {
        let index = usize::try_from(row.index()).ok()?;
        self.shown_suggestions.borrow().get(index).map(|s| s.path.to_string_lossy().into_owned())
    }

    fn connect_omnibar(&self) {
        self.connect_suggestions();
        let omnibar = &self.nav.omnibar;
        let weak = self.me.borrow().clone();
        omnibar.path.connect_activate(move |entry| {
            let Some(window) = weak.upgrade() else { return };
            let Some(tab) = window.tab() else { return };
            // a suggestion chosen with the keys is where Enter goes
            let chosen = window.suggestions.selected_row().and_then(|row| window.suggested_path(&row));
            let typed = chosen.unwrap_or_else(|| entry.text().to_string());
            window.suggestions_popover.popdown();
            match address::resolve(&typed, &tab.place(), &window.services.drives.borrow(), &window.services.dirs.home) {
                Some(place) => {
                    // SavePathToHistory: a path gone to from the bar is suggested again
                    if let Some(path) = place.file().and_then(|f| f.path())
                        && let Err(err) =
                            suggestions::remember(&window.services.dirs.state_home, &path.to_string_lossy())
                    {
                        glib::g_warning!("neodesk-explorer", "the address bar's history is not kept: {err}");
                    }
                    window.nav.omnibar.mode.set_visible_child_name("crumbs");
                    tab.navigate(place);
                    tab.focus_view();
                }
                None => dialogs::tell(window.window.upcast_ref(), strings::INVALID_LOCATION, &typed),
            }
        });
        let weak = self.me.borrow().clone();
        omnibar.search.connect_activate(move |entry| {
            let Some(window) = weak.upgrade() else { return };
            let Some(tab) = window.tab() else { return };
            let query = entry.text().trim().to_owned();
            if tab.settings_search(&query) {
                return; // Settings' Omnibar finds settings (SettingsPage.ApplySearchQuery)
            }
            if query.is_empty() {
                return;
            }
            let root = match tab.place() {
                Place::Settings | Place::Network(_) => return,
                Place::Search { root, .. } => root,
                Place::Folder(uri) => uri,
                Place::Home => gio::File::for_path(&window.services.dirs.home).uri().to_string(),
            };
            tab.navigate(Place::Search { root, query });
            tab.focus_view(); // the results have the keyboard, as a folder gone to has
        });
        for entry in [&omnibar.path, &omnibar.search] {
            let keys = gtk::EventControllerKey::new();
            let weak = self.me.borrow().clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape
                    && let Some(window) = weak.upgrade()
                {
                    window.actions.activate_action("escape", None);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            entry.add_controller(keys);
        }
    }

    fn edit_path(&self) {
        let Some(tab) = self.tab() else { return };
        let omnibar = &self.nav.omnibar;
        omnibar.path.set_text(&address::text(&tab.place(), &self.services.drives.borrow()));
        omnibar.mode.set_visible_child_name("edit");
        omnibar.path.grab_focus();
        omnibar.path.select_region(0, -1);
    }

    fn start_search(&self) {
        let omnibar = &self.nav.omnibar;
        omnibar.mode.set_visible_child_name("search");
        omnibar.search.grab_focus();
        omnibar.search.select_region(0, -1);
    }

    /// Minimise (WIN-02, Q17): the window goes to the hidden special workspace through the shared helper.
    fn minimise(&self) {
        let hyprland = Hyprland::default();
        let title = self.window.title().map_or_default(|t| t.to_string());
        let Some(address) = own_address(&title) else {
            glib::g_warning!(
                "neodesk-explorer",
                "minimise: Hyprland does not list this window ({title}); asking the compositor"
            );
            self.window.minimize(); // not under Hyprland: the compositor's own minimise, if it has one
            return;
        };
        if let Err(err) = hyprland.minimise(&address) {
            dialogs::tell(self.window.upcast_ref(), strings::MINIMIZE, &err.to_string());
        }
    }

    /// Whether the window is minimised, as the compositor has it (the dock may have brought it back).
    #[must_use]
    pub fn is_minimised(&self) -> bool {
        use neodesk_core::compositor::Backend as _;
        let title = self.window.title().map_or_default(|t| t.to_string());
        let Some(address) = own_address(&title) else { return false };
        Hyprland::default()
            .windows()
            .is_ok_and(|all| all.iter().any(|w| w.address == address && neodesk_core::compositor::is_minimised(w)))
    }

    /// Bring a minimised window back onto the workspace shown now, as the dock does (the taskbar button's click).
    pub fn restore(&self) {
        let title = self.window.title().map_or_default(|t| t.to_string());
        if let Some(address) = own_address(&title)
            && let Err(err) = Hyprland::default().restore(&address)
        {
            dialogs::tell(self.window.upcast_ref(), strings::RESTORE_DOWN, &err.to_string());
        }
        self.window.present();
    }

    /// Show `place` with the items at `select` selected, in a new tab (`FileManager1`'s `ShowItems`, AC-FILES-1-7).
    pub fn show_place(&self, place: Place, select: Vec<String>) {
        self.add_tab(Place::Home, true);
        if let Some(tab) = self.left_tab() {
            tab.navigate_selecting(place, select);
        }
    }

    // ── Quick Look, Archives & Dual-Pane Split View ──────────────────────────────────────────────────────────

    fn install_quicklook(&self, overlay: &gtk::Overlay) {
        let weak_open = self.me.borrow().clone();
        let on_open = Rc::new(move |path: &std::path::Path| {
            if let Some(window) = weak_open.upgrade() {
                let uri = gio::File::for_path(path).uri().to_string();
                window.open_file(&uri);
            }
        });
        let weak_step = self.me.borrow().clone();
        let on_step = Rc::new(move |delta: i32| {
            let Some(window) = weak_step.upgrade() else { return };
            let Some(tab) = window.tab() else { return };
            if let Some(item) = tab.step_selection(delta)
                && let Some(path) = Location::from_uri(&item.uri).path()
                && let Some(ql) = window.quicklook.borrow().as_ref()
            {
                ql.show(&path);
            }
        });
        let ql = QuickLook::new(on_open, on_step);
        overlay.add_overlay(&ql.root);
        self.quicklook.replace(Some(ql));
    }

    fn try_open_quicklook(&self) -> bool {
        let Some(tab) = self.tab() else { return false };
        let selected = tab.selected();
        let Some(first) = selected.first() else { return false };
        let Some(path) = Location::from_uri(&first.uri).path() else { return false };
        if let Some(ql) = self.quicklook.borrow().as_ref() {
            ql.show(&path);
            return true;
        }
        false
    }

    fn toggle_quicklook(&self) {
        if let Some(ql) = self.quicklook.borrow().as_ref()
            && ql.is_open()
        {
            ql.close();
            return;
        }
        let _ = self.try_open_quicklook();
    }

    fn compress_selection(&self, format: ArchiveFormat) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let sources: Vec<std::path::PathBuf> =
            selected.iter().filter_map(|i| Location::from_uri(&i.uri).path()).collect();
        let Some(output_dir) = sources.first().and_then(|p| p.parent()).map(std::path::Path::to_path_buf) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(archive::compress_paths(&sources, &output_dir, format));
        });
        let weak = self.me.borrow().clone();
        let target_tab = Rc::downgrade(&tab);
        glib::timeout_add_local(ARCHIVE_POLL, move || {
            let Ok(result) = rx.try_recv() else { return glib::ControlFlow::Continue };
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(created) => {
                        if let Some(tab) = target_tab.upgrade() {
                            let uri = gio::File::for_path(&created).uri().to_string();
                            tab.select_made(&uri);
                        }
                        window.services.refresh_drives();
                        window.refresh_home_drives();
                    }
                    Err(err) => {
                        dialogs::tell(window.window.upcast_ref(), &format!("Compress to {}", format.label()), &err);
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    fn extract_selection(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let Some(first) = selected.first() else { return };
        let Some(archive_path) = Location::from_uri(&first.uri).path() else { return };
        self.extract_archive_path(archive_path, None);
    }

    /// Tell the user why nothing came of `archive_path`, or ask for its password and go on with `then`.
    fn archive_failed(
        &self,
        title: &str,
        archive_path: &std::path::Path,
        error: &ArchiveError,
        then: impl Fn(&Window, String) + 'static,
    ) {
        let question = match error {
            ArchiveError::PasswordNeeded => strings::ARCHIVE_PASSWORD,
            ArchiveError::WrongPassword => strings::ARCHIVE_PASSWORD_WRONG,
            ArchiveError::Failed(why) => return dialogs::tell(self.window.upcast_ref(), title, why),
        };
        let name = archive_path.file_name().unwrap_or_default().to_string_lossy();
        let weak = self.me.borrow().clone();
        dialogs::password(self.window.upcast_ref(), &strings::with_texts(question, &[&name]), move |password| {
            if let Some(window) = weak.upgrade() {
                then(&window, password);
            }
        });
    }

    fn extract_archive_path(&self, archive_path: std::path::PathBuf, password: Option<String>) {
        let Some(dest_dir) = archive_path.parent().map(std::path::Path::to_path_buf) else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        let archive = archive_path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(archive::extract_archive(&archive, &dest_dir, password.as_deref()));
        });
        let weak = self.me.borrow().clone();
        let target_tab = self.tab().map(|t| Rc::downgrade(&t));
        glib::timeout_add_local(ARCHIVE_POLL, move || {
            let Ok(result) = rx.try_recv() else { return glib::ControlFlow::Continue };
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(extracted_dir) => {
                        let uri = gio::File::for_path(&extracted_dir).uri().to_string();
                        if let Some(tab) = target_tab.as_ref().and_then(Weak::upgrade) {
                            tab.select_made(&uri);
                        } else if let Some(tab) = window.left_tab() {
                            tab.navigate(Place::Folder(uri));
                        }
                        window.services.refresh_drives();
                        window.refresh_home_drives();
                    }
                    Err(err) => {
                        let again = archive_path.clone();
                        window.archive_failed("Extract archive", &archive_path, &err, move |window, password| {
                            window.extract_archive_path(again.clone(), Some(password));
                        });
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    /// Inspect an archive file natively inside File Explorer with a 1-click Extract Here action (`#123`).
    pub fn open_archive_path(&self, archive_path: std::path::PathBuf) {
        self.show_archive(archive_path, None);
    }

    fn show_archive(&self, archive_path: std::path::PathBuf, password: Option<String>) {
        const MAX_PREVIEW_LINES: usize = 25;
        let display_name = archive_path.file_name().and_then(|n| n.to_str()).unwrap_or("Archive").to_owned();
        let title = format!("Archive contents — {display_name}");
        let path_for_thread = archive_path.clone();
        let for_thread = password.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(archive::list_entries(&path_for_thread, for_thread.as_deref()));
        });
        let weak = self.me.borrow().clone();
        glib::timeout_add_local(ARCHIVE_POLL, move || {
            let Ok(result) = rx.try_recv() else { return glib::ControlFlow::Continue };
            if let Some(window) = weak.upgrade() {
                match result {
                    Ok(entries) => {
                        let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
                        let file_count = entries.iter().filter(|e| !e.is_dir).count();
                        let mut lines = Vec::with_capacity(entries.len().min(MAX_PREVIEW_LINES) + 3);
                        lines.push(format!(
                            "{} entries ({file_count} files, {} uncompressed)",
                            entries.len(),
                            glib::format_size(total_bytes)
                        ));
                        lines.push(String::new());
                        for entry in entries.iter().take(MAX_PREVIEW_LINES) {
                            if entry.is_dir {
                                lines.push(format!("📁 {}", entry.path));
                            } else {
                                lines.push(format!("• {} ({})", entry.path, glib::format_size(entry.size)));
                            }
                        }
                        if entries.len() > MAX_PREVIEW_LINES {
                            lines.push(format!("… and {} more", entries.len() - MAX_PREVIEW_LINES));
                        }
                        let weak_extract = weak.clone();
                        let extract_path = archive_path.clone();
                        let password = password.clone();
                        dialogs::confirm(
                            window.window.upcast_ref(),
                            &title,
                            &lines.join("\n"),
                            "Extract Here",
                            move |do_extract| {
                                if do_extract && let Some(win) = weak_extract.upgrade() {
                                    win.extract_archive_path(extract_path.clone(), password.clone());
                                }
                            },
                        );
                    }
                    Err(err) => {
                        let again = archive_path.clone();
                        window.archive_failed("Inspect archive", &archive_path, &err, move |window, password| {
                            window.show_archive(again.clone(), Some(password));
                        });
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    fn inspect_archive_selection(&self) {
        let Some(tab) = self.tab() else { return };
        let selected = tab.selected();
        let Some(first) = selected.first() else { return };
        let Some(archive_path) = Location::from_uri(&first.uri).path() else { return };
        self.open_archive_path(archive_path);
    }

    fn set_split_open(&self, open: bool, place: Option<Place>) {
        if !open {
            self.split.set_end_child(None::<&gtk::Widget>);
            self.secondary.replace(None);
            let was_secondary = self.secondary_active.replace(false);
            if was_secondary {
                self.moved();
            }
            if let Some(tab) = self.left_tab() {
                tab.focus_view();
            }
            return;
        }
        let target = place.unwrap_or_else(|| self.left_tab().map_or(Place::Home, |t| t.place()));
        if let Some(existing_tab) = self.secondary.borrow().as_ref().map(|pane| Rc::clone(&pane.tab)) {
            existing_tab.navigate(target);
            self.set_secondary_active(true);
            existing_tab.focus_view();
            return;
        }
        let Some(me) = self.me() else { return };
        let home = HomePage::new();
        home.rebuild(&self.services, &me);
        let tab = Tab::new(&self.services, home.widget.upcast_ref());
        let net_host: Rc<dyn crate::network::NetworkHostUi> = Rc::<Self>::clone(&me);
        tab.set_network_host(net_host);

        let (container, path_label) = build_split_pane(&me, &tab);
        wire_split_events(&me, &tab);

        self.split.set_end_child(Some(&container));
        let half = (self.split.width() / 2).max(320);
        self.split.set_position(half);
        self.secondary.replace(Some(SecondaryPane {
            container,
            tab: Rc::clone(&tab),
            path_label: path_label.clone(),
            home,
        }));
        tab.navigate(target);
        path_label.set_label(&tab.title());
        self.set_secondary_active(true);
        tab.focus_view();
    }

    fn install_primary_focus_click(&self) {
        let pri_click =
            gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak_win = self.me.borrow().clone();
        pri_click.connect_pressed(move |_, _, _, _| {
            if let Some(window) = weak_win.upgrade() {
                window.set_secondary_active(false);
            }
        });
        self.pages.add_controller(pri_click);
        let pri_focus = gtk::EventControllerFocus::new();
        let weak_win = self.me.borrow().clone();
        pri_focus.connect_enter(move |_| {
            if let Some(window) = weak_win.upgrade() {
                window.set_secondary_active(false);
            }
        });
        self.pages.add_controller(pri_focus);
    }

    fn set_secondary_active(&self, active: bool) {
        let active = active && self.secondary.borrow().is_some();
        let changed = self.secondary_active.replace(active) != active;
        if let Some(pane) = self.secondary.borrow().as_ref() {
            if active {
                pane.container.add_css_class("explorer-pane-active");
            } else {
                pane.container.remove_css_class("explorer-pane-active");
            }
        }
        if changed {
            self.moved();
        }
    }
}

fn build_application_window(app: &gtk::Application, services: &Services) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(strings::APP_NAME)
        .default_width(DEFAULT_WIDTH)
        .default_height(DEFAULT_HEIGHT)
        .build();
    window.add_css_class("explorer");
    window.add_css_class(services.palette.get().class());
    // GTK draws the frame (rounded corners, resize edges); File Explorer draws the title bar itself.
    let no_titlebar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    no_titlebar.set_visible(false);
    window.set_titlebar(Some(&no_titlebar));
    window
}

fn build_split_paned(pages: &gtk::Stack) -> gtk::Paned {
    let split = gtk::Paned::new(gtk::Orientation::Horizontal);
    split.set_start_child(Some(pages));
    split.set_resize_start_child(true);
    split.set_resize_end_child(true);
    split.set_shrink_start_child(false);
    split.set_shrink_end_child(false);
    split.set_vexpand(true);
    split.set_hexpand(true);
    split
}

fn append_folder_shell_section(menu: &gio::Menu) {
    let part = gio::Menu::new();
    if std::path::Path::new("/usr/bin/pwsh").is_file() {
        part.append(Some(strings::OPEN_IN_POWERSHELL), Some("win.open-powershell"));
    }
    part.append(Some(strings::OPEN_IN_TERMINAL), Some("win.open-terminal"));
    menu.append_section(None, &part);
}

fn append_item_superpower_sections(menu: &gio::Menu, item: &Item, selected_items: &[Rc<Item>]) {
    let local_paths: Vec<std::path::PathBuf> =
        selected_items.iter().filter_map(|i| Location::from_uri(&i.uri).path()).collect();
    let tools = gio::Menu::new();
    let mut has_tools = false;
    if Location::from_uri(&item.uri).path().is_some() {
        tools.append(Some("Quick Look"), Some("win.quick-look"));
        has_tools = true;
    }
    if item.is_dir && selected_items.len() <= 1 {
        tools.append(Some("Open in split pane"), Some("win.open-in-split"));
        has_tools = true;
    }
    if local_paths.len() == 1 && local_paths[0].is_file() {
        if std::path::Path::new("/usr/bin/pwsh").is_file()
            && local_paths[0].extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ps1"))
        {
            tools.append(Some(strings::RUN_WITH_POWERSHELL), Some("win.run-powershell"));
            has_tools = true;
        }
        if neodesk_core::drives::is_mountable_disk_image(&local_paths[0]) {
            tools.append(Some("Mount"), Some("win.mount-image"));
            has_tools = true;
        }
        if neodesk_core::drives::is_writable_disk_image(&local_paths[0]) {
            tools.append(Some("Write / Clone Image to Disk…"), Some("win.write-image"));
            has_tools = true;
        }
    }
    if local_paths.len() == 1 && archive::is_archive(&local_paths[0]) {
        tools.append(Some("Inspect Archive Contents"), Some("win.inspect-archive"));
        tools.append(Some("Extract Here"), Some("win.extract-archive"));
        has_tools = true;
    }
    if has_tools {
        menu.append_section(None, &tools);
    }
    if !local_paths.is_empty() && local_paths.len() == selected_items.len() {
        let compress = gio::Menu::new();
        compress.append(Some("Compress to ZIP"), Some("win.compress-zip"));
        compress.append(Some("Compress to TAR.ZST"), Some("win.compress-tar-zst"));
        let compress_section = gio::Menu::new();
        compress_section.append_item(&submenu("Compress", &icons::layered("Zip"), &compress));
        menu.append_section(None, &compress_section);
    }
}

fn build_split_pane(me: &Rc<Window>, tab: &Rc<Tab>) -> (gtk::Box, gtk::Label) {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.add_css_class("explorer-split-pane");
    container.set_hexpand(true);
    container.set_vexpand(true);

    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).build();
    header.add_css_class("explorer-split-header");
    let back_btn = gtk::Button::from_icon_name("go-previous-symbolic");
    back_btn.add_css_class("explorer-split-btn");
    back_btn.set_tooltip_text(Some("Back"));
    let up_btn = gtk::Button::from_icon_name("go-up-symbolic");
    up_btn.add_css_class("explorer-split-btn");
    up_btn.set_tooltip_text(Some("Up"));
    let path_label = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .width_chars(1)
        .build();
    path_label.add_css_class("explorer-split-path");
    let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("explorer-split-btn");
    close_btn.set_focus_on_click(false);
    close_btn.set_tooltip_text(Some("Close split pane"));
    close_btn.update_property(&[gtk::accessible::Property::Label("Close split pane")]);

    header.append(&back_btn);
    header.append(&up_btn);
    header.append(&path_label);
    header.append(&close_btn);
    container.append(&header);
    container.append(&tab.page);

    let (weak_win, weak_tab) = (Rc::downgrade(me), Rc::downgrade(tab));
    back_btn.connect_clicked(move |_| {
        if let (Some(window), Some(tab)) = (weak_win.upgrade(), weak_tab.upgrade()) {
            window.set_secondary_active(true);
            tab.go_back(1);
        }
    });
    let (weak_win, weak_tab) = (Rc::downgrade(me), Rc::downgrade(tab));
    up_btn.connect_clicked(move |_| {
        if let (Some(window), Some(tab)) = (weak_win.upgrade(), weak_tab.upgrade()) {
            window.set_secondary_active(true);
            tab.go_up();
        }
    });
    let weak_win = Rc::downgrade(me);
    close_btn.connect_clicked(move |_| {
        if let Some(window) = weak_win.upgrade() {
            window.set_split_open(false, None);
            if let Some(action) = window.actions.lookup_action("toggle-split").and_downcast::<gio::SimpleAction>() {
                action.set_state(&false.to_variant());
            }
        }
    });

    let sec_click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
    let weak_win = Rc::downgrade(me);
    let close_widget: gtk::Widget = close_btn.upcast();
    sec_click.connect_pressed(move |gesture, _, x, y| {
        if gesture
            .widget()
            .and_then(|w| w.pick(x, y, gtk::PickFlags::DEFAULT))
            .is_some_and(|hit| hit == close_widget || hit.is_ancestor(&close_widget))
        {
            return;
        }
        if let Some(window) = weak_win.upgrade() {
            window.set_secondary_active(true);
        }
    });
    container.add_controller(sec_click);
    let sec_focus = gtk::EventControllerFocus::new();
    let weak_win = Rc::downgrade(me);
    sec_focus.connect_enter(move |_| {
        if let Some(window) = weak_win.upgrade() {
            window.set_secondary_active(true);
        }
    });
    container.add_controller(sec_focus);
    (container, path_label)
}

fn wire_split_events(me: &Rc<Window>, tab: &Rc<Tab>) {
    let weak_win = Rc::downgrade(me);
    tab.on_event(move |tab, event| {
        let Some(window) = weak_win.upgrade() else { return };
        let is_active = window.tab().is_some_and(|t| Rc::ptr_eq(&t, tab));
        match event {
            tab::Event::Home => {
                if is_active && let Some(pane) = window.secondary.borrow().as_ref() {
                    pane.home.refresh_drive_usage();
                    pane.home.take_keys();
                }
            }
            tab::Event::Moved => {
                if let Some(pane) = window.secondary.borrow().as_ref() {
                    pane.path_label.set_label(&tab.title());
                    if tab.place() == Place::Home {
                        pane.home.refresh_drive_usage();
                    }
                }
                if is_active {
                    window.moved();
                }
            }
            tab::Event::Selection => {
                if is_active {
                    window.selection_changed();
                }
            }
            tab::Event::Activated(items) => window.open_items_in(tab, &items),
            tab::Event::NewTab(place) => window.add_tab(place, false),
            tab::Event::Menu(item, widget, x, y) => {
                window.set_secondary_active(true);
                window.item_menu(item.as_deref(), &widget, x, y);
            }
            tab::Event::Rename(item, name) => window.rename(tab, &item, &name),
            tab::Event::Resize(larger) => {
                window.set_secondary_active(true);
                window.resize_layout(larger);
            }
            tab::Event::Drop(drop) => window.dropped(&drop),
            tab::Event::MountSmb(uri) => window.mount_smb_in(tab, &uri),
        }
    });
}

/// Whether keyboard focus is currently in a text input, button, or toggle where `Space` has native meaning.
fn is_text_or_button_focus(window: &gtk::ApplicationWindow) -> bool {
    let Some(mut cur) = GtkWindowExt::focus(window) else { return false };
    loop {
        if cur.is::<gtk::Editable>()
            || cur.is::<gtk::Text>()
            || cur.is::<gtk::TextView>()
            || cur.is::<gtk::Button>()
            || cur.is::<gtk::CheckButton>()
            || cur.is::<gtk::Switch>()
        {
            return true;
        }
        let Some(parent) = cur.parent() else { return false };
        cur = parent;
    }
}

/// A Home widget's toggle: its action, its `[explorer]` key, and whether the options show it.
type WidgetSwitch = (&'static str, &'static str, fn(&neodesk_core::config::ExplorerConfig) -> bool);

/// The address bar's suggestions' popover: under it, leaving it the keyboard, closed only with it.
fn suggestions_popover() -> gtk::Popover {
    gtk::Popover::builder()
        .autohide(false)
        .has_arrow(false)
        .can_focus(false)
        .position(gtk::PositionType::Bottom)
        .build()
}

/// Mouse buttons 8 and 9 (back and forward).
const MOUSE_BACK: u32 = 8;
const MOUSE_FORWARD: u32 = 9;

/// The keys that go from tab to tab wherever the keyboard is (Files' `NextTab`/`PreviousTab` hotkeys are the window's):
/// they are taken before the focused widget hears them, as `GtkScrolledWindow` binds Ctrl+Tab and Ctrl+Shift+Tab to
/// moving the focus out of it (`gtkscrolledwindow.c`, `move-focus-out`), so the file list kept them.
const TAB_SWITCH_KEYS: &[(&str, &str)] = &[
    ("<Control>Tab", "next-tab"),
    ("<Control><Shift>Tab", "previous-tab"),
    ("<Control><Shift>ISO_Left_Tab", "previous-tab"),
];

/// The Core keys (KEY-01…41) and their commands.
const KEYS: &[(&str, &str)] = &[
    ("<Control><Alt>Return", "open-new-window"),
    ("F2", "rename"),
    ("<Control>x", "cut"),
    ("<Control>c", "copy"),
    ("<Control>v", "paste"),
    ("<Control><Shift>c", "copy-path"),
    ("<Control><Alt>c", "copy-path-quoted"),
    ("<Control><Shift>v", "paste-to-selection"),
    ("<Control><Shift>w", "close-all-tabs"),
    ("Delete", "delete"),
    ("<Control>d", "delete"),
    ("<Shift>Delete", "delete-permanently"),
    ("<Control>z", "undo"),
    ("<Control>y", "redo"),
    ("<Control>a", "select-all"),
    ("<Control><Shift>n", "new-folder"),
    ("<Control><Shift>i", "add-item"),
    ("<Alt>Return", "properties"),
    ("<Control>f", "search"),
    ("F3", "search"),
    ("<Control>l", "edit-path"),
    ("<Alt>d", "edit-path"),
    ("<Alt>Left", "back"),
    ("BackSpace", "back"),
    ("<Alt>Right", "forward"),
    ("<Alt>Up", "up"),
    ("F5", "refresh"),
    ("<Control>r", "refresh"),
    ("<Control>t", "new-tab"),
    ("<Control>w", "close-tab"),
    ("<Control>F4", "close-tab"),
    ("<Control><Shift>t", "reopen-tab"),
    ("<Control>n", "new-window"),
    ("<Control><Shift>exclam", "layout::details"),
    ("<Control><Shift>1", "layout::details"),
    ("<Control><Shift>dollar", "layout::grid"),
    ("<Control><Shift>4", "layout::grid"),
    ("<Control>plus", "size-up"),
    ("<Control>equal", "size-up"),
    ("<Control>KP_Add", "size-up"),
    ("<Control>minus", "size-down"),
    ("<Control>KP_Subtract", "size-down"),
    ("<Control>h", "show-hidden"),
    ("<Control>b", "toggle-sidebar"),
    ("<Control><Shift>e", "toggle-split"),
    ("<Alt><Shift>plus", "toggle-split"),
    ("<Alt><Shift>equal", "toggle-split"),
    ("<Control>grave", "open-terminal"),
    ("<Control><Alt>t", "toggle-theme"),
    ("<Control>comma", "settings"),
    ("<Control><Shift>less", "settings-file"),
    ("<Control><Shift>comma", "settings-file"),
    ("Menu", "context-menu"),
    ("<Shift>F10", "context-menu"),
];

/// What a key moves to is ringed; what a click does is not (as in Windows), in menus and flyouts too.
fn ring_for_keys_only(window: &gtk::ApplicationWindow) {
    let pointer = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
    pointer.connect_pressed(|gesture, _, _, _| {
        if let Some(window) = gesture.widget().and_downcast::<gtk::Window>() {
            window.set_focus_visible(false);
        }
    });
    window.add_controller(pointer);
}

/// The class of the sidebar shown over the content.
const FLOATING: &str = "explorer-sidebar-floating";
/// GTK's paned takes a drag of its handle this far beside it (`gtkpaned.c`'s `HANDLE_EXTRA_SIZE`): a double click
/// there is on the divider too.
const DIVIDER_GRIP: f64 = 6.0;
const MICROSECONDS_PER_MS: i64 = 1000;

impl sidebar::Host for Window {
    fn dropped(&self, files: Vec<String>, destination: String, effect: neodesk_explorer_core::drop::Effect) {
        Window::dropped(self, &tab::Dropped { files, destination, effect });
    }

    fn open_settings(&self) {
        self.add_tab(Place::Settings, true);
    }

    fn open(&self, place: Place, new_tab: bool) {
        if new_tab {
            self.add_tab(place, false);
        } else if let Some(tab) = self.tab() {
            tab.navigate(place);
        }
    }

    fn open_onedrive(&self, new_tab: bool) {
        let root = neodesk_services::onedrive::load_config(&self.services.dirs).resolved_root(&self.services.dirs);
        let _ = std::fs::create_dir_all(&root);
        let uri = gio::File::for_path(&root).uri().to_string();
        self.open(Place::Folder(uri), new_tab);
    }

    fn open_file(&self, uri: &str) {
        Window::open_file(self, uri);
    }

    fn mount_drive(&self, index: usize, new_tab: bool) {
        let drive = self.services.drives.borrow().get(index).cloned();
        let Some(drive) = drive else { return };
        let policy = AccountRestrictions::load_current_user();
        if !drive_allowed_by_policy(&drive, &policy) {
            dialogs::tell(
                self.window.upcast_ref(),
                "Access Restricted",
                "External and removable drives are disabled for this account by your administrator.",
            );
            return;
        }
        if let Some(root) = drive.root {
            self.open(Place::Folder(root), new_tab);
            return;
        }
        // Unmounted persistent mapped network drive (`network-drives.toml`): reconnect via GVFS + libsecret!
        if drive.kind == DriveKind::Network
            && let Some(uri) = drive.id.as_ref().and_then(|id| id.as_str().strip_prefix("uri:"))
            && let Some((host, Some(share))) = neodesk_core::drives::parse_smb_target(uri)
        {
            let weak = self.me.borrow().clone();
            crate::network::connect_smb_and_open(
                self.window.upcast_ref(),
                &self.services,
                &host,
                &share,
                move |mounted| {
                    if let Some(window) = weak.upgrade() {
                        sidebar::Host::open(&*window, Place::Folder(mounted), new_tab);
                    }
                },
            );
            return;
        }
        // DRV-02: a drive not mounted yet is mounted, then opened
        let monitor = gio::VolumeMonitor::get();
        let volume = monitor.volumes().into_iter().find(|v| v.name() == drive.label.as_str());
        let Some(volume) = volume else { return };
        let weak = self.me.borrow().clone();
        volume.mount(gio::MountMountFlags::NONE, None::<&gio::MountOperation>, gio::Cancellable::NONE, move |result| {
            let Some(window) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    window.services.refresh_drives();
                    window.services.notify(Change::Drives);
                    let root = window
                        .services
                        .drives
                        .borrow()
                        .iter()
                        .find(|d| d.label == drive.label)
                        .and_then(|d| d.root.clone());
                    if let Some(root) = root {
                        sidebar::Host::open(&*window, Place::Folder(root), new_tab);
                    }
                }
                Err(err) => dialogs::tell(window.window.upcast_ref(), &drive.display_name(), err.message()),
            }
        });
    }

    /// `HomePageContextMenu`: Widgets, the widgets File Explorer has, each shown or not (`Show*Widget`); Network
    /// locations, File tags and Recent files are optional rows not built, and Split pane is PANE's.
    /// The sidebar's own menu (`MainPage.xaml`'s `SidebarContextMenu`, the `PaneFlyout` a right-click on the sidebar's
    /// space opens, `SidebarViewModel.HandleItemContextInvokedAsync`): each section shown or not, the way back from
    /// "Hide section" and from an empty sidebar. Files' Libraries, Cloud drives, Network, WSL and File tags sections are
    /// optional rows not built; Favorites (SB-17) is NeoDesk's own section, in its place in the sidebar.
    fn sidebar_menu(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let sections = gio::Menu::new();
        for (label, action) in [
            (strings::PINNED, "win.show-pinned-section"),
            (strings::FAVORITES, "win.show-favorites-section"),
            (strings::DRIVES, "win.show-drives-section"),
        ] {
            let item = gio::MenuItem::new(Some(label), Some(action));
            item.set_attribute_value(menu::CHECK, Some(&menu::TOGGLE.to_variant()));
            sections.append_item(&item);
        }
        popup(&sections, widget, Some((x, y)), Opening::Unrolled); // a MenuFlyout
    }

    fn home_menu(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let widgets = gio::Menu::new();
        for (label, action) in [
            (strings::QUICK_ACCESS, "win.show-quick-access-widget"),
            (strings::DRIVES, "win.show-drives-widget"),
            (strings::FAVORITES, "win.show-favorites-widget"),
        ] {
            let item = gio::MenuItem::new(Some(label), Some(action));
            item.set_attribute_value(menu::CHECK, Some(&menu::TOGGLE.to_variant()));
            widgets.append_item(&item);
        }
        let shown = gio::Menu::new();
        shown.append_item(&submenu(strings::WIDGETS, &icons::layered("Settings.General.Widgets"), &widgets));
        let net_sec = gio::Menu::new();
        net_sec.append(Some(strings::MAP_NETWORK_DRIVE), Some("win.map-network-drive"));
        shown.append_section(None, &net_sec);
        self.ensure_entry_actions();
        popup(&shown, widget, Some((x, y)), Opening::Unrolled); // a MenuFlyout
    }

    /// The menu of a card of Home (HOME-07): `QuickAccessWidgetViewModel` and `DrivesWidgetViewModel`'s
    /// `GetItemMenuItems`, built by `BaseWidgetViewModel.BuildItemContextMenu` as a `FastContextFlyout` (its `IsPrimary`
    /// Copy and Properties the row of icons on top), the commands acting on the card (`HomePageContext.RightClickedItem`).
    /// Favorites (HOME-08, not in Files) keep their sidebar items under the same row. Not here: Open in new pane and
    /// Open in other pane (PANE-01…04 not built), Send to (not in the port), `BitLocker` and Show more options (Windows'
    /// own), Pin to Start / to the dock (the dock takes apps only; folder pins are Q16's).
    fn card_menu(&self, entry: &Entry, widget: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let target = |label: &str, action: &str, value: &str| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some(action), Some(&value.to_variant()));
            item
        };
        let primary = |items: &[gio::MenuItem]| {
            let part = gio::Menu::new();
            for item in items {
                part.append_item(item);
            }
            let row = gio::MenuItem::new_section(None, &part);
            row.set_attribute_value("display-hint", Some(&menu::HORIZONTAL.to_variant()));
            menu.append_item(&row);
        };
        let copy = |uri: &str| copyable(uri).then(|| target(strings::COPY, "win.entry-copy", uri));
        match entry {
            Entry::Pinned(uri) => {
                let properties = target(strings::PROPERTIES, "win.entry-properties", uri);
                primary(&copy(uri).into_iter().chain([properties]).collect::<Vec<_>>());
                let open = gio::Menu::new();
                open.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", uri));
                open.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", uri));
                // a Quick access card is a pinned folder: QuickAccessService.IsItemPinned
                open.append_item(&target(strings::UNPIN_FROM_SIDEBAR, "win.entry-unpin", uri));
                menu.append_section(None, &open);
                // OpenTerminalFromHomeAction: not for the Recycle Bin
                if uri != TRASH_URI {
                    let terminal = gio::Menu::new();
                    terminal.append_item(&target(strings::OPEN_IN_TERMINAL, "win.entry-terminal", uri));
                    menu.append_section(None, &terminal);
                }
            }
            Entry::Drive(index) => {
                let drive = self.services.drives.borrow().get(*index).cloned();
                let Some(drive) = drive else { return };
                let at = index.to_string();
                let properties = target(strings::PROPERTIES, "win.entry-drive-properties", &at);
                primary(&drive.root.as_deref().and_then(copy).into_iter().chain([properties]).collect::<Vec<_>>());
                let open = gio::Menu::new();
                if let Some(root) = &drive.root {
                    open.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", root));
                    open.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", root));
                    if self.services.pins.is_pinned(root).unwrap_or(false) {
                        open.append_item(&target(strings::UNPIN_FROM_SIDEBAR, "win.entry-unpin", root));
                    } else {
                        open.append_item(&target(strings::PIN_TO_SIDEBAR, "win.entry-pin", root));
                    }
                }
                // DriveItem: ShowEjectDevice = IsRemovable (DRV-01); mounted disk images (loop) are also ejectable
                let is_loop = drive.device.as_deref().is_some_and(neodesk_core::drives::is_loop_device);
                if (drive.kind == DriveKind::Removable || is_loop) && drive.can_eject {
                    let eject = target(strings::EJECT, "win.entry-eject", &at);
                    eject.set_attribute_value(menu::ICON, Some(&menu::NO_ICON.to_variant()));
                    open.append_item(&eject);
                }
                if drive.kind == DriveKind::Network {
                    open.append_item(&target(strings::DISCONNECT_NETWORK_DRIVE, "win.entry-disconnect-network", &at));
                }
                menu.append_section(None, &open);
                let tools = gio::Menu::new();
                if let Some(root) = &drive.root {
                    tools.append_item(&target(strings::OPEN_IN_TERMINAL, "win.entry-terminal", root));
                }
                if drive.device.is_some() {
                    tools.append_item(&target("Create Drive Image…", "win.entry-create-image", &at));
                    tools.append_item(&target("Clone Drive to Another Disk…", "win.entry-clone-drive", &at));
                }
                // OpenStorageSenseFromHomeAction and FormatDriveFromHomeAction, as Properties offers them
                if general_page::cleanup_offered(&drive) {
                    tools.append_item(&target(strings::CLEANUP, "win.entry-cleanup", &at));
                }
                if general_page::format_offered(&self.services, &drive) {
                    tools.append_item(&target(strings::FORMAT, "win.entry-format", &at));
                }
                menu.append_section(None, &tools);
            }
            Entry::Favorite(uri) => {
                let properties = target(strings::PROPERTIES, "win.entry-properties", uri);
                primary(&copy(uri).into_iter().chain([properties]).collect::<Vec<_>>());
                let rest = gio::Menu::new();
                rest.append_item(&target(strings::OPEN_FILE_LOCATION, "win.entry-location", uri));
                rest.append_item(&target(strings::REMOVE_FROM_FAVORITES, "win.entry-unfavorite", uri));
                menu.append_section(None, &rest);
            }
            Entry::OneDrive => {
                let actions = gio::Menu::new();
                actions.append(Some(strings::OPEN_IN_NEW_TAB), Some("win.entry-open-onedrive-tab"));
                actions.append(Some("Sync OneDrive Now"), Some("win.entry-sync-onedrive"));
                actions.append(Some("Manage OneDrive Backup…"), Some("win.entry-manage-onedrive"));
                menu.append_section(None, &actions);
            }
            Entry::CloudRoot(uri) => {
                let actions = gio::Menu::new();
                actions.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", uri));
                actions.append(Some("Cloud & Backup Settings…"), Some("win.entry-manage-onedrive"));
                menu.append_section(None, &actions);
            }
            Entry::Home | Entry::Network | Entry::RecycleBin | Entry::Section(_) => return,
        }
        self.ensure_entry_actions();
        popup(&menu, widget, Some((x, y)), Opening::AtOnce); // FastContextFlyout
    }

    fn entry_menu(&self, entry: &Entry, widget: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let target = |label: &str, action: &str, value: &str| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some(action), Some(&value.to_variant()));
            item
        };
        match entry {
            Entry::Home => return,
            Entry::OneDrive => {
                menu.append(Some(strings::OPEN_IN_NEW_TAB), Some("win.entry-open-onedrive-tab"));
                menu.append(Some("Sync OneDrive Now"), Some("win.entry-sync-onedrive"));
                menu.append(Some("Manage OneDrive Backup…"), Some("win.entry-manage-onedrive"));
            }
            Entry::CloudRoot(uri) => {
                menu.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", uri));
                menu.append(Some("Cloud & Backup Settings…"), Some("win.entry-manage-onedrive"));
            }
            Entry::Network => {
                menu.append(Some(strings::OPEN_IN_NEW_TAB), Some("win.entry-open-network-tab"));
                menu.append(Some(strings::MAP_NETWORK_DRIVE), Some("win.map-network-drive"));
                menu.append(Some("Refresh Network"), Some("win.entry-refresh-network"));
            }
            // SidebarViewModel: a section's header offers to hide it (ShowHideSection)
            Entry::Section(name) => {
                let label = strings::with_texts(strings::HIDE_SECTION, &[name]);
                menu.append_item(&target(&label, "win.entry-hide-section", name));
                if *name == strings::DRIVES {
                    menu.append(Some(strings::MAP_NETWORK_DRIVE), Some("win.map-network-drive"));
                }
            }
            // SidebarViewModel.GetLocationItemMenuItems, with PinnedFoldersManager's and DriveItem's options
            Entry::Pinned(uri) => {
                menu.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", uri));
                menu.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", uri));
                menu.append_item(&target(strings::PROPERTIES, "win.entry-properties", uri));
                menu.append_item(&target(strings::UNPIN_FROM_SIDEBAR, "win.entry-unpin", uri));
                let terminal = gio::Menu::new();
                terminal.append_item(&target(strings::OPEN_IN_TERMINAL, "win.entry-terminal", uri));
                menu.append_section(None, &terminal);
            }
            Entry::RecycleBin => {
                menu.append(Some(strings::EMPTY_RECYCLE_BIN), Some("win.empty-bin"));
                menu.append(Some(strings::RESTORE_ALL), Some("win.restore-all"));
                menu.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", TRASH_URI));
                menu.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", TRASH_URI));
                menu.append_item(&target(strings::UNPIN_FROM_SIDEBAR, "win.entry-unpin", TRASH_URI));
            }
            Entry::Favorite(uri) => {
                menu.append_item(&target(strings::OPEN_FILE_LOCATION, "win.entry-location", uri));
                menu.append_item(&target(strings::REMOVE_FROM_FAVORITES, "win.entry-unfavorite", uri));
                menu.append_item(&target(strings::PROPERTIES, "win.entry-properties", uri));
            }
            Entry::Drive(index) => {
                let drive = self.services.drives.borrow().get(*index).cloned();
                let Some(drive) = drive else { return };
                if let Some(root) = &drive.root {
                    menu.append_item(&target(strings::OPEN_IN_NEW_TAB, "win.entry-new-tab", root));
                    menu.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", root));
                }
                menu.append_item(&target(strings::PROPERTIES, "win.entry-drive-properties", &index.to_string()));
                if let Some(root) = drive.root.as_ref().filter(|r| !self.services.pins.is_pinned(r).unwrap_or(true)) {
                    menu.append_item(&target(strings::PIN_TO_SIDEBAR, "win.entry-pin", root));
                }
                // DriveItem: ShowEjectDevice = IsRemovable (DRV-01); mounted disk images (loop) are also ejectable
                let is_loop = drive.device.as_deref().is_some_and(neodesk_core::drives::is_loop_device);
                if (drive.kind == DriveKind::Removable || is_loop) && drive.can_eject {
                    menu.append_item(&target(strings::EJECT, "win.entry-eject", &index.to_string()));
                }
                if drive.kind == DriveKind::Network {
                    menu.append_item(&target(
                        strings::DISCONNECT_NETWORK_DRIVE,
                        "win.entry-disconnect-network",
                        &index.to_string(),
                    ));
                }
                if drive.device.is_some() {
                    let imaging = gio::Menu::new();
                    imaging.append_item(&target("Create Drive Image…", "win.entry-create-image", &index.to_string()));
                    imaging.append_item(&target(
                        "Clone Drive to Another Disk…",
                        "win.entry-clone-drive",
                        &index.to_string(),
                    ));
                    menu.append_section(None, &imaging);
                }
                if let Some(root) = &drive.root {
                    let terminal = gio::Menu::new();
                    terminal.append_item(&target(strings::OPEN_IN_TERMINAL, "win.entry-terminal", root));
                    menu.append_section(None, &terminal);
                }
            }
        }
        self.ensure_entry_actions();
        popup(&menu, widget, Some((x, y)), Opening::AtOnce); // FastContextFlyout
    }
}

impl crate::network::NetworkHostUi for Window {
    fn open_place(&self, place: Place, new_tab: bool) {
        sidebar::Host::open(self, place, new_tab);
    }

    fn parent_window(&self) -> gtk::Window {
        self.window.clone().upcast()
    }
}

impl Window {
    /// The drive at `index` (a menu's target) in the drive list, if it is still there.
    fn drive_at(&self, index: &str) -> Option<neodesk_explorer_core::drives::DriveInfo> {
        index.parse::<usize>().ok().and_then(|i| self.services.drives.borrow().get(i).cloned())
    }

    fn ensure_entry_actions(&self) {
        if self.actions.lookup_action("entry-new-tab").is_some() {
            return;
        }
        self.add_with_text("entry-new-tab", |w, uri| w.add_tab(Place::Folder(uri), false));
        self.add_with_text("entry-hide-section", |w, name| {
            let known = [strings::PINNED, strings::FAVORITES, strings::DRIVES].into_iter().find(|n| *n == name);
            if let Some(name) = known {
                w.services.hide_section(name);
            }
        });
        self.add_with_text("entry-new-window", |w, uri| {
            if let Some(owner) = w.owner.upgrade() {
                owner.new_window(vec![Place::Folder(uri)]);
            }
        });
        self.add_with_text("entry-pin", |w, uri| {
            if let Err(err) = w.services.pins.pin(&uri) {
                dialogs::tell(w.window.upcast_ref(), strings::PIN_TO_SIDEBAR, &err.to_string());
            }
            w.services.notify(Change::Pins);
        });
        self.add_with_text("entry-terminal", |w, uri| {
            if let Some(path) = gio::File::for_uri(&uri).path() {
                w.open_terminal_in(&path);
            }
        });
        self.add_with_text("entry-unpin", |w, uri| {
            let unpinned = if uri == TRASH_URI {
                w.services.pins.set_recycle_bin_pinned(false)
            } else {
                w.services.pins.unpin(&uri)
            };
            if let Err(err) = unpinned {
                dialogs::tell(w.window.upcast_ref(), strings::UNPIN_FROM_SIDEBAR, &err.to_string());
            }
            w.services.notify(Change::Pins);
        });
        self.add_with_text("entry-unfavorite", |w, uri| {
            if let Err(err) = w.services.pins.remove_favorite(&uri) {
                dialogs::tell(w.window.upcast_ref(), strings::REMOVE_FROM_FAVORITES, &err.to_string());
            }
            w.services.notify(Change::Pins);
        });
        self.add_with_text("entry-location", |w, uri| {
            if let (Some(tab), Some(parent)) = (w.tab(), gio::File::for_uri(&uri).parent()) {
                tab.navigate_selecting(Place::Folder(parent.uri().to_string()), vec![uri]);
            }
        });
        self.add_with_text("entry-properties", |w, uri| {
            if let Ok(item) = neodesk_explorer_core::listing::item_at(&gio::File::for_uri(&uri)) {
                properties::show_items(w.window.upcast_ref(), &w.services, &[Rc::new(item)]);
            }
        });
        // CopyItemFromHomeAction: the card's item, to be pasted
        self.add_with_text("entry-copy", |w, uri| {
            let text = gio::File::for_uri(&uri).parse_name().to_string();
            w.files_to_clipboard(&[uri], &text, false);
        });
        self.add_with_text("entry-cleanup", |w, index| {
            if let Some(drive) = w.drive_at(&index) {
                crate::cleanup_dialog::show(w.window.upcast_ref(), &w.services, &drive);
            }
        });
        self.add_with_text("entry-format", |w, index| {
            if let Some(drive) = w.drive_at(&index) {
                crate::format_dialog::show(w.window.upcast_ref(), &w.services, &drive);
            }
        });
        self.add_with_text("entry-create-image", |w, index| {
            if let Some(drive) = w.drive_at(&index) {
                crate::disk_tools::show_create_image(w.window.upcast_ref(), &w.services, &drive);
            }
        });
        self.add_with_text("entry-clone-drive", |w, index| {
            if let Some(drive) = w.drive_at(&index) {
                crate::disk_tools::show_clone_drive(w.window.upcast_ref(), &w.services, &drive);
            }
        });
        self.add_with_text("entry-drive-properties", |w, index| {
            if let Some(drive) = w.drive_at(&index) {
                properties::show_drive(w.window.upcast_ref(), &w.services, &drive);
            }
        });
        self.add_with_text("entry-eject", |w, index| w.eject_drive_at(&index));
        self.ensure_network_actions();
    }

    fn ensure_network_actions(&self) {
        self.add_action("map-network-drive", |w| {
            let weak = w.me.borrow().clone();
            crate::network::show_map_network_drive_dialog(w.window.upcast_ref(), &w.services, None, move |uri| {
                if let Some(window) = weak.upgrade() {
                    sidebar::Host::open(&*window, Place::Folder(uri), false);
                }
            });
        });
        self.add_action("entry-open-onedrive-tab", |w| sidebar::Host::open_onedrive(w.as_ref(), true));
        self.add_action("entry-sync-onedrive", |w| {
            let dirs = w.services.dirs.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(neodesk_services::onedrive::sync_now(&dirs));
            });
            let weak = w.me.borrow().clone();
            glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                let Ok(res) = rx.try_recv() else { return glib::ControlFlow::Continue };
                if let Some(window) = weak.upgrade() {
                    window.services.notify(Change::Drives);
                    if let Err(err) = res {
                        dialogs::tell(window.window.upcast_ref(), "Microsoft OneDrive", &err);
                    }
                }
                glib::ControlFlow::Break
            });
        });
        self.add_action("entry-manage-onedrive", |_w| {
            let _ = std::process::Command::new("neodesk")
                .args(["settings", "maintenance"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        });
        self.add_action("entry-open-network-tab", |w| w.add_tab(Place::Network(None), false));
        self.add_action("entry-refresh-network", |w| {
            if let Some(tab) = w.tab() {
                tab.navigate(Place::Network(None));
            }
        });
        self.add_with_text("entry-disconnect-network", |w, index| {
            let Some(drive) = w.drive_at(&index) else { return };
            let uri = drive
                .root
                .clone()
                .or_else(|| drive.id.as_ref().and_then(|id| id.as_str().strip_prefix("uri:").map(str::to_owned)));
            crate::network::disconnect_network_drive(&w.services, drive.letter, uri.as_deref(), || {});
        });
    }

    fn eject_drive_at(self: &Rc<Self>, index: &str) {
        let Some(drive) = self.drive_at(index) else { return };
        if let Some(dev) = drive.device.clone().filter(|d| neodesk_core::drives::is_loop_device(d)) {
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let res = crate::udisks::eject_loop_device(dev).await;
                let Some(window) = weak.upgrade() else { return };
                window.services.refresh_drives();
                window.services.notify(Change::Drives);
                if let Err(why) = res {
                    dialogs::tell(window.window.upcast_ref(), strings::EJECT, &why);
                }
            });
            return;
        }
        let Some(root) = drive.root else { return };
        let Ok(mount) = gio::File::for_uri(&root).find_enclosing_mount(gio::Cancellable::NONE) else { return };
        let weak = Rc::downgrade(self);
        let finish = move |result: Result<(), glib::Error>| {
            if let (Some(window), Err(err)) = (weak.upgrade(), result) {
                dialogs::tell(window.window.upcast_ref(), strings::EJECT, err.message());
            }
        };
        if mount.can_eject() {
            mount.eject_with_operation(
                gio::MountUnmountFlags::NONE,
                None::<&gio::MountOperation>,
                gio::Cancellable::NONE,
                finish,
            );
        } else {
            mount.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                None::<&gio::MountOperation>,
                gio::Cancellable::NONE,
                finish,
            );
        }
    }

    /// Mount a disk image (`.iso`, `.img`, `.udf`, `.dmg`, `.raw`) and navigate File Explorer straight into it.
    pub(crate) fn mount_and_open_image(&self, image_path: std::path::PathBuf) {
        let weak = self.me.borrow().clone();
        glib::spawn_future_local(async move {
            match crate::udisks::mount_disk_image(image_path).await {
                Ok(mount_point) => {
                    let Some(window) = weak.upgrade() else { return };
                    window.services.refresh_drives();
                    window.services.notify(Change::Drives);
                    let place = Place::path(&mount_point);
                    if let Some(tab) = window.tab() {
                        tab.navigate(place);
                    } else {
                        window.add_tab(place, true);
                    }
                    window.restore();
                }
                Err(why) => {
                    if let Some(window) = weak.upgrade() {
                        dialogs::tell(window.window.upcast_ref(), "Mount Disk Image", &why);
                    }
                }
            }
        });
    }

    fn mount_selected_image(&self) {
        let Some(tab) = self.tab() else { return };
        let Some(path) = tab
            .selected()
            .into_iter()
            .find_map(|item| Location::from_uri(&item.uri).path())
            .filter(|p| p.is_file() && neodesk_core::drives::is_mountable_disk_image(p))
        else {
            return;
        };
        self.mount_and_open_image(path);
    }

    fn write_selected_image(&self) {
        let Some(tab) = self.tab() else { return };
        let Some(path) = tab
            .selected()
            .into_iter()
            .find_map(|item| Location::from_uri(&item.uri).path())
            .filter(|p| p.is_file() && neodesk_core::drives::is_writable_disk_image(p))
        else {
            return;
        };
        crate::disk_tools::show_write_image(self.window.upcast_ref(), &self.services, path);
    }
}

/// GIO's places that are not files (`CopyItemFromHomeAction.IsNonCopyableLocation`: the Recycle Bin, Network and This
/// PC): a card of one offers no Copy.
const NOT_COPYABLE: [&str; 3] = [TRASH_URI, "network:///", "computer:///"];

/// Whether the item at `uri` can be copied to the clipboard.
fn copyable(uri: &str) -> bool {
    let file = gio::File::for_uri(uri);
    !NOT_COPYABLE.iter().any(|place| gio::File::for_uri(place).equal(&file))
}

fn is_this_app(app: &gio::AppInfo) -> bool {
    app.id().is_some_and(|id| id == "org.neodesk.FileExplorer.desktop")
}

/// The app that opens the file at `uri`, if opening it is nothing more than starting its default app.
fn app_of(uri: &str, policy: &AccountRestrictions) -> Option<gio::AppInfo> {
    let file = gio::File::for_uri(uri);
    let path = file.path().filter(|path| path.is_file())?;
    let does_more = !is_path_permitted(policy, &path)
        || neodesk_core::drives::is_mountable_disk_image(&path)
        || archive::is_archive(&path)
        || web_shortcut::is_shortcut(&path)
        || program_kind(&file).is_some();
    let app = (!does_more).then(|| file.query_default_handler(gio::Cancellable::NONE).ok()).flatten()?;
    (!is_this_app(&app)).then_some(app)
}

/// The type that `file` is opened as, by what it holds. A listing goes by the names, which is quicker but not enough
/// for all: a video and a program in TypeScript both end in `.ts`.
fn opened_as(file: &gio::File) -> Option<String> {
    let info =
        file.query_info(gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE, NOFOLLOW_NONE, gio::Cancellable::NONE).ok()?;
    info.content_type().map(|content_type| content_type.to_string())
}

fn uris_of(items: &[Rc<Item>]) -> Vec<String> {
    items.iter().map(|item| item.uri.clone()).collect()
}

/// A menu's item that opens `menu`, with the icon called `icon`.
fn submenu(label: &str, icon: &str, menu: &gio::Menu) -> gio::MenuItem {
    let item = gio::MenuItem::new_submenu(Some(label), menu);
    item.set_attribute_value(menu::ICON, Some(&icon.to_variant()));
    item
}

/// The "Open" part of an item's menu: Open, Open with (OPS-19), and the folder and search entries.
fn open_section(item: &Item, place: &Place) -> gio::Menu {
    let open = gio::Menu::new();
    open.append(Some(strings::OPEN), Some("win.open"));
    if !item.is_dir {
        let with = gio::Menu::new();
        let content_type = opened_as(&gio::File::for_uri(&item.uri)).unwrap_or_else(|| item.content_type.clone());
        for app in gio::AppInfo::recommended_for_type(&content_type) {
            if let Some(id) = app.id() {
                let entry = gio::MenuItem::new(Some(&app.display_name()), None);
                entry.set_action_and_target_value(Some("win.open-with"), Some(&id.to_variant()));
                if let Some(icon) = app.icon() {
                    entry.set_icon(&icons::of_app(&icon));
                }
                with.append_item(&entry);
            }
        }
        with.append(Some(strings::CHOOSE_ANOTHER_APP), Some("win.choose-app"));
        open.append_item(&submenu(strings::OPEN_WITH, &icons::layered("OpenWith"), &with));
    }
    if item.is_dir {
        open.append(Some(strings::OPEN_IN_NEW_TAB), Some("win.open-new-tab"));
        open.append(Some(strings::OPEN_IN_NEW_WINDOW), Some("win.open-new-window"));
    }
    if matches!(place, Place::Search { .. }) {
        open.append(Some(strings::OPEN_FILE_LOCATION), Some("win.open-location"));
    }
    open
}

/// How a file that is a program is opened.
pub(crate) enum Program {
    /// It runs: an executable (ELF, a script with its `#!`) that may be run.
    Runs,
    /// A launcher (`.desktop`): its app starts.
    Launcher,
}

/// Whether `file` is a program (`IsExecutable`, `.lnk`'s launcher counterpart), and how it opens.
///
/// Only a file someone made executable is one: its execute bit is set, on a filesystem that keeps the bit (on FAT,
/// exFAT and NTFS every file has it). Plain text never runs (GIO counts every `text/*` as possibly a script), and a
/// launcher without the bit opens as the text it is, as file managers do with a `.desktop` downloaded.
pub(crate) fn program_kind(file: &gio::File) -> Option<Program> {
    let info = file
        .query_info("standard::content-type,access::can-execute,standard::type", NOFOLLOW_NONE, gio::Cancellable::NONE)
        .ok()?;
    if info.file_type() != gio::FileType::Regular || !info.boolean("access::can-execute") {
        return None;
    }
    let folder = file.parent().and_then(|parent| parent.path())?;
    if !neodesk_explorer_core::filesystems::keeps_execute_bits(&folder) {
        return None;
    }
    let kind = info.content_type()?;
    if gio::content_type_is_a(&kind, "application/x-desktop") {
        return Some(Program::Launcher);
    }
    let runs = gio::content_type_can_be_executable(&kind) && !gio::content_type_equals(&kind, "text/plain");
    runs.then_some(Program::Runs)
}

const NOFOLLOW_NONE: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NONE;

/// Whether `item` can go to a Recycle Bin (`StorageTrashBinService.CanGoTrashBin`): GIO knows, and says it can.
fn can_go_to_bin(item: &Location) -> bool {
    item.file()
        .query_info(
            gio::FILE_ATTRIBUTE_ACCESS_CAN_TRASH,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .is_ok_and(|info| info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_TRASH))
}

/// What "Create a new item" makes.
enum Kind {
    Folder,
    File,
    Entry(new_items::NewEntry),
}

/// The XDG templates folder (`~/Templates` when the user's folders do not name one): TB-01's `ShellNew` list.
fn templates() -> Option<std::path::PathBuf> {
    glib::user_special_dir(glib::UserDirectory::Templates).or_else(|| Some(glib::home_dir().join("Templates")))
}

fn entry_key(entry: &new_items::NewEntry) -> String {
    format!("{}{}", entry.name, entry.extension)
}

/// A kind of new file's icon: its type's.
fn entry_icon(entry: &new_items::NewEntry) -> gio::Icon {
    let (kind, _) = gio::content_type_guess(Some(&format!("a{}", entry.extension)), None);
    gio::content_type_get_icon(&kind)
}

/// The "New" menu (`NewItemCommandGroup` and `GetNewItemItems`): Folder, File, then the kinds of new file.
#[must_use]
pub fn new_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let fixed = gio::Menu::new();
    fixed.append(Some(strings::FOLDER), Some("win.new-folder"));
    fixed.append(Some(strings::FILE), Some("win.new-file"));
    menu.append_section(None, &fixed);
    let kinds = gio::Menu::new();
    for entry in new_items::entries(templates().as_deref()) {
        let item = gio::MenuItem::new(Some(&entry.name), None);
        item.set_action_and_target_value(Some("win.new-entry"), Some(&entry_key(&entry).to_variant()));
        item.set_icon(&entry_icon(&entry));
        kinds.append_item(&item);
    }
    menu.append_section(None, &kinds);
    menu
}

/// Read the clipboard's text: GNOME's copied-files form ("copy" or "cut", then URIs) or a URI list (a copy).
#[must_use]
pub fn parse_clipboard(text: &str, gnome_form: bool) -> (bool, Vec<String>) {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    let cut = gnome_form && lines.next() == Some("cut");
    (cut, lines.map(str::to_owned).collect())
}

fn drive_icon(drive: &neodesk_explorer_core::drives::DriveInfo) -> gio::Icon {
    let mut names: Vec<&str> = drive.icon_names.iter().map(String::as_str).collect();
    names.push("drive-harddisk");
    gio::ThemedIcon::from_names(&names).upcast()
}

/// The Hyprland address of this process's window titled `title`.
fn own_address(title: &str) -> Option<String> {
    // Hyprland's list of windows: this process's window with this title (the most recently focused if several).
    let text = neodesk_core::compositor::hyprland::run_hyprctl(&["-j".to_owned(), "clients".to_owned()]).ok()?;
    let clients: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = u64::from(std::process::id());
    clients
        .as_array()?
        .iter()
        .filter(|c| c["pid"].as_u64() == Some(pid) && c["title"].as_str() == Some(title))
        .min_by_key(|c| c["focusHistoryID"].as_i64().unwrap_or(i64::MAX))
        .and_then(|c| c["address"].as_str().map(str::to_owned))
}

/// Show `menu` from `widget`, at a point of it (or below it), opening as its `MenuFlyout` in Files does.
fn popup(menu: &gio::Menu, widget: &gtk::Widget, at: Option<(f64, f64)>, opening: Opening) {
    menu::popup(menu, menu_keys, widget, at, opening);
}

/// The keys of window action `action` (with `target`), as a menu shows them ("Ctrl+C").
#[must_use]
pub fn menu_keys(action: &str, target: Option<&glib::Variant>) -> Option<String> {
    let name = action.strip_prefix("win.")?;
    let wanted = match target.and_then(|t| t.str().map(str::to_owned)) {
        Some(value) => format!("{name}::{value}"),
        None => name.to_owned(),
    };
    let (keys, _) = KEYS.iter().chain(TAB_SWITCH_KEYS).find(|(_, a)| *a == wanted)?;
    let (key, modifiers) = gtk::accelerator_parse(*keys)?;
    Some(keys_label(key, modifiers))
}

/// `key` with `modifiers` as Files' `HotKey` says it: "Ctrl+Shift+C", "Alt+Enter".
fn keys_label(key: gdk::Key, modifiers: gdk::ModifierType) -> String {
    let mut parts: Vec<String> = [
        (gdk::ModifierType::ALT_MASK, strings::KEY_ALT),
        (gdk::ModifierType::CONTROL_MASK, strings::KEY_CTRL),
        (gdk::ModifierType::SHIFT_MASK, strings::KEY_SHIFT),
    ]
    .into_iter()
    .filter(|(mask, _)| modifiers.contains(*mask))
    .map(|(_, name)| name.to_owned())
    .collect();
    let digit = DIGIT_KEYS.iter().find(|(shifted, _)| *shifted == key).map(|(_, digit)| (*digit).to_owned());
    parts.push(match key {
        gdk::Key::Return | gdk::Key::KP_Enter => strings::KEY_ENTER.to_owned(),
        gdk::Key::Delete => strings::KEY_DELETE.to_owned(),
        gdk::Key::BackSpace => strings::KEY_BACK.to_owned(),
        gdk::Key::space => strings::KEY_SPACE.to_owned(),
        gdk::Key::Escape => strings::KEY_ESCAPE.to_owned(),
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab => strings::KEY_TAB.to_owned(),
        gdk::Key::Insert => strings::KEY_INSERT.to_owned(),
        gdk::Key::Left => strings::KEY_LEFT.to_owned(),
        gdk::Key::Right => strings::KEY_RIGHT.to_owned(),
        gdk::Key::Down => strings::KEY_DOWN.to_owned(),
        gdk::Key::Up => strings::KEY_UP.to_owned(),
        gdk::Key::Home => strings::KEY_HOME.to_owned(),
        gdk::Key::End => strings::KEY_END.to_owned(),
        gdk::Key::Page_Down => strings::KEY_PAGE_DOWN.to_owned(),
        gdk::Key::Page_Up => strings::KEY_PAGE_UP.to_owned(),
        // a key of a character is said as it (Files' `GetKeyCharacter`), a function key by its name
        _ => digit
            .or_else(|| key.to_upper().to_unicode().map(String::from))
            .or_else(|| key.name().map(|n| n.to_string()))
            .unwrap_or_default(),
    });
    parts.join("+")
}

/// The digit keys with Shift, as a US keyboard reports them.
const DIGIT_KEYS: [(gdk::Key, &str); 2] = [(gdk::Key::exclam, "1"), (gdk::Key::dollar, "4")];

// ── Settings (SET-00, KEY-34, SB-15) ─────────────────────────────────────────────────────────────────────────────

impl Window {
    fn install_settings_actions(&self) {
        // OpenSettingsAction: Settings in a new tab
        self.add_action("settings", |w| w.add_tab(Place::Settings, true));
        // OpenSettingsFileAction: the settings file in its app (here NeoDesk's config, whose [explorer] they are)
        self.add_action("settings-file", |w| {
            let file = gio::File::for_path(w.services.dirs.config_file());
            w.open_file(&file.uri());
        });
        // GeneralViewModel.AddPageCommand: Home, or a folder chosen
        self.add_with_text("settings-add-page", |w, page| w.add_startup_page(page));
        self.add_action("settings-browse-page", |w| {
            let dialog = gtk::FileDialog::builder().modal(true).build();
            let weak = Rc::downgrade(w);
            dialog.select_folder(Some(&w.window), gio::Cancellable::NONE, move |chosen| {
                if let (Some(window), Ok(folder)) = (weak.upgrade(), chosen)
                    && let Some(path) = folder.path()
                {
                    window.add_startup_page(path.to_string_lossy().into_owned());
                }
            });
        });
    }

    /// Its tabs' places and the one shown (what the session keeps).
    #[must_use]
    pub fn places(&self) -> (Vec<Place>, usize) {
        let places: Vec<Place> = self.tabs.borrow().iter().map(|open| open.tab.place()).collect();
        if places.is_empty() {
            // the window closes as its last tab does: that tab is the session, as Files closes it with the window
            let last = self.closed.borrow().last().and_then(|entry| entry.last().cloned());
            return (last.into_iter().collect(), 0);
        }
        (places, self.current.get())
    }

    /// Keep the last session's tabs to reopen (Ctrl+Shift+T) as one entry (`BaseTabBar.PushRecentTab`).
    pub fn keep_closed(&self, places: Vec<Place>) {
        if !places.is_empty() {
            self.closed.borrow_mut().push(places);
        }
    }

    /// Show the tab at `index`, if there is one.
    pub fn select(&self, index: usize) {
        if index < self.tabs.borrow().len() {
            self.select_tab(index);
        }
    }

    fn add_startup_page(&self, page: String) {
        let mut pages = self.services.options().startup_pages.clone();
        pages.push(page);
        self.services.set_option("startup_pages", &neodesk_core::config::Value::List(pages));
    }

    /// A setting changed: every tab, Home and the status bar follow it, and the backdrop (SET-APP-02).
    fn options_changed(&self) {
        if let Some(me) = self.me() {
            for open in self.tabs.borrow().iter() {
                open.tab.options_changed();
                open.home.rebuild(&self.services, &me);
            }
            if let Some(pane) = self.secondary.borrow().as_ref() {
                pane.tab.options_changed();
                pane.home.rebuild(&self.services, &me);
            }
        }
        self.mica.options_changed();
        self.center.options_changed();
        let options = self.services.options().clone();
        for (name, shown) in [
            ("show-quick-access-widget", options.show_quick_access_widget),
            ("show-drives-widget", options.show_drives_widget),
            ("show-favorites-widget", options.show_favorites_widget),
            ("show-file-extensions", options.show_file_extensions),
            ("show-pinned-section", options.show_pinned_section),
            ("show-favorites-section", options.show_favorites_section),
            ("show-drives-section", options.show_drives_section),
        ] {
            if let Some(action) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                action.set_state(&shown.to_variant());
            }
        }
        self.selection_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_said_as_files_says_them() {
        use gdk::ModifierType as M;
        for (key, modifiers, label) in [
            (gdk::Key::c, M::CONTROL_MASK | M::SHIFT_MASK, "Ctrl+Shift+C"),
            (gdk::Key::Return, M::ALT_MASK, "Alt+Enter"),
            (gdk::Key::Delete, M::SHIFT_MASK, "Shift+Del"),
            (gdk::Key::t, M::CONTROL_MASK | M::ALT_MASK, "Alt+Ctrl+T"),
            (gdk::Key::exclam, M::CONTROL_MASK | M::SHIFT_MASK, "Ctrl+Shift+1"),
            (gdk::Key::F2, M::empty(), "F2"),
            (gdk::Key::grave, M::CONTROL_MASK, "Ctrl+`"),
            (gdk::Key::comma, M::CONTROL_MASK, "Ctrl+,"),
            (gdk::Key::plus, M::CONTROL_MASK, "Ctrl++"),
            (gdk::Key::Page_Up, M::CONTROL_MASK, "Ctrl+PageUp"),
            (gdk::Key::ISO_Left_Tab, M::CONTROL_MASK | M::SHIFT_MASK, "Ctrl+Shift+Tab"),
            (gdk::Key::Left, M::ALT_MASK, "Alt+Left"),
        ] {
            assert_eq!(keys_label(key, modifiers), label);
        }
    }

    #[test]
    fn the_clipboard_is_read_in_both_forms() {
        assert_eq!(
            parse_clipboard("cut\nfile:///a\nfile:///b\n", true),
            (true, vec!["file:///a".to_owned(), "file:///b".to_owned()])
        );
        assert_eq!(parse_clipboard("copy\nfile:///a", true), (false, vec!["file:///a".to_owned()]));
        assert_eq!(parse_clipboard("# comment\r\nfile:///a\r\n", false), (false, vec!["file:///a".to_owned()]));
    }

    #[test]
    fn no_key_is_bound_twice() {
        // the keys themselves are pressed in tests/ui/test_explorer.py (GTK cannot read a key without a display)
        let mut keys: Vec<&str> = KEYS.iter().chain(TAB_SWITCH_KEYS).map(|(k, _)| *k).collect();
        keys.sort_unstable();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "a key bound to two commands");
    }
}
