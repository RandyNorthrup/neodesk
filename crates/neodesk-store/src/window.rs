// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass GTK 4 window for **App Store** (`org.neodesk.AppStore`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::helper;
use neodesk_core::responsive::{self, WidthTier};
use neodesk_core::theme::render::neodesk_css::{APP_CHROME_CLASS, render_app_chrome};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::catalog::{self, AppEntry, Category, PackageDetail, PackageSource, PendingUpdate, RepoIndex, msstore};
use crate::odrs::{self, AppStorefrontMedia, OdrsRatingsIndex};
use crate::showcase;

const DEFAULT_WIDTH: i32 = 1120;
const DEFAULT_HEIGHT: i32 = 740;
const SIDEBAR_WIDTH: i32 = 248;
const SEARCH_DEBOUNCE_MS: u64 = 240;

const STORE_MENU_PATH: &str = "/org/neodesk/AppStore/Menu";
const STORE_APP_ID: &str = "org.neodesk.AppStore";
const STORE_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_Store",
        items: &[
            MenuEntry::Action { id: 101, label: "Discover", shortcut: None },
            MenuEntry::Action { id: 102, label: "Installed Apps", shortcut: None },
            MenuEntry::Action { id: 103, label: "Updates", shortcut: None },
            MenuEntry::Separator { id: 104 },
            MenuEntry::Action { id: 105, label: "Refresh Catalog", shortcut: Some(&["Control", "r"]) },
            MenuEntry::Action { id: 106, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Navigate",
        items: &[
            MenuEntry::Action { id: 201, label: "Back", shortcut: Some(&["Escape"]) },
            MenuEntry::Action { id: 202, label: "Search Apps", shortcut: Some(&["Control", "f"]) },
            MenuEntry::Action { id: 203, label: "Toggle Sidebar", shortcut: None },
        ],
    },
];

thread_local! {
    static ACTIVE_STORE: RefCell<Option<(Weak<StoreWindow>, mpsc::Receiver<WorkerEvent>)>> = const { RefCell::new(None) };
}

fn wake_ui() {
    glib::MainContext::default().invoke(|| {
        ACTIVE_STORE.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some((weak, rx)) = borrow.as_mut() else { return };
            let Some(store) = weak.upgrade() else {
                *borrow = None;
                return;
            };
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            drop(borrow);
            for ev in events {
                store.handle_event(ev);
            }
        });
    });
}

const CSS: &str = r#"
window.store-app { background: #140c0f; color: #f0d4cf; }
window.store-app .store-search {
    background: rgba(255, 255, 255, 0.06); color: #f5e0dc;
    border: 1px solid rgba(183, 110, 121, 0.30); border-radius: 8px;
    min-height: 24px; padding: 0 8px; margin: 2px 0;
}
window.store-app .store-search:focus-within {
    border-color: #d4949f; background: rgba(255, 255, 255, 0.09);
}

.store-sidebar {
    background: rgba(28, 16, 20, 0.92);
    border-right: 1px solid rgba(183, 110, 121, 0.22);
    padding: 12px 10px;
}
.store-section-header {
    font-size: 8.5pt; font-weight: bold; letter-spacing: 0.09em;
    color: rgba(224, 191, 184, 0.52); padding: 10px 10px 4px 10px;
}
window.store-app button.store-nav-btn {
    background: transparent; color: #e8cbc5; border: 1px solid transparent;
    border-radius: 10px; padding: 8px 10px; margin: 1px 0; box-shadow: none;
}
window.store-app button.store-nav-btn:hover { background: rgba(224, 191, 184, 0.09); }
window.store-app button.store-nav-btn.selected {
    background: rgba(183, 110, 121, 0.30);
    border-color: rgba(183, 110, 121, 0.48);
    color: #fff0ec; font-weight: bold;
}
.store-nav-badge {
    font-size: 8.5pt; font-weight: bold; padding: 1px 7px; border-radius: 999px;
    background: rgba(224, 191, 184, 0.14); color: #f0d4cf;
    font-feature-settings: "tnum";
}
.store-nav-badge.accent {
    background: #b76e79; color: #1a0f12;
}

.store-content { background: #140c0f; padding: 20px 24px 24px 24px; }
.store-hero {
    background: linear-gradient(135deg, rgba(183, 110, 121, 0.26) 0%, rgba(43, 26, 30, 0.85) 65%, rgba(26, 16, 19, 0.95) 100%);
    border: 1px solid rgba(224, 191, 184, 0.24);
    border-radius: 16px;
    padding: 20px 24px;
    margin-bottom: 18px;
}
.store-hero-title { font-size: 17pt; font-weight: bold; color: #fff0ec; }
.store-hero-sub { font-size: 10pt; color: rgba(240, 212, 207, 0.78); margin-top: 4px; }
.store-page-title { font-size: 13.5pt; font-weight: bold; color: #f5e0dc; }
.store-page-sub { font-size: 9pt; color: rgba(224, 191, 184, 0.62); }

.store-card {
    background: rgba(34, 20, 25, 0.78);
    border: 1px solid rgba(183, 110, 121, 0.22);
    border-radius: 14px;
    padding: 14px 16px;
}
.store-card:hover {
    background: rgba(46, 28, 34, 0.90);
    border-color: rgba(224, 191, 184, 0.36);
}
.store-icon-tile {
    background: linear-gradient(155deg, rgba(255, 255, 255, 0.08), rgba(255, 255, 255, 0.02));
    border: 1px solid rgba(224, 191, 184, 0.20);
    border-radius: 13px;
    min-width: 50px; min-height: 50px;
    color: #f5e0dc;
}
.store-icon-tile-lg {
    background: linear-gradient(155deg, rgba(255, 255, 255, 0.10), rgba(255, 255, 255, 0.03));
    border: 1px solid rgba(224, 191, 184, 0.24);
    border-radius: 18px;
    min-width: 76px; min-height: 76px;
    color: #fff0ec;
}
.store-editorial-card {
    border: 1px solid rgba(224, 191, 184, 0.24);
    border-radius: 18px;
    padding: 18px 20px;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.28);
}
.store-editorial-card.editorial-creative {
    background: linear-gradient(135deg, rgba(183, 110, 121, 0.34) 0%, rgba(74, 34, 48, 0.85) 55%, rgba(28, 16, 22, 0.96) 100%);
}
.store-editorial-card.editorial-gaming {
    background: linear-gradient(135deg, rgba(64, 126, 186, 0.34) 0%, rgba(30, 44, 68, 0.86) 55%, rgba(20, 18, 28, 0.96) 100%);
}
.store-editorial-card:hover {
    border-color: rgba(240, 212, 207, 0.45);
}
.store-editorial-eyebrow {
    font-size: 8pt; font-weight: 800; letter-spacing: 0.10em; color: #f0d4cf; opacity: 0.82;
}
.store-editorial-title { font-size: 14.5pt; font-weight: 800; color: #ffffff; }
.store-editorial-sub { font-size: 9.5pt; color: rgba(245, 228, 224, 0.80); }
.store-dev-line { font-size: 8.5pt; color: rgba(224, 191, 184, 0.66); }
.store-stars { font-size: 9pt; color: #f2c464; letter-spacing: 0.04em; }
.store-rating-big { font-size: 32pt; font-weight: 800; color: #fff0ec; font-feature-settings: "tnum"; }
progressbar.store-rating-bar trough {
    min-height: 5px; border-radius: 999px; background: rgba(224, 191, 184, 0.14);
}
progressbar.store-rating-bar progress {
    min-height: 5px; border-radius: 999px; background: #d4949f;
}
.store-review-card {
    background: rgba(255, 255, 255, 0.04);
    border: 1px solid rgba(224, 191, 184, 0.14);
    border-radius: 13px;
    padding: 12px 14px;
}
.store-preview-slide {
    background: rgba(18, 11, 14, 0.92);
    border: 1px solid rgba(224, 191, 184, 0.22);
    border-radius: 14px;
    padding: 0;
    box-shadow: none;
}
.store-preview-slide:hover {
    border-color: rgba(240, 212, 207, 0.52);
}
window.store-lightbox {
    background: rgba(14, 10, 12, 0.96);
    color: #fff0ec;
}
.store-preview-caption {
    padding: 10px 12px;
    border-top: 1px solid rgba(224, 191, 184, 0.14);
}
.store-preview-label { font-size: 9.5pt; font-weight: 600; color: #f5e0dc; }
.store-app-title { font-size: 11pt; font-weight: bold; color: #fff0ec; }
.store-app-summary { font-size: 9pt; color: rgba(224, 191, 184, 0.72); }
.store-pill {
    font-size: 8pt; font-weight: 600; padding: 2px 8px; border-radius: 999px;
    background: rgba(224, 191, 184, 0.12); color: rgba(240, 212, 207, 0.82);
}
.store-pill.installed {
    background: rgba(124, 200, 146, 0.18); color: #b7ecc6;
    border: 1px solid rgba(124, 200, 146, 0.35);
}
.store-pill.system {
    background: rgba(224, 191, 184, 0.10); color: rgba(224, 191, 184, 0.65);
}

window.store-app button.store-primary-btn {
    background: #b76e79; color: #1a0f12; font-weight: bold;
    border: 1px solid #b76e79; border-radius: 999px;
    padding: 5px 16px; min-height: 30px; box-shadow: none;
}
window.store-app button.store-primary-btn:hover { background: #c98591; border-color: #c98591; }
window.store-app button.store-primary-btn:disabled { opacity: 0.45; }

window.store-app button.store-secondary-btn {
    background: rgba(224, 191, 184, 0.12); color: #f5e0dc; font-weight: 600;
    border: 1px solid rgba(224, 191, 184, 0.24); border-radius: 999px;
    padding: 5px 14px; min-height: 30px; box-shadow: none;
}
window.store-app button.store-secondary-btn:hover { background: rgba(224, 191, 184, 0.20); }
window.store-app button.store-secondary-btn:disabled { opacity: 0.45; }

window.store-app button.store-danger-btn {
    background: rgba(232, 115, 124, 0.16); color: #f7c4c8; font-weight: 600;
    border: 1px solid rgba(232, 115, 124, 0.40); border-radius: 999px;
    padding: 5px 14px; min-height: 30px; box-shadow: none;
}
window.store-app button.store-danger-btn:hover { background: rgba(232, 115, 124, 0.30); }
window.store-app button.store-danger-btn:disabled { opacity: 0.45; }

.store-detail-card {
    background: rgba(30, 18, 22, 0.85);
    border: 1px solid rgba(183, 110, 121, 0.24);
    border-radius: 16px;
    padding: 20px 22px;
}
.store-detail-title { font-size: 18pt; font-weight: bold; color: #fff0ec; }
.store-detail-meta-tile {
    background: rgba(255, 255, 255, 0.04);
    border: 1px solid rgba(224, 191, 184, 0.14);
    border-radius: 12px;
    padding: 10px 14px;
}
.store-meta-label { font-size: 8pt; font-weight: bold; letter-spacing: 0.06em; color: rgba(224, 191, 184, 0.55); }
.store-meta-value { font-size: 10pt; font-weight: 600; color: #f5e0dc; margin-top: 2px; }

.store-update-row {
    background: rgba(34, 20, 25, 0.72);
    border: 1px solid rgba(183, 110, 121, 0.20);
    border-radius: 12px;
    padding: 10px 16px;
}
.store-status-bar {
    padding: 7px 18px; font-size: 8.5pt; color: rgba(224, 191, 184, 0.68);
    border-top: 1px solid rgba(183, 110, 121, 0.18);
    background: rgba(24, 14, 17, 0.94);
    font-feature-settings: "tnum";
}
.store-status-bar.error { color: #f7b0b6; }
.store-empty { color: rgba(224, 191, 184, 0.56); font-size: 11.5pt; padding: 48px 0; }
flowboxchild { padding: 0; background: transparent; border: none; outline: none; }
flowboxchild:selected { background: transparent; }
window.store-app.tier-compact .store-content { padding: 12px 12px 18px 12px; }
window.store-app.tier-compact .store-hero { padding: 14px 16px; margin-bottom: 12px; }
window.store-app.tier-compact .store-hero-title { font-size: 14pt; }
window.store-app.tier-compact .store-card { padding: 10px 12px; }
window.store-app.tier-compact button.store-primary-btn,
window.store-app.tier-compact button.store-secondary-btn { padding: 4px 12px; }
window.store-app.orient-portrait .store-content { padding: 14px 16px 20px 16px; }
window.store-app.orient-portrait .store-hero { padding: 16px 18px; margin-bottom: 14px; }
window.store-app.orient-portrait .store-detail-card { padding: 16px 16px; }
"#;

/// Install the active NeoDesk theme-recoloured stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| "rose-gold".to_owned(), |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name).or_else(|_| theme_model::builtin("rose-gold")).ok();
    let is_light = theme.as_ref().is_some_and(|t| t.bg.luminance() > 0.4);
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(if is_light {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    });
    let css = if let Some(active) = theme.as_ref() {
        let chrome = gtk::CssProvider::new();
        chrome.load_from_string(&render_app_chrome(active));
        gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        recolour::recolour(CSS, active).unwrap_or_else(|_| CSS.to_owned())
    } else {
        CSS.to_owned()
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

enum WorkerEvent {
    IndexLoaded {
        index: RepoIndex,
        installed: Vec<AppEntry>,
        updates: Vec<PendingUpdate>,
        ms_account: Option<String>,
        odrs_ratings: OdrsRatingsIndex,
    },
    SearchResults {
        seq: u64,
        query: String,
        items: Vec<AppEntry>,
        from_msstore: bool,
    },
    DetailLoaded {
        detail: PackageDetail,
        media: AppStorefrontMedia,
    },
    PackageChanged {
        package: String,
        title: String,
        installed: bool,
        result: Result<(), String>,
    },
    SystemUpdated {
        result: Result<String, String>,
    },
    ActionFinished {
        message: String,
        is_error: bool,
        refresh: bool,
    },
}

/// Top-level native GTK 4 **App Store** window controller.
pub struct StoreWindow {
    window: gtk::ApplicationWindow,
    index: RefCell<RepoIndex>,
    odrs_ratings: RefCell<OdrsRatingsIndex>,
    installed_apps: RefCell<Vec<AppEntry>>,
    updates: RefCell<Vec<PendingUpdate>>,
    ms_account: RefCell<Option<String>>,
    category: Cell<Category>,
    search_query: RefCell<String>,
    search_seq: Cell<u64>,
    search_timer: RefCell<Option<glib::SourceId>>,
    busy_package: RefCell<Option<String>>,
    active_detail: RefCell<Option<PackageDetail>>,
    active_media: RefCell<Option<AppStorefrontMedia>>,

    back_btn: gtk::Button,
    sidebar_toggle_btn: gtk::ToggleButton,
    refresh_btn: gtk::Button,
    search_entry: gtk::SearchEntry,
    sidebar_scroll: gtk::ScrolledWindow,
    nav_buttons: RefCell<Vec<(Category, gtk::Button)>>,
    installed_badge: gtk::Label,
    updates_badge: gtk::Label,
    stack: gtk::Stack,
    browse_box: gtk::Box,
    detail_box: gtk::Box,
    updates_box: gtk::Box,
    active_flow: RefCell<Option<gtk::FlowBox>>,
    editorial_grid: RefCell<Option<gtk::Box>>,
    hero_top: RefCell<Option<gtk::Box>>,
    hero_actions: RefCell<Option<gtk::Box>>,
    detail_header: RefCell<Option<gtk::Box>>,
    detail_meta_flow: RefCell<Option<gtk::FlowBox>>,
    updates_header: RefCell<Option<gtk::Box>>,
    window_width: Cell<i32>,
    window_height: Cell<i32>,
    spinner: gtk::Spinner,
    status_label: gtk::Label,
    status_bar: gtk::Box,
    tx: mpsc::Sender<WorkerEvent>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl StoreWindow {
    /// Create and present the **App Store** window on the specified initial category.
    pub fn open_with_category(app: &gtk::Application, initial: Category) {
        let (tx, rx) = mpsc::channel::<WorkerEvent>();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("App Store")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("store-app");

        let (header, back_btn, sidebar_toggle_btn, refresh_btn, search_entry) = build_header();
        window.set_titlebar(Some(&header));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).hexpand(true).vexpand(true).build();
        let (sidebar_scroll, nav_buttons, installed_badge, updates_badge) = build_sidebar();
        body.append(&sidebar_scroll);

        let stack = gtk::Stack::builder().hexpand(true).vexpand(true).build();
        let (browse_scroll, browse_box) = content_page();
        let (detail_scroll, detail_box) = content_page();
        let (updates_scroll, updates_box) = content_page();
        stack.add_named(&browse_scroll, Some("browse"));
        stack.add_named(&detail_scroll, Some("detail"));
        stack.add_named(&updates_scroll, Some("updates"));
        body.append(&stack);
        root.append(&body);

        let (status_bar, spinner, status_label) = build_status_bar();
        root.append(&status_bar);
        window.set_child(Some(&root));

        let store = Rc::new(Self {
            window: window.clone(),
            index: RefCell::new(RepoIndex::default()),
            odrs_ratings: RefCell::new(OdrsRatingsIndex::default()),
            installed_apps: RefCell::new(Vec::new()),
            updates: RefCell::new(Vec::new()),
            ms_account: RefCell::new(None),
            category: Cell::new(initial),
            search_query: RefCell::new(String::new()),
            search_seq: Cell::new(0),
            search_timer: RefCell::new(None),
            busy_package: RefCell::new(None),
            active_detail: RefCell::new(None),
            active_media: RefCell::new(None),
            back_btn,
            sidebar_toggle_btn,
            refresh_btn,
            search_entry,
            sidebar_scroll,
            nav_buttons: RefCell::new(nav_buttons),
            installed_badge,
            updates_badge,
            stack,
            browse_box,
            detail_box,
            updates_box,
            active_flow: RefCell::new(None),
            editorial_grid: RefCell::new(None),
            hero_top: RefCell::new(None),
            hero_actions: RefCell::new(None),
            detail_header: RefCell::new(None),
            detail_meta_flow: RefCell::new(None),
            updates_header: RefCell::new(None),
            window_width: Cell::new(DEFAULT_WIDTH),
            window_height: Cell::new(DEFAULT_HEIGHT),
            spinner,
            status_label,
            status_bar,
            tx,
            menu_reg: RefCell::default(),
        });

        ACTIVE_STORE.with(|slot| {
            slot.replace(Some((Rc::downgrade(&store), rx)));
        });

        store.wire_signals();
        store.wire_app_menu();
        store.wire_responsive_layout();
        store.highlight_nav(initial);
        store.render_curated(initial);
        store.refresh_all();

        let keep = Rc::clone(&store);
        window.connect_close_request(move |_| {
            keep.menu_reg.borrow_mut().take();
            ACTIVE_STORE.with(|slot| {
                slot.borrow_mut().take();
            });
            glib::Propagation::Proceed
        });
        window.present();
        neodesk_core::memory::settle();
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            STORE_APP_ID,
            STORE_MENU_PATH,
            STORE_MENU,
            Rc::new(move |id| {
                let Some(store) = weak.upgrade() else { return };
                match id {
                    101 => store.select_category(Category::Featured),
                    102 => store.select_category(Category::Installed),
                    103 => store.select_category(Category::Updates),
                    105 => store.refresh_all(),
                    106 => store.window.close(),
                    201 => store.leave_detail(),
                    202 => {
                        store.search_entry.grab_focus();
                    }
                    203 => store.sidebar_toggle_btn.set_active(!store.sidebar_toggle_btn.is_active()),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn wire_signals(self: &Rc<Self>) {
        // Sidebar category clicks
        for (cat, btn) in self.nav_buttons.borrow().iter() {
            let cat = *cat;
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.select_category(cat);
                }
            });
        }

        // Back button
        let weak = Rc::downgrade(self);
        self.back_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.leave_detail();
            }
        });

        // Refresh button
        let weak = Rc::downgrade(self);
        self.refresh_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.refresh_all();
            }
        });

        // Debounced live search
        let weak = Rc::downgrade(self);
        self.search_entry.connect_search_changed(move |entry| {
            let Some(store) = weak.upgrade() else { return };
            let query = entry.text().to_string();
            store.search_query.replace(query.clone());
            if let Some(src) = store.search_timer.borrow_mut().take() {
                src.remove();
            }
            if query.trim().is_empty() {
                store.leave_detail();
                store.render_current_category();
                return;
            }
            let weak_timer = Rc::downgrade(&store);
            let src = glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                if let Some(store) = weak_timer.upgrade() {
                    store.search_timer.borrow_mut().take();
                    store.run_search(&query);
                }
            });
            store.search_timer.replace(Some(src));
        });

        // Keyboard shortcuts: Ctrl+F focuses search, Escape returns from detail or clears search.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(store) = weak.upgrade() else { return glib::Propagation::Proceed };
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::f {
                store.search_entry.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape {
                if store.stack.visible_child_name().as_deref() == Some("detail") {
                    store.leave_detail();
                    return glib::Propagation::Stop;
                }
                if !store.search_entry.text().is_empty() {
                    store.search_entry.set_text("");
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn wire_responsive_layout(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.sidebar_toggle_btn.connect_toggled(move |btn| {
            if let Some(store) = weak.upgrade() {
                store.sidebar_scroll.set_visible(btn.is_active());
                store.sync_responsive_widgets();
            }
        });

        let weak = Rc::downgrade(self);
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let st = weak.clone();
                let last = Cell::new((0_i32, 0_i32));
                surface.connect_layout(move |surf, w, h| {
                    let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                        let g = mon.geometry();
                        (w.min(g.width().max(320)), h.min(g.height().max(300)))
                    });
                    if eff_w > 0 && eff_h > 0 && last.get() != (eff_w, eff_h) {
                        last.set((eff_w, eff_h));
                        if let Some(store) = st.upgrade() {
                            store.apply_responsive_layout(eff_w, eff_h);
                        }
                    }
                });
            }
        });
        let weak_map = Rc::downgrade(self);
        self.window.connect_map(move |win| {
            let w_ref = win.clone();
            let st = weak_map.clone();
            glib::idle_add_local_once(move || {
                if let Some(store) = st.upgrade() {
                    let w = w_ref.width();
                    let h = w_ref.height();
                    if w > 0 && h > 0 {
                        store.apply_responsive_layout(w, h);
                    }
                }
            });
        });
    }

    fn is_collapsible_sidebar(&self) -> bool {
        let w = self.window_width.get();
        let h = self.window_height.get();
        w < 780 || responsive::Orientation::for_size(w, h) == responsive::Orientation::Portrait
    }

    fn apply_responsive_layout(&self, w: i32, h: i32) {
        self.window_width.set(w);
        self.window_height.set(h);
        let tier = WidthTier::for_width(w);
        let orient = responsive::Orientation::for_size(w, h);
        for cls in responsive::ALL_LAYOUT_CLASSES {
            self.window.remove_css_class(cls);
        }
        self.window.add_css_class(tier.css_class());
        self.window.add_css_class(responsive::Density::for_size(w, h).css_class());
        self.window.add_css_class(orient.css_class());

        let collapsible = w < 780 || orient == responsive::Orientation::Portrait;
        self.sidebar_toggle_btn.set_visible(collapsible);
        self.sidebar_scroll.set_width_request(self.active_sidebar_width());
        if collapsible {
            self.sidebar_scroll.set_visible(self.sidebar_toggle_btn.is_active());
        } else {
            self.sidebar_scroll.set_visible(true);
        }
        // Keep HeaderBar's centered title widget comfortably inside the available header width
        // (accounts for left buttons + right window controls on narrow portrait & 2x HiDPI screens).
        let search_w = if w < 540 {
            (w - 310).clamp(110, 170)
        } else if collapsible {
            (w - 300).clamp(160, 290)
        } else {
            responsive::centered_clamp_width(w, 180, 360, 140)
        };
        self.search_entry.set_width_request(search_w);
        self.sync_responsive_widgets();
    }

    fn active_sidebar_width(&self) -> i32 {
        let w = self.window_width.get();
        if w < 540 {
            (w - 264).clamp(136, 168)
        } else if w < 780 {
            184
        } else {
            SIDEBAR_WIDTH
        }
    }

    fn content_viewport_width(&self) -> i32 {
        let side = if self.sidebar_scroll.is_visible() { self.active_sidebar_width() } else { 0 };
        (self.window_width.get() - side).max(200)
    }

    fn sync_responsive_widgets(&self) {
        let content_w = self.content_viewport_width();
        let portrait = responsive::Orientation::for_size(self.window_width.get(), self.window_height.get())
            == responsive::Orientation::Portrait;

        let cols = responsive::store_grid_columns(content_w);
        if let Some(flow) = self.active_flow.borrow().as_ref() {
            flow.set_min_children_per_line(1);
            flow.set_max_children_per_line(cols);
        }
        if let Some(grid) = self.editorial_grid.borrow().as_ref() {
            let stack = content_w < 640 || (portrait && content_w < 720);
            grid.set_orientation(if stack { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            grid.set_homogeneous(!stack);
        }
        if let Some(top) = self.hero_top.borrow().as_ref() {
            top.set_orientation(if content_w < 500 {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
        }
        if let Some(actions) = self.hero_actions.borrow().as_ref() {
            actions.set_orientation(if content_w < 520 {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
        }
        if let Some(header) = self.detail_header.borrow().as_ref() {
            let stack = content_w < 620;
            header.set_orientation(if stack { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            header.set_spacing(if stack { 12 } else { 18 });
        }
        if let Some(meta) = self.detail_meta_flow.borrow().as_ref() {
            meta.set_min_children_per_line(1);
            meta.set_max_children_per_line(if content_w < 420 {
                1
            } else if content_w < 680 {
                2
            } else {
                4
            });
        }
        if let Some(upd_hdr) = self.updates_header.borrow().as_ref() {
            upd_hdr.set_orientation(if content_w < 560 {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
        }
    }

    fn set_status(&self, text: &str, spinning: bool, is_error: bool) {
        self.status_label.set_label(text);
        self.spinner.set_visible(spinning);
        self.spinner.set_spinning(spinning);
        if is_error {
            self.status_bar.add_css_class("error");
        } else {
            self.status_bar.remove_css_class("error");
        }
    }

    fn highlight_nav(&self, active: Category) {
        for (cat, btn) in self.nav_buttons.borrow().iter() {
            if *cat == active {
                btn.add_css_class("selected");
            } else {
                btn.remove_css_class("selected");
            }
        }
    }

    fn select_category(self: &Rc<Self>, category: Category) {
        self.category.set(category);
        self.highlight_nav(category);
        self.back_btn.set_visible(false);
        self.active_detail.replace(None);
        self.active_media.replace(None);
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        if self.is_collapsible_sidebar() {
            self.sidebar_toggle_btn.set_active(false);
            self.sidebar_scroll.set_visible(false);
        }
        self.render_current_category();
    }

    fn leave_detail(self: &Rc<Self>) {
        self.back_btn.set_visible(false);
        self.active_detail.replace(None);
        self.active_media.replace(None);
        if self.category.get() == Category::Updates && self.search_query.borrow().trim().is_empty() {
            self.stack.set_visible_child_name("updates");
        } else {
            self.stack.set_visible_child_name("browse");
        }
    }

    fn refresh_all(&self) {
        self.set_status("Syncing package catalog & checking updates…", true, false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let index = RepoIndex::load();
            let installed = index.list_installed();
            let updates = catalog::check_updates();
            let ms_account = msstore::linked_microsoft_account();
            let odrs_ratings = odrs::load_ratings_index();
            let _ = tx.send(WorkerEvent::IndexLoaded { index, installed, updates, ms_account, odrs_ratings });
            wake_ui();
        });
    }

    fn run_search(&self, query: &str) {
        let seq = self.search_seq.get().wrapping_add(1);
        self.search_seq.set(seq);
        let q = query.trim().to_owned();
        let from_msstore = self.category.get() == Category::MicrosoftStore;
        self.set_status(
            &if from_msstore {
                format!("Searching Microsoft Store for \"{q}\"…")
            } else {
                format!("Searching repositories for \"{q}\"…")
            },
            true,
            false,
        );
        let index = self.index.borrow().clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items = if from_msstore { msstore::search_live(&q) } else { catalog::search_packages(&q, &index) };
            let _ = tx.send(WorkerEvent::SearchResults { seq, query: q, items, from_msstore });
            wake_ui();
        });
    }

    fn run_store_action(&self, status_msg: &str, argv: Vec<String>, done_msg: String, refresh: bool) {
        self.set_status(status_msg, true, false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = std::process::Command::new(&argv[0]).args(&argv[1..]).output();
            let (message, is_error) = match res {
                Ok(out) if out.status.success() => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    let msg = if done_msg.is_empty() && !stdout.is_empty() { stdout } else { done_msg };
                    (msg, false)
                }
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    let msg = if err.is_empty() { "Action could not be completed".to_owned() } else { err };
                    (msg, true)
                }
                Err(err) => (format!("Could not run action: {err}"), true),
            };
            let _ = tx.send(WorkerEvent::ActionFinished { message, is_error, refresh });
            wake_ui();
        });
    }

    fn open_detail(self: &Rc<Self>, entry: &AppEntry) {
        self.back_btn.set_visible(true);
        self.stack.set_visible_child_name("detail");
        let loading = PackageDetail {
            entry: entry.clone(),
            download_size: "Loading…".to_owned(),
            installed_size: "Loading…".to_owned(),
            url: String::new(),
            licenses: String::new(),
            depends_on: Vec::new(),
            desktop_id: None,
        };
        let initial_media = AppStorefrontMedia {
            rating: self.odrs_ratings.borrow().get_for_entry(entry).cloned(),
            rating_source: if entry.source == PackageSource::MicrosoftStore { "Microsoft Store" } else { "GNOME ODRS" },
            ..AppStorefrontMedia::default()
        };
        self.active_detail.replace(Some(loading.clone()));
        self.active_media.replace(Some(initial_media.clone()));
        self.render_detail(&loading, Some(&initial_media));
        let entry = entry.clone();
        let ratings_snapshot = self.odrs_ratings.borrow().clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let detail = catalog::load_detail(&entry);
            let media = odrs::load_storefront_media(&entry, &ratings_snapshot);
            let _ = tx.send(WorkerEvent::DetailLoaded { detail, media });
            wake_ui();
        });
    }

    fn run_install(self: &Rc<Self>, entry: &AppEntry) {
        if self.busy_package.borrow().is_some() {
            return;
        }
        self.busy_package.replace(Some(entry.package.clone()));
        self.set_status(&format!("Installing {} (waiting for administrator approval)…", entry.title), true, false);
        self.rerender_active_view();
        let entry = entry.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = catalog::install_package(&entry, &helper::run_status);
            let _ = tx.send(WorkerEvent::PackageChanged {
                package: entry.package,
                title: entry.title,
                installed: true,
                result,
            });
            wake_ui();
        });
    }

    fn run_remove(self: &Rc<Self>, entry: &AppEntry) {
        if self.busy_package.borrow().is_some() {
            return;
        }
        self.busy_package.replace(Some(entry.package.clone()));
        self.set_status(&format!("Uninstalling {} (waiting for administrator approval)…", entry.title), true, false);
        self.rerender_active_view();
        let entry = entry.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = catalog::remove_package(&entry, &helper::run_status);
            let _ = tx.send(WorkerEvent::PackageChanged {
                package: entry.package,
                title: entry.title,
                installed: false,
                result,
            });
            wake_ui();
        });
    }

    fn start_system_update(&self) {
        if self.busy_package.borrow().is_some() {
            return;
        }
        self.busy_package.replace(Some("__system_update__".to_owned()));
        self.set_status("Installing all NeoDesk OS, security, and app updates…", true, false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = catalog::install_all_updates(&helper::run_status);
            let _ = tx.send(WorkerEvent::SystemUpdated { result });
            wake_ui();
        });
    }

    fn launch_app(&self, entry: &AppEntry, desktop_id: Option<&str>) {
        if entry.source == PackageSource::AndroidPlay {
            let argv = vec!["neodesk-compat".to_owned(), "--launch-android".to_owned(), entry.package.clone()];
            if let Err(err) = neodesk_core::launching::spawn_here(&argv) {
                self.set_status(&format!("Could not open {}: {err}", entry.title), false, true);
            } else {
                self.set_status(&format!("Opened {}", entry.title), false, false);
            }
            return;
        }
        if entry.source == PackageSource::MacApp {
            let argv = vec!["neodesk-compat".to_owned(), "--launch-macos".to_owned(), entry.package.clone()];
            if let Err(err) = neodesk_core::launching::spawn_here(&argv) {
                self.set_status(&format!("Could not open {}: {err}", entry.title), false, true);
            } else {
                self.set_status(&format!("Opened {}", entry.title), false, false);
            }
            return;
        }
        let id = desktop_id.map(str::to_owned).or_else(|| match entry.source {
            PackageSource::MicrosoftStore => Some(msstore::msstore_desktop_id(&entry.package)),
            PackageSource::CompatStorefront => Some(format!("neodesk-win-{}.desktop", entry.package)),
            _ => catalog::find_desktop_id(&entry.package),
        });
        let Some(desktop) = id else {
            self.set_status(&format!("{} has no desktop launcher entry", entry.title), false, false);
            return;
        };
        let argv = vec!["gtk-launch".to_owned(), desktop];
        if let Err(err) = neodesk_core::launching::spawn_here(&argv) {
            self.set_status(&format!("Could not open {}: {err}", entry.title), false, true);
        } else {
            self.set_status(&format!("Opened {}", entry.title), false, false);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(self: &Rc<Self>, event: WorkerEvent) {
        match event {
            WorkerEvent::IndexLoaded { index, installed, updates, ms_account, odrs_ratings } => {
                let avail_count = index.available.len();
                let inst_count = installed.len();
                let upd_count = updates.len();
                self.index.replace(index);
                self.odrs_ratings.replace(odrs_ratings);
                self.installed_apps.replace(installed);
                self.updates.replace(updates);
                self.ms_account.replace(ms_account);
                self.installed_badge.set_label(&inst_count.to_string());
                self.installed_badge.set_visible(inst_count > 0);
                self.updates_badge.set_label(&upd_count.to_string());
                self.updates_badge.set_visible(upd_count > 0);
                if self.busy_package.borrow().is_none() {
                    let inst_fmt = format_count(inst_count);
                    let msg = if avail_count > 0 {
                        let avail_fmt = format_count(avail_count);
                        format!("{avail_fmt} apps and packages available · {inst_fmt} installed")
                    } else {
                        format!("{inst_fmt} installed")
                    };
                    self.set_status(&msg, false, false);
                }
                self.rerender_active_view();
                neodesk_core::memory::settle();
            }
            WorkerEvent::SearchResults { seq, query, items, from_msstore } => {
                if seq != self.search_seq.get() {
                    return;
                }
                let count = items.len();
                self.back_btn.set_visible(false);
                self.active_detail.replace(None);
                self.stack.set_visible_child_name("browse");
                let scope = if from_msstore { "Microsoft Store" } else { "App Store & catalogs" };
                self.render_cards_page(
                    &format!("Search results for \"{query}\""),
                    &format!("{count} package{} found in {scope}", if count == 1 { "" } else { "s" }),
                    false,
                    &items,
                    "No matching packages found — try another search term",
                );
                self.set_status(
                    &format!("Found {count} result{} for \"{query}\"", if count == 1 { "" } else { "s" }),
                    false,
                    false,
                );
            }
            WorkerEvent::DetailLoaded { detail, media } => {
                let matches_open =
                    self.active_detail.borrow().as_ref().is_some_and(|cur| cur.entry.package == detail.entry.package);
                if self.stack.visible_child_name().as_deref() == Some("detail") && matches_open {
                    self.active_detail.replace(Some(detail.clone()));
                    self.active_media.replace(Some(media.clone()));
                    self.render_detail(&detail, Some(&media));
                }
            }
            WorkerEvent::PackageChanged { package, title, installed, result } => {
                self.busy_package.replace(None);
                match result {
                    Ok(()) => {
                        let verb = if installed { "Installed" } else { "Uninstalled" };
                        self.set_status(&format!("{verb} {title}"), false, false);
                        let current_detail = self.active_detail.borrow().clone();
                        let current_media = self.active_media.borrow().clone();
                        if let Some(mut detail) = current_detail
                            && detail.entry.package == package
                        {
                            detail.entry.installed = installed;
                            detail.desktop_id = if installed { catalog::find_desktop_id(&package) } else { None };
                            self.active_detail.replace(Some(detail.clone()));
                            if self.stack.visible_child_name().as_deref() == Some("detail") {
                                self.render_detail(&detail, current_media.as_ref());
                            }
                        }
                        self.refresh_all();
                    }
                    Err(err) => {
                        self.set_status(&err, false, true);
                        self.rerender_active_view();
                    }
                }
            }
            WorkerEvent::SystemUpdated { result } => {
                self.busy_package.replace(None);
                match result {
                    Ok(msg) => {
                        self.set_status(&msg, false, false);
                        self.refresh_all();
                    }
                    Err(err) => {
                        self.set_status(&err, false, true);
                        self.rerender_active_view();
                    }
                }
            }
            WorkerEvent::ActionFinished { message, is_error, refresh } => {
                self.set_status(&message, false, is_error);
                if refresh {
                    self.refresh_all();
                } else {
                    self.rerender_active_view();
                }
            }
        }
    }

    fn rerender_active_view(self: &Rc<Self>) {
        if self.stack.visible_child_name().as_deref() == Some("detail")
            && let Some(detail) = self.active_detail.borrow().clone()
        {
            let media = self.active_media.borrow().clone();
            self.render_detail(&detail, media.as_ref());
            return;
        }
        let query = self.search_query.borrow().clone();
        if !query.trim().is_empty() {
            self.run_search(&query);
            return;
        }
        if self.is_collapsible_sidebar() {
            self.sidebar_toggle_btn.set_active(false);
            self.sidebar_scroll.set_visible(false);
        }
        self.render_current_category();
    }

    fn render_current_category(self: &Rc<Self>) {
        let cat = self.category.get();
        match cat {
            Category::Updates => {
                self.stack.set_visible_child_name("updates");
                self.render_updates();
            }
            Category::Installed => {
                self.stack.set_visible_child_name("browse");
                let items = self.installed_apps.borrow().clone();
                let count = items.len();
                self.render_cards_page(
                    "Installed",
                    &format!("{count} explicitly installed packages & apps"),
                    false,
                    &items,
                    "No explicitly installed packages found",
                );
            }
            other => {
                self.stack.set_visible_child_name("browse");
                self.render_curated(other);
            }
        }
    }

    fn render_curated(self: &Rc<Self>, category: Category) {
        let items = self.index.borrow().curated_for(category);
        let count = items.len();
        let (subtitle, empty_text) = match category {
            Category::MicrosoftStore => (
                format!("{count} official Microsoft Store apps · Use search bar for full live Store catalog"),
                "No Microsoft Store apps found",
            ),
            Category::GooglePlay => (
                format!("{count} installed mobile app{}", if count == 1 { "" } else { "s" }),
                "No Google Play apps installed yet — open Google Play Store above to sign in and install apps",
            ),
            _ => (format!("{count} curated desktop apps"), "No apps available in this category"),
        };
        self.render_cards_page(category.label(), &subtitle, category == Category::Featured, &items, empty_text);
    }

    fn build_msstore_hero(self: &Rc<Self>) -> gtk::Box {
        let hero = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        hero.add_css_class("store-hero");
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
        self.hero_top.replace(Some(top.clone()));
        top.append(&showcase::build_oem_icon_widget(
            "org.neodesk.MicrosoftStore",
            "microsoft-store",
            44,
            "store-icon-tile-lg",
        ));
        let col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .label("Microsoft Store")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        title.add_css_class("store-hero-title");
        let signed = self.ms_account.borrow().clone();
        let sub_text = match &signed {
            Some(acct) => {
                format!("Signed in as {acct} · Apps from the Microsoft Store integrate directly into Applications")
            }
            None => "Browse and install apps from the Microsoft Store directly into Applications".to_owned(),
        };
        let sub =
            gtk::Label::builder().label(&sub_text).xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).build();
        sub.add_css_class("store-hero-sub");
        col.append(&title);
        col.append(&sub);
        top.append(&col);
        hero.append(&top);

        let actions =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::Start).build();
        self.hero_actions.replace(Some(actions.clone()));
        let open_ms = gtk::Button::with_label("Open Microsoft Store");
        open_ms.add_css_class("store-primary-btn");
        open_ms.connect_clicked(|_| {
            let _ = neodesk_core::launching::spawn_here(&["neodesk-store".to_owned(), "--msstore-app".to_owned()]);
        });
        actions.append(&open_ms);
        if signed.is_some() {
            let badge = pill("Microsoft Account Connected", Some("installed"));
            actions.append(&badge);
        } else {
            let sign_in = gtk::Button::with_label("Sign in with Microsoft");
            sign_in.add_css_class("store-secondary-btn");
            let weak = Rc::downgrade(self);
            sign_in.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.run_store_action(
                        "Opening browser for Microsoft Account OAuth sign-in…",
                        vec!["neodesk".to_owned(), "accounts".to_owned(), "sign-in".to_owned(), "microsoft".to_owned()],
                        "Signed in with your Microsoft Account".to_owned(),
                        true,
                    );
                }
            });
            actions.append(&sign_in);
        }
        hero.append(&actions);
        hero
    }

    fn build_google_play_hero(self: &Rc<Self>) -> gtk::Box {
        let hero = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        hero.add_css_class("store-hero");
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
        self.hero_top.replace(Some(top.clone()));
        top.append(&showcase::build_oem_icon_widget(
            "org.neodesk.GooglePlayStore",
            "google-play-store",
            44,
            "store-icon-tile-lg",
        ));
        let col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .label("Google Play Store")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        title.add_css_class("store-hero-title");
        let sub = gtk::Label::builder()
            .label("Sign in with Google to install Android apps & games — every installed app automatically appears natively in Applications")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        sub.add_css_class("store-hero-sub");
        col.append(&title);
        col.append(&sub);
        top.append(&col);
        hero.append(&top);

        let actions =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::Start).build();
        self.hero_actions.replace(Some(actions.clone()));
        let open_btn = gtk::Button::with_label("Open Google Play Store");
        open_btn.add_css_class("store-primary-btn");
        let weak = Rc::downgrade(self);
        open_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.run_store_action(
                    "Starting Google Play Store…",
                    vec!["neodesk-compat".to_owned(), "--play-store".to_owned()],
                    "Google Play Store launched — installed apps will sync automatically".to_owned(),
                    true,
                );
            }
        });
        let certify_btn = gtk::Button::with_label("Certify Device");
        certify_btn.add_css_class("store-secondary-btn");
        certify_btn
            .set_tooltip_text(Some("Copy Google Play Services Framework ID & open Google Play Protect registration"));
        let weak = Rc::downgrade(self);
        certify_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.run_store_action(
                    "Reading Google Play Services Framework ID…",
                    vec!["neodesk-compat".to_owned(), "--certify-play-device".to_owned()],
                    String::new(),
                    false,
                );
            }
        });
        let sync_btn = gtk::Button::with_label("Sync Apps");
        sync_btn.add_css_class("store-secondary-btn");
        let weak = Rc::downgrade(self);
        sync_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.run_store_action(
                    "Syncing installed Google Play apps into Applications…",
                    vec!["neodesk-compat".to_owned(), "--sync-android".to_owned()],
                    "Synced installed Google Play apps".to_owned(),
                    true,
                );
            }
        });
        actions.append(&open_btn);
        actions.append(&certify_btn);
        actions.append(&sync_btn);
        hero.append(&actions);
        hero
    }

    fn render_cards_page(
        self: &Rc<Self>,
        title: &str,
        subtitle: &str,
        show_hero: bool,
        items: &[AppEntry],
        empty_text: &str,
    ) {
        clear_box(&self.browse_box);
        self.active_flow.replace(None);
        self.editorial_grid.replace(None);
        self.hero_top.replace(None);
        self.hero_actions.replace(None);
        if show_hero {
            self.browse_box.append(&self.build_editorial_stories(items));
        } else if self.category.get() == Category::MicrosoftStore {
            self.browse_box.append(&self.build_msstore_hero());
        } else if self.category.get() == Category::GooglePlay {
            self.browse_box.append(&self.build_google_play_hero());
        }

        let heading_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).margin_bottom(12).build();
        let heading = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .hexpand(true)
            .build();
        heading.add_css_class("store-page-title");
        let sub = gtk::Label::builder()
            .label(subtitle)
            .xalign(1.0)
            .valign(gtk::Align::End)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        sub.add_css_class("store-page-sub");
        heading_row.append(&heading);
        heading_row.append(&sub);
        self.browse_box.append(&heading_row);

        if items.is_empty() {
            let empty = gtk::Label::builder().label(empty_text).halign(gtk::Align::Center).wrap(true).build();
            empty.add_css_class("store-empty");
            self.browse_box.append(&empty);
            self.sync_responsive_widgets();
            return;
        }

        let cols = responsive::store_grid_columns(self.content_viewport_width());
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(cols)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        for item in items {
            let card = self.build_card(item);
            flow.insert(&card, -1);
        }
        self.active_flow.replace(Some(flow.clone()));
        self.browse_box.append(&flow);
        self.sync_responsive_widgets();
    }

    fn build_editorial_stories(self: &Rc<Self>, featured_items: &[AppEntry]) -> gtk::Box {
        let grid = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(14)
            .homogeneous(true)
            .margin_bottom(20)
            .build();
        self.editorial_grid.replace(Some(grid.clone()));
        for story in showcase::EDITORIAL_STORIES {
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .css_classes(["store-editorial-card", story.style_class])
                .build();
            card.append(
                &gtk::Label::builder()
                    .label(story.eyebrow)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .css_classes(["store-editorial-eyebrow"])
                    .build(),
            );
            card.append(
                &gtk::Label::builder()
                    .label(story.title)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .css_classes(["store-editorial-title"])
                    .build(),
            );
            card.append(
                &gtk::Label::builder()
                    .label(story.subtitle)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .css_classes(["store-editorial-sub"])
                    .build(),
            );
            let icons_row = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(false)
                .column_spacing(10)
                .row_spacing(8)
                .min_children_per_line(1)
                .max_children_per_line(6)
                .margin_top(6)
                .build();
            for ic in story.icon_names {
                icons_row.insert(&showcase::build_oem_icon_widget(ic, ic, 34, "store-icon-tile"), -1);
            }
            card.append(&icons_row);
            if let Some(target) = featured_items.iter().find(|e| e.package == story.target_package) {
                self.attach_detail_click(&card, target);
            }
            grid.append(&card);
        }
        grid
    }

    fn build_card(self: &Rc<Self>, entry: &AppEntry) -> gtk::Box {
        let card = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).hexpand(true).build();
        card.add_css_class("store-card");

        let icon_tile = showcase::build_oem_icon_widget(&entry.icon, &entry.package, 36, "store-icon-tile");
        card.append(&icon_tile);

        let info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let title_lbl = gtk::Label::builder()
            .label(&entry.title)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .hexpand(true)
            .build();
        title_lbl.add_css_class("store-app-title");
        top_row.append(&title_lbl);
        if let Some(badge) = status_pill(entry) {
            top_row.append(&badge);
        }
        info.append(&top_row);

        let prof = showcase::profile_for(&entry.package);
        let live_rating = self.odrs_ratings.borrow().get_for_entry(entry).cloned();
        if prof.is_some() || live_rating.is_some() {
            let meta_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
            if let Some(prof) = prof {
                meta_row.append(
                    &gtk::Label::builder()
                        .label(prof.developer)
                        .xalign(0.0)
                        .ellipsize(pango::EllipsizeMode::End)
                        .width_chars(1)
                        .css_classes(["store-dev-line"])
                        .build(),
                );
            }
            if let Some(rating) = live_rating {
                let lbl = format!("\u{2605} {:.1} ({})", rating.average, odrs::format_thousands(rating.total));
                meta_row.append(&gtk::Label::builder().label(lbl).xalign(0.0).css_classes(["store-stars"]).build());
            }
            info.append(&meta_row);
        }

        let desc = gtk::Label::builder()
            .label(&entry.summary)
            .xalign(0.0)
            .lines(2)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        desc.add_css_class("store-app-summary");
        info.append(&desc);
        card.append(&info);

        card.append(&self.build_card_action(entry));
        self.attach_detail_click(&info, entry);
        self.attach_detail_click(&icon_tile, entry);
        card
    }

    fn build_card_action(self: &Rc<Self>, entry: &AppEntry) -> gtk::Button {
        let is_busy = self.busy_package.borrow().as_deref() == Some(entry.package.as_str());
        let any_busy = self.busy_package.borrow().is_some();
        let btn = if is_busy {
            let b = gtk::Button::with_label(if entry.installed { "Removing…" } else { "Installing…" });
            b.add_css_class("store-secondary-btn");
            b.set_sensitive(false);
            b
        } else if entry.installed {
            let b = gtk::Button::with_label("Open");
            b.add_css_class("store-secondary-btn");
            let (weak, e) = (Rc::downgrade(self), entry.clone());
            b.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.launch_app(&e, None);
                }
            });
            b
        } else {
            let b = gtk::Button::with_label("Install");
            b.add_css_class("store-primary-btn");
            b.set_sensitive(!any_busy);
            let (weak, e) = (Rc::downgrade(self), entry.clone());
            b.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.run_install(&e);
                }
            });
            b
        };
        btn.set_valign(gtk::Align::Center);
        btn
    }

    fn attach_detail_click(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, entry: &AppEntry) {
        let click = gtk::GestureClick::new();
        let (weak, e) = (Rc::downgrade(self), entry.clone());
        click.connect_released(move |_, _, _, _| {
            if let Some(store) = weak.upgrade() {
                store.open_detail(&e);
            }
        });
        widget.add_controller(click);
    }

    fn render_detail(self: &Rc<Self>, detail: &PackageDetail, media: Option<&AppStorefrontMedia>) {
        clear_box(&self.detail_box);
        self.detail_header.replace(None);
        self.detail_meta_flow.replace(None);
        let profile = showcase::profile_for(&detail.entry.package);
        let header = self.build_detail_header(detail, profile, media);
        self.detail_header.replace(Some(header.clone()));
        self.detail_box.append(&header);
        if let Some(m) = media
            && !m.screenshots.is_empty()
        {
            self.detail_box.append(&self.build_screenshots_gallery(&detail.entry.title, &m.screenshots));
        }
        self.detail_box.append(&build_detail_about(detail, profile));
        let meta = build_detail_meta(detail, profile);
        self.detail_meta_flow.replace(Some(meta.clone()));
        self.detail_box.append(&meta);
        if let Some(m) = media
            && let Some(ratings_section) = build_detail_ratings(m)
        {
            self.detail_box.append(&ratings_section);
        }
        if let Some(extra) = build_detail_extra(detail) {
            self.detail_box.append(&extra);
        }
        self.sync_responsive_widgets();
    }

    fn build_screenshots_gallery(self: &Rc<Self>, app_title: &str, screenshots: &[odrs::CachedScreenshot]) -> gtk::Box {
        let section = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_bottom(16).build();
        section.add_css_class("store-detail-card");
        section
            .append(&gtk::Label::builder().label("SCREENSHOTS").xalign(0.0).css_classes(["store-meta-label"]).build());

        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        let strip = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        for shot in screenshots {
            let pic = gtk::Picture::for_filename(&shot.path);
            pic.set_content_fit(gtk::ContentFit::Cover);
            pic.set_size_request(320, 196);
            pic.set_can_shrink(true);
            let btn = gtk::Button::builder().child(&pic).overflow(gtk::Overflow::Hidden).build();
            btn.add_css_class("store-preview-slide");
            if !shot.caption.is_empty() {
                btn.set_tooltip_text(Some(&shot.caption));
            }
            let parent = self.window.clone();
            let path = shot.path.clone();
            let caption = if shot.caption.is_empty() { app_title.to_owned() } else { shot.caption.clone() };
            btn.connect_clicked(move |_| {
                open_screenshot_lightbox(&parent, &caption, &path);
            });
            strip.append(&btn);
        }
        scroller.set_child(Some(&strip));
        section.append(&scroller);
        section
    }

    fn build_detail_header(
        self: &Rc<Self>,
        detail: &PackageDetail,
        profile: Option<&showcase::StorefrontProfile>,
        media: Option<&AppStorefrontMedia>,
    ) -> gtk::Box {
        let entry = &detail.entry;

        let top_card =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(18).margin_bottom(16).build();
        top_card.add_css_class("store-detail-card");
        top_card.append(&showcase::build_oem_icon_widget(&entry.icon, &entry.package, 56, "store-icon-tile-lg"));

        let heading_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(5)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .label(&entry.title)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        title.add_css_class("store-detail-title");
        heading_col.append(&title);

        let age_rating = media.and_then(|m| m.age_rating.as_deref());
        let rating = media.and_then(|m| m.rating.as_ref());
        if profile.is_some() || age_rating.is_some() || rating.is_some() {
            let sub = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
            if let Some(prof) = profile {
                sub.append(
                    &gtk::Label::builder()
                        .label(prof.developer)
                        .xalign(0.0)
                        .ellipsize(pango::EllipsizeMode::End)
                        .width_chars(1)
                        .css_classes(["store-dev-line"])
                        .build(),
                );
            }
            if let Some(r) = rating {
                let lbl = format!("\u{2605} {:.1} ({})", r.average, odrs::format_thousands(r.total));
                sub.append(&gtk::Label::builder().label(lbl).xalign(0.0).css_classes(["store-stars"]).build());
            }
            if let Some(age) = age_rating {
                sub.append(&gtk::Label::builder().label(age).xalign(0.0).css_classes(["store-pill"]).build());
            }
            heading_col.append(&sub);
        }

        let pills = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(6)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .build();
        let pkg_pill = pill(&entry.package, None);
        pkg_pill.set_halign(gtk::Align::Start);
        pills.insert(&pkg_pill, -1);
        let src_pill = pill(entry.source.badge(), None);
        src_pill.set_halign(gtk::Align::Start);
        pills.insert(&src_pill, -1);
        if entry.installed {
            let (lbl, cls) =
                if entry.system { ("Protected System Package", "system") } else { ("Installed", "installed") };
            let inst_pill = pill(lbl, Some(cls));
            inst_pill.set_halign(gtk::Align::Start);
            pills.insert(&inst_pill, -1);
        }
        heading_col.append(&pills);
        top_card.append(&heading_col);
        top_card.append(&self.build_detail_actions(detail));
        top_card
    }

    fn build_detail_actions(self: &Rc<Self>, detail: &PackageDetail) -> gtk::Box {
        let entry = &detail.entry;
        let is_busy = self.busy_package.borrow().as_deref() == Some(entry.package.as_str());
        let any_busy = self.busy_package.borrow().is_some();

        let actions =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
        if entry.installed {
            if let Some(desktop) = &detail.desktop_id {
                let open_btn = gtk::Button::with_label("Open");
                open_btn.add_css_class("store-primary-btn");
                let (weak, e, d) = (Rc::downgrade(self), entry.clone(), desktop.clone());
                open_btn.connect_clicked(move |_| {
                    if let Some(store) = weak.upgrade() {
                        store.launch_app(&e, Some(&d));
                    }
                });
                actions.append(&open_btn);
            }
            if !entry.system {
                let remove_btn = gtk::Button::with_label(if is_busy { "Removing…" } else { "Uninstall" });
                remove_btn.add_css_class("store-danger-btn");
                remove_btn.set_sensitive(!any_busy);
                let (weak, e) = (Rc::downgrade(self), entry.clone());
                remove_btn.connect_clicked(move |_| {
                    if let Some(store) = weak.upgrade() {
                        store.run_remove(&e);
                    }
                });
                actions.append(&remove_btn);
            }
        } else {
            let install_btn = gtk::Button::with_label(if is_busy { "Installing…" } else { "Install" });
            install_btn.add_css_class("store-primary-btn");
            install_btn.set_sensitive(!any_busy);
            let (weak, e) = (Rc::downgrade(self), entry.clone());
            install_btn.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.run_install(&e);
                }
            });
            actions.append(&install_btn);
        }
        actions
    }

    fn render_updates(self: &Rc<Self>) {
        clear_box(&self.updates_box);
        self.updates_header.replace(None);
        let updates = self.updates.borrow().clone();

        let header =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).margin_bottom(16).build();
        header.add_css_class("store-detail-card");
        self.updates_header.replace(Some(header.clone()));
        let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
        let title = gtk::Label::builder()
            .label(if updates.is_empty() {
                "Your system is up to date".to_owned()
            } else {
                format!("{} update{} available", updates.len(), if updates.len() == 1 { "" } else { "s" })
            })
            .xalign(0.0)
            .wrap(true)
            .build();
        title.add_css_class("store-page-title");
        let sub = gtk::Label::builder()
            .label("One-click updates for NeoDesk OS, security patches, system packages, apps, and device firmware.")
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("store-page-sub");
        text_col.append(&title);
        text_col.append(&sub);
        header.append(&text_col);

        let check_btn = gtk::Button::with_label("Check again");
        check_btn.add_css_class("store-secondary-btn");
        check_btn.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(self);
        check_btn.connect_clicked(move |_| {
            if let Some(store) = weak.upgrade() {
                store.refresh_all();
            }
        });
        header.append(&check_btn);

        if !updates.is_empty() {
            let update_all = gtk::Button::with_label("Update All");
            update_all.add_css_class("store-primary-btn");
            update_all.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            update_all.connect_clicked(move |_| {
                if let Some(store) = weak.upgrade() {
                    store.start_system_update();
                }
            });
            header.append(&update_all);
        }
        self.updates_box.append(&header);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        for upd in &updates {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
            row.add_css_class("store-update-row");
            let name = gtk::Label::builder()
                .label(&upd.package)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .hexpand(true)
                .build();
            name.add_css_class("store-app-title");
            let ver = gtk::Label::builder()
                .label(format!("{} \u{2192} {}", upd.old_version, upd.new_version))
                .xalign(1.0)
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(24)
                .build();
            ver.add_css_class("store-pill");
            row.append(&name);
            row.append(&ver);
            list.append(&row);
        }
        self.updates_box.append(&list);
        self.sync_responsive_widgets();
    }
}

fn build_header() -> (gtk::HeaderBar, gtk::Button, gtk::ToggleButton, gtk::Button, gtk::SearchEntry) {
    let header = gtk::HeaderBar::new();
    let back_btn = gtk::Button::from_icon_name("go-previous-symbolic");
    back_btn.set_tooltip_text(Some("Back"));
    back_btn.update_property(&[gtk::accessible::Property::Label("Back")]);
    back_btn.set_visible(false);
    header.pack_start(&back_btn);

    let sidebar_toggle_btn = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Toggle Categories Sidebar")
        .visible(false)
        .build();
    sidebar_toggle_btn.update_property(&[gtk::accessible::Property::Label("Toggle categories sidebar")]);
    header.pack_start(&sidebar_toggle_btn);

    let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Refresh Catalog & Updates"));
    refresh_btn.update_property(&[gtk::accessible::Property::Label("Refresh")]);
    header.pack_start(&refresh_btn);

    let search_entry =
        gtk::SearchEntry::builder().placeholder_text("Search Apps & Packages…").hexpand(true).width_chars(8).build();
    search_entry.add_css_class("store-search");
    search_entry.update_property(&[gtk::accessible::Property::Label("Search apps and packages")]);
    header.set_title_widget(Some(&search_entry));
    (header, back_btn, sidebar_toggle_btn, refresh_btn, search_entry)
}

fn build_sidebar() -> (gtk::ScrolledWindow, Vec<(Category, gtk::Button)>, gtk::Label, gtk::Label) {
    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .hexpand(false)
        .width_request(SIDEBAR_WIDTH)
        .build();
    sidebar_scroll.set_hexpand_set(true);
    sidebar_scroll.set_hexpand(false);
    let sidebar = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(false).build();
    sidebar.set_hexpand_set(true);
    sidebar.set_hexpand(false);
    sidebar.add_css_class("store-sidebar");

    let discover_hdr = gtk::Label::builder().label("DISCOVER").xalign(0.0).build();
    discover_hdr.add_css_class("store-section-header");
    sidebar.append(&discover_hdr);

    let mut nav_buttons = Vec::new();
    for cat in Category::DISCOVER {
        let (btn, _) = build_nav_button(cat, false);
        sidebar.append(&btn);
        nav_buttons.push((cat, btn));
    }

    let stores_hdr = gtk::Label::builder().label("APP STORES").xalign(0.0).build();
    stores_hdr.add_css_class("store-section-header");
    sidebar.append(&stores_hdr);

    for cat in Category::STORES {
        let (btn, _) = build_nav_button(cat, false);
        sidebar.append(&btn);
        nav_buttons.push((cat, btn));
    }

    let library_hdr = gtk::Label::builder().label("LIBRARY").xalign(0.0).build();
    library_hdr.add_css_class("store-section-header");
    sidebar.append(&library_hdr);

    let (installed_btn, installed_badge) = build_nav_button(Category::Installed, false);
    sidebar.append(&installed_btn);
    nav_buttons.push((Category::Installed, installed_btn));

    let (updates_btn, updates_badge) = build_nav_button(Category::Updates, true);
    sidebar.append(&updates_btn);
    nav_buttons.push((Category::Updates, updates_btn));

    sidebar_scroll.set_child(Some(&sidebar));
    (sidebar_scroll, nav_buttons, installed_badge, updates_badge)
}

fn build_status_bar() -> (gtk::Box, gtk::Spinner, gtk::Label) {
    let status_bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    status_bar.add_css_class("store-status-bar");
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let status_label = gtk::Label::builder()
        .label("Loading App Store Catalog…")
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .hexpand(true)
        .build();
    status_bar.append(&spinner);
    status_bar.append(&status_label);
    (status_bar, spinner, status_label)
}

fn pill(text: &str, extra: Option<&str>) -> gtk::Label {
    let lbl = gtk::Label::new(Some(text));
    lbl.add_css_class("store-pill");
    if let Some(cls) = extra {
        lbl.add_css_class(cls);
    }
    lbl
}

fn format_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn friendly_developer(entry: &AppEntry) -> &'static str {
    match entry.source {
        PackageSource::MicrosoftStore => "Microsoft Store",
        PackageSource::AndroidPlay => "Google Play",
        PackageSource::MacApp => "Desktop App",
        PackageSource::Flatpak => "Flathub",
        PackageSource::VendorDirect | PackageSource::CompatStorefront => "Official Publisher",
        PackageSource::ArchRepo if entry.repo == "neodesk" => "NeoDesk",
        PackageSource::ArchRepo | PackageSource::ArchForeign => "Community",
    }
}

fn status_pill(entry: &AppEntry) -> Option<gtk::Label> {
    if entry.installed {
        Some(pill(
            if entry.system { "System" } else { "Installed" },
            Some(if entry.system { "system" } else { "installed" }),
        ))
    } else {
        None
    }
}

fn build_detail_about(detail: &PackageDetail, profile: Option<&showcase::StorefrontProfile>) -> gtk::Box {
    let entry = &detail.entry;
    let desc_card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_bottom(16).build();
    desc_card.add_css_class("store-detail-card");
    let about_hdr = gtk::Label::builder().label("ABOUT").xalign(0.0).build();
    about_hdr.add_css_class("store-meta-label");
    desc_card.append(&about_hdr);
    let fallback = if entry.summary.is_empty() { "No description available." } else { entry.summary.as_str() };
    let body_text = profile.map_or(fallback, |p| p.description);
    let desc_lbl = gtk::Label::builder().label(body_text).xalign(0.0).wrap(true).selectable(true).build();
    desc_card.append(&desc_lbl);
    if !detail.url.is_empty() {
        let url_lbl = gtk::Label::builder()
            .label(&detail.url)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(36)
            .width_chars(1)
            .xalign(0.0)
            .build();
        let url_btn =
            gtk::Button::builder().child(&url_lbl).tooltip_text(&detail.url).halign(gtk::Align::Start).build();
        url_btn.add_css_class("store-secondary-btn");
        let url = detail.url.clone();
        url_btn.connect_clicked(move |_| {
            let mut run = |argv: &[String]| neodesk_core::launching::spawn_here(argv);
            let _ = neodesk_core::launching::open_target(&url, &mut run);
        });
        desc_card.append(&url_btn);
    }
    desc_card
}

fn build_detail_meta(detail: &PackageDetail, profile: Option<&showcase::StorefrontProfile>) -> gtk::FlowBox {
    let entry = &detail.entry;
    let meta_grid = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(12)
        .row_spacing(12)
        .margin_bottom(16)
        .build();
    let mut meta_items: Vec<(&str, &str)> =
        vec![("DEVELOPER", profile.map_or_else(|| friendly_developer(entry), |p| p.developer))];
    if !entry.version.is_empty() {
        meta_items.push(("VERSION", entry.version.as_str()));
    }
    meta_items
        .push(("DOWNLOAD SIZE", if detail.download_size.is_empty() { "—" } else { detail.download_size.as_str() }));
    meta_items
        .push(("INSTALLED SIZE", if detail.installed_size.is_empty() { "—" } else { detail.installed_size.as_str() }));
    for (label, value) in meta_items {
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
        cell.add_css_class("store-detail-meta-tile");
        let k = gtk::Label::builder().label(label).xalign(0.0).build();
        k.add_css_class("store-meta-label");
        let v = gtk::Label::builder().label(value).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        v.add_css_class("store-meta-value");
        cell.append(&k);
        cell.append(&v);
        meta_grid.insert(&cell, -1);
    }
    meta_grid
}

#[allow(clippy::too_many_lines)]
fn build_detail_ratings(media: &AppStorefrontMedia) -> Option<gtk::Box> {
    let rating = media.rating.as_ref()?;
    if rating.total == 0 {
        return None;
    }
    let section = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_bottom(16).build();
    section.add_css_class("store-detail-card");
    section.append(
        &gtk::Label::builder().label("RATINGS & REVIEWS").xalign(0.0).css_classes(["store-meta-label"]).build(),
    );

    let summary_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(20).build();
    let score_col =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
    score_col.append(
        &gtk::Label::builder()
            .label(format!("{:.1}", rating.average))
            .xalign(0.0)
            .css_classes(["store-rating-big"])
            .build(),
    );
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = u8::try_from(rating.average.round().clamp(1.0, 5.0) as u64).unwrap_or(5);
    score_col.append(
        &gtk::Label::builder().label(odrs::stars_glyph(rounded)).xalign(0.0).css_classes(["store-stars"]).build(),
    );
    let count_lbl = format!(
        "{} {} · {}",
        odrs::format_thousands(rating.total),
        if rating.total == 1 { "rating" } else { "ratings" },
        media.rating_source
    );
    score_col.append(&gtk::Label::builder().label(count_lbl).xalign(0.0).css_classes(["store-dev-line"]).build());
    summary_row.append(&score_col);

    // Show genuine per-star histogram bars when star breakdown counts are present (ODRS).
    let stars_sum: u64 = rating.stars.iter().sum();
    if stars_sum > 0 {
        let bars_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        for star_idx in (0..5).rev() {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
            row.append(
                &gtk::Label::builder()
                    .label(format!("{} \u{2605}", star_idx + 1))
                    .width_chars(3)
                    .xalign(1.0)
                    .css_classes(["store-dev-line"])
                    .build(),
            );
            let bar = gtk::ProgressBar::new();
            bar.add_css_class("store-rating-bar");
            bar.set_hexpand(true);
            bar.set_valign(gtk::Align::Center);
            #[allow(clippy::cast_precision_loss)]
            bar.set_fraction((rating.stars[star_idx] as f64) / (stars_sum as f64));
            row.append(&bar);
            row.append(
                &gtk::Label::builder()
                    .label(odrs::format_thousands(rating.stars[star_idx]))
                    .width_chars(5)
                    .xalign(1.0)
                    .css_classes(["store-dev-line"])
                    .build(),
            );
            bars_col.append(&row);
        }
        summary_row.append(&bars_col);
    }
    section.append(&summary_row);

    for rev in media.reviews.iter().take(6) {
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        card.add_css_class("store-review-card");
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        top.append(
            &gtk::Label::builder()
                .label(odrs::stars_glyph(rev.rating))
                .xalign(0.0)
                .css_classes(["store-stars"])
                .build(),
        );
        if !rev.summary.is_empty() {
            top.append(
                &gtk::Label::builder()
                    .label(&rev.summary)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .hexpand(true)
                    .css_classes(["store-app-title"])
                    .build(),
            );
        }
        let meta = match (rev.author.as_str(), rev.date.as_str()) {
            (a, d) if !d.is_empty() => format!("{a} · {d}"),
            (a, _) => a.to_owned(),
        };
        top.append(&gtk::Label::builder().label(meta).xalign(1.0).css_classes(["store-dev-line"]).build());
        card.append(&top);
        if !rev.description.is_empty() {
            card.append(
                &gtk::Label::builder()
                    .label(&rev.description)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .css_classes(["store-app-summary"])
                    .build(),
            );
        }
        section.append(&card);
    }
    Some(section)
}

fn open_screenshot_lightbox(parent: &gtk::ApplicationWindow, title: &str, path: &std::path::Path) {
    let win = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(title)
        .default_width(960)
        .default_height(640)
        .build();
    win.add_css_class("store-lightbox");
    let pic = gtk::Picture::for_filename(path);
    pic.set_content_fit(gtk::ContentFit::Contain);
    pic.set_can_shrink(true);
    pic.set_hexpand(true);
    pic.set_vexpand(true);
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    container.append(&pic);
    win.set_child(Some(&container));
    let keys = gtk::EventControllerKey::new();
    let w_close = win.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            w_close.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    win.present();
}

fn build_detail_extra(detail: &PackageDetail) -> Option<gtk::Box> {
    if detail.licenses.is_empty() && detail.depends_on.is_empty() {
        return None;
    }
    let extra_card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    extra_card.add_css_class("store-detail-card");
    if !detail.licenses.is_empty() {
        let lic_hdr = gtk::Label::builder().label("LICENSE").xalign(0.0).build();
        lic_hdr.add_css_class("store-meta-label");
        let lic_val = gtk::Label::builder().label(&detail.licenses).xalign(0.0).wrap(true).build();
        extra_card.append(&lic_hdr);
        extra_card.append(&lic_val);
    }
    if !detail.depends_on.is_empty() {
        let dep_hdr = gtk::Label::builder()
            .label(format!("DEPENDENCIES ({})", detail.depends_on.len()))
            .xalign(0.0)
            .margin_top(6)
            .build();
        dep_hdr.add_css_class("store-meta-label");
        let dep_val = gtk::Label::builder().label(detail.depends_on.join(" · ")).xalign(0.0).wrap(true).build();
        dep_val.add_css_class("store-app-summary");
        extra_card.append(&dep_hdr);
        extra_card.append(&dep_val);
    }
    Some(extra_card)
}

fn build_nav_button(category: Category, accent_badge: bool) -> (gtk::Button, gtk::Label) {
    let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let icon = gtk::Image::from_icon_name(category.icon_name());
    let label = gtk::Label::builder()
        .label(category.label())
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .hexpand(true)
        .build();
    let badge = gtk::Label::new(None);
    badge.add_css_class("store-nav-badge");
    if accent_badge {
        badge.add_css_class("accent");
    }
    badge.set_visible(false);
    row.append(&icon);
    row.append(&label);
    row.append(&badge);
    let btn = gtk::Button::builder().child(&row).build();
    btn.add_css_class("store-nav-btn");
    btn.update_property(&[gtk::accessible::Property::Label(category.label())]);
    (btn, badge)
}

fn content_page() -> (gtk::ScrolledWindow, gtk::Box) {
    let scroller =
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_width(false).build();
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inner.add_css_class("store-content");
    scroller.set_child(Some(&inner));
    (scroller, inner)
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}
