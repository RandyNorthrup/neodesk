// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Resizable, theme-matched frosted-glass On-Screen Keyboard (`neodesk keyboard`, `Super+Ctrl+K`)
//! with a 3D [`FlipCard`] back face revealing the Emoji & Symbol keyboard.
//!
//! Opens spanned full-width across the bottom of the active monitor by default as a normal floating Wayland window
//! (`no_focus = true` in Hyprland so keystrokes go straight to the active app), and can be dragged, resized from any
//! edge or corner, pinned across workspaces, or snapped back to the bottom at any time.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer as ShellLayer, LayerShell};
use neodesk_core::compositor::Backend;
use neodesk_core::compositor::hyprland::{
    Hyprland, OskPlacementSpec, OskStartPosition, compute_tiled_default_split_ratio, parse_osk_key_event,
};
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_core::paths::XdgDirs;
use neodesk_services::compositor::Outputs;

use super::layout::{
    AlphaLayout, KeyAction, KeySpec, KeyboardDensity, KeyboardFormFactor, KeyboardState, Layer,
    canonical_evdev_for_highlight,
};
use super::virtual_kb::VirtualKeyboard;
use crate::emoji::catalog::{Category, RecentStore, SkinTone, find_by_glyph, render_glyph, search};
use crate::ui::{flip::FlipCard, style};

/// Exact window title matched by NeoDesk's Hyprland OSK window rule (`float`, `no_focus`, `no_blur = false`, `pin`).
pub const TITLE: &str = "NeoDesk On-Screen Keyboard";
/// Default keyboard height in logical pixels when spanned across the bottom of the screen.
pub const DEFAULT_HEIGHT: i32 = 318;
/// Minimum resizable width in logical pixels (fits ergonomic 10-column portrait & 2x `HiDPI` layouts cleanly).
pub const MIN_WIDTH: i32 = 360;
/// Minimum resizable height in logical pixels.
pub const MIN_HEIGHT: i32 = 240;
/// Maximum default bottom/top keyboard height on tall portrait monitors.
const PORTRAIT_MAX_HEIGHT: i32 = 440;
/// Maximum default width when tiled on the Left or Right side of a workspace.
const SIDE_MAX_WIDTH: i32 = 560;
/// Width below which the layer pills move onto a clean second header row so chrome buttons never clip.
const COMPACT_HEADER_MAX_W: i32 = 720;
/// Width below which the header title hides so all right-side chrome pills fit down to [`MIN_WIDTH`].
const TITLE_MIN_W: i32 = 460;
/// Minimum width required to display the secondary hotkey/status hint in the header bar.
const STATUS_MIN_W: i32 = 840;
/// Height above which a landscape keyboard caps keycap vertical stretch to preserve ergonomic key proportions.
const LANDSCAPE_CAP_HEIGHT: i32 = 460;
/// Height above which a tall portrait keyboard steps up keycap height for comfortable thumb reach.
const PORTRAIT_GENEROUS_HEIGHT: i32 = 820;
/// Fallback monitor width when compositor output info is unavailable.
const FALLBACK_MONITOR_W: i32 = 1280;
/// Fallback monitor height when compositor output info is unavailable.
const FALLBACK_MONITOR_H: i32 = 800;
/// Interactive resize hit-band along each straight border (logical px).
const RESIZE_EDGE_PX: f64 = 10.0;
/// Interactive resize hit-band near each corner (logical px).
const RESIZE_CORNER_PX: f64 = 22.0;
/// Initial hold duration before a repeatable key starts auto-repeating.
const REPEAT_DELAY_MS: u64 = 420;
/// Auto-repeat cadence once held past [`REPEAT_DELAY_MS`].
const REPEAT_INTERVAL_MS: u64 = 45;
/// Polling cadence while waiting for Hyprland to map the newly shown keyboard window.
const PLACE_POLL_MS: u64 = 25;
/// Maximum placement polling attempts (`24 * 25 ms = 600 ms`).
const PLACE_MAX_ATTEMPTS: u32 = 24;
/// Minimum interval between Hyprland move/resize dispatches during interactive drags (~60 Hz).
const DRAG_THROTTLE_MS: u64 = 16;
/// Persistent state file inside `$XDG_STATE_HOME/neodesk/` storing the default starting position.
const STATE_FILE: &str = "keyboard.json";
/// Outer margin around floating default placement so Hyprland gaps match tiled windows.
const FLOAT_GAP_PX: i32 = 10;

const EVDEV_BACKSPACE: u32 = 14;
const EVDEV_RETURN: u32 = 28;
const EVDEV_SPACE: u32 = 57;

const CSS: &str = "
.neodesk-osk-shell {
  padding: 6px 12px 12px 12px;
  border-radius: 18px;
  border: 1px solid var(--neodesk-border);
}
.neodesk-osk-shell.neodesk-osk-compact {
  padding: 4px 8px 8px 8px;
}
.neodesk-osk-shell.neodesk-osk-spacious {
  padding: 8px 16px 14px 16px;
}
.neodesk-osk-shell.neodesk-osk-compact .neodesk-osk-chrome-btn {
  min-width: 0;
  padding: 2px 6px;
  font-size: 11px;
}
.neodesk-osk-shell.neodesk-osk-compact .neodesk-osk-key {
  font-size: 13px;
  border-radius: 8px;
  padding: 1px 1px;
  margin: 2px 1.5px;
}
.neodesk-osk-shell.neodesk-osk-compact .neodesk-osk-mod {
  font-size: 11px;
}
.neodesk-osk-shell.neodesk-osk-spacious .neodesk-osk-key {
  font-size: 17px;
  border-radius: 12px;
  margin: 4px 3px;
}
.neodesk-osk-shell.neodesk-osk-spacious .neodesk-osk-mod {
  font-size: 14px;
}
.neodesk-osk-shell.neodesk-osk-portrait-tall .neodesk-osk-key {
  min-height: 58px;
}
.neodesk-osk-shell.neodesk-osk-portrait-generous .neodesk-osk-key {
  min-height: 68px;
  font-size: 16px;
}
.neodesk-osk-shell.neodesk-osk-portrait-generous .neodesk-osk-mod {
  font-size: 13px;
}
.neodesk-osk-shell.neodesk-osk-landscape-capped .neodesk-osk-key {
  min-height: 64px;
}
.neodesk-osk-compact-layers {
  padding: 0 2px 4px 2px;
}
.neodesk-osk-grip {
  min-height: 30px;
  padding: 2px 2px 6px 4px;
}
.neodesk-osk-handle-pill {
  min-width: 38px;
  min-height: 4px;
  border-radius: 999px;
  background: var(--neodesk-light);
  opacity: 0.35;
}
.neodesk-osk-title {
  font-size: 12px;
  font-weight: 700;
  color: var(--neodesk-hi);
  opacity: 0.88;
}
.neodesk-osk-status {
  font-family: 'Adwaita Sans', 'Noto Color Emoji', 'Apple Color Emoji', 'Twemoji', emoji, sans-serif;
  font-size: 11px;
  color: var(--neodesk-accent-text);
  opacity: 0.85;
}
.neodesk-osk-badge {
  font-size: 10px;
  font-weight: 700;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
}
.neodesk-glass .neodesk-osk-chrome-btn {
  min-height: 26px;
  min-width: 28px;
  padding: 2px 10px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
}
.neodesk-glass .neodesk-osk-chrome-btn.neodesk-osk-active,
.neodesk-glass .neodesk-osk-chrome-btn:checked {
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
  border-color: var(--neodesk-accent);
}
.neodesk-osk-pos-menu {
  padding: 4px;
}
.neodesk-osk-pos-item {
  min-width: 112px;
  min-height: 28px;
  padding: 4px 12px;
  border-radius: 8px;
  font-size: 12px;
  font-weight: 600;
}
.neodesk-osk-pos-item.neodesk-osk-active {
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
  border-color: var(--neodesk-accent);
}
.neodesk-glass .neodesk-osk-key {
  min-height: 0;
  min-width: 0;
  padding: 2px 4px;
  margin: 3px 2.5px;
  border-radius: 10px;
  font-size: 15px;
  font-weight: 600;
  color: var(--neodesk-hi);
  transition: background 80ms ease-out, border-color 80ms ease-out;
}
.neodesk-glass .neodesk-osk-mod {
  background: color-mix(in srgb, var(--neodesk-deep) 72%, transparent);
  color: var(--neodesk-light);
  font-size: 13px;
  font-weight: 600;
}
.neodesk-glass .neodesk-osk-key.neodesk-osk-active,
.neodesk-glass .neodesk-osk-key.neodesk-osk-accent {
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
  border-color: var(--neodesk-accent);
  font-weight: 700;
}
.neodesk-glass .neodesk-osk-key.neodesk-osk-accent:hover {
  background: color-mix(in srgb, var(--neodesk-accent) 88%, var(--neodesk-hi));
}
.neodesk-glass .neodesk-osk-key.neodesk-osk-phys {
  background: color-mix(in srgb, var(--neodesk-accent) 82%, var(--neodesk-hi));
  color: var(--neodesk-bg);
  border-color: var(--neodesk-hi);
  box-shadow: 0 0 12px color-mix(in srgb, var(--neodesk-accent) 70%, transparent);
  transition: background 40ms ease-out, border-color 40ms ease-out, box-shadow 40ms ease-out;
}
.neodesk-glass .neodesk-osk-key.neodesk-osk-emoji-key,
.neodesk-osk-emoji-glyph {
  font-family: 'Noto Color Emoji', 'Apple Color Emoji', 'Twemoji', emoji, sans-serif;
}
.neodesk-glass .neodesk-osk-key.neodesk-osk-emoji-key {
  font-size: 18px;
}
.neodesk-osk-emoji-glyph {
  font-size: 15px;
}
.neodesk-osk-emoji-top {
  margin-bottom: 6px;
}
.neodesk-glass .neodesk-osk-cat {
  min-width: 0;
  border-radius: 999px;
  padding: 3px 9px;
  font-size: 11px;
  font-weight: 600;
  min-height: 26px;
}
.neodesk-osk-shell.neodesk-osk-compact .neodesk-osk-cat {
  min-width: 0;
  padding: 2px 4px;
}
.neodesk-glass .neodesk-osk-cat:checked {
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
  border-color: var(--neodesk-accent);
  font-weight: 700;
}
.neodesk-glass .neodesk-osk-tone {
  min-width: 20px;
  min-height: 20px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid transparent;
}
.neodesk-glass .neodesk-osk-tone:checked {
  border-color: var(--neodesk-hi);
}
.neodesk-glass .neodesk-osk-tone-0 { background: #f7c948; }
.neodesk-glass .neodesk-osk-tone-1 { background: #f5d7c4; }
.neodesk-glass .neodesk-osk-tone-2 { background: #e0b592; }
.neodesk-glass .neodesk-osk-tone-3 { background: #c68e65; }
.neodesk-glass .neodesk-osk-tone-4 { background: #96613d; }
.neodesk-glass .neodesk-osk-tone-5 { background: #5c3c28; }
.neodesk-osk-emoji-grid {
  background: transparent;
}
.neodesk-osk-emoji-grid flowboxchild {
  padding: 0;
  border-radius: 10px;
}
.neodesk-glass .neodesk-osk-emoji-cell {
  min-width: 48px;
  min-height: 46px;
  padding: 0;
  font-family: 'Noto Color Emoji', 'Apple Color Emoji', 'Twemoji', emoji, sans-serif;
  font-size: 26px;
  border-radius: 10px;
  background: transparent;
  border: 1px solid transparent;
}
.neodesk-osk-shell.neodesk-osk-compact .neodesk-osk-emoji-cell {
  min-width: 40px;
  min-height: 38px;
  font-size: 22px;
}
.neodesk-glass .neodesk-osk-emoji-cell:hover {
  background: color-mix(in srgb, var(--neodesk-light) 14%, transparent);
  border-color: color-mix(in srgb, var(--neodesk-light) 22%, transparent);
}
.neodesk-glass .neodesk-osk-emoji-cell:active {
  background: color-mix(in srgb, var(--neodesk-accent) 32%, transparent);
}
.neodesk-osk-emoji-footer {
  margin-top: 6px;
}
";

/// Compute the default bottom-spanned logical rectangle `(x, y, width, height)` for a monitor of origin
/// `(mon_x, mon_y)` and size `(mon_w, mon_h)`.
#[must_use]
pub fn default_bottom_rect(mon_x: i32, mon_y: i32, mon_w: i32, mon_h: i32) -> (i32, i32, i32, i32) {
    let width = mon_w.max(MIN_WIDTH);
    let max_h = ((mon_h.max(MIN_HEIGHT) * 45) / 100).max(MIN_HEIGHT);
    let height = DEFAULT_HEIGHT.min(max_h).max(MIN_HEIGHT);
    let y = mon_y + (mon_h - height).max(0);
    (mon_x, y, width, height)
}

/// Optimal default keyboard height for `mon_w × mon_h`, scaling taller on portrait monitors (`mon_h > mon_w`) while
/// keeping [`DEFAULT_HEIGHT`] on landscape displays.
#[must_use]
pub fn default_height_for_monitor(mon_w: i32, mon_h: i32) -> i32 {
    let safe_h = mon_h.max(MIN_HEIGHT);
    if safe_h > mon_w.max(MIN_WIDTH) {
        let max_h = ((safe_h * 45) / 100).max(MIN_HEIGHT);
        ((safe_h * 34) / 100).clamp(DEFAULT_HEIGHT, PORTRAIT_MAX_HEIGHT).min(max_h).max(MIN_HEIGHT)
    } else {
        default_bottom_rect(0, 0, mon_w, mon_h).3
    }
}

/// Optimal default keyboard width when tiled along the Left or Right side of a monitor (`~42%`, clamped cleanly).
#[must_use]
pub fn default_side_width_for_monitor(mon_w: i32) -> i32 {
    ((mon_w.max(MIN_WIDTH) * 42) / 100).clamp(MIN_WIDTH, SIDE_MAX_WIDTH)
}

/// Adaptive Emoji grid column count for a keyboard window of logical width `width`.
#[must_use]
pub fn emoji_columns_for_width(width: i32) -> u32 {
    u32::try_from((width - 28).max(200) / 54).unwrap_or(6).clamp(5, 22)
}

/// Detect which interactive resize edge or corner `(x, y)` lies on for a window of size `(width, height)`.
#[must_use]
pub fn resize_edge_at(x: f64, y: f64, width: f64, height: f64) -> Option<gtk::gdk::SurfaceEdge> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let left_c = x < RESIZE_CORNER_PX;
    let right_c = x > width - RESIZE_CORNER_PX;
    let top_c = y < RESIZE_CORNER_PX;
    let bottom_c = y > height - RESIZE_CORNER_PX;

    let left = x < RESIZE_EDGE_PX;
    let right = x > width - RESIZE_EDGE_PX;
    let top = y < RESIZE_EDGE_PX;
    let bottom = y > height - RESIZE_EDGE_PX;

    if (left && top_c) || (top && left_c) {
        Some(gtk::gdk::SurfaceEdge::NorthWest)
    } else if (right && top_c) || (top && right_c) {
        Some(gtk::gdk::SurfaceEdge::NorthEast)
    } else if (left && bottom_c) || (bottom && left_c) {
        Some(gtk::gdk::SurfaceEdge::SouthWest)
    } else if (right && bottom_c) || (bottom && right_c) {
        Some(gtk::gdk::SurfaceEdge::SouthEast)
    } else if top {
        Some(gtk::gdk::SurfaceEdge::North)
    } else if bottom {
        Some(gtk::gdk::SurfaceEdge::South)
    } else if left {
        Some(gtk::gdk::SurfaceEdge::West)
    } else if right {
        Some(gtk::gdk::SurfaceEdge::East)
    } else {
        None
    }
}

const fn cursor_name_for_edge(edge: gtk::gdk::SurfaceEdge) -> &'static str {
    match edge {
        gtk::gdk::SurfaceEdge::NorthWest | gtk::gdk::SurfaceEdge::SouthEast => "nwse-resize",
        gtk::gdk::SurfaceEdge::NorthEast | gtk::gdk::SurfaceEdge::SouthWest => "nesw-resize",
        gtk::gdk::SurfaceEdge::North | gtk::gdk::SurfaceEdge::South => "ns-resize",
        _ => "ew-resize",
    }
}

/// Compute the new floating rectangle `(x, y, width, height)` when dragging the window by `(dx, dy)`.
#[must_use]
pub const fn compute_drag_rect(
    start_x: i64,
    start_y: i64,
    start_w: i64,
    start_h: i64,
    dx: i64,
    dy: i64,
) -> (i64, i64, i64, i64) {
    (start_x + dx, start_y + dy, start_w, start_h)
}

/// Compute the clamped floating rectangle `(x, y, width, height)` when resizing from `edge` by pointer delta
/// `(dx, dy)`, enforcing [`MIN_WIDTH`] and [`MIN_HEIGHT`] while keeping the opposite edge anchored.
#[must_use]
pub fn compute_resize_rect(
    edge: gtk::gdk::SurfaceEdge,
    start_x: i64,
    start_y: i64,
    start_w: i64,
    start_h: i64,
    dx: i64,
    dy: i64,
) -> (i64, i64, i64, i64) {
    let min_w = i64::from(MIN_WIDTH);
    let min_h = i64::from(MIN_HEIGHT);
    let mut x = start_x;
    let mut y = start_y;
    let mut w = start_w.max(min_w);
    let mut h = start_h.max(min_h);

    let moves_west = matches!(
        edge,
        gtk::gdk::SurfaceEdge::West | gtk::gdk::SurfaceEdge::NorthWest | gtk::gdk::SurfaceEdge::SouthWest
    );
    let moves_east = matches!(
        edge,
        gtk::gdk::SurfaceEdge::East | gtk::gdk::SurfaceEdge::NorthEast | gtk::gdk::SurfaceEdge::SouthEast
    );
    let moves_north = matches!(
        edge,
        gtk::gdk::SurfaceEdge::North | gtk::gdk::SurfaceEdge::NorthWest | gtk::gdk::SurfaceEdge::NorthEast
    );
    let moves_south = matches!(
        edge,
        gtk::gdk::SurfaceEdge::South | gtk::gdk::SurfaceEdge::SouthWest | gtk::gdk::SurfaceEdge::SouthEast
    );

    if moves_east {
        w = (start_w + dx).max(min_w);
    } else if moves_west {
        let right = start_x + start_w;
        w = (start_w - dx).max(min_w);
        x = right - w;
    }

    if moves_south {
        h = (start_h + dy).max(min_h);
    } else if moves_north {
        let bottom = start_y + start_h;
        h = (start_h - dy).max(min_h);
        y = bottom - h;
    }

    (x, y, w, h)
}

#[derive(Clone, Copy)]
enum DragMode {
    Move,
    Resize(gtk::gdk::SurfaceEdge),
}

struct ActiveWindowOp {
    address: String,
    mode: DragMode,
    start_x: i64,
    start_y: i64,
    start_w: i64,
    start_h: i64,
    cursor_x: i64,
    cursor_y: i64,
    last_apply: Option<Instant>,
}

struct KeyMonitor {
    source: Option<glib::SourceId>,
    _stream: Rc<RefCell<UnixStream>>,
}

struct Inner {
    window: gtk::Window,
    shell: gtk::Box,
    grip_header: gtk::Box,
    grip_center: gtk::Box,
    compact_layer_row: gtk::Box,
    title_label: gtk::Label,
    status_label: gtk::Label,
    mod_badge: gtk::Label,
    layer_box: gtk::Box,
    layer_buttons: Vec<(Layer, gtk::Button)>,
    layout_button: gtk::MenuButton,
    layout_popover: gtk::Popover,
    layout_items: Vec<(AlphaLayout, gtk::Button)>,
    flip_button: gtk::Button,
    position_button: gtk::MenuButton,
    position_popover: gtk::Popover,
    position_items: Vec<(OskStartPosition, gtk::Button)>,
    float_button: gtk::ToggleButton,
    card: FlipCard,
    keys_grid: gtk::Grid,
    key_buttons: RefCell<HashMap<u32, Vec<gtk::Button>>>,
    physical_down: RefCell<HashSet<u32>>,
    key_monitor: RefCell<Option<KeyMonitor>>,
    emoji_grid: gtk::FlowBox,
    emoji_top: gtk::Box,
    emoji_cats_box: gtk::Box,
    emoji_tones_box: gtk::Box,
    emoji_cat_labels: Vec<gtk::Label>,
    recent: RefCell<RecentStore>,
    state_dir: PathBuf,
    start_position: Cell<OskStartPosition>,
    form_factor: Cell<KeyboardFormFactor>,
    density: Cell<KeyboardDensity>,
    compact_header: Cell<bool>,
    emoji_cols: Cell<u32>,
    category: Cell<Category>,
    tone: Cell<SkinTone>,
    state: RefCell<KeyboardState>,
    vkb: RefCell<Option<VirtualKeyboard>>,
    outputs: Option<Outputs>,
    repeat_delay: RefCell<Option<glib::SourceId>>,
    repeat_tick: RefCell<Option<glib::SourceId>>,
    place_timer: RefCell<Option<glib::SourceId>>,
    last_target_addr: RefCell<Option<String>>,
    suppress_float_toggle: Cell<bool>,
    active_op: RefCell<Option<ActiveWindowOp>>,
    shown: Cell<bool>,
    _css: gtk::CssProvider,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(mut mon) = self.key_monitor.borrow_mut().take()
            && let Some(id) = mon.source.take()
        {
            id.remove();
        }
        let hypr = Hyprland::default();
        let _ = hypr.disable_osk_key_highlights();
        let _ = hypr.restore_dwindle_preserve_split();
    }
}

/// Resident native On-Screen Keyboard window (`Super+Ctrl+K`, tiled workspace window across the bottom by default
/// with 3D Emoji flip, Float/Tile toggle, and live physical keyboard visual highlights).
#[derive(Clone)]
pub struct OnScreenKeyboard {
    inner: Rc<Inner>,
}

struct GripWidgets {
    header: gtk::Box,
    center_group: gtk::Box,
    compact_layer_row: gtk::Box,
    title_label: gtk::Label,
    status_label: gtk::Label,
    mod_badge: gtk::Label,
    layer_box: gtk::Box,
    layer_buttons: Vec<(Layer, gtk::Button)>,
    layout_button: gtk::MenuButton,
    layout_popover: gtk::Popover,
    layout_items: Vec<(AlphaLayout, gtk::Button)>,
    flip_button: gtk::Button,
    position_button: gtk::MenuButton,
    position_popover: gtk::Popover,
    position_items: Vec<(OskStartPosition, gtk::Button)>,
    float_button: gtk::ToggleButton,
    dock_button: gtk::Button,
    close_button: gtk::Button,
}

struct EmojiFaceWidgets {
    face: gtk::Box,
    top: gtk::Box,
    cats_box: gtk::Box,
    tones_box: gtk::Box,
    grid: gtk::FlowBox,
    cat_buttons: Vec<(Category, gtk::ToggleButton)>,
    cat_labels: Vec<gtk::Label>,
    tone_buttons: Vec<(SkinTone, gtk::ToggleButton)>,
    abc_btn: gtk::Button,
    space_btn: gtk::Button,
    bs_btn: gtk::Button,
    enter_btn: gtk::Button,
}

fn build_layout_picker(
    initial_layout: AlphaLayout,
) -> (gtk::MenuButton, gtk::Popover, Vec<(AlphaLayout, gtk::Button)>) {
    let i18n = neodesk_core::i18n::current_strings();
    let menu_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["neodesk-osk-pos-menu"])
        .build();
    let mut items = Vec::with_capacity(AlphaLayout::ALL.len());
    for layout in AlphaLayout::ALL {
        let mut classes = vec!["neodesk-osk-pos-item"];
        if layout == initial_layout {
            classes.push("neodesk-osk-active");
        }
        let item =
            gtk::Button::builder().label(layout.label()).can_focus(false).focusable(false).css_classes(classes).build();
        item.update_property(&[gtk::accessible::Property::Label(&format!("Keyboard Layout {}", layout.label()))]);
        menu_box.append(&item);
        items.push((layout, item));
    }
    let popover = gtk::Popover::builder().child(&menu_box).autohide(true).build();
    let button = gtk::MenuButton::builder()
        .label(initial_layout.label())
        .popover(&popover)
        .tooltip_text(i18n.osk_layout_tooltip)
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label("Keyboard Layout")]);
    (button, popover, items)
}

fn build_position_picker(
    initial_position: OskStartPosition,
) -> (gtk::MenuButton, gtk::Popover, Vec<(OskStartPosition, gtk::Button)>) {
    let menu_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["neodesk-osk-pos-menu"])
        .build();
    let mut items = Vec::with_capacity(OskStartPosition::ALL.len());
    for pos in OskStartPosition::ALL {
        let mut classes = vec!["neodesk-osk-pos-item"];
        if pos == initial_position {
            classes.push("neodesk-osk-active");
        }
        let item =
            gtk::Button::builder().label(pos.label()).can_focus(false).focusable(false).css_classes(classes).build();
        item.update_property(&[gtk::accessible::Property::Label(&format!("Start Position {}", pos.label()))]);
        menu_box.append(&item);
        items.push((pos, item));
    }
    let popover = gtk::Popover::builder().child(&menu_box).autohide(true).build();
    let button = gtk::MenuButton::builder()
        .label(initial_position.label())
        .popover(&popover)
        .tooltip_text("Default Starting Position")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label("Starting Position")]);
    (button, popover, items)
}

fn build_chrome_button(label: &str, tooltip: &str, accessible: &str) -> gtk::Button {
    let btn = gtk::Button::builder()
        .label(label)
        .tooltip_text(tooltip)
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    btn.update_property(&[gtk::accessible::Property::Label(accessible)]);
    btn
}

fn build_osk_window(init_w: i32, init_h: i32) -> gtk::Window {
    let use_layer_shell = NeoDeskComp::from_env().is_some() && gtk4_layer_shell::is_supported();
    let window = gtk::Window::builder()
        .title(TITLE)
        .decorated(false)
        .resizable(!use_layer_shell)
        .focusable(false)
        .can_focus(false)
        .icon_name("input-keyboard-symbolic")
        .default_width(init_w)
        .default_height(init_h)
        .build();
    if use_layer_shell {
        window.init_layer_shell();
        window.set_namespace(Some("neodesk-osk"));
        // Settings, the launcher and the password prompt are on this layer; the compositor puts the keyboard above them.
        window.set_layer(ShellLayer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
    }
    window.set_size_request(MIN_WIDTH, MIN_HEIGHT);
    window.add_css_class("neodesk-surface");
    window.update_property(&[gtk::accessible::Property::Label(TITLE)]);
    window
}

fn apply_layer_position(window: &gtk::Window, pos: OskStartPosition, spec: OskPlacementSpec) {
    if !window.is_layer_window() {
        return;
    }
    let target_w = i32::try_from(spec.target_w).unwrap_or(MIN_WIDTH).max(MIN_WIDTH);
    let target_h = i32::try_from(spec.target_h).unwrap_or(DEFAULT_HEIGHT).max(MIN_HEIGHT);
    let mon_w = i32::try_from(spec.mon_w).unwrap_or(FALLBACK_MONITOR_W).max(MIN_WIDTH);
    let mon_h = i32::try_from(spec.mon_h).unwrap_or(FALLBACK_MONITOR_H).max(MIN_HEIGHT);
    let float_w = i32::try_from(spec.float_rect.2).unwrap_or(mon_w).max(MIN_WIDTH);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_margin(edge, 0);
    }
    match pos {
        OskStartPosition::Bottom => {
            window.set_anchor(Edge::Top, false);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_size_request(MIN_WIDTH, target_h);
            window.set_default_size(mon_w, target_h);
            window.set_exclusive_zone(target_h);
        }
        OskStartPosition::Top => {
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, false);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_size_request(MIN_WIDTH, target_h);
            window.set_default_size(mon_w, target_h);
            window.set_exclusive_zone(target_h);
        }
        OskStartPosition::Left => {
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, false);
            window.set_size_request(target_w, MIN_HEIGHT);
            window.set_default_size(target_w, mon_h);
            window.set_exclusive_zone(target_w);
        }
        OskStartPosition::Right => {
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, false);
            window.set_anchor(Edge::Right, true);
            window.set_size_request(target_w, MIN_HEIGHT);
            window.set_default_size(target_w, mon_h);
            window.set_exclusive_zone(target_w);
        }
        OskStartPosition::Floating => {
            window.set_anchor(Edge::Top, false);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, false);
            window.set_anchor(Edge::Right, false);
            window.set_margin(Edge::Bottom, FLOAT_GAP_PX);
            window.set_size_request(float_w, target_h);
            window.set_default_size(float_w, target_h);
            window.set_exclusive_zone(0);
        }
    }
}

fn build_layer_buttons() -> (gtk::Box, Vec<(Layer, gtk::Button)>) {
    let layer_box =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let mut layer_buttons = Vec::with_capacity(3);
    for layer in [Layer::Letters, Layer::Symbols, Layer::Function] {
        let btn = gtk::Button::builder()
            .label(layer.label())
            .can_focus(false)
            .focusable(false)
            .css_classes(["neodesk-osk-chrome-btn"])
            .build();
        btn.update_property(&[gtk::accessible::Property::Label(&format!("{} Layer", layer.label()))]);
        layer_box.append(&btn);
        layer_buttons.push((layer, btn));
    }
    (layer_box, layer_buttons)
}

fn build_grip_bar(initial_position: OskStartPosition, initial_layout: AlphaLayout) -> GripWidgets {
    let i18n = neodesk_core::i18n::current_strings();
    let grip = gtk::CenterBox::builder().hexpand(true).css_classes(["neodesk-osk-grip"]).build();
    let left_group =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
    let title_label = gtk::Label::builder()
        .label(i18n.osk_title)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .css_classes(["neodesk-osk-title"])
        .build();
    let mod_badge = gtk::Label::builder().visible(false).css_classes(["neodesk-osk-badge"]).build();
    let status_label = gtk::Label::builder()
        .label("Super+Ctrl+K")
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["neodesk-osk-status"])
        .build();
    left_group.append(&title_label);
    left_group.append(&mod_badge);
    left_group.append(&status_label);
    grip.set_start_widget(Some(&left_group));

    let center_group =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let (layer_box, layer_buttons) = build_layer_buttons();
    center_group.append(&layer_box);
    grip.set_center_widget(Some(&center_group));

    let right_group =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let (layout_button, layout_popover, layout_items) = build_layout_picker(initial_layout);
    let flip_button =
        build_chrome_button(i18n.osk_emoji_btn, "Flip to Emoji & Symbol Keyboard", "Flip to Emoji Keyboard");

    let (position_button, position_popover, position_items) = build_position_picker(initial_position);

    let float_button = gtk::ToggleButton::builder()
        .label(i18n.osk_float_btn)
        .active(initial_position == OskStartPosition::Floating)
        .tooltip_text("Toggle Floating or Tiled in Workspace")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    float_button.update_property(&[gtk::accessible::Property::Label("Toggle Floating Window")]);

    let dock_button = build_chrome_button(
        i18n.osk_dock_btn,
        "Snap Keyboard to Default Starting Position",
        "Dock Keyboard to Default Position",
    );

    let close_button = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(i18n.osk_hide_tooltip)
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    close_button.update_property(&[gtk::accessible::Property::Label("Hide Keyboard")]);

    right_group.append(&layout_button);
    right_group.append(&flip_button);
    right_group.append(&position_button);
    right_group.append(&float_button);
    right_group.append(&dock_button);
    right_group.append(&close_button);
    grip.set_end_widget(Some(&right_group));

    let header = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
    let handle_pill = gtk::Box::builder().halign(gtk::Align::Center).css_classes(["neodesk-osk-handle-pill"]).build();
    let compact_layer_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::Center)
        .visible(false)
        .css_classes(["neodesk-osk-compact-layers"])
        .build();
    header.append(&handle_pill);
    header.append(&grip);
    header.append(&compact_layer_row);
    GripWidgets {
        header,
        center_group,
        compact_layer_row,
        title_label,
        status_label,
        mod_badge,
        layer_box,
        layer_buttons,
        layout_button,
        layout_popover,
        layout_items,
        flip_button,
        position_button,
        position_popover,
        position_items,
        float_button,
        dock_button,
        close_button,
    }
}

impl OnScreenKeyboard {
    /// Construct the hidden themed On-Screen Keyboard window with its 3D Emoji flip face.
    #[must_use]
    pub fn new(dirs: &XdgDirs, outputs: Option<Outputs>, reduced_motion: bool) -> Self {
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);
        let (_, _, init_w, init_h) = active_bottom_rect(outputs.as_ref());

        let window = build_osk_window(init_w, init_h);

        let shell = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["neodesk-glass", "neodesk-osk-shell"])
            .build();

        let state_dir = dirs.state_dir();
        let initial_position = load_start_position(&state_dir);
        let initial_layout = load_alpha_layout(&state_dir);
        let grip = build_grip_bar(initial_position, initial_layout);
        shell.append(&grip.header);

        let keys_grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .row_spacing(0)
            .column_spacing(0)
            .hexpand(true)
            .vexpand(true)
            .build();

        let recent = RecentStore::load(&state_dir);
        let initial_cat = if recent.items().is_empty() { Category::Smileys } else { Category::Recent };
        let emoji = build_emoji_face(initial_cat);

        let card = FlipCard::new(&keys_grid, &emoji.face);
        card.set_reduced_motion(reduced_motion);
        card.set_hexpand(true);
        card.set_vexpand(true);
        shell.append(&card);
        window.set_child(Some(&shell));

        let osk = Self {
            inner: Rc::new(Inner {
                window,
                shell,
                grip_header: grip.header,
                grip_center: grip.center_group,
                compact_layer_row: grip.compact_layer_row,
                title_label: grip.title_label,
                status_label: grip.status_label,
                mod_badge: grip.mod_badge,
                layer_box: grip.layer_box,
                layer_buttons: grip.layer_buttons,
                layout_button: grip.layout_button,
                layout_popover: grip.layout_popover,
                layout_items: grip.layout_items,
                flip_button: grip.flip_button,
                position_button: grip.position_button,
                position_popover: grip.position_popover,
                position_items: grip.position_items,
                float_button: grip.float_button.clone(),
                card,
                keys_grid,
                key_buttons: RefCell::new(HashMap::new()),
                physical_down: RefCell::new(HashSet::new()),
                key_monitor: RefCell::new(None),
                emoji_grid: emoji.grid,
                emoji_top: emoji.top,
                emoji_cats_box: emoji.cats_box,
                emoji_tones_box: emoji.tones_box,
                emoji_cat_labels: emoji.cat_labels,
                recent: RefCell::new(recent),
                state_dir,
                start_position: Cell::new(initial_position),
                form_factor: Cell::new(KeyboardFormFactor::Landscape),
                density: Cell::new(KeyboardDensity::Regular),
                compact_header: Cell::new(false),
                emoji_cols: Cell::new(14),
                category: Cell::new(initial_cat),
                tone: Cell::new(SkinTone::Default),
                state: RefCell::new(KeyboardState { alpha_layout: initial_layout, ..KeyboardState::default() }),
                vkb: RefCell::new(None),
                outputs,
                repeat_delay: RefCell::new(None),
                repeat_tick: RefCell::new(None),
                place_timer: RefCell::new(None),
                last_target_addr: RefCell::new(None),
                suppress_float_toggle: Cell::new(false),
                active_op: RefCell::new(None),
                shown: Cell::new(false),
                _css: css,
            }),
        };

        osk.wire_dimension_adaptation();
        osk.wire_window_resize();
        osk.wire_grip_drag();
        osk.wire_chrome(&grip.float_button, &grip.dock_button, &grip.close_button);
        osk.wire_emoji_face(
            &emoji.cat_buttons,
            &emoji.tone_buttons,
            &emoji.abc_btn,
            &emoji.space_btn,
            &emoji.bs_btn,
            &emoji.enter_btn,
        );
        osk.apply_dimensions(init_w, init_h);
        osk.rebuild_keys();
        osk.populate_emoji();
        osk
    }

    /// Update reduced-motion preference for the 3D card flip.
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.inner.card.set_reduced_motion(reduced);
    }

    /// Whether the Emoji & Symbol back face is currently showing.
    #[must_use]
    pub fn showing_emoji(&self) -> bool {
        self.inner.card.showing_back()
    }

    /// Flip the 3D card between the QWERTY keyboard face and the Emoji & Symbol keyboard face.
    ///
    /// Returns `true` when flipping to the Emoji face, or `false` when flipping back to the keyboard face.
    #[must_use]
    pub fn flip(&self) -> bool {
        self.cancel_repeat();
        let target_emoji = !self.inner.card.showing_back();
        if target_emoji {
            self.populate_emoji();
        }
        self.inner.card.flip();
        self.sync_face_chrome(target_emoji);
        target_emoji
    }

    /// Configured default starting position (`Bottom`, `Top`, `Left`, `Right`, or `Floating`).
    #[must_use]
    pub fn start_position(&self) -> OskStartPosition {
        self.inner.start_position.get()
    }

    /// Configured alphabetic layout (`QWERTY`, `AZERTY`, `QWERTZ`, `Dvorak`, or `Colemak`).
    #[must_use]
    pub fn alpha_layout(&self) -> AlphaLayout {
        self.inner.state.borrow().alpha_layout
    }

    /// Switch alphabetic layout live, persist it to `keyboard.json`, and redraw keys immediately.
    pub fn set_alpha_layout(&self, layout: AlphaLayout) {
        self.inner.state.borrow_mut().alpha_layout = layout;
        save_keyboard_state(&self.inner.state_dir, self.start_position(), layout);
        self.inner.layout_button.set_label(layout.label());
        for &(item_layout, ref btn) in &self.inner.layout_items {
            if item_layout == layout {
                btn.add_css_class("neodesk-osk-active");
            } else {
                btn.remove_css_class("neodesk-osk-active");
            }
        }
        self.inner.status_label.set_label(&format!("Layout: {}", layout.label()));
        self.rebuild_keys();
    }

    /// Persist a new default starting position and, if currently open, snap straight into it.
    pub fn set_start_position(&self, pos: OskStartPosition) {
        self.inner.start_position.set(pos);
        save_keyboard_state(&self.inner.state_dir, pos, self.alpha_layout());
        self.inner.position_button.set_label(pos.label());
        for &(item_pos, ref btn) in &self.inner.position_items {
            if item_pos == pos {
                btn.add_css_class("neodesk-osk-active");
            } else {
                btn.remove_css_class("neodesk-osk-active");
            }
        }
        self.inner.status_label.set_label(&format!("Default: {}", pos.label()));
        let spec = self.placement_spec(pos);
        if self.inner.window.is_layer_window() {
            if self.inner.shown.get() {
                self.set_float_button_state(pos == OskStartPosition::Floating);
                apply_layer_position(&self.inner.window, pos, spec);
            }
            return;
        }
        let hypr = Hyprland::default();
        let _ = hypr.ensure_osk_window_rule_for_position(TITLE, pos, Some(spec.float_rect));
        if self.inner.shown.get() {
            self.set_float_button_state(pos == OskStartPosition::Floating);
            self.schedule_placement(pos);
        }
    }

    /// Snap the keyboard window back to the user's configured default starting position.
    pub fn dock_to_default_position(&self) {
        let pos = self.start_position();
        self.set_float_button_state(pos == OskStartPosition::Floating);
        if self.inner.window.is_layer_window() {
            let spec = self.placement_spec(pos);
            apply_layer_position(&self.inner.window, pos, spec);
        } else {
            self.schedule_placement(pos);
        }
        self.inner.status_label.set_label(&format!("Docked: {}", pos.label()));
    }

    /// Snap the keyboard window back to its configured starting position.
    pub fn dock_to_bottom(&self) {
        self.dock_to_default_position();
    }

    fn set_float_button_state(&self, floating: bool) {
        self.inner.suppress_float_toggle.set(true);
        self.inner.float_button.set_active(floating);
        self.inner.suppress_float_toggle.set(false);
    }

    fn placement_spec(&self, pos: OskStartPosition) -> OskPlacementSpec {
        let (mon_x, mon_y, mon_w, mon_h) = active_monitor_rect(self.inner.outputs.as_ref());
        let target_h = default_height_for_monitor(mon_w, mon_h);
        let target_w = default_side_width_for_monitor(mon_w);
        let float_w = (mon_w.max(MIN_WIDTH) - FLOAT_GAP_PX * 2).max(MIN_WIDTH);
        let float_x = mon_x + ((mon_w - float_w) / 2).max(0);
        let float_y = (mon_y + (mon_h - target_h).max(0) - FLOAT_GAP_PX).max(mon_y);
        OskPlacementSpec {
            position: pos,
            mon_x: i64::from(mon_x),
            mon_y: i64::from(mon_y),
            mon_w: i64::from(mon_w),
            mon_h: i64::from(mon_h),
            target_w: i64::from(target_w),
            target_h: i64::from(target_h),
            float_rect: (i64::from(float_x), i64::from(float_y), i64::from(float_w), i64::from(target_h)),
        }
    }

    /// Adapt key grid layout (`Landscape` / `Portrait` / `PortraitTall`), spacing, header bar wrapping, and emoji
    /// grid columns to the live surface dimensions `(width, height)`.
    pub fn apply_dimensions(&self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        let next_form = KeyboardFormFactor::for_dimensions(width, height);
        let next_density = KeyboardDensity::for_dimensions(width, height);
        let next_compact_header = width < COMPACT_HEADER_MAX_W;
        let show_title = width >= TITLE_MIN_W;
        let show_status = width >= STATUS_MIN_W;
        let next_emoji_cols = emoji_columns_for_width(width);

        self.inner.title_label.set_visible(show_title);
        self.inner.status_label.set_visible(show_status);

        if next_density != self.inner.density.get() {
            self.inner.density.set(next_density);
            self.inner.shell.remove_css_class("neodesk-osk-compact");
            self.inner.shell.remove_css_class("neodesk-osk-spacious");
            match next_density {
                KeyboardDensity::Compact => {
                    self.inner.shell.add_css_class("neodesk-osk-compact");
                }
                KeyboardDensity::Regular => {}
                KeyboardDensity::Spacious => {
                    self.inner.shell.add_css_class("neodesk-osk-spacious");
                }
            }
        }

        if next_compact_header != self.inner.compact_header.get() {
            self.inner.compact_header.set(next_compact_header);
            if next_compact_header {
                if self.inner.layer_box.parent().is_some_and(|p| p == self.inner.grip_center) {
                    self.inner.grip_center.remove(&self.inner.layer_box);
                }
                if self.inner.layer_box.parent().is_none() {
                    self.inner.compact_layer_row.append(&self.inner.layer_box);
                }
                self.inner.emoji_top.set_orientation(gtk::Orientation::Vertical);
                self.inner.emoji_cats_box.set_homogeneous(true);
                self.inner.emoji_cats_box.set_spacing(2);
                self.inner.emoji_tones_box.set_halign(gtk::Align::Center);
            } else {
                if self.inner.layer_box.parent().is_some_and(|p| p == self.inner.compact_layer_row) {
                    self.inner.compact_layer_row.remove(&self.inner.layer_box);
                }
                if self.inner.layer_box.parent().is_none() {
                    self.inner.grip_center.append(&self.inner.layer_box);
                }
                self.inner.emoji_top.set_orientation(gtk::Orientation::Horizontal);
                self.inner.emoji_cats_box.set_homogeneous(false);
                self.inner.emoji_cats_box.set_spacing(4);
                self.inner.emoji_tones_box.set_halign(gtk::Align::End);
            }
            self.inner.compact_layer_row.set_visible(next_compact_header && !self.showing_emoji());
            self.sync_face_chrome(self.showing_emoji());
        }

        if next_emoji_cols != self.inner.emoji_cols.get() {
            self.inner.emoji_cols.set(next_emoji_cols);
            self.inner.emoji_grid.set_min_children_per_line(next_emoji_cols.min(6));
            self.inner.emoji_grid.set_max_children_per_line(next_emoji_cols);
        }
        let show_cat_text = width >= 1040;
        for lbl in &self.inner.emoji_cat_labels {
            lbl.set_visible(show_cat_text);
        }

        let portrait_generous = next_form == KeyboardFormFactor::PortraitTall && height >= PORTRAIT_GENEROUS_HEIGHT;
        let landscape_capped = next_form == KeyboardFormFactor::Landscape && height >= LANDSCAPE_CAP_HEIGHT;
        if portrait_generous {
            self.inner.shell.add_css_class("neodesk-osk-portrait-generous");
        } else {
            self.inner.shell.remove_css_class("neodesk-osk-portrait-generous");
        }
        if landscape_capped {
            self.inner.shell.add_css_class("neodesk-osk-landscape-capped");
        } else {
            self.inner.shell.remove_css_class("neodesk-osk-landscape-capped");
        }

        let center_vertically = next_form == KeyboardFormFactor::PortraitTall || landscape_capped;
        self.inner.keys_grid.set_valign(if center_vertically { gtk::Align::Center } else { gtk::Align::Fill });

        if next_form != self.inner.form_factor.get() {
            self.inner.form_factor.set(next_form);
            if next_form == KeyboardFormFactor::PortraitTall {
                self.inner.shell.add_css_class("neodesk-osk-portrait-tall");
            } else {
                self.inner.shell.remove_css_class("neodesk-osk-portrait-tall");
            }
            self.rebuild_keys();
        }
    }

    fn wire_dimension_adaptation(&self) {
        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_realize(move |win| {
            let Some(surface) = win.surface() else { return };
            let weak_layout = weak.clone();
            surface.connect_layout(move |surf, width, height| {
                let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((width, height), |mon| {
                    let g = mon.geometry();
                    let mw = g.width().max(MIN_WIDTH);
                    let mh = g.height().max(MIN_HEIGHT);
                    (width.min(mw), height.min(mh))
                });
                Self::with(&weak_layout, |this| {
                    this.apply_dimensions(eff_w, eff_h);
                });
            });
        });
    }

    /// Toggle visibility, returning whether the keyboard is now open.
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.shown.get() {
            self.hide();
            false
        } else {
            self.open();
            true
        }
    }

    /// Show the on-screen keyboard directly at the user's configured default starting position and connect virtual input.
    pub fn open(&self) {
        self.cancel_placement();
        let pos = self.start_position();
        let spec = self.placement_spec(pos);
        let is_layer = self.inner.window.is_layer_window();
        if !is_layer {
            let hypr = Hyprland::default();
            if let Ok(Some(addr)) = hypr.active_non_title_window(TITLE) {
                self.inner.last_target_addr.replace(Some(addr));
            }
            let default_ratio =
                compute_tiled_default_split_ratio(pos, spec.mon_w, spec.mon_h, spec.target_w, spec.target_h);
            let _ = hypr.ensure_osk_window_rule_for_position(TITLE, pos, Some(spec.float_rect));
            let _ = hypr.prepare_osk_open(pos, default_ratio);
        }
        if self.inner.vkb.borrow().is_none() {
            match VirtualKeyboard::connect() {
                Ok(vkb) => {
                    self.inner.vkb.replace(Some(vkb));
                }
                Err(err) => {
                    glib::g_warning!("neodesk-shell", "on-screen keyboard virtual input unavailable: {err}");
                    self.inner.status_label.set_label("Virtual Keyboard Unavailable");
                }
            }
        }
        let (init_w, init_h) = match pos {
            OskStartPosition::Left | OskStartPosition::Right => (
                i32::try_from(spec.target_w).unwrap_or(MIN_WIDTH),
                i32::try_from(spec.mon_h).unwrap_or(FALLBACK_MONITOR_H),
            ),
            OskStartPosition::Floating => (
                i32::try_from(spec.float_rect.2).unwrap_or(FALLBACK_MONITOR_W),
                i32::try_from(spec.float_rect.3).unwrap_or(DEFAULT_HEIGHT),
            ),
            OskStartPosition::Bottom | OskStartPosition::Top => (
                i32::try_from(spec.mon_w).unwrap_or(FALLBACK_MONITOR_W),
                i32::try_from(spec.target_h).unwrap_or(DEFAULT_HEIGHT),
            ),
        };
        if is_layer {
            apply_layer_position(&self.inner.window, pos, spec);
        } else {
            self.inner.window.set_default_size(init_w, init_h);
        }
        self.set_float_button_state(pos == OskStartPosition::Floating);
        self.apply_dimensions(init_w, init_h);
        self.rebuild_keys();
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();
        if !is_layer {
            self.schedule_placement(pos);
            self.start_physical_key_monitor();
        }
    }

    /// Hide the on-screen keyboard, cancel any auto-repeat, restore dwindle split preference, and release virtual
    /// input so remaining tiled windows on the workspace expand back cleanly.
    pub fn hide(&self) {
        self.cancel_repeat();
        self.cancel_placement();
        self.stop_physical_key_monitor();
        self.inner.active_op.replace(None);
        self.inner.state.borrow_mut().reset_modifiers();
        self.inner.shown.set(false);
        if self.inner.window.is_layer_window() {
            self.inner.window.set_exclusive_zone(0);
        }
        self.inner.window.set_visible(false);
        self.inner.card.show_front();
        self.sync_face_chrome(false);
        self.inner.vkb.replace(None);
        if !self.inner.window.is_layer_window() {
            let _ = Hyprland::default().restore_dwindle_preserve_split();
        }
    }

    fn cancel_placement(&self) {
        if let Some(id) = self.inner.place_timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// Ensure keyboard focus is on the target app window (not the OSK itself) before emitting virtual keystrokes.
    fn ensure_target_focused(&self) {
        if self.inner.window.is_layer_window() {
            return;
        }
        let preferred = self.inner.last_target_addr.borrow().clone();
        if let Ok(Some(addr)) = Hyprland::default().focus_last_non_title_window(TITLE, preferred.as_deref()) {
            self.inner.last_target_addr.replace(Some(addr));
        }
    }

    /// Highlight or clear the on-screen key matching physical Linux evdev `code` as a live visual typing aide.
    pub fn set_physical_key_highlight(&self, code: u32, pressed: bool) {
        let canonical = canonical_evdev_for_highlight(code);
        let mut down = self.inner.physical_down.borrow_mut();
        if pressed {
            down.insert(canonical);
        } else {
            down.remove(&canonical);
        }
        drop(down);
        if let Some(buttons) = self.inner.key_buttons.borrow().get(&canonical) {
            for btn in buttons {
                if pressed {
                    btn.add_css_class("neodesk-osk-phys");
                } else {
                    btn.remove_css_class("neodesk-osk-phys");
                }
            }
        }
    }

    fn start_physical_key_monitor(&self) {
        self.stop_physical_key_monitor();
        let Some(socket_path) = hyprland_socket2_path() else { return };
        if Hyprland::default().enable_osk_key_highlights().is_err() {
            return;
        }
        let Ok(stream) = UnixStream::connect(socket_path) else {
            let _ = Hyprland::default().disable_osk_key_highlights();
            return;
        };
        if stream.set_nonblocking(true).is_err() {
            let _ = Hyprland::default().disable_osk_key_highlights();
            return;
        }
        let fd = stream.as_raw_fd();
        let stream_rc = Rc::new(RefCell::new(stream));
        let stream_cb = Rc::clone(&stream_rc);
        let pending = RefCell::new(String::new());
        let weak = Rc::downgrade(&self.inner);
        let source = glib_unix::unix_fd_add_local(
            fd,
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, cond| {
                let Some(inner) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if cond.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) {
                    return glib::ControlFlow::Break;
                }
                let mut buf = [0_u8; 2048];
                let mut eof = false;
                loop {
                    match stream_cb.borrow_mut().read(&mut buf) {
                        Ok(0) => {
                            eof = true;
                            break;
                        }
                        Ok(n) => {
                            pending.borrow_mut().push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                        Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => {
                            eof = true;
                            break;
                        }
                    }
                }
                let this = Self { inner };
                let mut line_buf = pending.borrow_mut();
                while let Some(nl) = line_buf.find('\n') {
                    let line: String = line_buf.drain(..=nl).collect();
                    if let Some((code, pressed)) = parse_osk_key_event(&line) {
                        this.set_physical_key_highlight(code, pressed);
                    }
                }
                if eof { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
            },
        );
        self.inner.key_monitor.replace(Some(KeyMonitor { source: Some(source), _stream: stream_rc }));
    }

    fn stop_physical_key_monitor(&self) {
        if let Some(mut mon) = self.inner.key_monitor.borrow_mut().take()
            && let Some(id) = mon.source.take()
        {
            id.remove();
        }
        let _ = Hyprland::default().disable_osk_key_highlights();
        self.inner.physical_down.borrow_mut().clear();
        for buttons in self.inner.key_buttons.borrow().values() {
            for btn in buttons {
                btn.remove_css_class("neodesk-osk-phys");
            }
        }
    }

    /// Verify the Hyprland window landed cleanly at `pos` once mapped, immediately restoring `default_split_ratio`
    /// and falling back to root-split adjustment only if needed (e.g. multi-window workspaces or live docking).
    fn schedule_placement(&self, pos: OskStartPosition) {
        self.cancel_placement();
        let spec = self.placement_spec(pos);
        let prev = self.inner.last_target_addr.borrow().clone();
        if Hyprland::default().tile_window_to_position_by_title(TITLE, spec, prev.as_deref()) == Ok(true) {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        let attempts = Cell::new(0_u32);
        let id = glib::timeout_add_local(Duration::from_millis(PLACE_POLL_MS), move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !inner.shown.get() {
                let _ = inner.place_timer.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let this = Self { inner };
            let next = attempts.get() + 1;
            attempts.set(next);
            let prev_now = this.inner.last_target_addr.borrow().clone();
            let placed =
                Hyprland::default().tile_window_to_position_by_title(TITLE, spec, prev_now.as_deref()) == Ok(true);
            if placed || next >= PLACE_MAX_ATTEMPTS {
                if !placed {
                    let _ = Hyprland::default().restore_dwindle_split_ratio();
                }
                let _ = this.inner.place_timer.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        self.inner.place_timer.replace(Some(id));
    }

    /// Underlying window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Handle a warm-socket `keyboard` request (`toggle`, `open`, `close`, `flip`, `emoji`, `dock`, `position`).
    ///
    /// # Errors
    /// Returns an error if the action or position value is unknown.
    pub fn handle_request(&self, action: &str, position: Option<&str>) -> Result<serde_json::Value, String> {
        match action {
            "" | "toggle" => Ok(serde_json::json!({"open": self.toggle(), "emoji": self.showing_emoji()})),
            "open" => {
                self.open();
                Ok(serde_json::json!({"open": true, "emoji": self.showing_emoji()}))
            }
            "close" => {
                self.hide();
                Ok(serde_json::json!({"open": false, "emoji": false}))
            }
            "flip" => {
                if !self.inner.shown.get() {
                    self.open();
                }
                let emoji = self.flip();
                Ok(serde_json::json!({"open": true, "emoji": emoji}))
            }
            "emoji" => {
                if !self.inner.shown.get() {
                    self.open();
                }
                if !self.showing_emoji() {
                    let _ = self.flip();
                }
                Ok(serde_json::json!({"open": true, "emoji": true}))
            }
            "dock" => {
                if !self.inner.shown.get() {
                    self.open();
                }
                self.dock_to_default_position();
                Ok(serde_json::json!({"open": true, "docked": true}))
            }
            "position" => {
                if let Some(raw) = position.filter(|s| !s.trim().is_empty()) {
                    let parsed = OskStartPosition::parse(raw).ok_or_else(|| {
                        format!(
                            "keyboard: unknown position {} (bottom, top, left, right, floating)",
                            neodesk_core::pyrepr::string(raw)
                        )
                    })?;
                    self.set_start_position(parsed);
                }
                Ok(serde_json::json!({
                    "open": self.inner.shown.get(),
                    "emoji": self.showing_emoji(),
                    "position": self.start_position().as_str(),
                }))
            }
            other => Err(format!(
                "keyboard: unknown action {} (toggle, open, close, flip, emoji, dock, position)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }

    fn wire_window_resize(&self) {
        // Update hover cursor on borders & corners so users immediately see it resizes like any normal window.
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_motion = Rc::downgrade(&self.inner);
        motion.connect_motion(move |_, x, y| {
            Self::with(&weak_motion, |this| {
                if this.inner.active_op.borrow().is_some() {
                    return;
                }
                let w = f64::from(this.inner.window.width());
                let h = f64::from(this.inner.window.height());
                let cursor = resize_edge_at(x, y, w, h)
                    .map(|edge| gtk::gdk::Cursor::from_name(cursor_name_for_edge(edge), None));
                this.inner.window.set_cursor(cursor.flatten().as_ref());
            });
        });
        let weak_leave = Rc::downgrade(&self.inner);
        motion.connect_leave(move |_| {
            Self::with(&weak_leave, |this| {
                if this.inner.active_op.borrow().is_none() {
                    this.inner.window.set_cursor(None);
                }
            });
        });
        self.inner.window.add_controller(motion);

        // Initiate interactive 8-edge/corner resize on primary drag along any border or corner.
        // Hyprland ignores `xdg_toplevel::resize` on `no_focus` windows, so we drive Hyprland directly via
        // `snap_window` using global `cursorpos` deltas, falling back to `toplevel.begin_resize` elsewhere.
        let resize_drag =
            gtk::GestureDrag::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak_begin = Rc::downgrade(&self.inner);
        resize_drag.connect_drag_begin(move |gesture, x, y| {
            Self::with(&weak_begin, |this| {
                let w = f64::from(this.inner.window.width());
                let h = f64::from(this.inner.window.height());
                let Some(edge) = resize_edge_at(x, y, w, h) else { return };
                // When tiled in Hyprland, Hyprland owns tiled split resizing (Super+RMB); only hijack borders when
                // floating or running on a non-Hyprland Wayland compositor.
                if let Ok(Some(geom)) = Hyprland::default().window_geometry_by_title(TITLE)
                    && !geom.floating
                {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                if this.begin_hyprland_op(DragMode::Resize(edge)) {
                    let cursor = gtk::gdk::Cursor::from_name(cursor_name_for_edge(edge), None);
                    this.inner.window.set_cursor(cursor.as_ref());
                    return;
                }
                let Some(surface) = this.inner.window.surface() else { return };
                let Ok(toplevel) = surface.downcast::<gtk::gdk::Toplevel>() else { return };
                let device = gesture.current_event_device();
                let timestamp = gesture.current_event_time();
                toplevel.begin_resize(edge, device.as_ref(), 1, x, y, timestamp);
            });
        });
        let weak_update = Rc::downgrade(&self.inner);
        resize_drag.connect_drag_update(move |_, _, _| {
            Self::with(&weak_update, |this| this.apply_active_op(false));
        });
        let weak_end = Rc::downgrade(&self.inner);
        resize_drag.connect_drag_end(move |_, _, _| {
            Self::with(&weak_end, Self::finish_active_op);
        });
        self.inner.window.add_controller(resize_drag);
    }

    fn wire_grip_drag(&self) {
        // Drag anywhere on the grip bar (outside its buttons) to move the keyboard like any normal window.
        let move_drag = gtk::GestureDrag::builder().button(1).build();
        let weak_begin = Rc::downgrade(&self.inner);
        move_drag.connect_drag_begin(move |gesture, x, y| {
            Self::with(&weak_begin, |this| {
                if this.inner.active_op.borrow().is_some() || is_inside_button(&this.inner.grip_header, x, y) {
                    return;
                }
                if this.begin_hyprland_op(DragMode::Move) {
                    let cursor = gtk::gdk::Cursor::from_name("grabbing", None);
                    this.inner.window.set_cursor(cursor.as_ref());
                    return;
                }
                let Some(surface) = this.inner.window.surface() else { return };
                let Ok(toplevel) = surface.downcast::<gtk::gdk::Toplevel>() else { return };
                let Some(device) = gesture.current_event_device() else { return };
                let timestamp = gesture.current_event_time();
                toplevel.begin_move(&device, 1, x, y, timestamp);
            });
        });
        let weak_update = Rc::downgrade(&self.inner);
        move_drag.connect_drag_update(move |_, _, _| {
            Self::with(&weak_update, |this| this.apply_active_op(false));
        });
        let weak_end = Rc::downgrade(&self.inner);
        move_drag.connect_drag_end(move |_, _, _| {
            Self::with(&weak_end, Self::finish_active_op);
        });
        self.inner.grip_header.add_controller(move_drag);

        // Double-clicking the grip bar snaps the keyboard back across the bottom of the screen.
        let dbl_click = gtk::GestureClick::builder().button(1).build();
        let weak_dbl = Rc::downgrade(&self.inner);
        dbl_click.connect_pressed(move |_, n_press, x, y| {
            if n_press == 2 {
                Self::with(&weak_dbl, |this| {
                    if !is_inside_button(&this.inner.grip_header, x, y) {
                        this.dock_to_bottom();
                    }
                });
            }
        });
        self.inner.grip_header.add_controller(dbl_click);
    }

    fn begin_hyprland_op(&self, mode: DragMode) -> bool {
        let hypr = Hyprland::default();
        let Ok(Some(geom)) = hypr.window_geometry_by_title(TITLE) else { return false };
        if !geom.floating {
            return false;
        }
        let Ok((cursor_x, cursor_y)) = hypr.cursor_pos() else { return false };
        self.cancel_placement();
        self.inner.active_op.replace(Some(ActiveWindowOp {
            address: geom.address,
            mode,
            start_x: geom.x,
            start_y: geom.y,
            start_w: geom.width.max(i64::from(MIN_WIDTH)),
            start_h: geom.height.max(i64::from(MIN_HEIGHT)),
            cursor_x,
            cursor_y,
            last_apply: None,
        }));
        true
    }

    fn apply_active_op(&self, force: bool) {
        let mut slot = self.inner.active_op.borrow_mut();
        let Some(op) = slot.as_mut() else { return };
        if !force
            && let Some(prev) = op.last_apply
            && prev.elapsed() < Duration::from_millis(DRAG_THROTTLE_MS)
        {
            return;
        }
        let hypr = Hyprland::default();
        let Ok((cur_x, cur_y)) = hypr.cursor_pos() else { return };
        let dx = cur_x - op.cursor_x;
        let dy = cur_y - op.cursor_y;
        op.last_apply = Some(Instant::now());

        match op.mode {
            DragMode::Move => {
                let rect = compute_drag_rect(op.start_x, op.start_y, op.start_w, op.start_h, dx, dy);
                let _ = hypr.move_window_by_address(&op.address, rect.0, rect.1);
            }
            DragMode::Resize(edge) => {
                let rect = compute_resize_rect(edge, op.start_x, op.start_y, op.start_w, op.start_h, dx, dy);
                let _ = hypr.snap_window(&op.address, true, rect.0, rect.1, rect.2, rect.3);
            }
        }
    }

    fn finish_active_op(&self) {
        if self.inner.active_op.borrow().is_some() {
            self.apply_active_op(true);
            self.inner.active_op.replace(None);
            self.inner.window.set_cursor(None);
        }
    }

    fn wire_chrome(&self, float_button: &gtk::ToggleButton, dock_button: &gtk::Button, close_button: &gtk::Button) {
        for &(layer, ref btn) in &self.inner.layer_buttons {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                Self::with(&weak, |this| {
                    this.cancel_repeat();
                    this.inner.state.borrow_mut().set_layer(layer);
                    this.rebuild_keys();
                });
            });
        }

        let weak = Rc::downgrade(&self.inner);
        self.inner.flip_button.connect_clicked(move |_| {
            Self::with(&weak, |this| {
                let _ = this.flip();
            });
        });

        for &(layout, ref btn) in &self.inner.layout_items {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                Self::with(&weak, |this| {
                    this.inner.layout_popover.popdown();
                    this.set_alpha_layout(layout);
                });
            });
        }

        for &(pos, ref btn) in &self.inner.position_items {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                Self::with(&weak, |this| {
                    this.inner.position_popover.popdown();
                    this.set_start_position(pos);
                });
            });
        }

        let weak = Rc::downgrade(&self.inner);
        float_button.connect_toggled(move |btn| {
            let want_float = btn.is_active();
            Self::with(&weak, |this| {
                if this.inner.suppress_float_toggle.get() {
                    return;
                }
                if this.inner.window.is_layer_window() {
                    let target_pos = if want_float {
                        OskStartPosition::Floating
                    } else if this.start_position().is_tiled() {
                        this.start_position()
                    } else {
                        OskStartPosition::Bottom
                    };
                    let spec = this.placement_spec(target_pos);
                    apply_layer_position(&this.inner.window, target_pos, spec);
                    this.inner.status_label.set_label(if want_float { "Floating Window" } else { "Docked to Edge" });
                    return;
                }
                let hypr = Hyprland::default();
                if let Ok(Some(now_floating)) = hypr.toggle_float_by_title(TITLE) {
                    if now_floating != want_float {
                        this.set_float_button_state(now_floating);
                    }
                    if now_floating {
                        this.inner.status_label.set_label("Floating Window");
                    } else {
                        let tiled_pos = if this.start_position().is_tiled() {
                            this.start_position()
                        } else {
                            OskStartPosition::Bottom
                        };
                        this.schedule_placement(tiled_pos);
                        this.inner.status_label.set_label("Tiled in Workspace");
                    }
                } else {
                    this.inner.status_label.set_label(if want_float {
                        "Floating Window"
                    } else {
                        "Tiled in Workspace"
                    });
                }
            });
        });

        let weak = Rc::downgrade(&self.inner);
        dock_button.connect_clicked(move |_| {
            Self::with(&weak, Self::dock_to_bottom);
        });

        let weak = Rc::downgrade(&self.inner);
        close_button.connect_clicked(move |_| {
            Self::with(&weak, Self::hide);
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::hide);
            glib::Propagation::Stop
        });
    }

    fn wire_emoji_face(
        &self,
        cat_buttons: &[(Category, gtk::ToggleButton)],
        tone_buttons: &[(SkinTone, gtk::ToggleButton)],
        back_abc_btn: &gtk::Button,
        back_space_btn: &gtk::Button,
        back_bs_btn: &gtk::Button,
        back_enter_btn: &gtk::Button,
    ) {
        for &(cat, ref btn) in cat_buttons {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    Self::with(&weak, |this| {
                        this.inner.category.set(cat);
                        this.populate_emoji();
                    });
                }
            });
        }

        for &(tone, ref btn) in tone_buttons {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    Self::with(&weak, |this| {
                        this.inner.tone.set(tone);
                        this.populate_emoji();
                    });
                }
            });
        }

        let weak = Rc::downgrade(&self.inner);
        back_abc_btn.connect_clicked(move |_| {
            Self::with(&weak, |this| {
                let _ = this.flip();
            });
        });

        self.attach_raw_key(back_space_btn, EVDEV_SPACE, true);
        self.attach_raw_key(back_bs_btn, EVDEV_BACKSPACE, true);
        self.attach_raw_key(back_enter_btn, EVDEV_RETURN, false);
    }

    fn attach_raw_key(&self, btn: &gtk::Button, code: u32, repeatable: bool) {
        let weak = Rc::downgrade(&self.inner);
        btn.connect_clicked(move |_| {
            Self::with(&weak, |this| this.tap_raw(code, 0));
        });
        if repeatable {
            let gesture = gtk::GestureClick::builder().button(1).build();
            let weak_press = Rc::downgrade(&self.inner);
            gesture.connect_pressed(move |_, _, _, _| {
                Self::with(&weak_press, |this| this.arm_repeat(code, 0));
            });
            let weak_rel = Rc::downgrade(&self.inner);
            gesture.connect_released(move |_, _, _, _| {
                Self::with(&weak_rel, Self::cancel_repeat);
            });
            let weak_stop = Rc::downgrade(&self.inner);
            gesture.connect_stopped(move |_| {
                Self::with(&weak_stop, Self::cancel_repeat);
            });
            btn.add_controller(gesture);
        }
    }

    fn sync_face_chrome(&self, showing_emoji: bool) {
        let compact = self.inner.compact_header.get();
        if showing_emoji {
            self.inner.title_label.set_label(if compact { "Emoji" } else { "Emoji & Symbols" });
            self.inner.layer_box.set_visible(false);
            self.inner.compact_layer_row.set_visible(false);
            self.inner.flip_button.set_label("Keys");
            self.inner.flip_button.set_tooltip_text(Some("Flip Back to Keyboard"));
            self.inner.flip_button.update_property(&[gtk::accessible::Property::Label("Flip to Keyboard")]);
            self.inner.status_label.set_label("Tap Any Emoji to Type");
        } else {
            self.inner.title_label.set_label(if compact { "Keyboard" } else { "On-Screen Keyboard" });
            self.inner.layer_box.set_visible(true);
            self.inner.compact_layer_row.set_visible(compact);
            self.inner.flip_button.set_label("Emoji");
            self.inner.flip_button.set_tooltip_text(Some("Flip to Emoji & Symbol Keyboard"));
            self.inner.flip_button.update_property(&[gtk::accessible::Property::Label("Flip to Emoji Keyboard")]);
            self.inner.status_label.set_label("Super+Ctrl+K");
        }
    }

    fn rebuild_keys(&self) {
        while let Some(child) = self.inner.keys_grid.first_child() {
            self.inner.keys_grid.remove(&child);
        }
        self.inner.key_buttons.borrow_mut().clear();
        let snapshot = self.inner.state.borrow().clone();
        let phys_down = self.inner.physical_down.borrow().clone();

        for &(layer, ref btn) in &self.inner.layer_buttons {
            if snapshot.layer == layer {
                btn.add_css_class("neodesk-osk-active");
            } else {
                btn.remove_css_class("neodesk-osk-active");
            }
        }
        if let Some(badge) = snapshot.active_modifier_badge() {
            self.inner.mod_badge.set_label(&badge);
            self.inner.mod_badge.set_visible(true);
        } else {
            self.inner.mod_badge.set_visible(false);
        }

        let form = self.inner.form_factor.get();
        let mut map = self.inner.key_buttons.borrow_mut();
        for (row_idx, row_keys) in snapshot.rows_for(form).iter().enumerate() {
            let row_i32 = i32::try_from(row_idx).unwrap_or(0);
            let mut col = 0;
            for &spec in *row_keys {
                let span = spec.weight();
                let label = snapshot.display_label_for(spec, form);
                let a11y = snapshot.accessible_name(spec);
                let mut classes = vec!["neodesk-osk-key"];
                if spec.is_modifier_style() {
                    classes.push("neodesk-osk-mod");
                }
                if spec.is_accent_style() {
                    classes.push("neodesk-osk-accent");
                }
                if snapshot.is_active(spec) {
                    classes.push("neodesk-osk-active");
                }
                if matches!(spec, KeySpec::FlipEmoji(_)) {
                    classes.push("neodesk-osk-emoji-key");
                }
                if let Some(code) = spec.evdev_code()
                    && phys_down.contains(&code)
                {
                    classes.push("neodesk-osk-phys");
                }
                let btn = gtk::Button::builder()
                    .label(&label)
                    .can_focus(false)
                    .focusable(false)
                    .hexpand(true)
                    .vexpand(true)
                    .css_classes(classes)
                    .build();
                btn.update_property(&[gtk::accessible::Property::Label(a11y)]);
                if let Some(code) = spec.evdev_code() {
                    map.entry(code).or_default().push(btn.clone());
                }

                let weak = Rc::downgrade(&self.inner);
                btn.connect_clicked(move |_| {
                    Self::with(&weak, |this| this.on_key_clicked(spec));
                });

                if spec.repeatable() {
                    let gesture = gtk::GestureClick::builder().button(1).build();
                    let weak_press = Rc::downgrade(&self.inner);
                    gesture.connect_pressed(move |_, _, _, _| {
                        Self::with(&weak_press, |this| this.arm_repeat_for_spec(spec));
                    });
                    let weak_rel = Rc::downgrade(&self.inner);
                    gesture.connect_released(move |_, _, _, _| {
                        Self::with(&weak_rel, Self::cancel_repeat);
                    });
                    let weak_stop = Rc::downgrade(&self.inner);
                    gesture.connect_stopped(move |_| {
                        Self::with(&weak_stop, Self::cancel_repeat);
                    });
                    btn.add_controller(gesture);
                }

                self.inner.keys_grid.attach(&btn, col, row_i32, span, 1);
                col += span;
            }
        }
    }

    fn populate_emoji(&self) {
        while let Some(child) = self.inner.emoji_grid.first_child() {
            self.inner.emoji_grid.remove(&child);
        }
        let cat = self.inner.category.get();
        let tone = self.inner.tone.get();

        let items: Vec<(String, String)> = if cat == Category::Recent {
            let recent = self.inner.recent.borrow();
            if recent.items().is_empty() {
                search("", Category::Smileys).into_iter().map(|e| (render_glyph(e, tone), e.name.to_owned())).collect()
            } else {
                recent
                    .items()
                    .iter()
                    .map(|g| (g.clone(), find_by_glyph(g).map_or_else(|| g.clone(), |e| e.name.to_owned())))
                    .collect()
            }
        } else {
            search("", cat).into_iter().map(|e| (render_glyph(e, tone), e.name.to_owned())).collect()
        };

        for (glyph, name) in items {
            let btn = gtk::Button::builder()
                .label(&glyph)
                .tooltip_text(&name)
                .can_focus(false)
                .focusable(false)
                .css_classes(["neodesk-osk-emoji-cell"])
                .build();
            btn.update_property(&[gtk::accessible::Property::Label(&name)]);

            let glyph_click = glyph.clone();
            let name_click = name.clone();
            let weak_click = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                Self::with(&weak_click, |this| this.on_emoji_clicked(&glyph_click, &name_click));
            });

            let hover = gtk::EventControllerMotion::new();
            let hover_text = format!("{glyph} {name}");
            let weak_hover = Rc::downgrade(&self.inner);
            hover.connect_enter(move |_, _, _| {
                Self::with(&weak_hover, |this| this.inner.status_label.set_label(&hover_text));
            });
            btn.add_controller(hover);

            self.inner.emoji_grid.append(&btn);
        }
    }

    fn on_emoji_clicked(&self, glyph: &str, name: &str) {
        self.ensure_target_focused();
        let mut typed = false;
        if let Some(vkb) = self.inner.vkb.borrow_mut().as_mut() {
            match vkb.type_unicode_str(glyph) {
                Ok(()) => typed = true,
                Err(err) => {
                    glib::g_warning!("neodesk-shell", "emoji virtual typing failed: {err}");
                }
            }
        }
        if !typed && let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(glyph);
        }
        self.inner.recent.borrow_mut().record(glyph);
        self.inner.status_label.set_label(&format!("{} {glyph} {name}", if typed { "Typed" } else { "Copied" }));
    }

    fn on_key_clicked(&self, spec: KeySpec) {
        let before = {
            let s = self.inner.state.borrow();
            (s.layer, s.shift, s.ctrl, s.alt, s.super_key)
        };
        let action = self.inner.state.borrow_mut().press(spec);
        let changed = {
            let s = self.inner.state.borrow();
            (s.layer, s.shift, s.ctrl, s.alt, s.super_key) != before
        };
        match action {
            KeyAction::Send { code, modifiers } => {
                self.tap_raw(code, modifiers);
                if changed {
                    self.rebuild_keys();
                }
            }
            KeyAction::Refresh => self.rebuild_keys(),
            KeyAction::FlipEmoji => {
                let _ = self.flip();
            }
            KeyAction::Hide => self.hide(),
        }
    }

    fn tap_raw(&self, code: u32, modifiers: u32) {
        self.ensure_target_focused();
        if let Some(vkb) = self.inner.vkb.borrow_mut().as_mut() {
            vkb.tap(code, modifiers);
        }
    }

    fn arm_repeat_for_spec(&self, spec: KeySpec) {
        let state = self.inner.state.borrow();
        let (code, mods) = match spec {
            KeySpec::Char { code, shifted, .. } => {
                let mut m = 0;
                if shifted || (state.layer == Layer::Letters && matches!(state.shift, super::layout::ShiftMode::Locked))
                {
                    m |= super::layout::MOD_SHIFT;
                }
                (code, m)
            }
            KeySpec::Special { code, .. } => (code, 0),
            _ => return,
        };
        drop(state);
        self.arm_repeat(code, mods);
    }

    fn arm_repeat(&self, code: u32, modifiers: u32) {
        self.cancel_repeat();
        let weak = Rc::downgrade(&self.inner);
        let id = glib::timeout_add_local_once(Duration::from_millis(REPEAT_DELAY_MS), move || {
            Self::with(&weak, |this| {
                let _ = this.inner.repeat_delay.borrow_mut().take();
                let weak_tick = Rc::downgrade(&this.inner);
                let tick_id = glib::timeout_add_local(Duration::from_millis(REPEAT_INTERVAL_MS), move || {
                    let Some(inner) = weak_tick.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if !inner.shown.get() {
                        return glib::ControlFlow::Break;
                    }
                    Self { inner }.tap_raw(code, modifiers);
                    glib::ControlFlow::Continue
                });
                this.inner.repeat_tick.replace(Some(tick_id));
            });
        });
        self.inner.repeat_delay.replace(Some(id));
    }

    fn cancel_repeat(&self) {
        if let Some(id) = self.inner.repeat_delay.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.inner.repeat_tick.borrow_mut().take() {
            id.remove();
        }
    }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self { inner });
        }
    }
}

fn build_emoji_face(initial: Category) -> EmojiFaceWidgets {
    let face =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).hexpand(true).vexpand(true).build();

    let top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .hexpand(true)
        .css_classes(["neodesk-osk-emoji-top"])
        .build();
    let (cats_box, cat_buttons, cat_labels) = build_emoji_categories(initial);
    let (tones_box, tone_buttons) = build_emoji_tones();
    top.append(&cats_box);
    top.append(&tones_box);
    face.append(&top);

    let grid = gtk::FlowBox::builder()
        .homogeneous(true)
        .min_children_per_line(6)
        .max_children_per_line(22)
        .row_spacing(4)
        .column_spacing(4)
        .valign(gtk::Align::Start)
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["neodesk-osk-emoji-grid"])
        .build();
    grid.update_property(&[gtk::accessible::Property::Label("Emoji Keyboard Grid")]);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&grid)
        .build();
    face.append(&scroller);

    let (footer, abc_btn, space_btn, bs_btn, enter_btn) = build_emoji_footer();
    face.append(&footer);

    EmojiFaceWidgets {
        face,
        top,
        cats_box,
        tones_box,
        grid,
        cat_buttons,
        cat_labels,
        tone_buttons,
        abc_btn,
        space_btn,
        bs_btn,
        enter_btn,
    }
}

fn build_emoji_categories(initial: Category) -> (gtk::Box, Vec<(Category, gtk::ToggleButton)>, Vec<gtk::Label>) {
    let cats_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).hexpand(true).build();
    let mut cat_head: Option<gtk::ToggleButton> = None;
    let mut cat_buttons = Vec::with_capacity(Category::ALL.len());
    let mut cat_labels = Vec::with_capacity(Category::ALL.len());
    for cat in Category::ALL {
        let content =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).halign(gtk::Align::Center).build();
        let icon_lbl = gtk::Label::builder().label(cat.icon()).css_classes(["neodesk-osk-emoji-glyph"]).build();
        let text_lbl = gtk::Label::builder().label(cat.label()).build();
        content.append(&icon_lbl);
        content.append(&text_lbl);
        let btn = gtk::ToggleButton::builder()
            .child(&content)
            .tooltip_text(cat.label())
            .active(cat == initial)
            .can_focus(false)
            .focusable(false)
            .css_classes(["neodesk-osk-cat"])
            .build();
        btn.update_property(&[gtk::accessible::Property::Label(cat.label())]);
        if let Some(head) = &cat_head {
            btn.set_group(Some(head));
        } else {
            cat_head = Some(btn.clone());
        }
        cats_box.append(&btn);
        cat_buttons.push((cat, btn));
        cat_labels.push(text_lbl);
    }
    (cats_box, cat_buttons, cat_labels)
}

fn build_emoji_tones() -> (gtk::Box, Vec<(SkinTone, gtk::ToggleButton)>) {
    let tones_box =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let mut tone_head: Option<gtk::ToggleButton> = None;
    let mut tone_buttons = Vec::with_capacity(SkinTone::ALL.len());
    for (idx, tone) in SkinTone::ALL.into_iter().enumerate() {
        let class = format!("neodesk-osk-tone-{idx}");
        let btn = gtk::ToggleButton::builder()
            .active(tone == SkinTone::Default)
            .tooltip_text(tone.label())
            .can_focus(false)
            .focusable(false)
            .css_classes(["neodesk-osk-tone", &class])
            .build();
        btn.update_property(&[gtk::accessible::Property::Label(tone.label())]);
        if let Some(head) = &tone_head {
            btn.set_group(Some(head));
        } else {
            tone_head = Some(btn.clone());
        }
        tones_box.append(&btn);
        tone_buttons.push((tone, btn));
    }
    (tones_box, tone_buttons)
}

fn build_emoji_footer() -> (gtk::Box, gtk::Button, gtk::Button, gtk::Button, gtk::Button) {
    let footer = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .hexpand(true)
        .css_classes(["neodesk-osk-emoji-footer"])
        .build();
    let abc_btn = gtk::Button::builder()
        .label("⌨ ABC")
        .can_focus(false)
        .focusable(false)
        .width_request(76)
        .height_request(36)
        .css_classes(["neodesk-osk-key", "neodesk-osk-mod"])
        .build();
    abc_btn.update_property(&[gtk::accessible::Property::Label("Return to ABC Keyboard")]);

    let space_btn = gtk::Button::builder()
        .label("Space")
        .can_focus(false)
        .focusable(false)
        .hexpand(true)
        .height_request(36)
        .css_classes(["neodesk-osk-key"])
        .build();
    space_btn.update_property(&[gtk::accessible::Property::Label("Space")]);

    let bs_btn = gtk::Button::builder()
        .label("⌫")
        .can_focus(false)
        .focusable(false)
        .width_request(60)
        .height_request(36)
        .css_classes(["neodesk-osk-key", "neodesk-osk-mod"])
        .build();
    bs_btn.update_property(&[gtk::accessible::Property::Label("Backspace")]);

    let enter_btn = gtk::Button::builder()
        .label("↵")
        .can_focus(false)
        .focusable(false)
        .width_request(68)
        .height_request(36)
        .css_classes(["neodesk-osk-key", "neodesk-osk-accent"])
        .build();
    enter_btn.update_property(&[gtk::accessible::Property::Label("Return")]);

    footer.append(&abc_btn);
    footer.append(&space_btn);
    footer.append(&bs_btn);
    footer.append(&enter_btn);
    (footer, abc_btn, space_btn, bs_btn, enter_btn)
}

fn hyprland_socket2_path() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    if runtime.is_empty() || sig.is_empty() {
        return None;
    }
    Some(PathBuf::from(runtime).join("hypr").join(sig).join(".socket2.sock"))
}

fn load_start_position(state_dir: &Path) -> OskStartPosition {
    let path = state_dir.join(STATE_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return OskStartPosition::Bottom;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        glib::g_warning!("neodesk-shell", "ignoring malformed keyboard state file {}", path.display());
        return OskStartPosition::Bottom;
    };
    let Some(name) = parsed.get("start_position").and_then(serde_json::Value::as_str) else {
        return OskStartPosition::Bottom;
    };
    OskStartPosition::parse(name).unwrap_or_else(|| {
        glib::g_warning!("neodesk-shell", "ignoring unknown keyboard start_position {name:?}");
        OskStartPosition::Bottom
    })
}

fn load_alpha_layout(state_dir: &Path) -> AlphaLayout {
    let path = state_dir.join(STATE_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return AlphaLayout::Qwerty;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return AlphaLayout::Qwerty;
    };
    let Some(name) = parsed.get("alpha_layout").and_then(serde_json::Value::as_str) else {
        return AlphaLayout::Qwerty;
    };
    AlphaLayout::parse(name).unwrap_or(AlphaLayout::Qwerty)
}

fn save_keyboard_state(state_dir: &Path, pos: OskStartPosition, layout: AlphaLayout) {
    if let Err(err) = fs::create_dir_all(state_dir) {
        glib::g_warning!("neodesk-shell", "could not create keyboard state dir {}: {err}", state_dir.display());
        return;
    }
    let path = state_dir.join(STATE_FILE);
    let tmp = state_dir.join(format!("{STATE_FILE}.tmp"));
    let payload = format!("{{\"start_position\":\"{}\",\"alpha_layout\":\"{}\"}}\n", pos.as_str(), layout.as_str());
    if let Err(err) = fs::write(&tmp, payload).and_then(|()| fs::rename(&tmp, &path)) {
        let _ = fs::remove_file(&tmp);
        glib::g_warning!("neodesk-shell", "could not persist keyboard state to {}: {err}", path.display());
    }
}

#[cfg(test)]
fn save_start_position(state_dir: &Path, pos: OskStartPosition) {
    save_keyboard_state(state_dir, pos, load_alpha_layout(state_dir));
}

fn is_inside_button(root: &impl IsA<gtk::Widget>, x: f64, y: f64) -> bool {
    root.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| {
        w.is::<gtk::Button>()
            || w.is::<gtk::MenuButton>()
            || w.ancestor(gtk::Button::static_type()).is_some()
            || w.ancestor(gtk::MenuButton::static_type()).is_some()
    })
}

fn active_monitor_rect(outputs: Option<&Outputs>) -> (i32, i32, i32, i32) {
    if let Some(comp) = NeoDeskComp::from_env()
        && let Ok(mon) = comp.focused_monitor()
    {
        let (lw, lh) = mon.logical_size();
        return (
            i32::try_from(mon.x).unwrap_or(0),
            i32::try_from(mon.y).unwrap_or(0),
            i32::try_from(lw).unwrap_or(FALLBACK_MONITOR_W),
            i32::try_from(lh).unwrap_or(FALLBACK_MONITOR_H),
        );
    }
    if let Ok(monitors) = Hyprland::default().monitors()
        && let Some(mon) = monitors.iter().find(|m| m.focused).or_else(|| monitors.first())
    {
        let (lw, lh) = mon.logical_size();
        return (
            i32::try_from(mon.x).unwrap_or(0),
            i32::try_from(mon.y).unwrap_or(0),
            i32::try_from(lw).unwrap_or(FALLBACK_MONITOR_W),
            i32::try_from(lh).unwrap_or(FALLBACK_MONITOR_H),
        );
    }
    if let Some(mon) = outputs.and_then(Outputs::focused) {
        let (lw, lh) = mon.logical_size();
        return (
            i32::try_from(mon.x).unwrap_or(0),
            i32::try_from(mon.y).unwrap_or(0),
            i32::try_from(lw).unwrap_or(FALLBACK_MONITOR_W),
            i32::try_from(lh).unwrap_or(FALLBACK_MONITOR_H),
        );
    }
    (0, 0, FALLBACK_MONITOR_W, FALLBACK_MONITOR_H)
}

fn active_bottom_rect(outputs: Option<&Outputs>) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = active_monitor_rect(outputs);
    default_bottom_rect(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bottom_rect_spans_full_monitor_width_at_bottom_edge() {
        // MacBook Air 2560x1600 @ 2x -> 1280x800 logical.
        assert_eq!(default_bottom_rect(0, 0, 1280, 800), (0, 800 - DEFAULT_HEIGHT, 1280, DEFAULT_HEIGHT));
        // Secondary monitor offset to the right at 1920x1080.
        assert_eq!(default_bottom_rect(1280, 0, 1920, 1080), (1280, 1080 - DEFAULT_HEIGHT, 1920, DEFAULT_HEIGHT));
        // Very short display clamps height cleanly to 45% (min MIN_HEIGHT).
        let (x, y, w, h) = default_bottom_rect(0, 0, 800, 600);
        assert_eq!((x, w), (0, 800));
        assert_eq!(h, 270);
        assert_eq!(y + h, 600);
    }

    #[test]
    fn resize_edge_at_detects_all_eight_borders_and_ignores_interior() {
        let (w, h) = (1280.0, 318.0);
        assert_eq!(resize_edge_at(2.0, 2.0, w, h), Some(gtk::gdk::SurfaceEdge::NorthWest));
        assert_eq!(resize_edge_at(w - 2.0, 2.0, w, h), Some(gtk::gdk::SurfaceEdge::NorthEast));
        assert_eq!(resize_edge_at(2.0, h - 2.0, w, h), Some(gtk::gdk::SurfaceEdge::SouthWest));
        assert_eq!(resize_edge_at(w - 2.0, h - 2.0, w, h), Some(gtk::gdk::SurfaceEdge::SouthEast));
        assert_eq!(resize_edge_at(w / 2.0, 3.0, w, h), Some(gtk::gdk::SurfaceEdge::North));
        assert_eq!(resize_edge_at(w / 2.0, h - 3.0, w, h), Some(gtk::gdk::SurfaceEdge::South));
        assert_eq!(resize_edge_at(3.0, h / 2.0, w, h), Some(gtk::gdk::SurfaceEdge::West));
        assert_eq!(resize_edge_at(w - 3.0, h / 2.0, w, h), Some(gtk::gdk::SurfaceEdge::East));
        assert_eq!(resize_edge_at(w / 2.0, h / 2.0, w, h), None);
    }

    #[test]
    fn drag_and_eight_edge_resize_clamp_to_minimum_size_and_anchor_opposite_edge() {
        assert_eq!(compute_drag_rect(0, 482, 1280, 318, 120, -80), (120, 402, 1280, 318));

        // Dragging north edge up grows height and shifts y up while keeping bottom fixed at 800.
        let (x, y, w, h) = compute_resize_rect(gtk::gdk::SurfaceEdge::North, 0, 482, 1280, 318, 0, -100);
        assert_eq!((x, y, w, h), (0, 382, 1280, 418));
        assert_eq!(y + h, 800);

        // Dragging north edge far down clamps at MIN_HEIGHT without pushing the bottom past 800.
        let (x2, y2, w2, h2) = compute_resize_rect(gtk::gdk::SurfaceEdge::North, 0, 482, 1280, 318, 0, 500);
        assert_eq!(h2, i64::from(MIN_HEIGHT));
        assert_eq!(y2 + h2, 800);
        assert_eq!((x2, w2), (0, 1280));

        // Dragging north-west corner shrinks both width and height, clamping cleanly with right/bottom anchored.
        let (x3, y3, w3, h3) = compute_resize_rect(gtk::gdk::SurfaceEdge::NorthWest, 100, 300, 900, 400, 600, 300);
        assert_eq!(w3, i64::from(MIN_WIDTH));
        assert_eq!(h3, i64::from(MIN_HEIGHT));
        assert_eq!(x3 + w3, 1000);
        assert_eq!(y3 + h3, 700);

        // Dragging south-east corner grows width and height from top-left anchor.
        assert_eq!(
            compute_resize_rect(gtk::gdk::SurfaceEdge::SouthEast, 50, 100, 700, 300, 120, 60),
            (50, 100, 820, 360)
        );
    }

    #[test]
    fn start_position_persists_round_trip_and_falls_back_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(load_start_position(tmp.path()), OskStartPosition::Bottom);

        for pos in OskStartPosition::ALL {
            save_start_position(tmp.path(), pos);
            assert_eq!(load_start_position(tmp.path()), pos);
        }

        // Malformed JSON or unknown position falls back safely to Bottom.
        fs::write(tmp.path().join(STATE_FILE), "{not json").unwrap();
        assert_eq!(load_start_position(tmp.path()), OskStartPosition::Bottom);

        fs::write(tmp.path().join(STATE_FILE), r#"{"start_position":"diagonal"}"#).unwrap();
        assert_eq!(load_start_position(tmp.path()), OskStartPosition::Bottom);
    }

    #[test]
    fn orientation_aware_dimensions_scale_for_landscape_and_portrait_monitors() {
        // Landscape monitor (1280x800): keeps DEFAULT_HEIGHT (318) and ~42% side width (537).
        assert_eq!(default_height_for_monitor(1280, 800), DEFAULT_HEIGHT);
        assert_eq!(default_side_width_for_monitor(1280), 537);

        // Portrait monitor (800x1280): grows bottom/top height to ~34% (435) and clamps side width to MIN_WIDTH.
        assert_eq!(default_height_for_monitor(800, 1280), 435);
        assert_eq!(default_side_width_for_monitor(800), MIN_WIDTH);

        // Emoji grid column count adapts cleanly from narrow portrait to wide landscape.
        assert_eq!(emoji_columns_for_width(420), 7);
        assert_eq!(emoji_columns_for_width(537), 9);
        assert_eq!(emoji_columns_for_width(1260), 22);
    }
}
