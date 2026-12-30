// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! First-class native NeoDesk Games Hub (replaces external Lutris completely).
//!
//! Two-pane frosted-glass GTK 4 library combining:
//! - Unified PC, Storefront (Steam / Epic / GOG / Amazon / Battle.net / EA / Ubisoft / Rockstar),
//!   Native Linux, Windows, and 43-system Console ROM library with cover art, search, favorites,
//!   and custom scan folders.
//! - Native Lutris-compatible JSON/YAML Scripted Game Installer Engine + live Community Catalog
//!   search + built-in 1-click PC storefront scripts.
//! - Native Runner & Runtime Manager (GE-Proton, Steam Proton, System Wine 11, DXVK, VKD3D-Proton,
//!   `umu-run`) with SHA-512 verified 1-click installs and safe removal.
//! - Full per-game Configure sheet (Runner version, Wayland/X11, DXVK, VKD3D, NVAPI, NTSync/Fsync/
//!   Esync, `GameMode`, `MangoHud`, Gamescope resolution/upscaler/FPS/HDR, custom env vars, DLL
//!   overrides, and 1-click runtime component installation).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_compat_core::games::{
    GameModeCapabilities, GameStore, InstalledGame, load_game_scan_folders, save_game_scan_folders,
};
use neodesk_compat_core::installer_script::{
    CatalogGame, InstallScript, ScriptFileSource, builtin_script_by_slug, parse_script_file, split_args,
};
use neodesk_compat_core::prefix::{AppManifest, GraphicsDriver, WindowsEngine, load_manifest, prefix_dir};
use neodesk_compat_core::recipes::{GAME_LAUNCHERS, GameLauncherSpec};
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;
use neodesk_core::responsive::{self, Density, Orientation, WidthTier};
use neodesk_core::theme::render::neodesk_css::APP_CHROME_CLASS;

use crate::runners::{self, AvailableRelease};
use crate::script_runner;
use crate::window::{self, OpenMode, wrap_label};
use crate::{
    add_local_game, capability_badges, discover_games, install_runtime_component_for_app, list_installed_apps,
    repair_installed_app, save_windows_settings, toggle_game_favorite, uninstall_installed_app,
};

const HUB_WIDTH: i32 = 1040;
const HUB_HEIGHT: i32 = 660;
const HUB_SIDEBAR_WIDTH: i32 = 214;
const HUB_STACKED_MAX_W: i32 = 780;
const HUB_COMPACT_BAR_MAX_W: i32 = 540;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubSection {
    AllGames,
    Favorites,
    WindowsApps,
    Steam,
    Epic,
    Gog,
    Amazon,
    Minecraft,
    Consoles,
    InstallScripts,
    Runners,
    Firmware,
    VrHeadsets,
}

impl HubSection {
    const fn title(self) -> &'static str {
        match self {
            Self::AllGames => "All Games",
            Self::Favorites => "Favorites",
            Self::WindowsApps => "Installed Applications",
            Self::Steam => "Steam",
            Self::Epic => "Epic Games",
            Self::Gog => "GOG",
            Self::Amazon => "Amazon Games",
            Self::Minecraft => "Minecraft",
            Self::Consoles => "Console ROMs",
            Self::InstallScripts => "Install Games & Storefronts",
            Self::Runners => "Runners & Runtimes",
            Self::Firmware => "Consoles & Firmware",
            Self::VrHeadsets => "VR & Spatial Link",
        }
    }
}

/// Extra frosted-glass CSS specifically for the two-pane NeoDesk Games Hub.
pub const HUB_CSS: &str = "
.hub-sidebar {
  background: rgba(16, 10, 12, 0.55);
  border-right: 1px solid rgba(224, 191, 184, 0.16);
  padding: 12px 10px;
}
.hub-nav-heading {
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.7px;
  color: rgba(243, 223, 217, 0.52);
  margin: 10px 8px 4px 8px;
}
window.neodesk-compat-win button.hub-nav-btn {
  background: transparent;
  border: 1px solid transparent;
  border-radius: 10px;
  padding: 7px 12px;
  color: rgba(243, 223, 217, 0.84);
  font-weight: 500;
  box-shadow: none;
}
window.neodesk-compat-win button.hub-nav-btn:hover {
  background: rgba(224, 191, 184, 0.12);
  color: #fff2ee;
}
window.neodesk-compat-win button.hub-nav-btn.hub-nav-active {
  background: rgba(183, 110, 121, 0.36);
  border-color: rgba(224, 191, 184, 0.38);
  color: #ffffff;
  font-weight: 700;
}
.hub-search {
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid rgba(224, 191, 184, 0.24);
  border-radius: 10px;
  color: #fff2ee;
  padding: 4px 10px;
}
.hub-game-card {
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(224, 191, 184, 0.20);
  border-radius: 14px;
  padding: 12px 14px;
}
.hub-game-card:hover {
  background: rgba(255, 255, 255, 0.08);
  border-color: rgba(224, 191, 184, 0.34);
}
.hub-cover {
  border-radius: 10px;
  background: rgba(0, 0, 0, 0.32);
}
.hub-card-title {
  font-weight: 600;
  color: #fff2ee;
}
window.neodesk-compat-win flowboxchild {
  padding: 0;
  background: transparent;
  border: none;
  outline: none;
}
window.neodesk-compat-win flowboxchild:selected {
  background: transparent;
}
window.neodesk-compat-win.hub-stacked .hub-sidebar,
window.neodesk-compat-win.orient-portrait .hub-sidebar {
  border-right: none;
  border-bottom: 1px solid rgba(224, 191, 184, 0.16);
  padding: 8px 10px;
}
window.neodesk-compat-win.hub-stacked button.hub-nav-btn,
window.neodesk-compat-win.orient-portrait button.hub-nav-btn {
  border-radius: 999px;
  padding: 5px 12px;
  min-height: 28px;
  background: rgba(255, 255, 255, 0.05);
  border-color: rgba(224, 191, 184, 0.16);
}
window.neodesk-compat-win.hub-stacked button.hub-nav-btn:hover,
window.neodesk-compat-win.orient-portrait button.hub-nav-btn:hover {
  background: rgba(224, 191, 184, 0.14);
}
window.neodesk-compat-win.hub-stacked button.hub-nav-btn.hub-nav-active,
window.neodesk-compat-win.orient-portrait button.hub-nav-btn.hub-nav-active {
  background: rgba(183, 110, 121, 0.40);
  border-color: rgba(224, 191, 184, 0.44);
}
window.neodesk-compat-win.tier-compact .hub-game-card,
window.neodesk-compat-win.density-compact .hub-game-card {
  padding: 10px 12px;
  border-radius: 12px;
}
window.neodesk-compat-win.tier-compact .hub-search,
window.neodesk-compat-win.density-compact .hub-search {
  padding: 3px 8px;
}
";

#[derive(Clone)]
pub(crate) struct HubCtx {
    app: gtk::Application,
    window: gtk::ApplicationWindow,
    dirs: XdgDirs,
    section: Rc<RefCell<HubSection>>,
    query: Rc<RefCell<String>>,
    content_host: gtk::Box,
    nav_buttons: Rc<RefCell<Vec<(HubSection, gtk::Button)>>>,
    compact_cards: Rc<Cell<bool>>,
    reflow_rows: Rc<RefCell<Vec<glib::WeakRef<gtk::Box>>>>,
}

impl HubCtx {
    fn register_reflow_row(&self, bx: &gtk::Box) {
        bx.set_orientation(if self.compact_cards.get() {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        let mut rows = self.reflow_rows.borrow_mut();
        rows.retain(|w| w.upgrade().is_some());
        rows.push(bx.downgrade());
    }

    fn select(&self, section: HubSection) {
        *self.section.borrow_mut() = section;
        for (sec, btn) in self.nav_buttons.borrow().iter() {
            if *sec == section {
                btn.add_css_class("hub-nav-active");
            } else {
                btn.remove_css_class("hub-nav-active");
            }
        }
        self.rebuild_content();
    }

    fn rebuild_content(&self) {
        while let Some(child) = self.content_host.first_child() {
            self.content_host.remove(&child);
        }
        self.reflow_rows.borrow_mut().clear();
        let sec = *self.section.borrow();
        let q = self.query.borrow().trim().to_ascii_lowercase();
        let view: gtk::Widget = match sec {
            HubSection::AllGames
            | HubSection::Favorites
            | HubSection::Steam
            | HubSection::Epic
            | HubSection::Gog
            | HubSection::Amazon
            | HubSection::Minecraft
            | HubSection::Consoles => build_games_library_pane(self, sec, &q).upcast(),
            HubSection::WindowsApps => build_windows_apps_pane(self, &q).upcast(),
            HubSection::InstallScripts => build_install_scripts_pane(self).upcast(),
            HubSection::Runners => build_runners_pane(self).upcast(),
            HubSection::Firmware => {
                window::build_systems_firmware_tab(&self.window, &self.dirs, &|row| self.register_reflow_row(row))
                    .upcast()
            }
            HubSection::VrHeadsets => build_vr_headsets_pane(self).upcast(),
        };
        self.content_host.append(&view);
    }
}

struct HubLayoutState {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    outer: gtk::Box,
    side_scroll: gtk::ScrolledWindow,
    stacked_nav: gtk::FlowBox,
    header: gtk::Box,
    bar_row: gtk::Box,
    bar_actions: gtk::Box,
    content_host: gtk::Box,
    compact_cards: Rc<Cell<bool>>,
    reflow_rows: Rc<RefCell<Vec<glib::WeakRef<gtk::Box>>>>,
}

impl HubLayoutState {
    fn apply(&self, w: i32, h: i32) {
        let Some(win) = self.window.upgrade() else { return };
        let tier = WidthTier::for_width(w);
        let density = Density::for_size(w, h);
        let orient = Orientation::for_size(w, h);
        for cls in responsive::ALL_LAYOUT_CLASSES {
            win.remove_css_class(cls);
        }
        win.add_css_class(tier.css_class());
        win.add_css_class(density.css_class());
        win.add_css_class(orient.css_class());

        let stacked = orient == Orientation::Portrait || w < HUB_STACKED_MAX_W;
        let compact = tier == WidthTier::Compact;
        let compact_bar = w < HUB_COMPACT_BAR_MAX_W;

        if stacked {
            win.add_css_class("hub-stacked");
            self.outer.set_orientation(gtk::Orientation::Vertical);
            self.side_scroll.set_visible(false);
            self.stacked_nav.set_visible(true);
        } else {
            win.remove_css_class("hub-stacked");
            self.outer.set_orientation(gtk::Orientation::Horizontal);
            self.side_scroll.set_visible(true);
            self.stacked_nav.set_visible(false);
        }

        if compact_bar {
            self.bar_row.set_orientation(gtk::Orientation::Vertical);
            self.bar_row.set_spacing(8);
            self.bar_actions.set_halign(gtk::Align::End);
        } else {
            self.bar_row.set_orientation(gtk::Orientation::Horizontal);
            self.bar_row.set_spacing(if stacked { 8 } else { 10 });
            self.bar_actions.set_halign(gtk::Align::Fill);
        }

        let (mx, mt, mb) = if compact || density == Density::Compact {
            (10, 8, 10)
        } else if stacked {
            (14, 10, 12)
        } else {
            (18, 14, 16)
        };
        self.header.set_margin_top(mt);
        self.header.set_margin_start(mx);
        self.header.set_margin_end(mx);
        self.content_host.set_margin_start(mx);
        self.content_host.set_margin_end(mx);
        self.content_host.set_margin_bottom(mb);

        if self.compact_cards.replace(compact) != compact {
            let row_orient = if compact { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
            let mut rows = self.reflow_rows.borrow_mut();
            rows.retain(|weak| {
                if let Some(bx) = weak.upgrade() {
                    bx.set_orientation(row_orient);
                    true
                } else {
                    false
                }
            });
        }
    }
}

/// Open the full native NeoDesk Games Hub window (built-in replacement for external Lutris).
pub fn open_games_hub_window(app: &gtk::Application, dirs: &XdgDirs) {
    open_games_hub_at(app, dirs, HubSection::AllGames);
}

/// Open NeoDesk Games Hub directly on the VR & Spatial Link control pane.
pub fn open_vr_hub_window(app: &gtk::Application, dirs: &XdgDirs) {
    open_games_hub_at(app, dirs, HubSection::VrHeadsets);
}

#[allow(clippy::too_many_lines)] // composes sidebar, toolbar, and main library pane in one window
fn open_games_hub_at(app: &gtk::Application, dirs: &XdgDirs, initial_section: HubSection) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("NeoDesk Games")
        .default_width(HUB_WIDTH)
        .default_height(HUB_HEIGHT)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();

    let outer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(0).build();
    let sidebar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .width_request(HUB_SIDEBAR_WIDTH)
        .css_classes(["hub-sidebar"])
        .build();

    let main_col =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).hexpand(true).vexpand(true).build();
    let content_host = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(18)
        .margin_end(18)
        .margin_bottom(16)
        .vexpand(true)
        .hexpand(true)
        .build();

    let compact_cards = Rc::new(Cell::new(false));
    let reflow_rows = Rc::new(RefCell::new(Vec::new()));

    let ctx = HubCtx {
        app: app.clone(),
        window: window.clone(),
        dirs: dirs.clone(),
        section: Rc::new(RefCell::new(HubSection::AllGames)),
        query: Rc::new(RefCell::new(String::new())),
        content_host: content_host.clone(),
        nav_buttons: Rc::new(RefCell::new(Vec::new())),
        compact_cards: Rc::clone(&compact_cards),
        reflow_rows: Rc::clone(&reflow_rows),
    };

    // Sidebar title
    let sidebar_title = gtk::Label::builder()
        .label("NeoDesk Games")
        .halign(gtk::Align::Start)
        .margin_start(8)
        .margin_top(4)
        .margin_bottom(6)
        .css_classes(["compat-title"])
        .build();
    sidebar.append(&sidebar_title);

    let nav_groups: &[(&str, &[(HubSection, &str)])] = &[
        (
            "LIBRARY",
            &[
                (HubSection::AllGames, "All Games"),
                (HubSection::Favorites, "Favorites"),
                (HubSection::WindowsApps, "Installed Apps"),
            ],
        ),
        (
            "SOURCES",
            &[
                (HubSection::Steam, "Steam"),
                (HubSection::Epic, "Epic Games"),
                (HubSection::Gog, "GOG"),
                (HubSection::Amazon, "Amazon Games"),
                (HubSection::Minecraft, "Minecraft"),
                (HubSection::Consoles, "Console ROMs"),
            ],
        ),
        (
            "MANAGE",
            &[
                (HubSection::InstallScripts, "Install & Scripts"),
                (HubSection::Runners, "Runners & Runtimes"),
                (HubSection::Firmware, "Consoles & Firmware"),
                (HubSection::VrHeadsets, "VR & Spatial"),
            ],
        ),
    ];

    let stacked_nav = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(6)
        .row_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(14)
        .hexpand(true)
        .vexpand(false)
        .visible(false)
        .css_classes(["hub-sidebar"])
        .build();

    for (heading, items) in nav_groups {
        let heading_lbl =
            gtk::Label::builder().label(*heading).halign(gtk::Align::Start).css_classes(["hub-nav-heading"]).build();
        sidebar.append(&heading_lbl);
        for &(sec, label) in *items {
            let btn = gtk::Button::builder().css_classes(["hub-nav-btn"]).build();
            btn.set_child(Some(&gtk::Label::builder().label(label).halign(gtk::Align::Start).build()));
            let c = ctx.clone();
            btn.connect_clicked(move |_| c.select(sec));
            sidebar.append(&btn);
            ctx.nav_buttons.borrow_mut().push((sec, btn));

            let pill = gtk::Button::builder().label(label).css_classes(["hub-nav-btn"]).build();
            let c2 = ctx.clone();
            pill.connect_clicked(move |_| c2.select(sec));
            stacked_nav.insert(&pill, -1);
            ctx.nav_buttons.borrow_mut().push((sec, pill));
        }
    }

    let sidebar_spacer = gtk::Box::builder().vexpand(true).build();
    let support_btn = build_support_menu_button();
    sidebar.append(&sidebar_spacer);
    sidebar.append(&support_btn);

    // Top toolbar (search + capability badges + "+ Add Game" menu)
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(14)
        .margin_start(18)
        .margin_end(18)
        .build();

    let bar_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search your library…")
        .width_chars(8)
        .hexpand(true)
        .css_classes(["hub-search"])
        .build();
    {
        let c = ctx.clone();
        search.connect_search_changed(move |entry| {
            *c.query.borrow_mut() = entry.text().to_string();
            let active = *c.section.borrow();
            if !matches!(
                active,
                HubSection::InstallScripts | HubSection::Runners | HubSection::Firmware | HubSection::VrHeadsets
            ) {
                c.rebuild_content();
            }
        });
    }

    let add_btn = build_add_game_menu_button(&ctx);
    let refresh_btn = gtk::Button::builder().label("Refresh").build();
    {
        let c = ctx.clone();
        refresh_btn.connect_clicked(move |_| c.rebuild_content());
    }

    let bar_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    bar_actions.append(&refresh_btn);
    bar_actions.append(&add_btn);

    bar_row.append(&search);
    bar_row.append(&bar_actions);
    header.append(&bar_row);

    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(4)
        .min_children_per_line(1)
        .build();
    for badge in capability_badges(GameModeCapabilities::detect()) {
        chips.insert(&gtk::Label::builder().label(badge).css_classes(["compat-chip"]).build(), -1);
    }
    header.append(&chips);

    main_col.append(&header);
    main_col.append(&content_host);

    let side_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(true)
        .propagate_natural_height(false)
        .child(&sidebar)
        .vexpand(true)
        .build();
    outer.append(&side_scroll);
    outer.append(&stacked_nav);
    outer.append(&main_col);

    let layout = HubLayoutState {
        window: window.downgrade(),
        outer: outer.clone(),
        side_scroll,
        stacked_nav,
        header,
        bar_row,
        bar_actions,
        content_host,
        compact_cards,
        reflow_rows,
    };
    window::wire_surface_layout(&window, move |w, h| layout.apply(w, h));

    window.set_child(Some(&outer));
    ctx.select(initial_section);
    window.present();
}

fn run_diag_action(
    lbl: &gtk::Label,
    busy_text: &str,
    args: &'static [&'static str],
    ok_fallback: &'static str,
    err_fallback: &'static str,
) {
    lbl.set_label(busy_text);
    let lbl_done = lbl.clone();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let msg = match Command::new("neodesk").args(args).output() {
            Ok(o) if o.status.success() => {
                let out = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                if out.is_empty() { ok_fallback.to_owned() } else { out }
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                if err.is_empty() { err_fallback.to_owned() } else { err }
            }
            Err(e) => format!("Diagnostics unavailable: {e}"),
        };
        let _ = tx.send(msg);
    });
    glib::timeout_add_local(std::time::Duration::from_millis(80), move || match rx.try_recv() {
        Ok(msg) => {
            lbl_done.set_label(&msg);
            glib::ControlFlow::Break
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

fn build_support_menu_button() -> gtk::MenuButton {
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let popover = gtk::Popover::builder().child(&pop_box).build();

    let status_lbl = gtk::Label::builder()
        .label("Sanitized: strips usernames, MACs, IPs & tokens")
        .halign(gtk::Align::Start)
        .wrap(true)
        .max_width_chars(34)
        .margin_start(6)
        .margin_end(6)
        .margin_top(4)
        .css_classes(["compat-meta"])
        .build();

    let add_item = |label: &str| {
        let btn = gtk::Button::builder().css_classes(["hub-nav-btn"]).build();
        btn.set_child(Some(&gtk::Label::builder().label(label).halign(gtk::Align::Start).build()));
        pop_box.append(&btn);
        btn
    };

    let b_copy = add_item("Copy Diagnostics (Markdown)");
    {
        let lbl = status_lbl.clone();
        b_copy.connect_clicked(move |_| {
            run_diag_action(
                &lbl,
                "Collecting privacy-sanitized diagnostics…",
                &["diag", "--markdown", "--copy"],
                "Copied sanitized diagnostics to clipboard.",
                "Could not copy diagnostics.",
            );
        });
    }

    let b_bundle = add_item("Export Support Bundle (.tar.gz)");
    {
        let lbl = status_lbl.clone();
        b_bundle.connect_clicked(move |_| {
            run_diag_action(
                &lbl,
                "Exporting sanitized bundle to ~/Downloads…",
                &["diag", "--bundle"],
                "Saved bundle in ~/Downloads.",
                "Bundle export failed.",
            );
        });
    }

    let b_index = add_item("Request App / Report Issue Online…");
    {
        let pop = popover.clone();
        b_index.connect_clicked(move |_| {
            pop.popdown();
            let _ = Command::new("xdg-open")
                .arg("https://randynorthrup.github.io/neodesk/#submit")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        });
    }

    pop_box.append(&status_lbl);

    gtk::MenuButton::builder()
        .label("Diagnostics & Support")
        .popover(&popover)
        .css_classes(["hub-nav-btn"])
        .margin_top(8)
        .build()
}

fn build_add_game_menu_button(ctx: &HubCtx) -> gtk::MenuButton {
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let popover = gtk::Popover::builder().child(&pop_box).build();

    let add_item = |label: &str| {
        let btn = gtk::Button::builder().css_classes(["hub-nav-btn"]).build();
        btn.set_child(Some(&gtk::Label::builder().label(label).halign(gtk::Align::Start).build()));
        pop_box.append(&btn);
        btn
    };

    let b_catalog = add_item("Browse Community Game Scripts");
    {
        let c = ctx.clone();
        let pop = popover.clone();
        b_catalog.connect_clicked(move |_| {
            pop.popdown();
            c.select(HubSection::InstallScripts);
        });
    }

    let b_win = add_item("Install Windows or Android App (.exe / .msi / .apk)…");
    {
        let c = ctx.clone();
        let pop = popover.clone();
        b_win.connect_clicked(move |_| {
            pop.popdown();
            let dialog =
                gtk::FileDialog::builder().title("Select Windows App, Android Package (.apk/.xapk), or ROM").build();
            let app = c.app.clone();
            let dirs = c.dirs.clone();
            dialog.open(Some(&c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    window::open_mode(&app, dirs.clone(), OpenMode::NativeOpen(path));
                }
            });
        });
    }

    let b_script = add_item("Run Installer Script (.yml / .json)…");
    {
        let c = ctx.clone();
        let pop = popover.clone();
        b_script.connect_clicked(move |_| {
            pop.popdown();
            let dialog = gtk::FileDialog::builder().title("Select Game Installer Script (.yml / .json)").build();
            let c2 = c.clone();
            dialog.open(Some(&c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    open_script_file_install(&c2.app, &c2.window, &c2.dirs, &path, Some(c2.clone()));
                }
            });
        });
    }

    let b_local = add_item("Add Local PC or Linux Game…");
    {
        let c = ctx.clone();
        let pop = popover.clone();
        b_local.connect_clicked(move |_| {
            pop.popdown();
            open_add_local_game_dialog(&c);
        });
    }

    let b_folder = add_item("Add Game / ROM Scan Folder…");
    {
        let c = ctx.clone();
        let pop = popover.clone();
        b_folder.connect_clicked(move |_| {
            pop.popdown();
            let dialog = gtk::FileDialog::builder().title("Select Folder Containing Games or Console ROMs").build();
            let c2 = c.clone();
            dialog.select_folder(Some(&c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res
                    && let Some(path) = folder.path()
                {
                    let mut folders = load_game_scan_folders(&c2.dirs.config_home);
                    if !folders.contains(&path) {
                        folders.push(path);
                        let _ = save_game_scan_folders(&c2.dirs.config_home, &folders);
                    }
                    c2.rebuild_content();
                }
            });
        });
    }

    gtk::MenuButton::builder().label("+ Add Game").popover(&popover).css_classes(["compat-primary"]).build()
}

fn game_matches_section(game: &InstalledGame, sec: HubSection) -> bool {
    match sec {
        HubSection::AllGames => true,
        HubSection::Favorites => game.favorite,
        HubSection::Steam => game.store == GameStore::Steam,
        HubSection::Epic => matches!(game.store, GameStore::Epic | GameStore::Heroic),
        HubSection::Gog => game.store == GameStore::Gog,
        HubSection::Amazon => game.store == GameStore::Amazon,
        HubSection::Minecraft => game.store == GameStore::Minecraft,
        HubSection::Consoles => game.store == GameStore::Rom,
        _ => false,
    }
}

fn launch_prism_manager() {
    let argv = if Path::new("/usr/bin/prismlauncher").is_file() {
        vec!["prismlauncher".to_owned()]
    } else if Path::new("/var/lib/flatpak/exports/bin/org.prismlauncher.PrismLauncher").is_file()
        || std::env::var_os("HOME").is_some_and(|h| {
            PathBuf::from(h).join(".local/share/flatpak/exports/bin/org.prismlauncher.PrismLauncher").is_file()
        })
    {
        vec!["flatpak".to_owned(), "run".to_owned(), "org.prismlauncher.PrismLauncher".to_owned()]
    } else {
        vec!["neodesk-store".to_owned(), "--category".to_owned(), "gaming".to_owned()]
    };
    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
}

fn build_games_library_pane(ctx: &HubCtx, sec: HubSection, query: &str) -> gtk::ScrolledWindow {
    let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let title_lbl = wrap_label(sec.title(), Some("compat-title"));
    title_lbl.set_hexpand(true);
    header.append(&title_lbl);
    if sec == HubSection::Minecraft {
        let manage_btn = gtk::Button::builder().label("Manage Instances").build();
        manage_btn.connect_clicked(|_| launch_prism_manager());
        header.append(&manage_btn);
    }
    list.append(&header);

    let games: Vec<InstalledGame> = discover_games(&ctx.dirs)
        .into_iter()
        .filter(|g| game_matches_section(g, sec))
        .filter(|g| {
            query.is_empty()
                || g.name.to_ascii_lowercase().contains(query)
                || g.store.label().to_ascii_lowercase().contains(query)
        })
        .collect();

    if games.is_empty() {
        let empty =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["compat-card"]).build();
        let msg = match sec {
            HubSection::Favorites => "No favorite games yet. Click ☆ on any game in your library to pin it here.",
            HubSection::Minecraft => {
                "No Minecraft instances found yet. Click 'Manage Instances' above to create or mod a Minecraft instance and it will appear here automatically for 1-click launch."
            }
            HubSection::Consoles => {
                "No Console ROMs indexed yet. Double-click any ROM in File Explorer or click '+ Add Game → Add Game / ROM Scan Folder…'."
            }
            _ => {
                "No games found in this view yet. Add local games or ROM folders with '+ Add Game', search community game scripts, or install PC storefronts and launchers from App Store → Gaming."
            }
        };
        empty.append(&wrap_label(msg, Some("compat-subtitle")));
        let cta_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::Start).build();
        ctx.register_reflow_row(&cta_row);
        let install_cta = gtk::Button::builder()
            .label("Browse Community Game Scripts")
            .halign(gtk::Align::Start)
            .css_classes(["compat-primary"])
            .build();
        let c = ctx.clone();
        install_cta.connect_clicked(move |_| c.select(HubSection::InstallScripts));
        let store_cta = gtk::Button::builder().label("Get Launchers in App Store").halign(gtk::Align::Start).build();
        store_cta.connect_clicked(|_| {
            let argv = vec!["neodesk-store".to_owned(), "--category".to_owned(), "gaming".to_owned()];
            let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
        });
        cta_row.append(&install_cta);
        cta_row.append(&store_cta);
        empty.append(&cta_row);
        list.append(&empty);
    } else {
        for game in games {
            list.append(&build_game_row(ctx, &game));
        }
    }

    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&list)
        .vexpand(true)
        .build()
}

fn build_game_thumb(game: &InstalledGame) -> gtk::Widget {
    if let Some(tex) = game.cover_path.as_ref().and_then(|p| gdk::Texture::from_filename(p).ok()) {
        gtk::Picture::builder()
            .paintable(&tex)
            .width_request(52)
            .height_request(52)
            .content_fit(gtk::ContentFit::Cover)
            .valign(gtk::Align::Center)
            .css_classes(["hub-cover"])
            .build()
            .upcast()
    } else if let Some(svg_path) = game.cover_path.as_ref().filter(|p| {
        p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    }) {
        let pic = gtk::Picture::for_filename(svg_path);
        pic.set_size_request(52, 52);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.set_valign(gtk::Align::Center);
        pic.add_css_class("hub-cover");
        pic.upcast()
    } else {
        let icon_name = if game.store == GameStore::Rom { "input-gaming-symbolic" } else { "org.neodesk.Games" };
        gtk::Image::builder()
            .icon_name(icon_name)
            .pixel_size(40)
            .width_request(52)
            .height_request(52)
            .valign(gtk::Align::Center)
            .build()
            .upcast()
    }
}

fn build_game_row(ctx: &HubCtx, game: &InstalledGame) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["hub-game-card"])
        .build();
    ctx.register_reflow_row(&row);

    let main_part = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).hexpand(true).build();
    main_part.append(&build_game_thumb(game));

    let info_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    info_col.append(&wrap_label(&game.name, None));
    let mut meta = game.store.label().to_owned();
    if game.playtime_secs >= 60 {
        let mins = game.playtime_secs / 60;
        let _ = std::fmt::Write::write_fmt(&mut meta, format_args!(" • {}h {}m played", mins / 60, mins % 60));
    }
    info_col.append(&wrap_label(&meta, Some("compat-subtitle")));
    main_part.append(&info_col);
    row.append(&main_part);

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();

    if let Some(ref app_id) = game.app_id {
        let star = gtk::Button::builder()
            .label(if game.favorite { "★" } else { "☆" })
            .tooltip_text("Toggle favorite")
            .valign(gtk::Align::Center)
            .build();
        let c = ctx.clone();
        let id = app_id.clone();
        star.connect_clicked(move |_| {
            let _ = toggle_game_favorite(&c.dirs, &id);
            c.rebuild_content();
        });
        actions.append(&star);

        let cfg_btn = gtk::Button::builder().label("Configure").valign(gtk::Align::Center).build();
        let c = ctx.clone();
        let id = app_id.clone();
        cfg_btn.connect_clicked(move |_| open_game_config_dialog(&c, &id));
        actions.append(&cfg_btn);
    }

    let play_btn =
        gtk::Button::builder().label("Play").valign(gtk::Align::Center).css_classes(["compat-primary"]).build();
    let app_ref = ctx.app.clone();
    let dirs_ref = ctx.dirs.clone();
    let app_id_opt = game.app_id.clone();
    let is_rom = game.store == GameStore::Rom;
    let install_path = game.install_dir.clone();
    let argv = game.launch_argv.clone();
    play_btn.connect_clicked(move |_| {
        if let Some(ref id) = app_id_opt {
            window::open_mode(
                &app_ref,
                dirs_ref.clone(),
                OpenMode::LaunchInstalled { app_id: id.clone(), extra_args: Vec::new() },
            );
        } else if is_rom || argv.first().is_some_and(|a| a == "neodesk-compat") {
            window::open_mode(&app_ref, dirs_ref.clone(), OpenMode::NativeOpen(install_path.clone()));
        } else {
            let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
        }
    });
    actions.append(&play_btn);
    row.append(&actions);
    row
}

fn build_windows_apps_pane(ctx: &HubCtx, query: &str) -> gtk::ScrolledWindow {
    let apps_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    apps_box.append(&wrap_label("Installed Applications", Some("compat-title")));
    let _ = crate::prune_orphaned_windows_launchers(&ctx.dirs);
    let installed: Vec<AppManifest> = list_installed_apps(&ctx.dirs)
        .into_iter()
        .filter(|m| query.is_empty() || m.name.to_ascii_lowercase().contains(query))
        .collect();
    let android_apps = crate::android::list_installed_android_apps(&ctx.dirs)
        .into_iter()
        .filter(|a| {
            query.is_empty()
                || a.name.to_ascii_lowercase().contains(query)
                || a.package_name.to_ascii_lowercase().contains(query)
        })
        .collect::<Vec<_>>();
    if installed.is_empty() && android_apps.is_empty() {
        apps_box.append(&wrap_label(
            "No installed applications yet. Double-click any .exe, .msi, or .apk package in File Explorer to install and run it natively.",
            Some("compat-subtitle"),
        ));
    } else {
        for item in &installed {
            apps_box.append(&build_windows_app_row(ctx, item));
        }
        for app in android_apps {
            apps_box.append(&build_android_app_row(ctx, app));
        }
    }
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&apps_box)
        .vexpand(true)
        .build()
}

fn build_windows_app_row(ctx: &HubCtx, item: &AppManifest) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["hub-game-card"])
        .build();
    ctx.register_reflow_row(&row);

    let left = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).hexpand(true).build();
    let icon = item.icon_path.as_ref().and_then(|p| gdk::Texture::from_filename(p).ok()).map_or_else(
        || gtk::Image::builder().icon_name("org.neodesk.Compat").pixel_size(32).valign(gtk::Align::Center).build(),
        |tex| gtk::Image::builder().paintable(&tex).pixel_size(32).valign(gtk::Align::Center).build(),
    );
    left.append(&icon);
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    col.append(&wrap_label(&item.name, None));
    let engine_str = if item.is_native_linux {
        "Native Linux"
    } else if item.engine == WindowsEngine::GeProton {
        "High-Performance Gaming"
    } else {
        "Standard Desktop"
    };
    col.append(&wrap_label(engine_str, Some("compat-subtitle")));
    left.append(&col);
    row.append(&left);

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();
    let cfg_btn = gtk::Button::builder().label("Configure").build();
    let c_cfg = ctx.clone();
    let id_cfg = item.app_id.clone();
    cfg_btn.connect_clicked(move |_| open_game_config_dialog(&c_cfg, &id_cfg));

    let launch_btn = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
    let app_ref = ctx.app.clone();
    let launch_dirs = ctx.dirs.clone();
    let app_id_launch = item.app_id.clone();
    launch_btn.connect_clicked(move |_| {
        window::open_mode(
            &app_ref,
            launch_dirs.clone(),
            OpenMode::LaunchInstalled { app_id: app_id_launch.clone(), extra_args: Vec::new() },
        );
    });

    actions.append(&cfg_btn);
    actions.append(&launch_btn);
    row.append(&actions);
    row
}

const fn android_media_grant_state(
    grants: neodesk_compat_core::android::AndroidMediaGrants,
    folder: crate::android::AndroidMediaFolder,
) -> bool {
    match folder {
        crate::android::AndroidMediaFolder::Pictures => grants.pictures,
        crate::android::AndroidMediaFolder::Music => grants.music,
        crate::android::AndroidMediaFolder::Videos => grants.videos,
        crate::android::AndroidMediaFolder::Microphone => grants.microphone,
    }
}

fn build_android_permissions_button(dirs: &XdgDirs, package_name: &str) -> Option<gtk::MenuButton> {
    let requested = crate::android::declared_android_media_requests(dirs, package_name);
    if !(requested.pictures || requested.music || requested.videos || requested.microphone) {
        return None;
    }
    let grants = crate::android::load_android_media_grants(dirs, package_name);
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(10)
        .margin_end(10)
        .build();
    pop_box.append(&wrap_label("App permissions (off by default; applies on next launch)", Some("compat-subtitle")));
    let status_lbl = wrap_label("", Some("compat-subtitle"));
    status_lbl.set_visible(false);
    for (req, initial, label, folder) in [
        (
            requested.pictures,
            grants.pictures,
            "Allow access to Pictures (read-only)",
            crate::android::AndroidMediaFolder::Pictures,
        ),
        (requested.music, grants.music, "Allow access to Music (read-only)", crate::android::AndroidMediaFolder::Music),
        (
            requested.videos,
            grants.videos,
            "Allow access to Videos (read-only)",
            crate::android::AndroidMediaFolder::Videos,
        ),
        (
            requested.microphone,
            grants.microphone,
            "Allow microphone access",
            crate::android::AndroidMediaFolder::Microphone,
        ),
    ] {
        if !req {
            continue;
        }
        let check = gtk::CheckButton::builder().label(label).active(initial).build();
        let dirs_g = dirs.clone();
        let pkg_g = package_name.to_owned();
        let status_g = status_lbl.clone();
        let reverting = Rc::new(Cell::new(false));
        check.connect_toggled(move |btn| {
            if reverting.get() {
                return;
            }
            let requested_active = btn.is_active();
            if crate::android::set_android_media_grant(&dirs_g, &pkg_g, folder, requested_active).is_ok() {
                status_g.set_text("");
                status_g.set_visible(false);
            } else {
                let persisted =
                    android_media_grant_state(crate::android::load_android_media_grants(&dirs_g, &pkg_g), folder);
                reverting.set(true);
                btn.set_active(persisted);
                reverting.set(false);
                status_g.set_text("Could not save permission change. Close the app and try again.");
                status_g.set_visible(true);
            }
        });
        pop_box.append(&check);
    }
    pop_box.append(&status_lbl);
    let popover = gtk::Popover::builder().child(&pop_box).build();
    Some(gtk::MenuButton::builder().label("Access").popover(&popover).build())
}

fn build_android_app_row(ctx: &HubCtx, app: crate::android::InstalledAndroidApp) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["hub-game-card"])
        .build();
    ctx.register_reflow_row(&row);

    let left = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).hexpand(true).build();
    let icon = app.icon_path.as_ref().and_then(|p| gdk::Texture::from_filename(p).ok()).map_or_else(
        || gtk::Image::builder().icon_name("org.neodesk.Compat").pixel_size(32).valign(gtk::Align::Center).build(),
        |tex| gtk::Image::builder().paintable(&tex).pixel_size(32).valign(gtk::Align::Center).build(),
    );
    left.append(&icon);
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    col.append(&wrap_label(&app.name, None));
    col.append(&wrap_label("Mobile App", Some("compat-subtitle")));
    left.append(&col);
    row.append(&left);

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();

    if let Some(perms_btn) = build_android_permissions_button(&ctx.dirs, &app.package_name) {
        actions.append(&perms_btn);
    }

    let remove_btn = gtk::Button::builder().label("Uninstall").build();
    let dirs_rm = ctx.dirs.clone();
    let pkg_rm = app.package_name.clone();
    let row_rm = row.clone();
    remove_btn.connect_clicked(move |_| {
        if crate::android::uninstall_android_app(&dirs_rm, &pkg_rm).is_ok() {
            row_rm.set_visible(false);
        }
    });

    let launch_btn = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
    let dirs_launch = ctx.dirs.clone();
    let pkg_launch = app.package_name;
    launch_btn.connect_clicked(move |_| {
        let dirs = dirs_launch.clone();
        let pkg = pkg_launch.clone();
        std::thread::spawn(move || {
            let _ = crate::android::launch_android_app(&dirs, &pkg);
        });
    });

    actions.append(&remove_btn);
    actions.append(&launch_btn);
    row.append(&actions);
    row
}

#[allow(clippy::too_many_lines)] // composes community search, built-in storefront scripts, and local YAML/JSON runner
fn build_install_scripts_pane(ctx: &HubCtx) -> gtk::ScrolledWindow {
    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    root.append(&wrap_label("Install Games & PC Storefronts", Some("compat-title")));
    root.append(&wrap_label(
        "Search community PC game installer scripts, install major PC storefronts with 1 click, or run any local .yml / .json installer script — all built natively into NeoDesk OS.",
        Some("compat-subtitle"),
    ));

    // Search Community Installer Catalog bar
    let search_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    ctx.register_reflow_row(&search_row);
    let entry = gtk::Entry::builder()
        .placeholder_text("Search community game installers (e.g. Battle.net, World of Warcraft, Guild Wars 2)…")
        .width_chars(8)
        .hexpand(true)
        .build();
    let search_btns = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(8)
        .row_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .build();
    let search_btn = gtk::Button::builder()
        .label("Search Catalog")
        .halign(gtk::Align::Start)
        .css_classes(["compat-primary"])
        .build();
    let local_script_btn = gtk::Button::builder().label("Load .yml / .json Script…").halign(gtk::Align::Start).build();
    search_btns.insert(&search_btn, -1);
    search_btns.insert(&local_script_btn, -1);
    search_row.append(&entry);
    search_row.append(&search_btns);
    root.append(&search_row);

    let results_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    root.append(&results_box);

    // Trigger live catalog search
    let run_search = {
        let ctx_s = ctx.clone();
        let entry_s = entry.clone();
        let results_s = results_box.clone();
        let btn_s = search_btn.clone();
        move || {
            let q = entry_s.text().to_string();
            if q.trim().is_empty() {
                return;
            }
            btn_s.set_sensitive(false);
            btn_s.set_label("Searching…");
            while let Some(ch) = results_s.first_child() {
                results_s.remove(&ch);
            }
            results_s.append(
                &gtk::Label::builder()
                    .label("Searching game installer catalog…")
                    .halign(gtk::Align::Start)
                    .css_classes(["compat-subtitle"])
                    .build(),
            );
            let (tx, rx) = std::sync::mpsc::channel::<Vec<CatalogGame>>();
            std::thread::spawn(move || {
                let _ = tx.send(script_runner::search_community_catalog(&q));
            });
            let c_done = ctx_s.clone();
            let res_done = results_s.clone();
            let b_done = btn_s.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(100), move || match rx.try_recv() {
                Ok(games) => {
                    b_done.set_sensitive(true);
                    b_done.set_label("Search Catalog");
                    while let Some(ch) = res_done.first_child() {
                        res_done.remove(&ch);
                    }
                    if games.is_empty() {
                        res_done.append(
                            &gtk::Label::builder()
                                .label("No matching installers found. Try a broader title or load a local .exe / .yml script.")
                                .wrap(true)
                                .halign(gtk::Align::Start)
                                .css_classes(["compat-subtitle"])
                                .build(),
                        );
                    } else {
                        res_done.append(
                            &gtk::Label::builder()
                                .label("CATALOG RESULTS")
                                .halign(gtk::Align::Start)
                                .css_classes(["compat-section-heading"])
                                .build(),
                        );
                        for g in games.into_iter().take(15) {
                            res_done.append(&build_catalog_result_card(&c_done, &g));
                        }
                    }
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    b_done.set_sensitive(true);
                    b_done.set_label("Search Catalog");
                    glib::ControlFlow::Break
                }
            });
        }
    };

    {
        let f = run_search.clone();
        search_btn.connect_clicked(move |_| f());
    }
    entry.connect_activate(move |_| run_search());

    {
        let c = ctx.clone();
        local_script_btn.connect_clicked(move |_| {
            let dialog = gtk::FileDialog::builder().title("Select Installer Script (.yml / .yaml / .json)").build();
            let c2 = c.clone();
            dialog.open(Some(&c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    open_script_file_install(&c2.app, &c2.window, &c2.dirs, &path, Some(c2.clone()));
                }
            });
        });
    }

    // Single source of truth: installing PC storefronts & native game launchers lives in App Store → Gaming.
    let store_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_top(6)
        .css_classes(["hub-game-card"])
        .build();
    ctx.register_reflow_row(&store_card);
    let store_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    store_col.append(&wrap_label("Need Steam, Heroic, Battle.net, Epic, EA, GOG, or Console Apps?", None));
    store_col.append(&wrap_label(
        "Install and uninstall all PC storefronts and native game launchers in one place via App Store → Gaming.",
        Some("compat-subtitle"),
    ));
    store_card.append(&store_col);
    let open_store_btn = gtk::Button::builder()
        .label("Open App Store")
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .css_classes(["compat-primary"])
        .build();
    open_store_btn.connect_clicked(|_| {
        let argv = vec!["neodesk-store".to_owned(), "--category".to_owned(), "gaming".to_owned()];
        let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
    });
    store_card.append(&open_store_btn);
    root.append(&store_card);

    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&root)
        .vexpand(true)
        .build()
}

/// Detect how `spec` is currently installed on this system (`"native"`, `"flatpak"`, `"script"`, or `None`).
#[must_use]
pub fn detect_launcher_install(
    spec: &GameLauncherSpec,
    installed_flatpaks: &[String],
    installed_script_ids: &[String],
) -> Option<&'static str> {
    if spec.native_binary.is_some_and(crate::provision::binary_in_path) {
        return Some("native");
    }
    if spec.flatpak_id.is_some_and(|id| installed_flatpaks.iter().any(|f| f == id)) {
        return Some("flatpak");
    }
    if installed_script_ids.iter().any(|id| id == spec.id) {
        return Some("script");
    }
    None
}

/// Return live JSON status for all supported PC & Console launchers in [`GAME_LAUNCHERS`].
#[must_use]
pub fn launcher_statuses_json(dirs: &XdgDirs) -> Vec<serde_json::Value> {
    let flatpaks = list_installed_flatpak_ids();
    let script_ids: Vec<String> = list_installed_apps(dirs).into_iter().map(|m| m.app_id).collect();
    GAME_LAUNCHERS
        .iter()
        .map(|spec| {
            let installed_via = detect_launcher_install(spec, &flatpaks, &script_ids);
            let script = builtin_script_by_slug(spec.id);
            serde_json::json!({
                "id": spec.id,
                "name": spec.name,
                "category": spec.category,
                "installed": installed_via.is_some(),
                "installed_via": installed_via,
                "native_binary": spec.native_binary,
                "flatpak_id": spec.flatpak_id,
                "has_builtin_script": script.is_some(),
                "official_url": spec.official_url,
            })
        })
        .collect()
}

fn list_installed_flatpak_ids() -> Vec<String> {
    let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect()
}

fn build_catalog_result_card(ctx: &HubCtx, game: &CatalogGame) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["hub-game-card"])
        .build();
    ctx.register_reflow_row(&card);
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let title = match game.year {
        Some(y) => format!("{} ({y})", game.name),
        None => game.name.clone(),
    };
    col.append(&wrap_label(&title, None));
    let mut sub =
        if game.builtin { "NeoDesk Built-in Recipe".to_owned() } else { "Community Installer Script".to_owned() };
    if !game.platforms.is_empty() {
        sub.push_str(" • ");
        sub.push_str(&game.platforms.join(", "));
    }
    col.append(&wrap_label(&sub, Some("compat-subtitle")));
    card.append(&col);

    let install_btn = gtk::Button::builder()
        .label("Install…")
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .css_classes(["compat-primary"])
        .build();
    let c = ctx.clone();
    let slug = game.slug.clone();
    let cover = game.coverart.clone().or_else(|| game.banner_url.clone());
    install_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        btn.set_label("Loading…");
        let (tx, rx) = std::sync::mpsc::channel();
        let slug_bg = slug.clone();
        std::thread::spawn(move || {
            let _ = tx.send(script_runner::fetch_installers_for_slug(&slug_bg));
        });
        let b_done = btn.clone();
        let c_done = c.clone();
        let cover_done = cover.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || match rx.try_recv() {
            Ok(Ok(mut scripts)) => {
                b_done.set_sensitive(true);
                b_done.set_label("Install…");
                if let Some(mut first) = scripts.drain(..).next() {
                    if first.cover_url.is_none() {
                        first.cover_url.clone_from(&cover_done);
                    }
                    start_script_install_flow(&c_done.app, &c_done.window, &c_done.dirs, first, Some(c_done.clone()));
                }
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                b_done.set_sensitive(true);
                b_done.set_label("No Script");
                b_done.set_tooltip_text(Some(&err));
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    });
    card.append(&install_btn);
    card
}

/// Parse a local `.yml`/`.yaml`/`.json` installer script and start its installation flow.
pub(crate) fn open_script_file_install(
    app: &gtk::Application,
    parent: &gtk::ApplicationWindow,
    dirs: &XdgDirs,
    path: &Path,
    refresh_ctx: Option<HubCtx>,
) {
    match std::fs::read_to_string(path)
        .map_err(|err| format!("read script: {err}"))
        .and_then(|raw| parse_script_file(&raw))
    {
        Ok(script) => start_script_install_flow(app, parent, dirs, script, refresh_ctx),
        Err(err) => show_info_dialog(app, parent, "Invalid Installer Script", &err),
    }
}

/// Run a script install flow, prompting for any `LocalPrompt` (`N/A:...`) files first.
pub(crate) fn start_script_install_flow(
    app: &gtk::Application,
    parent: &gtk::ApplicationWindow,
    dirs: &XdgDirs,
    script: InstallScript,
    refresh_ctx: Option<HubCtx>,
) {
    let prompts: Vec<(String, String)> = script
        .files
        .iter()
        .filter_map(|f| match &f.source {
            ScriptFileSource::LocalPrompt { prompt } => Some((f.id.clone(), prompt.clone())),
            ScriptFileSource::Url { .. } => None,
        })
        .collect();

    if prompts.is_empty() {
        run_script_with_progress(app, dirs, script, HashMap::new(), refresh_ctx);
        return;
    }

    // Prompt sequentially for the first required local file (covers GOG/CD/local exe scripts cleanly).
    let (file_id, prompt_text) = prompts[0].clone();
    let dialog = gtk::FileDialog::builder().title(prompt_text).build();
    let app_ref = app.clone();
    let dirs_ref = dirs.clone();
    dialog.open(Some(parent), gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path()
        {
            let mut locals = HashMap::new();
            locals.insert(file_id.clone(), path);
            run_script_with_progress(&app_ref, &dirs_ref, script.clone(), locals, refresh_ctx.clone());
        }
    });
}

enum ScriptEvent {
    Progress(String),
    Done(Box<Result<AppManifest, String>>),
}

fn run_script_with_progress(
    app: &gtk::Application,
    dirs: &XdgDirs,
    script: InstallScript,
    local_files: HashMap<String, PathBuf>,
    refresh_ctx: Option<HubCtx>,
) {
    let heading = format!("Installing {}", script.name);
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&heading)
        .default_width(400)
        .default_height(150)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(&heading, Some("compat-title")));
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["compat-card"]).build();
    let spinner = gtk::Spinner::builder().spinning(true).valign(gtk::Align::Center).build();
    let status = wrap_label("Preparing isolated game environment…", Some("compat-subtitle"));
    status.set_hexpand(true);
    card.append(&spinner);
    card.append(&status);
    root.append(&card);
    win.set_child(Some(&root));
    win.present();

    let (tx, rx) = std::sync::mpsc::channel::<ScriptEvent>();
    let dirs_bg = dirs.clone();
    std::thread::spawn(move || {
        let tx_p = tx.clone();
        let res = script_runner::execute_install_script(&dirs_bg, &script, &local_files, &mut |msg| {
            let _ = tx_p.send(ScriptEvent::Progress(msg.to_owned()));
        });
        let _ = tx.send(ScriptEvent::Done(Box::new(res)));
    });

    let win_done = win.clone();
    let app_done = app.clone();
    let dirs_done = dirs.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                ScriptEvent::Progress(msg) => status.set_label(&msg),
                ScriptEvent::Done(boxed) => match *boxed {
                    Ok(manifest) => {
                        win_done.close();
                        if let Some(ref c) = refresh_ctx {
                            c.select(HubSection::AllGames);
                        }
                        show_script_complete_window(&app_done, &dirs_done, manifest);
                        return glib::ControlFlow::Break;
                    }
                    Err(err) => {
                        spinner.set_spinning(false);
                        status.set_label(&format!("Install failed: {err}"));
                        return glib::ControlFlow::Break;
                    }
                },
            }
        }
        glib::ControlFlow::Continue
    });
}

fn show_script_complete_window(app: &gtk::Application, dirs: &XdgDirs, manifest: AppManifest) {
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title(format!("{} Installed", manifest.name))
        .default_width(400)
        .default_height(160)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(22)
        .margin_end(22)
        .build();
    root.append(&wrap_label(&format!("{} is ready to play", manifest.name), Some("compat-title")));
    root.append(&wrap_label("Added to your NeoDesk Games library and Applications launcher.", Some("compat-subtitle")));
    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let close_btn = gtk::Button::with_label("Close");
    let win_c = win.clone();
    close_btn.connect_clicked(move |_| win_c.close());
    let play_btn = gtk::Button::builder().label("Play Now").css_classes(["compat-primary"]).build();
    let app_p = app.clone();
    let dirs_p = dirs.clone();
    let id = manifest.app_id;
    let win_p = win.clone();
    play_btn.connect_clicked(move |_| {
        win_p.close();
        window::open_mode(
            &app_p,
            dirs_p.clone(),
            OpenMode::LaunchInstalled { app_id: id.clone(), extra_args: Vec::new() },
        );
    });
    actions.append(&close_btn);
    actions.append(&play_btn);
    root.append(&actions);
    win.set_child(Some(&root));
    win.present();
}

#[allow(clippy::too_many_lines)] // complete native Runner & Runtime Manager view
fn build_runners_pane(ctx: &HubCtx) -> gtk::ScrolledWindow {
    let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    root.append(&wrap_label("App & Graphics Engines", Some("compat-title")));
    root.append(&wrap_label(
        "Manage NeoDesk OS gaming performance engines and DirectX hardware graphics pipelines.",
        Some("compat-subtitle"),
    ));

    let action_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(8)
        .row_spacing(8)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .build();
    let fetch_ge_btn = gtk::Button::builder()
        .label("Browse Gaming Engine Updates")
        .halign(gtk::Align::Start)
        .css_classes(["compat-primary"])
        .build();
    let dxvk_btn = gtk::Button::builder().label("Update DirectX 8–11 Graphics").halign(gtk::Align::Start).build();
    let vkd3d_btn = gtk::Button::builder().label("Update DirectX 12 Graphics").halign(gtk::Align::Start).build();
    action_row.insert(&fetch_ge_btn, -1);
    action_row.insert(&dxvk_btn, -1);
    action_row.insert(&vkd3d_btn, -1);
    root.append(&action_row);

    let status_lbl = wrap_label("", Some("compat-subtitle"));
    root.append(&status_lbl);

    let available_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    root.append(&available_box);

    // Fetch available GE-Proton releases from GitHub
    {
        let c = ctx.clone();
        let avail = available_box.clone();
        let st = status_lbl.clone();
        fetch_ge_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            st.set_label("Fetching latest gaming engine releases…");
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(runners::fetch_ge_proton_releases());
            });
            let b_done = btn.clone();
            let c_done = c.clone();
            let avail_done = avail.clone();
            let st_done = st.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || match rx.try_recv() {
                Ok(Ok(releases)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label("Select an engine release to download and verify (SHA-512):");
                    while let Some(ch) = avail_done.first_child() {
                        avail_done.remove(&ch);
                    }
                    for rel in releases.into_iter().take(6) {
                        avail_done.append(&build_available_ge_row(&c_done, rel, &st_done));
                    }
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&err);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            });
        });
    }

    // DXVK 1-click update
    {
        let c = ctx.clone();
        let st = status_lbl.clone();
        dxvk_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            st.set_label("Downloading latest DirectX 8–11 graphics update…");
            let dirs_bg = c.dirs.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(runners::install_latest_dxvk(&dirs_bg, &mut |_| {}));
            });
            let b_done = btn.clone();
            let c_done = c.clone();
            let st_done = st.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(150), move || match rx.try_recv() {
                Ok(Ok(p)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&format!("DirectX 8–11 graphics ready at {}", p.display()));
                    c_done.rebuild_content();
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&err);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            });
        });
    }

    // VKD3D-Proton 1-click update
    {
        let c = ctx.clone();
        let st = status_lbl.clone();
        vkd3d_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            st.set_label("Downloading latest DirectX 12 graphics update…");
            let dirs_bg = c.dirs.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(runners::install_latest_vkd3d(&dirs_bg, &mut |_| {}));
            });
            let b_done = btn.clone();
            let c_done = c.clone();
            let st_done = st.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(150), move || match rx.try_recv() {
                Ok(Ok(p)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&format!("DirectX 12 graphics ready at {}", p.display()));
                    c_done.rebuild_content();
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&err);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            });
        });
    }

    root.append(
        &gtk::Label::builder()
            .label("INSTALLED RUNTIMES")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );
    let installed = runners::list_installed_runners(&ctx.dirs);
    if installed.is_empty() {
        root.append(
            &gtk::Label::builder()
                .label("No additional performance engines installed yet.")
                .halign(gtk::Align::Start)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    } else {
        for r in installed {
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .css_classes(["hub-game-card"])
                .build();
            ctx.register_reflow_row(&card);
            let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            // Present clean native component labels without raw filesystem paths or internal engine branding (`M6`).
            let ver_suffix = r
                .name
                .trim_start_matches("GE-Proton")
                .trim_start_matches("dxvk-")
                .trim_start_matches("vkd3d-proton-")
                .trim_start_matches('-');
            let display_name = if r.removable && !ver_suffix.is_empty() && ver_suffix != r.name {
                format!("{} {ver_suffix}", r.kind.label())
            } else {
                r.kind.label().to_owned()
            };
            col.append(&wrap_label(&display_name, None));
            let mut detail =
                if r.removable { "Managed component".to_owned() } else { "Built into NeoDesk OS".to_owned() };
            if r.size_bytes > 0 {
                let mb = r.size_bytes / (1024 * 1024);
                let _ = std::fmt::Write::write_fmt(&mut detail, format_args!(" • {mb} MiB"));
            }
            col.append(&wrap_label(&detail, Some("compat-subtitle")));
            card.append(&col);
            if r.removable {
                let del_btn = gtk::Button::builder()
                    .label("Remove")
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Center)
                    .css_classes(["compat-danger"])
                    .build();
                let c = ctx.clone();
                let path = r.path.clone();
                del_btn.connect_clicked(move |_| {
                    if runners::remove_managed_runner(&c.dirs, &path).is_ok() {
                        c.rebuild_content();
                    }
                });
                card.append(&del_btn);
            }
            root.append(&card);
        }
    }

    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&root)
        .vexpand(true)
        .build()
}

fn build_available_ge_row(ctx: &HubCtx, rel: AvailableRelease, status_lbl: &gtk::Label) -> gtk::Box {
    let row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).css_classes(["compat-card"]).build();
    ctx.register_reflow_row(&row);
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let display_tag = rel.tag.trim_start_matches("GE-Proton").trim_start_matches('-');
    let title =
        if display_tag.is_empty() { "Game Engine Update".to_owned() } else { format!("Game Engine {display_tag}") };
    col.append(&wrap_label(&title, None));
    let subtitle = if rel.sha512_url.is_some() {
        format!("Released {} • SHA-512 verified", rel.published_at)
    } else {
        format!("Released {}", rel.published_at)
    };
    col.append(&wrap_label(&subtitle, Some("compat-subtitle")));
    row.append(&col);

    let install_btn = gtk::Button::builder()
        .label("Download")
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .css_classes(["compat-primary"])
        .build();
    let c = ctx.clone();
    let st = status_lbl.clone();
    install_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        btn.set_label("Installing…");
        let dirs_bg = c.dirs.clone();
        let rel_bg = rel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = runners::install_ge_proton_release(&dirs_bg, &rel_bg, &mut |_| {});
            let _ = tx.send(res);
        });
        let b_done = btn.clone();
        let c_done = c.clone();
        let st_done = st.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(200), move || match rx.try_recv() {
            Ok(Ok(_)) => {
                st_done.set_label("Gaming engine installed and ready.");
                c_done.rebuild_content();
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                b_done.set_sensitive(true);
                b_done.set_label("Retry");
                st_done.set_label(&err);
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    });
    row.append(&install_btn);
    row
}

fn open_add_local_game_dialog(ctx: &HubCtx) {
    let win = gtk::ApplicationWindow::builder()
        .application(&ctx.app)
        .transient_for(&ctx.window)
        .title("Add Local Game")
        .default_width(440)
        .default_height(260)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();
    root.append(&wrap_label("Add Local PC or Linux Game", Some("compat-title")));

    let name_entry = gtk::Entry::builder().placeholder_text("Game title (e.g. Cyberpunk 2077)").width_chars(8).build();
    let exe_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
    let exe_entry =
        gtk::Entry::builder().placeholder_text("Path to .exe or Linux binary").width_chars(8).hexpand(true).build();
    let browse = gtk::Button::with_label("Browse…");
    {
        let w = win.clone();
        let e = exe_entry.clone();
        let n = name_entry.clone();
        browse.connect_clicked(move |_| {
            let dialog = gtk::FileDialog::builder().title("Select Game Executable").build();
            let e2 = e.clone();
            let n2 = n.clone();
            dialog.open(Some(&w), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    e2.set_text(&path.to_string_lossy());
                    if n2.text().trim().is_empty()
                        && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    {
                        n2.set_text(stem);
                    }
                }
            });
        });
    }
    exe_row.append(&exe_entry);
    exe_row.append(&browse);

    let linux_check = wrapping_check("Native Linux executable", false);
    let status = wrap_label("", Some("compat-subtitle"));

    let actions =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
    let cancel = gtk::Button::with_label("Cancel");
    let win_c = win.clone();
    cancel.connect_clicked(move |_| win_c.close());
    let save = gtk::Button::builder().label("Add to Library").css_classes(["compat-primary"]).build();
    {
        let ctx_s = ctx.clone();
        let win_s = win.clone();
        let name_s = name_entry.clone();
        let exe_s = exe_entry.clone();
        let linux_s = linux_check.clone();
        let st = status.clone();
        save.connect_clicked(move |_| {
            match add_local_game(&ctx_s.dirs, &name_s.text(), Path::new(exe_s.text().as_str()), linux_s.is_active()) {
                Ok(_) => {
                    win_s.close();
                    ctx_s.select(HubSection::AllGames);
                }
                Err(err) => st.set_label(&err),
            }
        });
    }
    actions.append(&cancel);
    actions.append(&save);

    root.append(&name_entry);
    root.append(&exe_row);
    root.append(&linux_check);
    root.append(&status);
    root.append(&actions);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .vexpand(true)
        .child(&root)
        .build();
    win.set_child(Some(&scroll));
    win.present();
}

fn wrapping_check(label: &str, active: bool) -> gtk::CheckButton {
    let lbl = gtk::Label::builder()
        .label(label)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let cb = gtk::CheckButton::builder().active(active).child(&lbl).build();
    cb.update_property(&[gtk::accessible::Property::Label(label)]);
    cb
}

#[allow(clippy::too_many_lines)] // full Lutris-equivalent per-game Configure sheet
fn open_game_config_dialog(ctx: &HubCtx, app_id: &str) {
    let pfx = prefix_dir(&ctx.dirs, app_id);
    let Ok(manifest) = load_manifest(&pfx) else {
        return;
    };

    let win = gtk::ApplicationWindow::builder()
        .application(&ctx.app)
        .transient_for(&ctx.window)
        .title(format!("Configure — {}", manifest.name))
        .default_width(500)
        .default_height(580)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();
    content.append(&wrap_label(&manifest.name, Some("compat-title")));

    // 1. Game Info
    let info_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    info_card.append(
        &gtk::Label::builder()
            .label("GAME INFO")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );
    let name_entry = gtk::Entry::builder().text(&manifest.name).width_chars(8).build();
    let exe_entry = gtk::Entry::builder().text(&manifest.executable).width_chars(8).build();
    let args_entry = gtk::Entry::builder()
        .text(manifest.args.join(" "))
        .placeholder_text("Launch arguments (optional)")
        .width_chars(8)
        .build();
    info_card.append(&labeled_row("Name", &name_entry));
    info_card.append(&labeled_row("Executable", &exe_entry));
    info_card.append(&labeled_row("Arguments", &args_entry));
    content.append(&info_card);

    // 2. Runner & Graphics
    let run_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    run_card.append(
        &gtk::Label::builder()
            .label("RUNNER & GRAPHICS")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );
    let engine_dd = gtk::DropDown::from_strings(&["High-Performance Gaming", "Standard Desktop", "Native Linux"]);
    engine_dd.set_selected(if manifest.is_native_linux {
        2
    } else {
        u32::from(manifest.engine != WindowsEngine::GeProton)
    });
    let mut proton_choices = vec!["Latest Installed (Automatic)".to_owned()];
    proton_choices.extend(runners::list_selectable_proton_names(&ctx.dirs));
    let proton_refs: Vec<&str> = proton_choices.iter().map(String::as_str).collect();
    let proton_dd = gtk::DropDown::from_strings(&proton_refs);
    if let Some(ref pinned) = manifest.runner_version
        && let Some(pos) = proton_choices.iter().position(|n| n == pinned)
        && let Ok(idx) = u32::try_from(pos)
    {
        proton_dd.set_selected(idx);
    }

    let drv_dd = gtk::DropDown::from_strings(&["Direct Render (Wayland)", "Legacy Display Mode (X11)"]);
    drv_dd.set_selected(u32::from(manifest.driver == GraphicsDriver::X11));

    let dxvk_chk = wrapping_check("DirectX 8–11 Hardware Acceleration", manifest.enable_dxvk);
    let vkd3d_chk = wrapping_check("DirectX 12 Hardware Acceleration", manifest.enable_vkd3d);
    let nvapi_chk = wrapping_check("NVIDIA DLSS & Reflex Acceleration", manifest.enable_dxvk_nvapi);
    let ntsync_chk = wrapping_check("Direct Kernel Sync (NTSync)", manifest.enable_ntsync);

    run_card.append(&labeled_row("Execution Profile", &engine_dd));
    run_card.append(&labeled_row("Engine Version", &proton_dd));
    run_card.append(&labeled_row("Display Pipeline", &drv_dd));
    run_card.append(&dxvk_chk);
    run_card.append(&vkd3d_chk);
    run_card.append(&nvapi_chk);
    run_card.append(&ntsync_chk);
    content.append(&run_card);

    // 3. Performance & Gamescope
    let perf_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    perf_card.append(
        &gtk::Label::builder()
            .label("PERFORMANCE & GAMESCOPE")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );
    let gamemode_chk = wrapping_check("NeoDesk Game Mode + scx_lavd scheduler", manifest.enable_gamemode);
    let hud_chk = wrapping_check("MangoHud FPS & Frametime Overlay", manifest.show_fps_overlay);
    let gamescope_chk = wrapping_check("Enable Gamescope Microcompositor", manifest.gamescope_enabled);
    let gs_hdr_chk = wrapping_check("Gamescope HDR Passthrough", manifest.gamescope_hdr);
    let gs_w = gtk::Entry::builder().text(manifest.gamescope_width.to_string()).width_chars(5).build();
    let gs_h = gtk::Entry::builder().text(manifest.gamescope_height.to_string()).width_chars(5).build();
    let gs_fps = gtk::Entry::builder().text(manifest.gamescope_fps_limit.to_string()).width_chars(4).build();
    let upscaler_choices = ["auto", "fsr", "nis", "integer", "pixel"];
    let gs_up_dd = gtk::DropDown::from_strings(&upscaler_choices);
    if let Some(pos) = upscaler_choices.iter().position(|u| *u == manifest.gamescope_upscaler)
        && let Ok(idx) = u32::try_from(pos)
    {
        gs_up_dd.set_selected(idx);
    }
    let gs_dim_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(8)
        .row_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .build();
    let wh_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
    wh_box.append(&gtk::Label::new(Some("W×H (0=native):")));
    wh_box.append(&gs_w);
    wh_box.append(&gtk::Label::new(Some("×")));
    wh_box.append(&gs_h);
    let fps_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
    fps_box.append(&gtk::Label::new(Some("FPS cap:")));
    fps_box.append(&gs_fps);
    gs_dim_row.insert(&wh_box, -1);
    gs_dim_row.insert(&fps_box, -1);

    perf_card.append(&gamemode_chk);
    perf_card.append(&hud_chk);
    perf_card.append(&gamescope_chk);
    perf_card.append(&gs_dim_row);
    perf_card.append(&labeled_row("Upscaler", &gs_up_dd));
    perf_card.append(&gs_hdr_chk);
    content.append(&perf_card);

    // 4. Environment, DLL Overrides & Runtime Components
    let env_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["compat-card"]).build();
    env_card.append(
        &gtk::Label::builder()
            .label("ENVIRONMENT, DLL OVERRIDES & COMPONENTS")
            .halign(gtk::Align::Start)
            .css_classes(["compat-section-heading"])
            .build(),
    );
    let env_text: String = manifest.extra_env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
    let env_entry =
        gtk::Entry::builder().text(&env_text).placeholder_text("KEY=VALUE; KEY2=VALUE2").width_chars(8).build();
    let dll_text: String =
        manifest.dll_overrides.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
    let dll_entry = gtk::Entry::builder()
        .text(&dll_text)
        .placeholder_text("d3dcompiler_47=n,b; locationapi=")
        .width_chars(8)
        .build();
    env_card.append(&labeled_row("Env Vars", &env_entry));
    env_card.append(&labeled_row("DLL Overrides", &dll_entry));

    let comp_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(8)
        .row_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .build();
    let comp_dd =
        gtk::DropDown::from_strings(&["vcrun2022", "d3dcompiler_47", "dotnet48", "corefonts", "dxvk", "vkd3d"]);
    let comp_btn = gtk::Button::builder().label("Install Component").halign(gtk::Align::Start).build();
    let comp_status = wrap_label("", Some("compat-subtitle"));
    {
        let dirs_c = ctx.dirs.clone();
        let id_c = manifest.app_id.clone();
        let dd_c = comp_dd.clone();
        let st_c = comp_status.clone();
        comp_btn.connect_clicked(move |btn| {
            let verbs = ["vcrun2022", "d3dcompiler_47", "dotnet48", "corefonts", "dxvk", "vkd3d"];
            let verb = verbs.get(dd_c.selected() as usize).copied().unwrap_or("vcrun2022").to_owned();
            btn.set_sensitive(false);
            st_c.set_label(&format!("Installing {verb}…"));
            let d_bg = dirs_c.clone();
            let id_bg = id_c.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(install_runtime_component_for_app(&d_bg, &id_bg, &verb, &mut |_| {}));
            });
            let b_done = btn.clone();
            let st_done = st_c.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(150), move || match rx.try_recv() {
                Ok(Ok(())) => {
                    b_done.set_sensitive(true);
                    st_done.set_label("Component installed cleanly.");
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    b_done.set_sensitive(true);
                    st_done.set_label(&err);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            });
        });
    }
    comp_row.insert(&comp_dd, -1);
    comp_row.insert(&comp_btn, -1);
    env_card.append(&comp_row);
    env_card.append(&comp_status);
    content.append(&env_card);

    // 5. Maintenance & Save buttons
    let actions = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .column_spacing(8)
        .row_spacing(8)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .build();
    let open_dir_btn = gtk::Button::builder().label("Open Folder").halign(gtk::Align::Start).build();
    let pfx_open = pfx.clone();
    open_dir_btn.connect_clicked(move |_| {
        let argv = vec!["xdg-open".to_owned(), pfx_open.to_string_lossy().into_owned()];
        let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
    });

    let repair_btn = gtk::Button::builder().label("Repair").halign(gtk::Align::Start).build();
    {
        let d = ctx.dirs.clone();
        let id = manifest.app_id.clone();
        repair_btn.connect_clicked(move |b| {
            if repair_installed_app(&d, &id).is_ok() {
                b.set_label("Repaired");
                b.set_sensitive(false);
            }
        });
    }

    let del_btn =
        gtk::Button::builder().label("Uninstall").halign(gtk::Align::Start).css_classes(["compat-danger"]).build();
    {
        let c = ctx.clone();
        let id = manifest.app_id.clone();
        let w = win.clone();
        del_btn.connect_clicked(move |_| {
            if uninstall_installed_app(&c.dirs, &id).is_ok() {
                w.close();
                c.rebuild_content();
            }
        });
    }

    let save_btn =
        gtk::Button::builder().label("Save Changes").halign(gtk::Align::Start).css_classes(["compat-primary"]).build();
    {
        let c = ctx.clone();
        let w = win.clone();
        let base_manifest = manifest;
        let proton_list = proton_choices;
        save_btn.connect_clicked(move |_| {
            let mut updated = base_manifest.clone();
            let n = name_entry.text().trim().to_owned();
            if !n.is_empty() {
                updated.name = n;
            }
            exe_entry.text().trim().clone_into(&mut updated.executable);
            updated.args = split_args(&args_entry.text());
            match engine_dd.selected() {
                0 => {
                    updated.is_native_linux = false;
                    updated.engine = WindowsEngine::GeProton;
                }
                1 => {
                    updated.is_native_linux = false;
                    updated.engine = WindowsEngine::Wine11;
                }
                _ => {
                    updated.is_native_linux = true;
                }
            }
            let p_idx = proton_dd.selected() as usize;
            updated.runner_version = if p_idx == 0 { None } else { proton_list.get(p_idx).cloned() };
            updated.driver = if drv_dd.selected() == 1 { GraphicsDriver::X11 } else { GraphicsDriver::Wayland };
            updated.enable_dxvk = dxvk_chk.is_active();
            updated.enable_vkd3d = vkd3d_chk.is_active();
            updated.enable_dxvk_nvapi = nvapi_chk.is_active();
            updated.enable_ntsync = ntsync_chk.is_active();
            updated.enable_gamemode = gamemode_chk.is_active();
            updated.show_fps_overlay = hud_chk.is_active();
            updated.gamescope_enabled = gamescope_chk.is_active();
            updated.gamescope_hdr = gs_hdr_chk.is_active();
            updated.gamescope_width = gs_w.text().trim().parse().unwrap_or(0);
            updated.gamescope_height = gs_h.text().trim().parse().unwrap_or(0);
            updated.gamescope_fps_limit = gs_fps.text().trim().parse().unwrap_or(0);
            upscaler_choices
                .get(gs_up_dd.selected() as usize)
                .copied()
                .unwrap_or("auto")
                .clone_into(&mut updated.gamescope_upscaler);
            updated.extra_env = parse_kv_semicolon(&env_entry.text());
            updated.dll_overrides = parse_kv_semicolon(&dll_entry.text());
            if save_windows_settings(&c.dirs, &updated).is_ok() {
                w.close();
                c.rebuild_content();
            }
        });
    }

    actions.insert(&open_dir_btn, -1);
    actions.insert(&repair_btn, -1);
    actions.insert(&del_btn, -1);
    actions.insert(&save_btn, -1);
    content.append(&actions);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&content)
        .vexpand(true)
        .build();
    win.set_child(Some(&scroll));
    win.present();
}

fn labeled_row(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    row.append(
        &gtk::Label::builder()
            .label(label)
            .width_chars(10)
            .max_width_chars(14)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .build(),
    );
    widget.set_hexpand(true);
    row.append(widget);
    row
}

fn parse_kv_semicolon(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for part in raw.split([';', '\n']) {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), v.trim().to_owned());
            }
        }
    }
    map
}

fn show_info_dialog(app: &gtk::Application, parent: &gtk::ApplicationWindow, title: &str, message: &str) {
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .transient_for(parent)
        .title(title)
        .default_width(400)
        .default_height(140)
        .css_classes([APP_CHROME_CLASS, "neodesk-compat-win"])
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(20)
        .margin_end(20)
        .build();
    root.append(&wrap_label(title, Some("compat-title")));
    root.append(&wrap_label(message, Some("compat-subtitle")));
    let ok = gtk::Button::builder().label("Close").halign(gtk::Align::End).css_classes(["compat-primary"]).build();
    let w = win.clone();
    ok.connect_clicked(move |_| w.close());
    root.append(&ok);
    win.set_child(Some(&root));
    win.present();
}

#[allow(clippy::too_many_lines)] // composes live USB VR hardware status + WiVRn / ALVR / RiftLift cards
fn build_vr_headsets_pane(ctx: &HubCtx) -> gtk::ScrolledWindow {
    let report = crate::vr::detect_vr_environment(&ctx.dirs);
    let vbox = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();

    // Header
    let hdr_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    ctx.register_reflow_row(&hdr_row);
    let hdr_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    hdr_col.append(&wrap_label("VR & Spatial Link", Some("compat-title")));
    hdr_col.append(&wrap_label(
        "Native 5 Gbps USB Link & Wi-Fi PCVR for Steam, SteamVR, OpenXR, and Oculus / Meta Rift libraries",
        Some("compat-subtitle"),
    ));
    let sync_btn =
        gtk::Button::builder().label("Sync USB Link").halign(gtk::Align::End).valign(gtk::Align::Center).build();
    {
        let c = ctx.clone();
        sync_btn.connect_clicked(move |_| match crate::vr::sync_usb_link_tunnels() {
            Ok(n) => {
                c.rebuild_content();
                let msg = if n > 0 {
                    format!("Configured USB Link tunnels (WiVRn 9757 + ALVR 9943/9944) on {n} headset(s).")
                } else {
                    "No ADB-authorized headset detected yet. If your Quest is in XRSP mode, enable Developer Mode → USB Debugging for wired ADB Link, or connect over 5 GHz Wi-Fi via WiVRn / ALVR / Steam Link.".to_owned()
                };
                show_info_dialog(&c.app, &c.window, "USB Link Status", &msg);
            }
            Err(err) => show_info_dialog(&c.app, &c.window, "USB Link Error", &err),
        });
    }
    hdr_row.append(&hdr_col);
    hdr_row.append(&sync_btn);
    vbox.append(&hdr_row);

    // Connected USB VR Hardware card
    let hw_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["compat-card"]).build();
    hw_card.append(
        &gtk::Label::builder()
            .label("Connected VR Hardware")
            .halign(gtk::Align::Start)
            .css_classes(["hub-card-title"])
            .build(),
    );
    if report.usb_headsets.is_empty() {
        hw_card.append(
            &gtk::Label::builder()
                .label("No USB VR headset detected right now. Plug in a Meta Quest 2/3/Pro, Valve Index, HTC Vive, Pico, or Bigscreen Beyond and click Refresh.")
                .halign(gtk::Align::Start)
                .wrap(true)
                .css_classes(["compat-subtitle"])
                .build(),
        );
    } else {
        for h in &report.usb_headsets {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
            let title = format!("{}  ({}:{})", h.model, h.vendor_id, h.product_id);
            row.append(&wrap_label(&title, Some("hub-card-title")));

            let pills = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .column_spacing(6)
                .row_spacing(4)
                .min_children_per_line(1)
                .build();
            let speed_label = if h.speed_mbps >= 5000 {
                format!("USB 3.20 · {} Gbps SuperSpeed", h.speed_mbps / 1000)
            } else if h.speed_mbps > 0 {
                format!("USB {} Mbps", h.speed_mbps)
            } else {
                "USB Connected".to_owned()
            };
            pills.insert(&gtk::Label::builder().label(&speed_label).css_classes(["compat-chip"]).build(), -1);
            pills.insert(&gtk::Label::builder().label(h.mode.label()).css_classes(["compat-chip"]).build(), -1);
            let rw_label = if h.has_rw_access { "Direct USB R/W Ready" } else { "USB Permissions Pending" };
            pills.insert(&gtk::Label::builder().label(rw_label).css_classes(["compat-chip"]).build(), -1);
            if h.power_control == "on" {
                pills.insert(&gtk::Label::builder().label("Autosuspend Off").css_classes(["compat-chip"]).build(), -1);
            }
            row.append(&pills);

            if !h.interfaces.is_empty() {
                let ifaces = format!("Active USB Interfaces: {}", h.interfaces.join("  •  "));
                row.append(
                    &gtk::Label::builder()
                        .label(&ifaces)
                        .halign(gtk::Align::Start)
                        .wrap(true)
                        .css_classes(["compat-subtitle"])
                        .build(),
                );
            }
            if h.mode == crate::vr::HeadsetUsbMode::QuestLinkXrsp && report.adb_devices.is_empty() {
                row.append(
                    &gtk::Label::builder()
                        .label("Headset is linked at 5 Gbps in XRSP mode. Enable Developer Mode → USB Debugging on the Quest for automatic wired ADB Link with WiVRn & ALVR, or pair instantly over 5 GHz Wi-Fi.")
                        .halign(gtk::Align::Start)
                        .wrap(true)
                        .css_classes(["compat-subtitle"])
                        .build(),
                );
            }
            hw_card.append(&row);
        }
    }

    // System PCVR Readiness chips
    let sys_chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(4)
        .min_children_per_line(1)
        .build();
    let chip_data = [
        (report.openxr_loader_installed, "OpenXR 1.1 Ready", "OpenXR Missing"),
        (report.adb_available, "ADB USB Link Ready", "ADB Missing"),
        (report.steam_installed, "Steam Installed", "Steam Not Installed"),
        (report.avahi_active, "mDNS Discovery Active", "Avahi Inactive"),
        (report.pcvr_firewall_service_installed, "PCVR Firewall Configured", "Firewall Default"),
    ];
    for (ok, yes_lbl, no_lbl) in chip_data {
        sys_chips.insert(
            &gtk::Label::builder().label(if ok { yes_lbl } else { no_lbl }).css_classes(["compat-chip"]).build(),
            -1,
        );
    }
    if let Some(ref rt) = report.active_openxr_runtime {
        let rt_name = if rt.to_ascii_lowercase().contains("wivrn") {
            "Active OpenXR: WiVRn"
        } else if rt.to_ascii_lowercase().contains("steam") {
            "Active OpenXR: SteamVR"
        } else {
            "Active OpenXR: Configured"
        };
        sys_chips.insert(&gtk::Label::builder().label(rt_name).css_classes(["compat-chip"]).build(), -1);
    }
    hw_card.append(&sys_chips);
    vbox.append(&hw_card);

    // Status feedback line for background installs
    let status_lbl = gtk::Label::builder()
        .label("")
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["compat-subtitle"])
        .visible(false)
        .build();
    vbox.append(&status_lbl);

    // Card 1: WiVRn (Native OpenXR + xrizer + OpenComposite for Steam & OpenXR games)
    vbox.append(&build_vr_runtime_card(
        ctx,
        "WiVRn — Native OpenXR USB & Wi-Fi Link",
        "Recommended for SteamVR & OpenXR games. Includes Monado OpenXR, xrizer & OpenComposite for direct low-latency Quest streaming over USB Link or Wi-Fi.",
        &report.wivrn,
        "wivrn",
        &status_lbl,
    ));

    // Card 2: ALVR (Official SteamVR USB & Wi-Fi Link Driver)
    vbox.append(&build_vr_runtime_card(
        ctx,
        "ALVR — Valve SteamVR USB & Wi-Fi Driver",
        "Plugs directly into Valve SteamVR (openvrpaths.vrpath) for full SteamVR dashboard, overlays, and wired ADB Link (ports 9943/9944) or Wi-Fi streaming.",
        &report.alvr,
        "alvr",
        &status_lbl,
    ));

    // Card 3: RiftLift (Oculus / Meta Rift PCVR Store & LibOVR Runner)
    vbox.append(&build_vr_runtime_card(
        ctx,
        "RiftLift — Oculus / Meta Rift PCVR Library",
        "Sign into your Meta account to download and play your Oculus Rift PCVR library natively via WiVRn OpenXR or SteamVR (with optional Steam shortcuts).",
        &report.riftlift,
        "riftlift",
        &status_lbl,
    ));

    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .child(&vbox)
        .vexpand(true)
        .build()
}

#[allow(clippy::too_many_lines)] // builds cohesive runtime status card with background install progress
fn build_vr_runtime_card(
    ctx: &HubCtx,
    title: &str,
    description: &str,
    status: &crate::vr::VrComponentStatus,
    slug: &'static str,
    status_lbl: &gtk::Label,
) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["compat-card"]).build();
    ctx.register_reflow_row(&card);
    let left = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    let state_tag = match (&status.installed, &status.version) {
        (true, Some(ver)) => format!("{title}  •  Ready ({ver})"),
        (true, None) => format!("{title}  •  Ready"),
        (false, _) => format!("{title}  •  Available"),
    };
    left.append(&wrap_label(&state_tag, Some("hub-card-title")));
    left.append(&wrap_label(description, Some("compat-subtitle")));

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();
    if status.installed {
        if slug == "wivrn" {
            let rt_btn = gtk::Button::builder().label("Set Active OpenXR").build();
            let c = ctx.clone();
            rt_btn.connect_clicked(move |_| {
                match crate::vr::switch_openxr_runtime(&c.dirs, crate::vr::OpenXrTarget::WiVRn) {
                    Ok(_) => {
                        c.rebuild_content();
                        show_info_dialog(
                            &c.app,
                            &c.window,
                            "OpenXR Runtime Updated",
                            "WiVRn is now your active OpenXR runtime.",
                        );
                    }
                    Err(err) => show_info_dialog(&c.app, &c.window, "OpenXR Error", &err),
                }
            });
            actions.append(&rt_btn);
        }
        let launch_btn = gtk::Button::builder().label("Launch").css_classes(["compat-primary"]).build();
        let c = ctx.clone();
        launch_btn.connect_clicked(move |_| {
            let res = match slug {
                "wivrn" => crate::vr::launch_wivrn(&c.dirs),
                "alvr" => crate::vr::launch_alvr(&c.dirs),
                "riftlift" => crate::vr::launch_riftlift(&c.dirs),
                _ => Err("Unknown VR runtime".to_owned()),
            };
            if let Err(err) = res {
                show_info_dialog(&c.app, &c.window, "Launch Failed", &err);
            }
        });
        actions.append(&launch_btn);
    } else {
        let inst_btn = gtk::Button::builder().label("Install").css_classes(["compat-primary"]).build();
        let c = ctx.clone();
        let lbl = status_lbl.clone();
        inst_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            btn.set_label("Installing…");
            lbl.set_visible(true);
            lbl.set_label("Preparing installation…");
            let dirs = c.dirs.clone();
            let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
            std::thread::spawn(move || {
                let mut emit = |msg: &str| {
                    let _ = tx.send(Ok(msg.to_owned()));
                };
                let res = match slug {
                    "wivrn" => crate::vr::install_wivrn(&dirs, &mut emit),
                    "alvr" => crate::vr::install_alvr(&dirs, &mut emit).map(|_| ()),
                    "riftlift" => crate::vr::install_riftlift(&dirs, &mut emit).map(|_| ()),
                    _ => Err("Unknown VR component".to_owned()),
                };
                match res {
                    Ok(()) => {
                        let _ = tx.send(Ok("__DONE__".to_owned()));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
            let c2 = c.clone();
            let lbl2 = lbl.clone();
            let btn2 = btn.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        Ok(text) if text == "__DONE__" => {
                            lbl2.set_visible(false);
                            c2.rebuild_content();
                            return glib::ControlFlow::Break;
                        }
                        Ok(text) => lbl2.set_label(&text),
                        Err(err) => {
                            btn2.set_sensitive(true);
                            btn2.set_label("Install");
                            lbl2.set_label(&format!("Install error: {err}"));
                            return glib::ControlFlow::Break;
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
        });
        actions.append(&inst_btn);
    }

    card.append(&left);
    card.append(&actions);
    card
}
