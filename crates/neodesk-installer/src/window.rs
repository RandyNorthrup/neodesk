// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Slate frosted-glass GTK 4 centered overlay installer for NeoDesk OS (`neodesk-installer`).
//!
//! Styled directly with the canonical Slate theme (`neodesk_core::theme::model::builtin("slate")`)
//! using the exact same centred `.neodesk-glass` / `.neodesk-sheet` overlay presentation as Settings:
//! - On compositors with `wlr-layer-shell` (Hyprland, `neodesk-comp`, Sway), renders as a transparent
//!   `Layer::Overlay` surface with a subtle scrim over the desktop and a centred floating glass sheet.
//! - On live ISO kiosk compositors without layer-shell (`cage`), renders the exact same centred floating
//!   glass sheet over a deep cool Slate radial-gradient backdrop rather than stretching fullscreen.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neodesk_core::compositor::hyprland_settings::STATE_FILE as HYPRLAND_SETTINGS_FILE;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_core::config::AppearanceConfig;
use neodesk_core::paths;
use neodesk_core::responsive::overlay_sheet_size;
use neodesk_core::theme::model;
use neodesk_core::theme::render::neodesk_css::{self, DEFAULT_BLUR_PX, DEFAULT_RADIUS_PX};

use crate::crypto::{DESKTOP_RECOVERY_FILENAME, RecoveryKey, render_recovery_key_document, write_recovery_key_file};
use crate::disk::{
    FreeSpaceSide, InstallTarget, MIN_INSTALL_BYTES, ONE_GIB, ResizablePartition, TargetKind, build_partition_plan,
    build_resize_move_plan, describe_resize_move, format_bytes, low_battery_warning,
};
use crate::engine::{WorkerCommand, start_background_install, validate_account_plan, validate_pin_setup};
use crate::hardware::{CURATED_BUNDLES, detect_gpus_in, media_codec_summary};
use crate::live::{
    ExtraUser, RegionConfig, detect_host_timezone, discover_timezones, is_valid_timezone, is_valid_vconsole_keymap,
    is_valid_xkb_layout, keyboard_layouts, rescan_live_storage, write_hyprland_kb_layout,
};
use crate::showcase::{AUTO_ADVANCE_SECS, SHOWCASE_SLIDES, ShowcaseSlide, next_slide_index, prev_slide_index};
use neodesk_pam::pin::PinKind;

/// Centred glass sheet default width (matches Settings' floating overlay scale).
pub const SHEET_WIDTH_PX: i32 = 920;
/// Centred glass sheet default height (matches Settings' floating overlay scale).
pub const SHEET_HEIGHT_PX: i32 = 640;
const SHEET_MIN_W: i32 = 340;
/// How often the window polls install progress updates.
const PROGRESS_POLL: Duration = Duration::from_millis(80);
/// How often the window polls the non-blocking background `GeoIP` time zone lookup.
const GEOIP_POLL: Duration = Duration::from_millis(250);
const SHEET_MIN_H: i32 = 340;
const ALL_EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

const OVERLAY_CSS: &str = r"
window.neodesk-surface {
  background: transparent;
}
.neodesk-scrim {
  background: rgba(0, 0, 0, 0.35);
}
.inst-live-backdrop {
  background: radial-gradient(circle at 22% 14%, #1f2630 0%, #0b0e12 78%);
}
.neodesk-sheet.inst-sheet {
  padding: 24px 28px;
  border-radius: 24px;
  box-shadow: 0 22px 60px rgba(0, 0, 0, 0.55);
}
.inst-brand {
  font-size: 9.5pt;
  font-weight: 700;
  letter-spacing: 0.10em;
  color: #8a9db6;
}
.inst-pill {
  font-size: 8.5pt;
  font-weight: 600;
  color: #bfccdc;
  background: rgba(138, 157, 182, 0.14);
  border: 1px solid rgba(138, 157, 182, 0.32);
  border-radius: 999px;
  padding: 2px 10px;
}
.inst-heading {
  font-size: 20pt;
  font-weight: 700;
  color: #eef2f7;
}
.inst-sub {
  font-size: 10pt;
  color: rgba(201, 211, 223, 0.78);
}
.inst-card,
.neodesk-glass button.inst-card {
  background: rgba(31, 38, 48, 0.42);
  border: 1px solid rgba(138, 157, 182, 0.26);
  border-radius: 14px;
  padding: 13px 16px;
  color: #eef2f7;
  box-shadow: none;
}
.neodesk-glass button.inst-card:hover {
  background: rgba(138, 157, 182, 0.16);
  border-color: rgba(138, 157, 182, 0.55);
}
.inst-card.selected,
.neodesk-glass button.inst-card.selected {
  background: rgba(138, 157, 182, 0.24);
  border-color: #8a9db6;
  color: #eef2f7;
}
.inst-card label,
.neodesk-glass button.inst-card label {
  color: #eef2f7;
}
.inst-card label.inst-sub,
.neodesk-glass button.inst-card label.inst-sub {
  color: rgba(201, 211, 223, 0.80);
}
.inst-warn {
  background: rgba(186, 118, 56, 0.20);
  border: 1px solid rgba(224, 176, 122, 0.55);
  border-radius: 12px;
  padding: 12px 16px;
  color: #eef2f7;
}
.inst-key {
  font-family: monospace;
  font-size: 11pt;
  font-weight: 700;
  color: #eef2f7;
  background: rgba(11, 14, 18, 0.75);
  border: 1px solid rgba(138, 157, 182, 0.45);
  border-radius: 10px;
  padding: 10px 14px;
}
.inst-log-scroll {
  background: rgba(11, 14, 18, 0.78);
  border: 1px solid rgba(138, 157, 182, 0.34);
  border-radius: 12px;
  padding: 6px;
}
textview.inst-log-view,
textview.inst-log-view text {
  background: transparent;
  color: #dce4ef;
  font-family: monospace;
  font-size: 9pt;
}
.neodesk-glass button.inst-primary {
  background: #8a9db6;
  color: #0b0e12;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
.neodesk-glass button.inst-primary:hover { background: #a8b9cf; }
.neodesk-glass button.inst-danger {
  background: #c96b54;
  color: #0b0e12;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
.neodesk-glass button.inst-secondary {
  background: rgba(31, 38, 48, 0.55);
  color: #eef2f7;
  border: 1px solid rgba(138, 157, 182, 0.32);
  border-radius: 11px;
  padding: 9px 18px;
  box-shadow: none;
}
.neodesk-glass button.inst-close {
  border-radius: 999px;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  background: rgba(201, 211, 223, 0.08);
  border: 1px solid rgba(138, 157, 182, 0.22);
  color: #eef2f7;
  box-shadow: none;
}
.neodesk-glass button.inst-close:hover {
  background: rgba(138, 157, 182, 0.22);
}
progressbar.inst-progress trough {
  min-height: 8px;
  border-radius: 999px;
  background: rgba(31, 38, 48, 0.65);
}
progressbar.inst-progress progress {
  min-height: 8px;
  border-radius: 999px;
  background: #8a9db6;
}
.inst-page {
  padding-right: 16px;
}
.inst-dropdown {
  background: rgba(11, 14, 18, 0.38);
  border: 1px solid rgba(138, 157, 182, 0.20);
  border-radius: 12px;
}
.neodesk-glass button.inst-dropdown-toggle {
  background: transparent;
  border: none;
  border-radius: 12px;
  padding: 10px 14px;
  color: #eef2f7;
  box-shadow: none;
}
.neodesk-glass button.inst-dropdown-toggle:hover {
  background: rgba(138, 157, 182, 0.10);
}
.inst-dropdown-body {
  padding: 8px 14px 12px 14px;
  border-top: 1px solid rgba(138, 157, 182, 0.14);
}
.inst-count-pill {
  font-size: 8.5pt;
  font-weight: 600;
  color: rgba(201, 211, 223, 0.72);
  background: rgba(31, 38, 48, 0.55);
  border: 1px solid rgba(138, 157, 182, 0.20);
  border-radius: 999px;
  padding: 2px 9px;
}
.inst-count-pill.has-selection {
  color: #0b0e12;
  background: #8a9db6;
  border-color: #8a9db6;
}
.neodesk-glass button.inst-mini {
  font-size: 8.5pt;
  font-weight: 600;
  color: #c9d3df;
  background: rgba(31, 38, 48, 0.50);
  border: 1px solid rgba(138, 157, 182, 0.24);
  border-radius: 8px;
  padding: 4px 10px;
  min-height: 0;
  box-shadow: none;
}
.neodesk-glass button.inst-mini:hover {
  background: rgba(138, 157, 182, 0.20);
  border-color: rgba(138, 157, 182, 0.50);
}
.inst-dropdown-body checkbutton {
  color: #eef2f7;
  padding: 4px 6px;
  border-radius: 8px;
}
.inst-dropdown-body checkbutton:hover {
  background: rgba(138, 157, 182, 0.08);
}
.inst-dropdown-body checkbutton check {
  background: rgba(11, 14, 18, 0.65);
  border: 1px solid rgba(138, 157, 182, 0.45);
  border-radius: 5px;
  min-width: 16px;
  min-height: 16px;
}
.inst-dropdown-body checkbutton check:checked {
  background: #8a9db6;
  border-color: #8a9db6;
  color: #0b0e12;
}
scrolledwindow.inst-scroll scrollbar.vertical {
  margin-left: 4px;
}
scrolledwindow.inst-scroll scrollbar slider {
  min-width: 6px;
  border-radius: 999px;
  background: rgba(138, 157, 182, 0.32);
}
scrolledwindow.inst-scroll scrollbar slider:hover {
  background: rgba(138, 157, 182, 0.58);
}
.inst-showcase-card {
  background: linear-gradient(155deg, rgba(52, 62, 76, 0.42), rgba(22, 27, 34, 0.78));
  border: 1px solid rgba(138, 157, 182, 0.34);
  border-radius: 18px;
  padding: 20px 22px;
}
.inst-showcase-shot {
  background: rgba(11, 14, 18, 0.78);
  border: 1px solid rgba(138, 157, 182, 0.30);
  border-radius: 12px;
  padding: 6px;
}
.inst-showcase-title {
  font-size: 16.5pt;
  font-weight: 700;
  color: #eef2f7;
}
.inst-showcase-body {
  font-size: 10pt;
  color: rgba(201, 211, 223, 0.86);
}
.neodesk-glass button.inst-dot {
  min-width: 8px;
  min-height: 8px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: rgba(138, 157, 182, 0.28);
  box-shadow: none;
}
.neodesk-glass button.inst-dot:hover {
  background: rgba(138, 157, 182, 0.55);
}
.neodesk-glass button.inst-dot.active {
  min-width: 24px;
  background: #8a9db6;
}
.neodesk-glass button.inst-seg {
  font-size: 9pt;
  font-weight: 600;
  color: rgba(201, 211, 223, 0.85);
  background: rgba(31, 38, 48, 0.52);
  border: 1px solid rgba(138, 157, 182, 0.26);
  border-radius: 10px;
  padding: 6px 14px;
  box-shadow: none;
}
.neodesk-glass button.inst-seg:hover {
  background: rgba(138, 157, 182, 0.16);
}
.neodesk-glass button.inst-seg.active {
  background: #8a9db6;
  border-color: #8a9db6;
  color: #0b0e12;
}
.inst-resize-accent {
  font-size: 9.5pt;
  font-weight: 700;
  color: #8a9db6;
}
scale.inst-scale trough {
  min-height: 7px;
  border-radius: 999px;
  background: rgba(31, 38, 48, 0.65);
}
scale.inst-scale highlight {
  border-radius: 999px;
  background: #8a9db6;
}
scale.inst-scale slider {
  min-width: 18px;
  min-height: 18px;
  border-radius: 999px;
  background: #eef2f7;
  border: 2px solid #8a9db6;
}
";

/// Render the combined canonical Slate theme glass CSS and installer overlay styles.
#[must_use]
pub fn build_slate_overlay_css() -> String {
    let look = AppearanceConfig::default();
    let blur = u32::try_from(look.glass_blur).unwrap_or(DEFAULT_BLUR_PX);
    let radius = u32::try_from(look.corner_radius).unwrap_or(DEFAULT_RADIUS_PX);
    let theme_css = model::builtin("slate").map_or_default(|slate| {
        format!(
            "{}\n{}",
            neodesk_css::render(&slate, look.glass_opacity, blur, radius),
            neodesk_css::render_tooltip_css(&slate)
        )
    });
    format!("{theme_css}\n{OVERLAY_CSS}")
}

/// Options passed into the Slate GTK 4 installer overlay.
#[derive(Debug, Clone)]
pub struct WindowOptions {
    /// Synthetic safe demo mode (never touches real host block devices).
    pub demo_mode: bool,
    /// Optional sandbox root where the `0600` Desktop Recovery Key is written in `--demo` mode.
    pub demo_recovery_root: Option<PathBuf>,
    /// Optional initial XKB keyboard layout (used when `neodesk-live-session` reloads `cage`).
    pub initial_kb: Option<String>,
    /// Optional initial IANA time zone (preserved across a live `cage` keyboard layout reload).
    pub initial_tz: Option<String>,
    /// Available safe destinations (live USB already excluded).
    pub targets: Vec<InstallTarget>,
    /// Existing partitions eligible for non-destructive shrink/move alongside NeoDesk OS.
    pub resizable_partitions: Vec<ResizablePartition>,
}

#[derive(Debug, Clone)]
struct ResizeChoice {
    enabled: bool,
    part_idx: usize,
    neodesk_bytes: u64,
    side: FreeSpaceSide,
}

#[derive(Debug, Clone, Default)]
struct AccountDraft {
    full_name: String,
    username: String,
    password: String,
    extra_users: Vec<ExtraUser>,
    enable_guest: bool,
    region: RegionConfig,
}

struct PinStepWidgets {
    primary_title: gtk::Label,
    guest_card: gtk::Box,
    guest_switch: gtk::Switch,
    err_lbl: gtk::Label,
    finish_btn: gtk::Button,
}

struct InstallerState {
    window: gtk::ApplicationWindow,
    stack: gtk::Stack,
    targets: RefCell<Vec<InstallTarget>>,
    resizable_partitions: RefCell<Vec<ResizablePartition>>,
    disk_list_box: gtk::Box,
    resize_section_box: gtk::Box,
    target_buttons: RefCell<Vec<gtk::Button>>,
    selected_idx: Cell<usize>,
    resize_choice: RefCell<ResizeChoice>,
    resize_switch: RefCell<Option<gtk::Switch>>,
    encrypt_enabled: Cell<bool>,
    recovery_key: RefCell<Option<RecoveryKey>>,
    region: RefCell<RegionConfig>,
    tz_user_modified: Cell<bool>,
    account_draft: RefCell<AccountDraft>,
    pin_widgets: RefCell<Option<PinStepWidgets>>,
    worker_tx: RefCell<Option<Sender<WorkerCommand>>>,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    confirm_box: gtk::Box,
    confirm_lbl: gtk::Label,
    confirm_go: gtk::Button,
    recovery_card: gtk::Box,
    recovery_code_lbl: gtk::Label,
    recovery_saved_lbl: gtk::Label,
    done_note_lbl: gtk::Label,
    showcase_continue_btn: gtk::Button,
    error_summary_lbl: gtk::Label,
    error_log_buf: gtk::TextBuffer,
    demo_mode: bool,
    demo_recovery_root: Option<PathBuf>,
}

/// Condense a potentially multi-line command error (such as full `pacman` output) into a concise
/// single-line headline so the installer layout never stretches horizontally (`#107`).
#[must_use]
pub fn summarize_install_error(raw: &str) -> String {
    const MAX_CHARS: usize = 160;
    let first =
        raw.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("An unexpected installation error occurred.");
    let mut chars = first.chars();
    let truncated: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() { format!("{truncated}…") } else { truncated }
}

fn wire_demo_dismiss(window: &gtk::ApplicationWindow, sheet: &gtk::Box) {
    let keys = gtk::EventControllerKey::new();
    let win_key = window.clone();
    keys.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gdk::Key::Escape {
            win_key.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);

    let click = gtk::GestureClick::new();
    let win_click = window.clone();
    let sheet_ref = sheet.clone();
    click.connect_released(move |_, _, x, y| {
        if let Some(bounds) = sheet_ref.compute_bounds(&win_click) {
            let inside = f64::from(bounds.x()) <= x
                && x <= f64::from(bounds.x() + bounds.width())
                && f64::from(bounds.y()) <= y
                && y <= f64::from(bounds.y() + bounds.height());
            if !inside {
                win_click.close();
            }
        }
    });
    window.add_controller(click);
}

fn configure_overlay_window(app: &gtk::Application, demo_mode: bool) -> (gtk::ApplicationWindow, bool) {
    let use_layer_shell = gtk4_layer_shell::is_supported();
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Install NeoDesk OS")
        .decorated(false)
        .css_classes(["neodesk-surface"])
        .build();

    if use_layer_shell {
        window.init_layer_shell();
        window.set_namespace(Some("neodesk-installer"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        for edge in ALL_EDGES {
            window.set_anchor(edge, true);
            window.set_margin(edge, 0);
        }
        window.set_exclusive_zone(-1);
    } else if !demo_mode {
        window.fullscreen();
    } else {
        window.set_default_size(SHEET_WIDTH_PX + 80, SHEET_HEIGHT_PX + 80);
    }
    (window, use_layer_shell)
}

fn build_overlay_header(window: &gtk::ApplicationWindow, step_lbl: &gtk::Label, demo_mode: bool) -> gtk::Box {
    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    header.append(
        &gtk::Label::builder()
            .label("NEODESK OS")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .css_classes(["inst-brand"])
            .build(),
    );
    header.append(step_lbl);
    if demo_mode {
        header.append(
            &gtk::Label::builder().label("Preview").valign(gtk::Align::Center).css_classes(["inst-pill"]).build(),
        );
    }
    header.append(&gtk::Box::builder().hexpand(true).build());
    if demo_mode {
        let close_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close installer preview")
            .valign(gtk::Align::Center)
            .css_classes(["inst-close"])
            .build();
        let win_close = window.clone();
        close_btn.connect_clicked(move |_| win_close.close());
        header.append(&close_btn);
    }
    header
}

fn build_centered_overlay(sheet: &gtk::Box, use_layer_shell: bool) -> gtk::Overlay {
    let backdrop = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    backdrop.add_css_class(if use_layer_shell { "neodesk-scrim" } else { "inst-live-backdrop" });
    let sizer = gtk::DrawingArea::builder()
        .hexpand(true)
        .vexpand(true)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::None)
        .build();
    backdrop.append(&sizer);

    let sheet_resize = sheet.clone();
    let last_vp = Cell::new((0_i32, 0_i32));
    sizer.connect_resize(move |_, w, h| {
        if w > 0 && h > 0 && last_vp.get() != (w, h) {
            last_vp.set((w, h));
            let (sw, sh) = overlay_sheet_size(w, h, SHEET_WIDTH_PX, SHEET_HEIGHT_PX, SHEET_MIN_W, SHEET_MIN_H);
            sheet_resize.set_size_request(sw, sh);
        }
    });

    let overlay = gtk::Overlay::builder().child(&backdrop).build();
    overlay.add_overlay(sheet);
    overlay
}

fn build_installer_state(
    window: &gtk::ApplicationWindow,
    stack: &gtk::Stack,
    opts: WindowOptions,
) -> Rc<InstallerState> {
    let progress_bar = gtk::ProgressBar::builder().css_classes(["inst-progress"]).build();
    let progress_lbl = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(74)
        .css_classes(["inst-sub"])
        .build();
    let confirm_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .visible(false)
        .css_classes(["inst-warn"])
        .build();
    let confirm_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).build();
    let confirm_go = gtk::Button::builder().label("Confirm Erase & Start Install").css_classes(["inst-danger"]).build();
    let recovery_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .visible(false)
        .css_classes(["inst-warn"])
        .build();
    let recovery_code_lbl =
        gtk::Label::builder().halign(gtk::Align::Start).selectable(true).wrap(true).css_classes(["inst-key"]).build();
    let recovery_saved_lbl =
        gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-sub"]).build();
    let done_note_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-sub"]).build();
    let showcase_continue_btn = gtk::Button::builder()
        .label("Continue to Ready Screen")
        .halign(gtk::Align::End)
        .visible(false)
        .css_classes(["inst-primary"])
        .build();
    let error_summary_lbl = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["inst-warn"])
        .build();
    let error_log_buf = gtk::TextBuffer::new(None);

    let default_neodesk = opts.resizable_partitions.first().map_or(MIN_INSTALL_BYTES, default_neodesk_bytes_for);
    let disk_list_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let resize_section_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).build();
    let tz_user_modified = opts.initial_tz.as_deref().is_some_and(is_valid_timezone);
    let initial_region = initial_region_from_opts(opts.initial_kb.as_deref(), opts.initial_tz.as_deref());

    Rc::new(InstallerState {
        window: window.clone(),
        stack: stack.clone(),
        targets: RefCell::new(opts.targets),
        resizable_partitions: RefCell::new(opts.resizable_partitions),
        disk_list_box,
        resize_section_box,
        target_buttons: RefCell::new(Vec::new()),
        selected_idx: Cell::new(0),
        resize_choice: RefCell::new(ResizeChoice {
            enabled: false,
            part_idx: 0,
            neodesk_bytes: default_neodesk,
            side: FreeSpaceSide::After,
        }),
        resize_switch: RefCell::new(None),
        encrypt_enabled: Cell::new(false),
        recovery_key: RefCell::new(None),
        region: RefCell::new(initial_region),
        tz_user_modified: Cell::new(tz_user_modified),
        account_draft: RefCell::new(AccountDraft::default()),
        pin_widgets: RefCell::new(None),
        worker_tx: RefCell::new(None),
        progress_bar,
        progress_lbl,
        confirm_box,
        confirm_lbl,
        confirm_go,
        recovery_card,
        recovery_code_lbl,
        recovery_saved_lbl,
        done_note_lbl,
        showcase_continue_btn,
        error_summary_lbl,
        error_log_buf,
        demo_mode: opts.demo_mode,
        demo_recovery_root: opts.demo_recovery_root,
    })
}

fn default_neodesk_bytes_for(part: &ResizablePartition) -> u64 {
    let max_room = part.max_neodesk_bytes();
    if max_room <= MIN_INSTALL_BYTES {
        return MIN_INSTALL_BYTES;
    }
    let preferred = (max_room / 2).clamp(MIN_INSTALL_BYTES, 250 * ONE_GIB);
    (preferred / ONE_GIB).max(16).saturating_mul(ONE_GIB)
}

/// Build and present the Settings-style centred Sand frosted-glass NeoDesk OS installer overlay.
pub fn open_window(app: &gtk::Application, opts: WindowOptions) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
        settings.set_gtk_cursor_blink(false);
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&build_slate_overlay_css());
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let demo_mode = opts.demo_mode;
    let (window, use_layer_shell) = configure_overlay_window(app, demo_mode);
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vhomogeneous(false)
        .valign(gtk::Align::Start)
        .build();
    let state = build_installer_state(&window, &stack, opts);

    let step_lbl = gtk::Label::builder()
        .label("Step 1 of 5 · Region & Keyboard")
        .valign(gtk::Align::Center)
        .css_classes(["inst-sub"])
        .build();
    let progress_banner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
    progress_banner.append(&state.progress_bar);
    progress_banner.append(&state.progress_lbl);

    stack.add_named(&build_region_screen(&state), Some("region"));
    stack.add_named(&build_disk_screen(&state), Some("disk"));
    stack.add_named(&build_optional_software_screen(&state), Some("apps"));
    stack.add_named(&build_account_screen(&state), Some("account"));
    stack.add_named(&build_pin_screen(&state), Some("pin"));
    stack.add_named(&build_showcase_screen(&state), Some("showcase"));
    stack.add_named(&build_error_screen(&state), Some("error"));
    stack.add_named(&build_done_screen(&state), Some("done"));
    stack.set_visible_child_name("region");

    let inner_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(false)
        .propagate_natural_height(false)
        .vexpand(true)
        .css_classes(["inst-scroll"])
        .child(&stack)
        .build();

    let scroll_reset = inner_scroll.clone();
    let step_ref = step_lbl.clone();
    let banner_ref = progress_banner.clone();
    stack.connect_visible_child_name_notify(move |s| {
        scroll_reset.vadjustment().set_value(0.0);
        let name = s.visible_child_name();
        let (title, show_progress) = match name.as_deref() {
            Some("disk") => ("Step 2 of 5 · Storage", false),
            Some("apps") => ("Step 3 of 5 · Optional Software", true),
            Some("account") => ("Step 4 of 5 · Accounts", true),
            Some("pin") => ("Step 5 of 5 · Quick-Unlock PIN (Optional)", true),
            Some("showcase") => ("Installing NeoDesk OS", true),
            Some("error") => ("Installation Stopped", false),
            Some("done") => ("Complete", false),
            _ => ("Step 1 of 5 · Region & Keyboard", false),
        };
        step_ref.set_label(title);
        banner_ref.set_visible(show_progress);
    });

    let sheet = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(SHEET_WIDTH_PX)
        .height_request(SHEET_HEIGHT_PX)
        .css_classes(["neodesk-glass", "neodesk-sheet", "inst-sheet"])
        .build();
    sheet.append(&build_overlay_header(&window, &step_lbl, demo_mode));
    sheet.append(&progress_banner);
    sheet.append(&inner_scroll);

    let overlay = build_centered_overlay(&sheet, use_layer_shell);
    window.set_child(Some(&overlay));

    if demo_mode {
        wire_demo_dismiss(&window, &sheet);
    }
    window.present();
}

fn build_disk_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Choose Where to Install NeoDesk OS")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("Pick any disk or partition below. All partitioning happens automatically in the background.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    if let Some(pct) = low_battery_warning(Path::new("/sys/class/power_supply")) {
        let warn = gtk::Label::builder()
            .label(format!("Battery is low ({pct}%). Plug in AC power before starting installation."))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-warn"])
            .build();
        page.append(&warn);
    }

    rebuild_disk_list_box(state);
    page.append(&state.disk_list_box);
    page.append(&build_encryption_row(state));
    rebuild_resize_section_box(state);
    page.append(&state.resize_section_box);

    // Inline confirmation gate (destructive erase for disks/partitions, or calm non-destructive check for resize/move).
    state.confirm_box.append(&state.confirm_lbl);
    let confirm_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let cancel_confirm = gtk::Button::builder().label("Cancel").css_classes(["inst-secondary"]).build();
    let st_cc = Rc::clone(state);
    cancel_confirm.connect_clicked(move |_| st_cc.confirm_box.set_visible(false));
    let st_go = Rc::clone(state);
    state.confirm_go.connect_clicked(move |_| begin_install_now(&st_go));
    confirm_actions.append(&cancel_confirm);
    confirm_actions.append(&state.confirm_go);
    state.confirm_box.append(&confirm_actions);
    page.append(&state.confirm_box);

    let start_btn = gtk::Button::builder()
        .label("Install NeoDesk OS")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st_start = Rc::clone(state);
    start_btn.connect_clicked(move |_| {
        let choice = st_start.resize_choice.borrow().clone();
        if choice.enabled {
            let Some(part) = st_start.resizable_partitions.borrow().get(choice.part_idx).cloned() else { return };
            match build_resize_move_plan(&part, choice.neodesk_bytes, choice.side, st_start.encrypt_enabled.get()) {
                Ok(_) => {
                    st_start.confirm_lbl.set_label(&format!(
                        "Non-destructive resize & install: {}",
                        describe_resize_move(&part, choice.neodesk_bytes, choice.side)
                    ));
                    st_start.confirm_go.set_label("Confirm Resize & Start Install");
                    st_start.confirm_go.remove_css_class("inst-danger");
                    st_start.confirm_go.add_css_class("inst-primary");
                    st_start.confirm_go.set_visible(true);
                    st_start.confirm_box.set_visible(true);
                }
                Err(err) => {
                    st_start.confirm_lbl.set_label(&err);
                    st_start.confirm_go.set_visible(false);
                    st_start.confirm_box.set_visible(true);
                }
            }
            return;
        }
        let Some(target) = st_start.targets.borrow().get(st_start.selected_idx.get()).cloned() else { return };
        if target.has_data || target.kind == TargetKind::ReplacePartition {
            let action = if target.kind == TargetKind::ReplacePartition {
                format!("Delete partition {} ({}) and replace it with NeoDesk OS? All data on this partition will be permanently erased.", target.display_name, target.data_summary)
            } else {
                format!("Erase all data on {} ({}) and install NeoDesk OS? This cannot be undone.", target.display_name, target.data_summary)
            };
            let extra = if target.has_bitlocker { " Warning: Windows BitLocker was detected on this drive." } else { "" };
            st_start.confirm_lbl.set_label(&format!("{action}{extra}"));
            st_start.confirm_go.set_label("Confirm Erase & Start Install");
            st_start.confirm_go.remove_css_class("inst-primary");
            st_start.confirm_go.add_css_class("inst-danger");
            st_start.confirm_go.set_visible(true);
            st_start.confirm_box.set_visible(true);
        } else {
            begin_install_now(&st_start);
        }
    });
    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let back_btn = gtk::Button::builder().label("Back to Region & Keyboard").css_classes(["inst-secondary"]).build();
    let st_back = Rc::clone(state);
    back_btn.connect_clicked(move |_| st_back.stack.set_visible_child_name("region"));
    actions.append(&back_btn);
    actions.append(&gtk::Box::builder().hexpand(true).build());
    actions.append(&start_btn);
    page.append(&actions);
    page
}

fn rebuild_disk_list_box(state: &Rc<InstallerState>) {
    while let Some(child) = state.disk_list_box.first_child() {
        state.disk_list_box.remove(&child);
    }
    state.target_buttons.borrow_mut().clear();

    let targets = state.targets.borrow().clone();
    if targets.is_empty() {
        state.disk_list_box.append(
            &gtk::Label::builder()
                .label("No installable disks detected. Connect a drive and try again.")
                .halign(gtk::Align::Start)
                .wrap(true)
                .css_classes(["inst-warn"])
                .build(),
        );
        return;
    }

    for (idx, target) in targets.iter().enumerate() {
        let btn_inner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        let kind_tag = if target.kind == TargetKind::WholeDisk { "Whole Disk" } else { "Partition" };
        btn_inner.append(
            &gtk::Label::builder()
                .label(format!("{}  ({kind_tag} · {})", target.display_name, target.transport))
                .halign(gtk::Align::Start)
                .build(),
        );
        btn_inner.append(
            &gtk::Label::builder()
                .label(&target.data_summary)
                .halign(gtk::Align::Start)
                .css_classes(["inst-sub"])
                .build(),
        );

        let btn = gtk::Button::builder().child(&btn_inner).css_classes(["inst-card"]).build();
        if idx == 0 {
            btn.add_css_class("selected");
        }
        state.target_buttons.borrow_mut().push(btn.clone());
        let st = Rc::clone(state);
        btn.connect_clicked(move |_| {
            st.selected_idx.set(idx);
            st.confirm_box.set_visible(false);
            let resize_sw = st.resize_switch.borrow().clone();
            if let Some(sw) = resize_sw
                && sw.is_active()
            {
                sw.set_active(false);
            }
            for (i, b) in st.target_buttons.borrow().iter().enumerate() {
                if i == idx {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
        });
        state.disk_list_box.append(&btn);
    }
}

fn rebuild_resize_section_box(state: &Rc<InstallerState>) {
    while let Some(child) = state.resize_section_box.first_child() {
        state.resize_section_box.remove(&child);
    }
    *state.resize_switch.borrow_mut() = None;
    state.resize_section_box.append(&build_resize_move_section(state));
}

/// Re-scan live storage after a failed install (`H11`), reset disk & resize selection state,
/// and rebuild the disk cards + resize dropdown so a post-partition retry never double-shrinks.
fn refresh_disk_screen_on_retry(state: &Rc<InstallerState>) {
    if !state.demo_mode
        && let Ok((fresh_targets, fresh_resizable)) = rescan_live_storage()
    {
        *state.targets.borrow_mut() = fresh_targets;
        *state.resizable_partitions.borrow_mut() = fresh_resizable;
    }
    state.selected_idx.set(0);
    state.confirm_box.set_visible(false);
    let prev_switch = state.resize_switch.borrow().clone();
    if let Some(sw) = prev_switch
        && sw.is_active()
    {
        sw.set_active(false);
    }
    let default_neodesk =
        state.resizable_partitions.borrow().first().map_or(MIN_INSTALL_BYTES, default_neodesk_bytes_for);
    *state.resize_choice.borrow_mut() =
        ResizeChoice { enabled: false, part_idx: 0, neodesk_bytes: default_neodesk, side: FreeSpaceSide::After };
    rebuild_disk_list_box(state);
    rebuild_resize_section_box(state);
}

fn build_encryption_row(state: &Rc<InstallerState>) -> gtk::Box {
    let enc_row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["inst-card"]).build();
    let enc_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    enc_col.append(
        &gtk::Label::builder().label("Encrypt Disk (CNSA 2.0 LUKS2 AES-256-XTS)").halign(gtk::Align::Start).build(),
    );
    enc_col.append(
        &gtk::Label::builder()
            .label("Generates a 256-bit Recovery Key automatically so you can never be locked out.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let enc_sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
    enc_sw.update_property(&[gtk::accessible::Property::Label("Encrypt Disk")]);
    let st_enc = Rc::clone(state);
    enc_sw.connect_state_set(move |_, active| {
        st_enc.encrypt_enabled.set(active);
        glib::Propagation::Proceed
    });
    enc_row.append(&enc_col);
    enc_row.append(&enc_sw);
    enc_row
}

struct ResizePreviewWidgets {
    status_pill: gtk::Label,
    kept_lbl: gtk::Label,
    neodesk_lbl: gtk::Label,
    summary_lbl: gtk::Label,
    bar: gtk::DrawingArea,
    scale: gtk::Scale,
    after_btn: gtk::Button,
    before_btn: gtk::Button,
}

fn draw_resize_bar(
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    part: &ResizablePartition,
    neodesk_bytes: u64,
    side: FreeSpaceSide,
) {
    let wf = f64::from(w.max(1));
    let hf = f64::from(h.max(1));
    #[expect(clippy::cast_precision_loss, reason = "proportional visual capacity bar")]
    let total = (part.size_bytes.max(1)) as f64;
    #[expect(clippy::cast_precision_loss, reason = "proportional visual capacity bar")]
    let neodesk_frac = (neodesk_bytes as f64 / total).clamp(0.05, 0.90);
    #[expect(clippy::cast_precision_loss, reason = "proportional visual capacity bar")]
    let used_frac = (part.used_bytes as f64 / total).clamp(0.02, 1.0 - neodesk_frac);

    // Rounded background track.
    let _ = cr.save();
    let r = (hf / 2.0).min(10.0);
    cr.new_sub_path();
    cr.arc(wf - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(wf - r, hf - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(r, hf - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(r, r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
    cr.clip();

    // Base kept partition warm bronze tint.
    cr.set_source_rgba(0.80, 0.67, 0.49, 0.28);
    cr.rectangle(0.0, 0.0, wf, hf);
    let _ = cr.fill();

    let neo_w = wf * neodesk_frac;
    let used_w = wf * used_frac;
    match side {
        FreeSpaceSide::After => {
            // Existing used data floor on far left.
            cr.set_source_rgba(0.60, 0.46, 0.30, 0.78);
            cr.rectangle(0.0, 0.0, used_w, hf);
            let _ = cr.fill();
            // New NeoDesk OS space on right in luminous Sand gold.
            cr.set_source_rgba(0.804, 0.671, 0.494, 0.96);
            cr.rectangle(wf - neo_w, 0.0, neo_w, hf);
            let _ = cr.fill();
        }
        FreeSpaceSide::Before => {
            // New NeoDesk OS space on far left in luminous Sand gold.
            cr.set_source_rgba(0.804, 0.671, 0.494, 0.96);
            cr.rectangle(0.0, 0.0, neo_w, hf);
            let _ = cr.fill();
            // Existing used data shifted right directly after NeoDesk OS.
            cr.set_source_rgba(0.60, 0.46, 0.30, 0.78);
            cr.rectangle(neo_w, 0.0, used_w, hf);
            let _ = cr.fill();
        }
    }
    let _ = cr.restore();
}

fn sync_resize_preview(state: &Rc<InstallerState>, widgets: &ResizePreviewWidgets) {
    let choice = state.resize_choice.borrow().clone();
    let Some(part) = state.resizable_partitions.borrow().get(choice.part_idx).cloned() else { return };
    let kept = part.size_bytes.saturating_sub(choice.neodesk_bytes);

    widgets.kept_lbl.set_label(&format!("Kept: {} ({} files safe)", format_bytes(kept), format_bytes(part.used_bytes)));
    widgets.neodesk_lbl.set_label(&format!("New for NeoDesk OS: {}", format_bytes(choice.neodesk_bytes)));
    widgets.summary_lbl.set_label(&describe_resize_move(&part, choice.neodesk_bytes, choice.side));

    if choice.enabled {
        widgets.status_pill.set_label(&format!("Active · {}", format_bytes(choice.neodesk_bytes)));
        widgets.status_pill.add_css_class("has-selection");
    } else {
        widgets.status_pill.set_label("Off");
        widgets.status_pill.remove_css_class("has-selection");
    }

    if choice.side == FreeSpaceSide::After {
        widgets.after_btn.add_css_class("active");
        widgets.before_btn.remove_css_class("active");
    } else {
        widgets.before_btn.add_css_class("active");
        widgets.after_btn.remove_css_class("active");
    }
    widgets.bar.queue_draw();
}

fn update_slider_bounds(scale: &gtk::Scale, part: &ResizablePartition, neodesk_bytes: u64) {
    let min_gib = 16.0_f64;
    #[expect(clippy::cast_precision_loss, reason = "slider GiB upper bound")]
    let max_gib = ((part.max_neodesk_bytes() / ONE_GIB).max(16)) as f64;
    #[expect(clippy::cast_precision_loss, reason = "slider GiB value")]
    let val_gib = ((neodesk_bytes / ONE_GIB).max(16)) as f64;
    scale.set_range(min_gib, max_gib.max(min_gib + 1.0));
    scale.set_value(val_gib.clamp(min_gib, max_gib));
}

fn build_resize_move_section(state: &Rc<InstallerState>) -> gtk::Box {
    let container =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).css_classes(["inst-dropdown"]).build();

    let chevron = gtk::Image::builder().icon_name("pan-end-symbolic").pixel_size(14).build();
    let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    title_col
        .append(&gtk::Label::builder().label("Advanced: Resize or Move Partition").halign(gtk::Align::Start).build());
    title_col.append(
        &gtk::Label::builder()
            .label("Non-destructively shrink or shift an existing partition to make room without deleting your files.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let status_pill =
        gtk::Label::builder().label("Off").valign(gtk::Align::Center).css_classes(["inst-count-pill"]).build();

    let hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    hdr.append(&chevron);
    hdr.append(&title_col);
    hdr.append(&status_pill);
    let toggle_btn = gtk::Button::builder().child(&hdr).css_classes(["inst-dropdown-toggle"]).build();
    toggle_btn.update_property(&[gtk::accessible::Property::Label("Advanced: Resize or Move Partition")]);

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(150)
        .reveal_child(false)
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["inst-dropdown-body"])
        .build();

    if state.resizable_partitions.borrow().is_empty() {
        body.append(
            &gtk::Label::builder()
                .label("No resizable partitions detected on this computer. Select a disk above to install.")
                .halign(gtk::Align::Start)
                .wrap(true)
                .css_classes(["inst-sub"])
                .build(),
        );
    } else {
        populate_resize_move_body(state, &body, &status_pill);
    }

    revealer.set_child(Some(&body));
    let rev_ref = revealer.clone();
    let chev_ref = chevron.clone();
    toggle_btn.connect_clicked(move |_| {
        let open = !rev_ref.reveals_child();
        rev_ref.set_reveal_child(open);
        chev_ref.set_icon_name(Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
    });

    container.append(&toggle_btn);
    container.append(&revealer);
    container
}

fn populate_resize_move_body(state: &Rc<InstallerState>, body: &gtk::Box, status_pill: &gtk::Label) {
    let enable_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    enable_row.append(
        &gtk::Label::builder()
            .label("Use non-destructive resize & move")
            .halign(gtk::Align::Start)
            .hexpand(true)
            .build(),
    );
    let enable_sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
    enable_sw.update_property(&[gtk::accessible::Property::Label("Use non-destructive resize & move")]);
    *state.resize_switch.borrow_mut() = Some(enable_sw.clone());
    enable_row.append(&enable_sw);
    body.append(&enable_row);

    let parts = state.resizable_partitions.borrow().clone();
    let names: Vec<&str> = parts.iter().map(|p| p.display_name.as_str()).collect();
    let part_drop = gtk::DropDown::new(Some(gtk::StringList::new(&names)), gtk::Expression::NONE);
    neodesk_core::a11y::label_dropdown(&part_drop, "Partition to resize", None);
    body.append(&part_drop);

    let bar = gtk::DrawingArea::builder().content_height(28).hexpand(true).build();
    let st_draw = Rc::clone(state);
    bar.set_draw_func(move |_, cr, w, h| {
        let choice = st_draw.resize_choice.borrow();
        if let Some(part) = st_draw.resizable_partitions.borrow().get(choice.part_idx) {
            draw_resize_bar(cr, w, h, part, choice.neodesk_bytes, choice.side);
        }
    });
    body.append(&bar);

    let legend = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let kept_lbl = gtk::Label::builder().halign(gtk::Align::Start).hexpand(true).css_classes(["inst-sub"]).build();
    let neodesk_lbl = gtk::Label::builder().halign(gtk::Align::End).css_classes(["inst-resize-accent"]).build();
    legend.append(&kept_lbl);
    legend.append(&neodesk_lbl);
    body.append(&legend);

    let presets = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
    presets.append(
        &gtk::Label::builder()
            .label("Space for NeoDesk OS:")
            .halign(gtk::Align::Start)
            .hexpand(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 16.0, 256.0, 1.0);
    scale.set_draw_value(false);
    scale.add_css_class("inst-scale");
    scale.update_property(&[gtk::accessible::Property::Label("Space for NeoDesk OS")]);
    if let Some(first) = parts.first() {
        update_slider_bounds(&scale, first, state.resize_choice.borrow().neodesk_bytes);
    }

    let after_btn = gtk::Button::builder().label("Keep in place (Fastest)").css_classes(["inst-seg", "active"]).build();
    let before_btn = gtk::Button::builder().label("Move partition right").css_classes(["inst-seg"]).build();
    let summary_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-sub"]).build();

    let widgets = Rc::new(ResizePreviewWidgets {
        status_pill: status_pill.clone(),
        kept_lbl,
        neodesk_lbl,
        summary_lbl: summary_lbl.clone(),
        bar,
        scale: scale.clone(),
        after_btn: after_btn.clone(),
        before_btn: before_btn.clone(),
    });

    append_resize_preset_buttons(state, &presets, &widgets);
    body.append(&presets);
    body.append(&scale);

    let pos_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    pos_row.append(
        &gtk::Label::builder()
            .label("Position:")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .css_classes(["inst-sub"])
            .build(),
    );
    pos_row.append(&after_btn);
    pos_row.append(&before_btn);
    body.append(&pos_row);
    body.append(&summary_lbl);

    wire_resize_controls(state, &enable_sw, &part_drop, &widgets);
    sync_resize_preview(state, &widgets);
}

fn append_resize_preset_buttons(state: &Rc<InstallerState>, presets: &gtk::Box, widgets: &Rc<ResizePreviewWidgets>) {
    for (label, target_gib) in [("64 GB", Some(64_u64)), ("128 GB", Some(128)), ("Half", None), ("Max", Some(u64::MAX))]
    {
        let btn = gtk::Button::builder().label(label).css_classes(["inst-mini"]).build();
        let st_p = Rc::clone(state);
        let w_p = Rc::clone(widgets);
        btn.connect_clicked(move |_| {
            let idx = st_p.resize_choice.borrow().part_idx;
            if let Some(part) = st_p.resizable_partitions.borrow().get(idx).cloned() {
                let max_bytes = part.max_neodesk_bytes().max(MIN_INSTALL_BYTES);
                let desired = match target_gib {
                    Some(u64::MAX) => max_bytes,
                    Some(g) => g.saturating_mul(ONE_GIB).clamp(MIN_INSTALL_BYTES, max_bytes),
                    None => (max_bytes / 2).clamp(MIN_INSTALL_BYTES, max_bytes),
                };
                let rounded = (desired / ONE_GIB).max(16).saturating_mul(ONE_GIB);
                st_p.resize_choice.borrow_mut().neodesk_bytes = rounded;
                update_slider_bounds(&w_p.scale, &part, rounded);
                sync_resize_preview(&st_p, &w_p);
            }
        });
        presets.append(&btn);
    }
}

fn wire_resize_controls(
    state: &Rc<InstallerState>,
    enable_sw: &gtk::Switch,
    part_drop: &gtk::DropDown,
    widgets: &Rc<ResizePreviewWidgets>,
) {
    let st_sw = Rc::clone(state);
    let w_sw = Rc::clone(widgets);
    enable_sw.connect_state_set(move |_, active| {
        st_sw.resize_choice.borrow_mut().enabled = active;
        st_sw.confirm_box.set_visible(false);
        let sel = st_sw.selected_idx.get();
        for (i, b) in st_sw.target_buttons.borrow().iter().enumerate() {
            if !active && i == sel {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
        }
        sync_resize_preview(&st_sw, &w_sw);
        glib::Propagation::Proceed
    });

    let st_drop = Rc::clone(state);
    let w_drop = Rc::clone(widgets);
    part_drop.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        if let Some(part) = st_drop.resizable_partitions.borrow().get(idx).cloned() {
            let def = default_neodesk_bytes_for(&part);
            {
                let mut ch = st_drop.resize_choice.borrow_mut();
                ch.part_idx = idx;
                ch.neodesk_bytes = def;
            }
            update_slider_bounds(&w_drop.scale, &part, def);
            sync_resize_preview(&st_drop, &w_drop);
        }
    });

    let st_slider = Rc::clone(state);
    let w_slider = Rc::clone(widgets);
    widgets.scale.connect_value_changed(move |sc| {
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "slider GiB range >= 16")]
        let gib = (sc.value().round().max(16.0)) as u64;
        st_slider.resize_choice.borrow_mut().neodesk_bytes = gib.saturating_mul(ONE_GIB);
        sync_resize_preview(&st_slider, &w_slider);
    });

    let st_a = Rc::clone(state);
    let w_a = Rc::clone(widgets);
    widgets.after_btn.connect_clicked(move |_| {
        st_a.resize_choice.borrow_mut().side = FreeSpaceSide::After;
        sync_resize_preview(&st_a, &w_a);
    });

    let st_b = Rc::clone(state);
    let w_b = Rc::clone(widgets);
    widgets.before_btn.connect_clicked(move |_| {
        st_b.resize_choice.borrow_mut().side = FreeSpaceSide::Before;
        sync_resize_preview(&st_b, &w_b);
    });
}

fn begin_install_now(state: &Rc<InstallerState>) {
    let encrypt = state.encrypt_enabled.get();
    let choice = state.resize_choice.borrow().clone();
    let (plan, device_label) = if choice.enabled {
        let Some(part) = state.resizable_partitions.borrow().get(choice.part_idx).cloned() else { return };
        match build_resize_move_plan(&part, choice.neodesk_bytes, choice.side, encrypt) {
            Ok(p) => (p, part.display_name),
            Err(err) => {
                state.confirm_lbl.set_label(&err);
                state.confirm_go.set_visible(false);
                state.confirm_box.set_visible(true);
                return;
            }
        }
    } else {
        let Some(target) = state.targets.borrow().get(state.selected_idx.get()).cloned() else { return };
        let Ok(p) = build_partition_plan(&target, encrypt) else {
            state
                .confirm_lbl
                .set_label("Selected partition has no EFI System Partition on its disk — choose Whole Disk instead.");
            state.confirm_go.set_visible(false);
            state.confirm_box.set_visible(true);
            return;
        };
        (p, target.display_name)
    };

    let key = if encrypt { RecoveryKey::generate().ok() } else { None };
    if let Some(ref rk) = key {
        state.recovery_code_lbl.set_label(rk.as_str());
        state.recovery_card.set_visible(true);
        state.recovery_saved_lbl.set_label("A copy will also be saved to ~/Desktop/NeoDesk-Recovery-Key.txt (0600) — move it somewhere safe off this device and delete the Desktop copy.");
    } else {
        state.recovery_card.set_visible(false);
    }
    (*state.recovery_key.borrow_mut()).clone_from(&key);

    let (tx, rx) =
        start_background_install(&plan, key, device_label, state.demo_mode, state.demo_recovery_root.clone());
    *state.worker_tx.borrow_mut() = Some(tx);

    let st_poll = Rc::clone(state);
    glib::timeout_add_local(PROGRESS_POLL, move || {
        while let Ok(prog) = rx.try_recv() {
            st_poll.progress_bar.set_fraction(prog.fraction);
            st_poll.progress_lbl.set_label(&prog.status);
            if let Some(err) = prog.error {
                st_poll.progress_lbl.set_label("Installation stopped — see details below.");
                st_poll.error_summary_lbl.set_label(&summarize_install_error(&err));
                st_poll.error_log_buf.set_text(&err);
                st_poll.stack.set_visible_child_name("error");
                return glib::ControlFlow::Break;
            }
            if prog.finished {
                let note = if st_poll.encrypt_enabled.get() {
                    format!(
                        "Your 256-bit Recovery Key was saved to ~/Desktop/{DESKTOP_RECOVERY_FILENAME} (0600). Move it off this device and delete the Desktop copy after first login."
                    )
                } else {
                    "All mandatory components, gaming optimizations, and CNSA 2.0 Post-Quantum TLS/SSH defaults are active.".to_owned()
                };
                st_poll.done_note_lbl.set_label(&note);
                if st_poll.demo_mode {
                    st_poll.progress_lbl.set_label(
                        "Preview install complete — browse the NeoDesk OS showcase or click Continue when ready.",
                    );
                    st_poll.showcase_continue_btn.set_visible(true);
                } else {
                    st_poll.stack.set_visible_child_name("done");
                }
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });

    state.confirm_box.set_visible(false);
    state.stack.set_visible_child_name("apps");
}

fn build_optional_software_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Choose Optional Software")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("NeoDesk OS is already installing in the background. Pick any extra apps to install in parallel, or continue to create your user accounts.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    page.append(&build_codecs_included_card());
    page.append(&build_optional_software_card(state));

    let next_btn = gtk::Button::builder()
        .label("Continue to Accounts")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st_next = Rc::clone(state);
    next_btn.connect_clicked(move |_| {
        st_next.stack.set_visible_child_name("account");
    });
    page.append(&next_btn);
    page
}

/// Exit code understood by `neodesk-live-session` to restart `cage` with a new `XKB_DEFAULT_LAYOUT`.
const LIVE_KB_RELOAD_EXIT_CODE: i32 = 42;
const LIVE_KB_RELOAD_ENV: &str = "NEODESK_LIVE_KB_RELOAD_FILE";

fn initial_region_from_opts(initial_kb: Option<&str>, initial_tz: Option<&str>) -> RegionConfig {
    let timezone = initial_tz.filter(|tz| is_valid_timezone(tz)).map_or_else(detect_host_timezone, str::to_owned);
    let env_kb = std::env::var("XKB_DEFAULT_LAYOUT").ok();
    let requested_kb = initial_kb.or(env_kb.as_deref());
    let matched = requested_kb
        .filter(|kb| is_valid_xkb_layout(kb))
        .and_then(|kb| keyboard_layouts().iter().find(|l| l.xkb_layout == kb));
    let (kb_layout, vconsole_keymap) = matched.map_or(("us", "us"), |l| (l.xkb_layout, l.vconsole_keymap));
    RegionConfig { timezone, kb_layout: kb_layout.to_owned(), vconsole_keymap: vconsole_keymap.to_owned() }
}

fn write_live_kb_reload_file(path: &Path, xkb_layout: &str, tz: Option<&str>) -> std::io::Result<()> {
    if !is_valid_xkb_layout(xkb_layout) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid XKB layout"));
    }
    let clean_tz = tz.filter(|t| is_valid_timezone(t)).unwrap_or("");
    std::fs::write(path, format!("{xkb_layout}\n{clean_tz}\n"))
}

fn apply_vconsole_keymap_sync(keymap: &str) {
    if !is_valid_vconsole_keymap(keymap) {
        return;
    }
    let localectl_ok = std::process::Command::new("/usr/bin/localectl")
        .args(["set-keymap", "--no-convert", keymap])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !localectl_ok {
        let _ = std::process::Command::new("/usr/bin/loadkeys")
            .arg(keymap)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

fn apply_live_keyboard_layout(xkb_layout: &str, vconsole_keymap: &str) {
    if !is_valid_xkb_layout(xkb_layout) || !is_valid_vconsole_keymap(vconsole_keymap) {
        return;
    }
    let xkb = xkb_layout.to_owned();
    let keymap = vconsole_keymap.to_owned();
    std::thread::spawn(move || {
        apply_vconsole_keymap_sync(&keymap);
        if let Some(comp) = NeoDeskComp::from_env()
            && let Ok(dirs) = paths::resolve()
        {
            let state_path = dirs.state_dir().join(HYPRLAND_SETTINGS_FILE);
            if write_hyprland_kb_layout(&state_path, &xkb).is_ok() {
                let _ = comp.reload_config();
            }
        }
    });
}

fn fetch_geoip_timezone() -> Option<String> {
    const ENDPOINTS: [&str; 2] = ["https://ipapi.co/timezone/", "http://ip-api.com/line/?fields=timezone"];
    for url in ENDPOINTS {
        let Ok(output) = std::process::Command::new("/usr/bin/curl")
            .args(["-fsSL", "--max-time", "3", url])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        if let Ok(text) = String::from_utf8(output.stdout) {
            let tz = text.trim();
            if is_valid_timezone(tz) {
                return Some(tz.to_owned());
            }
        }
    }
    None
}

fn spawn_geoip_timezone_lookup(
    state: &Rc<InstallerState>,
    tz_drop: &gtk::DropDown,
    tz_hint_lbl: &gtk::Label,
    zones: &Rc<Vec<String>>,
    user_modified: &Rc<Cell<bool>>,
    programmatic: &Rc<Cell<bool>>,
) {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        if let Some(tz) = fetch_geoip_timezone() {
            let _ = tx.send(tz);
        }
    });

    let st = Rc::clone(state);
    let drop_ref = tz_drop.clone();
    let hint_ref = tz_hint_lbl.clone();
    let zones_ref = Rc::clone(zones);
    let modified_ref = Rc::clone(user_modified);
    let prog_ref = Rc::clone(programmatic);
    glib::timeout_add_local(GEOIP_POLL, move || match rx.try_recv() {
        Ok(suggested_tz) => {
            if !modified_ref.get()
                && let Some(pos) = zones_ref.iter().position(|z| z == &suggested_tz)
            {
                prog_ref.set(true);
                drop_ref.set_selected(u32::try_from(pos).unwrap_or(0));
                prog_ref.set(false);
                st.region.borrow_mut().timezone = suggested_tz;
                hint_ref.set_visible(true);
            }
            glib::ControlFlow::Break
        }
        Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

fn build_keyboard_card(state: &Rc<InstallerState>) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    card.append(&gtk::Label::builder().label("Keyboard Layout").halign(gtk::Align::Start).build());
    card.append(
        &gtk::Label::builder()
            .label("Applied immediately in the live session and saved for your installed system and boot unlock.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    let layouts = keyboard_layouts();
    let labels: Vec<&str> = layouts.iter().map(|l| l.label).collect();
    let kb_drop = gtk::DropDown::from_strings(&labels);
    kb_drop.set_enable_search(true);
    kb_drop.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
    let current_kb = state.region.borrow().kb_layout.clone();
    let initial_idx = layouts.iter().position(|l| l.xkb_layout == current_kb).unwrap_or(0);
    kb_drop.set_selected(u32::try_from(initial_idx).unwrap_or(0));
    neodesk_core::a11y::label_dropdown(&kb_drop, "Keyboard Layout", None);
    card.append(&kb_drop);

    let test_entry = gtk::Entry::builder()
        .placeholder_text("Test your keyboard here (try z, y, @, # before entering your password)")
        .build();
    test_entry.update_property(&[gtk::accessible::Property::Label("Test your keyboard here")]);
    card.append(&test_entry);

    let st_kb = Rc::clone(state);
    kb_drop.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        let Some(layout) = keyboard_layouts().get(idx) else { return };
        let changed = {
            let mut reg = st_kb.region.borrow_mut();
            if reg.kb_layout == layout.xkb_layout {
                false
            } else {
                layout.xkb_layout.clone_into(&mut reg.kb_layout);
                layout.vconsole_keymap.clone_into(&mut reg.vconsole_keymap);
                true
            }
        };
        if !changed || st_kb.demo_mode {
            return;
        }
        // Under the live ISO `cage` kiosk session (which reads `XKB_DEFAULT_LAYOUT` only on start),
        // persist the chosen layout & optional user-picked timezone and exit 42 so
        // `neodesk-live-session` immediately restarts `cage` with the live XKB keymap (#111).
        if NeoDeskComp::from_env().is_none()
            && let Some(reload_path) = std::env::var_os(LIVE_KB_RELOAD_ENV).filter(|v| !v.is_empty())
        {
            apply_vconsole_keymap_sync(layout.vconsole_keymap);
            let tz_keep = st_kb.tz_user_modified.get().then(|| st_kb.region.borrow().timezone.clone());
            if write_live_kb_reload_file(Path::new(&reload_path), layout.xkb_layout, tz_keep.as_deref()).is_ok() {
                std::process::exit(LIVE_KB_RELOAD_EXIT_CODE);
            }
        }
        apply_live_keyboard_layout(layout.xkb_layout, layout.vconsole_keymap);
    });
    card
}

fn build_timezone_card(state: &Rc<InstallerState>) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    card.append(&gtk::Label::builder().label("Time Zone").halign(gtk::Align::Start).build());
    let tz_hint_lbl = gtk::Label::builder()
        .label("Suggested from network — confirm or choose below")
        .halign(gtk::Align::Start)
        .wrap(true)
        .visible(false)
        .css_classes(["inst-sub"])
        .build();
    card.append(&tz_hint_lbl);

    let zones = Rc::new(discover_timezones());
    let tz_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let tz_drop = gtk::DropDown::from_strings(&tz_refs);
    tz_drop.set_enable_search(true);
    tz_drop.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
    neodesk_core::a11y::label_dropdown(&tz_drop, "Time Zone", None);

    let initial_tz = state.region.borrow().timezone.clone();
    let default_idx =
        zones.iter().position(|z| z == &initial_tz).or_else(|| zones.iter().position(|z| z == "UTC")).unwrap_or(0);
    tz_drop.set_selected(u32::try_from(default_idx).unwrap_or(0));
    if let Some(initial) = zones.get(default_idx) {
        state.region.borrow_mut().timezone.clone_from(initial);
    }
    card.append(&tz_drop);

    let user_modified = Rc::new(Cell::new(state.tz_user_modified.get()));
    let programmatic = Rc::new(Cell::new(false));
    let st_tz = Rc::clone(state);
    let zones_sel = Rc::clone(&zones);
    let mod_sel = Rc::clone(&user_modified);
    let prog_sel = Rc::clone(&programmatic);
    let hint_sel = tz_hint_lbl.clone();
    tz_drop.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        if let Some(tz) = zones_sel.get(idx) {
            st_tz.region.borrow_mut().timezone.clone_from(tz);
        }
        if !prog_sel.get() {
            mod_sel.set(true);
            st_tz.tz_user_modified.set(true);
            hint_sel.set_visible(false);
        }
    });

    if !state.demo_mode && !state.tz_user_modified.get() {
        spawn_geoip_timezone_lookup(state, &tz_drop, &tz_hint_lbl, &zones, &user_modified, &programmatic);
    }
    card
}

fn build_region_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Region & Keyboard")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("Choose your keyboard layout and time zone so your keys work as expected throughout installation.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    page.append(&build_keyboard_card(state));
    page.append(&build_timezone_card(state));

    let next_btn = gtk::Button::builder()
        .label("Continue to Storage")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st_next = Rc::clone(state);
    next_btn.connect_clicked(move |_| st_next.stack.set_visible_child_name("disk"));
    page.append(&next_btn);
    page
}

fn build_account_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Create User Accounts")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("Set up your administrator account, optional family or team users, and Guest access while the base system installs.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    // 256-bit Recovery Key card (only visible when LUKS2 encryption is enabled).
    state.recovery_card.append(
        &gtk::Label::builder().label("Your 256-Bit Disk Encryption Recovery Key").halign(gtk::Align::Start).build(),
    );
    state.recovery_card.append(&state.recovery_code_lbl);
    state.recovery_card.append(&state.recovery_saved_lbl);
    let rk_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let copy_btn = gtk::Button::builder().label("Copy Recovery Key").css_classes(["inst-secondary"]).build();
    let st_copy = Rc::clone(state);
    copy_btn.connect_clicked(move |_| {
        if let (Some(display), Some(rk)) = (gdk::Display::default(), st_copy.recovery_key.borrow().as_ref()) {
            display.clipboard().set_text(rk.as_str());
            st_copy.recovery_saved_lbl.set_label("Recovery Key copied to clipboard.");
        }
    });
    let save_btn = gtk::Button::builder().label("Save Copy to File").css_classes(["inst-secondary"]).build();
    let st_save = Rc::clone(state);
    save_btn.connect_clicked(move |_| {
        if let Some(rk) = st_save.recovery_key.borrow().as_ref() {
            let dest = st_save
                .demo_recovery_root
                .clone()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(DESKTOP_RECOVERY_FILENAME);
            let doc = render_recovery_key_document(rk, "user", "NeoDesk OS Disk");
            match write_recovery_key_file(&dest, &doc) {
                Ok(()) => st_save.recovery_saved_lbl.set_label(&format!("Saved 0600 copy to {}", dest.display())),
                Err(err) => st_save.recovery_saved_lbl.set_label(&format!("Save error: {err}")),
            }
        }
    });
    rk_actions.append(&copy_btn);
    rk_actions.append(&save_btn);
    state.recovery_card.append(&rk_actions);
    page.append(&state.recovery_card);

    page.append(&build_account_card(state));
    page
}

fn build_codecs_included_card() -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["inst-card"]).build();
    let hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    hdr.append(
        &gtk::Label::builder().label("Codecs & Media Compatibility").halign(gtk::Align::Start).hexpand(true).build(),
    );
    hdr.append(
        &gtk::Label::builder()
            .label("Included Automatically")
            .valign(gtk::Align::Center)
            .css_classes(["inst-count-pill", "has-selection"])
            .build(),
    );
    card.append(&hdr);
    let gpus = detect_gpus_in(Path::new("/sys/bus/pci/devices"));
    card.append(
        &gtk::Label::builder()
            .label(media_codec_summary(&gpus))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    card
}

fn build_optional_software_card(state: &Rc<InstallerState>) -> gtk::Box {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    card.append(
        &gtk::Label::builder().label("Optional Software (Installed in Parallel)").halign(gtk::Align::Start).build(),
    );
    card.append(
        &gtk::Label::builder()
            .label("Expand any category to choose specific apps or select/deselect the whole group.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    for bundle in CURATED_BUNDLES {
        card.append(&build_category_dropdown(state, bundle));
    }
    card
}

fn build_category_dropdown(state: &Rc<InstallerState>, bundle: &'static crate::hardware::AppBundle) -> gtk::Box {
    let total = bundle.apps.len();
    let container =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).css_classes(["inst-dropdown"]).build();

    let chevron = gtk::Image::builder().icon_name("pan-end-symbolic").pixel_size(14).build();
    let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    text_col.append(&gtk::Label::builder().label(bundle.title).halign(gtk::Align::Start).build());
    text_col.append(
        &gtk::Label::builder()
            .label(bundle.summary)
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let count_lbl = gtk::Label::builder()
        .label(format!("0 / {total}"))
        .valign(gtk::Align::Center)
        .css_classes(["inst-count-pill"])
        .build();

    let hdr_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    hdr_row.append(&chevron);
    hdr_row.append(&text_col);
    hdr_row.append(&count_lbl);

    let toggle_btn = gtk::Button::builder().child(&hdr_row).css_classes(["inst-dropdown-toggle"]).build();
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(150)
        .reveal_child(false)
        .build();

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["inst-dropdown-body"])
        .build();

    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    let select_all_btn = gtk::Button::builder().label("Select All").css_classes(["inst-mini"]).build();
    let deselect_all_btn = gtk::Button::builder().label("Deselect All").css_classes(["inst-mini"]).build();
    actions.append(&select_all_btn);
    actions.append(&deselect_all_btn);
    body.append(&actions);

    let grid = gtk::Grid::builder().column_homogeneous(true).column_spacing(12).row_spacing(4).build();
    let checks: Rc<RefCell<Vec<gtk::CheckButton>>> = Rc::new(RefCell::new(Vec::with_capacity(total)));

    for (idx, app) in bundle.apps.iter().enumerate() {
        let cb = gtk::CheckButton::with_label(app.label);
        checks.borrow_mut().push(cb.clone());
        let st = Rc::clone(state);
        let pkg = app.package.to_owned();
        let checks_ref = Rc::clone(&checks);
        let count_ref = count_lbl.clone();
        cb.connect_toggled(move |btn| {
            let active = btn.is_active();
            if let Some(tx) = st.worker_tx.borrow().as_ref() {
                let _ = tx.send(WorkerCommand::SetPackage { package: pkg.clone(), selected: active });
            }
            let selected_count = checks_ref.borrow().iter().filter(|c| c.is_active()).count();
            count_ref.set_label(&format!("{selected_count} / {total}"));
            if selected_count > 0 {
                count_ref.add_css_class("has-selection");
            } else {
                count_ref.remove_css_class("has-selection");
            }
        });
        let col_idx = i32::try_from(idx % 2).unwrap_or(0);
        let row_idx = i32::try_from(idx / 2).unwrap_or(0);
        grid.attach(&cb, col_idx, row_idx, 1, 1);
    }
    body.append(&grid);

    let checks_all = Rc::clone(&checks);
    select_all_btn.connect_clicked(move |_| {
        for cb in checks_all.borrow().iter() {
            cb.set_active(true);
        }
    });
    let checks_none = Rc::clone(&checks);
    deselect_all_btn.connect_clicked(move |_| {
        for cb in checks_none.borrow().iter() {
            cb.set_active(false);
        }
    });

    let rev_ref = revealer.clone();
    let chev_ref = chevron.clone();
    toggle_btn.connect_clicked(move |_| {
        let open = !rev_ref.reveals_child();
        rev_ref.set_reveal_child(open);
        chev_ref.set_icon_name(Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
    });

    revealer.set_child(Some(&body));
    container.append(&toggle_btn);
    container.append(&revealer);
    container
}

struct ExtraUserRow {
    id: usize,
    name_entry: gtk::Entry,
    user_entry: gtk::Entry,
    pass_entry: gtk::PasswordEntry,
    admin_check: gtk::CheckButton,
}

fn append_extra_user_row(
    list_box: &gtk::Box,
    rows: &Rc<RefCell<Vec<ExtraUserRow>>>,
    next_id: &Rc<Cell<usize>>,
    empty_lbl: &gtk::Label,
) {
    let row_id = next_id.get();
    next_id.set(row_id + 1);
    empty_lbl.set_visible(false);

    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["inst-dropdown", "inst-dropdown-body"])
        .build();
    let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
    let name_entry = gtk::Entry::builder().placeholder_text("Full Name").build();
    let user_entry = gtk::Entry::builder().placeholder_text("Username (lowercase)").build();
    top_row.append(&name_entry);
    top_row.append(&user_entry);

    let bottom_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let pass_entry =
        gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).hexpand(true).build();
    let admin_check = gtk::CheckButton::with_label("Administrator");
    admin_check.set_valign(gtk::Align::Center);
    let remove_btn = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Remove user")
        .valign(gtk::Align::Center)
        .css_classes(["inst-close"])
        .build();
    bottom_row.append(&pass_entry);
    bottom_row.append(&admin_check);
    bottom_row.append(&remove_btn);

    tile.append(&top_row);
    tile.append(&bottom_row);
    list_box.append(&tile);

    rows.borrow_mut().push(ExtraUserRow { id: row_id, name_entry, user_entry, pass_entry, admin_check });

    let list_ref = list_box.clone();
    let tile_ref = tile.clone();
    let rows_ref = Rc::clone(rows);
    let empty_ref = empty_lbl.clone();
    remove_btn.connect_clicked(move |_| {
        list_ref.remove(&tile_ref);
        let mut guard = rows_ref.borrow_mut();
        guard.retain(|r| r.id != row_id);
        if guard.is_empty() {
            empty_ref.set_visible(true);
        }
    });
}

fn build_guest_card() -> (gtk::Box, gtk::Switch) {
    let row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["inst-card"]).build();
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    col.append(&gtk::Label::builder().label("Enable Guest Account").halign(gtk::Align::Start).build());
    col.append(
        &gtk::Label::builder()
            .label("Sandboxed session for visitors (files clear automatically on reboot). You can optionally protect it with a PIN in the next step.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    let sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
    sw.update_property(&[gtk::accessible::Property::Label("Enable Guest Account")]);
    row.append(&col);
    row.append(&sw);
    (row, sw)
}

fn build_primary_account_card() -> (gtk::Box, gtk::Entry, gtk::Entry, gtk::PasswordEntry) {
    let primary =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    primary.append(&gtk::Label::builder().label("Primary Administrator").halign(gtk::Align::Start).build());
    let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
    let name_entry = gtk::Entry::builder().placeholder_text("Full Name (e.g. Alex Rivera)").build();
    let user_entry = gtk::Entry::builder().placeholder_text("Username (lowercase, e.g. alex)").build();
    row.append(&name_entry);
    row.append(&user_entry);
    let pass_entry = gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).build();
    primary.append(&row);
    primary.append(&pass_entry);
    (primary, name_entry, user_entry, pass_entry)
}

fn build_additional_users_card() -> (gtk::Box, Rc<RefCell<Vec<ExtraUserRow>>>) {
    let extra_card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["inst-card"]).build();
    let extra_hdr = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    extra_hdr.append(
        &gtk::Label::builder()
            .label("Additional Users (Optional)")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build(),
    );
    let add_user_btn = gtk::Button::builder().label("+ Add User").css_classes(["inst-mini"]).build();
    extra_hdr.append(&add_user_btn);
    let empty_lbl = gtk::Label::builder()
        .label("No additional users added. Click \"+ Add User\" to create standard or administrator accounts.")
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["inst-sub"])
        .build();
    let extra_list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    extra_card.append(&extra_hdr);
    extra_card.append(&empty_lbl);
    extra_card.append(&extra_list);

    let extra_rows: Rc<RefCell<Vec<ExtraUserRow>>> = Rc::new(RefCell::new(Vec::new()));
    let next_id = Rc::new(Cell::new(1_usize));
    let rows_add = Rc::clone(&extra_rows);
    add_user_btn.connect_clicked(move |_| append_extra_user_row(&extra_list, &rows_add, &next_id, &empty_lbl));
    (extra_card, extra_rows)
}

fn build_account_card(state: &Rc<InstallerState>) -> gtk::Box {
    let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    let (primary, name_entry, user_entry, pass_entry) = build_primary_account_card();
    outer.append(&primary);

    let (extra_card, extra_rows) = build_additional_users_card();
    outer.append(&extra_card);

    // Guest Account card.
    let (guest_card, guest_sw) = build_guest_card();
    outer.append(&guest_card);

    let err_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["inst-warn"]).visible(false).build();
    outer.append(&err_lbl);

    let next_btn = gtk::Button::builder()
        .label("Continue to Security PIN")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st = Rc::clone(state);
    let n_ref = name_entry.clone();
    let u_ref = user_entry.clone();
    let p_ref = pass_entry.clone();
    let e_ref = err_lbl.clone();
    let rows_fin = Rc::clone(&extra_rows);
    let g_ref = guest_sw.clone();
    next_btn.connect_clicked(move |_| {
        let username = u_ref.text().trim().to_owned();
        let password = p_ref.text().to_string();
        let enable_guest = g_ref.is_active();
        let extra_users: Vec<ExtraUser> = rows_fin
            .borrow()
            .iter()
            .map(|r| ExtraUser {
                full_name: r.name_entry.text().trim().to_owned(),
                username: r.user_entry.text().trim().to_owned(),
                password: r.pass_entry.text().to_string(),
                is_admin: r.admin_check.is_active(),
            })
            .collect();
        if let Err(msg) = validate_account_plan(&username, &password, &extra_users, enable_guest) {
            e_ref.set_label(&msg);
            e_ref.set_visible(true);
            return;
        }
        e_ref.set_visible(false);
        *st.account_draft.borrow_mut() = AccountDraft {
            full_name: n_ref.text().trim().to_owned(),
            username: username.clone(),
            password,
            extra_users,
            enable_guest,
            region: st.region.borrow().clone(),
        };
        if let Some(pw) = st.pin_widgets.borrow().as_ref() {
            pw.primary_title.set_label(&format!("Set a Quick-Unlock PIN for {username}"));
            pw.guest_card.set_visible(enable_guest);
            if !enable_guest {
                pw.guest_switch.set_active(false);
            }
            pw.err_lbl.set_visible(false);
        }
        st.stack.set_visible_child_name("pin");
    });

    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let back_btn = gtk::Button::builder().label("Back to Software").css_classes(["inst-secondary"]).build();
    let st_back = Rc::clone(state);
    back_btn.connect_clicked(move |_| {
        st_back.stack.set_visible_child_name("apps");
    });
    actions.append(&back_btn);
    actions.append(&gtk::Box::builder().hexpand(true).build());
    actions.append(&next_btn);
    outer.append(&actions);
    outer
}

fn pin_kind_from_dropdown(dd: &gtk::DropDown) -> PinKind {
    match dd.selected() {
        1 => PinKind::Pin6,
        2 => PinKind::Alphanumeric,
        _ => PinKind::Pin4,
    }
}

#[derive(Clone)]
struct PinCardControls {
    card: gtk::Box,
    title: gtk::Label,
    switch: gtk::Switch,
    format_dd: gtk::DropDown,
    pin_entry: gtk::PasswordEntry,
    confirm_entry: gtk::PasswordEntry,
}

impl PinCardControls {
    fn validate(&self, label: &str, allowed: bool) -> Result<Option<crate::live::PinSetup>, String> {
        validate_pin_setup(
            label,
            allowed && self.switch.is_active(),
            pin_kind_from_dropdown(&self.format_dd),
            &self.pin_entry.text(),
            &self.confirm_entry.text(),
        )
    }
}

fn build_pin_card(title_text: &str, subtitle_text: &str, switch_a11y: &str) -> PinCardControls {
    let card =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["inst-card"]).build();
    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
    let copy = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let title = gtk::Label::builder().label(title_text).halign(gtk::Align::Start).build();
    let sub = gtk::Label::builder()
        .label(subtitle_text)
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["inst-sub"])
        .build();
    copy.append(&title);
    copy.append(&sub);
    let sw = gtk::Switch::builder().valign(gtk::Align::Center).build();
    sw.update_property(&[gtk::accessible::Property::Label(switch_a11y)]);
    header.append(&copy);
    header.append(&sw);
    card.append(&header);

    let fields = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).visible(false).build();
    let format_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let format_lbl = gtk::Label::builder()
        .label("PIN format")
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .css_classes(["inst-sub"])
        .build();
    format_row.append(&format_lbl);
    let format_dd = gtk::DropDown::from_strings(&["4-digit PIN", "6-digit PIN", "Alphanumeric PIN"]);
    format_dd.set_selected(0);
    neodesk_core::a11y::label_dropdown_with(&format_dd, &format_lbl, None);
    format_row.append(&format_dd);
    fields.append(&format_row);

    let entry_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
    let pin_entry = gtk::PasswordEntry::builder().placeholder_text("Enter 4-digit PIN").show_peek_icon(true).build();
    let confirm_entry =
        gtk::PasswordEntry::builder().placeholder_text("Confirm 4-digit PIN").show_peek_icon(true).build();
    entry_row.append(&pin_entry);
    entry_row.append(&confirm_entry);
    fields.append(&entry_row);
    card.append(&fields);

    let pin_ph = pin_entry.clone();
    let conf_ph = confirm_entry.clone();
    format_dd.connect_selected_notify(move |dd| {
        let kind = pin_kind_from_dropdown(dd);
        pin_ph.set_placeholder_text(Some(&format!("Enter {}", kind.label())));
        conf_ph.set_placeholder_text(Some(&format!("Confirm {}", kind.label())));
    });

    let fields_ref = fields;
    let pin_focus = pin_entry.clone();
    sw.connect_active_notify(move |toggle| {
        let active = toggle.is_active();
        fields_ref.set_visible(active);
        if active {
            pin_focus.grab_focus();
        }
    });

    PinCardControls { card, title, switch: sw, format_dd, pin_entry, confirm_entry }
}

fn build_pin_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Optional Quick-Unlock PIN")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label("Would you like to set a quick-unlock PIN for your primary account, or protect the Guest account from unwanted entry? You can skip this and configure PINs anytime in Settings.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    let primary = build_pin_card(
        "Set a Quick-Unlock PIN for Primary Account",
        "Sign in and unlock your desktop faster with a 4-digit, 6-digit, or alphanumeric PIN while keeping your full password.",
        "Set a PIN for primary account",
    );
    let guest = build_pin_card(
        "Protect Guest Account with a PIN",
        "Require a PIN to enter the Guest session and prevent unwanted entry. Leave off for 1-click passwordless Guest login.",
        "Set a PIN for Guest account",
    );
    guest.card.set_visible(false);
    page.append(&primary.card);
    page.append(&guest.card);

    let err_lbl =
        gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["inst-warn"]).visible(false).build();
    page.append(&err_lbl);

    let finish_btn = gtk::Button::builder()
        .label("Skip PIN & Finish Install")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();

    *state.pin_widgets.borrow_mut() = Some(PinStepWidgets {
        primary_title: primary.title.clone(),
        guest_card: guest.card.clone(),
        guest_switch: guest.switch.clone(),
        err_lbl: err_lbl.clone(),
        finish_btn: finish_btn.clone(),
    });

    let update_label = {
        let p_sw = primary.switch.clone();
        let g_sw = guest.switch.clone();
        let fin = finish_btn.clone();
        move || {
            let any = p_sw.is_active() || g_sw.is_active();
            fin.set_label(if any { "Save PIN & Finish Install" } else { "Skip PIN & Finish Install" });
        }
    };
    let u1 = update_label.clone();
    primary.switch.connect_active_notify(move |_| u1());
    guest.switch.connect_active_notify(move |_| update_label());

    wire_pin_finish_button(state, &finish_btn, primary, guest, err_lbl);

    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let back_btn = gtk::Button::builder().label("Back to Accounts").css_classes(["inst-secondary"]).build();
    let st_back = Rc::clone(state);
    back_btn.connect_clicked(move |_| st_back.stack.set_visible_child_name("account"));
    actions.append(&back_btn);
    actions.append(&gtk::Box::builder().hexpand(true).build());
    actions.append(&finish_btn);
    page.append(&actions);
    page
}

fn wire_pin_finish_button(
    state: &Rc<InstallerState>,
    finish_btn: &gtk::Button,
    primary: PinCardControls,
    guest: PinCardControls,
    err_lbl: gtk::Label,
) {
    let st = Rc::clone(state);
    finish_btn.connect_clicked(move |btn| {
        let draft = st.account_draft.borrow().clone();
        let primary_pin = match primary.validate("Primary PIN", true) {
            Ok(pin) => pin,
            Err(msg) => {
                err_lbl.set_label(&msg);
                err_lbl.set_visible(true);
                return;
            }
        };
        let guest_pin = match guest.validate("Guest PIN", draft.enable_guest) {
            Ok(pin) => pin,
            Err(msg) => {
                err_lbl.set_label(&msg);
                err_lbl.set_visible(true);
                return;
            }
        };
        if let Some(tx) = st.worker_tx.borrow().as_ref() {
            let _ = tx.send(WorkerCommand::CommitAccount(Box::new(crate::engine::CommittedAccount {
                full_name: draft.full_name,
                username: draft.username,
                password: draft.password,
                extra_users: draft.extra_users,
                enable_guest: draft.enable_guest,
                primary_pin,
                guest_pin,
                region: draft.region,
            })));
            err_lbl.set_visible(false);
            btn.set_sensitive(false);
            st.stack.set_visible_child_name("showcase");
        }
    });
}

fn build_showcase_slide_widget(slide: &ShowcaseSlide) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(20)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Center)
        .css_classes(["inst-showcase-card"])
        .build();

    // Left: real NeoDesk desktop screenshot inside a crisp Sand-bordered frame.
    let shot_frame = gtk::Box::builder()
        .width_request(400)
        .height_request(256)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["inst-showcase-shot"])
        .build();
    let bytes = glib::Bytes::from_static(slide.screenshot_png);
    if let Ok(texture) = gdk::Texture::from_bytes(&bytes) {
        let pic = gtk::Picture::for_paintable(&texture);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        pic.set_alternative_text(Some(slide.screenshot_alt));
        shot_frame.append(&pic);
    }
    card.append(&shot_frame);

    // Right: headline, concise description, and feature highlight pills.
    let copy_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();

    copy_col.append(
        &gtk::Label::builder()
            .label(slide.title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["inst-showcase-title"])
            .build(),
    );
    copy_col.append(
        &gtk::Label::builder()
            .label(slide.body)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["inst-showcase-body"])
            .build(),
    );

    let badges = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .max_children_per_line(3)
        .halign(gtk::Align::Start)
        .build();
    for highlight in slide.highlights {
        badges.insert(&gtk::Label::builder().label(highlight).css_classes(["inst-pill"]).build(), -1);
    }
    copy_col.append(&badges);
    card.append(&copy_col);
    card
}

fn build_showcase_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["inst-page"]).build();

    let total = SHOWCASE_SLIDES.len();
    let slide_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(220)
        .vhomogeneous(true)
        .build();
    for (idx, slide) in SHOWCASE_SLIDES.iter().enumerate() {
        slide_stack.add_named(&build_showcase_slide_widget(slide), Some(&format!("slide-{idx}")));
    }
    slide_stack.set_visible_child_name("slide-0");
    page.append(&slide_stack);

    let current = Rc::new(Cell::new(0_usize));
    let last_change = Rc::new(Cell::new(Instant::now()));
    let dots: Rc<RefCell<Vec<gtk::Button>>> = Rc::new(RefCell::new(Vec::with_capacity(total)));
    let apply_slide: Rc<dyn Fn(usize)> = Rc::new({
        let cur = Rc::clone(&current);
        let ts = Rc::clone(&last_change);
        let stack_ref = slide_stack.clone();
        let dots_ref = Rc::clone(&dots);
        move |target_idx: usize| {
            let idx = target_idx % total.max(1);
            cur.set(idx);
            ts.set(Instant::now());
            stack_ref.set_visible_child_name(&format!("slide-{idx}"));
            for (i, dot) in dots_ref.borrow().iter().enumerate() {
                if i == idx {
                    dot.add_css_class("active");
                } else {
                    dot.remove_css_class("active");
                }
            }
        }
    });

    // Reset to Slide 1 with a fresh full countdown whenever the user enters the showcase page.
    let go_enter = Rc::clone(&apply_slide);
    state.stack.connect_visible_child_name_notify(move |s| {
        if s.visible_child_name().as_deref() == Some("showcase") {
            go_enter(0);
        }
    });

    let nav = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let prev_btn = gtk::Button::builder().label("Previous").css_classes(["inst-secondary"]).build();
    let next_btn = gtk::Button::builder().label("Next").css_classes(["inst-secondary"]).build();
    let dot_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();

    for idx in 0..total {
        let dot = gtk::Button::builder().valign(gtk::Align::Center).css_classes(["inst-dot"]).build();
        dot.update_property(&[gtk::accessible::Property::Label(&format!("Slide {}", idx + 1))]);
        if idx == 0 {
            dot.add_css_class("active");
        }
        let go = Rc::clone(&apply_slide);
        dot.connect_clicked(move |_| go(idx));
        dots.borrow_mut().push(dot.clone());
        dot_row.append(&dot);
    }

    let cur_prev = Rc::clone(&current);
    let go_prev = Rc::clone(&apply_slide);
    prev_btn.connect_clicked(move |_| go_prev(prev_slide_index(cur_prev.get(), total)));

    let cur_next = Rc::clone(&current);
    let go_next = Rc::clone(&apply_slide);
    next_btn.connect_clicked(move |_| go_next(next_slide_index(cur_next.get(), total)));

    nav.append(&prev_btn);
    nav.append(&dot_row);
    nav.append(&next_btn);
    page.append(&nav);

    let st_done = Rc::clone(state);
    state.showcase_continue_btn.connect_clicked(move |_| {
        st_done.stack.set_visible_child_name("done");
    });
    page.append(&state.showcase_continue_btn);

    let outer_stack = state.stack.clone();
    let cur_auto = Rc::clone(&current);
    let ts_auto = Rc::clone(&last_change);
    let go_auto = Rc::clone(&apply_slide);
    glib::timeout_add_seconds_local(1, move || {
        if outer_stack.visible_child_name().as_deref() == Some("showcase")
            && ts_auto.get().elapsed() >= Duration::from_secs(AUTO_ADVANCE_SECS)
        {
            go_auto(next_slide_index(cur_auto.get(), total));
        }
        glib::ControlFlow::Continue
    });

    page
}

fn build_error_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("Installation Could Not Finish")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(
        &gtk::Label::builder()
            .label(format!(
                "Check your network connection or drive selection and try again. Full technical log: {}",
                crate::live::INSTALLER_LOG_PATH
            ))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );
    page.append(&state.error_summary_lbl);

    let log_view = gtk::TextView::builder()
        .buffer(&state.error_log_buf)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .css_classes(["inst-log-view"])
        .build();
    let log_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_height(170)
        .max_content_height(250)
        .vexpand(true)
        .css_classes(["inst-scroll", "inst-log-scroll"])
        .child(&log_view)
        .build();
    page.append(&log_scroll);

    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let exit_label = if state.demo_mode { "Close Preview" } else { "Restart" };
    let exit_btn = gtk::Button::builder().label(exit_label).css_classes(["inst-secondary"]).build();
    let win = state.window.clone();
    let demo = state.demo_mode;
    exit_btn.connect_clicked(move |_| {
        if !demo {
            let _ = std::process::Command::new("/usr/bin/systemctl").arg("reboot").spawn();
        }
        win.close();
    });

    let retry_btn = gtk::Button::builder().label("Try Again").css_classes(["inst-primary"]).build();
    let st_retry = Rc::clone(state);
    retry_btn.connect_clicked(move |_| {
        *st_retry.worker_tx.borrow_mut() = None;
        st_retry.progress_bar.set_fraction(0.0);
        st_retry.progress_lbl.set_label("");
        st_retry.showcase_continue_btn.set_visible(false);
        if let Some(ref pw) = *st_retry.pin_widgets.borrow() {
            pw.finish_btn.set_sensitive(true);
            pw.err_lbl.set_visible(false);
        }
        refresh_disk_screen_on_retry(&st_retry);
        st_retry.stack.set_visible_child_name("disk");
    });

    actions.append(&exit_btn);
    actions.append(&gtk::Box::builder().hexpand(true).build());
    actions.append(&retry_btn);
    page.append(&actions);
    page
}

fn build_done_screen(state: &Rc<InstallerState>) -> gtk::Box {
    let page =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["inst-page"]).build();
    page.append(
        &gtk::Label::builder()
            .label("NeoDesk OS Is Ready")
            .halign(gtk::Align::Start)
            .css_classes(["inst-heading"])
            .build(),
    );
    page.append(&state.done_note_lbl);
    let label = if state.demo_mode { "Close Installer Preview" } else { "Restart Into NeoDesk OS" };
    let btn = gtk::Button::builder().label(label).halign(gtk::Align::End).css_classes(["inst-primary"]).build();
    let win = state.window.clone();
    let demo = state.demo_mode;
    btn.connect_clicked(move |_| {
        if !demo {
            let _ = std::process::Command::new("/usr/bin/systemctl").arg("reboot").spawn();
        }
        win.close();
    });
    page.append(&btn);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slate_overlay_css_renders_canonical_glass_sheet_and_scrim() {
        let css = build_slate_overlay_css();
        assert!(css.contains(".neodesk-glass"), "missing canonical .neodesk-glass rules");
        assert!(css.contains(".neodesk-scrim"), "missing Settings-style scrim");
        assert!(css.contains(".neodesk-sheet.inst-sheet"), "missing centred installer sheet rules");
        assert!(css.contains("#8a9db6"), "missing canonical Slate accent");
        assert!(css.contains(".inst-log-scroll"), "missing scrollable error log styling");
    }

    #[test]
    fn summarize_install_error_condenses_multiline_pacman_output_cleanly() {
        let raw = "online OS package installation failed: pacman exited with 1: error: gvfs-mtp: unknown trust\nerror: smbclient: unknown trust\nerror: lib32-openssl: unknown trust\n";
        let summary = summarize_install_error(raw);
        assert!(!summary.contains('\n'), "summary must stay single-line");
        assert!(summary.chars().count() <= 161, "summary exceeded max width: {summary}");
        assert!(summary.starts_with("online OS package installation failed:"));
    }

    #[test]
    fn initial_region_and_live_kb_reload_file_round_trip() {
        let reg = initial_region_from_opts(Some("de"), Some("Europe/Berlin"));
        assert_eq!(reg.kb_layout, "de");
        assert_eq!(reg.vconsole_keymap, "de-latin1");
        assert_eq!(reg.timezone, "Europe/Berlin");

        let bad = initial_region_from_opts(Some("us;rm -rf /"), Some("../etc/passwd"));
        assert_eq!(bad.kb_layout, "us");
        assert_ne!(bad.timezone, "../etc/passwd");

        let dir = tempfile::tempdir().expect("tempdir");
        let reload_file = dir.path().join("reload");
        write_live_kb_reload_file(&reload_file, "de", Some("Europe/Berlin")).expect("write reload");
        assert_eq!(std::fs::read_to_string(&reload_file).expect("read"), "de\nEurope/Berlin\n");
        assert!(write_live_kb_reload_file(&reload_file, "de;id", None).is_err());
    }
}
