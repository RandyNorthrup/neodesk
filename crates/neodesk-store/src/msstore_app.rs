// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Authentic Windows 11 **Microsoft Store** standalone GTK 4 application (`H264`, `H266`).
//!
//! Styled directly after Windows 11's Fluent / Mica Microsoft Store:
//! - Slim `76 px` left icon-over-label navigation rail (`Home`, `Apps`, `Gaming`, `Library`) with
//!   the signature left Fluent cyan active indicator bar (`#60CDFF`).
//! - Top Mica header with the 4-tile Microsoft Store shopping bag logo, centered pill search bar
//!   (`Search apps, games, and more`) querying `storeedgefd.dsx.mp.microsoft.com` live, and right
//!   circular Microsoft Account avatar popover (`Randy Northrup` / `Sign in`).
//! - Home page featuring a full-width Spotlight Hero Banner Carousel paired with 2 stacked promo
//!   spotlight tiles and vertical Fluent Store app cards (`Top free apps`, `Essential Microsoft &
//!   developer tools`, `Creative & media`).
//! - Full Product Detail Page (`Get` / `Install` / `Open` / `Uninstall`, live download progress,
//!   SHA-256 / FE3 verification badge, publisher, Package ID, and specs) and Library manager.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::helper;
use neodesk_core::responsive::{self, Density, Orientation, WidthTier};

use crate::catalog::{self, AppEntry, PackageSource, msstore};
use crate::showcase;

const DEFAULT_WIDTH: i32 = 1220;
const DEFAULT_HEIGHT: i32 = 780;
const SEARCH_DEBOUNCE_MS: u64 = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Home,
    Apps,
    Gaming,
    Library,
}

impl NavPage {
    const ALL: [Self; 4] = [Self::Home, Self::Apps, Self::Gaming, Self::Library];

    const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Apps => "Apps",
            Self::Gaming => "Gaming",
            Self::Library => "Library",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Home => "go-home-symbolic",
            Self::Apps => "view-app-grid-symbolic",
            Self::Gaming => "input-gaming-symbolic",
            Self::Library => "folder-download-symbolic",
        }
    }
}

enum MsWorkerEvent {
    Refreshed { installed: Vec<AppEntry>, account: Option<msstore::MsAccountInfo> },
    SearchResults { seq: u64, query: String, items: Vec<AppEntry> },
    PackageChanged { product_id: String, title: String, installed: bool, result: Result<(), String> },
    SignInFinished { ok: bool, message: String },
}

thread_local! {
    static ACTIVE_MSSTORE: RefCell<Option<(Weak<MsStoreWindow>, mpsc::Receiver<MsWorkerEvent>)>> = const { RefCell::new(None) };
}

fn wake_msstore_ui() {
    glib::MainContext::default().invoke(|| {
        ACTIVE_MSSTORE.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some((weak, rx)) = borrow.as_mut() else { return };
            let Some(win) = weak.upgrade() else {
                *borrow = None;
                return;
            };
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            drop(borrow);
            for ev in events {
                win.handle_event(ev);
            }
        });
    });
}

const MSSTORE_CSS: &str = r"
window.msstore-win {
    background: #202020;
    color: #ffffff;
}
window.msstore-win headerbar.ms-header {
    background: #202020;
    color: #ffffff;
    border-bottom: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    min-height: 54px;
    padding: 0 12px;
}
window.msstore-win headerbar.ms-header button {
    background: transparent;
    color: #e6e6e6;
    border: 1px solid transparent;
    border-radius: 6px;
    box-shadow: none;
    min-height: 32px;
    min-width: 32px;
    padding: 2px 8px;
}
window.msstore-win headerbar.ms-header button:hover {
    background: rgba(255, 255, 255, 0.08);
}
.ms-brand-title {
    font-size: 10.5pt;
    font-weight: 600;
    color: #f3f3f3;
}
entry.ms-search, searchentry.ms-search {
    background: #2d2d2d;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.09);
    border-bottom: 1px solid rgba(255, 255, 255, 0.22);
    border-radius: 6px;
    padding: 4px 12px;
    min-height: 34px;
    box-shadow: none;
}
searchentry.ms-search:focus-within {
    background: #1f1f1f;
    border-color: rgba(255, 255, 255, 0.12);
    border-bottom: 2px solid #60cdff;
}

window.msstore-win headerbar.ms-header menubutton.ms-avatar-btn > button,
menubutton.ms-avatar-btn > button,
button.ms-avatar-btn {
    background: #0067c0;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.22);
    border-radius: 999px;
    min-width: 34px;
    min-height: 34px;
    padding: 0 9px;
    font-weight: 700;
    font-size: 9.5pt;
    box-shadow: none;
}
window.msstore-win headerbar.ms-header menubutton.ms-avatar-btn > button:hover,
menubutton.ms-avatar-btn > button:hover,
button.ms-avatar-btn:hover {
    background: #1975c5;
    border-color: rgba(255, 255, 255, 0.35);
}
button.ms-signin-pill {
    background: rgba(255, 255, 255, 0.08);
    color: #f3f3f3;
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 999px;
    padding: 4px 14px;
    font-size: 9pt;
    font-weight: 600;
}
button.ms-signin-pill:hover {
    background: rgba(255, 255, 255, 0.14);
}
popover.ms-account-pop > contents {
    background: #2c2c2c;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 10px;
    padding: 16px;
    box-shadow: 0 16px 40px rgba(0, 0, 0, 0.55);
}
.ms-avatar-lg {
    background: linear-gradient(135deg, #0078d4, #005a9e);
    color: #ffffff;
    border-radius: 999px;
    min-width: 48px;
    min-height: 48px;
    font-size: 13pt;
    font-weight: 700;
}

.ms-rail {
    background: #202020;
    padding: 8px 6px 12px 6px;
}
button.ms-rail-btn {
    background: transparent;
    color: rgba(255, 255, 255, 0.72);
    border: none;
    border-left: 3px solid transparent;
    border-radius: 6px;
    padding: 10px 4px;
    margin: 2px 0;
    min-width: 64px;
    box-shadow: none;
}
button.ms-rail-btn:hover {
    background: rgba(255, 255, 255, 0.06);
    color: #ffffff;
}
button.ms-rail-btn.active {
    background: rgba(255, 255, 255, 0.08);
    border-left: 3px solid #60cdff;
    color: #60cdff;
}
.ms-rail-lbl {
    font-size: 7.8pt;
    font-weight: 500;
}
.ms-rail-badge {
    font-size: 7pt;
    font-weight: 700;
    background: #60cdff;
    color: #0b1929;
    border-radius: 999px;
    padding: 0 5px;
    margin-top: 2px;
}

.ms-canvas {
    background: #272727;
    border-top-left-radius: 10px;
    border-top: 1px solid rgba(255, 255, 255, 0.06);
    border-left: 1px solid rgba(255, 255, 255, 0.06);
}
.ms-page {
    padding: 24px 28px 32px 28px;
}

.ms-hero-banner {
    border-radius: 12px;
    padding: 28px 30px;
    min-height: 292px;
    border: 1px solid rgba(255, 255, 255, 0.10);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
}
.ms-hero-banner.spot-0 {
    background: linear-gradient(125deg, #003c75 0%, #0067c0 42%, #132742 100%);
}
.ms-hero-banner.spot-1 {
    background: linear-gradient(125deg, #0e4a52 0%, #107c7d 45%, #16242b 100%);
}
.ms-hero-banner.spot-2 {
    background: linear-gradient(125deg, #2d1b54 0%, #5b32a8 46%, #1c192b 100%);
}
.ms-hero-banner.spot-3 {
    background: linear-gradient(125deg, #6b2d0a 0%, #c45112 46%, #291c15 100%);
}
.ms-promo-card {
    border-radius: 12px;
    padding: 18px 20px;
    border: 1px solid rgba(255, 255, 255, 0.09);
    min-height: 138px;
}
.ms-promo-card.promo-top {
    background: linear-gradient(135deg, #2b3442 0%, #1d222b 100%);
}
.ms-promo-card.promo-bottom {
    background: linear-gradient(135deg, #4b2814 0%, #241914 100%);
}
.ms-promo-card:hover {
    border-color: rgba(96, 205, 255, 0.45);
}

.ms-hero-chip {
    background: rgba(0, 0, 0, 0.36);
    color: #e6f4ff;
    border: 1px solid rgba(255, 255, 255, 0.16);
    border-radius: 999px;
    padding: 3px 10px;
    font-size: 8pt;
    font-weight: 600;
}
.ms-hero-title {
    font-size: 21pt;
    font-weight: 700;
    color: #ffffff;
}
.ms-hero-sub {
    font-size: 10pt;
    color: rgba(255, 255, 255, 0.84);
}
.ms-section-title {
    font-size: 14pt;
    font-weight: 600;
    color: #ffffff;
}
button.ms-see-all {
    background: transparent;
    border: none;
    color: #60cdff;
    font-size: 9.5pt;
    font-weight: 600;
    padding: 4px 8px;
    border-radius: 6px;
}
button.ms-see-all:hover {
    background: rgba(96, 205, 255, 0.10);
}

.ms-app-card {
    background: #2f2f2f;
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 10px;
    padding: 16px 14px 14px 14px;
    min-width: 170px;
}
.ms-app-card:hover {
    background: #383838;
    border-color: rgba(255, 255, 255, 0.16);
}
.ms-app-title {
    font-size: 10.5pt;
    font-weight: 600;
    color: #ffffff;
}
.ms-app-sub {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.62);
}
.ms-app-rating {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.78);
    font-weight: 600;
}
.ms-free-tag {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.72);
    font-weight: 500;
}
.ms-installed-tag {
    font-size: 8.5pt;
    color: #6ccb5f;
    font-weight: 600;
}

.ms-tile {
    border-radius: 14px;
    min-width: 64px;
    min-height: 64px;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.14);
}
.ms-tile-lg {
    border-radius: 18px;
    min-width: 96px;
    min-height: 96px;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.16);
}
.tile-blue { background: linear-gradient(145deg, #0078d4, #004e8c); }
.tile-teal { background: linear-gradient(145deg, #008272, #004b50); }
.tile-orange { background: linear-gradient(145deg, #d83b01, #8e2700); }
.tile-indigo { background: linear-gradient(145deg, #5865f2, #363e9e); }
.tile-purple { background: linear-gradient(145deg, #744da9, #492d72); }
.tile-green { background: linear-gradient(145deg, #107c10, #094c09); }
.tile-slate { background: linear-gradient(145deg, #3c4858, #222831); }

button.ms-get-btn {
    background: #60cdff;
    color: #0b1929;
    border: none;
    border-radius: 6px;
    padding: 7px 20px;
    font-weight: 600;
    font-size: 9.5pt;
    box-shadow: none;
}
button.ms-get-btn:hover {
    background: #77d4ff;
}
button.ms-get-btn:disabled {
    opacity: 0.55;
}
button.ms-get-sm {
    background: rgba(255, 255, 255, 0.09);
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 5px;
    padding: 4px 12px;
    font-size: 8.5pt;
    font-weight: 600;
    box-shadow: none;
}
button.ms-get-sm:hover {
    background: #60cdff;
    color: #0b1929;
    border-color: #60cdff;
}
button.ms-open-sm {
    background: #60cdff;
    color: #0b1929;
    border: none;
    border-radius: 5px;
    padding: 4px 12px;
    font-size: 8.5pt;
    font-weight: 600;
    box-shadow: none;
}
button.ms-secondary-btn {
    background: rgba(255, 255, 255, 0.08);
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 6px;
    padding: 7px 16px;
    font-weight: 600;
    font-size: 9.5pt;
    box-shadow: none;
}
button.ms-secondary-btn:hover {
    background: rgba(255, 255, 255, 0.14);
}
button.ms-dot {
    background: rgba(255, 255, 255, 0.30);
    border: none;
    border-radius: 999px;
    min-width: 8px;
    min-height: 8px;
    padding: 0;
}
button.ms-dot.active {
    background: #60cdff;
    min-width: 22px;
}

.ms-detail-card {
    background: #2f2f2f;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 24px 26px;
}
.ms-pub-link {
    color: #60cdff;
    font-weight: 600;
    font-size: 10pt;
}
.ms-trust-pill {
    background: rgba(96, 205, 255, 0.12);
    color: #9be0ff;
    border: 1px solid rgba(96, 205, 255, 0.25);
    border-radius: 999px;
    padding: 3px 11px;
    font-size: 8.5pt;
    font-weight: 600;
}
.ms-lib-row {
    background: #2f2f2f;
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 8px;
    padding: 12px 16px;
}
.ms-lib-row:hover {
    background: #363636;
}
.ms-status-bar {
    background: #1c1c1c;
    border-top: 1px solid rgba(255, 255, 255, 0.06);
    padding: 6px 18px;
    color: rgba(255, 255, 255, 0.72);
    font-size: 8.5pt;
}
.ms-status-bar.error {
    color: #ff99a4;
}
.ms-rail.ms-rail-horizontal {
    background: #202020;
    border-top: 1px solid rgba(255, 255, 255, 0.08);
    padding: 4px 8px 6px 8px;
}
.ms-rail.ms-rail-horizontal button.ms-rail-btn {
    border-left: none;
    border-top: 3px solid transparent;
    min-width: 0;
    padding: 6px 4px;
    margin: 0 2px;
}
.ms-rail.ms-rail-horizontal button.ms-rail-btn.active {
    border-left: none;
    border-top: 3px solid #60cdff;
    background: rgba(255, 255, 255, 0.08);
    color: #60cdff;
}
.ms-canvas.ms-canvas-flat {
    border-top-left-radius: 0;
    border-left: none;
}
window.msstore-win.density-compact button.ms-rail-btn {
    padding: 6px 4px;
}
window.msstore-win.orient-portrait .ms-page {
    padding: 18px 18px 24px 18px;
}
window.msstore-win.orient-portrait .ms-hero-banner {
    padding: 20px 20px;
    min-height: 220px;
}
window.msstore-win.orient-portrait .ms-hero-title {
    font-size: 17pt;
}
window.msstore-win.orient-portrait .ms-promo-card {
    padding: 14px 16px;
    min-height: 112px;
}
window.msstore-win.orient-portrait .ms-app-card {
    min-width: 0;
}
window.msstore-win.orient-portrait .ms-detail-card {
    padding: 18px 18px;
}
window.msstore-win.tier-compact headerbar.ms-header {
    min-height: 48px;
    padding: 0 8px;
}
window.msstore-win.tier-compact .ms-page {
    padding: 14px 14px 20px 14px;
}
window.msstore-win.tier-compact .ms-hero-banner {
    padding: 16px 16px;
    min-height: 184px;
}
window.msstore-win.tier-compact .ms-hero-title {
    font-size: 15pt;
}
window.msstore-win.tier-compact .ms-section-title {
    font-size: 12.5pt;
}
window.msstore-win.tier-compact .ms-app-card {
    min-width: 0;
    padding: 12px 12px;
}
window.msstore-win.tier-compact .ms-tile-lg {
    min-width: 72px;
    min-height: 72px;
}
window.msstore-win.tier-compact .ms-detail-card {
    padding: 16px 14px;
}
window.msstore-win.tier-compact .ms-lib-row {
    padding: 10px 12px;
}
window.msstore-win.tier-compact button.ms-signin-pill {
    padding: 3px 10px;
}
window.msstore-win flowboxchild {
    padding: 0;
    background: transparent;
    border: none;
    outline: none;
}
window.msstore-win flowboxchild:selected {
    background: transparent;
}
";

pub fn install_style(display: &gdk::Display) {
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(MSSTORE_CSS);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Authentic Windows 11 Microsoft Store application window (`H266`).
pub struct MsStoreWindow {
    window: gtk::ApplicationWindow,
    back_btn: gtk::Button,
    brand_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    account_slot: gtk::Box,
    body_row: gtk::Box,
    rail: gtk::Box,
    rail_spacer: gtk::Box,
    rail_buttons: RefCell<Vec<(NavPage, gtk::Button)>>,
    all_stores_btn: gtk::Button,
    lib_badge: gtk::Label,
    content_box: gtk::Box,
    content_scroll: gtk::ScrolledWindow,
    status_bar: gtk::Box,
    status_label: gtk::Label,
    spinner: gtk::Spinner,
    page: Cell<NavPage>,
    spotlight_idx: Cell<usize>,
    active_detail: RefCell<Option<AppEntry>>,
    installed_apps: RefCell<Vec<AppEntry>>,
    account: RefCell<Option<msstore::MsAccountInfo>>,
    busy_id: RefCell<Option<String>>,
    search_seq: Cell<u64>,
    search_timer: RefCell<Option<glib::SourceId>>,
    window_size: Cell<(i32, i32)>,
    rail_is_bottom: Cell<Option<bool>>,
    hero_grid: RefCell<Option<gtk::Box>>,
    promo_stack: RefCell<Option<gtk::Box>>,
    spotlight_mid: RefCell<Option<gtk::Box>>,
    detail_hero: RefCell<Option<gtk::Box>>,
    detail_pills: RefCell<Option<gtk::Box>>,
    detail_spec_rows: RefCell<Vec<(gtk::Box, gtk::Label)>>,
    lib_rows: RefCell<Vec<gtk::Box>>,
    active_flows: RefCell<Vec<gtk::FlowBox>>,
    tx: mpsc::Sender<MsWorkerEvent>,
}

impl MsStoreWindow {
    /// Open and present the standalone Windows 11 Microsoft Store window.
    pub fn open(app: &gtk::Application) {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Microsoft Store")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("msstore-win");

        let hdr = build_ms_header();
        window.set_titlebar(Some(&hdr.header));

        let rail_parts = build_ms_rail();

        let content_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(22).build();
        content_box.add_css_class("ms-page");
        let content_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .vexpand(true)
            .hexpand(true)
            .child(&content_box)
            .build();
        content_scroll.add_css_class("ms-canvas");

        let body_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).vexpand(true).build();
        body_row.append(&rail_parts.rail);
        body_row.append(&content_scroll);

        let (status_bar, spinner, status_label) = build_ms_status_bar();

        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        root.append(&body_row);
        root.append(&status_bar);
        window.set_child(Some(&root));

        let (tx, rx) = mpsc::channel();
        let store = Rc::new(Self {
            window: window.clone(),
            back_btn: hdr.back_btn,
            brand_lbl: hdr.brand_lbl,
            search_entry: hdr.search_entry,
            account_slot: hdr.account_slot,
            body_row,
            rail: rail_parts.rail,
            rail_spacer: rail_parts.spacer,
            rail_buttons: RefCell::new(rail_parts.buttons),
            all_stores_btn: rail_parts.all_stores_btn,
            lib_badge: rail_parts.lib_badge,
            content_box,
            content_scroll,
            status_bar,
            status_label,
            spinner,
            page: Cell::new(NavPage::Home),
            spotlight_idx: Cell::new(0),
            active_detail: RefCell::new(None),
            installed_apps: RefCell::new(Vec::new()),
            account: RefCell::new(None),
            busy_id: RefCell::new(None),
            search_seq: Cell::new(0),
            search_timer: RefCell::new(None),
            window_size: Cell::new((0, 0)),
            rail_is_bottom: Cell::new(None),
            hero_grid: RefCell::new(None),
            promo_stack: RefCell::new(None),
            spotlight_mid: RefCell::new(None),
            detail_hero: RefCell::new(None),
            detail_pills: RefCell::new(None),
            detail_spec_rows: RefCell::new(Vec::new()),
            lib_rows: RefCell::new(Vec::new()),
            active_flows: RefCell::new(Vec::new()),
            tx,
        });

        ACTIVE_MSSTORE.with(|slot| {
            slot.replace(Some((Rc::downgrade(&store), rx)));
        });

        store.wire_signals();
        store.wire_responsive_layout();
        store.highlight_rail(NavPage::Home);
        store.render_account_widget();
        store.render_current_page();
        store.refresh_async();

        let keep = Rc::clone(&store);
        window.connect_close_request(move |_| {
            ACTIVE_MSSTORE.with(|slot| {
                slot.borrow_mut().take();
            });
            drop(keep.busy_id.borrow());
            glib::Propagation::Proceed
        });
        window.present();
    }

    fn wire_responsive_layout(self: &Rc<Self>) {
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
            let w_weak = win.downgrade();
            let st = weak_map.clone();
            glib::idle_add_local_once(move || {
                if let (Some(store), Some(w_ref)) = (st.upgrade(), w_weak.upgrade()) {
                    let (w, h) = effective_window_dims(&w_ref);
                    store.apply_responsive_layout(w, h);
                }
            });
        });
    }

    fn effective_size(&self) -> (i32, i32) {
        let (w, h) = self.window_size.get();
        if w > 0 && h > 0 { (w, h) } else { (DEFAULT_WIDTH, DEFAULT_HEIGHT) }
    }

    fn content_viewport_width(&self) -> i32 {
        let (w, h) = self.effective_size();
        let rail_w = if is_bottom_rail(w, h) { 0 } else { 76 };
        let pad = if WidthTier::for_width(w) == WidthTier::Compact {
            28
        } else if Orientation::for_size(w, h) == Orientation::Portrait {
            36
        } else {
            56
        };
        (w - rail_w - pad).max(220)
    }

    fn apply_responsive_layout(&self, w: i32, h: i32) {
        if w <= 0 || h <= 0 || self.window_size.get() == (w, h) {
            return;
        }
        self.window_size.set((w, h));
        let tier = WidthTier::for_width(w);
        let density = Density::for_size(w, h);
        let orient = Orientation::for_size(w, h);
        for cls in responsive::ALL_LAYOUT_CLASSES {
            self.window.remove_css_class(cls);
        }
        self.window.add_css_class(tier.css_class());
        self.window.add_css_class(density.css_class());
        self.window.add_css_class(orient.css_class());

        // Show "Microsoft Store" brand text only when headerbar has ample room alongside search + account.
        self.brand_lbl.set_visible(w >= 760);
        let search_w = if w < 540 {
            (w - 290).clamp(96, 170)
        } else if w < 820 {
            (w - 320).clamp(150, 260)
        } else {
            responsive::centered_clamp_width(w, 220, 420, 220)
        };
        self.search_entry.set_width_request(search_w);
        self.search_entry.set_placeholder_text(Some(if w < 520 {
            "Search Store…"
        } else {
            "Search apps, games, and more"
        }));

        self.apply_rail_layout(is_bottom_rail(w, h));
        self.sync_active_page_layout();
    }

    fn apply_rail_layout(&self, bottom_rail: bool) {
        if self.rail_is_bottom.replace(Some(bottom_rail)) == Some(bottom_rail) {
            return;
        }
        let body_row = self.body_row.clone();
        let rail = self.rail.clone();
        let content_scroll = self.content_scroll.clone();
        if bottom_rail {
            self.body_row.set_orientation(gtk::Orientation::Vertical);
            self.rail.set_orientation(gtk::Orientation::Horizontal);
            self.rail.set_width_request(-1);
            self.rail.set_homogeneous(true);
            self.rail.add_css_class("ms-rail-horizontal");
            self.content_scroll.add_css_class("ms-canvas-flat");
            self.rail_spacer.set_visible(false);
        } else {
            self.body_row.set_orientation(gtk::Orientation::Horizontal);
            self.rail.set_orientation(gtk::Orientation::Vertical);
            self.rail.set_width_request(76);
            self.rail.set_homogeneous(false);
            self.rail.remove_css_class("ms-rail-horizontal");
            self.content_scroll.remove_css_class("ms-canvas-flat");
            self.rail_spacer.set_visible(true);
        }
        glib::idle_add_local_once(move || {
            if bottom_rail {
                body_row.reorder_child_after(&rail, Some(&content_scroll));
            } else {
                body_row.reorder_child_after(&rail, None::<&gtk::Widget>);
            }
        });
        for (_, btn) in self.rail_buttons.borrow().iter() {
            btn.set_hexpand(bottom_rail);
        }
        self.all_stores_btn.set_hexpand(bottom_rail);
    }

    fn sync_active_page_layout(&self) {
        let (w, h) = self.effective_size();
        let orient = Orientation::for_size(w, h);
        let stack_hero = orient == Orientation::Portrait || w < 860;

        if let Some(hero_grid) = self.hero_grid.borrow().as_ref() {
            hero_grid.set_orientation(if stack_hero {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
        }
        if let Some(promo_stack) = self.promo_stack.borrow().as_ref() {
            if stack_hero {
                promo_stack.set_width_request(-1);
                promo_stack.set_hexpand(true);
                let side_by_side = w >= 540;
                promo_stack.set_orientation(if side_by_side {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                });
                promo_stack.set_homogeneous(side_by_side);
            } else {
                promo_stack.set_orientation(gtk::Orientation::Vertical);
                promo_stack.set_homogeneous(false);
                promo_stack.set_width_request(310);
                promo_stack.set_hexpand(false);
            }
        }
        if let Some(mid) = self.spotlight_mid.borrow().as_ref() {
            let narrow = w < 520;
            mid.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            mid.set_spacing(if narrow { 12 } else { 18 });
        }
        if let Some(hero) = self.detail_hero.borrow().as_ref() {
            let narrow = w < 580;
            hero.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            hero.set_spacing(if narrow { 14 } else { 22 });
        }
        if let Some(pills) = self.detail_pills.borrow().as_ref() {
            pills.set_orientation(if w < 520 { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
        }
        for (row, kl) in self.detail_spec_rows.borrow().iter() {
            if w < 540 {
                row.set_orientation(gtk::Orientation::Vertical);
                row.set_spacing(2);
                kl.set_width_request(-1);
            } else {
                row.set_orientation(gtk::Orientation::Horizontal);
                row.set_spacing(14);
                kl.set_width_request(180);
            }
        }
        let lib_orient = if w < 520 { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
        for row in self.lib_rows.borrow().iter() {
            row.set_orientation(lib_orient);
        }
        let cols = msstore_grid_columns(self.content_viewport_width());
        for flow in self.active_flows.borrow().iter() {
            flow.set_min_children_per_line(1);
            flow.set_max_children_per_line(cols);
        }
    }

    fn wire_signals(self: &Rc<Self>) {
        for (nav, btn) in self.rail_buttons.borrow().iter() {
            let nav = *nav;
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade() {
                    win.navigate_to(nav);
                }
            });
        }

        let weak = Rc::downgrade(self);
        self.back_btn.connect_clicked(move |_| {
            if let Some(win) = weak.upgrade() {
                win.go_back();
            }
        });

        let weak = Rc::downgrade(self);
        self.search_entry.connect_search_changed(move |entry| {
            let Some(win) = weak.upgrade() else { return };
            let query = entry.text().to_string();
            if let Some(src) = win.search_timer.borrow_mut().take() {
                src.remove();
            }
            if query.trim().is_empty() {
                win.cancel_pending_search();
                win.active_detail.replace(None);
                win.back_btn.set_visible(false);
                win.render_current_page();
                return;
            }
            let weak_t = Rc::downgrade(&win);
            let src = glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                if let Some(win) = weak_t.upgrade() {
                    win.search_timer.borrow_mut().take();
                    win.run_live_search(&query);
                }
            });
            win.search_timer.replace(Some(src));
        });

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(win) = weak.upgrade() else { return glib::Propagation::Proceed };
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::f {
                win.search_entry.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape {
                win.go_back();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn cancel_pending_search(&self) {
        self.search_seq.set(self.search_seq.get().wrapping_add(1));
        if let Some(src) = self.search_timer.borrow_mut().take() {
            src.remove();
        }
    }

    fn navigate_to(self: &Rc<Self>, page: NavPage) {
        self.cancel_pending_search();
        self.page.set(page);
        self.active_detail.replace(None);
        self.back_btn.set_visible(false);
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        self.highlight_rail(page);
        self.content_scroll.vadjustment().set_value(0.0);
        self.render_current_page();
    }

    fn go_back(self: &Rc<Self>) {
        if self.active_detail.borrow().is_some() {
            self.active_detail.replace(None);
            let q = self.search_entry.text().to_string();
            if q.trim().is_empty() {
                self.cancel_pending_search();
                self.back_btn.set_visible(false);
                self.render_current_page();
            } else {
                self.run_live_search(&q);
            }
            return;
        }
        if !self.search_entry.text().is_empty() {
            self.cancel_pending_search();
            self.search_entry.set_text("");
            self.back_btn.set_visible(false);
            self.render_current_page();
        }
    }

    fn highlight_rail(&self, active: NavPage) {
        for (nav, btn) in self.rail_buttons.borrow().iter() {
            if *nav == active {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
    }

    fn set_status(&self, msg: &str, spinning: bool, is_error: bool) {
        self.status_label.set_label(msg);
        self.spinner.set_visible(spinning);
        self.spinner.set_spinning(spinning);
        if is_error {
            self.status_bar.add_css_class("error");
        } else {
            self.status_bar.remove_css_class("error");
        }
    }

    fn refresh_async(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let installed = msstore::list_installed_msstore();
            let account = msstore::linked_microsoft_account_info();
            let _ = tx.send(MsWorkerEvent::Refreshed { installed, account });
            wake_msstore_ui();
        });
    }

    fn run_live_search(self: &Rc<Self>, query: &str) {
        let q = query.trim().to_owned();
        let seq = self.search_seq.get().wrapping_add(1);
        self.search_seq.set(seq);
        self.back_btn.set_visible(true);
        self.set_status(&format!("Searching Microsoft Store for \"{q}\"…"), true, false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items = msstore::search_live(&q);
            let _ = tx.send(MsWorkerEvent::SearchResults { seq, query: q, items });
            wake_msstore_ui();
        });
    }

    fn trigger_microsoft_sign_in(self: &Rc<Self>) {
        self.set_status("Opening browser for Microsoft Account sign-in…", true, false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let out = std::process::Command::new("neodesk").args(["accounts", "sign-in", "microsoft"]).output();
            let (ok, message) = match out {
                Ok(r) if r.status.success() => (true, "Signed in with Microsoft Account".to_owned()),
                Ok(r) => {
                    let err = String::from_utf8_lossy(&r.stderr).trim().to_owned();
                    (false, if err.is_empty() { "Microsoft sign-in did not complete".to_owned() } else { err })
                }
                Err(err) => (false, format!("Microsoft sign-in failed: {err}")),
            };
            let _ = tx.send(MsWorkerEvent::SignInFinished { ok, message });
            wake_msstore_ui();
        });
    }

    fn render_account_widget(self: &Rc<Self>) {
        while let Some(child) = self.account_slot.first_child() {
            self.account_slot.remove(&child);
        }
        let acc_opt = self.account.borrow().clone();
        if let Some(acc) = acc_opt {
            let menu_btn = gtk::MenuButton::new();
            menu_btn.add_css_class("ms-avatar-btn");
            let avatar_lbl = gtk::Label::new(Some(&acc.initials));
            menu_btn.set_child(Some(&avatar_lbl));
            menu_btn.set_tooltip_text(Some(&format!("{} ({})", acc.display_name, acc.email)));

            let pop = gtk::Popover::new();
            pop.add_css_class("ms-account-pop");
            let box_col =
                gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).width_request(270).build();
            let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
            let avatar_lg = gtk::Label::new(Some(&acc.initials));
            avatar_lg.add_css_class("ms-avatar-lg");
            avatar_lg.set_halign(gtk::Align::Center);
            avatar_lg.set_valign(gtk::Align::Center);
            top.append(&avatar_lg);

            let info = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .valign(gtk::Align::Center)
                .build();
            let name_lbl = gtk::Label::builder().label(&acc.display_name).halign(gtk::Align::Start).build();
            name_lbl.add_css_class("ms-app-title");
            let mail_lbl = gtk::Label::builder()
                .label(&acc.email)
                .halign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            mail_lbl.add_css_class("ms-app-sub");
            let active_lbl =
                gtk::Label::builder().label("● Microsoft account connected").halign(gtk::Align::Start).build();
            active_lbl.add_css_class("ms-installed-tag");
            info.append(&name_lbl);
            info.append(&mail_lbl);
            info.append(&active_lbl);
            top.append(&info);
            box_col.append(&top);

            let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
            let manage_btn = gtk::Button::with_label("Manage account");
            manage_btn.add_css_class("ms-secondary-btn");
            manage_btn.set_hexpand(true);
            let pop_c = pop.clone();
            manage_btn.connect_clicked(move |_| {
                pop_c.popdown();
                let _ = neodesk_core::launching::spawn_here(&["neodesk".to_owned(), "settings".to_owned()]);
            });
            let refresh_btn = gtk::Button::with_label("Sync");
            refresh_btn.add_css_class("ms-secondary-btn");
            let weak = Rc::downgrade(self);
            let pop_r = pop.clone();
            refresh_btn.connect_clicked(move |_| {
                pop_r.popdown();
                if let Some(win) = weak.upgrade() {
                    win.refresh_async();
                }
            });
            actions.append(&manage_btn);
            actions.append(&refresh_btn);
            box_col.append(&actions);
            pop.set_child(Some(&box_col));
            menu_btn.set_popover(Some(&pop));
            self.account_slot.append(&menu_btn);
        } else {
            let btn = gtk::Button::with_label("Sign in");
            btn.add_css_class("ms-signin-pill");
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade() {
                    win.trigger_microsoft_sign_in();
                }
            });
            self.account_slot.append(&btn);
        }
    }

    fn handle_event(self: &Rc<Self>, ev: MsWorkerEvent) {
        match ev {
            MsWorkerEvent::Refreshed { installed, account } => {
                let count = installed.len();
                self.installed_apps.replace(installed);
                self.account.replace(account);
                self.lib_badge.set_label(&count.to_string());
                self.lib_badge.set_visible(count > 0);
                self.render_account_widget();
                if self.busy_id.borrow().is_none() && self.search_entry.text().trim().is_empty() {
                    self.render_current_page();
                }
            }
            MsWorkerEvent::SearchResults { seq, query, items } => {
                if seq != self.search_seq.get() {
                    return;
                }
                let n = items.len();
                self.set_status(
                    &format!("Found {n} Microsoft Store result{} for \"{query}\"", if n == 1 { "" } else { "s" }),
                    false,
                    false,
                );
                self.render_search_results(&query, &items);
            }
            MsWorkerEvent::PackageChanged { product_id, title, installed, result } => {
                self.busy_id.replace(None);
                match result {
                    Ok(()) => {
                        let verb = if installed { "Installed" } else { "Uninstalled" };
                        self.set_status(&format!("{verb} {title}"), false, false);
                        let current_detail = self.active_detail.borrow().clone();
                        if let Some(mut det) = current_detail
                            && det.package.eq_ignore_ascii_case(&product_id)
                        {
                            det.installed = installed;
                            self.active_detail.replace(Some(det));
                        }
                        self.refresh_async();
                        self.render_current_page();
                    }
                    Err(err) => {
                        self.set_status(&err, false, true);
                        self.render_current_page();
                    }
                }
            }
            MsWorkerEvent::SignInFinished { ok, message } => {
                self.set_status(&message, false, !ok);
                self.refresh_async();
            }
        }
    }

    fn clear_content(&self) {
        self.hero_grid.replace(None);
        self.promo_stack.replace(None);
        self.spotlight_mid.replace(None);
        self.detail_hero.replace(None);
        self.detail_pills.replace(None);
        self.detail_spec_rows.borrow_mut().clear();
        self.lib_rows.borrow_mut().clear();
        self.active_flows.borrow_mut().clear();
        while let Some(child) = self.content_box.first_child() {
            self.content_box.remove(&child);
        }
    }

    fn render_current_page(self: &Rc<Self>) {
        let detail = self.active_detail.borrow().clone();
        if let Some(entry) = detail {
            self.render_detail(&entry);
            return;
        }
        match self.page.get() {
            NavPage::Home => self.render_home(),
            NavPage::Apps => self.render_apps_catalog("Apps", None),
            NavPage::Gaming => self.render_apps_catalog("Gaming & Streaming", Some("Gaming")),
            NavPage::Library => self.render_library(),
        }
    }

    fn is_installed_live(&self, product_id: &str) -> bool {
        self.installed_apps.borrow().iter().any(|e| e.package.eq_ignore_ascii_case(product_id))
            || msstore::is_msstore_installed(product_id)
    }

    fn entry_for_featured(&self, app: &msstore::FeaturedMsStoreApp) -> AppEntry {
        AppEntry {
            package: app.product_id.to_owned(),
            title: app.title.to_owned(),
            summary: format!("{} · {}", app.publisher, app.summary),
            repo: "microsoft-store".to_owned(),
            version: if app.product_id.starts_with("XP") { "Win32" } else { "MSIX" }.to_owned(),
            source: PackageSource::MicrosoftStore,
            installed: self.is_installed_live(app.product_id),
            system: false,
            icon: app.icon.to_owned(),
        }
    }

    fn render_home(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(false);

        let hero_grid = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(16).build();
        let promo_stack = self.build_promo_stack();
        hero_grid.append(&self.build_spotlight_banner());
        hero_grid.append(&promo_stack);
        self.hero_grid.replace(Some(hero_grid.clone()));
        self.promo_stack.replace(Some(promo_stack));
        self.content_box.append(&hero_grid);

        let top_free: Vec<&msstore::FeaturedMsStoreApp> = msstore::FEATURED_MSSTORE_APPS.iter().take(6).collect();
        self.append_shelf("Top free apps", NavPage::Apps, &top_free);

        let essential: Vec<&msstore::FeaturedMsStoreApp> = msstore::FEATURED_MSSTORE_APPS
            .iter()
            .filter(|a| matches!(a.category, "Developer" | "Productivity" | "Utilities"))
            .take(6)
            .collect();
        self.append_shelf("Essential Microsoft & developer tools", NavPage::Apps, &essential);

        let creative_media: Vec<&msstore::FeaturedMsStoreApp> = msstore::FEATURED_MSSTORE_APPS
            .iter()
            .filter(|a| matches!(a.category, "Creative" | "Media" | "Gaming"))
            .take(6)
            .collect();
        self.append_shelf("Creative, media & streaming", NavPage::Gaming, &creative_media);
        self.sync_active_page_layout();
    }

    fn build_spotlight_banner(self: &Rc<Self>) -> gtk::Box {
        let spotlights = [0_usize, 1, 4, 7];
        let active_spot = self.spotlight_idx.get() % spotlights.len();
        let spot_app = &msstore::FEATURED_MSSTORE_APPS[spotlights[active_spot]];
        let spot_entry = self.entry_for_featured(spot_app);

        let banner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).hexpand(true).build();
        banner.add_css_class("ms-hero-banner");
        banner.add_css_class(&format!("spot-{active_spot}"));

        let chip_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let chip = gtk::Label::builder()
            .label("Featured · Official Microsoft Store")
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        chip.add_css_class("ms-hero-chip");
        chip_row.append(&chip);
        chip_row.append(&gtk::Box::builder().hexpand(true).build());

        let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
        prev_btn.add_css_class("ms-secondary-btn");
        let weak_p = Rc::downgrade(self);
        prev_btn.connect_clicked(move |_| {
            if let Some(win) = weak_p.upgrade() {
                let cur = win.spotlight_idx.get();
                win.spotlight_idx.set(if cur == 0 { 3 } else { cur - 1 });
                win.render_home();
            }
        });
        let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
        next_btn.add_css_class("ms-secondary-btn");
        let weak_n = Rc::downgrade(self);
        next_btn.connect_clicked(move |_| {
            if let Some(win) = weak_n.upgrade() {
                win.spotlight_idx.set((win.spotlight_idx.get() + 1) % 4);
                win.render_home();
            }
        });
        chip_row.append(&prev_btn);
        chip_row.append(&next_btn);
        banner.append(&chip_row);

        let mid = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(18)
            .vexpand(true)
            .valign(gtk::Align::Center)
            .build();
        self.spotlight_mid.replace(Some(mid.clone()));
        mid.append(&build_store_icon_tile(spot_app.product_id, spot_app.icon, spot_app.tile_tone, 48, "ms-tile-lg"));

        let hero_text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let h_title = gtk::Label::builder()
            .label(spot_app.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        h_title.add_css_class("ms-hero-title");
        let h_sub = gtk::Label::builder()
            .label(spot_app.summary)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .max_width_chars(56)
            .build();
        h_sub.add_css_class("ms-hero-sub");
        let h_meta = gtk::Label::builder()
            .label(format!("{}  ·  {} ★  ·  Free", spot_app.publisher, spot_app.rating))
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        h_meta.add_css_class("ms-app-rating");
        hero_text.append(&h_title);
        hero_text.append(&h_sub);
        hero_text.append(&h_meta);
        mid.append(&hero_text);
        banner.append(&mid);

        banner.append(&self.build_spotlight_cta(spot_entry, spotlights.len(), active_spot));
        banner
    }

    fn build_spotlight_cta(self: &Rc<Self>, spot_entry: AppEntry, count: usize, active_spot: usize) -> gtk::Box {
        let cta_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let busy = self.busy_id.borrow().is_some();
        let get_btn = gtk::Button::with_label(if spot_entry.installed { "Open" } else { "Get" });
        get_btn.add_css_class("ms-get-btn");
        get_btn.set_sensitive(!busy);
        let weak_g = Rc::downgrade(self);
        let entry_g = spot_entry.clone();
        get_btn.connect_clicked(move |_| {
            if let Some(win) = weak_g.upgrade() {
                if entry_g.installed {
                    win.launch_app(&entry_g);
                } else {
                    win.run_install(&entry_g);
                }
            }
        });
        let det_btn = gtk::Button::with_label("See details");
        det_btn.add_css_class("ms-secondary-btn");
        let weak_d = Rc::downgrade(self);
        let entry_d = spot_entry;
        det_btn.connect_clicked(move |_| {
            if let Some(win) = weak_d.upgrade() {
                win.open_detail(&entry_d);
            }
        });
        cta_row.append(&get_btn);
        cta_row.append(&det_btn);
        cta_row.append(&gtk::Box::builder().hexpand(true).build());
        cta_row.append(&self.build_spotlight_dots(count, active_spot));
        cta_row
    }

    fn build_spotlight_dots(self: &Rc<Self>, count: usize, active_spot: usize) -> gtk::Box {
        let dots =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).valign(gtk::Align::Center).build();
        for idx in 0..count {
            let dot = gtk::Button::new();
            dot.add_css_class("ms-dot");
            if idx == active_spot {
                dot.add_css_class("active");
            }
            let weak_dot = Rc::downgrade(self);
            dot.connect_clicked(move |_| {
                if let Some(win) = weak_dot.upgrade() {
                    win.spotlight_idx.set(idx);
                    win.render_home();
                }
            });
            dots.append(&dot);
        }
        dots
    }

    fn build_promo_stack(self: &Rc<Self>) -> gtk::Box {
        let promos = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).width_request(310).build();
        for (app_idx, cls) in [(2_usize, "promo-top"), (3_usize, "promo-bottom")] {
            let p_app = &msstore::FEATURED_MSSTORE_APPS[app_idx];
            let p_entry = self.entry_for_featured(p_app);
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .hexpand(true)
                .vexpand(true)
                .build();
            card.add_css_class("ms-promo-card");
            card.add_css_class(cls);
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
            let promo_tile = build_store_icon_tile(p_app.product_id, p_app.icon, p_app.tile_tone, 34, "ms-tile");
            promo_tile.set_halign(gtk::Align::Start);
            row.append(&promo_tile);
            let pcol = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(3)
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build();
            let pt = gtk::Label::builder()
                .label(p_app.title)
                .halign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            pt.add_css_class("ms-app-title");
            let pp = gtk::Label::builder()
                .label(format!("{} · {} ★", p_app.publisher, p_app.rating))
                .halign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            pp.add_css_class("ms-app-sub");
            pcol.append(&pt);
            pcol.append(&pp);
            row.append(&pcol);
            card.append(&row);
            let ps = gtk::Label::builder()
                .label(p_app.summary)
                .halign(gtk::Align::Start)
                .wrap(true)
                .max_width_chars(36)
                .lines(2)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            ps.add_css_class("ms-app-sub");
            card.append(&ps);

            let click = gtk::GestureClick::new();
            let weak_c = Rc::downgrade(self);
            click.connect_released(move |_, _, _, _| {
                if let Some(win) = weak_c.upgrade() {
                    win.open_detail(&p_entry);
                }
            });
            card.add_controller(click);
            promos.append(&card);
        }
        promos
    }

    fn append_shelf(self: &Rc<Self>, heading: &str, target: NavPage, apps: &[&msstore::FeaturedMsStoreApp]) {
        let hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let lbl = gtk::Label::builder()
            .label(heading)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .hexpand(true)
            .build();
        lbl.add_css_class("ms-section-title");
        let see_all = gtk::Button::with_label("See all ›");
        see_all.add_css_class("ms-see-all");
        let weak = Rc::downgrade(self);
        see_all.connect_clicked(move |_| {
            if let Some(win) = weak.upgrade() {
                win.navigate_to(target);
            }
        });
        hdr.append(&lbl);
        hdr.append(&see_all);
        self.content_box.append(&hdr);

        let cols = msstore_grid_columns(self.content_viewport_width());
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .row_spacing(14)
            .column_spacing(14)
            .min_children_per_line(1)
            .max_children_per_line(cols)
            .build();
        for app in apps {
            let entry = self.entry_for_featured(app);
            flow.insert(&self.build_store_card(&entry, app.publisher, app.rating, app.tile_tone), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
    }

    fn render_apps_catalog(self: &Rc<Self>, title: &str, category_filter: Option<&str>) {
        self.clear_content();
        self.back_btn.set_visible(false);

        let h = gtk::Label::builder().label(title).halign(gtk::Align::Start).xalign(0.0).wrap(true).build();
        h.add_css_class("ms-hero-title");
        let sub = gtk::Label::builder()
            .label("Official Windows apps and MSIX packages — use the search bar above to query the entire live Microsoft Store catalog")
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("ms-app-sub");
        self.content_box.append(&h);
        self.content_box.append(&sub);

        let cols = msstore_grid_columns(self.content_viewport_width());
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .row_spacing(14)
            .column_spacing(14)
            .min_children_per_line(1)
            .max_children_per_line(cols)
            .build();
        for app in msstore::FEATURED_MSSTORE_APPS {
            if let Some(cat) = category_filter
                && !app.category.eq_ignore_ascii_case(cat)
                && !(cat == "Gaming" && matches!(app.category, "Media" | "Creative"))
            {
                continue;
            }
            let entry = self.entry_for_featured(app);
            flow.insert(&self.build_store_card(&entry, app.publisher, app.rating, app.tile_tone), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
    }

    fn render_search_results(self: &Rc<Self>, query: &str, items: &[AppEntry]) {
        self.clear_content();
        self.back_btn.set_visible(true);

        let h = gtk::Label::builder()
            .label(format!("Results for \"{query}\""))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        h.add_css_class("ms-section-title");
        self.content_box.append(&h);

        if items.is_empty() {
            let empty = gtk::Label::builder()
                .label("No matching Microsoft Store apps found — try a broader app name or Product ID")
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .build();
            empty.add_css_class("ms-app-sub");
            self.content_box.append(&empty);
            return;
        }

        let cols = msstore_grid_columns(self.content_viewport_width());
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .row_spacing(14)
            .column_spacing(14)
            .min_children_per_line(1)
            .max_children_per_line(cols)
            .build();
        for entry in items {
            let featured =
                msstore::FEATURED_MSSTORE_APPS.iter().find(|a| a.product_id.eq_ignore_ascii_case(&entry.package));
            let publisher = featured
                .map_or_else(|| entry.summary.split(" · ").next().unwrap_or("Microsoft Store"), |a| a.publisher);
            let rating = featured.map_or("4.6", |a| a.rating);
            let tone = featured.map_or("tile-blue", |a| a.tile_tone);
            flow.insert(&self.build_store_card(entry, publisher, rating, tone), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
    }

    fn build_store_card(self: &Rc<Self>, entry: &AppEntry, publisher: &str, rating: &str, tile_tone: &str) -> gtk::Box {
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        card.add_css_class("ms-app-card");

        let icon_box = build_store_icon_tile(&entry.package, &entry.icon, tile_tone, 38, "ms-tile");
        icon_box.set_halign(gtk::Align::Center);
        card.append(&icon_box);

        let title = gtk::Label::builder()
            .label(&entry.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        title.add_css_class("ms-app-title");
        let sub = gtk::Label::builder()
            .label(publisher)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        sub.add_css_class("ms-app-sub");
        let rate = gtk::Label::builder()
            .label(format!("{rating} ★  ·  {}", entry.version))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        rate.add_css_class("ms-app-rating");
        card.append(&title);
        card.append(&sub);
        card.append(&rate);

        let footer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).margin_top(4).build();
        let tag = gtk::Label::builder()
            .label(if entry.installed { "Installed" } else { "Free" })
            .halign(gtk::Align::Start)
            .hexpand(true)
            .build();
        tag.add_css_class(if entry.installed { "ms-installed-tag" } else { "ms-free-tag" });
        footer.append(&tag);

        let busy = self.busy_id.borrow().is_some();
        let is_this_busy = self.busy_id.borrow().as_deref() == Some(entry.package.as_str());
        let btn = gtk::Button::with_label(if is_this_busy {
            "…"
        } else if entry.installed {
            "Open"
        } else {
            "Get"
        });
        btn.add_css_class(if entry.installed { "ms-open-sm" } else { "ms-get-sm" });
        btn.set_sensitive(!busy);
        let weak_b = Rc::downgrade(self);
        let entry_b = entry.clone();
        btn.connect_clicked(move |_| {
            if let Some(win) = weak_b.upgrade() {
                if entry_b.installed {
                    win.launch_app(&entry_b);
                } else {
                    win.run_install(&entry_b);
                }
            }
        });
        footer.append(&btn);
        card.append(&footer);

        let click = gtk::GestureClick::new();
        let weak_c = Rc::downgrade(self);
        let entry_c = entry.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(win) = weak_c.upgrade() {
                win.open_detail(&entry_c);
            }
        });
        card.add_controller(click);
        card
    }

    fn open_detail(self: &Rc<Self>, entry: &AppEntry) {
        self.cancel_pending_search();
        self.active_detail.replace(Some(entry.clone()));
        self.back_btn.set_visible(true);
        self.content_scroll.vadjustment().set_value(0.0);
        self.render_detail(entry);
    }

    fn render_detail(self: &Rc<Self>, entry: &AppEntry) {
        self.clear_content();
        self.back_btn.set_visible(true);

        let featured =
            msstore::FEATURED_MSSTORE_APPS.iter().find(|a| a.product_id.eq_ignore_ascii_case(&entry.package));
        let publisher =
            featured.map_or_else(|| entry.summary.split(" · ").next().unwrap_or("Microsoft Store"), |a| a.publisher);
        let tone = featured.map_or("tile-blue", |a| a.tile_tone);
        let rating = featured.map_or("4.7", |a| a.rating);
        let installed = self.is_installed_live(&entry.package);
        let is_win32 = entry.package.starts_with("XP") || entry.package.starts_with("xp");

        let hero = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(22).build();
        hero.add_css_class("ms-detail-card");
        self.detail_hero.replace(Some(hero.clone()));
        hero.append(&build_store_icon_tile(&entry.package, &entry.icon, tone, 54, "ms-tile-lg"));

        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).build();
        let title = gtk::Label::builder()
            .label(&entry.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        title.add_css_class("ms-hero-title");
        let pub_lbl = gtk::Label::builder()
            .label(publisher)
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        pub_lbl.add_css_class("ms-pub-link");

        let pills = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).margin_top(4).build();
        self.detail_pills.replace(Some(pills.clone()));
        let trust = gtk::Label::builder()
            .label(if is_win32 {
                "✓ Official Win32 · SHA-256 Verified"
            } else {
                "✓ Official MSIX · Microsoft FE3 Verified"
            })
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        trust.add_css_class("ms-trust-pill");
        let rate = gtk::Label::builder().label(format!("{rating} ★  ·  Free")).halign(gtk::Align::Start).build();
        rate.add_css_class("ms-app-rating");
        pills.append(&trust);
        pills.append(&rate);

        col.append(&title);
        col.append(&pub_lbl);
        col.append(&pills);
        col.append(&self.build_detail_actions(entry, installed));
        hero.append(&col);
        self.content_box.append(&hero);
        self.content_box.append(&build_detail_description(featured.map_or(entry.summary.as_str(), |a| a.summary)));
        let (specs_card, spec_rows) = build_detail_specs(publisher, &entry.package, is_win32);
        self.detail_spec_rows.replace(spec_rows);
        self.content_box.append(&specs_card);
        self.sync_active_page_layout();
    }

    fn build_detail_actions(self: &Rc<Self>, entry: &AppEntry, installed: bool) -> gtk::Box {
        let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).margin_top(12).build();
        let busy = self.busy_id.borrow().is_some();
        if installed {
            let open_btn = gtk::Button::with_label("Open");
            open_btn.add_css_class("ms-get-btn");
            let weak_o = Rc::downgrade(self);
            let e_o = entry.clone();
            open_btn.connect_clicked(move |_| {
                if let Some(win) = weak_o.upgrade() {
                    win.launch_app(&e_o);
                }
            });
            let uninst_btn = gtk::Button::with_label("Uninstall");
            uninst_btn.add_css_class("ms-secondary-btn");
            uninst_btn.set_sensitive(!busy);
            let weak_u = Rc::downgrade(self);
            let e_u = entry.clone();
            uninst_btn.connect_clicked(move |_| {
                if let Some(win) = weak_u.upgrade() {
                    win.run_uninstall(&e_u);
                }
            });
            actions.append(&open_btn);
            actions.append(&uninst_btn);
        } else {
            let label =
                if self.busy_id.borrow().as_deref() == Some(entry.package.as_str()) { "Installing…" } else { "Get" };
            let get_btn = gtk::Button::with_label(label);
            get_btn.add_css_class("ms-get-btn");
            get_btn.set_sensitive(!busy);
            let weak_i = Rc::downgrade(self);
            let e_i = entry.clone();
            get_btn.connect_clicked(move |_| {
                if let Some(win) = weak_i.upgrade() {
                    win.run_install(&e_i);
                }
            });
            actions.append(&get_btn);
        }
        actions
    }

    fn render_library(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(false);

        let hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        let h = gtk::Label::builder()
            .label("Library")
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .hexpand(true)
            .build();
        h.add_css_class("ms-hero-title");
        let refresh_btn = gtk::Button::with_label("Get updates");
        refresh_btn.add_css_class("ms-get-btn");
        let weak_r = Rc::downgrade(self);
        refresh_btn.connect_clicked(move |_| {
            if let Some(win) = weak_r.upgrade() {
                win.set_status("Checking Microsoft Store library…", true, false);
                win.refresh_async();
            }
        });
        hdr.append(&h);
        hdr.append(&refresh_btn);
        self.content_box.append(&hdr);

        let items = self.installed_apps.borrow().clone();
        if items.is_empty() {
            let empty_card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
            empty_card.add_css_class("ms-detail-card");
            let et = gtk::Label::builder()
                .label("No Microsoft Store apps installed yet")
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .build();
            et.add_css_class("ms-app-title");
            let es = gtk::Label::builder()
                .label("Browse Home, Apps, or use the top search bar to install official Win32 and MSIX Windows apps in one click.")
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .build();
            es.add_css_class("ms-app-sub");
            empty_card.append(&et);
            empty_card.append(&es);
            self.content_box.append(&empty_card);
            return;
        }

        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let busy = self.busy_id.borrow().is_some();
        for entry in items {
            let row = self.build_library_row(entry, busy);
            self.lib_rows.borrow_mut().push(row.clone());
            list.append(&row);
        }
        self.content_box.append(&list);
        self.sync_active_page_layout();
    }

    fn build_library_row(self: &Rc<Self>, entry: AppEntry, busy: bool) -> gtk::Box {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        row.add_css_class("ms-lib-row");

        let info_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).hexpand(true).build();
        info_row.append(&showcase::build_oem_icon_widget(&entry.icon, "microsoft-store", 34, "ms-tile"));
        let col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let t = gtk::Label::builder()
            .label(&entry.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        t.add_css_class("ms-app-title");
        let s = gtk::Label::builder()
            .label(format!("{} · Installed", entry.package))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        s.add_css_class("ms-app-sub");
        col.append(&t);
        col.append(&s);
        info_row.append(&col);
        row.append(&info_row);

        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(6)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .valign(gtk::Align::Center)
            .build();
        let open_btn = gtk::Button::builder().label("Open").halign(gtk::Align::Start).build();
        open_btn.add_css_class("ms-open-sm");
        let weak_o = Rc::downgrade(self);
        let e_o = entry.clone();
        open_btn.connect_clicked(move |_| {
            if let Some(win) = weak_o.upgrade() {
                win.launch_app(&e_o);
            }
        });
        let rm_btn = gtk::Button::builder().label("Uninstall").halign(gtk::Align::Start).build();
        rm_btn.add_css_class("ms-secondary-btn");
        rm_btn.set_sensitive(!busy);
        let weak_u = Rc::downgrade(self);
        let e_u = entry;
        rm_btn.connect_clicked(move |_| {
            if let Some(win) = weak_u.upgrade() {
                win.run_uninstall(&e_u);
            }
        });
        actions.insert(&open_btn, -1);
        actions.insert(&rm_btn, -1);
        row.append(&actions);
        row
    }

    fn run_install(self: &Rc<Self>, entry: &AppEntry) {
        if self.busy_id.borrow().is_some() {
            return;
        }
        self.busy_id.replace(Some(entry.package.clone()));
        self.set_status(&format!("Downloading & installing {} from Microsoft Store…", entry.title), true, false);
        self.render_current_page();
        let entry = entry.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = catalog::install_package(&entry, &helper::run_status);
            let _ = tx.send(MsWorkerEvent::PackageChanged {
                product_id: entry.package,
                title: entry.title,
                installed: true,
                result,
            });
            wake_msstore_ui();
        });
    }

    fn run_uninstall(self: &Rc<Self>, entry: &AppEntry) {
        if self.busy_id.borrow().is_some() {
            return;
        }
        self.busy_id.replace(Some(entry.package.clone()));
        self.set_status(&format!("Uninstalling {}…", entry.title), true, false);
        self.render_current_page();
        let entry = entry.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = catalog::remove_package(&entry, &helper::run_status);
            let _ = tx.send(MsWorkerEvent::PackageChanged {
                product_id: entry.package,
                title: entry.title,
                installed: false,
                result,
            });
            wake_msstore_ui();
        });
    }

    fn launch_app(&self, entry: &AppEntry) {
        let desktop = msstore::msstore_desktop_id(&entry.package);
        if let Err(err) = neodesk_core::launching::spawn_here(&["gtk-launch".to_owned(), desktop]) {
            self.set_status(&format!("Could not open {}: {err}", entry.title), false, true);
        } else {
            self.set_status(&format!("Opened {}", entry.title), false, false);
        }
    }
}

struct MsHeaderParts {
    header: gtk::HeaderBar,
    back_btn: gtk::Button,
    brand_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    account_slot: gtk::Box,
}

struct MsRailParts {
    rail: gtk::Box,
    spacer: gtk::Box,
    buttons: Vec<(NavPage, gtk::Button)>,
    all_stores_btn: gtk::Button,
    lib_badge: gtk::Label,
}

fn effective_window_dims(win: &gtk::ApplicationWindow) -> (i32, i32) {
    let raw_w = if win.width() > 0 { win.width() } else { win.default_width() };
    let raw_h = if win.height() > 0 { win.height() } else { win.default_height() };
    if let Some(surf) = win.surface()
        && let Some(mon) = surf.display().monitor_at_surface(&surf)
    {
        let g = mon.geometry();
        return (raw_w.min(g.width().max(320)), raw_h.min(g.height().max(300)));
    }
    (raw_w, raw_h)
}

/// Whether the Microsoft Store rail should relocate to a sleek horizontal bottom bar.
const fn is_bottom_rail(w: i32, h: i32) -> bool {
    (matches!(Orientation::for_size(w, h), Orientation::Portrait) && w < 640) || w < 540
}

/// Adaptive card column count for vertical Fluent Store app cards inside `content_w`.
const fn msstore_grid_columns(content_w: i32) -> u32 {
    if content_w < 460 {
        1
    } else if content_w < 700 {
        2
    } else if content_w < 920 {
        3
    } else if content_w < 1060 {
        4
    } else if content_w < 1260 {
        5
    } else {
        6
    }
}

fn build_ms_status_bar() -> (gtk::Box, gtk::Spinner, gtk::Label) {
    let status_bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    status_bar.add_css_class("ms-status-bar");
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let status_label = gtk::Label::builder()
        .label("Microsoft Store · Official Win32 & MSIX packages")
        .halign(gtk::Align::Start)
        .hexpand(true)
        .width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    status_bar.append(&spinner);
    status_bar.append(&status_label);
    (status_bar, spinner, status_label)
}

fn build_ms_header() -> MsHeaderParts {
    let header = gtk::HeaderBar::new();
    header.add_css_class("ms-header");
    header.set_show_title_buttons(true);

    let left_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let back_btn = gtk::Button::from_icon_name("go-previous-symbolic");
    back_btn.set_tooltip_text(Some("Back (Esc)"));
    back_btn.set_visible(false);
    left_box.append(&back_btn);

    let logo = gtk::Image::from_icon_name("org.neodesk.MicrosoftStore");
    logo.set_pixel_size(22);
    left_box.append(&logo);

    let brand_lbl = gtk::Label::new(Some("Microsoft Store"));
    brand_lbl.add_css_class("ms-brand-title");
    left_box.append(&brand_lbl);
    header.pack_start(&left_box);

    let search_entry =
        gtk::SearchEntry::builder().placeholder_text("Search apps, games, and more").width_chars(6).build();
    search_entry.add_css_class("ms-search");
    header.set_title_widget(Some(&search_entry));

    let account_slot = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
    header.pack_end(&account_slot);
    MsHeaderParts { header, back_btn, brand_lbl, search_entry, account_slot }
}

fn build_ms_rail() -> MsRailParts {
    let rail = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).width_request(76).build();
    rail.add_css_class("ms-rail");

    let mut rail_buttons = Vec::new();
    let lib_badge = gtk::Label::new(None);
    lib_badge.add_css_class("ms-rail-badge");
    lib_badge.set_visible(false);
    let spacer = gtk::Box::builder().vexpand(true).build();

    for (idx, nav) in NavPage::ALL.iter().copied().enumerate() {
        if idx == 3 {
            rail.append(&spacer);
        }
        let btn = gtk::Button::new();
        btn.add_css_class("ms-rail-btn");
        let inner =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).halign(gtk::Align::Center).build();
        let ico = gtk::Image::from_icon_name(nav.icon());
        ico.set_pixel_size(20);
        let lbl = gtk::Label::new(Some(nav.label()));
        lbl.add_css_class("ms-rail-lbl");
        inner.append(&ico);
        inner.append(&lbl);
        if nav == NavPage::Library {
            inner.append(&lib_badge);
        }
        btn.set_child(Some(&inner));
        rail.append(&btn);
        rail_buttons.push((nav, btn));
    }

    let all_stores_btn = gtk::Button::new();
    all_stores_btn.add_css_class("ms-rail-btn");
    all_stores_btn.set_tooltip_text(Some("Open NeoDesk App Store (Linux & Google Play)"));
    let as_inner =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).halign(gtk::Align::Center).build();
    let as_ico = gtk::Image::from_icon_name("system-software-install-symbolic");
    as_ico.set_pixel_size(18);
    let as_lbl = gtk::Label::new(Some("All Stores"));
    as_lbl.add_css_class("ms-rail-lbl");
    as_inner.append(&as_ico);
    as_inner.append(&as_lbl);
    all_stores_btn.set_child(Some(&as_inner));
    all_stores_btn.connect_clicked(|_| {
        let _ = neodesk_core::launching::spawn_here(&["neodesk-store".to_owned()]);
    });
    rail.append(&all_stores_btn);
    MsRailParts { rail, spacer, buttons: rail_buttons, all_stores_btn, lib_badge }
}

fn build_detail_description(summary: &str) -> gtk::Box {
    let desc_card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    desc_card.add_css_class("ms-detail-card");
    let dh = gtk::Label::builder().label("Description").halign(gtk::Align::Start).build();
    dh.add_css_class("ms-section-title");
    let db = gtk::Label::builder().label(summary).halign(gtk::Align::Start).wrap(true).build();
    db.add_css_class("ms-hero-sub");
    desc_card.append(&dh);
    desc_card.append(&db);
    desc_card
}

fn build_detail_specs(publisher: &str, product_id: &str, is_win32: bool) -> (gtk::Box, Vec<(gtk::Box, gtk::Label)>) {
    let specs = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    specs.add_css_class("ms-detail-card");
    let sh = gtk::Label::builder().label("Additional information").halign(gtk::Align::Start).build();
    sh.add_css_class("ms-section-title");
    specs.append(&sh);
    let mut rows = Vec::new();
    for (k, v) in [
        ("Published by", publisher),
        ("Store Product ID", product_id),
        (
            "Package Format",
            if is_win32 {
                "Win32 Installer (SHA-256 verified)"
            } else {
                "MSIX / APPX (Microsoft FE3 pinned TLS + digest verified)"
            },
        ),
        ("Desktop Integration", "Automatic Applications menu launcher & icon, 1-click uninstall"),
    ] {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
        let kl = gtk::Label::builder().label(k).width_request(180).halign(gtk::Align::Start).build();
        kl.add_css_class("ms-app-sub");
        let vl = gtk::Label::builder().label(v).halign(gtk::Align::Start).xalign(0.0).wrap(true).hexpand(true).build();
        vl.add_css_class("ms-app-title");
        row.append(&kl);
        row.append(&vl);
        specs.append(&row);
        rows.push((row, kl));
    }
    (specs, rows)
}

fn oem_icon_candidates(product_id: &str) -> &'static [&'static str] {
    match product_id {
        "XP9KHM4BK9FZ7Q" => &["visual-studio-code", "code", "com.visualstudio.code"],
        "XP89DCGQ3K6VLD" => &["preferences-system", "applications-utilities"],
        "9N0DX20HK701" => &["org.neodesk.Terminal", "utilities-terminal"],
        "XPDM1ZW6815MQM" => &["vlc", "org.videolan.VLC"],
        "XPFFH613W8V6LV" => &["com.obsproject.Studio", "obs"],
        "XPDC2RH70K22MN" => &["discord", "com.discordapp.Discord"],
        "9NZVDKPMR9RD" => &["firefox", "org.mozilla.firefox"],
        "9PP3C07GTVRH" => &["blender", "org.blender.Blender"],
        "9PNSJCLXDZ0V" => &["gimp", "org.gimp.GIMP"],
        "9NCBCSZSJRSB" => &["spotify-client", "spotify", "com.spotify.Client"],
        "XP99J3KP4XZ4VV" => &["Zoom", "us.zoom.Zoom"],
        "9WZDNCRDK3WP" => &["slack", "com.slack.Slack"],
        "XPDBVSS44R0L9H" => &["org.neodesk.Notes", "accessories-text-editor"],
        "9NBLGGH5R558" => &["org.neodesk.Notes", "checkbox-checked-symbolic"],
        "9P7KNL5RWT25" => &["org.neodesk.TaskManager", "utilities-system-monitor"],
        "9NCVDN91XZQP" => &["python", "python3", "application-x-python-bytecode"],
        "9WZDNCRFHVN5" => &["org.neodesk.Calculator", "accessories-calculator"],
        "9NKSQGP7F2NH" => &["whatsapp", "com.rtosta.zapzap"],
        _ => &[],
    }
}

fn build_store_icon_tile(
    product_id: &str,
    fallback_icon: &str,
    tone_cls: &str,
    pixel_size: i32,
    size_cls: &str,
) -> gtk::Box {
    let tile = gtk::Box::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).hexpand(false).build();
    tile.add_css_class(size_cls);
    let mut chosen = fallback_icon;
    let mut found_oem = false;
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        for &cand in oem_icon_candidates(product_id) {
            if theme.has_icon(cand) {
                chosen = cand;
                found_oem = true;
                break;
            }
        }
    }
    if found_oem {
        tile.add_css_class("tile-slate");
    } else {
        tile.add_css_class(tone_cls);
    }
    let img = gtk::Image::from_icon_name(chosen);
    img.set_pixel_size(pixel_size);
    img.set_halign(gtk::Align::Center);
    img.set_valign(gtk::Align::Center);
    img.set_hexpand(false);
    img.set_vexpand(false);
    tile.append(&img);
    tile
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msstore_rail_and_grid_adapt_across_portrait_and_landscape() {
        assert!(is_bottom_rail(420, 840));
        assert!(is_bottom_rail(480, 900));
        assert!(is_bottom_rail(630, 900));
        assert!(is_bottom_rail(500, 400));
        assert!(!is_bottom_rail(640, 400));
        assert!(!is_bottom_rail(1220, 780));
        assert!(!is_bottom_rail(1268, 760));

        assert_eq!(msstore_grid_columns(392), 1);
        assert_eq!(msstore_grid_columns(452), 1);
        assert_eq!(msstore_grid_columns(574), 2);
        assert_eq!(msstore_grid_columns(768), 3);
        assert_eq!(msstore_grid_columns(980), 4);
        assert_eq!(msstore_grid_columns(1136), 5);
        assert_eq!(msstore_grid_columns(1400), 6);
    }
}
