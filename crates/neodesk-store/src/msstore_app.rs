// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows 11-inspired **Microsoft Store** standalone GTK 4 application (`#121`, `#136`).
//!
//! Fetches live charts, search results, full product details, screenshots, logos, hero artwork,
//! and real user reviews directly from Microsoft Store's public catalog endpoints, with live
//! download percentage & size reporting on buttons and in Library.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::helper;
use neodesk_core::responsive::{self, Density, Orientation, WidthTier};
use neodesk_core::window_size;

use crate::catalog::msstore::{
    SearchMediaFilter, SearchPriceFilter, StoreAppsCatalog, StoreGamesCharts, StoreHomeCharts, StoreProductCard,
    StoreProductDetail, StoreReview, StoreSearchResult,
};
use crate::catalog::{self, AppEntry, msstore};

const DEFAULT_WIDTH: i32 = 1240;
const DEFAULT_HEIGHT: i32 = 800;
const SEARCH_DEBOUNCE_MS: u64 = 260;
const HERO_AUTO_ROTATE_SECS: u32 = 7;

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

#[derive(Debug, Clone)]
struct ActiveInstall {
    product_id: String,
    title: String,
    icon_url: Option<String>,
    icon_fallback: String,
    tile_tone: String,
    pct: u8,
    received: String,
    total: String,
    phase: String,
}

impl ActiveInstall {
    fn compact_button_label(&self) -> String {
        if self.pct > 0 && self.pct < 100 { format!("{}%", self.pct) } else { "…".to_owned() }
    }

    fn detail_button_label(&self) -> String {
        if !self.received.is_empty() && !self.total.is_empty() && self.total != "0" {
            format!("{} {}% ({} / {})", self.phase, self.pct, self.received, self.total)
        } else if self.pct > 0 {
            format!("{} {}%", self.phase, self.pct)
        } else {
            format!("{}…", self.phase)
        }
    }

    fn library_status_line(&self) -> String {
        if !self.received.is_empty() && !self.total.is_empty() && self.total != "0" {
            format!("{} · {}% · {} / {}", self.phase, self.pct, self.received, self.total)
        } else if self.pct > 0 {
            format!("{} · {}%", self.phase, self.pct)
        } else {
            format!("{}…", self.phase)
        }
    }
}

struct ProgressBinding {
    product_id: String,
    button: Option<gtk::Button>,
    compact_button: bool,
    bar: Option<gtk::ProgressBar>,
    status_label: Option<gtk::Label>,
}

#[derive(Clone)]
enum ImageSlot {
    Logo { stack: gtk::Stack, image: gtk::Image, tile: gtk::Box },
    Cover { picture: gtk::Picture },
}

fn desktop_uses_24h() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    if source.lookup("org.gnome.desktop.interface", true).is_none() {
        return false;
    }
    let settings = gio::Settings::new("org.gnome.desktop.interface");
    settings.string("clock-format") == "24h"
}

fn format_clock_time(dt: &glib::DateTime, use_24h: bool) -> String {
    if use_24h {
        format!("{:02}:{:02}", dt.hour(), dt.minute())
    } else {
        let hour = dt.hour();
        let (h12, suffix) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
        };
        format!("{h12}:{:02} {suffix}", dt.minute())
    }
}

fn format_check_datetime(checked: &glib::DateTime, now: &glib::DateTime, use_24h: bool) -> String {
    let time_part = format_clock_time(checked, use_24h);
    if checked.ymd() == now.ymd() {
        format!("today at {time_part}")
    } else if now.add_days(-1).is_ok_and(|y| y.ymd() == checked.ymd()) {
        format!("yesterday at {time_part}")
    } else {
        let date_part = checked.format("%b %-d").map_or_else(|_| "earlier".to_owned(), |s| s.to_string());
        format!("{date_part} at {time_part}")
    }
}

fn format_library_update_summary(
    checking: bool,
    updates_count: usize,
    checked_at: Option<&str>,
    error: Option<&str>,
) -> Option<String> {
    if checking {
        return Some("Checking for updates…".to_owned());
    }
    if let Some(err) = error.filter(|e| !e.trim().is_empty()) {
        return Some(format!("Could not check for updates: {}", err.trim()));
    }
    let when = checked_at.filter(|s| !s.trim().is_empty())?;
    if updates_count == 0 {
        Some(format!("Everything is up to date · Checked {when}"))
    } else if updates_count == 1 {
        Some(format!("1 update available · Checked {when}"))
    } else {
        Some(format!("{updates_count} updates available · Checked {when}"))
    }
}

fn format_batch_update_failures(failures: &[String]) -> Option<String> {
    if failures.is_empty() { None } else { Some(format!("Could not update: {}.", failures.join("; "))) }
}

enum MsWorkerEvent {
    Refreshed {
        installed: Vec<AppEntry>,
        account: Option<msstore::MsAccountInfo>,
    },
    UpdatesChecked {
        installed: Vec<AppEntry>,
        account: Option<msstore::MsAccountInfo>,
        checked_at: Option<glib::DateTime>,
        result: Result<msstore::StoreUpdateCheckReport, String>,
    },
    HomeLoaded(StoreHomeCharts),
    AppsLoaded(StoreAppsCatalog),
    GamesLoaded(StoreGamesCharts),
    SearchResults {
        seq: u64,
        query: String,
        result: StoreSearchResult,
    },
    DetailLoaded {
        product_id: String,
        detail: Option<Box<StoreProductDetail>>,
        reviews: Vec<StoreReview>,
    },
    ImageReady {
        cache_key: String,
        path: PathBuf,
    },
    InstallProgress {
        product_id: String,
        pct: u8,
        received: String,
        total: String,
        phase: String,
    },
    PackageChanged {
        product_id: String,
        title: String,
        installed: bool,
        result: Result<(), String>,
    },
    SignInFinished {
        ok: bool,
        message: String,
    },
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
    padding: 24px 28px 36px 28px;
}

.ms-notice-bar {
    background: rgba(96, 205, 255, 0.14);
    border: 1px solid rgba(96, 205, 255, 0.30);
    border-radius: 8px;
    padding: 10px 14px;
    color: #e6f4ff;
    font-size: 9.2pt;
}
.ms-notice-bar.error {
    background: rgba(255, 102, 118, 0.16);
    border-color: rgba(255, 102, 118, 0.38);
    color: #ffd5da;
}

.ms-hero-shell {
    border-radius: 12px;
    min-height: 310px;
    border: 1px solid rgba(255, 255, 255, 0.10);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.36);
    background: linear-gradient(125deg, #0c2b4e 0%, #174170 46%, #17202e 100%);
}
.ms-hero-shell.spot-1 {
    background: linear-gradient(125deg, #0e3d44 0%, #126166 45%, #16242b 100%);
}
.ms-hero-shell.spot-2 {
    background: linear-gradient(125deg, #271a47 0%, #482a82 46%, #1c192b 100%);
}
.ms-hero-shell.spot-3 {
    background: linear-gradient(125deg, #4f250d 0%, #8f3e12 46%, #241b16 100%);
}
.ms-hero-scrim {
    background: linear-gradient(
        90deg,
        rgba(14, 18, 26, 0.90) 0%,
        rgba(14, 18, 26, 0.78) 46%,
        rgba(14, 18, 26, 0.32) 100%
    );
    padding: 26px 28px;
}

.ms-hero-chip {
    background: rgba(0, 0, 0, 0.42);
    color: #e6f4ff;
    border: 1px solid rgba(255, 255, 255, 0.16);
    border-radius: 999px;
    padding: 3px 11px;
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
    color: rgba(255, 255, 255, 0.86);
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
    font-size: 10.2pt;
    font-weight: 600;
    color: #ffffff;
}
.ms-app-sub {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.64);
}
.ms-app-rating {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.84);
    font-weight: 600;
}
.ms-free-tag {
    font-size: 8.5pt;
    color: rgba(255, 255, 255, 0.74);
    font-weight: 500;
}
.ms-installed-tag {
    font-size: 8.5pt;
    color: #6ccb5f;
    font-weight: 600;
}

.ms-tile {
    border-radius: 14px;
    min-width: 72px;
    min-height: 72px;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.12);
    padding: 0;
}
.ms-tile-lg {
    border-radius: 18px;
    min-width: 104px;
    min-height: 104px;
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.14);
    padding: 0;
}
.ms-tile-has-logo {
    background: rgba(255, 255, 255, 0.06);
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
    padding: 8px 24px;
    font-weight: 600;
    font-size: 9.5pt;
    box-shadow: none;
}
button.ms-get-btn:hover {
    background: #77d4ff;
}
button.ms-get-btn:disabled {
    opacity: 0.72;
}
button.ms-get-sm {
    background: rgba(255, 255, 255, 0.09);
    color: #ffffff;
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 5px;
    padding: 5px 12px;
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
    padding: 5px 14px;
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
    font-size: 9.2pt;
    box-shadow: none;
}
button.ms-secondary-btn:hover {
    background: rgba(255, 255, 255, 0.14);
}
button.ms-lib-btn {
    padding: 6px 14px;
    min-height: 32px;
    font-size: 8.8pt;
}
button.ms-filter-chip {
    background: rgba(255, 255, 255, 0.07);
    color: rgba(255, 255, 255, 0.85);
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 999px;
    padding: 4px 14px;
    font-size: 8.8pt;
    font-weight: 600;
    box-shadow: none;
}
button.ms-filter-chip:hover {
    background: rgba(255, 255, 255, 0.13);
}
button.ms-filter-chip.active {
    background: #60cdff;
    color: #0b1929;
    border-color: #60cdff;
}
button.ms-dot {
    background: rgba(255, 255, 255, 0.34);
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
    padding: 22px 24px;
}
.ms-pub-link {
    color: #60cdff;
    font-weight: 600;
    font-size: 10pt;
}
.ms-meta-pill {
    background: rgba(255, 255, 255, 0.08);
    color: rgba(255, 255, 255, 0.88);
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 999px;
    padding: 3px 11px;
    font-size: 8.4pt;
    font-weight: 600;
}
button.ms-shot-btn {
    background: #1f1f1f;
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 10px;
    padding: 0;
    box-shadow: none;
}
button.ms-shot-btn:hover {
    border-color: #60cdff;
}
.ms-rating-big {
    font-size: 28pt;
    font-weight: 700;
    color: #ffffff;
}
.ms-review-card {
    background: rgba(255, 255, 255, 0.04);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 10px;
    padding: 14px 16px;
}
.ms-review-stars {
    color: #ffd35c;
    font-size: 9.5pt;
}
expander.ms-expander > title {
    color: #ffffff;
    font-size: 11.5pt;
    font-weight: 600;
    padding: 4px 0;
}
progressbar.ms-progress > trough {
    background: rgba(255, 255, 255, 0.12);
    border-radius: 999px;
    min-height: 6px;
}
progressbar.ms-progress > trough > progress {
    background: #60cdff;
    border-radius: 999px;
    min-height: 6px;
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
window.msstore-win.orient-portrait .ms-hero-scrim {
    padding: 18px 18px;
}
window.msstore-win.orient-portrait .ms-hero-title {
    font-size: 17pt;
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
window.msstore-win flowboxchild {
    padding: 0;
    background: transparent;
    border: none;
    outline: none;
}
window.msstore-win flowboxchild:selected {
    background: transparent;
}
window.ms-lightbox {
    background: rgba(16, 16, 18, 0.96);
    color: #ffffff;
}
";

pub fn install_style(display: &gdk::Display) {
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
    neodesk_core::app_theme::install_tooltips(display, "slate", "msstore");
    let provider = gtk::CssProvider::new();
    provider.load_from_string(MSSTORE_CSS);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Standalone Microsoft Store window with live Microsoft catalog charts, search, details, reviews,
/// real logos/artwork, and live install progress.
pub struct MsStoreWindow {
    window: gtk::ApplicationWindow,
    back_btn: gtk::Button,
    logo: gtk::Image,
    brand_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    account_slot: gtk::Box,
    body_row: gtk::Box,
    rail: gtk::Box,
    rail_spacer: gtk::Box,
    rail_buttons: RefCell<Vec<(NavPage, gtk::Button)>>,
    all_stores_btn: gtk::Button,
    lib_badge: gtk::Label,
    notice_bar: gtk::Box,
    notice_label: gtk::Label,
    content_box: gtk::Box,
    content_scroll: gtk::ScrolledWindow,
    page: Cell<NavPage>,
    spotlight_idx: Cell<usize>,
    home_charts: RefCell<StoreHomeCharts>,
    apps_catalog: RefCell<StoreAppsCatalog>,
    games_charts: RefCell<StoreGamesCharts>,
    home_loaded: Cell<bool>,
    apps_loaded: Cell<bool>,
    games_loaded: Cell<bool>,
    search_active: Cell<bool>,
    search_query_text: RefCell<String>,
    search_results_cache: RefCell<StoreSearchResult>,
    search_media_filter: Cell<SearchMediaFilter>,
    search_price_filter: Cell<SearchPriceFilter>,
    active_detail_card: RefCell<Option<StoreProductCard>>,
    active_detail_full: RefCell<Option<StoreProductDetail>>,
    active_detail_reviews: RefCell<Vec<StoreReview>>,
    detail_loading: Cell<bool>,
    installed_apps: RefCell<Vec<AppEntry>>,
    account: RefCell<Option<msstore::MsAccountInfo>>,
    checking_updates: Cell<bool>,
    available_updates: RefCell<HashMap<String, msstore::StoreAppUpdate>>,
    last_update_check: RefCell<Option<glib::DateTime>>,
    last_update_error: RefCell<Option<String>>,
    update_queue: RefCell<Vec<msstore::StoreAppUpdate>>,
    update_batch_active: Cell<bool>,
    update_batch_failures: RefCell<Vec<String>>,
    active_install: RefCell<Option<ActiveInstall>>,
    busy_uninstall_id: RefCell<Option<String>>,
    progress_bindings: RefCell<Vec<ProgressBinding>>,
    image_slots: RefCell<HashMap<String, Vec<ImageSlot>>>,
    inflight_images: RefCell<HashSet<String>>,
    search_seq: Cell<u64>,
    search_timer: RefCell<Option<glib::SourceId>>,
    window_size: Cell<(i32, i32)>,
    rail_is_bottom: Cell<Option<bool>>,
    spotlight_mid: RefCell<Option<gtk::Box>>,
    detail_hero: RefCell<Option<gtk::Box>>,
    detail_pills: RefCell<Option<gtk::Box>>,
    detail_spec_rows: RefCell<Vec<(gtk::Box, gtk::Label)>>,
    lib_rows: RefCell<Vec<gtk::Box>>,
    active_flows: RefCell<Vec<gtk::FlowBox>>,
    tx: mpsc::Sender<MsWorkerEvent>,
}

impl MsStoreWindow {
    /// Open and present the standalone Microsoft Store window.
    #[allow(clippy::too_many_lines)]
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

        let (notice_bar, notice_label) = build_notice_bar();
        let content_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(22).build();
        content_box.add_css_class("ms-page");
        let page_wrap = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).build();
        page_wrap.append(&notice_bar);
        page_wrap.append(&content_box);

        let content_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .vexpand(true)
            .hexpand(true)
            .child(&page_wrap)
            .build();
        content_scroll.add_css_class("ms-canvas");

        let body_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).vexpand(true).build();
        body_row.append(&rail_parts.rail);
        body_row.append(&content_scroll);
        window.set_child(Some(&body_row));

        let (tx, rx) = mpsc::channel();
        let store = Rc::new(Self {
            window: window.clone(),
            back_btn: hdr.back_btn,
            logo: hdr.logo,
            brand_lbl: hdr.brand_lbl,
            search_entry: hdr.search_entry,
            account_slot: hdr.account_slot,
            body_row,
            rail: rail_parts.rail,
            rail_spacer: rail_parts.spacer,
            rail_buttons: RefCell::new(rail_parts.buttons),
            all_stores_btn: rail_parts.all_stores_btn,
            lib_badge: rail_parts.lib_badge,
            notice_bar,
            notice_label,
            content_box,
            content_scroll,
            page: Cell::new(NavPage::Home),
            spotlight_idx: Cell::new(0),
            home_charts: RefCell::new(StoreHomeCharts::default()),
            apps_catalog: RefCell::new(StoreAppsCatalog::default()),
            games_charts: RefCell::new(StoreGamesCharts::default()),
            home_loaded: Cell::new(false),
            apps_loaded: Cell::new(false),
            games_loaded: Cell::new(false),
            search_active: Cell::new(false),
            search_query_text: RefCell::new(String::new()),
            search_results_cache: RefCell::new(StoreSearchResult::default()),
            search_media_filter: Cell::new(SearchMediaFilter::All),
            search_price_filter: Cell::new(SearchPriceFilter::All),
            active_detail_card: RefCell::new(None),
            active_detail_full: RefCell::new(None),
            active_detail_reviews: RefCell::new(Vec::new()),
            detail_loading: Cell::new(false),
            installed_apps: RefCell::new(Vec::new()),
            account: RefCell::new(None),
            checking_updates: Cell::new(false),
            available_updates: RefCell::new(HashMap::new()),
            last_update_check: RefCell::new(None),
            last_update_error: RefCell::new(None),
            update_queue: RefCell::new(Vec::new()),
            update_batch_active: Cell::new(false),
            update_batch_failures: RefCell::new(Vec::new()),
            active_install: RefCell::new(None),
            busy_uninstall_id: RefCell::new(None),
            progress_bindings: RefCell::new(Vec::new()),
            image_slots: RefCell::new(HashMap::new()),
            inflight_images: RefCell::new(HashSet::new()),
            search_seq: Cell::new(0),
            search_timer: RefCell::new(None),
            window_size: Cell::new((0, 0)),
            rail_is_bottom: Cell::new(None),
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
        store.wire_hero_auto_rotate();
        store.highlight_rail(Some(NavPage::Home));
        store.render_account_widget();
        store.render_current_page();
        store.refresh_async();
        store.load_home_charts_async();

        let keep = Rc::clone(&store);
        window.connect_close_request(move |_| {
            ACTIVE_MSSTORE.with(|slot| {
                slot.borrow_mut().take();
            });
            drop(keep.active_install.borrow());
            glib::Propagation::Proceed
        });
        window.present();
    }

    fn wire_hero_auto_rotate(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(HERO_AUTO_ROTATE_SECS, move || {
            let Some(win) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if win.page.get() == NavPage::Home && win.active_detail_card.borrow().is_none() && !win.search_active.get()
            {
                let count = win.home_charts.borrow().hero_items.len();
                if count > 1 {
                    win.spotlight_idx.set((win.spotlight_idx.get() + 1) % count);
                    win.render_home();
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn wire_responsive_layout(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        window_size::follow(&self.window, move |w, h| {
            if let Some(store) = weak.upgrade() {
                store.apply_responsive_layout(w, h);
            }
        });
    }

    fn effective_size(&self) -> (i32, i32) {
        let (w, h) = self.window_size.get();
        if w > 0 && h > 0 { (w, h) } else { effective_window_dims(&self.window) }
    }

    fn content_viewport_width(&self) -> i32 {
        let (w, h) = self.effective_size();
        let bottom = is_bottom_rail(w, h);
        let rail_w = if bottom { 0 } else { 76 };
        let pad = if w < 640 { 28 } else { 56 };
        (w - rail_w - pad).max(240)
    }

    fn apply_responsive_layout(&self, w: i32, h: i32) {
        self.window_size.set((w, h));
        let tier = WidthTier::for_width(w);
        let orient = Orientation::for_size(w, h);
        let density = Density::for_size(w, h);
        window_size::set_classes(&self.window, tier, density, orient);

        self.brand_lbl.set_visible(w >= 640);
        self.logo.set_visible(w >= 480);
        // In a narrow window the search gets what the account and the window's buttons leave.
        let narrow = w < 640;
        self.search_entry.set_hexpand(narrow);
        self.search_entry.set_width_request(if narrow {
            -1
        } else {
            responsive::centered_clamp_width(w, 220, 440, 220)
        });
        self.apply_rail_placement(is_bottom_rail(w, h));
        self.sync_active_page_layout();
    }

    fn apply_rail_placement(&self, bottom_rail: bool) {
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
        let (w, _h) = self.effective_size();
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
                win.search_active.set(false);
                win.active_detail_card.replace(None);
                win.active_detail_full.replace(None);
                win.back_btn.set_visible(false);
                win.highlight_rail(Some(win.page.get()));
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

    fn show_notice(&self, msg: &str, is_error: bool) {
        self.notice_label.set_label(msg);
        if is_error {
            self.notice_bar.add_css_class("error");
        } else {
            self.notice_bar.remove_css_class("error");
        }
        self.notice_bar.set_visible(true);
    }

    fn hide_notice(&self) {
        self.notice_bar.set_visible(false);
    }

    fn cancel_pending_search(&self) {
        self.search_seq.set(self.search_seq.get().wrapping_add(1));
        if let Some(src) = self.search_timer.borrow_mut().take() {
            src.remove();
        }
    }

    fn navigate_to(self: &Rc<Self>, page: NavPage) {
        self.cancel_pending_search();
        self.hide_notice();
        self.search_active.set(false);
        self.page.set(page);
        self.active_detail_card.replace(None);
        self.active_detail_full.replace(None);
        self.active_detail_reviews.borrow_mut().clear();
        self.back_btn.set_visible(false);
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        self.highlight_rail(Some(page));
        self.content_scroll.vadjustment().set_value(0.0);
        match page {
            NavPage::Home if !self.home_loaded.get() => self.load_home_charts_async(),
            NavPage::Apps if !self.apps_loaded.get() => self.load_apps_catalog_async(),
            NavPage::Gaming if !self.games_loaded.get() => self.load_games_charts_async(),
            NavPage::Library => self.refresh_async(),
            _ => {}
        }
        self.render_current_page();
    }

    fn go_back(self: &Rc<Self>) {
        if self.active_detail_card.borrow().is_some() {
            self.active_detail_card.replace(None);
            self.active_detail_full.replace(None);
            self.active_detail_reviews.borrow_mut().clear();
            let q = self.search_entry.text().to_string();
            if !q.trim().is_empty() && self.search_active.get() {
                self.highlight_rail(None);
                self.render_search_results();
            } else {
                self.cancel_pending_search();
                self.search_active.set(false);
                self.back_btn.set_visible(false);
                self.highlight_rail(Some(self.page.get()));
                self.render_current_page();
            }
            return;
        }
        if !self.search_entry.text().is_empty() || self.search_active.get() {
            self.cancel_pending_search();
            self.search_active.set(false);
            self.search_entry.set_text("");
            self.back_btn.set_visible(false);
            self.highlight_rail(Some(self.page.get()));
            self.render_current_page();
        }
    }

    fn highlight_rail(&self, active: Option<NavPage>) {
        for (nav, btn) in self.rail_buttons.borrow().iter() {
            if active == Some(*nav) {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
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

    fn check_updates_async(self: &Rc<Self>) {
        if self.checking_updates.get() {
            return;
        }
        self.checking_updates.set(true);
        self.last_update_error.replace(None);
        if self.page.get() == NavPage::Library
            && self.active_detail_card.borrow().is_none()
            && !self.search_active.get()
        {
            self.render_library();
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let installed = msstore::list_installed_msstore();
            let account = msstore::linked_microsoft_account_info();
            let result = msstore::check_msstore_updates_cli();
            let checked_at = glib::DateTime::now_local().or_else(|_| glib::DateTime::now_utc()).ok();
            let _ = tx.send(MsWorkerEvent::UpdatesChecked { installed, account, checked_at, result });
            wake_msstore_ui();
        });
    }

    fn start_update_for(self: &Rc<Self>, update: &msstore::StoreAppUpdate) {
        if self.is_busy() {
            return;
        }
        if !msstore::valid_msstore_id(&update.product_id) {
            self.show_notice("This app cannot be updated right now.", true);
            return;
        }
        self.hide_notice();
        let entry =
            self.installed_apps.borrow().iter().find(|e| e.package.eq_ignore_ascii_case(&update.product_id)).cloned();
        let icon_fallback = entry
            .as_ref()
            .filter(|e| !Path::new(&e.icon).is_absolute())
            .map_or_else(|| "applications-utilities-symbolic".to_owned(), |e| e.icon.clone());
        self.active_install.replace(Some(ActiveInstall {
            product_id: update.product_id.clone(),
            title: update.name.clone(),
            icon_url: None,
            icon_fallback,
            tile_tone: "tile-slate".to_owned(),
            pct: 0,
            received: String::new(),
            total: String::new(),
            phase: "Updating".to_owned(),
        }));
        self.render_current_page();

        let pid = update.product_id.clone();
        let title = update.name.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = run_msstore_install_with_progress(&pid, &title, &tx);
            let _ = tx.send(MsWorkerEvent::PackageChanged { product_id: pid, title, installed: true, result });
            wake_msstore_ui();
        });
    }

    fn start_update_all(self: &Rc<Self>) {
        if self.is_busy() {
            return;
        }
        let mut updates: Vec<msstore::StoreAppUpdate> = self.available_updates.borrow().values().cloned().collect();
        updates.sort_by_key(|u| u.name.to_ascii_lowercase());
        let Some(first) = updates.first().cloned() else {
            return;
        };
        self.update_batch_active.set(true);
        self.update_batch_failures.borrow_mut().clear();
        self.update_queue.replace(updates.into_iter().skip(1).collect());
        self.start_update_for(&first);
    }

    fn load_home_charts_async(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let charts = msstore::fetch_home_charts();
            let _ = tx.send(MsWorkerEvent::HomeLoaded(charts));
            wake_msstore_ui();
        });
    }

    fn load_apps_catalog_async(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let apps = msstore::fetch_apps_catalog();
            let _ = tx.send(MsWorkerEvent::AppsLoaded(apps));
            wake_msstore_ui();
        });
    }

    fn load_games_charts_async(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let games = msstore::fetch_games_charts();
            let _ = tx.send(MsWorkerEvent::GamesLoaded(games));
            wake_msstore_ui();
        });
    }

    fn run_live_search(self: &Rc<Self>, query: &str) {
        let q = query.trim().to_owned();
        if q.is_empty() {
            return;
        }
        let seq = self.search_seq.get().wrapping_add(1);
        self.search_seq.set(seq);
        self.search_active.set(true);
        self.search_query_text.replace(q.clone());
        self.active_detail_card.replace(None);
        self.active_detail_full.replace(None);
        self.back_btn.set_visible(true);
        // Clear sidebar selection during search (#136).
        self.highlight_rail(None);
        self.render_loading_view(&format!("Searching for \"{q}\"…"));
        let filter = self.search_media_filter.get();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = msstore::search_store_cards(&q, filter);
            let _ = tx.send(MsWorkerEvent::SearchResults { seq, query: q, result });
            wake_msstore_ui();
        });
    }

    fn request_image(&self, url: &str, cache_key: &str, slot: ImageSlot) {
        if let Some(existing) = msstore::existing_cached_image(cache_key) {
            apply_texture_to_slot(&slot, &existing);
            return;
        }
        self.image_slots.borrow_mut().entry(cache_key.to_owned()).or_default().push(slot);
        if !self.inflight_images.borrow_mut().insert(cache_key.to_owned()) {
            return;
        }
        let url = url.to_owned();
        let key = cache_key.to_owned();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if let Some(path) = msstore::fetch_cached_image(&url, &key) {
                let _ = tx.send(MsWorkerEvent::ImageReady { cache_key: key, path });
                wake_msstore_ui();
            }
        });
    }

    fn trigger_microsoft_sign_in(self: &Rc<Self>) {
        self.show_notice("Opening browser for Microsoft Account sign-in…", false);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let out = Command::new("neodesk").args(["accounts", "sign-in", "microsoft"]).output();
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
            menu_btn.set_child(Some(&gtk::Label::new(Some(&acc.initials))));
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

    #[allow(clippy::too_many_lines)]
    fn handle_event(self: &Rc<Self>, ev: MsWorkerEvent) {
        match ev {
            MsWorkerEvent::Refreshed { installed, account } => {
                let count = installed.len();
                self.installed_apps.replace(installed);
                self.account.replace(account);
                self.lib_badge.set_label(&count.to_string());
                self.lib_badge.set_visible(count > 0);
                self.render_account_widget();
                if self.page.get() == NavPage::Library
                    && self.active_detail_card.borrow().is_none()
                    && !self.search_active.get()
                {
                    self.render_library();
                }
            }
            MsWorkerEvent::UpdatesChecked { installed, account, checked_at, result } => {
                self.checking_updates.set(false);
                let count = installed.len();
                self.installed_apps.replace(installed);
                self.account.replace(account);
                self.lib_badge.set_label(&count.to_string());
                self.lib_badge.set_visible(count > 0);
                self.render_account_widget();
                match result {
                    Ok(report) => {
                        let mut map = HashMap::new();
                        for u in report.updates {
                            map.insert(u.product_id.to_ascii_uppercase(), u);
                        }
                        self.available_updates.replace(map);
                        self.last_update_check.replace(checked_at);
                        if report.errors.is_empty() {
                            self.last_update_error.replace(None);
                            self.hide_notice();
                        } else {
                            let summary = format!(
                                "Some apps could not be checked ({}): {}",
                                report.errors.len(),
                                report.errors[0]
                            );
                            self.last_update_error.replace(Some(summary.clone()));
                            self.show_notice(&summary, true);
                        }
                    }
                    Err(err) => {
                        self.last_update_error.replace(Some(err.clone()));
                        self.show_notice(&format!("Could not check for updates: {err}"), true);
                    }
                }
                if self.page.get() == NavPage::Library
                    && self.active_detail_card.borrow().is_none()
                    && !self.search_active.get()
                {
                    self.render_library();
                }
            }
            MsWorkerEvent::HomeLoaded(charts) => {
                self.home_charts.replace(charts);
                self.home_loaded.set(true);
                if self.page.get() == NavPage::Home
                    && self.active_detail_card.borrow().is_none()
                    && !self.search_active.get()
                {
                    self.render_home();
                }
            }
            MsWorkerEvent::AppsLoaded(apps) => {
                self.apps_catalog.replace(apps);
                self.apps_loaded.set(true);
                if self.page.get() == NavPage::Apps
                    && self.active_detail_card.borrow().is_none()
                    && !self.search_active.get()
                {
                    self.render_apps_page();
                }
            }
            MsWorkerEvent::GamesLoaded(games) => {
                self.games_charts.replace(games);
                self.games_loaded.set(true);
                if self.page.get() == NavPage::Gaming
                    && self.active_detail_card.borrow().is_none()
                    && !self.search_active.get()
                {
                    self.render_games_page();
                }
            }
            MsWorkerEvent::SearchResults { seq, query, result } => {
                if seq != self.search_seq.get() {
                    return;
                }
                self.search_query_text.replace(query);
                self.search_results_cache.replace(result);
                if self.search_active.get() && self.active_detail_card.borrow().is_none() {
                    self.render_search_results();
                }
            }
            MsWorkerEvent::DetailLoaded { product_id, detail, reviews } => {
                let matches = self
                    .active_detail_card
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| c.product_id.eq_ignore_ascii_case(&product_id));
                if !matches {
                    return;
                }
                self.detail_loading.set(false);
                let detail = detail.map(|b| *b);
                if let Some(ref d) = detail {
                    self.active_detail_card.replace(Some(d.card.clone()));
                }
                self.active_detail_full.replace(detail);
                self.active_detail_reviews.replace(reviews);
                self.render_detail();
            }
            MsWorkerEvent::ImageReady { cache_key, path } => {
                self.inflight_images.borrow_mut().remove(&cache_key);
                if let Some(slots) = self.image_slots.borrow_mut().remove(&cache_key) {
                    for slot in slots {
                        apply_texture_to_slot(&slot, &path);
                    }
                }
            }
            MsWorkerEvent::InstallProgress { product_id, pct, received, total, phase } => {
                let updated = {
                    let mut guard = self.active_install.borrow_mut();
                    if let Some(state) = guard.as_mut()
                        && state.product_id.eq_ignore_ascii_case(&product_id)
                    {
                        state.pct = pct;
                        if !received.is_empty() {
                            state.received = received;
                        }
                        if !total.is_empty() {
                            state.total = total;
                        }
                        if !phase.is_empty() {
                            state.phase = phase;
                        }
                        Some(state.clone())
                    } else {
                        None
                    }
                };
                if let Some(state) = updated {
                    self.update_live_progress_widgets(&state);
                }
            }
            MsWorkerEvent::PackageChanged { product_id, title, installed, result } => {
                if installed {
                    self.active_install.replace(None);
                } else {
                    self.busy_uninstall_id.replace(None);
                }
                let in_batch = installed && self.update_batch_active.get();
                match result {
                    Ok(()) => {
                        if !in_batch {
                            self.hide_notice();
                        }
                        self.available_updates.borrow_mut().remove(&product_id.to_ascii_uppercase());
                        if let Some(mut card) = self.active_detail_card.borrow().clone()
                            && card.product_id.eq_ignore_ascii_case(&product_id)
                        {
                            card.installed = installed;
                            self.active_detail_card.replace(Some(card));
                        }
                        if let Some(mut det) = self.active_detail_full.borrow().clone()
                            && det.card.product_id.eq_ignore_ascii_case(&product_id)
                        {
                            det.card.installed = installed;
                            self.active_detail_full.replace(Some(det));
                        }
                        self.refresh_async();
                    }
                    Err(err) => {
                        if in_batch {
                            self.update_batch_failures.borrow_mut().push(format!("{title} ({err})"));
                        } else {
                            self.show_notice(&format!("Could not complete action for {title}: {err}"), true);
                        }
                    }
                }
                let next_queued = if in_batch {
                    let mut q = self.update_queue.borrow_mut();
                    if q.is_empty() { None } else { Some(q.remove(0)) }
                } else {
                    None
                };
                if let Some(next_upd) = next_queued {
                    self.start_update_for(&next_upd);
                } else {
                    if in_batch {
                        self.update_batch_active.set(false);
                        let failures = std::mem::take(&mut *self.update_batch_failures.borrow_mut());
                        if let Some(msg) = format_batch_update_failures(&failures) {
                            self.show_notice(&msg, true);
                        } else {
                            self.hide_notice();
                        }
                    }
                    self.render_current_page();
                }
            }
            MsWorkerEvent::SignInFinished { ok, message } => {
                self.show_notice(&message, !ok);
                self.refresh_async();
            }
        }
    }

    fn update_live_progress_widgets(&self, state: &ActiveInstall) {
        let frac = f64::from(state.pct.min(100)) / 100.0;
        for b in self.progress_bindings.borrow().iter() {
            if !b.product_id.eq_ignore_ascii_case(&state.product_id) {
                continue;
            }
            if let Some(ref btn) = b.button {
                let lbl = if b.compact_button { state.compact_button_label() } else { state.detail_button_label() };
                btn.set_label(&lbl);
            }
            if let Some(ref bar) = b.bar {
                bar.set_fraction(frac);
            }
            if let Some(ref lbl) = b.status_label {
                lbl.set_label(&state.library_status_line());
            }
        }
    }

    fn clear_content(&self) {
        self.spotlight_mid.replace(None);
        self.detail_hero.replace(None);
        self.detail_pills.replace(None);
        self.detail_spec_rows.borrow_mut().clear();
        self.lib_rows.borrow_mut().clear();
        self.active_flows.borrow_mut().clear();
        self.progress_bindings.borrow_mut().clear();
        self.image_slots.borrow_mut().clear();
        while let Some(child) = self.content_box.first_child() {
            self.content_box.remove(&child);
        }
    }

    fn render_loading_view(&self, heading: &str) {
        self.clear_content();
        let box_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).margin_top(12).build();
        let spin = gtk::Spinner::new();
        spin.start();
        let lbl = gtk::Label::builder().label(heading).halign(gtk::Align::Start).build();
        lbl.add_css_class("ms-section-title");
        box_row.append(&spin);
        box_row.append(&lbl);
        self.content_box.append(&box_row);
    }

    fn render_current_page(self: &Rc<Self>) {
        if self.active_detail_card.borrow().is_some() {
            self.render_detail();
            return;
        }
        if self.search_active.get() {
            self.render_search_results();
            return;
        }
        match self.page.get() {
            NavPage::Home => self.render_home(),
            NavPage::Apps => self.render_apps_page(),
            NavPage::Gaming => self.render_games_page(),
            NavPage::Library => self.render_library(),
        }
    }

    fn is_installed_live(&self, product_id: &str) -> bool {
        self.installed_apps.borrow().iter().any(|e| e.package.eq_ignore_ascii_case(product_id))
            || msstore::is_msstore_installed(product_id)
    }

    fn is_busy(&self) -> bool {
        self.active_install.borrow().is_some() || self.busy_uninstall_id.borrow().is_some()
    }

    fn active_install_for(&self, product_id: &str) -> Option<ActiveInstall> {
        self.active_install.borrow().clone().filter(|s| s.product_id.eq_ignore_ascii_case(product_id))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_centered_logo_tile(
        &self,
        product_id: &str,
        icon_url: Option<&str>,
        local_icon_path: Option<&str>,
        fallback_icon: &str,
        tone_cls: &str,
        pixel_size: i32,
        size_cls: &str,
    ) -> gtk::Box {
        let tile_px = if size_cls == "ms-tile-lg" { 104 } else { 72 };
        let tile = gtk::Box::builder()
            .width_request(tile_px)
            .height_request(tile_px)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(false)
            .vexpand(false)
            .overflow(gtk::Overflow::Hidden)
            .build();
        tile.set_hexpand_set(true);
        tile.set_hexpand(false);
        tile.set_vexpand_set(true);
        tile.set_vexpand(false);
        tile.add_css_class(size_cls);

        let stack = gtk::Stack::builder()
            .width_request(tile_px)
            .height_request(tile_px)
            .hexpand(false)
            .vexpand(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();

        let fallback = gtk::Image::from_icon_name(fallback_icon);
        fallback.set_pixel_size(pixel_size);
        fallback.set_halign(gtk::Align::Center);
        fallback.set_valign(gtk::Align::Center);
        stack.add_named(&fallback, Some("fallback"));

        let logo_img = gtk::Image::new();
        logo_img.set_pixel_size(tile_px);
        logo_img.set_halign(gtk::Align::Center);
        logo_img.set_valign(gtk::Align::Center);
        stack.add_named(&logo_img, Some("logo"));
        stack.set_visible_child_name("fallback");
        tile.append(&stack);

        let cache_key = format!("logo-{}", product_id.to_ascii_uppercase());
        if let Some(existing) = msstore::existing_cached_image(&cache_key) {
            let slot = ImageSlot::Logo { stack, image: logo_img, tile: tile.clone() };
            apply_texture_to_slot(&slot, &existing);
            return tile;
        }
        if let Some(local) = local_icon_path
            && Path::new(local).is_file()
        {
            let slot = ImageSlot::Logo { stack, image: logo_img, tile: tile.clone() };
            apply_texture_to_slot(&slot, Path::new(local));
            return tile;
        }

        tile.add_css_class(tone_cls);
        if let Some(url) = icon_url {
            self.request_image(url, &cache_key, ImageSlot::Logo { stack, image: logo_img, tile: tile.clone() });
        }
        tile
    }

    fn render_home(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(false);

        if !self.home_loaded.get() {
            self.render_loading_view("Loading apps and games from the Microsoft Store…");
            return;
        }

        let charts = self.home_charts.borrow().clone();
        if charts.offline {
            self.append_offline_banner(
                "Offline — Microsoft Store live charts are unreachable. Showing saved featured apps.",
            );
        }
        if !charts.hero_items.is_empty() {
            self.content_box.append(&self.build_spotlight_banner(&charts.hero_items));
        }
        if !charts.top_free_apps.is_empty() {
            let heading = if charts.offline { "Featured apps (offline)" } else { "Top free apps" };
            self.append_card_shelf(heading, Some(NavPage::Apps), &charts.top_free_apps, 6);
        }
        if !charts.top_free_games.is_empty() {
            self.append_card_shelf("Top free games", Some(NavPage::Gaming), &charts.top_free_games, 6);
        }
        if !charts.trending_apps.is_empty() {
            let heading = if charts.offline { "More featured apps (offline)" } else { "Trending" };
            self.append_card_shelf(heading, Some(NavPage::Apps), &charts.trending_apps, 6);
        }
        self.sync_active_page_layout();
    }

    fn append_offline_banner(&self, message: &str) {
        let banner = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        banner.add_css_class("ms-notice-bar");
        banner.append(&gtk::Image::from_icon_name("network-offline-symbolic"));
        let lbl = gtk::Label::builder().label(message).xalign(0.0).wrap(true).hexpand(true).build();
        banner.append(&lbl);
        self.content_box.append(&banner);
    }

    #[allow(clippy::too_many_lines)]
    fn build_spotlight_banner(self: &Rc<Self>, hero_items: &[StoreProductCard]) -> gtk::Overlay {
        let count = hero_items.len();
        let active_spot = self.spotlight_idx.get() % count;
        let spot = &hero_items[active_spot];
        let installed = self.is_installed_live(&spot.product_id);

        let shell = gtk::Overlay::builder().hexpand(true).overflow(gtk::Overflow::Hidden).build();
        shell.add_css_class("ms-hero-shell");
        shell.add_css_class(&format!("spot-{}", active_spot % 4));

        let bg_pic = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        shell.set_child(Some(&bg_pic));
        if let Some(ref hero_url) = spot.hero_url {
            let key = format!("hero-{}", spot.product_id);
            self.request_image(hero_url, &key, ImageSlot::Cover { picture: bg_pic });
        }

        let scrim = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).hexpand(true).build();
        scrim.add_css_class("ms-hero-scrim");

        let chip_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let chip = gtk::Label::builder()
            .label("Apps from the Microsoft Store")
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        chip.add_css_class("ms-hero-chip");
        chip_row.append(&chip);
        chip_row.append(&gtk::Box::builder().hexpand(true).build());

        if count > 1 {
            let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
            prev_btn.add_css_class("ms-secondary-btn");
            let weak_p = Rc::downgrade(self);
            prev_btn.connect_clicked(move |_| {
                if let Some(win) = weak_p.upgrade() {
                    let cur = win.spotlight_idx.get();
                    win.spotlight_idx.set(if cur == 0 { count - 1 } else { cur - 1 });
                    win.render_home();
                }
            });
            let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
            next_btn.add_css_class("ms-secondary-btn");
            let weak_n = Rc::downgrade(self);
            next_btn.connect_clicked(move |_| {
                if let Some(win) = weak_n.upgrade() {
                    win.spotlight_idx.set((win.spotlight_idx.get() + 1) % count);
                    win.render_home();
                }
            });
            chip_row.append(&prev_btn);
            chip_row.append(&next_btn);
        }
        scrim.append(&chip_row);

        let mid = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(18)
            .vexpand(true)
            .valign(gtk::Align::Center)
            .build();
        self.spotlight_mid.replace(Some(mid.clone()));
        mid.append(&self.build_centered_logo_tile(
            &spot.product_id,
            spot.icon_url.as_deref(),
            None,
            &spot.icon_fallback,
            &spot.tile_tone,
            64,
            "ms-tile-lg",
        ));

        let hero_text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let h_title = gtk::Label::builder()
            .label(&spot.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        h_title.add_css_class("ms-hero-title");
        hero_text.append(&h_title);

        if !spot.summary.is_empty() {
            let h_sub = gtk::Label::builder()
                .label(&spot.summary)
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(58)
                .build();
            h_sub.add_css_class("ms-hero-sub");
            hero_text.append(&h_sub);
        }

        let meta_parts = format_card_meta_line(spot);
        let h_meta = gtk::Label::builder()
            .label(&meta_parts)
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        h_meta.add_css_class("ms-app-rating");
        hero_text.append(&h_meta);
        mid.append(&hero_text);
        scrim.append(&mid);

        let cta_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let installing = self.active_install_for(&spot.product_id);
        let action = primary_action_for_card(spot, installed, installing.as_ref(), false);
        let get_btn = gtk::Button::with_label(action.label());
        get_btn.add_css_class("ms-get-btn");
        if let PrimaryStoreAction::BuyOnWeb { ref tooltip, .. } = action {
            get_btn.set_tooltip_text(Some(tooltip));
        }
        get_btn.set_sensitive(!self.is_busy() || installed || matches!(action, PrimaryStoreAction::BuyOnWeb { .. }));
        if installing.is_some() && matches!(action, PrimaryStoreAction::Install { .. }) {
            self.progress_bindings.borrow_mut().push(ProgressBinding {
                product_id: spot.product_id.clone(),
                button: Some(get_btn.clone()),
                compact_button: false,
                bar: None,
                status_label: None,
            });
        }
        let weak_g = Rc::downgrade(self);
        let card_g = spot.clone();
        get_btn.connect_clicked(move |_| {
            if let Some(win) = weak_g.upgrade() {
                if win.is_installed_live(&card_g.product_id) {
                    win.launch_app(&card_g.product_id, &card_g.title);
                } else if msstore::requires_store_purchase(&card_g) {
                    win.open_store_web_page(&card_g.product_id);
                } else {
                    win.run_install(&card_g);
                }
            }
        });

        let det_btn = gtk::Button::with_label("See details");
        det_btn.add_css_class("ms-secondary-btn");
        let weak_d = Rc::downgrade(self);
        let card_d = spot.clone();
        det_btn.connect_clicked(move |_| {
            if let Some(win) = weak_d.upgrade() {
                win.open_detail(card_d.clone());
            }
        });
        cta_row.append(&get_btn);
        cta_row.append(&det_btn);
        cta_row.append(&gtk::Box::builder().hexpand(true).build());
        if count > 1 {
            cta_row.append(&self.build_spotlight_dots(count, active_spot));
        }
        scrim.append(&cta_row);
        shell.add_overlay(&scrim);
        shell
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

    fn append_card_shelf(
        self: &Rc<Self>,
        heading: &str,
        see_all_target: Option<NavPage>,
        cards: &[StoreProductCard],
        max_items: usize,
    ) {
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
        hdr.append(&lbl);
        if let Some(target) = see_all_target {
            let see_all = gtk::Button::with_label("See all ›");
            see_all.add_css_class("ms-see-all");
            let weak = Rc::downgrade(self);
            see_all.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade() {
                    win.navigate_to(target);
                }
            });
            hdr.append(&see_all);
        }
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
        for card in cards.iter().take(max_items) {
            flow.insert(&self.build_store_card(card), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
    }

    fn render_apps_page(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(false);
        if !self.apps_loaded.get() {
            self.render_loading_view("Loading apps from the Microsoft Store…");
            return;
        }
        let h = gtk::Label::builder().label("Apps").halign(gtk::Align::Start).xalign(0.0).wrap(true).build();
        h.add_css_class("ms-hero-title");
        let sub = gtk::Label::builder()
            .label("Apps from the Microsoft Store — use the search bar above to browse the full catalog")
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("ms-app-sub");
        self.content_box.append(&h);
        self.content_box.append(&sub);

        let catalog = self.apps_catalog.borrow().clone();
        if catalog.offline {
            self.append_offline_banner(
                "Offline — Microsoft Store live catalog is unreachable. Showing saved featured apps.",
            );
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
        for card in &catalog.items {
            flow.insert(&self.build_store_card(card), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
        self.sync_active_page_layout();
    }

    fn render_games_page(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(false);
        if !self.games_loaded.get() {
            self.render_loading_view("Loading PC games charts…");
            return;
        }
        let h = gtk::Label::builder().label("Gaming").halign(gtk::Align::Start).xalign(0.0).wrap(true).build();
        h.add_css_class("ms-hero-title");
        let sub = gtk::Label::builder()
            .label("PC games from the Microsoft Store charts")
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("ms-app-sub");
        self.content_box.append(&h);
        self.content_box.append(&sub);

        let charts = self.games_charts.borrow().clone();
        if charts.offline || (charts.top_free_games.is_empty() && charts.popular_games.is_empty()) {
            self.append_offline_banner(
                "Offline — connect to the internet to load live Microsoft Store PC games charts.",
            );
            return;
        }
        if !charts.top_free_games.is_empty() {
            self.append_card_shelf("Top free games", None, &charts.top_free_games, 18);
        }
        if !charts.popular_games.is_empty() {
            self.append_card_shelf("Popular & top rated games", None, &charts.popular_games, 18);
        }
        self.sync_active_page_layout();
    }

    fn render_search_results(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(true);
        self.highlight_rail(None);

        let query = self.search_query_text.borrow().clone();
        let h = gtk::Label::builder()
            .label(format!("Results for \"{query}\""))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .build();
        h.add_css_class("ms-section-title");
        self.content_box.append(&h);

        // Filter chips: Apps / Games + Price (All / Free / Paid) (#136).
        let filters_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let cur_media = self.search_media_filter.get();
        for (label, target) in
            [("All", SearchMediaFilter::All), ("Apps", SearchMediaFilter::Apps), ("Games", SearchMediaFilter::Games)]
        {
            let btn = gtk::Button::with_label(label);
            btn.add_css_class("ms-filter-chip");
            if cur_media == target {
                btn.add_css_class("active");
            }
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade()
                    && win.search_media_filter.get() != target
                {
                    win.search_media_filter.set(target);
                    let q = win.search_query_text.borrow().clone();
                    win.run_live_search(&q);
                }
            });
            filters_row.append(&btn);
        }

        filters_row.append(&gtk::Box::builder().width_request(12).build());
        let cur_price = self.search_price_filter.get();
        for (label, target) in [
            ("Any price", SearchPriceFilter::All),
            ("Free", SearchPriceFilter::Free),
            ("Paid", SearchPriceFilter::Paid),
        ] {
            let btn = gtk::Button::with_label(label);
            btn.add_css_class("ms-filter-chip");
            if cur_price == target {
                btn.add_css_class("active");
            }
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade() {
                    win.search_price_filter.set(target);
                    win.render_search_results();
                }
            });
            filters_row.append(&btn);
        }
        self.content_box.append(&filters_row);

        let search_res = self.search_results_cache.borrow().clone();
        if search_res.offline {
            self.append_offline_banner(
                "Offline — Microsoft Store live search is unreachable. Showing matches from saved featured apps.",
            );
        }
        let filtered: Vec<&StoreProductCard> = search_res
            .items
            .iter()
            .filter(|c| match cur_price {
                SearchPriceFilter::All => true,
                SearchPriceFilter::Free => c.is_free,
                SearchPriceFilter::Paid => !c.is_free,
            })
            .collect();

        if filtered.is_empty() {
            let empty = gtk::Label::builder()
                .label("No matching apps or games found — try adjusting your filters or search term.")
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
        for card in filtered {
            flow.insert(&self.build_store_card(card), -1);
        }
        self.active_flows.borrow_mut().push(flow.clone());
        self.content_box.append(&flow);
        self.sync_active_page_layout();
    }

    #[allow(clippy::too_many_lines)]
    fn build_store_card(self: &Rc<Self>, item: &StoreProductCard) -> gtk::Box {
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        card.add_css_class("ms-app-card");

        let icon_box = self.build_centered_logo_tile(
            &item.product_id,
            item.icon_url.as_deref(),
            None,
            &item.icon_fallback,
            &item.tile_tone,
            46,
            "ms-tile",
        );
        icon_box.set_halign(gtk::Align::Center);
        card.append(&icon_box);

        let title = gtk::Label::builder()
            .label(&item.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        title.add_css_class("ms-app-title");
        card.append(&title);

        let sub = gtk::Label::builder()
            .label(&item.category)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        sub.add_css_class("ms-app-sub");
        card.append(&sub);

        if let Some(avg) = item.average_rating {
            let rating_text = match item.rating_count_label.as_deref() {
                Some(cnt) => format!("{avg:.1} ★  ({cnt})"),
                None => format!("{avg:.1} ★"),
            };
            let rate = gtk::Label::builder()
                .label(&rating_text)
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            rate.add_css_class("ms-app-rating");
            card.append(&rate);
        }

        let installed = self.is_installed_live(&item.product_id);
        let installing = self.active_install_for(&item.product_id);

        let footer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).margin_top(4).build();
        let price_text = if installed {
            "Installed".to_owned()
        } else if item.display_price.is_empty() {
            "Free".to_owned()
        } else {
            item.display_price.clone()
        };
        let tag = gtk::Label::builder().label(&price_text).halign(gtk::Align::Start).hexpand(true).build();
        tag.add_css_class(if installed { "ms-installed-tag" } else { "ms-free-tag" });
        footer.append(&tag);

        let action = primary_action_for_card(item, installed, installing.as_ref(), true);
        let btn = gtk::Button::with_label(action.label());
        btn.add_css_class(if installed { "ms-open-sm" } else { "ms-get-sm" });
        if let PrimaryStoreAction::BuyOnWeb { ref tooltip, .. } = action {
            btn.set_tooltip_text(Some(tooltip));
        }
        btn.set_sensitive(!self.is_busy() || installed || matches!(action, PrimaryStoreAction::BuyOnWeb { .. }));
        if installing.is_some() && matches!(action, PrimaryStoreAction::Install { .. }) {
            self.progress_bindings.borrow_mut().push(ProgressBinding {
                product_id: item.product_id.clone(),
                button: Some(btn.clone()),
                compact_button: true,
                bar: None,
                status_label: None,
            });
        }
        let weak_b = Rc::downgrade(self);
        let item_b = item.clone();
        btn.connect_clicked(move |_| {
            if let Some(win) = weak_b.upgrade() {
                if win.is_installed_live(&item_b.product_id) {
                    win.launch_app(&item_b.product_id, &item_b.title);
                } else if msstore::requires_store_purchase(&item_b) {
                    win.open_store_web_page(&item_b.product_id);
                } else {
                    win.run_install(&item_b);
                }
            }
        });
        footer.append(&btn);
        card.append(&footer);

        let click = gtk::GestureClick::new();
        let weak_c = Rc::downgrade(self);
        let item_c = item.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(win) = weak_c.upgrade() {
                win.open_detail(item_c.clone());
            }
        });
        card.add_controller(click);
        card
    }

    fn open_detail(self: &Rc<Self>, card: StoreProductCard) {
        self.cancel_pending_search();
        let pid = card.product_id.clone();
        self.active_detail_card.replace(Some(card));
        self.active_detail_full.replace(None);
        self.active_detail_reviews.borrow_mut().clear();
        self.detail_loading.set(true);
        self.back_btn.set_visible(true);
        self.content_scroll.vadjustment().set_value(0.0);
        self.render_detail();

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let detail = msstore::fetch_product_detail(&pid).map(Box::new);
            let reviews = msstore::fetch_product_reviews(&pid);
            let _ = tx.send(MsWorkerEvent::DetailLoaded { product_id: pid, detail, reviews });
            wake_msstore_ui();
        });
    }

    #[allow(clippy::too_many_lines)]
    fn render_detail(self: &Rc<Self>) {
        self.clear_content();
        self.back_btn.set_visible(true);

        let Some(card) = self.active_detail_card.borrow().clone() else {
            return;
        };
        let detail = self.active_detail_full.borrow().clone();
        let reviews = self.active_detail_reviews.borrow().clone();
        let installed = self.is_installed_live(&card.product_id);

        // 1. Header: Logo, Title, Publisher, Rating + Count, Category, Age Rating, Wide Install button.
        let hero = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(22).build();
        hero.add_css_class("ms-detail-card");
        self.detail_hero.replace(Some(hero.clone()));
        hero.append(&self.build_centered_logo_tile(
            &card.product_id,
            card.icon_url.as_deref(),
            msstore::installed_desktop_icon(&card.product_id).as_deref(),
            &card.icon_fallback,
            &card.tile_tone,
            72,
            "ms-tile-lg",
        ));

        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).build();
        let title = gtk::Label::builder()
            .label(&card.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        title.add_css_class("ms-hero-title");
        let pub_lbl = gtk::Label::builder()
            .label(&card.publisher)
            .halign(gtk::Align::Start)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        pub_lbl.add_css_class("ms-pub-link");

        let pills = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).margin_top(4).build();
        self.detail_pills.replace(Some(pills.clone()));

        if let Some(avg) = card.average_rating {
            let cnt = detail
                .as_ref()
                .filter(|d| d.rating_count > 0)
                .map(|d| msstore::format_thousands(d.rating_count))
                .or_else(|| card.rating_count_label.clone());
            let r_txt = match cnt {
                Some(c) => format!("{avg:.1} ★ · {c} ratings"),
                None => format!("{avg:.1} ★"),
            };
            let rate = gtk::Label::builder().label(&r_txt).halign(gtk::Align::Start).build();
            rate.add_css_class("ms-app-rating");
            pills.append(&rate);
        }
        if !card.category.is_empty() {
            let cat_pill = gtk::Label::builder().label(&card.category).halign(gtk::Align::Start).build();
            cat_pill.add_css_class("ms-meta-pill");
            pills.append(&cat_pill);
        }
        if let Some(ref age) = detail.as_ref().and_then(|d| d.age_rating.clone()) {
            let age_pill = gtk::Label::builder().label(age).halign(gtk::Align::Start).build();
            age_pill.add_css_class("ms-meta-pill");
            pills.append(&age_pill);
        }

        col.append(&title);
        col.append(&pub_lbl);
        col.append(&pills);
        col.append(&self.build_detail_actions(&card, installed));
        hero.append(&col);
        self.content_box.append(&hero);

        // 2. Screenshots row (click any screenshot to enlarge in a lightbox!).
        if let Some(ref det) = detail
            && !det.screenshots.is_empty()
        {
            self.content_box.append(&self.build_screenshots_section(&card.product_id, &det.screenshots));
        }

        // 3. Full description with "Show more" / "Show less".
        let full_desc =
            detail.as_ref().map(|d| d.description.as_str()).filter(|s| !s.is_empty()).unwrap_or(card.summary.as_str());
        if !full_desc.is_empty() {
            self.content_box.append(&build_detail_description(full_desc));
        }

        // 4. Real ratings & reviews from Microsoft Store.
        if card.average_rating.is_some() || !reviews.is_empty() {
            let total_cnt = detail.as_ref().map_or(0, |d| d.rating_count);
            self.content_box.append(&build_real_reviews_section(
                card.average_rating,
                total_cnt,
                card.rating_count_label.as_deref(),
                &reviews,
            ));
        }

        // 5. "Discover more" related apps.
        if let Some(ref det) = detail
            && !det.related.is_empty()
        {
            self.append_card_shelf("Discover more", None, &det.related, 6);
        }

        // 6. Collapsible "Additional information" (publisher, category, size, last updated, age rating, privacy).
        let (info_card, spec_rows) = build_additional_info_expander(&card, detail.as_ref());
        self.detail_spec_rows.replace(spec_rows);
        self.content_box.append(&info_card);
        self.sync_active_page_layout();
    }

    fn build_detail_actions(self: &Rc<Self>, card: &StoreProductCard, installed: bool) -> gtk::Box {
        let wrap = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_top(12).build();
        let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let installing = self.active_install_for(&card.product_id);

        if installed {
            let open_btn = gtk::Button::with_label("Open");
            open_btn.add_css_class("ms-get-btn");
            open_btn.set_width_request(140);
            let weak_o = Rc::downgrade(self);
            let pid_o = card.product_id.clone();
            let title_o = card.title.clone();
            open_btn.connect_clicked(move |_| {
                if let Some(win) = weak_o.upgrade() {
                    win.launch_app(&pid_o, &title_o);
                }
            });

            let uninst_btn = gtk::Button::with_label("Uninstall");
            uninst_btn.add_css_class("ms-secondary-btn");
            uninst_btn.set_width_request(140);
            uninst_btn.set_sensitive(!self.is_busy());
            let weak_u = Rc::downgrade(self);
            let entry_u = card.to_app_entry();
            uninst_btn.connect_clicked(move |_| {
                if let Some(win) = weak_u.upgrade() {
                    win.run_uninstall(&entry_u);
                }
            });
            actions.append(&open_btn);
            actions.append(&uninst_btn);
        } else {
            let action = primary_action_for_card(card, false, installing.as_ref(), false);
            match action {
                PrimaryStoreAction::BuyOnWeb { label, tooltip, url } => {
                    let buy_btn = gtk::Button::with_label(&label);
                    buy_btn.add_css_class("ms-get-btn");
                    buy_btn.set_width_request(240);
                    buy_btn.set_tooltip_text(Some(&tooltip));
                    buy_btn.connect_clicked(move |_| {
                        open_external_store_url(&url);
                    });
                    actions.append(&buy_btn);
                    wrap.append(&actions);

                    let account_ref = self.account.borrow();
                    if let Some(note_text) = ownership_check_note(card, false, account_ref.as_ref()) {
                        let note = gtk::Label::builder()
                            .label(&note_text)
                            .halign(gtk::Align::Start)
                            .xalign(0.0)
                            .wrap(true)
                            .build();
                        note.add_css_class("ms-app-sub");
                        wrap.append(&note);
                    }
                    return wrap;
                }
                PrimaryStoreAction::Install { label } | PrimaryStoreAction::Open { label } => {
                    let get_btn = gtk::Button::with_label(&label);
                    get_btn.add_css_class("ms-get-btn");
                    get_btn.set_width_request(210);
                    get_btn.set_sensitive(!self.is_busy());
                    let weak_i = Rc::downgrade(self);
                    let card_i = card.clone();
                    get_btn.connect_clicked(move |_| {
                        if let Some(win) = weak_i.upgrade() {
                            win.run_install(&card_i);
                        }
                    });
                    actions.append(&get_btn);
                    wrap.append(&actions);
                    if let Some(ref st) = installing {
                        let bar = gtk::ProgressBar::builder()
                            .fraction(f64::from(st.pct.min(100)) / 100.0)
                            .width_request(260)
                            .halign(gtk::Align::Start)
                            .build();
                        bar.add_css_class("ms-progress");
                        self.progress_bindings.borrow_mut().push(ProgressBinding {
                            product_id: card.product_id.clone(),
                            button: Some(get_btn),
                            compact_button: false,
                            bar: Some(bar.clone()),
                            status_label: None,
                        });
                        wrap.append(&bar);
                    }
                    if let Some(pub_note) = msstore::publisher_managed_note(card) {
                        let note = gtk::Label::builder()
                            .label(&pub_note)
                            .halign(gtk::Align::Start)
                            .xalign(0.0)
                            .wrap(true)
                            .build();
                        note.add_css_class("ms-app-sub");
                        wrap.append(&note);
                    }
                    return wrap;
                }
            }
        }
        wrap.append(&actions);
        wrap
    }

    fn build_screenshots_section(self: &Rc<Self>, product_id: &str, urls: &[String]) -> gtk::Box {
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        card.add_css_class("ms-detail-card");
        let hdr = gtk::Label::builder().label("Screenshots").halign(gtk::Align::Start).build();
        hdr.add_css_class("ms-section-title");
        card.append(&hdr);

        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(172)
            .build();
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();

        for (idx, url) in urls.iter().take(10).enumerate() {
            let key = format!("shot-{product_id}-{idx}");
            let pic = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Cover)
                .can_shrink(true)
                .width_request(280)
                .height_request(158)
                .build();
            let btn = gtk::Button::builder().child(&pic).overflow(gtk::Overflow::Hidden).build();
            btn.add_css_class("ms-shot-btn");
            btn.set_tooltip_text(Some("Click to enlarge screenshot"));
            self.request_image(url, &key, ImageSlot::Cover { picture: pic });

            let weak = Rc::downgrade(self);
            let all_urls = urls.to_vec();
            let pid = product_id.to_owned();
            btn.connect_clicked(move |_| {
                if let Some(win) = weak.upgrade() {
                    win.open_screenshot_lightbox(&pid, &all_urls, idx);
                }
            });
            row.append(&btn);
        }
        scroller.set_child(Some(&row));
        card.append(&scroller);
        card
    }

    #[allow(clippy::too_many_lines)]
    fn open_screenshot_lightbox(&self, product_id: &str, urls: &[String], start_idx: usize) {
        if urls.is_empty() {
            return;
        }
        let dialog = gtk::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title("Screenshot")
            .default_width(960)
            .default_height(600)
            .build();
        dialog.add_css_class("ms-lightbox");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(14)
            .margin_end(14)
            .build();

        let pic = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        root.append(&pic);

        let nav = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let prev_btn = gtk::Button::with_label("‹ Previous");
        prev_btn.add_css_class("ms-secondary-btn");
        let counter = gtk::Label::builder().hexpand(true).halign(gtk::Align::Center).build();
        counter.add_css_class("ms-app-sub");
        let next_btn = gtk::Button::with_label("Next ›");
        next_btn.add_css_class("ms-secondary-btn");
        let close_btn = gtk::Button::with_label("Close");
        close_btn.add_css_class("ms-get-btn");
        nav.append(&prev_btn);
        nav.append(&counter);
        nav.append(&next_btn);
        nav.append(&close_btn);
        root.append(&nav);
        dialog.set_child(Some(&root));

        let idx_cell = Rc::new(Cell::new(start_idx.min(urls.len() - 1)));
        let total = urls.len();
        let pid = product_id.to_owned();
        let urls_rc = Rc::new(urls.to_vec());

        let load_slide = {
            let pic = pic.clone();
            let counter = counter.clone();
            let urls_rc = Rc::clone(&urls_rc);
            let pid = pid.clone();
            move |idx: usize| {
                counter.set_label(&format!("{} of {total}", idx + 1));
                let key = format!("shot-{pid}-{idx}");
                if let Some(existing) = msstore::existing_cached_image(&key) {
                    if let Ok(tex) = gdk::Texture::from_filename(&existing) {
                        pic.set_paintable(Some(&tex));
                    }
                } else if let Some(url) = urls_rc.get(idx).cloned() {
                    let pic_async = pic.clone();
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        if let Some(p) = msstore::fetch_cached_image(&url, &key) {
                            let _ = tx.send(p);
                        }
                    });
                    glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
                        Ok(path) => {
                            if let Ok(tex) = gdk::Texture::from_filename(&path) {
                                pic_async.set_paintable(Some(&tex));
                            }
                            glib::ControlFlow::Break
                        }
                        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                        Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
                    });
                }
            }
        };

        load_slide(idx_cell.get());
        {
            let idx_cell = Rc::clone(&idx_cell);
            let load_slide = load_slide.clone();
            prev_btn.connect_clicked(move |_| {
                let cur = idx_cell.get();
                let next = if cur == 0 { total - 1 } else { cur - 1 };
                idx_cell.set(next);
                load_slide(next);
            });
        }
        {
            let idx_cell = Rc::clone(&idx_cell);
            next_btn.connect_clicked(move |_| {
                let next = (idx_cell.get() + 1) % total;
                idx_cell.set(next);
                load_slide(next);
            });
        }
        let dlg_c = dialog.clone();
        close_btn.connect_clicked(move |_| dlg_c.close());
        let keys = gtk::EventControllerKey::new();
        let dlg_k = dialog.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                dlg_k.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(keys);
        dialog.present();
    }

    #[allow(clippy::too_many_lines)]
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
        let checking = self.checking_updates.get();
        let refresh_btn = gtk::Button::with_label(if checking { "Checking…" } else { "Get updates" });
        refresh_btn.add_css_class("ms-get-btn");
        refresh_btn.set_sensitive(!checking && !self.is_busy());
        let weak_r = Rc::downgrade(self);
        refresh_btn.connect_clicked(move |_| {
            if let Some(win) = weak_r.upgrade() {
                win.check_updates_async();
            }
        });
        hdr.append(&h);
        hdr.append(&refresh_btn);
        self.content_box.append(&hdr);

        let updates_map = self.available_updates.borrow().clone();
        let formatted_checked_at = self.last_update_check.borrow().as_ref().map(|dt| {
            let now = glib::DateTime::now_local().or_else(|_| glib::DateTime::now_utc()).unwrap_or_else(|_| dt.clone());
            format_check_datetime(dt, &now, desktop_uses_24h())
        });
        let summary_text = format_library_update_summary(
            checking,
            updates_map.len(),
            formatted_checked_at.as_deref(),
            self.last_update_error.borrow().as_deref(),
        );
        if let Some(summary) = summary_text {
            let status_lbl =
                gtk::Label::builder().label(&summary).halign(gtk::Align::Start).xalign(0.0).wrap(true).build();
            status_lbl.add_css_class("ms-app-sub");
            self.content_box.append(&status_lbl);
        }

        // Active download / update row with real percentage + size (#136, #504).
        if let Some(active) = self.active_install.borrow().clone() {
            let dl_hdr = gtk::Label::builder().label("Downloading").halign(gtk::Align::Start).build();
            dl_hdr.add_css_class("ms-section-title");
            self.content_box.append(&dl_hdr);
            self.content_box.append(&self.build_active_download_row(&active));
        }

        // Available updates section with per-app "Update" and "Update all" (#504).
        if !updates_map.is_empty() {
            let mut updates: Vec<msstore::StoreAppUpdate> = updates_map.values().cloned().collect();
            updates.sort_by_key(|u| u.name.to_ascii_lowercase());

            let upd_hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
            let uh = gtk::Label::builder()
                .label("Updates available")
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .hexpand(true)
                .build();
            uh.add_css_class("ms-section-title");
            let update_all_btn = gtk::Button::with_label("Update all");
            update_all_btn.add_css_class("ms-get-btn");
            update_all_btn.set_sensitive(!self.is_busy() && !checking);
            let weak_all = Rc::downgrade(self);
            update_all_btn.connect_clicked(move |_| {
                if let Some(win) = weak_all.upgrade() {
                    win.start_update_all();
                }
            });
            upd_hdr.append(&uh);
            upd_hdr.append(&update_all_btn);
            self.content_box.append(&upd_hdr);

            let upd_list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
            let busy = self.is_busy();
            for upd in updates {
                let row = self.build_update_row(&upd, busy);
                self.lib_rows.borrow_mut().push(row.clone());
                upd_list.append(&row);
            }
            self.content_box.append(&upd_list);
        }

        let items = self.installed_apps.borrow().clone();
        if items.is_empty() && self.active_install.borrow().is_none() {
            let empty_card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
            empty_card.add_css_class("ms-detail-card");
            let et = gtk::Label::builder()
                .label("No apps installed from the Microsoft Store yet")
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .build();
            et.add_css_class("ms-app-title");
            let es = gtk::Label::builder()
                .label("Browse Home, Apps, Gaming, or use the top search bar to install Windows apps in one click.")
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

        if !items.is_empty() {
            let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
            let size_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
            let busy = self.is_busy();
            for entry in items {
                let avail = updates_map.get(&entry.package.to_ascii_uppercase()).cloned();
                let row = self.build_library_row(entry, avail, busy, &size_group);
                self.lib_rows.borrow_mut().push(row.clone());
                list.append(&row);
            }
            self.content_box.append(&list);
        }
        self.sync_active_page_layout();
    }

    fn build_update_row(self: &Rc<Self>, upd: &msstore::StoreAppUpdate, busy: bool) -> gtk::Box {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        row.add_css_class("ms-lib-row");

        let icon_path = self
            .installed_apps
            .borrow()
            .iter()
            .find(|e| e.package.eq_ignore_ascii_case(&upd.product_id))
            .map_or_default(|e| e.icon.clone());
        let local_icon = if Path::new(&icon_path).is_absolute() && Path::new(&icon_path).is_file() {
            Some(icon_path.as_str())
        } else {
            None
        };
        let fallback_icon = if local_icon.is_some() || icon_path.is_empty() {
            "applications-utilities-symbolic"
        } else {
            icon_path.as_str()
        };

        let info_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).hexpand(true).build();
        info_row.append(&self.build_centered_logo_tile(
            &upd.product_id,
            None,
            local_icon,
            fallback_icon,
            "tile-slate",
            40,
            "ms-tile",
        ));

        let col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let t = gtk::Label::builder()
            .label(&upd.name)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        t.add_css_class("ms-app-title");
        let ver_line = if upd.installed_version.is_empty() {
            format!("Version {} available", upd.available_version)
        } else {
            format!("{} → {}", upd.installed_version, upd.available_version)
        };
        let s = gtk::Label::builder().label(&ver_line).halign(gtk::Align::Start).xalign(0.0).build();
        s.add_css_class("ms-app-sub");
        col.append(&t);
        col.append(&s);
        info_row.append(&col);
        row.append(&info_row);

        let upd_btn = gtk::Button::builder().label("Update").width_request(104).valign(gtk::Align::Center).build();
        upd_btn.add_css_class("ms-get-sm");
        upd_btn.add_css_class("ms-lib-btn");
        upd_btn.set_sensitive(!busy);
        let weak = Rc::downgrade(self);
        let upd_clone = upd.clone();
        upd_btn.connect_clicked(move |_| {
            if let Some(win) = weak.upgrade() {
                win.start_update_for(&upd_clone);
            }
        });
        row.append(&upd_btn);
        row
    }

    fn build_active_download_row(&self, state: &ActiveInstall) -> gtk::Box {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
        row.add_css_class("ms-lib-row");
        row.append(&self.build_centered_logo_tile(
            &state.product_id,
            state.icon_url.as_deref(),
            None,
            &state.icon_fallback,
            &state.tile_tone,
            40,
            "ms-tile",
        ));

        let col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let t = gtk::Label::builder()
            .label(&state.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        t.add_css_class("ms-app-title");
        let s = gtk::Label::builder()
            .label(state.library_status_line())
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        s.add_css_class("ms-app-sub");
        let bar = gtk::ProgressBar::builder().fraction(f64::from(state.pct.min(100)) / 100.0).hexpand(true).build();
        bar.add_css_class("ms-progress");
        col.append(&t);
        col.append(&s);
        col.append(&bar);
        row.append(&col);

        self.progress_bindings.borrow_mut().push(ProgressBinding {
            product_id: state.product_id.clone(),
            button: None,
            compact_button: false,
            bar: Some(bar),
            status_label: Some(s),
        });
        row
    }

    fn build_library_row(
        self: &Rc<Self>,
        entry: AppEntry,
        available_update: Option<msstore::StoreAppUpdate>,
        busy: bool,
        size_group: &gtk::SizeGroup,
    ) -> gtk::Box {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        row.add_css_class("ms-lib-row");

        let local_icon = if Path::new(&entry.icon).is_absolute() && Path::new(&entry.icon).is_file() {
            Some(entry.icon.as_str())
        } else {
            None
        };
        let fallback_icon = if local_icon.is_some() { "applications-utilities-symbolic" } else { entry.icon.as_str() };

        let info_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).hexpand(true).build();
        info_row.append(&self.build_centered_logo_tile(
            &entry.package,
            None,
            local_icon,
            fallback_icon,
            "tile-slate",
            40,
            "ms-tile",
        ));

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
        // No Product ID under the app name in Library (#136).
        let status_label = if let Some(ref upd) = available_update {
            format!("Update available ({})", upd.available_version)
        } else if entry.version.is_empty() || entry.version.eq_ignore_ascii_case("installed") {
            "Installed".to_owned()
        } else {
            format!("Installed · {}", entry.version)
        };
        let s = gtk::Label::builder().label(&status_label).halign(gtk::Align::Start).xalign(0.0).build();
        s.add_css_class("ms-installed-tag");
        col.append(&t);
        col.append(&s);
        info_row.append(&col);
        row.append(&info_row);

        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .homogeneous(true)
            .valign(gtk::Align::Center)
            .build();
        if let Some(upd) = available_update {
            let upd_btn = gtk::Button::builder().label("Update").width_request(104).build();
            upd_btn.add_css_class("ms-get-sm");
            upd_btn.add_css_class("ms-lib-btn");
            upd_btn.set_sensitive(!busy);
            size_group.add_widget(&upd_btn);
            let weak_up = Rc::downgrade(self);
            upd_btn.connect_clicked(move |_| {
                if let Some(win) = weak_up.upgrade() {
                    win.start_update_for(&upd);
                }
            });
            actions.append(&upd_btn);
        }
        let open_btn = gtk::Button::builder().label("Open").width_request(104).build();
        open_btn.add_css_class("ms-open-sm");
        open_btn.add_css_class("ms-lib-btn");
        size_group.add_widget(&open_btn);
        let weak_o = Rc::downgrade(self);
        let pid_o = entry.package.clone();
        let title_o = entry.title.clone();
        open_btn.connect_clicked(move |_| {
            if let Some(win) = weak_o.upgrade() {
                win.launch_app(&pid_o, &title_o);
            }
        });

        let rm_btn = gtk::Button::builder().label("Uninstall").width_request(104).build();
        rm_btn.add_css_class("ms-secondary-btn");
        rm_btn.add_css_class("ms-lib-btn");
        rm_btn.set_sensitive(!busy);
        size_group.add_widget(&rm_btn);
        let weak_u = Rc::downgrade(self);
        let e_u = entry;
        rm_btn.connect_clicked(move |_| {
            if let Some(win) = weak_u.upgrade() {
                win.run_uninstall(&e_u);
            }
        });
        actions.append(&open_btn);
        actions.append(&rm_btn);
        row.append(&actions);
        row
    }

    fn open_store_web_page(&self, product_id: &str) {
        if !msstore::valid_msstore_id(product_id) {
            self.show_notice("This app's Microsoft Store web page could not be opened.", true);
            return;
        }
        open_external_store_url(&msstore::msstore_web_url(product_id));
    }

    fn run_install(self: &Rc<Self>, card: &StoreProductCard) {
        if msstore::requires_store_purchase(card) {
            self.open_store_web_page(&card.product_id);
            return;
        }
        if self.is_busy() {
            return;
        }
        if !msstore::valid_msstore_id(&card.product_id) {
            self.show_notice("This app cannot be installed directly right now.", true);
            return;
        }
        self.hide_notice();
        self.active_install.replace(Some(ActiveInstall {
            product_id: card.product_id.clone(),
            title: card.title.clone(),
            icon_url: card.icon_url.clone(),
            icon_fallback: card.icon_fallback.clone(),
            tile_tone: card.tile_tone.clone(),
            pct: 0,
            received: String::new(),
            total: String::new(),
            phase: "Starting".to_owned(),
        }));
        self.render_current_page();

        let pid = card.product_id.clone();
        let title = card.title.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = run_msstore_install_with_progress(&pid, &title, &tx);
            let _ = tx.send(MsWorkerEvent::PackageChanged { product_id: pid, title, installed: true, result });
            wake_msstore_ui();
        });
    }

    fn run_uninstall(self: &Rc<Self>, entry: &AppEntry) {
        if self.is_busy() {
            return;
        }
        self.hide_notice();
        self.busy_uninstall_id.replace(Some(entry.package.clone()));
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

    fn launch_app(&self, product_id: &str, title: &str) {
        let desktop = msstore::msstore_desktop_id(product_id);
        let argv = ["gtk-launch".to_owned(), desktop.clone()];
        if let Err(err) = neodesk_core::launching::spawn_here_for_app(&desktop, &argv) {
            self.show_notice(&format!("Could not open {title}: {err}"), true);
        }
    }
}

fn run_msstore_install_with_progress(
    product_id: &str,
    title: &str,
    tx: &mpsc::Sender<MsWorkerEvent>,
) -> Result<(), String> {
    let mut child = Command::new("neodesk-compat")
        .args(["--install-msstore", product_id])
        .env("NEODESK_PROGRESS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to launch installer for {title}: {e}"))?;

    let mut tail_output = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("NEODESK_PROGRESS:") {
                let mut parts = rest.splitn(4, ':');
                let pct: u8 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0).min(100);
                let received = parts.next().unwrap_or("").to_owned();
                let total = parts.next().unwrap_or("").to_owned();
                let phase = parts.next().unwrap_or("Downloading").to_owned();
                let _ = tx.send(MsWorkerEvent::InstallProgress {
                    product_id: product_id.to_owned(),
                    pct,
                    received,
                    total,
                    phase,
                });
                wake_msstore_ui();
            } else if !line.trim().is_empty() {
                tail_output.push(line);
            }
        }
    }

    let out = child.wait_with_output().map_err(|e| format!("wait installer: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let msg = if !stderr.is_empty() {
        stderr
    } else if let Some(last) = tail_output.last() {
        last.clone()
    } else {
        format!("installation exited with status {}", out.status)
    };
    Err(msg)
}

fn apply_texture_to_slot(slot: &ImageSlot, path: &Path) {
    let Ok(tex) = gdk::Texture::from_filename(path) else {
        return;
    };
    match slot {
        ImageSlot::Logo { stack, image, tile } => {
            image.set_paintable(Some(&tex));
            stack.set_visible_child_name("logo");
            for cls in
                ["tile-blue", "tile-teal", "tile-orange", "tile-indigo", "tile-purple", "tile-green", "tile-slate"]
            {
                tile.remove_css_class(cls);
            }
            tile.add_css_class("ms-tile-has-logo");
        }
        ImageSlot::Cover { picture } => {
            picture.set_paintable(Some(&tex));
        }
    }
}

fn format_card_meta_line(card: &StoreProductCard) -> String {
    let mut parts = vec![card.publisher.clone()];
    if !card.category.is_empty() {
        parts.push(card.category.clone());
    }
    if let Some(avg) = card.average_rating {
        let r = match card.rating_count_label.as_deref() {
            Some(c) => format!("{avg:.1} ★ ({c})"),
            None => format!("{avg:.1} ★"),
        };
        parts.push(r);
    }
    if !card.display_price.is_empty() {
        parts.push(card.display_price.clone());
    }
    parts.join("  ·  ")
}

struct MsHeaderParts {
    header: gtk::HeaderBar,
    back_btn: gtk::Button,
    logo: gtk::Image,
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

const fn is_bottom_rail(w: i32, h: i32) -> bool {
    (matches!(Orientation::for_size(w, h), Orientation::Portrait) && w < 640) || w < 540
}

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

fn build_notice_bar() -> (gtk::Box, gtk::Label) {
    let bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(12)
        .margin_start(24)
        .margin_end(24)
        .visible(false)
        .build();
    bar.add_css_class("ms-notice-bar");
    let lbl = gtk::Label::builder().halign(gtk::Align::Start).xalign(0.0).hexpand(true).wrap(true).build();
    let dismiss = gtk::Button::from_icon_name("window-close-symbolic");
    dismiss.add_css_class("ms-secondary-btn");
    let bar_c = bar.clone();
    dismiss.connect_clicked(move |_| bar_c.set_visible(false));
    bar.append(&lbl);
    bar.append(&dismiss);
    (bar, lbl)
}

fn build_ms_header() -> MsHeaderParts {
    let header = gtk::HeaderBar::new();
    header.add_css_class("ms-header");
    header.set_show_title_buttons(true);
    // Always show minimize, maximize, and close window controls (#136).
    header.set_decoration_layout(Some(":minimize,maximize,close"));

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
    MsHeaderParts { header, back_btn, logo, brand_lbl, search_entry, account_slot }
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
        btn.update_property(&[gtk::accessible::Property::Label(nav.label())]);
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
    all_stores_btn.set_tooltip_text(Some("Open NeoDesk App Store"));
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
    desc_card.append(&dh);

    let collapsible = summary.chars().count() > 240 || summary.lines().count() > 4;
    let db = gtk::Label::builder()
        .label(summary)
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .selectable(true)
        .build();
    db.add_css_class("ms-hero-sub");
    if collapsible {
        db.set_lines(4);
        db.set_ellipsize(pango::EllipsizeMode::End);
    }
    desc_card.append(&db);

    if collapsible {
        let expanded = Cell::new(false);
        let toggle = gtk::Button::builder().label("Show more").halign(gtk::Align::Start).build();
        toggle.add_css_class("ms-see-all");
        let db_c = db.clone();
        toggle.connect_clicked(move |btn| {
            let next = !expanded.get();
            expanded.set(next);
            if next {
                db_c.set_lines(-1);
                db_c.set_ellipsize(pango::EllipsizeMode::None);
                btn.set_label("Show less");
            } else {
                db_c.set_lines(4);
                db_c.set_ellipsize(pango::EllipsizeMode::End);
                btn.set_label("Show more");
            }
        });
        desc_card.append(&toggle);
    }
    desc_card
}

fn format_unicode_stars(stars: u8) -> String {
    let filled = usize::from(stars.min(5));
    let empty = 5 - filled;
    format!("{}{}", "\u{2605}".repeat(filled), "\u{2606}".repeat(empty))
}

fn build_real_reviews_section(
    avg: Option<f64>,
    rating_count: u64,
    rating_count_label: Option<&str>,
    reviews: &[StoreReview],
) -> gtk::Box {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).build();
    card.add_css_class("ms-detail-card");
    let hdr = gtk::Label::builder().label("Ratings and reviews").halign(gtk::Align::Start).build();
    hdr.add_css_class("ms-section-title");
    card.append(&hdr);

    if let Some(score) = avg {
        let score_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(16).build();
        let big = gtk::Label::builder().label(format!("{score:.1}")).halign(gtk::Align::Start).build();
        big.add_css_class("ms-rating-big");
        let col =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rounded = score.round().clamp(1.0, 5.0) as u8;
        let stars_lbl = gtk::Label::builder().label(format_unicode_stars(rounded)).halign(gtk::Align::Start).build();
        stars_lbl.add_css_class("ms-review-stars");
        let count_str = if rating_count > 0 {
            format!("{} ratings · Microsoft Store", msstore::format_thousands(rating_count))
        } else if let Some(lbl) = rating_count_label {
            format!("{lbl} ratings · Microsoft Store")
        } else {
            "Microsoft Store rating".to_owned()
        };
        let sub = gtk::Label::builder().label(&count_str).halign(gtk::Align::Start).build();
        sub.add_css_class("ms-app-sub");
        col.append(&stars_lbl);
        col.append(&sub);
        score_row.append(&big);
        score_row.append(&col);
        card.append(&score_row);
    }

    for rev in reviews.iter().take(6) {
        let rc = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        rc.add_css_class("ms-review-card");
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let stars = gtk::Label::builder().label(format_unicode_stars(rev.rating)).halign(gtk::Align::Start).build();
        stars.add_css_class("ms-review-stars");
        top.append(&stars);
        if !rev.title.is_empty() {
            let t = gtk::Label::builder()
                .label(&rev.title)
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            t.add_css_class("ms-app-title");
            top.append(&t);
        }
        rc.append(&top);
        if !rev.body.is_empty() {
            let body = gtk::Label::builder()
                .label(&rev.body)
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .lines(5)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            body.add_css_class("ms-hero-sub");
            rc.append(&body);
        }
        let mut byline =
            if rev.date.is_empty() { rev.reviewer.clone() } else { format!("{} · {}", rev.reviewer, rev.date) };
        if rev.helpful > 0 {
            let _ = std::fmt::Write::write_fmt(&mut byline, format_args!(" · {} found helpful", rev.helpful));
        }
        let meta = gtk::Label::builder().label(&byline).halign(gtk::Align::Start).build();
        meta.add_css_class("ms-app-sub");
        rc.append(&meta);
        card.append(&rc);
    }

    card
}

fn build_additional_info_expander(
    card: &StoreProductCard,
    detail: Option<&StoreProductDetail>,
) -> (gtk::Box, Vec<(gtk::Box, gtk::Label)>) {
    let wrap = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    wrap.add_css_class("ms-detail-card");

    let exp = gtk::Expander::builder().label("Additional information").expanded(false).build();
    exp.add_css_class("ms-expander");
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_top(10).build();

    let mut pairs: Vec<(&str, String)> = vec![("Published by", card.publisher.clone())];
    if !card.category.is_empty() {
        pairs.push(("Category", card.category.clone()));
    }
    if let Some(det) = detail {
        if let Some(bytes) = det.approximate_size_bytes {
            pairs.push(("Approximate size", msstore::format_size_bytes(bytes)));
        }
        if let Some(ref updated) = det.last_updated {
            pairs.push(("Last updated", updated.clone()));
        }
        if let Some(ref age) = det.age_rating {
            pairs.push(("Age rating", age.clone()));
        }
    }

    let mut rows = Vec::new();
    for (k, v) in pairs {
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(14).build();
        let kl = gtk::Label::builder().label(k).width_request(180).halign(gtk::Align::Start).build();
        kl.add_css_class("ms-app-sub");
        let vl = gtk::Label::builder().label(&v).halign(gtk::Align::Start).xalign(0.0).wrap(true).hexpand(true).build();
        vl.add_css_class("ms-app-title");
        row.append(&kl);
        row.append(&vl);
        body.append(&row);
        rows.push((row, kl));
    }

    if let Some(url) = detail.and_then(|d| d.privacy_url.clone()) {
        let btn = gtk::Button::builder().label("Privacy policy ↗").halign(gtk::Align::Start).margin_top(4).build();
        btn.add_css_class("ms-see-all");
        btn.set_tooltip_text(Some(&url));
        btn.connect_clicked(move |_| {
            let mut run = |argv: &[String]| neodesk_core::launching::spawn_here(argv);
            if let Err(err) = neodesk_core::launching::open_target(&url, &mut run) {
                neodesk_core::launching::tell_not_opened_in_background(err);
            }
        });
        body.append(&btn);
    }

    exp.set_child(Some(&body));
    wrap.append(&exp);
    (wrap, rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrimaryStoreAction {
    Open { label: String },
    Install { label: String },
    BuyOnWeb { label: String, tooltip: String, url: String },
}

impl PrimaryStoreAction {
    fn label(&self) -> &str {
        match self {
            Self::Open { label } | Self::Install { label } | Self::BuyOnWeb { label, .. } => label,
        }
    }
}

fn primary_action_for_card(
    card: &StoreProductCard,
    installed: bool,
    installing: Option<&ActiveInstall>,
    compact: bool,
) -> PrimaryStoreAction {
    if installed {
        return PrimaryStoreAction::Open { label: "Open".to_owned() };
    }
    if msstore::requires_store_purchase(card) {
        let url = msstore::msstore_web_url(&card.product_id);
        let label = if compact { "Buy on web".to_owned() } else { "Buy on Microsoft's website".to_owned() };
        return PrimaryStoreAction::BuyOnWeb { label, tooltip: format!("Buy on Microsoft's website ({url})"), url };
    }
    if let Some(st) = installing {
        let label = if compact { st.compact_button_label() } else { st.detail_button_label() };
        return PrimaryStoreAction::Install { label };
    }
    PrimaryStoreAction::Install { label: if compact { "Get".to_owned() } else { "Install".to_owned() } }
}

fn ownership_check_note(
    card: &StoreProductCard,
    installed: bool,
    account: Option<&msstore::MsAccountInfo>,
) -> Option<String> {
    if installed || !msstore::requires_store_purchase(card) {
        return None;
    }
    let price_note = if card.display_price.trim().is_empty() || card.display_price.eq_ignore_ascii_case("Paid") {
        String::new()
    } else if card.display_price.eq_ignore_ascii_case("Included") {
        "Requires a purchase or subscription. ".to_owned()
    } else {
        format!("Listed at {}. ", card.display_price.trim())
    };
    Some(match account {
        Some(acc) => {
            let who = if acc.email.trim().is_empty() { acc.display_name.as_str() } else { acc.email.as_str() };
            format!(
                "{price_note}Signed in as {who}, but NeoDesk cannot check which paid Microsoft Store apps your account owns. Buy or manage purchases on Microsoft's website."
            )
        }
        None => {
            format!(
                "{price_note}Paid apps must be purchased on Microsoft's website. NeoDesk cannot check Microsoft Store purchase ownership."
            )
        }
    })
}

fn open_external_store_url(url: &str) {
    let mut run = |argv: &[String]| neodesk_core::launching::spawn_here(argv);
    if let Err(err) = neodesk_core::launching::open_target(url, &mut run) {
        neodesk_core::launching::tell_not_opened_in_background(err);
    }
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

        assert_eq!(msstore_grid_columns(392), 1);
        assert_eq!(msstore_grid_columns(574), 2);
        assert_eq!(msstore_grid_columns(768), 3);
        assert_eq!(msstore_grid_columns(980), 4);
        assert_eq!(msstore_grid_columns(1136), 5);
        assert_eq!(msstore_grid_columns(1400), 6);
    }

    #[test]
    fn active_install_formats_percentage_and_transfer_sizes() {
        let st = ActiveInstall {
            product_id: "XPDM1ZW6815MQM".to_owned(),
            title: "VLC".to_owned(),
            icon_url: None,
            icon_fallback: "camera-video-symbolic".to_owned(),
            tile_tone: "tile-orange".to_owned(),
            pct: 42,
            received: "18.4M".to_owned(),
            total: "43.8M".to_owned(),
            phase: "Downloading".to_owned(),
        };
        assert_eq!(st.compact_button_label(), "42%");
        assert_eq!(st.detail_button_label(), "Downloading 42% (18.4M / 43.8M)");
        assert_eq!(st.library_status_line(), "Downloading · 42% · 18.4M / 43.8M");
    }

    #[test]
    fn paid_product_shows_buy_on_microsoft_website_and_ownership_note() {
        // Recorded live Microsoft Store v9 response for Crosshair X ($4.99).
        let paid_json = serde_json::json!({
            "Payload": {
                "ProductId": "9P8PRDD1ZM6L",
                "Title": "Crosshair X",
                "PublisherName": "CenterPoint Gaming",
                "DisplayPrice": "$4.99",
                "Price": 4.99,
                "Categories": ["Utilities & tools"]
            }
        });
        let detail = msstore::parse_v9_product_detail(&paid_json, "9P8PRDD1ZM6L").expect("detail");
        assert!(!detail.card.is_free);

        let action = primary_action_for_card(&detail.card, false, None, false);
        assert_eq!(
            action,
            PrimaryStoreAction::BuyOnWeb {
                label: "Buy on Microsoft's website".to_owned(),
                tooltip: "Buy on Microsoft's website (https://apps.microsoft.com/detail/9P8PRDD1ZM6L)".to_owned(),
                url: "https://apps.microsoft.com/detail/9P8PRDD1ZM6L".to_owned(),
            }
        );

        let compact = primary_action_for_card(&detail.card, false, None, true);
        assert!(matches!(compact, PrimaryStoreAction::BuyOnWeb { .. }), "compact card must never offer direct install");

        let acct = msstore::MsAccountInfo {
            display_name: "Alex Rivera".to_owned(),
            email: "alex@example.com".to_owned(),
            initials: "AR".to_owned(),
        };
        let signed_in_note = ownership_check_note(&detail.card, false, Some(&acct)).expect("signed-in note");
        assert!(signed_in_note.contains("cannot check which paid Microsoft Store apps your account owns"));
        assert!(signed_in_note.contains("$4.99"));
        let signed_out_note = ownership_check_note(&detail.card, false, None).expect("signed-out note");
        assert!(signed_out_note.contains("Microsoft's website"));

        // Publisher-managed desktop app tagged "Paid" (Adobe Photoshop XPFD4T9N395QN6): keeps its
        // "Paid" tag, offers Install, shows the publisher-managed line, and has no Store purchase block.
        let photoshop_json = serde_json::json!({
            "Payload": {
                "ProductId": "XPFD4T9N395QN6",
                "Title": "Adobe Photoshop",
                "PublisherName": "ADOBE INC.",
                "DisplayPrice": "Paid",
                "Price": 0.0
            }
        });
        let ps_det = msstore::parse_v9_product_detail(&photoshop_json, "XPFD4T9N395QN6").expect("photoshop detail");
        assert_eq!(ps_det.card.display_price, "Paid");
        assert_eq!(
            primary_action_for_card(&ps_det.card, false, None, false),
            PrimaryStoreAction::Install { label: "Install".to_owned() }
        );
        assert_eq!(
            primary_action_for_card(&ps_det.card, false, None, true),
            PrimaryStoreAction::Install { label: "Get".to_owned() }
        );
        assert_eq!(ownership_check_note(&ps_det.card, false, Some(&acct)), None);
        assert_eq!(
            msstore::publisher_managed_note(&ps_det.card).as_deref(),
            Some("ADOBE INC. provides, updates, and manages install location")
        );

        // Subscription-included Store game (Minecraft 9NXP44L49SHJ) opens Microsoft's website.
        let sub_json = serde_json::json!({
            "Payload": {
                "ProductId": "9NXP44L49SHJ",
                "Title": "Minecraft",
                "PublisherName": "Mojang",
                "DisplayPrice": "Included",
                "Price": 0.0
            }
        });
        let sub_det = msstore::parse_v9_product_detail(&sub_json, "9NXP44L49SHJ").expect("sub detail");
        assert!(matches!(
            primary_action_for_card(&sub_det.card, false, None, false),
            PrimaryStoreAction::BuyOnWeb { .. }
        ));
        assert!(ownership_check_note(&sub_det.card, false, None).is_some());

        // Free app still shows Install and has no ownership warning.
        let free_json = serde_json::json!({
            "Payload": {
                "ProductId": "XP9KHM4BK9FZ7Q",
                "Title": "Visual Studio Code",
                "DisplayPrice": "Free",
                "Price": 0.0
            }
        });
        let free_det = msstore::parse_v9_product_detail(&free_json, "XP9KHM4BK9FZ7Q").expect("free detail");
        assert_eq!(
            primary_action_for_card(&free_det.card, false, None, false),
            PrimaryStoreAction::Install { label: "Install".to_owned() }
        );
        assert_eq!(ownership_check_note(&free_det.card, false, Some(&acct)), None);
    }

    #[test]
    fn library_update_summary_and_clock_formatting_cover_12h_24h_days_and_batch_failures() {
        assert_eq!(format_library_update_summary(false, 0, None, None), None);
        assert_eq!(format_library_update_summary(true, 0, None, None).as_deref(), Some("Checking for updates…"));
        assert_eq!(
            format_library_update_summary(false, 0, Some("today at 11:35"), None).as_deref(),
            Some("Everything is up to date · Checked today at 11:35")
        );
        assert_eq!(
            format_library_update_summary(false, 1, Some("today at 11:35"), None).as_deref(),
            Some("1 update available · Checked today at 11:35")
        );
        assert_eq!(
            format_library_update_summary(false, 3, Some("today at 11:35"), None).as_deref(),
            Some("3 updates available · Checked today at 11:35")
        );
        assert_eq!(
            format_library_update_summary(false, 0, Some("today at 11:35"), Some("network offline")).as_deref(),
            Some("Could not check for updates: network offline")
        );

        let tz = glib::TimeZone::utc();
        let checked = glib::DateTime::new(&tz, 2027, 1, 2, 14, 5, 0.0).expect("checked dt");
        let same_day = glib::DateTime::new(&tz, 2027, 1, 2, 18, 0, 0.0).expect("same day");
        let next_day = glib::DateTime::new(&tz, 2027, 1, 3, 9, 0, 0.0).expect("next day");
        let later_day = glib::DateTime::new(&tz, 2027, 1, 5, 9, 0, 0.0).expect("later day");
        assert_eq!(format_check_datetime(&checked, &same_day, true), "today at 14:05");
        assert_eq!(format_check_datetime(&checked, &same_day, false), "today at 2:05 PM");
        assert_eq!(format_check_datetime(&checked, &next_day, true), "yesterday at 14:05");
        assert_eq!(format_check_datetime(&checked, &next_day, false), "yesterday at 2:05 PM");
        assert_eq!(format_check_datetime(&checked, &later_day, true), "Jan 2 at 14:05");
        assert_eq!(format_check_datetime(&checked, &later_day, false), "Jan 2 at 2:05 PM");

        assert_eq!(format_batch_update_failures(&[]), None);
        assert_eq!(
            format_batch_update_failures(&["VLC (Close VLC to update it)".to_owned()]).as_deref(),
            Some("Could not update: VLC (Close VLC to update it).")
        );
    }
}
