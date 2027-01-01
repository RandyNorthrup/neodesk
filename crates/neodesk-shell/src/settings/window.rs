// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Settings overlay: a sidebar of pages and the selected page, as a centred glass sheet
//! (`neodesk.settings.window`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;

use super::page::{self, Page};
use super::search::{self, RowTarget, SearchResult};
use super::view::{Command, Effect, QuestionId, QuestionView, SearchItem};
use super::{PAGES, PageInfo};
use crate::ui::{a11y, overlay::Overlay, prompt};

/// The sheet's size.
pub const WIDTH_PX: i32 = 1040;
/// The sheet's height.
pub const HEIGHT_PX: i32 = 680;
/// The sidebar's width.
pub const SIDEBAR_PX: i32 = 244;
/// The sidebar and the content pane stand apart cleanly.
pub const COLUMN_GAP_PX: i32 = 0;
/// Settings' own styles, over the desktop's stylesheet.
pub const CSS: &str = "
.settings-sheet-root { padding: 0; }
.settings-sidebar-pane {
  padding: 0;
  border-right: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(0, 0, 0, 0.16);
}
.settings-sidebar-header {
  padding: 16px 14px 12px 16px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.08);
  background: rgba(255, 255, 255, 0.015);
}
.settings-sidebar-scroll {
  padding: 0;
  margin: 4px 0 12px 0;
}
.settings-sidebar-list { padding: 4px 10px 10px 12px; }
.settings-page-scroll { margin-bottom: 10px; }
.settings-sheet-root scrolledwindow > scrollbar.vertical {
  margin: 6px 3px 8px 0;
  background: transparent;
}
.settings-sheet-root scrolledwindow > scrollbar.vertical slider {
  min-width: 5px;
  min-height: 28px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.20);
}
.settings-sheet-root scrolledwindow > scrollbar.vertical slider:hover {
  background: rgba(255, 255, 255, 0.36);
}
.settings-content-pane { padding: 0; }
.settings-page-header {
  min-height: 56px;
  padding: 12px 18px 12px 24px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(255, 255, 255, 0.025);
}
.settings-page-title {
  font-size: 14pt;
  font-weight: 700;
}
.settings-header-pill {
  padding: 2px 9px;
  border-radius: 999px;
  font-size: 7.5pt;
  font-weight: 600;
  letter-spacing: 0.4px;
  background: rgba(255, 255, 255, 0.07);
  border: 1px solid rgba(255, 255, 255, 0.10);
  opacity: 0.78;
}
.settings-pinned-zone {
  padding: 14px 24px 14px 24px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(0, 0, 0, 0.10);
}
.settings-scroll-body {
  padding: 16px 24px 24px 24px;
}
.settings-search {
  border-radius: 10px;
  min-height: 32px;
  padding: 2px 10px;
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid rgba(255, 255, 255, 0.09);
}
.settings-search:focus-within {
  border-color: rgba(255, 255, 255, 0.28);
  background: rgba(255, 255, 255, 0.09);
}
.settings-sidebar { background: transparent; }
.settings-sidebar row {
  border-radius: 10px;
  padding: 6px 10px;
  margin: 1px 0;
  transition: background 120ms ease;
}
.settings-sidebar row:hover { background: rgba(255, 255, 255, 0.07); }
.settings-sidebar row:selected {
  background: rgba(255, 255, 255, 0.15);
  font-weight: 600;
}
.settings-sidebar row:focus-visible {
  outline: 1.5px solid rgba(255, 255, 255, 0.34);
  outline-offset: -1px;
}
.settings-group-header {
  font-size: 7.5pt;
  font-weight: 700;
  letter-spacing: 1.1px;
  opacity: 0.52;
  padding: 12px 10px 4px 10px;
}
.settings-header-close {
  min-width: 30px;
  min-height: 30px;
  padding: 4px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.07);
  border: 1px solid rgba(255, 255, 255, 0.10);
}
.settings-header-close:hover { background: rgba(255, 255, 255, 0.16); }
.settings-section {
  font-size: 8pt;
  font-weight: 700;
  letter-spacing: 1.1px;
  margin-left: 4px;
  margin-bottom: 6px;
}
.settings-section-card {
  border-radius: 14px;
  background: rgba(255, 255, 255, 0.04);
  border: 1px solid rgba(255, 255, 255, 0.09);
}
.settings-row {
  padding: 12px 16px;
  background: transparent;
  transition: background 120ms ease;
}
.settings-row:hover {
  background: rgba(255, 255, 255, 0.035);
}
.settings-row-highlight {
  background: rgba(255, 255, 255, 0.14);
  border-radius: 10px;
  box-shadow: inset 3px 0 0 var(--neodesk-accent);
}
.settings-search-result-title {
  font-size: 9.5pt;
  font-weight: 600;
}
.settings-search-result-subtitle {
  font-size: 8pt;
  opacity: 0.68;
}
.settings-row-wide { padding: 14px 16px; }
.settings-row-sep {
  min-height: 1px;
  background: rgba(255, 255, 255, 0.07);
  margin: 0 16px;
}
.settings-pinned-row {
  padding: 10px 14px;
  border-radius: 12px;
  background: rgba(255, 255, 255, 0.045);
  border: 1px solid rgba(255, 255, 255, 0.09);
}
.settings-advanced-card {
  border-radius: 14px;
  background: rgba(255, 255, 255, 0.025);
  border: 1px solid rgba(255, 255, 255, 0.08);
  padding: 10px 14px;
}
.settings-detail { font-size: 9pt; opacity: 0.72; }
.settings-info-value { font-size: 9.5pt; opacity: 0.88; }
.settings-dropdown > button {
  min-width: 164px;
  min-height: 34px;
  padding: 4px 12px;
  border-radius: 9px;
  background: rgba(255, 255, 255, 0.07);
  border: 1px solid rgba(255, 255, 255, 0.12);
}
.settings-dropdown > button:hover {
  background: rgba(255, 255, 255, 0.12);
  border-color: rgba(255, 255, 255, 0.22);
}
.settings-compact .settings-dropdown > button {
  min-width: 0;
}
.settings-message {
  padding: 10px 16px;
  border-radius: 12px;
  background: rgba(24, 20, 24, 0.94);
  border: 1px solid rgba(255, 255, 255, 0.22);
  box-shadow: 0 6px 20px rgba(0, 0, 0, 0.42);
}
.settings-message-error {
  background: rgba(58, 22, 28, 0.95);
  border: 1px solid rgba(232, 115, 124, 0.60);
}
.settings-danger { background: #e8737c; color: var(--neodesk-bg); font-weight: 600; }
.settings-compact { padding: 10px; }
.settings-compact .settings-pinned-zone { padding: 10px; }
.settings-compact .settings-scroll-body { padding: 10px 10px 14px 10px; }
.settings-compact .settings-row { padding: 10px 12px; }
.settings-compact .settings-row-wide { padding: 10px; }
.settings-arrangement-canvas { border-radius: 14px; }
.wallpaper-hero {
  border-radius: 14px;
  border: 1px solid rgba(255, 255, 255, 0.14);
}
.wallpaper-hero-caption {
  padding: 22px 16px 12px 16px;
  background: linear-gradient(to top, rgba(0, 0, 0, 0.78), rgba(0, 0, 0, 0.0));
}
.wallpaper-hero-title { font-size: 11.5pt; font-weight: 700; }
.wallpaper-live-badge {
  padding: 3px 9px;
  border-radius: 999px;
  font-size: 8pt;
  font-weight: 700;
  letter-spacing: 0.8px;
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
}
.wallpaper-actions flowboxchild {
  padding: 0;
  margin: 0;
}
.wallpaper-browse-btn {
  border-radius: 9px;
  padding: 6px 12px;
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.12);
}
.wallpaper-browse-btn:hover { background: rgba(255, 255, 255, 0.15); }
.wallpaper-card {
  padding: 8px;
  border-radius: 12px;
  background: rgba(255, 255, 255, 0.04);
  border: 1.5px solid rgba(255, 255, 255, 0.09);
  transition: background 120ms ease, border-color 120ms ease;
}
.wallpaper-card:hover {
  background: rgba(255, 255, 255, 0.09);
  border-color: rgba(255, 255, 255, 0.24);
}
.wallpaper-card-selected {
  background: rgba(255, 255, 255, 0.11);
  border: 2px solid var(--neodesk-accent);
}
.wallpaper-thumb-wrap {
  border-radius: 8px;
  background: var(--neodesk-bg);
}
.wallpaper-card-title { font-size: 9.5pt; font-weight: 600; }
.wallpaper-selected-check {
  padding: 4px;
  border-radius: 999px;
  background: var(--neodesk-hi);
  color: var(--neodesk-bg);
}
";

/// What the window does with what Settings' thread saved or chose (the running surfaces follow).
pub struct Hooks {
    /// The config was saved by Settings.
    pub config_saved: Box<dyn Fn(neodesk_core::config::Config)>,
    /// A theme or glass look was chosen.
    pub restyle: Box<dyn Fn(neodesk_core::theme::model::Theme, neodesk_core::config::AppearanceConfig)>,
}

/// Seconds after closing Settings before built page subtrees are evicted to reclaim resident RSS.
const IDLE_RECLAIM_S: u64 = 60;
/// Hardware-adaptive pages (`H238`) whose visible sections dynamically track connected devices/monitors.
const HARDWARE_ADAPTIVE_PAGES: &[&str] = &["keyboard", "power", "lock", "display"];

struct Inner {
    surface: Overlay,
    search: gtk::SearchEntry,
    sidebar_stack: gtk::Stack,
    list: gtk::ListBox,
    results_list: gtk::ListBox,
    empty_search: gtk::Label,
    search_index: RefCell<Vec<SearchItem>>,
    search_results: RefCell<Vec<SearchResult>>,
    index_requested: Cell<bool>,
    header_icon: gtk::Image,
    header_title: gtk::Label,
    header_group: gtk::Label,
    compact_dropdown: gtk::DropDown,
    suppress_dropdown: Cell<bool>,
    stack: gtk::Stack,
    pages: RefCell<HashMap<String, Page>>,
    last_page: RefCell<String>,
    reclaim_timer: RefCell<Option<glib::SourceId>>,
    send: page::Send,
    prompt: prompt::Prompt,
    questions: RefCell<HashMap<QuestionId, Rc<prompt::Question>>>,
    hooks: Hooks,
    /// A page has been shown (the first one appears without the stack's fade).
    shown_once: Cell<bool>,
    /// A page asked for before it was built: shown once its first reading is in.
    pending: RefCell<Option<Pending>>,
    /// The window has been realized ahead of the first opening (see [`Settings::realize_later`]).
    realized: Cell<bool>,
    /// The other pages are being built, one at a time in idle moments, since Settings was first opened.
    preparing: Cell<bool>,
    compact: Cell<bool>,
    _css: gtk::CssProvider,
}

/// Told once the page asked for is on screen (to time the opening from its key to that frame).
pub type OnShown = Box<dyn FnOnce()>;

/// A page asked for before it was built.
struct Pending {
    page: String,
    /// Open Settings when it is ready (an opening), or only switch to it.
    present: bool,
    focus_row: Option<RowTarget>,
    on_shown: Option<OnShown>,
}

/// The overlay; [`Settings::toggle`] opens or closes it on a page.
#[derive(Clone)]
pub struct Settings {
    inner: Rc<Inner>,
}

fn compact_dropdown_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let lbl =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).width_chars(1).build();
            item.set_child(Some(&lbl));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(lbl), Some(option)) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>())
        {
            lbl.set_label(&option.string());
        }
    });
    factory
}

fn build_compact_bar() -> (gtk::Box, gtk::DropDown, gtk::Button) {
    let compact_bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).visible(false).build();
    let page_titles: Vec<&str> = PAGES.iter().map(|p| p.title).collect();
    let compact_dropdown = gtk::DropDown::new(Some(gtk::StringList::new(&page_titles)), gtk::Expression::NONE);
    compact_dropdown.add_css_class("settings-dropdown");
    compact_dropdown.set_list_factory(compact_dropdown.factory().as_ref());
    compact_dropdown.set_factory(Some(&compact_dropdown_factory()));
    compact_dropdown.set_hexpand(true);
    a11y::name(&compact_dropdown, "Settings pages", None);
    let compact_close = gtk::Button::builder().icon_name("window-close-symbolic").valign(gtk::Align::Center).build();
    compact_close.add_css_class("settings-header-close");
    a11y::name(&compact_close, "Close Settings", None);
    compact_bar.append(&compact_dropdown);
    compact_bar.append(&compact_close);
    (compact_bar, compact_dropdown, compact_close)
}

fn wire_settings_responsive(
    surface: &Overlay,
    sheet: &gtk::Box,
    sidebar: &gtk::Box,
    compact_bar: &gtk::Box,
    page_header: &gtk::Box,
    close: &gtk::Button,
    settings: &Settings,
) {
    let sheet_ref = sheet.clone();
    let sidebar_ref = sidebar.clone();
    let compact_ref = compact_bar.clone();
    let page_header_ref = page_header.clone();
    let close_ref = close.clone();
    let weak = Rc::downgrade(&settings.inner);
    surface.connect_viewport_resize(move |w, h| {
        let (sw, sh) = neodesk_core::responsive::overlay_sheet_size(w, h, WIDTH_PX, HEIGHT_PX, 320, 320);
        let portrait = neodesk_core::responsive::Orientation::for_size(w, h)
            == neodesk_core::responsive::Orientation::Portrait
            || neodesk_core::responsive::Orientation::for_size(sw, sh)
                == neodesk_core::responsive::Orientation::Portrait;
        let compact = sw < 720 || sh < 480 || (portrait && sw < 960);
        sheet_ref.set_size_request(sw, sh);
        if let Some(inner) = weak.upgrade() {
            inner.compact.set(compact);
            for page in inner.pages.borrow().values() {
                page.set_compact(compact);
            }
        }
        if compact {
            sheet_ref.set_orientation(gtk::Orientation::Vertical);
            sheet_ref.set_spacing(10);
            sheet_ref.add_css_class("settings-compact");
            sidebar_ref.set_visible(false);
            page_header_ref.set_visible(false);
            close_ref.set_visible(false);
            compact_ref.set_visible(true);
        } else {
            sheet_ref.set_orientation(gtk::Orientation::Horizontal);
            sheet_ref.set_spacing(COLUMN_GAP_PX);
            sheet_ref.remove_css_class("settings-compact");
            sidebar_ref.set_width_request(SIDEBAR_PX);
            sidebar_ref.set_visible(true);
            page_header_ref.set_visible(true);
            close_ref.set_visible(true);
            compact_ref.set_visible(false);
        }
    });
}

/// The reply to a request for a page that does not exist (`neodesk.settings.window.Settings.page`'s message).
#[must_use]
pub fn unknown_page(page_id: &str) -> String {
    let ids: Vec<&str> = PAGES.iter().map(|p| p.id).collect();
    format!("no Settings page {} (pages: {})", neodesk_core::pyrepr::string(page_id), ids.join(", "))
}

impl Settings {
    /// Build the overlay with the sidebar of [`PAGES`]; pages are built when first shown (or prepared).
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(send: page::Send, prompt: prompt::Prompt, hooks: Hooks) -> Self {
        let surface = Overlay::new("neodesk-settings", "Settings", true);
        let css = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let sheet = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_GAP_PX);
        sheet.add_css_class("neodesk-glass");
        sheet.add_css_class("neodesk-sheet");
        sheet.add_css_class("settings-sheet-root");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.set_size_request(WIDTH_PX, HEIGHT_PX);
        let sidebar =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).width_request(SIDEBAR_PX).build();
        sidebar.add_css_class("settings-sidebar-pane");
        let sidebar_header = gtk::Box::new(gtk::Orientation::Vertical, 10);
        sidebar_header.add_css_class("settings-sidebar-header");
        let title = gtk::Label::builder().label("Settings").xalign(0.0).build();
        title.add_css_class("heading");
        sidebar_header.append(&title);
        let search = gtk::SearchEntry::builder().placeholder_text("Search settings…").build();
        search.add_css_class("settings-search");
        a11y::name(&search, "Search settings", None);
        surface.bind_search(&search);
        sidebar_header.append(&search);
        sidebar.append(&sidebar_header);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
        list.add_css_class("settings-sidebar");
        list.add_css_class("settings-sidebar-list");
        a11y::name(&list, "Settings pages", None);
        for info in PAGES {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let icon = gtk::Image::from_icon_name(info.icon);
            icon.set_pixel_size(16);
            row.append(&icon);
            row.append(&gtk::Label::builder().label(info.title).xalign(0.0).build());
            let list_row = gtk::ListBoxRow::new();
            list_row.set_child(Some(&row));
            a11y::name(&list_row, info.title, None);
            list.append(&list_row);
        }
        list.set_header_func(|row, before| {
            let idx = usize::try_from(row.index()).ok();
            let prev = before.and_then(|b| usize::try_from(b.index()).ok());
            let show_header = match (idx.and_then(|i| PAGES.get(i)), prev.and_then(|i| PAGES.get(i))) {
                (Some(cur), Some(p)) => cur.group != p.group,
                (Some(_), None) => true,
                _ => false,
            };
            if show_header && let Some(info) = idx.and_then(|i| PAGES.get(i)) {
                let lbl = gtk::Label::builder().label(info.group.to_uppercase()).xalign(0.0).build();
                lbl.add_css_class("settings-group-header");
                row.set_header(Some(&lbl));
            } else {
                row.set_header(None::<&gtk::Widget>);
            }
        });
        let results_list =
            gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).activate_on_single_click(true).build();
        results_list.add_css_class("settings-sidebar");
        results_list.add_css_class("settings-sidebar-list");
        a11y::name(&results_list, "Search results", None);
        let empty_search = gtk::Label::builder()
            .label("No matching settings")
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_start(12)
            .margin_end(12)
            .margin_top(24)
            .margin_bottom(24)
            .build();
        empty_search.add_css_class("dim-label");
        results_list.set_placeholder(Some(&empty_search));

        let sidebar_stack = gtk::Stack::builder()
            .hhomogeneous(false)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::None)
            .build();
        sidebar_stack.add_named(&list, Some("pages"));
        sidebar_stack.add_named(&results_list, Some("results"));
        sidebar_stack.set_visible_child_name("pages");

        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .child(&sidebar_stack)
            .vexpand(true)
            .propagate_natural_height(false)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        sidebar_scroll.set_overflow(gtk::Overflow::Hidden);
        sidebar_scroll.add_css_class("settings-sidebar-scroll");
        list.set_adjustment(Some(&sidebar_scroll.vadjustment()));
        results_list.set_adjustment(Some(&sidebar_scroll.vadjustment()));
        sidebar.append(&sidebar_scroll);
        let (compact_bar, compact_dropdown, compact_close) = build_compact_bar();
        sheet.append(&compact_bar);
        sheet.append(&sidebar);

        // Right pane: pinned top page header bar (icon + title + category pill + [×] close) above the
        // page stack; each Page manages its own pinned top surface and independently scrolling sections.
        let content_pane =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).hexpand(true).vexpand(true).build();
        content_pane.add_css_class("settings-content-pane");

        let page_header =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).hexpand(true).build();
        page_header.add_css_class("settings-page-header");
        let header_icon = gtk::Image::from_icon_name(PAGES[0].icon);
        header_icon.set_pixel_size(16);
        let header_title = gtk::Label::builder().label(PAGES[0].title).xalign(0.0).build();
        header_title.add_css_class("settings-page-title");
        let header_group = gtk::Label::builder().label(PAGES[0].group).valign(gtk::Align::Center).build();
        header_group.add_css_class("settings-header-pill");
        let header_spacer = gtk::Box::builder().hexpand(true).build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .build();
        close.add_css_class("settings-header-close");
        a11y::name(&close, "Close Settings", None);
        page_header.append(&header_icon);
        page_header.append(&header_title);
        page_header.append(&header_group);
        page_header.append(&header_spacer);
        page_header.append(&close);
        content_pane.append(&page_header);

        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::None)
            .build();
        content_pane.append(&stack);
        sheet.append(&content_pane);
        // Tab / Shift+Tab from the sidebar list jump directly into the active page (or Search) without
        // stepping row-by-row through other sidebar pages (Up/Down/Home/End switch pages instead).
        let sidebar_keys = gtk::EventControllerKey::new();
        sidebar_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let content_for_tab = content_pane.clone();
        let search_for_tab = search.clone();
        sidebar_keys.connect_key_pressed(move |_, key, _, state| {
            let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
                search_for_tab.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::Tab {
                content_for_tab.child_focus(gtk::DirectionType::TabForward);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        list.add_controller(sidebar_keys);
        let results_keys = gtk::EventControllerKey::new();
        results_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let content_for_results_tab = content_pane.clone();
        let search_for_results_tab = search.clone();
        results_keys.connect_key_pressed(move |_, key, _, state| {
            let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            if key == gtk::gdk::Key::ISO_Left_Tab || (key == gtk::gdk::Key::Tab && shift) {
                search_for_results_tab.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::Tab {
                content_for_results_tab.child_focus(gtk::DirectionType::TabForward);
                return glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::Escape {
                search_for_results_tab.set_text("");
                search_for_results_tab.grab_focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        results_list.add_controller(results_keys);
        surface.set_child(&sheet);
        let settings = Self {
            inner: Rc::new(Inner {
                surface: surface.clone(),
                search: search.clone(),
                sidebar_stack,
                list,
                results_list,
                empty_search,
                search_index: RefCell::new(Vec::new()),
                search_results: RefCell::new(Vec::new()),
                index_requested: Cell::new(false),
                header_icon,
                header_title,
                header_group,
                compact_dropdown: compact_dropdown.clone(),
                suppress_dropdown: Cell::new(false),
                stack,
                pages: RefCell::new(HashMap::new()),
                last_page: RefCell::new(PAGES[0].id.to_owned()),
                reclaim_timer: RefCell::new(None),
                send,
                prompt,
                questions: RefCell::new(HashMap::new()),
                hooks,
                shown_once: Cell::new(false),
                pending: RefCell::new(None),
                realized: Cell::new(false),
                preparing: Cell::new(false),
                compact: Cell::new(false),
                _css: css,
            }),
        };
        wire_settings_responsive(&surface, &sheet, &sidebar, &compact_bar, &page_header, &close, &settings);
        settings.wire_chrome(&close, &compact_close, &compact_dropdown);
        settings
    }

    fn wire_chrome(&self, close: &gtk::Button, compact_close: &gtk::Button, compact_dropdown: &gtk::DropDown) {
        for btn in [close, compact_close] {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.surface.close();
                }
            });
        }
        let weak = Rc::downgrade(&self.inner);
        compact_dropdown.connect_selected_notify(move |dd| {
            if let Some(inner) = weak.upgrade()
                && !inner.suppress_dropdown.get()
                && let Ok(idx) = usize::try_from(dd.selected())
                && let Some(info) = PAGES.get(idx)
            {
                Self { inner }.show_page(info.id);
            }
        });
        let weak = Rc::downgrade(&self.inner);
        self.inner.surface.set_on_closed(move || {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.closed();
            }
        });
        let weak = Rc::downgrade(&self.inner);
        self.inner.list.connect_row_selected(move |_, row| {
            if let (Some(inner), Some(row)) = (weak.upgrade(), row) {
                Self { inner }.selected(row);
            }
        });
        let weak = Rc::downgrade(&self.inner);
        self.inner.search.connect_search_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.refresh_search_results();
            }
        });
        let weak = Rc::downgrade(&self.inner);
        self.inner.search.connect_activate(move |_| {
            if let Some(inner) = weak.upgrade() {
                let win = Self { inner };
                // Flush GTK SearchEntry's 150 ms debounce before activating the top hit.
                win.refresh_search_results();
                if let Some(first) = win.inner.results_list.row_at_index(0) {
                    win.activate_search_result(&first);
                }
            }
        });
        let search_keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&self.inner);
        search_keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Down
                && let Some(inner) = weak.upgrade()
                && inner.sidebar_stack.visible_child_name().as_deref() == Some("results")
                && let Some(first) = inner.results_list.row_at_index(0)
            {
                inner.results_list.select_row(Some(&first));
                first.grab_focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.inner.search.add_controller(search_keys);
        let weak = Rc::downgrade(&self.inner);
        self.inner.results_list.connect_row_activated(move |_, row| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.activate_search_result(row);
            }
        });
    }

    fn ensure_search_index(&self) {
        if !self.inner.index_requested.replace(true) {
            (self.inner.send)(Command::Index);
        }
    }

    fn clear_search_results_list(&self) {
        // Remove only ListBoxRow items so GTK's placeholder widget (`empty_search`) stays attached.
        while let Some(row) = self.inner.results_list.row_at_index(0) {
            self.inner.results_list.remove(&row);
        }
    }

    fn refresh_search_results(&self) {
        let raw = self.inner.search.text();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.inner.empty_search.set_label("No matching settings");
            self.inner.search_results.borrow_mut().clear();
            self.clear_search_results_list();
            self.inner.sidebar_stack.set_visible_child_name("pages");
            return;
        }
        self.ensure_search_index();
        self.inner.empty_search.set_label(&format!("No results for \u{201c}{trimmed}\u{201d}"));
        let results = {
            let index = self.inner.search_index.borrow();
            search::search(trimmed, &index, &PAGES)
        };
        if self.inner.sidebar_stack.visible_child_name().as_deref() == Some("results")
            && *self.inner.search_results.borrow() == results
        {
            return;
        }
        let selected_idx = self.inner.results_list.selected_row().and_then(|r| usize::try_from(r.index()).ok());
        let had_focus = GtkWindowExt::focus(self.inner.surface.window()).is_some_and(|w| {
            w == *self.inner.results_list.upcast_ref::<gtk::Widget>() || w.is_ancestor(&self.inner.results_list)
        });
        let next_selected =
            preserve_selection_index(&self.inner.search_results.borrow(), selected_idx, &results, had_focus);
        self.clear_search_results_list();
        for result in &results {
            self.inner.results_list.append(&search_result_row(result));
        }
        *self.inner.search_results.borrow_mut() = results;
        self.inner.sidebar_stack.set_visible_child_name("results");
        if let Some(row) =
            next_selected.and_then(|idx| i32::try_from(idx).ok()).and_then(|i| self.inner.results_list.row_at_index(i))
        {
            self.inner.results_list.select_row(Some(&row));
            if had_focus {
                row.grab_focus();
            }
        } else if had_focus {
            self.inner.search.grab_focus();
        }
    }

    fn activate_search_result(&self, row: &gtk::ListBoxRow) {
        let result = usize::try_from(row.index()).ok().and_then(|i| self.inner.search_results.borrow().get(i).cloned());
        let Some(result) = result else { return };
        match result {
            SearchResult::Page(info) => self.show_page(info.id),
            SearchResult::Setting(item) => self.show_page_and_focus(
                &item.page_id,
                RowTarget { section: item.section, label: item.label, advanced: item.advanced },
            ),
        }
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Whether Settings is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.surface.is_open()
    }

    /// The id of the page on show (remembered across idle memory reclamation).
    #[must_use]
    pub fn current(&self) -> String {
        self.inner.stack.visible_child_name().map_or_else(|| self.inner.last_page.borrow().clone(), |n| n.to_string())
    }

    fn info(page_id: &str) -> Option<(usize, &'static PageInfo)> {
        PAGES.iter().enumerate().find(|(_, p)| p.id == page_id)
    }

    /// The page with `page_id`, created on first use (its widgets follow once Settings' thread has built it).
    /// Returns `(page, just_created)`.
    fn page_entry(&self, page_id: &str) -> Option<(Page, bool)> {
        Self::info(page_id)?;
        if let Some(page) = self.inner.pages.borrow().get(page_id) {
            return Some((page.clone(), false));
        }
        let page = Page::new(page_id, Rc::clone(&self.inner.send));
        page.set_compact(self.inner.compact.get());
        self.inner.stack.add_named(page.root(), Some(page_id));
        self.inner.pages.borrow_mut().insert(page_id.to_owned(), page.clone());
        Some((page, true))
    }

    fn page(&self, page_id: &str) -> Option<Page> {
        self.page_entry(page_id).map(|(p, _)| p)
    }

    /// Build the page an opening shows (the first, or the one shown last) in an idle moment, so the key that opens
    /// Settings does not wait for it; the others are built when first shown, as the Python window built them, and
    /// cost nothing until then.
    pub fn prepare(&self) {
        let weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            if let Some(inner) = weak.upgrade() {
                let settings = Self { inner };
                let built = std::time::Instant::now();
                drop(settings.page(&settings.current()));
                crate::trace::startup(&format!(
                    "Settings: first page built ({:.1} ms)",
                    built.elapsed().as_secs_f64() * 1e3
                ));
            }
            glib::ControlFlow::Break
        });
    }

    /// Build the next page not built yet in an idle moment; once it has been read, the one after (see
    /// [`Self::effect`]). Started by the first opening, so the desktop's start pays nothing and a page switch does
    /// not wait for its page to be built and read (installed apps ask pacman, for one).
    fn prepare_next(&self) {
        let weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let settings = Self { inner };
            if !settings.is_open() || settings.inner.pending.borrow().is_some() {
                settings.inner.preparing.set(false);
                return glib::ControlFlow::Break;
            }
            let next = PAGES.iter().find(|p| !settings.inner.pages.borrow().contains_key(p.id));
            if let Some(info) = next {
                drop(settings.page(info.id));
            }
            glib::ControlFlow::Break
        });
    }

    fn is_hardware_adaptive(page_id: &str) -> bool {
        HARDWARE_ADAPTIVE_PAGES.contains(&page_id)
    }

    /// Drop a cached hardware-adaptive page so hot-plugged/unplugged devices update visible sections immediately.
    fn invalidate_page(&self, page_id: &str) {
        if let Some(old) = self.inner.pages.borrow_mut().remove(page_id) {
            old.set_shown(false);
            self.inner.stack.remove(old.root());
        }
    }

    /// Show `page_id` (values re-read) and select it in the sidebar.
    fn show_page(&self, page_id: &str) {
        if Self::is_hardware_adaptive(page_id)
            && !self.is_open()
            && self.inner.stack.visible_child_name().as_deref() != Some(page_id)
        {
            self.invalidate_page(page_id);
        }
        self.show_page_then(page_id, false, None, None);
    }

    /// Show `page_id` and jump straight to `target` (expanding Advanced if needed, scrolling into view, highlighting).
    fn show_page_and_focus(&self, page_id: &str, target: RowTarget) {
        self.show_page_then(page_id, false, Some(target), None);
    }

    /// Show `page_id` once it is built and read (Settings opened too when `present`); then tell `on_shown`.
    ///
    /// The Python window built a page within the key that first showed it, and nothing else ran meanwhile. Here
    /// Settings' thread builds and reads it while the desktop goes on; until its first reading is in, the page on
    /// show stays (or Settings stays closed), so no frame shows a page without its values.
    fn show_page_then(&self, page_id: &str, present: bool, focus_row: Option<RowTarget>, on_shown: Option<OnShown>) {
        let Some((shown, just_created)) = self.page_entry(page_id) else { return };
        if !shown.is_ready() {
            let already_waiting = self.inner.pending.borrow().as_ref().is_some_and(|p| p.page == page_id);
            self.inner.pending.replace(Some(Pending { page: page_id.to_owned(), present, focus_row, on_shown }));
            if !just_created && !already_waiting {
                // Re-trigger build if an unready page was left behind after an interrupted close/eviction.
                (self.inner.send)(Command::Build(page_id.to_owned()));
            }
            return;
        }
        self.inner.pending.replace(None); // a later request goes before an earlier one still waiting
        if present {
            self.inner.surface.open();
            self.ensure_search_index();
            if !self.inner.preparing.replace(true) {
                shown.mark_prepared(); // one chain: from here, each page built prepares the next
                self.prepare_next(); // Settings is in use: its other pages are built while the user looks
            }
        }
        shown.refresh();
        let previous = self.inner.stack.visible_child_name().map(|n| n.to_string());
        let mut hidden_focus = false;
        if let Some(previous) = previous.filter(|p| p != page_id)
            && let Some(page) = self.inner.pages.borrow().get(&previous)
        {
            page.set_shown(false);
            hidden_focus = GtkWindowExt::focus(self.window()).is_some_and(|f| f.is_ancestor(page.root()));
        }
        self.inner.shown_once.set(true);
        self.inner.stack.set_visible_child_name(page_id);
        if let Some((_, info)) = Self::info(page_id) {
            self.inner.header_icon.set_icon_name(Some(info.icon));
            self.inner.header_title.set_label(info.title);
            self.inner.header_group.set_label(info.group);
        }
        let index = Self::info(page_id).and_then(|(index, _)| i32::try_from(index).ok());
        if let Some(idx) = index.and_then(|i| u32::try_from(i).ok())
            && self.inner.compact_dropdown.selected() != idx
        {
            self.inner.suppress_dropdown.set(true);
            self.inner.compact_dropdown.set_selected(idx);
            self.inner.suppress_dropdown.set(false);
        }
        let row = index.and_then(|i| self.inner.list.row_at_index(i));
        if let Some(row) = &row
            && self.inner.list.selected_row().as_ref() != Some(row)
        {
            self.inner.list.select_row(Some(row));
        }
        shown.set_shown(self.is_open());
        if let Some(target) = focus_row {
            shown.focus_row(&target.section, &target.label, target.advanced);
        } else if (hidden_focus || present)
            && let Some(row) = row
        {
            // Focus the selected page row in the sidebar instead of auto-focusing the search entry on open,
            // so stray keystrokes never filter the sidebar unexpectedly (click Search or press Ctrl+F to search).
            row.grab_focus();
        }
        if let Some(on_shown) = on_shown {
            on_shown();
        }
    }

    fn cancel_reclaim(&self) {
        if let Some(id) = self.inner.reclaim_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn evict_idle_pages(&self) {
        if self.is_open() {
            return;
        }
        let current = self.current();
        self.inner.last_page.replace(current);
        let evicted: Vec<Page> = self.inner.pages.borrow_mut().drain().map(|(_, p)| p).collect();
        for page in evicted {
            page.set_shown(false);
            self.inner.stack.remove(page.root());
        }
        self.inner.preparing.set(false);
        self.inner.shown_once.set(false);
        self.inner.pending.replace(None);
        self.inner.search_index.borrow_mut().clear();
        self.inner.index_requested.set(false);
        crate::memory::settle();
    }

    /// Open Settings on `page_id` (default: the page shown last, or the first).
    fn open(&self, page_id: Option<&str>, on_shown: OnShown) {
        self.cancel_reclaim();
        self.ensure_search_index();
        let page = page_id.map_or_else(|| self.asked().1, str::to_owned);
        if Self::is_hardware_adaptive(&page) && !self.is_open() {
            self.invalidate_page(&page);
        }
        self.show_page_then(&page, true, None, Some(on_shown));
    }

    /// Open (on `page_id`) or close; returns whether it is now open (`on_shown` is told when the page is on
    /// screen, once it is built and read).
    ///
    /// # Errors
    /// There is no page `page_id` (nothing is opened).
    pub fn toggle(&self, page_id: Option<&str>, on_shown: OnShown) -> Result<bool, String> {
        if let Some(page_id) = page_id
            && Self::info(page_id).is_none()
        {
            return Err(unknown_page(page_id));
        }
        let (open, current) = self.asked();
        if open && !self.inner.surface.is_open_on_other_target() && page_id.is_none_or(|p| p == current) {
            self.inner.surface.close();
            if let Some(pending) = self.inner.pending.borrow_mut().as_mut() {
                // Closed before its page was read: it is the page Settings opens on next, as when the Python
                // window switched to it and then closed; nothing opens.
                pending.present = false;
                pending.on_shown = None;
            }
            return Ok(false);
        }
        self.open(page_id, on_shown);
        Ok(true)
    }

    /// Whether Settings is open or opening, and on which page, counting a page asked for and still being read
    /// (requests in a row answer as the Python window's did, which showed each page before it answered).
    fn asked(&self) -> (bool, String) {
        asked_state(
            self.is_open(),
            self.current(),
            self.inner.pending.borrow().as_ref().map(|p| (p.present, p.page.as_str())),
        )
    }

    /// Show `text` on the page on show (an operation that finished later).
    fn show_message(&self, text: &str) {
        if self.is_open()
            && let Some(page) = self.inner.pages.borrow().get(&self.current())
        {
            let msg = super::view::StatusMessage::info(text.to_owned());
            page.show_message(Some(&msg));
        }
    }

    /// Return `(control_label, displayed_text)` for every mapped `GtkDropDown` on the currently displayed page
    /// whose button label is ellipsized by Pango.
    #[must_use]
    pub fn ellipsized_dropdowns(&self) -> Vec<(String, String)> {
        if !self.is_open() {
            return Vec::new();
        }
        let current = self.current();
        self.inner.pages.borrow().get(&current).map_or_else(Vec::new, Page::ellipsized_dropdowns)
    }

    /// Re-read the page on show (the system changed under it).
    fn refresh_current(&self) {
        if self.is_open()
            && let Some(page) = self.inner.pages.borrow().get(&self.current())
        {
            page.refresh();
        }
    }

    fn closed(&self) {
        if !self.inner.search.text().is_empty() {
            self.inner.search.set_text("");
        }
        let current = self.current();
        self.inner.last_page.replace(current.clone());
        self.inner.pending.replace(None);
        if let Some(page) = self.inner.pages.borrow().get(&current) {
            page.set_shown(false);
        }
        self.cancel_reclaim();
        let weak = Rc::downgrade(&self.inner);
        let timer = glib::timeout_add_seconds_local_once(u32::try_from(IDLE_RECLAIM_S).unwrap_or(60), move || {
            if let Some(inner) = weak.upgrade() {
                inner.reclaim_timer.replace(None);
                Self { inner }.evict_idle_pages();
            }
        });
        self.inner.reclaim_timer.replace(Some(timer));
    }

    fn selected(&self, row: &gtk::ListBoxRow) {
        let Some(info) = usize::try_from(row.index()).ok().and_then(|i| PAGES.get(i)) else { return };
        if self.inner.stack.visible_child_name().as_deref() == Some(info.id) {
            // Back on the page on show: a page asked for before and still being read is not shown after all. (The
            // first opening's sidebar, given the keyboard as it maps, selects its first row before the page asked
            // for is selected, as in the Python window; that first row's page must not follow later.)
            self.inner.pending.replace(None);
        } else {
            self.show_page(info.id);
        }
    }

    /// Do what Settings' thread asked.
    pub fn effect(&self, effect: Effect) {
        match effect {
            Effect::Page(view) => {
                let page = self.inner.pages.borrow().get(&view.id).cloned();
                if let Some(page) = page {
                    page.fill(&view);
                }
            }
            Effect::SearchIndex(items) => {
                *self.inner.search_index.borrow_mut() = items;
                if !self.inner.search.text().trim().is_empty() {
                    self.refresh_search_results();
                }
            }
            Effect::PageSearchItems { page, items } => {
                let mut index = self.inner.search_index.borrow_mut();
                if let Some(pos) = index.iter().position(|item| item.page_id == page) {
                    index.retain(|item| item.page_id != page);
                    let insert_at = pos.min(index.len());
                    index.splice(insert_at..insert_at, items);
                } else if self.inner.index_requested.get() {
                    index.extend(items);
                }
                drop(index);
                if !self.inner.search.text().trim().is_empty() {
                    self.refresh_search_results();
                }
            }
            Effect::Readings { page: id, message, readings } => {
                let page = self.inner.pages.borrow().get(&id).cloned();
                let Some(page) = page else { return };
                page.apply(message, readings);
                let waiting = self.inner.pending.borrow().as_ref().is_some_and(|p| p.page == id);
                if self.inner.preparing.get() && page.is_ready() && !page.was_prepared() {
                    page.mark_prepared();
                    self.prepare_next();
                }
                if waiting && page.is_ready() {
                    if let Some(pending) = self.inner.pending.take() {
                        self.show_page_then(&pending.page, pending.present, pending.focus_row, pending.on_shown);
                    }
                } else if !self.inner.realized.get() && !self.is_open() && page.is_ready() {
                    self.realize_later();
                }
            }
            Effect::PageMessage(page, message) => {
                if let Some(page) = self.inner.pages.borrow().get(&page) {
                    page.show_message(message.as_ref());
                }
            }
            Effect::Notify(message) => self.show_message(&message),
            Effect::Changed => self.refresh_current(),
            Effect::ConfigSaved(config) => (self.inner.hooks.config_saved)(*config),
            Effect::Restyle(theme, look) => (self.inner.hooks.restyle)(*theme, *look),
            Effect::Ask(id, question) => self.ask(id, question),
            Effect::Withdraw(id) => {
                let question = self.inner.questions.borrow_mut().remove(&id);
                if let Some(question) = question {
                    self.inner.prompt.withdraw(&question);
                }
            }
        }
    }

    /// Realize the window in an idle moment once its prepared page has been read: its surface and renderer are
    /// made then, not in the first opening's frame (the first opening took ~105 ms in the harness, now ~45). They
    /// cost what the first opening would have added (~30 MB PSS); drawing the sheet offscreen as well saved ~15 ms
    /// more but kept ~23 MB more for good, so it is not done.
    fn realize_later(&self) {
        self.inner.realized.set(true);
        let weak = Rc::downgrade(&self.inner);
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            if let Some(inner) = weak.upgrade()
                && !inner.surface.is_open()
            {
                WidgetExt::realize(inner.surface.window());
            }
            glib::ControlFlow::Break
        });
    }

    fn ask(&self, id: QuestionId, view: QuestionView) {
        let (send, weak) = (Rc::clone(&self.inner.send), Rc::downgrade(&self.inner));
        let question = Rc::new(prompt::Question {
            title: view.title,
            message: view.message,
            fields: view
                .fields
                .into_iter()
                .map(|f| prompt::Field { key: f.key, label: f.label, secret: f.secret, value: f.value })
                .collect(),
            confirm_label: view.confirm_label,
            cancel_label: "Cancel".to_owned(),
            danger: false,
            remember_label: view.remember_label,
            on_answer: Box::new(move |answer| {
                if let Some(inner) = weak.upgrade() {
                    inner.questions.borrow_mut().remove(&id);
                }
                let answer = answer.map(|a| super::view::Answer { values: a.values, remember: a.remember });
                send(Command::Answer { question: id, answer });
            }),
        });
        self.inner.questions.borrow_mut().insert(id, Rc::clone(&question));
        self.inner.prompt.ask(question);
    }
}

/// Build a single sidebar row widget for a [`SearchResult`].
fn search_result_row(result: &SearchResult) -> gtk::ListBoxRow {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let (icon_name, title_text, subtitle_text, a11y_label) = match result {
        SearchResult::Page(info) => (info.icon, info.title.to_owned(), info.group.to_owned(), info.title.to_owned()),
        SearchResult::Setting(item) => {
            let subtitle = if item.section.is_empty() || item.section.eq_ignore_ascii_case(&item.page_title) {
                item.page_title.clone()
            } else {
                format!("{} \u{00b7} {}", item.page_title, item.section)
            };
            let a11y_name = format!("{}, {}", item.label, item.page_title);
            (item.page_icon.as_str(), item.label.clone(), subtitle, a11y_name)
        }
    };
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    icon.set_valign(gtk::Align::Center);
    row.append(&icon);

    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).hexpand(true).build();
    let title = gtk::Label::builder()
        .label(&title_text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .build();
    title.add_css_class("settings-search-result-title");
    text.append(&title);
    let subtitle = gtk::Label::builder()
        .label(&subtitle_text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .build();
    subtitle.add_css_class("settings-search-result-subtitle");
    text.append(&subtitle);
    row.append(&text);

    let list_row = gtk::ListBoxRow::new();
    list_row.set_child(Some(&row));
    a11y::name(&list_row, &a11y_label, None);
    list_row
}

/// Pick which row in `next` should stay selected after a live search-results refresh (for example,
/// when background pages finish indexing while the user is navigating `results_list` with the keyboard).
fn preserve_selection_index(
    prev: &[SearchResult],
    prev_idx: Option<usize>,
    next: &[SearchResult],
    had_focus: bool,
) -> Option<usize> {
    let idx = prev_idx?;
    if next.is_empty() {
        return None;
    }
    if let Some(prev_item) = prev.get(idx)
        && let Some(pos) = next.iter().position(|item| item == prev_item)
    {
        return Some(pos);
    }
    had_focus.then(|| idx.min(next.len() - 1))
}

/// Pure helper for [`Settings::asked`]: while a page is still reading to open Settings (`present == true`),
/// a follow-up request sees Settings as open on that pending page.
fn asked_state(is_open: bool, current: String, pending: Option<(bool, &str)>) -> (bool, String) {
    match pending {
        Some((present, page)) => (is_open || present, page.to_owned()),
        None => (is_open, current),
    }
}

#[cfg(test)]
mod tests {
    use super::{SearchResult, asked_state, preserve_selection_index};
    use crate::settings::PAGES;
    use crate::settings::view::SearchItem;

    fn sample_setting(page_id: &str, label: &str) -> SearchResult {
        SearchResult::Setting(SearchItem {
            page_id: page_id.to_owned(),
            page_title: page_id.to_owned(),
            page_icon: "preferences-system-symbolic".to_owned(),
            section: "General".to_owned(),
            label: label.to_owned(),
            description: String::new(),
            advanced: false,
        })
    }

    #[test]
    fn pending_open_counts_as_open_for_follow_up_requests() {
        assert_eq!(asked_state(false, "appearance".to_owned(), Some((true, "dock"))), (true, "dock".to_owned()));
        assert_eq!(asked_state(false, "appearance".to_owned(), Some((false, "dock"))), (false, "dock".to_owned()));
        assert_eq!(asked_state(true, "appearance".to_owned(), None), (true, "appearance".to_owned()));
    }

    #[test]
    fn preserve_selection_tracks_selected_item_across_background_index_updates() {
        let a = SearchResult::Page(&PAGES[0]);
        let b = sample_setting("display", "Text size");
        let c = sample_setting("appearance", "Font scale");
        let inserted = sample_setting("accessibility", "Large text");

        let prev = vec![a.clone(), b.clone(), c.clone()];
        let next = vec![a, inserted, b, c];

        // Selected item `c` moved from index 2 to index 3 as a newly indexed page arrived.
        assert_eq!(preserve_selection_index(&prev, Some(2), &next, true), Some(3));
        assert_eq!(preserve_selection_index(&prev, Some(2), &next, false), Some(3));
    }

    #[test]
    fn preserve_selection_clamps_only_when_results_list_had_focus() {
        let prev = vec![sample_setting("display", "Text size"), sample_setting("sound", "Alert volume")];
        let next = vec![sample_setting("network", "Wi-Fi")];

        assert_eq!(preserve_selection_index(&prev, Some(1), &next, true), Some(0));
        assert_eq!(preserve_selection_index(&prev, Some(1), &next, false), None);
        assert_eq!(preserve_selection_index(&prev, Some(1), &[], true), None);
        assert_eq!(preserve_selection_index(&prev, None, &next, true), None);
    }
}
