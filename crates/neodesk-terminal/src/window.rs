// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass multi-tab GTK 4 Terminal window (`neodesk-terminal`).
//!
//! Renders crisp monospace text with run-batched `pangocairo`, draws the active NeoDesk theme wallpaper
//! watermark seamlessly behind text (automatically switching live when `config.toml` changes theme or wallpaper),
//! streams PTY output asynchronously (zero idle polling), and provides full daily-driver terminal UX: mouse
//! selection, SGR mouse forwarding, URL `Ctrl+Click`, inline scrollback search (`Ctrl+Shift+F`), right-click
//! context menu, CWD-inheriting tabs, bracketed paste, focus events, and drag-and-drop path insertion.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::theme::render::neodesk_css;
use neodesk_core::theme::{self, model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::pty::PtySession;
use crate::screen::{Color, CursorStyle, GridPos, MouseMode, ReplayFreezeKind, Screen, SearchHit};

const DEFAULT_WIDTH: i32 = 960;
const DEFAULT_HEIGHT: i32 = 620;
const DEFAULT_FONT_PT: i32 = 11;
const MIN_FONT_PT: i32 = 8;
const MAX_FONT_PT: i32 = 24;
const PAD_PX: f64 = 10.0;
const WALLPAPER_MAX_DIM: i32 = 1280;
const BUILTIN_WATERMARK_ALPHA: f64 = 0.42;
const CUSTOM_WALLPAPER_ALPHA: f64 = 0.22;
const CONFIG_DEBOUNCE_MS: u64 = 120;
const SYNC_OUTPUT_FALLBACK_MS: u64 = 200;
const MAX_PTY_DRAIN_BYTES: usize = 128 * 1024;
/// Larger PTY drain cap while a replay freeze is active so 500 KiB+ TUI history redraws drain in one pass (`H254`).
const REPLAY_PTY_DRAIN_BYTES: usize = 2 * 1024 * 1024;
/// Quiet interval after the last replay chunk before releasing the frozen snapshot atomically (`H254`).
/// Wide enough (`120 ms`) to survive brief Node.js/V8 GC or 2-core CPU scheduling gaps mid-500 KiB replay.
const REPLAY_QUIESCE_MS: u64 = 120;
/// Hard ceiling for holding a post-`SIGWINCH` transient-collapse snapshot while waiting for full redraw (`H254`, `#119`).
const REPLAY_TRANSIENT_CAP_MS: u64 = 10_000;
/// Hard ceiling for holding a full `CSI 2 J` history replay snapshot so continuous streams never stall (`H254`).
const REPLAY_FULL_CAP_MS: u64 = 1200;
/// Minimum interval between immediate `SIGWINCH` dispatches; faster steps (border drags) coalesce cleanly (`H254`).
const PTY_RESIZE_IMMEDIATE_COOLDOWN_US: i64 = 120_000;
/// Trailing debounce when coalescing rapid resize steps during continuous border drags (`H254`).
const PTY_RESIZE_COALESCE_MS: u64 = 75;
const IMAGE_SUFFIXES: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

const CSS: &str = r"
window.neodesk-terminal { background: #0d0809; color: #f0d4cf; }
window.neodesk-terminal windowhandle,
window.neodesk-terminal .term-titlebar {
  background: linear-gradient(180deg, #221417 0%, #150c0f 100%);
  color: rgba(240, 212, 207, 0.88);
  border-bottom: 1px solid rgba(183, 110, 121, 0.22);
  min-height: 24px;
  padding: 0 6px;
}
window.neodesk-terminal .term-title-label {
  font-size: 11px;
  font-weight: 500;
  color: rgba(240, 212, 207, 0.86);
  padding: 0 4px;
  min-height: 0;
}
window.neodesk-terminal .term-tab-scroll,
window.neodesk-terminal .term-tab-scroll viewport {
  background: transparent;
  min-height: 0;
  padding: 0;
  margin: 0;
}
window.neodesk-terminal .term-tab-strip {
  padding: 0;
  margin: 0;
  min-height: 0;
}
window.neodesk-terminal .term-titlebar .term-tab-pill {
  background: transparent;
  color: rgba(224, 191, 184, 0.62);
  border: none;
  border-radius: 0;
  box-shadow: none;
  padding: 0 6px;
  margin: 0;
  min-height: 22px;
  min-width: 0;
  font-size: 11px;
  font-weight: 400;
}
window.neodesk-terminal .term-titlebar .term-tab-pill:hover {
  background: rgba(224, 191, 184, 0.08);
  color: #f0d4cf;
}
window.neodesk-terminal .term-titlebar .term-tab-pill.active-tab {
  color: #f8ebe8;
  font-weight: 500;
  box-shadow: inset 0 -2px #b76e79;
}
window.neodesk-terminal .term-titlebar button.term-tab-close {
  background: transparent;
  color: rgba(224, 191, 184, 0.50);
  border: none;
  border-radius: 4px;
  box-shadow: none;
  padding: 0;
  margin: 0 0 0 2px;
  min-width: 14px;
  min-height: 14px;
  font-size: 10px;
}
window.neodesk-terminal .term-titlebar button.term-tab-close:hover {
  background: rgba(224, 191, 184, 0.16);
  color: #f8ebe8;
}
window.neodesk-terminal .term-titlebar button.term-win-btn {
  background: transparent;
  color: rgba(224, 191, 184, 0.68);
  border: none;
  border-radius: 4px;
  box-shadow: none;
  padding: 0;
  margin: 0 1px;
  min-width: 22px;
  min-height: 18px;
  font-size: 12px;
}
window.neodesk-terminal .term-titlebar button.term-win-btn:hover {
  background: rgba(224, 191, 184, 0.14);
  color: #f8ebe8;
}
window.neodesk-terminal .term-titlebar button.term-win-btn.close:hover {
  background: rgba(232, 115, 124, 0.30);
  color: #ffffff;
}
window.neodesk-terminal notebook,
window.neodesk-terminal notebook > stack {
  background: transparent;
  border: none;
  padding: 0;
  margin: 0;
}
window.neodesk-terminal .term-search-bar {
  background: rgba(26, 16, 19, 0.96);
  border-bottom: 1px solid rgba(183, 110, 121, 0.30);
  padding: 6px 10px;
}
window.neodesk-terminal .term-search-bar entry {
  background: rgba(13, 8, 9, 0.92);
  color: #f6e4e0;
  border: 1px solid rgba(183, 110, 121, 0.40);
  border-radius: 7px;
  padding: 3px 8px;
  min-height: 26px;
  caret-color: #b76e79;
  box-shadow: none;
}
window.neodesk-terminal entry:focus-within {
  border-color: #b76e79;
  outline: 1px solid rgba(183, 110, 121, 0.45);
  outline-offset: 0;
}
window.neodesk-terminal selection {
  background: rgba(183, 110, 121, 0.42);
  color: #f8ebe8;
}
window.neodesk-terminal button:focus:focus-visible {
  outline: 2px solid rgba(183, 110, 121, 0.70);
  outline-offset: 1px;
}
window.neodesk-terminal .term-search-bar button {
  background: transparent;
  color: #e0bfb8;
  border-radius: 6px;
  padding: 2px 8px;
  min-height: 26px;
}
window.neodesk-terminal .term-search-bar button:hover { background: rgba(224, 191, 184, 0.14); }
window.neodesk-terminal .term-search-count {
  color: rgba(224, 191, 184, 0.75);
  font-size: 12px;
  min-width: 54px;
}
popover.term-context-menu > contents {
  background: rgba(24, 14, 17, 0.96);
  border: 1px solid rgba(183, 110, 121, 0.35);
  border-radius: 10px;
  padding: 4px;
}
popover.term-context-menu button {
  background: transparent;
  color: #f0d4cf;
  border: none;
  border-radius: 6px;
  padding: 5px 12px;
}
popover.term-context-menu button:hover { background: rgba(183, 110, 121, 0.24); }
";

fn load_config() -> config::Config {
    paths::resolve().ok().and_then(|dirs| config::load(&dirs.config_file()).ok()).unwrap_or_default()
}

fn recoloured_css(theme_name: &str) -> String {
    theme_model::builtin(theme_name)
        .or_else(|_| theme_model::builtin(&config::Config::default().appearance.theme))
        .ok()
        .map_or_else(
            || CSS.to_owned(),
            |t| {
                let body = recolour::recolour(CSS, &t).unwrap_or_else(|_| CSS.to_owned());
                format!("{body}\n{}", neodesk_css::render_tooltip_css(&t))
            },
        )
}

fn sync_color_scheme(display: &gdk::Display, theme_name: &str) {
    let is_light = theme_model::builtin(theme_name).is_ok_and(|t| t.is_light());
    let scheme = if is_light { gtk::InterfaceColorScheme::Light } else { gtk::InterfaceColorScheme::Dark };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
}

thread_local! {
    static TERMINAL_INTERFACE_SETTINGS: RefCell<Vec<gio::Settings>> = const { RefCell::new(Vec::new()) };
}

fn follow_interface_gsettings(display: &gdk::Display) {
    let Some(schema) = gio::SettingsSchemaSource::default().and_then(|s| s.lookup("org.gnome.desktop.interface", true))
    else {
        return;
    };
    let gs = gio::Settings::new("org.gnome.desktop.interface");
    let has_override = Path::new("/usr/share/glib-2.0/schemas/99-neodesk.gschema.override").is_file();
    let has_font = schema.has_key("font-name");
    let has_icon = schema.has_key("icon-theme");
    let has_rendering = schema.has_key("font-rendering");
    let apply = {
        let display = display.clone();
        move |s: &gio::Settings| {
            let gtk_settings = gtk::Settings::for_display(&display);
            if has_font && (has_override || s.user_value("font-name").is_some()) {
                let font = s.string("font-name");
                if !font.is_empty() {
                    gtk_settings.set_gtk_font_name(Some(&font));
                }
            }
            if has_icon && (has_override || s.user_value("icon-theme").is_some()) {
                let icon = s.string("icon-theme");
                if !icon.is_empty() {
                    gtk_settings.set_gtk_icon_theme_name(Some(&icon));
                }
            }
            if has_rendering && (has_override || s.user_value("font-rendering").is_some()) {
                let mode = s.string("font-rendering");
                if mode.eq_ignore_ascii_case("manual") {
                    gtk_settings.set_gtk_font_rendering(gtk::FontRendering::Manual);
                    gtk_settings.set_gtk_hint_font_metrics(true);
                } else if mode.eq_ignore_ascii_case("automatic") {
                    gtk_settings.set_gtk_font_rendering(gtk::FontRendering::Automatic);
                }
            }
        }
    };
    apply(&gs);
    let af = apply.clone();
    gs.connect_changed(Some("font-name"), move |s, _| af(s));
    let ai = apply.clone();
    gs.connect_changed(Some("icon-theme"), move |s, _| ai(s));
    gs.connect_changed(Some("font-rendering"), move |s, _| apply(s));
    TERMINAL_INTERFACE_SETTINGS.with_borrow_mut(|slot| slot.push(gs));
}

/// Install the recoloured NeoDesk Terminal stylesheet on `display` and return its [`gtk::CssProvider`] for live
/// theme updates.
#[must_use]
pub fn install_style(display: &gdk::Display) -> gtk::CssProvider {
    let cfg = load_config();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&recoloured_css(&cfg.appearance.theme));
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    sync_color_scheme(display, &cfg.appearance.theme);
    follow_interface_gsettings(display);
    provider
}

#[derive(Clone, Copy)]
struct ThemePalette {
    bg: (f64, f64, f64),
    fg: (f64, f64, f64),
    accent: (f64, f64, f64),
    bg_rgb: Color,
    fg_rgb: Color,
}

impl ThemePalette {
    fn from_theme_name(theme_name: &str) -> Self {
        let f = |c: u8| f64::from(c) / 255.0;
        if let Ok(t) = theme_model::builtin(theme_name) {
            let text = t.light.mix(t.hi, 0.35);
            return Self {
                bg: (f(t.bg.r), f(t.bg.g), f(t.bg.b)),
                fg: (f(text.r), f(text.g), f(text.b)),
                accent: (f(t.accent.r), f(t.accent.g), f(t.accent.b)),
                bg_rgb: Color::new(t.bg.r, t.bg.g, t.bg.b),
                fg_rgb: Color::new(text.r, text.g, text.b),
            };
        }
        Self {
            bg: (13.0 / 255.0, 8.0 / 255.0, 9.0 / 255.0),
            fg: (232.0 / 255.0, 204.0 / 255.0, 198.0 / 255.0),
            accent: (183.0 / 255.0, 110.0 / 255.0, 121.0 / 255.0),
            bg_rgb: Color::new(13, 8, 9),
            fg_rgb: Color::new(232, 204, 198),
        }
    }
}

struct Backdrop {
    path: PathBuf,
    surface: cairo::ImageSurface,
    width: i32,
    height: i32,
    is_builtin: bool,
}

struct CachedBackdrop {
    width: i32,
    height: i32,
    scale: i32,
    generation: u64,
    surface: cairo::ImageSurface,
}

struct CachedFrame {
    width: i32,
    height: i32,
    scale: i32,
    font_pt: i32,
    generation: u64,
    surface: cairo::ImageSurface,
    row_hashes: Vec<u64>,
}

struct ThemeVisuals {
    generation: u64,
    theme_name: String,
    palette: ThemePalette,
    backdrop: Option<Backdrop>,
}

impl ThemeVisuals {
    fn from_config(cfg: &config::Config) -> Self {
        let palette = ThemePalette::from_theme_name(&cfg.appearance.theme);
        let backdrop = resolve_terminal_wallpaper(cfg).and_then(|(path, is_builtin)| load_backdrop(&path, is_builtin));
        Self { generation: 1, theme_name: cfg.appearance.theme.clone(), palette, backdrop }
    }

    fn refresh_from_config(&mut self, cfg: &config::Config) -> bool {
        let next_wp = resolve_terminal_wallpaper(cfg);
        let same_theme = self.theme_name == cfg.appearance.theme;
        let same_wp = match (&self.backdrop, &next_wp) {
            (Some(cur), Some((p, builtin))) => cur.path == *p && cur.is_builtin == *builtin,
            (None, None) => true,
            _ => false,
        };
        if same_theme && same_wp {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.theme_name.clone_from(&cfg.appearance.theme);
        self.palette = ThemePalette::from_theme_name(&cfg.appearance.theme);
        if !same_wp {
            self.backdrop = next_wp.and_then(|(path, is_builtin)| load_backdrop(&path, is_builtin));
        }
        true
    }
}

fn is_static_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| IMAGE_SUFFIXES.contains(&ext.to_ascii_lowercase().as_str()))
}

fn resolve_terminal_wallpaper(cfg: &config::Config) -> Option<(PathBuf, bool)> {
    let raw = cfg.wallpaper.image.trim();
    if cfg.wallpaper.mode != "colour"
        && !raw.is_empty()
        && let Ok(dirs) = paths::resolve()
        && let Ok(custom) = config::expand_home(raw, &dirs.home)
        && custom.is_file()
        && is_static_image(&custom)
        && !theme::is_builtin_theme_wallpaper(&custom)
    {
        return Some((custom, false));
    }
    theme::builtin_wallpaper_path(&cfg.appearance.theme).map(|p| (p, true))
}

fn load_backdrop(path: &Path, is_builtin: bool) -> Option<Backdrop> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(path, WALLPAPER_MAX_DIM, WALLPAPER_MAX_DIM, true).ok()?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    let n_ch = usize::try_from(pixbuf.n_channels()).ok()?;
    if width <= 0 || height <= 0 || (n_ch != 3 && n_ch != 4) {
        return None;
    }
    let src_stride = usize::try_from(pixbuf.rowstride()).ok()?;
    let src_bytes = pixbuf.read_pixel_bytes();
    let src: &[u8] = &src_bytes;

    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    let dst_stride = usize::try_from(surface.stride()).ok()?;
    let w_us = usize::try_from(width).ok()?;
    let h_us = usize::try_from(height).ok()?;
    {
        let mut dst = surface.data().ok()?;
        for y in 0..h_us {
            let src_row = y * src_stride;
            let dst_row = y * dst_stride;
            for x in 0..w_us {
                let si = src_row + x * n_ch;
                let di = dst_row + x * 4;
                if si + n_ch > src.len() || di + 4 > dst.len() {
                    break;
                }
                let r = src[si];
                let g = src[si + 1];
                let b = src[si + 2];
                let a = if n_ch == 4 { src[si + 3] } else { 255 };
                let (pr, pg, pb) = if a == 255 {
                    (u32::from(r), u32::from(g), u32::from(b))
                } else {
                    let au = u32::from(a);
                    ((u32::from(r) * au + 127) / 255, (u32::from(g) * au + 127) / 255, (u32::from(b) * au + 127) / 255)
                };
                let argb = (u32::from(a) << 24) | (pr << 16) | (pg << 8) | pb;
                dst[di..di + 4].copy_from_slice(&argb.to_ne_bytes());
            }
        }
    }
    Some(Backdrop { path: path.to_path_buf(), surface, width, height, is_builtin })
}

struct TermTab {
    area: gtk::DrawingArea,
    tab_pill: gtk::Box,
    tab_label: gtk::Label,
    screen: RefCell<Screen>,
    pty: RefCell<Option<PtySession>>,
    cell_size: Cell<(f64, f64)>,
    cell_font_pt: Cell<i32>,
    backdrop_cache: RefCell<Option<CachedBackdrop>>,
    frame_cache: RefCell<Option<CachedFrame>>,
    draw_pending: Cell<bool>,
    last_title: RefCell<String>,
    selection: Cell<Option<(GridPos, GridPos)>>,
    dragging: Cell<bool>,
    drag_moved: Cell<bool>,
    pending_ctrl_url: RefCell<Option<String>>,
    search_hits: RefCell<Vec<SearchHit>>,
    search_idx: Cell<usize>,
    last_mouse_cell: Cell<(usize, usize)>,
    mouse_button_down: Cell<Option<u8>>,
    scroll_accum: Cell<f64>,
    last_scroll_us: Cell<i64>,
    sync_timer: RefCell<Option<glib::SourceId>>,
    replay_quiesce_timer: RefCell<Option<glib::SourceId>>,
    replay_max_timer: RefCell<Option<glib::SourceId>>,
    replay_max_is_full: Cell<bool>,
    pty_resize_timer: RefCell<Option<glib::SourceId>>,
    last_pty_resize_us: Cell<i64>,
    pending_pty_size: Cell<(u16, u16, u16, u16)>,
    context_menu: RefCell<Option<gtk::Popover>>,
}

const TERM_MENU_PATH: &str = "/org/neodesk/Terminal/Menu";
const TERM_APP_ID: &str = "org.neodesk.Terminal";
const TERM_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New Tab", shortcut: Some(&["Control", "Shift", "t"]) },
            MenuEntry::Action { id: 102, label: "Close Tab", shortcut: Some(&["Control", "Shift", "w"]) },
            MenuEntry::Separator { id: 103 },
            MenuEntry::Action { id: 104, label: "Close Window", shortcut: None },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Copy", shortcut: Some(&["Control", "Shift", "c"]) },
            MenuEntry::Action { id: 202, label: "Paste", shortcut: Some(&["Control", "Shift", "v"]) },
            MenuEntry::Action { id: 203, label: "Find…", shortcut: Some(&["Control", "Shift", "f"]) },
            MenuEntry::Action { id: 204, label: "Clear Scrollback", shortcut: Some(&["Control", "Shift", "k"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Zoom In", shortcut: Some(&["Control", "plus"]) },
            MenuEntry::Action { id: 302, label: "Zoom Out", shortcut: Some(&["Control", "minus"]) },
            MenuEntry::Action { id: 303, label: "Reset Zoom", shortcut: Some(&["Control", "0"]) },
        ],
    },
];

/// One frosted-glass NeoDesk Terminal window.
pub struct TerminalWindow {
    window: gtk::ApplicationWindow,
    title_label: gtk::Label,
    tab_scroll: gtk::ScrolledWindow,
    tab_strip: gtk::Box,
    notebook: gtk::Notebook,
    search_revealer: gtk::Revealer,
    search_entry: gtk::Entry,
    search_count: gtk::Label,
    tabs: RefCell<Vec<Rc<TermTab>>>,
    font_pt: Rc<Cell<i32>>,
    visuals: Rc<RefCell<ThemeVisuals>>,
    css_provider: Option<gtk::CssProvider>,
    command: Option<Vec<String>>,
    initial_cwd: Option<PathBuf>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
    config_monitor: RefCell<Option<gio::FileMonitor>>,
    reload_timer: Cell<Option<glib::SourceId>>,
}

fn build_tab_scroll(tab_strip: &gtk::Box) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .min_content_width(0)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .visible(false)
        .child(tab_strip)
        .build();
    scroll.add_css_class("term-tab-scroll");
    scroll
}

fn make_win_btn(label: &str, tooltip: &str, a11y: &str) -> gtk::Button {
    let btn =
        gtk::Button::builder().label(label).has_frame(false).valign(gtk::Align::Center).tooltip_text(tooltip).build();
    btn.add_css_class("term-win-btn");
    btn.update_property(&[gtk::accessible::Property::Label(a11y)]);
    btn
}

fn build_powershell_tab_button() -> Option<gtk::Button> {
    Path::new("/usr/bin/pwsh")
        .is_file()
        .then(|| make_win_btn("PS>", "New PowerShell Tab (Ctrl+Shift+P)", "New PowerShell Tab"))
}

impl TerminalWindow {
    /// Open a frosted-glass terminal window (optionally running `command` inside `initial_cwd`).
    #[must_use]
    pub fn open(
        app: &gtk::Application,
        css_provider: Option<gtk::CssProvider>,
        command: Option<Vec<String>>,
        initial_cwd: Option<PathBuf>,
    ) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Terminal")
            .decorated(false)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("neodesk-terminal");

        // Discreet 24-26 px Kitty-style top bar (`WindowHandle` for drag/double-click maximize).
        let title_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        title_bar.add_css_class("term-titlebar");
        title_bar.set_height_request(24);

        let title_label = gtk::Label::builder()
            .label("› Terminal")
            .halign(gtk::Align::Fill)
            .xalign(0.0)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .single_line_mode(true)
            .build();
        title_label.add_css_class("term-title-label");

        let tab_strip =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(2).halign(gtk::Align::Start).build();
        tab_strip.add_css_class("term-tab-strip");
        let tab_scroll = build_tab_scroll(&tab_strip);

        let new_tab = make_win_btn("+", "New Tab (Ctrl+Shift+T)", "New Terminal Tab");
        let pwsh_tab = build_powershell_tab_button();
        let max_btn = make_win_btn("□", "Maximize", "Maximize Window");
        let close_win_btn = make_win_btn("×", "Close Window", "Close Window");
        close_win_btn.add_css_class("close");

        title_bar.append(&title_label);
        title_bar.append(&tab_scroll);
        if let Some(btn) = &pwsh_tab {
            title_bar.append(btn);
        }
        title_bar.append(&new_tab);
        title_bar.append(&max_btn);
        title_bar.append(&close_win_btn);

        let title_handle = gtk::WindowHandle::new();
        title_handle.set_child(Some(&title_bar));

        let (search_revealer, search_entry, search_count, search_prev, search_next, search_close) = build_search_bar();
        let notebook = gtk::Notebook::builder().show_tabs(false).show_border(false).hexpand(true).vexpand(true).build();

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&title_handle);
        root.append(&search_revealer);
        root.append(&notebook);
        window.set_child(Some(&root));

        let cfg = load_config();
        let visuals = Rc::new(RefCell::new(ThemeVisuals::from_config(&cfg)));

        let this = Rc::new(Self {
            window,
            title_label,
            tab_scroll,
            tab_strip,
            notebook,
            search_revealer,
            search_entry,
            search_count,
            tabs: RefCell::new(Vec::new()),
            font_pt: Rc::new(Cell::new(DEFAULT_FONT_PT)),
            visuals,
            css_provider,
            command,
            initial_cwd,
            menu_reg: RefCell::default(),
            config_monitor: RefCell::default(),
            reload_timer: Cell::new(None),
        });

        this.wire(&new_tab, pwsh_tab.as_ref(), &max_btn, &close_win_btn, &search_prev, &search_next, &search_close);
        this.wire_app_menu();
        this.watch_theme_config();
        this.add_tab_with_command(true);
        this.window.present();
        neodesk_core::memory::settle();
        this
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // connects slim titlebar, search bar, notebook, focus, and keys
    fn wire(
        self: &Rc<Self>,
        new_tab: &gtk::Button,
        pwsh_tab: Option<&gtk::Button>,
        max_btn: &gtk::Button,
        close_win_btn: &gtk::Button,
        search_prev: &gtk::Button,
        search_next: &gtk::Button,
        search_close: &gtk::Button,
    ) {
        let w = Rc::downgrade(self);
        new_tab.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.add_tab_with_command(false);
            }
        });
        if let Some(btn) = pwsh_tab {
            let w = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(this) = w.upgrade() {
                    this.add_powershell_tab();
                }
            });
        }
        let w = Rc::downgrade(self);
        max_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                if this.window.is_maximized() {
                    this.window.unmaximize();
                } else {
                    this.window.maximize();
                }
            }
        });
        let w = Rc::downgrade(self);
        close_win_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.window.close();
            }
        });

        let w = Rc::downgrade(self);
        self.search_entry.connect_changed(move |_| {
            if let Some(this) = w.upgrade() {
                this.run_search(false);
            }
        });
        let w = Rc::downgrade(self);
        self.search_entry.connect_activate(move |_| {
            if let Some(this) = w.upgrade() {
                this.step_search(1);
            }
        });
        let w = Rc::downgrade(self);
        search_prev.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.step_search(-1);
            }
        });
        let w = Rc::downgrade(self);
        search_next.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.step_search(1);
            }
        });
        let w = Rc::downgrade(self);
        search_close.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.close_search();
            }
        });

        let w = Rc::downgrade(self);
        self.notebook.connect_switch_page(move |_, _, idx| {
            if let Some(this) = w.upgrade()
                && let Ok(i) = usize::try_from(idx)
                && let Some(tab) = this.tabs.borrow().get(i).cloned()
            {
                let title = tab.screen.borrow().title.clone();
                this.set_active_title(&title);
                this.sync_tab_chrome(i);
                tab.area.grab_focus();
                if this.search_revealer.reveals_child() {
                    this.run_search(false);
                }
            }
        });

        // Window focus reporting (`CSI ? 1004 h`).
        let w = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            let Some(this) = w.upgrade() else { return };
            let active = win.is_active();
            if let Some(tab) = this.current_tab() {
                let want = tab.screen.borrow().focus_reporting;
                if want && let Some(pty) = tab.pty.borrow().as_ref() {
                    pty.write_bytes(if active { b"\x1b[I" } else { b"\x1b[O" });
                }
                tab.area.queue_draw();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(this) = w.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            if let Some(id) = keep.reload_timer.take() {
                id.remove();
            }
            keep.config_monitor.borrow_mut().take();
            for tab in keep.tabs.borrow().iter() {
                if let Some(id) = tab.sync_timer.borrow_mut().take() {
                    id.remove();
                }
                if let Some(pop) = tab.context_menu.borrow_mut().take() {
                    pop.unparent();
                }
                if let Some(pty) = tab.pty.borrow_mut().take() {
                    pty.close();
                }
            }
            keep.tabs.borrow_mut().clear();
            keep.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn watch_theme_config(self: &Rc<Self>) {
        let Ok(dirs) = paths::resolve() else { return };
        let config_dir = dirs.config_file().parent().map_or_else(|| dirs.config_home.clone(), Path::to_path_buf);
        let _ = std::fs::create_dir_all(&config_dir);
        let gdir = gio::File::for_path(&config_dir);
        let Ok(monitor) = gdir.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else {
            return;
        };
        let w = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, _| {
            let touches_config = file.basename().is_some_and(|n| n.as_os_str() == "config.toml")
                || other.is_some_and(|f| f.basename().is_some_and(|n| n.as_os_str() == "config.toml"));
            if !touches_config {
                return;
            }
            let Some(this) = w.upgrade() else { return };
            if let Some(old) = this.reload_timer.take() {
                old.remove();
            }
            let w2 = Rc::downgrade(&this);
            let id = glib::timeout_add_local_once(Duration::from_millis(CONFIG_DEBOUNCE_MS), move || {
                if let Some(this) = w2.upgrade() {
                    this.reload_timer.set(None);
                    this.reload_theme_visuals();
                }
            });
            this.reload_timer.set(Some(id));
        });
        self.config_monitor.replace(Some(monitor));
    }

    fn reload_theme_visuals(&self) {
        let cfg = load_config();
        let changed = self.visuals.borrow_mut().refresh_from_config(&cfg);
        if !changed {
            return;
        }
        if let Some(provider) = self.css_provider.as_ref() {
            provider.load_from_string(&recoloured_css(&cfg.appearance.theme));
        }
        if let Some(display) = gdk::Display::default() {
            sync_color_scheme(&display, &cfg.appearance.theme);
        }
        let pal = self.visuals.borrow().palette;
        for tab in self.tabs.borrow().iter() {
            tab.screen.borrow_mut().set_default_colors(pal.fg_rgb, pal.bg_rgb);
            tab.area.queue_draw();
        }
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            TERM_APP_ID,
            TERM_MENU_PATH,
            TERM_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.add_tab_with_command(false),
                    102 => {
                        if let Some(tab) = this.current_tab() {
                            this.close_tab(&tab.area);
                        }
                    }
                    104 => this.window.close(),
                    201 => this.copy_selection_or_visible(),
                    202 => this.paste_clipboard(false),
                    203 => this.open_search(),
                    204 => this.clear_current_scrollback(),
                    301 => this.adjust_zoom(1),
                    302 => this.adjust_zoom(-1),
                    303 => this.reset_zoom(),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn current_tab(&self) -> Option<Rc<TermTab>> {
        let idx = usize::try_from(self.notebook.current_page()?).ok()?;
        self.tabs.borrow().get(idx).cloned()
    }

    fn add_tab_with_command(self: &Rc<Self>, use_startup_command: bool) {
        let cmd = if use_startup_command { self.command.as_deref() } else { None };
        self.add_tab_with_explicit_command(cmd, use_startup_command);
    }

    fn add_powershell_tab(self: &Rc<Self>) {
        if Path::new("/usr/bin/pwsh").is_file() {
            let cmd = ["/usr/bin/pwsh".to_owned(), "-NoLogo".to_owned()];
            self.add_tab_with_explicit_command(Some(&cmd), false);
        } else {
            self.add_tab_with_command(false);
        }
    }

    #[allow(clippy::too_many_lines)] // tab widget creation + async PTY stream wiring
    fn add_tab_with_explicit_command(self: &Rc<Self>, explicit_cmd: Option<&[String]>, is_startup: bool) {
        let is_pwsh = explicit_cmd.and_then(|c| c.first()).is_some_and(|bin| {
            let name = Path::new(bin).file_name().and_then(|n| n.to_str()).unwrap_or(bin.as_str());
            matches!(name, "pwsh" | "powershell")
        });
        let initial_title = if is_pwsh { "PowerShell" } else { "Terminal" };
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Terminal)
            .build();
        area.update_property(&[gtk::accessible::Property::Label("Terminal canvas")]);

        let tab_pill = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tab_pill.add_css_class("term-tab-pill");
        let tab_label = gtk::Label::builder()
            .label(initial_title)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(22)
            .single_line_mode(true)
            .build();
        let tab_select = gtk::Button::builder().has_frame(false).child(&tab_label).build();
        tab_select.add_css_class("term-tab-pill");
        let close_btn = gtk::Button::builder().label("×").has_frame(false).valign(gtk::Align::Center).build();
        close_btn.add_css_class("term-tab-close");
        close_btn.update_property(&[gtk::accessible::Property::Label("Close Terminal Tab")]);
        tab_pill.append(&tab_select);
        tab_pill.append(&close_btn);
        self.tab_strip.append(&tab_pill);

        let pal = self.visuals.borrow().palette;
        let mut initial_screen = Screen::new(80, 24);
        initial_screen.set_default_colors(pal.fg_rgb, pal.bg_rgb);

        let tab = Rc::new(TermTab {
            area: area.clone(),
            tab_pill: tab_pill.clone(),
            tab_label: tab_label.clone(),
            screen: RefCell::new(initial_screen),
            pty: RefCell::new(None),
            cell_size: Cell::new((8.5, 17.0)),
            cell_font_pt: Cell::new(0),
            backdrop_cache: RefCell::new(None),
            frame_cache: RefCell::new(None),
            draw_pending: Cell::new(false),
            last_title: RefCell::new(initial_title.to_owned()),
            selection: Cell::new(None),
            dragging: Cell::new(false),
            drag_moved: Cell::new(false),
            pending_ctrl_url: RefCell::new(None),
            search_hits: RefCell::new(Vec::new()),
            search_idx: Cell::new(0),
            last_mouse_cell: Cell::new((0, 0)),
            mouse_button_down: Cell::new(None),
            scroll_accum: Cell::new(0.0),
            last_scroll_us: Cell::new(0),
            sync_timer: RefCell::new(None),
            replay_quiesce_timer: RefCell::new(None),
            replay_max_timer: RefCell::new(None),
            replay_max_is_full: Cell::new(false),
            pty_resize_timer: RefCell::new(None),
            last_pty_resize_us: Cell::new(0),
            pending_pty_size: Cell::new((80, 24, 0, 0)),
            context_menu: RefCell::new(None),
        });

        let visuals = Rc::clone(&self.visuals);
        let font_pt_ref = Rc::clone(&self.font_pt);
        let tab_draw = Rc::downgrade(&tab);
        area.set_draw_func(move |area, cr, width, height| {
            if let Some(tab_draw) = tab_draw.upgrade() {
                draw_terminal(area, cr, width, height, &tab_draw, &visuals.borrow(), font_pt_ref.get());
            }
        });

        let tab_resize = Rc::downgrade(&tab);
        let font_pt_resize = Rc::clone(&self.font_pt);
        area.connect_resize(move |area, w, h| {
            if let Some(tab_resize) = tab_resize.upgrade() {
                sync_tab_metrics(area, &tab_resize, font_pt_resize.get());
                resize_tab_grid(&tab_resize, w, h);
            }
        });

        self.wire_tab_pointer(&tab);
        wire_tab_drop_target(&tab);

        let w = Rc::downgrade(self);
        let area_select = area.clone();
        tab_select.connect_clicked(move |_| {
            if let Some(this) = w.upgrade()
                && let Some(pos) = this.tabs.borrow().iter().position(|t| t.area == area_select)
                && let Ok(page) = u32::try_from(pos)
            {
                this.notebook.set_current_page(Some(page));
            }
        });

        let w = Rc::downgrade(self);
        let area_ref = area.clone();
        close_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.close_tab(&area_ref);
            }
        });

        let inherited_cwd = if is_startup {
            self.initial_cwd.clone()
        } else {
            self.current_tab()
                .and_then(|t| t.pty.borrow().as_ref().and_then(PtySession::current_cwd))
                .or_else(|| self.initial_cwd.clone())
        };
        match PtySession::spawn(80, 24, explicit_cmd, inherited_cwd.as_deref()) {
            Ok((pty, mut rx)) => {
                tab.pty.replace(Some(pty));
                let tab_rx = Rc::downgrade(&tab);
                let win_rx = Rc::downgrade(self);
                glib::MainContext::default().spawn_local(async move {
                    while let Some(chunk) = rx.next().await {
                        let Some(tab) = tab_rx.upgrade() else { break };
                        let (replies, title, sync_active, replay_kind, transient_recovered, hit_budget) = {
                            let mut scr = tab.screen.borrow_mut();
                            let mut drained = chunk.len();
                            scr.feed(&chunk);
                            // Drain queued PTY chunks in one bounded batch so multi-chunk TUI frames paint
                            // atomically while massive scroll floods still yield cleanly to GTK's VSync clock.
                            // During an active replay freeze (`H254`), raise the budget to 2 MiB so 500 KiB+
                            // TUI history replays finish cleanly in a single pass with zero mid-stream pauses.
                            let mut hit_budget = false;
                            loop {
                                let budget = if scr.replay_freeze_active() {
                                    REPLAY_PTY_DRAIN_BYTES
                                } else {
                                    MAX_PTY_DRAIN_BYTES
                                };
                                if drained >= budget {
                                    hit_budget = true;
                                    break;
                                }
                                let Ok(more) = rx.try_recv() else { break };
                                drained += more.len();
                                scr.feed(&more);
                            }
                            if !scr.sync_output {
                                scr.check_post_sigwinch_collapse();
                            }
                            (
                                scr.take_replies(),
                                scr.title.clone(),
                                scr.sync_output,
                                scr.replay_freeze_kind(),
                                scr.replay_transient_recovered(),
                                hit_budget,
                            )
                        };
                        if !replies.is_empty()
                            && let Some(pty) = tab.pty.borrow().as_ref()
                        {
                            for reply in replies {
                                pty.write_bytes(&reply);
                            }
                        }
                        // Only mutate GTK titlebar labels when the title actually changed (avoids titlebar
                        // relayout churn on every PTY chunk during fast rolling output).
                        let title_changed = {
                            let mut last = tab.last_title.borrow_mut();
                            if *last == title {
                                false
                            } else {
                                last.clone_from(&title);
                                true
                            }
                        };
                        if title_changed {
                            tab.tab_label.set_text(&title);
                            if let Some(this) = win_rx.upgrade()
                                && this.current_tab().is_some_and(|cur| Rc::ptr_eq(&cur, &tab))
                            {
                                this.set_active_title(&title);
                            }
                        }
                        if sync_active {
                            if tab.sync_timer.borrow().is_none() {
                                let t_weak = Rc::downgrade(&tab);
                                let id = glib::timeout_add_local_once(
                                    Duration::from_millis(SYNC_OUTPUT_FALLBACK_MS),
                                    move || {
                                        if let Some(t) = t_weak.upgrade() {
                                            t.sync_timer.borrow_mut().take();
                                            {
                                                let mut scr = t.screen.borrow_mut();
                                                scr.abort_sync_output();
                                                scr.finish_replay_freeze();
                                            }
                                            cancel_replay_freeze_timers(&t);
                                            t.area.queue_draw();
                                        }
                                    },
                                );
                                tab.sync_timer.replace(Some(id));
                            }
                        } else {
                            if let Some(id) = tab.sync_timer.borrow_mut().take() {
                                id.remove();
                            }
                            if let Some(kind) = replay_kind {
                                update_replay_freeze_timers(&tab, kind, transient_recovered);
                            } else {
                                cancel_replay_freeze_timers(&tab);
                                schedule_tab_redraw(&tab);
                            }
                        }
                        if hit_budget {
                            glib::timeout_future(Duration::from_millis(1)).await;
                        }
                    }
                    // Shell exited cleanly: close the tab.
                    if let (Some(this), Some(tab)) = (win_rx.upgrade(), tab_rx.upgrade()) {
                        this.close_tab(&tab.area);
                    }
                });
            }
            Err(err) => {
                tab.screen.borrow_mut().feed(format!("Failed to start shell: {err}\r\n").as_bytes());
            }
        }

        let page_num = self.notebook.append_page(&area, None::<&gtk::Widget>);
        self.tabs.borrow_mut().push(Rc::clone(&tab));
        self.notebook.set_current_page(Some(page_num));
        if let Ok(idx) = usize::try_from(page_num) {
            self.sync_tab_chrome(idx);
        }
        area.grab_focus();
    }

    fn set_active_title(&self, title: &str) {
        self.window.set_title(Some(title));
        self.title_label.set_text(&format!("› {title}"));
    }

    fn sync_tab_chrome(&self, active_idx: usize) {
        let tabs = self.tabs.borrow();
        let multi = tabs.len() > 1;
        self.title_label.set_visible(!multi);
        self.tab_scroll.set_visible(multi);
        for (i, tab) in tabs.iter().enumerate() {
            if i == active_idx {
                tab.tab_pill.add_css_class("active-tab");
            } else {
                tab.tab_pill.remove_css_class("active-tab");
            }
        }
    }

    #[allow(clippy::too_many_lines)] // click, drag selection, motion, SGR mouse, and scroll controllers
    fn wire_tab_pointer(self: &Rc<Self>, tab: &Rc<TermTab>) {
        // Click gesture (all mouse buttons: 1=left, 2=middle, 3=right).
        let click = gtk::GestureClick::builder().button(0).build();
        let tab_p = Rc::downgrade(tab);
        let win_p = Rc::downgrade(self);
        click.connect_pressed(move |g, n_press, x, y| {
            let Some(tab_p) = tab_p.upgrade() else { return };
            let was_focused = tab_p.area.has_focus();
            tab_p.area.grab_focus();
            tab_p.pending_ctrl_url.borrow_mut().take();
            let button = g.current_button();
            let mods = g.current_event_state();
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
            let (row, col) = pixel_to_cell(&tab_p, x, y);
            tab_p.last_mouse_cell.set((row, col));

            let (mouse_mode, mouse_sgr, virt_row, cols) = {
                let scr = tab_p.screen.borrow();
                (scr.mouse_mode, scr.mouse_sgr, scr.viewport_to_virtual_row(row), scr.cols())
            };

            if mouse_mode != MouseMode::None && !shift && matches!(button, 1..=3) {
                let btn_code = u8::try_from(button - 1).unwrap_or(0);
                tab_p.mouse_button_down.set(Some(btn_code));
                if let Some(pty) = tab_p.pty.borrow().as_ref() {
                    let bytes = encode_mouse_event(btn_code, col, row, mods, true, mouse_sgr);
                    pty.write_bytes(&bytes);
                }
                return;
            }

            match button {
                1 => {
                    // Only arm URL open on an intentional, already-focused Ctrl+Click (never Ctrl+Shift+Click,
                    // never when clicking to focus the window before pasting, and execute on clean release).
                    if was_focused
                        && ctrl
                        && !shift
                        && !alt
                        && n_press == 1
                        && let Some(url) = tab_p.screen.borrow().url_at(virt_row, col)
                    {
                        tab_p.pending_ctrl_url.replace(Some(url));
                        return;
                    }
                    let pos = GridPos { row: virt_row, col };
                    if n_press == 1 {
                        tab_p.selection.set(Some((pos, pos)));
                        tab_p.dragging.set(true);
                        tab_p.drag_moved.set(false);
                    } else if n_press == 2 {
                        let bounds = tab_p.screen.borrow().word_bounds_at(virt_row, col);
                        tab_p.selection.set(Some(bounds));
                        tab_p.dragging.set(false);
                        tab_p.drag_moved.set(true);
                        copy_to_primary(&tab_p);
                    } else {
                        let start = GridPos { row: virt_row, col: 0 };
                        let end = GridPos { row: virt_row, col: cols.saturating_sub(1) };
                        tab_p.selection.set(Some((start, end)));
                        tab_p.dragging.set(false);
                        tab_p.drag_moved.set(true);
                        copy_to_primary(&tab_p);
                    }
                    tab_p.area.queue_draw();
                }
                2 => {
                    if let Some(this) = win_p.upgrade() {
                        this.paste_clipboard(true);
                    }
                }
                3 => {
                    if let Some(this) = win_p.upgrade() {
                        this.show_context_menu(&tab_p, x, y);
                    }
                }
                _ => {}
            }
        });

        let tab_r = Rc::downgrade(tab);
        click.connect_released(move |g, _, x, y| {
            let Some(tab_r) = tab_r.upgrade() else { return };
            let button = g.current_button();
            let mods = g.current_event_state();
            let (row, col) = pixel_to_cell(&tab_r, x, y);
            if let Some(btn_code) = tab_r.mouse_button_down.take() {
                let (mouse_mode, mouse_sgr) = {
                    let scr = tab_r.screen.borrow();
                    (scr.mouse_mode, scr.mouse_sgr)
                };
                if mouse_mode != MouseMode::None
                    && let Some(pty) = tab_r.pty.borrow().as_ref()
                {
                    let bytes = encode_mouse_event(btn_code, col, row, mods, false, mouse_sgr);
                    pty.write_bytes(&bytes);
                }
                return;
            }
            if button == 1
                && let Some(url) = tab_r.pending_ctrl_url.borrow_mut().take()
            {
                if mods.contains(gdk::ModifierType::CONTROL_MASK)
                    && !mods.contains(gdk::ModifierType::SHIFT_MASK)
                    && !tab_r.drag_moved.get()
                    && let Err(err) = neodesk_core::launching::open_target_or_fallback(&url, || {
                        gio::AppInfo::launch_default_for_uri(&url, gio::AppLaunchContext::NONE)
                            .map_err(|e| std::io::Error::other(e.to_string()))
                    })
                {
                    neodesk_core::launching::tell_not_opened_in_background(err);
                }
                return;
            }
            if button == 1 && tab_r.dragging.replace(false) {
                if tab_r.drag_moved.get() {
                    copy_to_primary(&tab_r);
                } else {
                    tab_r.selection.set(None);
                    tab_r.area.queue_draw();
                }
            }
        });
        tab.area.add_controller(click);

        // Motion controller (drag selection + SGR mouse motion reporting).
        let motion = gtk::EventControllerMotion::new();
        let tab_m = Rc::downgrade(tab);
        motion.connect_motion(move |ctrl, x, y| {
            let Some(tab_m) = tab_m.upgrade() else { return };
            let (row, col) = pixel_to_cell(&tab_m, x, y);
            let prev = tab_m.last_mouse_cell.replace((row, col));
            if tab_m.dragging.get() {
                if let Some((start, _)) = tab_m.selection.get() {
                    let virt_row = tab_m.screen.borrow().viewport_to_virtual_row(row);
                    let end = GridPos { row: virt_row, col };
                    if end != start {
                        tab_m.drag_moved.set(true);
                    }
                    tab_m.selection.set(Some((start, end)));
                    tab_m.area.queue_draw();
                }
                return;
            }
            if prev == (row, col) {
                return;
            }
            let (mouse_mode, mouse_sgr) = {
                let scr = tab_m.screen.borrow();
                (scr.mouse_mode, scr.mouse_sgr)
            };
            let mods = ctrl.current_event_state();
            let send_btn = match (mouse_mode, tab_m.mouse_button_down.get()) {
                (MouseMode::Button | MouseMode::Any, Some(btn)) => Some(32 + btn),
                (MouseMode::Any, None) => Some(35),
                _ => None,
            };
            if let Some(code) = send_btn
                && !mods.contains(gdk::ModifierType::SHIFT_MASK)
                && let Some(pty) = tab_m.pty.borrow().as_ref()
            {
                let bytes = encode_mouse_event(code, col, row, mods, true, mouse_sgr);
                pty.write_bytes(&bytes);
            }
        });
        tab.area.add_controller(motion);

        // Scroll controller (SGR wheel forwarding, alt-screen wheel-to-arrows, or scrollback) with
        // fractional sub-frame accumulation so 120 Hz smooth scrolling (`H235`/`H243`) never multiplies
        // one mouse wheel detent into 18× jumps.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let tab_s = Rc::downgrade(tab);
        scroll.connect_scroll(move |ctrl, _, dy| {
            let Some(tab_s) = tab_s.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if dy == 0.0 {
                return glib::Propagation::Stop;
            }
            let now_us = glib::monotonic_time();
            let prev_us = tab_s.last_scroll_us.replace(now_us);
            let mut accum = tab_s.scroll_accum.get();
            if now_us.saturating_sub(prev_us) > 250_000 || (accum != 0.0 && accum.signum() != dy.signum()) {
                accum = 0.0;
            }
            let mods = ctrl.current_event_state();
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let (mouse_mode, mouse_sgr, alt_screen, app_cursor) = {
                let scr = tab_s.screen.borrow();
                (scr.mouse_mode, scr.mouse_sgr, scr.in_alt_screen(), scr.app_cursor_keys)
            };
            if mouse_mode != MouseMode::None && !shift {
                accum += dy;
                let whole = accum.trunc();
                #[allow(clippy::cast_possible_truncation)]
                let notches = whole as isize;
                accum -= whole;
                tab_s.scroll_accum.set(accum);
                if notches != 0
                    && let Some(pty) = tab_s.pty.borrow().as_ref()
                {
                    let (row, col) = tab_s.last_mouse_cell.get();
                    let btn = if notches < 0 { 64 } else { 65 };
                    for _ in 0..notches.unsigned_abs().min(8) {
                        let bytes = encode_mouse_event(btn, col, row, mods, true, mouse_sgr);
                        pty.write_bytes(&bytes);
                    }
                }
                return glib::Propagation::Stop;
            }
            if alt_screen {
                accum += dy * 3.0;
                let whole = accum.trunc();
                #[allow(clippy::cast_possible_truncation)]
                let steps = whole as isize;
                accum -= whole;
                tab_s.scroll_accum.set(accum);
                if steps != 0
                    && let Some(pty) = tab_s.pty.borrow().as_ref()
                {
                    let seq: &[u8] = match (steps < 0, app_cursor) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    for _ in 0..steps.unsigned_abs().min(12) {
                        pty.write_bytes(seq);
                    }
                }
                return glib::Propagation::Stop;
            }
            accum += dy * 3.0;
            let whole = accum.trunc();
            #[allow(clippy::cast_possible_truncation)]
            let steps = whole as isize;
            accum -= whole;
            tab_s.scroll_accum.set(accum);
            if steps != 0 {
                // Positive `dy` scrolls down toward live bottom (-steps); negative `dy` scrolls up into history (+steps).
                tab_s.screen.borrow_mut().scroll_by(-steps);
                tab_s.area.queue_draw();
            }
            glib::Propagation::Stop
        });
        tab.area.add_controller(scroll);
    }

    fn show_context_menu(self: &Rc<Self>, tab: &Rc<TermTab>, x: f64, y: f64) {
        if let Some(old) = tab.context_menu.borrow_mut().take() {
            old.popdown();
            old.unparent();
        }
        let pop = gtk::Popover::new();
        pop.add_css_class("term-context-menu");
        pop.set_has_arrow(false);
        pop.set_parent(&tab.area);
        #[allow(clippy::cast_possible_truncation)] // GTK widget pointer coordinates fit cleanly in i32
        let rect = gdk::Rectangle::new(x.round() as i32, y.round() as i32, 1, 1);
        pop.set_pointing_to(Some(&rect));

        let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let items: &[(&str, u32)] = &[
            ("Copy", 1),
            ("Paste", 2),
            ("Select All", 3),
            ("Find…", 4),
            ("Clear Scrollback", 5),
            ("New Tab", 6),
            ("Close Tab", 7),
        ];
        for &(label, action) in items {
            let btn = gtk::Button::with_label(label);
            btn.set_halign(gtk::Align::Fill);
            let w = Rc::downgrade(self);
            let t = Rc::downgrade(tab);
            let pop_w = pop.downgrade();
            btn.connect_clicked(move |_| {
                if let Some(p) = pop_w.upgrade() {
                    p.popdown();
                }
                let Some(this) = w.upgrade() else { return };
                match action {
                    1 => this.copy_selection_or_visible(),
                    2 => this.paste_clipboard(false),
                    3 => {
                        if let Some(tab) = t.upgrade() {
                            let (total, cols) = {
                                let scr = tab.screen.borrow();
                                (scr.total_lines(), scr.cols())
                            };
                            if total > 0 && cols > 0 {
                                tab.selection
                                    .set(Some((GridPos { row: 0, col: 0 }, GridPos { row: total - 1, col: cols - 1 })));
                                tab.area.queue_draw();
                            }
                        }
                    }
                    4 => this.open_search(),
                    5 => this.clear_current_scrollback(),
                    6 => this.add_tab_with_command(false),
                    7 => {
                        if let Some(tab) = t.upgrade() {
                            this.close_tab(&tab.area);
                        }
                    }
                    _ => {}
                }
            });
            menu_box.append(&btn);
        }
        pop.set_child(Some(&menu_box));
        pop.popup();
        tab.context_menu.replace(Some(pop));
    }

    fn close_tab(&self, area: &gtk::DrawingArea) {
        let pos = self.tabs.borrow().iter().position(|t| &t.area == area);
        if let Some(pos) = pos {
            let removed = self.tabs.borrow_mut().remove(pos);
            if let Some(id) = removed.sync_timer.borrow_mut().take() {
                id.remove();
            }
            cancel_replay_freeze_timers(&removed);
            if let Some(id) = removed.pty_resize_timer.borrow_mut().take() {
                id.remove();
            }
            if let Some(pop) = removed.context_menu.borrow_mut().take() {
                pop.unparent();
            }
            if let Some(pty) = removed.pty.borrow_mut().take() {
                pty.close();
            }
            self.tab_strip.remove(&removed.tab_pill);
            if let Ok(idx) = u32::try_from(pos) {
                self.notebook.remove_page(Some(idx));
            }
            let cur = self.notebook.current_page().and_then(|p| usize::try_from(p).ok()).unwrap_or(0);
            self.sync_tab_chrome(cur);
            neodesk_core::memory::settle();
        }
        if self.tabs.borrow().is_empty() {
            self.window.close();
        }
    }

    fn open_search(&self) {
        self.search_revealer.set_reveal_child(true);
        self.search_entry.grab_focus();
        self.search_entry.select_region(0, -1);
        self.run_search(false);
    }

    fn close_search(&self) {
        self.search_revealer.set_reveal_child(false);
        self.search_count.set_text("");
        for tab in self.tabs.borrow().iter() {
            tab.search_hits.borrow_mut().clear();
            tab.search_idx.set(0);
            tab.area.queue_draw();
        }
        if let Some(tab) = self.current_tab() {
            tab.area.grab_focus();
        }
    }

    fn run_search(&self, jump_to_last: bool) {
        let Some(tab) = self.current_tab() else { return };
        let query = self.search_entry.text();
        let hits = tab.screen.borrow().search(query.as_str());
        let count = hits.len();
        let idx = if count == 0 {
            0
        } else if jump_to_last {
            count - 1
        } else {
            count.saturating_sub(1)
        };
        tab.search_idx.set(idx);
        if let Some(hit) = hits.get(idx).copied() {
            tab.screen.borrow_mut().scroll_to_virtual_row(hit.row);
        }
        *tab.search_hits.borrow_mut() = hits;
        if query.is_empty() {
            self.search_count.set_text("");
        } else if count == 0 {
            self.search_count.set_text("0 / 0");
        } else {
            self.search_count.set_text(&format!("{} / {count}", idx + 1));
        }
        tab.area.queue_draw();
    }

    fn step_search(&self, delta: isize) {
        let Some(tab) = self.current_tab() else { return };
        let count = tab.search_hits.borrow().len();
        if count == 0 {
            self.run_search(true);
            return;
        }
        let cur = tab.search_idx.get();
        let next = if delta >= 0 {
            (cur + usize::try_from(delta).unwrap_or(1)) % count
        } else {
            let step = usize::try_from(-delta).unwrap_or(1) % count;
            (cur + count - step) % count
        };
        tab.search_idx.set(next);
        if let Some(hit) = tab.search_hits.borrow().get(next).copied() {
            tab.screen.borrow_mut().scroll_to_virtual_row(hit.row);
        }
        self.search_count.set_text(&format!("{} / {count}", next + 1));
        tab.area.queue_draw();
    }

    fn clear_current_scrollback(&self) {
        if let Some(tab) = self.current_tab() {
            tab.screen.borrow_mut().clear_scrollback();
            tab.selection.set(None);
            tab.area.queue_draw();
        }
    }

    fn adjust_zoom(&self, delta: i32) {
        let next = (self.font_pt.get() + delta).clamp(MIN_FONT_PT, MAX_FONT_PT);
        self.font_pt.set(next);
        self.refresh_all_metrics();
        self.redraw_all();
    }

    fn reset_zoom(&self) {
        self.font_pt.set(DEFAULT_FONT_PT);
        self.refresh_all_metrics();
        self.redraw_all();
    }

    fn refresh_all_metrics(&self) {
        let pt = self.font_pt.get();
        for tab in self.tabs.borrow().iter() {
            sync_tab_metrics(&tab.area, tab, pt);
            resize_tab_grid(tab, tab.area.width(), tab.area.height());
        }
    }

    fn switch_tab_relative(&self, delta: isize) {
        let count = self.tabs.borrow().len();
        if count <= 1 {
            return;
        }
        let cur = self.notebook.current_page().and_then(|p| usize::try_from(p).ok()).unwrap_or(0);
        let next = if delta >= 0 { (cur + 1) % count } else { (cur + count - 1) % count };
        if let Ok(page) = u32::try_from(next) {
            self.notebook.set_current_page(Some(page));
        }
    }

    #[allow(clippy::too_many_lines)] // unified terminal shortcut & key dispatcher
    fn on_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let alt = mods.contains(gdk::ModifierType::ALT_MASK);
        let super_key = mods.contains(gdk::ModifierType::SUPER_MASK) || mods.contains(gdk::ModifierType::META_MASK);

        // When the inline search entry has focus, let it handle typing/editing cleanly.
        if self.search_revealer.reveals_child() && self.search_entry.has_focus() {
            if key == gdk::Key::Escape {
                self.close_search();
                return true;
            }
            if shift && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                self.step_search(-1);
                return true;
            }
            if ctrl && shift && matches!(key, gdk::Key::F | gdk::Key::f) {
                self.search_entry.select_region(0, -1);
                return true;
            }
            return false;
        }

        if super_key && !ctrl && !alt && !shift && matches!(key, gdk::Key::V | gdk::Key::v) {
            self.paste_clipboard(false);
            return true;
        }
        if ctrl && shift {
            match key {
                gdk::Key::T | gdk::Key::t => {
                    self.add_tab_with_command(false);
                    return true;
                }
                gdk::Key::P | gdk::Key::p if Path::new("/usr/bin/pwsh").is_file() => {
                    self.add_powershell_tab();
                    return true;
                }
                gdk::Key::W | gdk::Key::w => {
                    if let Some(tab) = self.current_tab() {
                        self.close_tab(&tab.area);
                    }
                    return true;
                }
                gdk::Key::C | gdk::Key::c => {
                    self.copy_selection_or_visible();
                    return true;
                }
                gdk::Key::V | gdk::Key::v => {
                    self.paste_clipboard(false);
                    return true;
                }
                gdk::Key::F | gdk::Key::f => {
                    self.open_search();
                    return true;
                }
                gdk::Key::K | gdk::Key::k => {
                    self.clear_current_scrollback();
                    return true;
                }
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                    self.switch_tab_relative(-1);
                    return true;
                }
                _ => {}
            }
        }
        if ctrl && !shift && !alt {
            match key {
                gdk::Key::Tab | gdk::Key::Page_Down => {
                    self.switch_tab_relative(1);
                    return true;
                }
                gdk::Key::Page_Up => {
                    self.switch_tab_relative(-1);
                    return true;
                }
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                    self.adjust_zoom(1);
                    return true;
                }
                gdk::Key::minus | gdk::Key::KP_Subtract => {
                    self.adjust_zoom(-1);
                    return true;
                }
                gdk::Key::_0 | gdk::Key::KP_0 => {
                    self.reset_zoom();
                    return true;
                }
                _ => {}
            }
        }
        if ctrl && shift && matches!(key, gdk::Key::plus | gdk::Key::equal) {
            self.adjust_zoom(1);
            return true;
        }
        if alt
            && !ctrl
            && !shift
            && let Some(idx) = alt_digit_index(key)
            && idx < self.tabs.borrow().len()
            && let Ok(page) = u32::try_from(idx)
        {
            self.notebook.set_current_page(Some(page));
            return true;
        }
        if shift && !ctrl && !alt {
            match key {
                gdk::Key::Insert => {
                    self.paste_clipboard(false);
                    return true;
                }
                gdk::Key::Page_Up => {
                    if let Some(tab) = self.current_tab() {
                        let half = isize::try_from(tab.screen.borrow().rows() / 2).unwrap_or(12).max(1);
                        tab.screen.borrow_mut().scroll_by(half);
                        tab.area.queue_draw();
                    }
                    return true;
                }
                gdk::Key::Page_Down => {
                    if let Some(tab) = self.current_tab() {
                        let half = isize::try_from(tab.screen.borrow().rows() / 2).unwrap_or(12).max(1);
                        tab.screen.borrow_mut().scroll_by(-half);
                        tab.area.queue_draw();
                    }
                    return true;
                }
                gdk::Key::Home => {
                    if let Some(tab) = self.current_tab() {
                        let max_sb = tab.screen.borrow().scrollback_len();
                        tab.screen.borrow_mut().scroll_offset = max_sb;
                        tab.area.queue_draw();
                    }
                    return true;
                }
                gdk::Key::End => {
                    if let Some(tab) = self.current_tab() {
                        tab.screen.borrow_mut().scroll_offset = 0;
                        tab.area.queue_draw();
                    }
                    return true;
                }
                _ => {}
            }
        }

        if is_modifier_key(key) {
            return false;
        }
        let Some(tab) = self.current_tab() else { return false };
        let app_cursor = tab.screen.borrow().app_cursor_keys;
        if let Some(bytes) = encode_key(key, mods, app_cursor) {
            let mut needs_redraw = tab.selection.take().is_some();
            let had_freeze = {
                let mut scr = tab.screen.borrow_mut();
                let froze = scr.replay_freeze_active();
                if froze {
                    scr.finish_replay_freeze();
                }
                if scr.scroll_offset != 0 {
                    scr.scroll_offset = 0;
                    needs_redraw = true;
                }
                froze
            };
            if had_freeze {
                cancel_replay_freeze_timers(&tab);
                needs_redraw = true;
            }
            if let Some(pty) = tab.pty.borrow().as_ref() {
                pty.write_bytes(&bytes);
            }
            if needs_redraw {
                tab.area.queue_draw();
            }
            return true;
        }
        false
    }

    fn redraw_all(&self) {
        for tab in self.tabs.borrow().iter() {
            tab.area.queue_draw();
        }
    }

    fn copy_selection_or_visible(&self) {
        let Some(tab) = self.current_tab() else { return };
        let text = {
            let scr = tab.screen.borrow();
            if let Some((a, b)) = tab.selection.get() { scr.selected_text(a, b) } else { scr.visible_text() }
        };
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&text);
        }
    }

    fn paste_clipboard(self: &Rc<Self>, prefer_primary: bool) {
        let Some(display) = gdk::Display::default() else { return };
        let clipboard = if prefer_primary { display.primary_clipboard() } else { display.clipboard() };
        let w = Rc::downgrade(self);
        clipboard.read_text_async(gio::Cancellable::NONE, move |res| {
            let text = match res {
                Ok(Some(t)) if !t.is_empty() => t,
                _ if prefer_primary => {
                    if let Some(this) = w.upgrade() {
                        this.paste_clipboard(false);
                    }
                    return;
                }
                _ => return,
            };
            let Some(this) = w.upgrade() else { return };
            let Some(tab) = this.current_tab() else { return };
            let bracketed = tab.screen.borrow().bracketed_paste;
            {
                let mut scr = tab.screen.borrow_mut();
                if scr.replay_freeze_active() {
                    scr.finish_replay_freeze();
                }
                scr.scroll_offset = 0;
            }
            cancel_replay_freeze_timers(&tab);
            tab.selection.set(None);
            if let Some(pty) = tab.pty.borrow().as_ref() {
                let payload = format_paste_payload(&text, bracketed);
                pty.write_bytes(&payload);
            }
            tab.area.queue_draw();
        });
    }
}

/// Format pasted text as one atomic byte buffer in linear `O(n)` time, stripping bracketed-paste
/// markers and all remaining ESC (`\x1b`) / C1 control characters (`\u{80}`..=`\u{9f}`) when bracketed
/// paste is enabled so crafted payloads (including nested `\x1b[20\x1b[201~1~` sequences) can never
/// terminate bracketed paste early or stall on large clipboards (`H8`).
fn format_paste_payload(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed {
        return normalized.into_bytes();
    }
    let mut clean = normalized.replace("\x1b[200~", "").replace("\x1b[201~", "");
    clean.retain(|c| c != '\x1b' && !('\u{0080}'..='\u{009f}').contains(&c));
    let mut out = Vec::with_capacity(clean.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(clean.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

fn build_search_bar() -> (gtk::Revealer, gtk::Entry, gtk::Label, gtk::Button, gtk::Button, gtk::Button) {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bar.add_css_class("term-search-bar");
    let entry = gtk::Entry::builder().placeholder_text("Find in scrollback…").hexpand(true).width_chars(6).build();
    entry.update_property(&[gtk::accessible::Property::Label("Search terminal output")]);
    let count = gtk::Label::new(None);
    count.add_css_class("term-search-count");
    let prev = gtk::Button::builder().icon_name("go-up-symbolic").tooltip_text("Previous Match (Shift+Enter)").build();
    let next = gtk::Button::builder().icon_name("go-down-symbolic").tooltip_text("Next Match (Enter)").build();
    let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close Search (Esc)").build();
    bar.append(&entry);
    bar.append(&count);
    bar.append(&prev);
    bar.append(&next);
    bar.append(&close);

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(120)
        .reveal_child(false)
        .child(&bar)
        .build();
    (revealer, entry, count, prev, next, close)
}

fn wire_tab_drop_target(tab: &Rc<TermTab>) {
    let drop_files = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let tab_d = Rc::downgrade(tab);
    drop_files.connect_drop(move |_, value, _, _| {
        let Some(tab_d) = tab_d.upgrade() else {
            return false;
        };
        let Ok(list) = value.get::<gdk::FileList>() else {
            return false;
        };
        let quoted: Vec<String> =
            list.files().into_iter().filter_map(|f| f.path()).map(|p| shell_quote_path(&p.to_string_lossy())).collect();
        if quoted.is_empty() {
            return false;
        }
        let payload = format!("{} ", quoted.join(" "));
        if let Some(pty) = tab_d.pty.borrow().as_ref() {
            pty.write_bytes(payload.as_bytes());
            return true;
        }
        false
    });
    tab.area.add_controller(drop_files);

    // Also accept dragged URLs / plain text directly into the terminal prompt as atomic bracketed paste.
    let drop_text = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
    let tab_t = Rc::downgrade(tab);
    drop_text.connect_drop(move |_, value, _, _| {
        let Some(tab_t) = tab_t.upgrade() else {
            return false;
        };
        let Ok(text) = value.get::<String>() else {
            return false;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let bracketed = tab_t.screen.borrow().bracketed_paste;
        if let Some(pty) = tab_t.pty.borrow().as_ref() {
            pty.write_bytes(&format_paste_payload(trimmed, bracketed));
            return true;
        }
        false
    });
    tab.area.add_controller(drop_text);
}

fn copy_to_primary(tab: &TermTab) {
    if let Some((a, b)) = tab.selection.get() {
        let text = tab.screen.borrow().selected_text(a, b);
        if !text.is_empty()
            && let Some(display) = gdk::Display::default()
        {
            display.primary_clipboard().set_text(&text);
        }
    }
}

fn shell_quote_path(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

const fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Caps_Lock
            | gdk::Key::Num_Lock
            | gdk::Key::ISO_Level3_Shift
    )
}

const fn alt_digit_index(key: gdk::Key) -> Option<usize> {
    match key {
        gdk::Key::_1 => Some(0),
        gdk::Key::_2 => Some(1),
        gdk::Key::_3 => Some(2),
        gdk::Key::_4 => Some(3),
        gdk::Key::_5 => Some(4),
        gdk::Key::_6 => Some(5),
        gdk::Key::_7 => Some(6),
        gdk::Key::_8 => Some(7),
        gdk::Key::_9 => Some(8),
        _ => None,
    }
}

fn xterm_mod_code(mods: gdk::ModifierType) -> u8 {
    let mut m = 1_u8;
    if mods.contains(gdk::ModifierType::SHIFT_MASK) {
        m += 1;
    }
    if mods.contains(gdk::ModifierType::ALT_MASK) {
        m += 2;
    }
    if mods.contains(gdk::ModifierType::CONTROL_MASK) {
        m += 4;
    }
    m
}

fn encode_csi_cursor(letter: char, mods: gdk::ModifierType, app_cursor: bool) -> Vec<u8> {
    let m = xterm_mod_code(mods);
    if m > 1 {
        format!("\x1b[1;{m}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

fn encode_tilde_key(code: u8, mods: gdk::ModifierType) -> Vec<u8> {
    let m = xterm_mod_code(mods);
    if m > 1 { format!("\x1b[{code};{m}~").into_bytes() } else { format!("\x1b[{code}~").into_bytes() }
}

fn encode_ss3_fn(letter: char, mods: gdk::ModifierType) -> Vec<u8> {
    let m = xterm_mod_code(mods);
    if m > 1 { format!("\x1b[1;{m}{letter}").into_bytes() } else { format!("\x1bO{letter}").into_bytes() }
}

fn encode_key(key: gdk::Key, mods: gdk::ModifierType, app_cursor: bool) -> Option<Vec<u8>> {
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = mods.contains(gdk::ModifierType::ALT_MASK);
    match key {
        gdk::Key::Return | gdk::Key::KP_Enter => {
            return Some(if alt { b"\x1b\r".to_vec() } else { b"\r".to_vec() });
        }
        gdk::Key::BackSpace => {
            return Some(match (ctrl, alt) {
                (true, _) => b"\x17".to_vec(),
                (false, true) => b"\x1b\x7f".to_vec(),
                (false, false) => b"\x7f".to_vec(),
            });
        }
        gdk::Key::Tab => return Some(if alt { b"\x1b\t".to_vec() } else { b"\t".to_vec() }),
        gdk::Key::ISO_Left_Tab => return Some(b"\x1b[Z".to_vec()),
        gdk::Key::Escape => return Some(b"\x1b".to_vec()),
        gdk::Key::Up => return Some(encode_csi_cursor('A', mods, app_cursor)),
        gdk::Key::Down => return Some(encode_csi_cursor('B', mods, app_cursor)),
        gdk::Key::Right => return Some(encode_csi_cursor('C', mods, app_cursor)),
        gdk::Key::Left => return Some(encode_csi_cursor('D', mods, app_cursor)),
        gdk::Key::Home => return Some(encode_csi_cursor('H', mods, app_cursor)),
        gdk::Key::End => return Some(encode_csi_cursor('F', mods, app_cursor)),
        gdk::Key::Insert => return Some(encode_tilde_key(2, mods)),
        gdk::Key::Delete => return Some(encode_tilde_key(3, mods)),
        gdk::Key::Page_Up => return Some(encode_tilde_key(5, mods)),
        gdk::Key::Page_Down => return Some(encode_tilde_key(6, mods)),
        gdk::Key::F1 => return Some(encode_ss3_fn('P', mods)),
        gdk::Key::F2 => return Some(encode_ss3_fn('Q', mods)),
        gdk::Key::F3 => return Some(encode_ss3_fn('R', mods)),
        gdk::Key::F4 => return Some(encode_ss3_fn('S', mods)),
        gdk::Key::F5 => return Some(encode_tilde_key(15, mods)),
        gdk::Key::F6 => return Some(encode_tilde_key(17, mods)),
        gdk::Key::F7 => return Some(encode_tilde_key(18, mods)),
        gdk::Key::F8 => return Some(encode_tilde_key(19, mods)),
        gdk::Key::F9 => return Some(encode_tilde_key(20, mods)),
        gdk::Key::F10 => return Some(encode_tilde_key(21, mods)),
        gdk::Key::F11 => return Some(encode_tilde_key(23, mods)),
        gdk::Key::F12 => return Some(encode_tilde_key(24, mods)),
        _ => {}
    }

    let ch = key.to_unicode()?;
    if ctrl {
        let lower = ch.to_ascii_lowercase();
        let ctrl_byte = match lower {
            'a'..='z' => Some((lower as u8) - b'a' + 1),
            ' ' | '@' | '2' => Some(0x00),
            '[' | '3' => Some(0x1B),
            '\\' | '4' => Some(0x1C),
            ']' | '5' => Some(0x1D),
            '^' | '6' => Some(0x1E),
            '_' | '/' | '7' => Some(0x1F),
            '8' => Some(0x7F),
            _ => None,
        };
        if let Some(b) = ctrl_byte {
            return Some(if alt { vec![0x1B, b] } else { vec![b] });
        }
    }
    let mut out = Vec::with_capacity(5);
    if alt {
        out.push(0x1B);
    }
    let mut buf = [0_u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    Some(out)
}

fn encode_mouse_event(btn: u8, col: usize, row: usize, mods: gdk::ModifierType, press: bool, sgr: bool) -> Vec<u8> {
    let mut cb = btn;
    if mods.contains(gdk::ModifierType::SHIFT_MASK) {
        cb |= 4;
    }
    if mods.contains(gdk::ModifierType::ALT_MASK) {
        cb |= 8;
    }
    if mods.contains(gdk::ModifierType::CONTROL_MASK) {
        cb |= 16;
    }
    if sgr {
        let suffix = if press { 'M' } else { 'm' };
        format!("\x1b[<{cb};{};{}{suffix}", col + 1, row + 1).into_bytes()
    } else {
        let b = if press { cb } else { 3 };
        let cx = u8::try_from((col + 1).min(222)).unwrap_or(222).saturating_add(32);
        let cy = u8::try_from((row + 1).min(222)).unwrap_or(222).saturating_add(32);
        vec![0x1B, b'[', b'M', b.saturating_add(32), cx, cy]
    }
}

fn pixel_to_cell(tab: &TermTab, x: f64, y: f64) -> (usize, usize) {
    let (cw, ch) = tab.cell_size.get();
    let (rows, cols) = {
        let scr = tab.screen.borrow();
        (scr.rows(), scr.cols())
    };
    if cw <= 1.0 || ch <= 1.0 || rows == 0 || cols == 0 {
        return (0, 0);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    let col = (((x - PAD_PX) / cw).floor().clamp(0.0, (cols - 1) as f64)) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    let row = (((y - PAD_PX) / ch).floor().clamp(0.0, (rows - 1) as f64)) as usize;
    (row, col)
}

fn cancel_replay_freeze_timers(tab: &TermTab) {
    if let Some(id) = tab.replay_quiesce_timer.borrow_mut().take() {
        id.remove();
    }
    if let Some(id) = tab.replay_max_timer.borrow_mut().take() {
        id.remove();
    }
    tab.replay_max_is_full.set(false);
}

fn finish_tab_replay_freeze(tab: &TermTab) {
    cancel_replay_freeze_timers(tab);
    tab.screen.borrow_mut().finish_replay_freeze();
    tab.area.queue_draw();
}

/// Manage quiescence and hard-cap timers for an active `H254` replay freeze (`SigwinchTransient` or `FullReplay`).
fn update_replay_freeze_timers(tab: &Rc<TermTab>, kind: ReplayFreezeKind, transient_recovered: bool) {
    let is_full = kind == ReplayFreezeKind::FullReplay;
    let arm_quiesce = is_full || transient_recovered;

    if arm_quiesce {
        if let Some(id) = tab.replay_quiesce_timer.borrow_mut().take() {
            id.remove();
        }
        let t_weak = Rc::downgrade(tab);
        let id = glib::timeout_add_local_once(Duration::from_millis(REPLAY_QUIESCE_MS), move || {
            if let Some(t) = t_weak.upgrade() {
                t.replay_quiesce_timer.borrow_mut().take();
                finish_tab_replay_freeze(&t);
            }
        });
        tab.replay_quiesce_timer.replace(Some(id));
    } else if let Some(id) = tab.replay_quiesce_timer.borrow_mut().take() {
        // Still in post-SIGWINCH 1-row collapse debounce: do NOT prematurely unfreeze on short silence.
        id.remove();
    }

    let need_max = tab.replay_max_timer.borrow().is_none() || (is_full && !tab.replay_max_is_full.get());
    if need_max {
        if let Some(id) = tab.replay_max_timer.borrow_mut().take() {
            id.remove();
        }
        tab.replay_max_is_full.set(is_full);
        let cap_ms = if is_full { REPLAY_FULL_CAP_MS } else { REPLAY_TRANSIENT_CAP_MS };
        let t_weak = Rc::downgrade(tab);
        let id = glib::timeout_add_local_once(Duration::from_millis(cap_ms), move || {
            if let Some(t) = t_weak.upgrade() {
                t.replay_max_timer.borrow_mut().take();
                finish_tab_replay_freeze(&t);
            }
        });
        tab.replay_max_timer.replace(Some(id));
    }
}

fn dispatch_pty_resize(tab: &TermTab, cols: u16, rows: u16, xpixel: u16, ypixel: u16) {
    tab.screen.borrow_mut().note_sigwinch_sent();
    tab.last_pty_resize_us.set(glib::monotonic_time());
    if let Some(pty) = tab.pty.borrow().as_ref() {
        pty.resize(cols, rows, xpixel, ypixel);
    }
}

fn resize_tab_grid(tab: &Rc<TermTab>, width: i32, height: i32) {
    resize_tab_grid_inner(tab, width, height, true);
}

fn resize_tab_grid_inner(tab: &Rc<TermTab>, width: i32, height: i32, queue_redraw: bool) {
    let (cw, ch) = tab.cell_size.get();
    if cw <= 1.0 || ch <= 1.0 || width <= 0 || height <= 0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive clamped viewport grid
    let cols = (((f64::from(width) - PAD_PX * 2.0) / cw).floor().max(10.0)) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive clamped viewport grid
    let rows = (((f64::from(height) - PAD_PX * 2.0) / ch).floor().max(4.0)) as usize;
    {
        let mut scr = tab.screen.borrow_mut();
        if scr.cols() == cols && scr.rows() == rows {
            return;
        }
        scr.resize(cols, rows);
    }
    let cols_u16 = u16::try_from(cols).unwrap_or(80);
    let rows_u16 = u16::try_from(rows).unwrap_or(24);
    let xp_u16 = u16::try_from(width).unwrap_or(0);
    let yp_u16 = u16::try_from(height).unwrap_or(0);
    tab.pending_pty_size.set((cols_u16, rows_u16, xp_u16, yp_u16));

    // Discrete resizes (slide-out toggle, sibling open/close, initial map) dispatch `SIGWINCH` immediately
    // with 0 ms latency; rapid continuous border drags coalesce into one clean final `SIGWINCH` so TUIs
    // never thrash mid-drag (`H254`).
    let now_us = glib::monotonic_time();
    let elapsed_us = now_us.saturating_sub(tab.last_pty_resize_us.get());
    if elapsed_us >= PTY_RESIZE_IMMEDIATE_COOLDOWN_US {
        if let Some(id) = tab.pty_resize_timer.borrow_mut().take() {
            id.remove();
        }
        dispatch_pty_resize(tab, cols_u16, rows_u16, xp_u16, yp_u16);
    } else {
        if let Some(id) = tab.pty_resize_timer.borrow_mut().take() {
            id.remove();
        }
        let t_weak = Rc::downgrade(tab);
        let id = glib::timeout_add_local_once(Duration::from_millis(PTY_RESIZE_COALESCE_MS), move || {
            if let Some(t) = t_weak.upgrade() {
                t.pty_resize_timer.borrow_mut().take();
                let (c, r, xp, yp) = t.pending_pty_size.get();
                dispatch_pty_resize(&t, c, r, xp, yp);
            }
        });
        tab.pty_resize_timer.replace(Some(id));
    }
    if queue_redraw {
        tab.area.queue_draw();
    }
}

fn paint_backdrop(cr: &cairo::Context, width: i32, height: i32, visuals: &ThemeVisuals) {
    let p = visuals.palette;
    cr.set_source_rgba(p.bg.0, p.bg.1, p.bg.2, 0.98);
    let _ = cr.paint();

    let Some(bd) = visuals.backdrop.as_ref() else {
        return;
    };
    let w = f64::from(width.max(1));
    let h = f64::from(height.max(1));
    let iw = f64::from(bd.width.max(1));
    let ih = f64::from(bd.height.max(1));

    let _ = cr.save();
    if bd.is_builtin {
        // Arc Burst Eclipse theme wallpapers have pure black outer edges: `Operator::Screen` makes the outer
        // black 100% transparent so the glowing orb blends seamlessly at any terminal aspect ratio with zero seam.
        let scale = (w / iw).min(h / ih) * 1.28;
        let ox = (w - iw * scale) * 0.5;
        let oy = (h - ih * scale) * 0.5;
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        cr.set_operator(cairo::Operator::Screen);
        let _ = cr.set_source_surface(&bd.surface, 0.0, 0.0);
        let _ = cr.paint_with_alpha(BUILTIN_WATERMARK_ALPHA);
    } else {
        // Custom user wallpapers use aspect-cover dimmed gently over the dark backdrop to preserve legibility.
        let scale = (w / iw).max(h / ih);
        let ox = (w - iw * scale) * 0.5;
        let oy = (h - ih * scale) * 0.5;
        cr.rectangle(0.0, 0.0, w, h);
        cr.clip();
        cr.translate(ox, oy);
        cr.scale(scale, scale);
        let _ = cr.set_source_surface(&bd.surface, 0.0, 0.0);
        let _ = cr.paint_with_alpha(CUSTOM_WALLPAPER_ALPHA);
    }
    let _ = cr.restore();
}

fn cell_in_selection(sel: Option<(GridPos, GridPos)>, virt_row: usize, col: usize) -> bool {
    let Some((a, b)) = sel else { return false };
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let pos = GridPos { row: virt_row, col };
    pos >= start && pos <= end
}

#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    fg: (f64, f64, f64),
    bold: bool,
    italic: bool,
    dim: bool,
}

/// Disable Cairo integer metric hinting & Pango glyph-position rounding so drawn cell advances
/// match measured fractional cell widths bit-for-bit across every font size (`#145`).
fn configure_terminal_pango_layout(layout: &pango::Layout) {
    let pctx = layout.context();
    if let Ok(mut opts) = cairo::FontOptions::new() {
        opts.set_hint_metrics(cairo::HintMetrics::Off);
        pangocairo::functions::context_set_font_options(&pctx, Some(&opts));
    }
    pctx.set_round_glyph_positions(false);
    layout.context_changed();
}

fn sync_tab_metrics(area: &gtk::DrawingArea, tab: &TermTab, font_pt: i32) {
    if tab.cell_font_pt.get() == font_pt {
        return;
    }
    let desc = pango::FontDescription::from_string(&format!("monospace {font_pt}"));
    let layout = area.create_pango_layout(Some("MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM"));
    configure_terminal_pango_layout(&layout);
    layout.set_font_description(Some(&desc));
    let (pango_w, pango_h) = layout.size();
    let scale = f64::from(pango::SCALE);
    let cw = (f64::from(pango_w) / (64.0 * scale)).max(6.0);
    let ch = (f64::from(pango_h) / scale).ceil().max(12.0) + 1.0;
    tab.cell_size.set((cw, ch));
    tab.cell_font_pt.set(font_pt);
}

fn schedule_tab_redraw(tab: &Rc<TermTab>) {
    if tab.draw_pending.replace(true) {
        return;
    }
    let t_weak = Rc::downgrade(tab);
    glib::timeout_add_local_once(Duration::from_millis(16), move || {
        if let Some(t) = t_weak.upgrade() {
            t.draw_pending.set(false);
            t.area.queue_draw();
        }
    });
}

fn ensure_backdrop_cache(area: &gtk::DrawingArea, width: i32, height: i32, tab: &TermTab, visuals: &ThemeVisuals) {
    let w = width.max(1);
    let h = height.max(1);
    let scale = area.scale_factor().max(1);
    let mut cache = tab.backdrop_cache.borrow_mut();
    let needs_rebuild = cache
        .as_ref()
        .is_none_or(|c| c.width != w || c.height != h || c.scale != scale || c.generation != visuals.generation);
    if needs_rebuild && let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, w * scale, h * scale) {
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        if let Ok(bg_cr) = cairo::Context::new(&surface) {
            paint_backdrop(&bg_cr, w, h, visuals);
            *cache = Some(CachedBackdrop { width: w, height: h, scale, generation: visuals.generation, surface });
        }
    }
}

fn hash_color(h: &mut u64, c: Option<Color>) {
    let v = match c {
        Some(rgb) => 0x0100_0000_u64 | (u64::from(rgb.r) << 16) | (u64::from(rgb.g) << 8) | u64::from(rgb.b),
        None => 0,
    };
    *h ^= v;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

fn compute_row_hash(
    row: &[crate::screen::Cell],
    virt_row: usize,
    cursor_on_row: Option<(usize, CursorStyle, bool)>,
    selection: Option<(GridPos, GridPos)>,
    search_hits: &[SearchHit],
    active_search: Option<SearchHit>,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for cell in row {
        mix(
            &mut h,
            u64::from(cell.ch as u32) | (u64::from(cell.width) << 32) | (u64::from(cell.attr.flags_bits()) << 40),
        );
        hash_color(&mut h, cell.attr.fg);
        hash_color(&mut h, cell.attr.bg);
    }
    if let Some((col, style, focused)) = cursor_on_row {
        let s_bits: u64 = match style {
            CursorStyle::Block => 1,
            CursorStyle::Underline => 2,
            CursorStyle::Bar => 3,
        };
        mix(&mut h, (col as u64) | (s_bits << 32) | (u64::from(focused) << 40) | (1_u64 << 63));
    }
    if let Some((a, b)) = selection {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if virt_row >= start.row && virt_row <= end.row {
            let s_col = if virt_row == start.row { start.col } else { 0 };
            let e_col = if virt_row == end.row { end.col } else { usize::MAX };
            mix(&mut h, 0x5345_4c00 ^ (s_col as u64));
            mix(&mut h, e_col as u64);
        }
    }
    for hit in search_hits {
        if hit.row == virt_row {
            let act = u64::from(active_search == Some(*hit));
            mix(&mut h, (hit.start_col as u64) | ((hit.end_col as u64) << 24) | (act << 48));
        }
    }
    h
}

#[derive(Clone, Copy)]
struct CellBox {
    x: f64,
    y: f64,
    cw: f64,
    ch: f64,
}

const BRAILLE_DOT_MAP: [(usize, usize, u32); 8] =
    [(0, 0, 0x01), (0, 1, 0x02), (0, 2, 0x04), (1, 0, 0x08), (1, 1, 0x10), (1, 2, 0x20), (0, 3, 0x40), (1, 3, 0x80)];

fn draw_braille_glyph(cr: &cairo::Context, code: u32, cell: CellBox, fg: (f64, f64, f64), alpha: f64) {
    let bits = code - 0x2800;
    if bits == 0 {
        return;
    }
    cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
    let dx = (cell.cw * 0.22).max(1.2);
    let dy = (cell.ch * 0.12).max(1.2);
    let cols_x = [cell.x + cell.cw * 0.30, cell.x + cell.cw * 0.70];
    let rows_y = [cell.y + cell.ch * 0.20, cell.y + cell.ch * 0.42, cell.y + cell.ch * 0.64, cell.y + cell.ch * 0.84];
    for (cx_i, cy_i, mask) in BRAILLE_DOT_MAP {
        if bits & mask != 0 {
            cr.rectangle(cols_x[cx_i] - dx * 0.5, rows_y[cy_i] - dy * 0.5, dx, dy);
        }
    }
    let _ = cr.fill();
}

fn draw_block_glyph(cr: &cairo::Context, ch: char, cell: CellBox, fg: (f64, f64, f64), alpha: f64) -> bool {
    let (rx, ry, rw, rh, mult) = match ch {
        '█' => (cell.x, cell.y, cell.cw, cell.ch, 1.0),
        '▀' => (cell.x, cell.y, cell.cw, cell.ch * 0.5, 1.0),
        '▄' => (cell.x, cell.y + cell.ch * 0.5, cell.cw, cell.ch * 0.5, 1.0),
        '▌' => (cell.x, cell.y, cell.cw * 0.5, cell.ch, 1.0),
        '▐' => (cell.x + cell.cw * 0.5, cell.y, cell.cw * 0.5, cell.ch, 1.0),
        '░' => (cell.x, cell.y, cell.cw, cell.ch, 0.25),
        '▒' => (cell.x, cell.y, cell.cw, cell.ch, 0.50),
        '▓' => (cell.x, cell.y, cell.cw, cell.ch, 0.75),
        _ => return false,
    };
    cr.set_source_rgba(fg.0, fg.1, fg.2, alpha * mult);
    cr.rectangle(rx, ry, rw, rh);
    let _ = cr.fill();
    true
}

fn draw_box_drawing_glyph(cr: &cairo::Context, ch: char, cell: CellBox, fg: (f64, f64, f64), alpha: f64) -> bool {
    // Bitmask: 1=left, 2=right, 4=up, 8=down; bool = heavy stroke.
    let (mask, heavy): (u8, bool) = match ch {
        '─' => (1 | 2, false),
        '━' => (1 | 2, true),
        '│' => (4 | 8, false),
        '┃' => (4 | 8, true),
        '┌' | '╭' => (2 | 8, false),
        '┏' => (2 | 8, true),
        '┐' | '╮' => (1 | 8, false),
        '┓' => (1 | 8, true),
        '└' | '╰' => (2 | 4, false),
        '┗' => (2 | 4, true),
        '┘' | '╯' => (1 | 4, false),
        '┛' => (1 | 4, true),
        '├' => (2 | 4 | 8, false),
        '┣' => (2 | 4 | 8, true),
        '┤' => (1 | 4 | 8, false),
        '┫' => (1 | 4 | 8, true),
        '┬' => (1 | 2 | 8, false),
        '┳' => (1 | 2 | 8, true),
        '┴' => (1 | 2 | 4, false),
        '┻' => (1 | 2 | 4, true),
        '┼' => (1 | 2 | 4 | 8, false),
        '╋' => (1 | 2 | 4 | 8, true),
        '╴' => (1, false),
        '╵' => (4, false),
        '╶' => (2, false),
        '╷' => (8, false),
        _ => return false,
    };

    let mx = (cell.x + cell.cw * 0.5).floor() + 0.5;
    let my = (cell.y + cell.ch * 0.5).floor() + 0.5;
    cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
    cr.set_line_width(if heavy { 2.0 } else { 1.0 });
    cr.set_line_cap(cairo::LineCap::Square);
    if matches!(ch, '╭' | '╮' | '╰' | '╯') {
        let rad = (cell.cw * 0.45).min(cell.ch * 0.35);
        match ch {
            '╭' => {
                cr.move_to(mx, cell.y + cell.ch);
                cr.line_to(mx, my + rad);
                cr.arc(mx + rad, my + rad, rad, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
                cr.line_to(cell.x + cell.cw, my);
            }
            '╮' => {
                cr.move_to(cell.x, my);
                cr.line_to(mx - rad, my);
                cr.arc(mx - rad, my + rad, rad, 1.5 * std::f64::consts::PI, 2.0 * std::f64::consts::PI);
                cr.line_to(mx, cell.y + cell.ch);
            }
            '╰' => {
                cr.move_to(mx, cell.y);
                cr.line_to(mx, my - rad);
                cr.arc_negative(mx + rad, my - rad, rad, std::f64::consts::PI, 0.5 * std::f64::consts::PI);
                cr.line_to(cell.x + cell.cw, my);
            }
            _ => {
                cr.move_to(cell.x, my);
                cr.line_to(mx - rad, my);
                cr.arc_negative(mx - rad, my - rad, rad, 0.5 * std::f64::consts::PI, 0.0);
                cr.line_to(mx, cell.y);
            }
        }
        let _ = cr.stroke();
        return true;
    }
    if mask & 1 != 0 {
        cr.move_to(cell.x, my);
        cr.line_to(mx, my);
    }
    if mask & 2 != 0 {
        cr.move_to(mx, my);
        cr.line_to(cell.x + cell.cw, my);
    }
    if mask & 4 != 0 {
        cr.move_to(mx, cell.y);
        cr.line_to(mx, my);
    }
    if mask & 8 != 0 {
        cr.move_to(mx, my);
        cr.line_to(mx, cell.y + cell.ch);
    }
    let _ = cr.stroke();
    true
}

/// Draw high-frequency TUI box-drawing (`U+2500..U+257F`), block elements (`U+2580..U+259F`), and
/// braille spinner glyphs (`U+2800..U+28FF`) directly with Cairo geometry (zero Pango/HarfBuzz cost).
fn draw_fast_vector_glyph(cr: &cairo::Context, ch: char, cell: CellBox, fg: (f64, f64, f64), dim: bool) -> bool {
    let alpha = if dim { 0.58 } else { 1.0 };
    let code = ch as u32;
    if (0x2800..=0x28FF).contains(&code) {
        draw_braille_glyph(cr, code, cell, fg, alpha);
        return true;
    }
    draw_block_glyph(cr, ch, cell, fg, alpha) || draw_box_drawing_glyph(cr, ch, cell, fg, alpha)
}

struct RowPaintCtx<'a> {
    cr: &'a cairo::Context,
    layout: &'a pango::Layout,
    fonts: &'a [pango::FontDescription; 4],
    active_font: &'a mut usize,
    palette: ThemePalette,
    cw: f64,
    ch: f64,
    focused: bool,
    selection: Option<(GridPos, GridPos)>,
    search_hits: &'a [SearchHit],
    active_search: Option<SearchHit>,
}

fn color_to_rgb(c: Color) -> (f64, f64, f64) {
    (f64::from(c.r) / 255.0, f64::from(c.g) / 255.0, f64::from(c.b) / 255.0)
}

fn paint_row_backgrounds(
    ctx: &RowPaintCtx<'_>,
    row: &[crate::screen::Cell],
    y: f64,
    virt_row: usize,
    cursor_on_row: Option<(usize, CursorStyle)>,
) {
    for (c, cell) in row.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let x = PAD_PX + (c as f64) * ctx.cw;
        let span_w = ctx.cw * f64::from(cell.width.max(1));
        let fg = cell.attr.fg.map_or(ctx.palette.fg, color_to_rgb);
        let bg = if cell.attr.inverse() { Some(fg) } else { cell.attr.bg.map(color_to_rgb) };
        if let Some((br, bg_g, bb)) = bg {
            ctx.cr.set_source_rgb(br, bg_g, bb);
            ctx.cr.rectangle(x, y, span_w, ctx.ch);
            let _ = ctx.cr.fill();
        }
        if cell_in_selection(ctx.selection, virt_row, c) {
            ctx.cr.set_source_rgba(ctx.palette.accent.0, ctx.palette.accent.1, ctx.palette.accent.2, 0.38);
            ctx.cr.rectangle(x, y, span_w, ctx.ch);
            let _ = ctx.cr.fill();
        }
    }

    for hit in ctx.search_hits.iter().filter(|h| h.row == virt_row) {
        #[allow(clippy::cast_precision_loss)]
        let hx = PAD_PX + (hit.start_col as f64) * ctx.cw;
        #[allow(clippy::cast_precision_loss)]
        let hw = (hit.end_col.saturating_sub(hit.start_col) as f64) * ctx.cw;
        let is_active = ctx.active_search == Some(*hit);
        ctx.cr.set_source_rgba(0.98, 0.78, 0.30, if is_active { 0.58 } else { 0.28 });
        ctx.cr.rectangle(hx, y, hw, ctx.ch);
        let _ = ctx.cr.fill();
    }

    if let Some((cur_c, CursorStyle::Block)) = cursor_on_row
        && cur_c < row.len()
    {
        #[allow(clippy::cast_precision_loss)]
        let cx = PAD_PX + (cur_c as f64) * ctx.cw;
        let c_span = ctx.cw * f64::from(row[cur_c].width.max(1));
        if ctx.focused {
            ctx.cr.set_source_rgba(ctx.palette.accent.0, ctx.palette.accent.1, ctx.palette.accent.2, 0.90);
            ctx.cr.rectangle(cx, y, c_span, ctx.ch);
            let _ = ctx.cr.fill();
        } else {
            ctx.cr.set_source_rgba(ctx.palette.accent.0, ctx.palette.accent.1, ctx.palette.accent.2, 0.55);
            ctx.cr.set_line_width(1.2);
            ctx.cr.rectangle(cx + 0.6, y + 0.6, c_span - 1.2, ctx.ch - 1.2);
            let _ = ctx.cr.stroke();
        }
    }
}

fn flush_text_run(ctx: &mut RowPaintCtx<'_>, start_col: usize, y: f64, text: &mut String, style: Option<RunStyle>) {
    if text.is_empty() {
        return;
    }
    if let Some(st) = style {
        let alpha = if st.dim { 0.58 } else { 1.0 };
        ctx.cr.set_source_rgba(st.fg.0, st.fg.1, st.fg.2, alpha);
        let fi = usize::from(st.bold) | (usize::from(st.italic) << 1);
        if *ctx.active_font != fi {
            ctx.layout.set_font_description(Some(&ctx.fonts[fi]));
            *ctx.active_font = fi;
        }
        ctx.layout.set_text(text);
        #[allow(clippy::cast_precision_loss)]
        ctx.cr.move_to(PAD_PX + (start_col as f64) * ctx.cw, y);
        pangocairo::functions::show_layout(ctx.cr, ctx.layout);
    }
    text.clear();
}

fn paint_terminal_row(
    ctx: &mut RowPaintCtx<'_>,
    row: &[crate::screen::Cell],
    r: usize,
    virt_row: usize,
    cursor_on_row: Option<(usize, CursorStyle)>,
    run_text: &mut String,
) {
    #[allow(clippy::cast_precision_loss)]
    let y = PAD_PX + (r as f64) * ctx.ch;
    paint_row_backgrounds(ctx, row, y, virt_row, cursor_on_row);

    let mut run_start: usize = 0;
    let mut run_next_col: usize = 0;
    let mut run_style: Option<RunStyle> = None;
    run_text.clear();

    for (c, cell) in row.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        let fg_base = if cell.attr.inverse() {
            cell.attr.bg.map_or(ctx.palette.bg, color_to_rgb)
        } else {
            cell.attr.fg.map_or(ctx.palette.fg, color_to_rgb)
        };
        let on_solid_cursor = ctx.focused && matches!(cursor_on_row, Some((cc, CursorStyle::Block)) if cc == c);
        let fg = if on_solid_cursor { ctx.palette.bg } else { fg_base };

        if cell.attr.underline() || cell.attr.strikethrough() {
            #[allow(clippy::cast_precision_loss)]
            let x = PAD_PX + (c as f64) * ctx.cw;
            let span_w = ctx.cw * f64::from(cell.width.max(1));
            ctx.cr.set_source_rgba(fg.0, fg.1, fg.2, if cell.attr.dim() { 0.58 } else { 0.92 });
            ctx.cr.set_line_width(1.0);
            if cell.attr.underline() {
                ctx.cr.move_to(x, y + ctx.ch - 2.0);
                ctx.cr.line_to(x + span_w, y + ctx.ch - 2.0);
                let _ = ctx.cr.stroke();
            }
            if cell.attr.strikethrough() {
                ctx.cr.move_to(x, y + ctx.ch * 0.52);
                ctx.cr.line_to(x + span_w, y + ctx.ch * 0.52);
                let _ = ctx.cr.stroke();
            }
        }

        if cell.attr.hidden() || cell.ch == ' ' {
            flush_text_run(ctx, run_start, y, run_text, run_style.take());
            continue;
        }

        let style = RunStyle { fg, bold: cell.attr.bold(), italic: cell.attr.italic(), dim: cell.attr.dim() };
        if cell.width >= 2 || !cell.ch.is_ascii() {
            flush_text_run(ctx, run_start, y, run_text, run_style.take());
            #[allow(clippy::cast_precision_loss)]
            let gx = PAD_PX + (c as f64) * ctx.cw;
            let cbox = CellBox { x: gx, y, cw: ctx.cw, ch: ctx.ch };
            if cell.width == 1 && draw_fast_vector_glyph(ctx.cr, cell.ch, cbox, fg, cell.attr.dim()) {
                continue;
            }
            let mut tmp = String::with_capacity(4);
            tmp.push(cell.ch);
            flush_text_run(ctx, c, y, &mut tmp, Some(style));
            continue;
        }

        if run_style == Some(style) && !run_text.is_empty() && run_next_col == c {
            run_text.push(cell.ch);
            run_next_col = c + 1;
        } else {
            flush_text_run(ctx, run_start, y, run_text, run_style.take());
            run_start = c;
            run_next_col = c + 1;
            run_style = Some(style);
            run_text.push(cell.ch);
        }
    }
    flush_text_run(ctx, run_start, y, run_text, run_style.take());

    if let Some((cur_c, cur_style)) = cursor_on_row
        && cur_c < row.len()
        && cur_style != CursorStyle::Block
    {
        #[allow(clippy::cast_precision_loss)]
        let cx = PAD_PX + (cur_c as f64) * ctx.cw;
        let c_span = ctx.cw * f64::from(row[cur_c].width.max(1));
        ctx.cr.set_source_rgba(
            ctx.palette.accent.0,
            ctx.palette.accent.1,
            ctx.palette.accent.2,
            if ctx.focused { 0.95 } else { 0.45 },
        );
        match cur_style {
            CursorStyle::Underline => {
                ctx.cr.rectangle(cx, y + ctx.ch - 2.5, c_span, 2.5);
            }
            CursorStyle::Bar => {
                ctx.cr.rectangle(cx, y + 1.0, 2.0, ctx.ch - 2.0);
            }
            CursorStyle::Block => {}
        }
        let _ = ctx.cr.fill();
    }
}

fn ensure_frame_cache(
    frame_ref: &mut Option<CachedFrame>,
    dims: (i32, i32, i32, i32),
    rows: usize,
    backdrop_ref: Option<&CachedBackdrop>,
    visuals: &ThemeVisuals,
) {
    let (w, h, scale, font_pt) = dims;
    let needs_rebuild = frame_ref.as_ref().is_none_or(|f| {
        f.width != w
            || f.height != h
            || f.scale != scale
            || f.font_pt != font_pt
            || f.generation != visuals.generation
            || f.row_hashes.len() != rows
    });
    if needs_rebuild && let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, w * scale, h * scale) {
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        if let Ok(f_cr) = cairo::Context::new(&surface) {
            if let Some(bg) = backdrop_ref {
                f_cr.set_operator(cairo::Operator::Source);
                let _ = f_cr.set_source_surface(&bg.surface, 0.0, 0.0);
                let _ = f_cr.paint();
            } else {
                paint_backdrop(&f_cr, w, h, visuals);
            }
        }
        *frame_ref = Some(CachedFrame {
            width: w,
            height: h,
            scale,
            font_pt,
            generation: visuals.generation,
            surface,
            row_hashes: vec![u64::MAX; rows],
        });
    }
}

fn build_font_variants(font_pt: i32) -> [pango::FontDescription; 4] {
    let base = format!("monospace {font_pt}");
    let mut fonts = [
        pango::FontDescription::from_string(&base),
        pango::FontDescription::from_string(&base),
        pango::FontDescription::from_string(&base),
        pango::FontDescription::from_string(&base),
    ];
    fonts[1].set_weight(pango::Weight::Bold);
    fonts[2].set_style(pango::Style::Italic);
    fonts[3].set_weight(pango::Weight::Bold);
    fonts[3].set_style(pango::Style::Italic);
    fonts
}

fn draw_scrollback_indicator(cr: &cairo::Context, w: i32, h: i32, scr: &Screen, accent: (f64, f64, f64)) {
    let sb_len = scr.scrollback_len();
    if sb_len == 0 || scr.scroll_offset == 0 {
        return;
    }
    let hf = f64::from(h);
    let wf = f64::from(w);
    #[allow(clippy::cast_precision_loss)]
    let total = (sb_len + scr.rows()) as f64;
    #[allow(clippy::cast_precision_loss)]
    let thumb_h = ((scr.rows() as f64 / total) * (hf - 16.0)).clamp(24.0, hf - 16.0);
    #[allow(clippy::cast_precision_loss)]
    let ratio = 1.0 - (scr.scroll_offset as f64 / sb_len as f64);
    let thumb_y = 8.0 + ratio * (hf - 16.0 - thumb_h);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.55);
    cr.rectangle(wf - 5.0, thumb_y, 3.0, thumb_h);
    let _ = cr.fill();
}

fn draw_terminal(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: i32,
    height: i32,
    tab: &Rc<TermTab>,
    visuals: &ThemeVisuals,
    font_pt: i32,
) {
    let w = width.max(1);
    let h = height.max(1);
    let scale = area.scale_factor().max(1);
    ensure_backdrop_cache(area, w, h, tab, visuals);

    if tab.cell_font_pt.get() != font_pt {
        sync_tab_metrics(area, tab, font_pt);
    }
    // Guarantee `Screen` grid matches `(width, height)` synchronously BEFORE painting the first
    // resized frame, even if GTK4 invokes `draw_func` ahead of `DrawingArea::resize` (`H254`).
    resize_tab_grid_inner(tab, w, h, false);
    let (cw, ch) = tab.cell_size.get();
    let scr = tab.screen.borrow();
    let (cur_r, cur_c, cur_vis, cur_style) = scr.render_cursor();
    let focused = area.has_focus();
    let show_cursor = (scr.scroll_offset == 0 || scr.replay_freeze_active()) && cur_vis;
    let selection = tab.selection.get();
    let search_hits = tab.search_hits.borrow();
    let active_search = search_hits.get(tab.search_idx.get()).copied();
    let backdrop_ref = tab.backdrop_cache.borrow();
    let mut frame_ref = tab.frame_cache.borrow_mut();

    ensure_frame_cache(&mut frame_ref, (w, h, scale, font_pt), scr.rows(), backdrop_ref.as_ref(), visuals);

    if let Some(frame) = frame_ref.as_mut()
        && let Ok(f_cr) = cairo::Context::new(&frame.surface)
    {
        let fonts = build_font_variants(font_pt);
        let mut layout_opt: Option<pango::Layout> = None;
        let mut active_font = usize::MAX;
        let mut run_text = String::with_capacity(scr.cols());

        for (r, row_hash_slot) in frame.row_hashes.iter_mut().enumerate().take(scr.rows()) {
            let virt_row = scr.viewport_to_virtual_row(r);
            let row = scr.render_row(r);
            let cursor_on_row = (show_cursor && r == cur_r).then_some((cur_c, cur_style));
            let row_hash = compute_row_hash(
                row,
                virt_row,
                cursor_on_row.map(|(c, s)| (c, s, focused)),
                selection,
                &search_hits,
                active_search,
            );
            if *row_hash_slot == row_hash {
                continue;
            }
            *row_hash_slot = row_hash;

            #[allow(clippy::cast_precision_loss)]
            let y = PAD_PX + (r as f64) * ch;
            let _ = f_cr.save();
            f_cr.rectangle(0.0, y, f64::from(w), ch);
            f_cr.clip();
            if let Some(bg) = backdrop_ref.as_ref() {
                f_cr.set_operator(cairo::Operator::Source);
                let _ = f_cr.set_source_surface(&bg.surface, 0.0, 0.0);
                let _ = f_cr.paint();
                f_cr.set_operator(cairo::Operator::Over);
            } else {
                paint_backdrop(&f_cr, w, h, visuals);
            }

            let layout = layout_opt.get_or_insert_with(|| {
                let l = pangocairo::functions::create_layout(&f_cr);
                configure_terminal_pango_layout(&l);
                l
            });
            let mut ctx = RowPaintCtx {
                cr: &f_cr,
                layout,
                fonts: &fonts,
                active_font: &mut active_font,
                palette: visuals.palette,
                cw,
                ch,
                focused,
                selection,
                search_hits: &search_hits,
                active_search,
            };
            paint_terminal_row(&mut ctx, row, r, virt_row, cursor_on_row, &mut run_text);
            let _ = f_cr.restore();
        }

        let _ = cr.save();
        cr.set_operator(cairo::Operator::Source);
        let _ = cr.set_source_surface(&frame.surface, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
    }

    draw_scrollback_indicator(cr, w, h, &scr, visuals.palette.accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_cursor_function_and_control_keys() {
        let none = gdk::ModifierType::empty();
        assert_eq!(encode_key(gdk::Key::Up, none, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key(gdk::Key::Up, none, true), Some(b"\x1bOA".to_vec()));
        assert_eq!(encode_key(gdk::Key::Right, gdk::ModifierType::CONTROL_MASK, false), Some(b"\x1b[1;5C".to_vec()));
        assert_eq!(encode_key(gdk::Key::F5, none, false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(encode_key(gdk::Key::c, gdk::ModifierType::CONTROL_MASK, false), Some(vec![0x03]));
        assert_eq!(encode_key(gdk::Key::x, gdk::ModifierType::ALT_MASK, false), Some(b"\x1bx".to_vec()));
        assert_eq!(encode_key(gdk::Key::BackSpace, gdk::ModifierType::CONTROL_MASK, false), Some(vec![0x17]));
    }

    #[test]
    fn encodes_sgr_mouse_press_and_release() {
        let none = gdk::ModifierType::empty();
        assert_eq!(encode_mouse_event(0, 9, 4, none, true, true), b"\x1b[<0;10;5M".to_vec());
        assert_eq!(encode_mouse_event(0, 9, 4, none, false, true), b"\x1b[<0;10;5m".to_vec());
        assert_eq!(encode_mouse_event(64, 0, 0, none, true, true), b"\x1b[<64;1;1M".to_vec());
    }

    #[test]
    fn quotes_dropped_file_paths_safely() {
        assert_eq!(shell_quote_path("/tmp/my file's.txt"), "'/tmp/my file'\\''s.txt'");
    }

    #[test]
    fn formats_atomic_bracketed_paste_payload_for_urls_and_strips_escape_injection() {
        assert_eq!(
            format_paste_payload("https://icons8.com/icons/set/windows-11", true),
            b"\x1b[200~https://icons8.com/icons/set/windows-11\x1b[201~".to_vec()
        );
        assert_eq!(format_paste_payload("a\r\nb\x1b[201~c", true), b"\x1b[200~a\rbc\x1b[201~".to_vec());
        assert_eq!(format_paste_payload("line1\nline2", false), b"line1\rline2".to_vec());
    }
}
