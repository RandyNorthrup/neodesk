// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Sand frosted-glass GTK 4 centered overlay installer for NeoDesk OS (`neodesk-installer`).
//!
//! Styled directly with the canonical Sand theme (`neodesk_core::theme::model::builtin("sand")`)
//! using the exact same centred `.neodesk-glass` / `.neodesk-sheet` overlay presentation as Settings:
//! - On compositors with `wlr-layer-shell` (Hyprland, `neodesk-comp`, Sway), renders as a transparent
//!   `Layer::Overlay` surface with a subtle scrim over the desktop and a centred floating glass sheet.
//! - On live ISO kiosk compositors without layer-shell (`cage`), renders the exact same centred floating
//!   glass sheet over a warm dark Sand radial-gradient backdrop rather than stretching fullscreen.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neodesk_core::config::AppearanceConfig;
use neodesk_core::responsive::overlay_sheet_size;
use neodesk_core::theme::model;
use neodesk_core::theme::render::neodesk_css::{self, DEFAULT_BLUR_PX, DEFAULT_RADIUS_PX};

use crate::crypto::{DESKTOP_RECOVERY_FILENAME, RecoveryKey, render_recovery_key_document, write_recovery_key_file};
use crate::disk::{InstallTarget, TargetKind, build_partition_plan, low_battery_warning};
use crate::engine::{WorkerCommand, start_background_install, validate_account_plan};
use crate::hardware::CURATED_BUNDLES;
use crate::live::ExtraUser;
use crate::showcase::{AUTO_ADVANCE_SECS, SHOWCASE_SLIDES, ShowcaseSlide, next_slide_index, prev_slide_index};

/// Centred glass sheet default width (matches Settings' floating overlay scale).
pub const SHEET_WIDTH_PX: i32 = 920;
/// Centred glass sheet default height (matches Settings' floating overlay scale).
pub const SHEET_HEIGHT_PX: i32 = 640;
const SHEET_MIN_W: i32 = 340;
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
  background: radial-gradient(circle at 22% 14%, #2c2419 0%, #110e0a 78%);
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
  color: #cdab7e;
}
.inst-pill {
  font-size: 8.5pt;
  font-weight: 600;
  color: #cdab7e;
  background: rgba(205, 171, 126, 0.14);
  border: 1px solid rgba(205, 171, 126, 0.32);
  border-radius: 999px;
  padding: 2px 10px;
}
.inst-heading {
  font-size: 20pt;
  font-weight: 700;
  color: #f8f1e6;
}
.inst-sub {
  font-size: 10pt;
  color: rgba(236, 220, 195, 0.78);
}
.inst-card,
.neodesk-glass button.inst-card {
  background: rgba(74, 62, 44, 0.34);
  border: 1px solid rgba(205, 171, 126, 0.26);
  border-radius: 14px;
  padding: 13px 16px;
  color: #f8f1e6;
  box-shadow: none;
}
.neodesk-glass button.inst-card:hover {
  background: rgba(205, 171, 126, 0.16);
  border-color: rgba(205, 171, 126, 0.55);
}
.inst-card.selected,
.neodesk-glass button.inst-card.selected {
  background: rgba(205, 171, 126, 0.24);
  border-color: #cdab7e;
  color: #f8f1e6;
}
.inst-card label,
.neodesk-glass button.inst-card label {
  color: #f8f1e6;
}
.inst-card label.inst-sub,
.neodesk-glass button.inst-card label.inst-sub {
  color: rgba(236, 220, 195, 0.80);
}
.inst-warn {
  background: rgba(186, 118, 56, 0.20);
  border: 1px solid rgba(224, 176, 122, 0.55);
  border-radius: 12px;
  padding: 12px 16px;
  color: #f8f1e6;
}
.inst-key {
  font-family: monospace;
  font-size: 11pt;
  font-weight: 700;
  color: #f8f1e6;
  background: rgba(17, 14, 10, 0.75);
  border: 1px solid rgba(205, 171, 126, 0.45);
  border-radius: 10px;
  padding: 10px 14px;
}
.neodesk-glass button.inst-primary {
  background: #cdab7e;
  color: #110e0a;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
.neodesk-glass button.inst-primary:hover { background: #e2caaa; }
.neodesk-glass button.inst-danger {
  background: #c96b54;
  color: #110e0a;
  font-weight: 700;
  border: none;
  border-radius: 11px;
  padding: 10px 22px;
  box-shadow: none;
}
.neodesk-glass button.inst-secondary {
  background: rgba(74, 62, 44, 0.45);
  color: #f8f1e6;
  border: 1px solid rgba(205, 171, 126, 0.32);
  border-radius: 11px;
  padding: 9px 18px;
  box-shadow: none;
}
.neodesk-glass button.inst-close {
  border-radius: 999px;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  background: rgba(236, 220, 195, 0.08);
  border: 1px solid rgba(205, 171, 126, 0.22);
  color: #f8f1e6;
  box-shadow: none;
}
.neodesk-glass button.inst-close:hover {
  background: rgba(205, 171, 126, 0.22);
}
progressbar.inst-progress trough {
  min-height: 8px;
  border-radius: 999px;
  background: rgba(74, 62, 44, 0.55);
}
progressbar.inst-progress progress {
  min-height: 8px;
  border-radius: 999px;
  background: #cdab7e;
}
.inst-page {
  padding-right: 16px;
}
.inst-dropdown {
  background: rgba(17, 14, 10, 0.38);
  border: 1px solid rgba(205, 171, 126, 0.20);
  border-radius: 12px;
}
.neodesk-glass button.inst-dropdown-toggle {
  background: transparent;
  border: none;
  border-radius: 12px;
  padding: 10px 14px;
  color: #f8f1e6;
  box-shadow: none;
}
.neodesk-glass button.inst-dropdown-toggle:hover {
  background: rgba(205, 171, 126, 0.10);
}
.inst-dropdown-body {
  padding: 8px 14px 12px 14px;
  border-top: 1px solid rgba(205, 171, 126, 0.14);
}
.inst-count-pill {
  font-size: 8.5pt;
  font-weight: 600;
  color: rgba(236, 220, 195, 0.72);
  background: rgba(74, 62, 44, 0.45);
  border: 1px solid rgba(205, 171, 126, 0.20);
  border-radius: 999px;
  padding: 2px 9px;
}
.inst-count-pill.has-selection {
  color: #110e0a;
  background: #cdab7e;
  border-color: #cdab7e;
}
.neodesk-glass button.inst-mini {
  font-size: 8.5pt;
  font-weight: 600;
  color: #ecdcc3;
  background: rgba(74, 62, 44, 0.40);
  border: 1px solid rgba(205, 171, 126, 0.24);
  border-radius: 8px;
  padding: 4px 10px;
  min-height: 0;
  box-shadow: none;
}
.neodesk-glass button.inst-mini:hover {
  background: rgba(205, 171, 126, 0.20);
  border-color: rgba(205, 171, 126, 0.50);
}
.inst-dropdown-body checkbutton {
  color: #f8f1e6;
  padding: 4px 6px;
  border-radius: 8px;
}
.inst-dropdown-body checkbutton:hover {
  background: rgba(205, 171, 126, 0.08);
}
.inst-dropdown-body checkbutton check {
  background: rgba(17, 14, 10, 0.65);
  border: 1px solid rgba(205, 171, 126, 0.45);
  border-radius: 5px;
  min-width: 16px;
  min-height: 16px;
}
.inst-dropdown-body checkbutton check:checked {
  background: #cdab7e;
  border-color: #cdab7e;
  color: #110e0a;
}
scrolledwindow.inst-scroll scrollbar.vertical {
  margin-left: 4px;
}
scrolledwindow.inst-scroll scrollbar slider {
  min-width: 6px;
  border-radius: 999px;
  background: rgba(205, 171, 126, 0.32);
}
scrolledwindow.inst-scroll scrollbar slider:hover {
  background: rgba(205, 171, 126, 0.58);
}
.inst-showcase-card {
  background: linear-gradient(155deg, rgba(74, 62, 44, 0.40), rgba(30, 25, 18, 0.72));
  border: 1px solid rgba(205, 171, 126, 0.34);
  border-radius: 18px;
  padding: 20px 22px;
}
.inst-showcase-shot {
  background: rgba(17, 14, 10, 0.78);
  border: 1px solid rgba(205, 171, 126, 0.30);
  border-radius: 12px;
  padding: 6px;
}
.inst-showcase-title {
  font-size: 16.5pt;
  font-weight: 700;
  color: #f8f1e6;
}
.inst-showcase-body {
  font-size: 10pt;
  color: rgba(236, 220, 195, 0.86);
}
.neodesk-glass button.inst-dot {
  min-width: 8px;
  min-height: 8px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: rgba(205, 171, 126, 0.28);
  box-shadow: none;
}
.neodesk-glass button.inst-dot:hover {
  background: rgba(205, 171, 126, 0.55);
}
.neodesk-glass button.inst-dot.active {
  min-width: 24px;
  background: #cdab7e;
}
";

/// Render the combined canonical Sand theme glass CSS and installer overlay styles.
#[must_use]
pub fn build_sand_overlay_css() -> String {
    let look = AppearanceConfig::default();
    let blur = u32::try_from(look.glass_blur).unwrap_or(DEFAULT_BLUR_PX);
    let radius = u32::try_from(look.corner_radius).unwrap_or(DEFAULT_RADIUS_PX);
    let theme_css = model::builtin("sand")
        .map(|sand| neodesk_css::render(&sand, look.glass_opacity, blur, radius))
        .unwrap_or_default();
    format!("{theme_css}\n{OVERLAY_CSS}")
}

/// Options passed into the Sand GTK 4 installer overlay.
#[derive(Debug, Clone)]
pub struct WindowOptions {
    /// Synthetic safe demo mode (never touches real host block devices).
    pub demo_mode: bool,
    /// Optional sandbox root where the `0600` Desktop Recovery Key is written in `--demo` mode.
    pub demo_recovery_root: Option<PathBuf>,
    /// Available safe destinations (live USB already excluded).
    pub targets: Vec<InstallTarget>,
}

struct InstallerState {
    window: gtk::ApplicationWindow,
    stack: gtk::Stack,
    targets: Vec<InstallTarget>,
    selected_idx: Cell<usize>,
    encrypt_enabled: Cell<bool>,
    recovery_key: RefCell<Option<RecoveryKey>>,
    worker_tx: RefCell<Option<Sender<WorkerCommand>>>,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    confirm_box: gtk::Box,
    confirm_lbl: gtk::Label,
    recovery_card: gtk::Box,
    recovery_code_lbl: gtk::Label,
    recovery_saved_lbl: gtk::Label,
    done_note_lbl: gtk::Label,
    showcase_continue_btn: gtk::Button,
    demo_mode: bool,
    demo_recovery_root: Option<PathBuf>,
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
    let progress_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["inst-sub"]).wrap(true).build();
    let confirm_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .visible(false)
        .css_classes(["inst-warn"])
        .build();
    let confirm_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).build();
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

    Rc::new(InstallerState {
        window: window.clone(),
        stack: stack.clone(),
        targets: opts.targets,
        selected_idx: Cell::new(0),
        encrypt_enabled: Cell::new(false),
        recovery_key: RefCell::new(None),
        worker_tx: RefCell::new(None),
        progress_bar,
        progress_lbl,
        confirm_box,
        confirm_lbl,
        recovery_card,
        recovery_code_lbl,
        recovery_saved_lbl,
        done_note_lbl,
        showcase_continue_btn,
        demo_mode: opts.demo_mode,
        demo_recovery_root: opts.demo_recovery_root,
    })
}

/// Build and present the Settings-style centred Sand frosted-glass NeoDesk OS installer overlay.
pub fn open_window(app: &gtk::Application, opts: WindowOptions) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
        settings.set_gtk_cursor_blink(false);
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&build_sand_overlay_css());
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
        .label("Step 1 of 3 · Storage")
        .valign(gtk::Align::Center)
        .css_classes(["inst-sub"])
        .build();
    let progress_banner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
    progress_banner.append(&state.progress_bar);
    progress_banner.append(&state.progress_lbl);

    stack.add_named(&build_disk_screen(&state), Some("disk"));
    stack.add_named(&build_optional_software_screen(&state), Some("apps"));
    stack.add_named(&build_account_screen(&state), Some("account"));
    stack.add_named(&build_showcase_screen(&state), Some("showcase"));
    stack.add_named(&build_done_screen(&state), Some("done"));
    stack.set_visible_child_name("disk");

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
            Some("apps") => ("Step 2 of 3 · Optional Software", true),
            Some("account") => ("Step 3 of 3 · Accounts", true),
            Some("showcase") => ("Installing NeoDesk OS", true),
            Some("done") => ("Complete", false),
            _ => ("Step 1 of 3 · Storage", false),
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

    if let Some(pct) = low_battery_warning(std::path::Path::new("/sys/class/power_supply")) {
        let warn = gtk::Label::builder()
            .label(format!("Battery is low ({pct}%). Plug in AC power before starting installation."))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-warn"])
            .build();
        page.append(&warn);
    }

    page.append(&build_target_cards(state));
    page.append(&build_encryption_row(state));

    // Inline destructive confirmation gate for disks with data or existing partitions.
    state.confirm_box.append(&state.confirm_lbl);
    let confirm_actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let cancel_confirm = gtk::Button::builder().label("Cancel").css_classes(["inst-secondary"]).build();
    let st_cc = Rc::clone(state);
    cancel_confirm.connect_clicked(move |_| st_cc.confirm_box.set_visible(false));
    let confirm_go = gtk::Button::builder().label("Confirm Erase & Start Install").css_classes(["inst-danger"]).build();
    let st_go = Rc::clone(state);
    confirm_go.connect_clicked(move |_| begin_install_now(&st_go));
    confirm_actions.append(&cancel_confirm);
    confirm_actions.append(&confirm_go);
    state.confirm_box.append(&confirm_actions);
    page.append(&state.confirm_box);

    let start_btn = gtk::Button::builder()
        .label("Install NeoDesk OS")
        .halign(gtk::Align::End)
        .css_classes(["inst-primary"])
        .build();
    let st_start = Rc::clone(state);
    start_btn.connect_clicked(move |_| {
        let Some(target) = st_start.targets.get(st_start.selected_idx.get()) else { return };
        if target.has_data || target.kind == TargetKind::ReplacePartition {
            let action = if target.kind == TargetKind::ReplacePartition {
                format!("Delete partition {} ({}) and replace it with NeoDesk OS? All data on this partition will be permanently erased.", target.display_name, target.data_summary)
            } else {
                format!("Erase all data on {} ({}) and install NeoDesk OS? This cannot be undone.", target.display_name, target.data_summary)
            };
            let extra = if target.has_bitlocker { " Warning: Windows BitLocker was detected on this drive." } else { "" };
            st_start.confirm_lbl.set_label(&format!("{action}{extra}"));
            st_start.confirm_box.set_visible(true);
        } else {
            begin_install_now(&st_start);
        }
    });
    page.append(&start_btn);
    page
}

fn build_target_cards(state: &Rc<InstallerState>) -> gtk::Box {
    let cards_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    let card_buttons: Rc<RefCell<Vec<gtk::Button>>> = Rc::new(RefCell::new(Vec::new()));
    for (idx, target) in state.targets.iter().enumerate() {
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
        card_buttons.borrow_mut().push(btn.clone());
        let st = Rc::clone(state);
        let btns = Rc::clone(&card_buttons);
        btn.connect_clicked(move |_| {
            st.selected_idx.set(idx);
            st.confirm_box.set_visible(false);
            for (i, b) in btns.borrow().iter().enumerate() {
                if i == idx {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
        });
        cards_box.append(&btn);
    }
    cards_box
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

fn begin_install_now(state: &Rc<InstallerState>) {
    let Some(target) = state.targets.get(state.selected_idx.get()).cloned() else { return };
    let encrypt = state.encrypt_enabled.get();
    let Ok(plan) = build_partition_plan(&target, encrypt) else {
        state
            .confirm_lbl
            .set_label("Selected partition has no EFI System Partition on its disk — choose Whole Disk instead.");
        state.confirm_box.set_visible(true);
        return;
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
        start_background_install(&plan, key, target.display_name, state.demo_mode, state.demo_recovery_root.clone());
    *state.worker_tx.borrow_mut() = Some(tx);

    let st_poll = Rc::clone(state);
    glib::timeout_add_local(Duration::from_millis(80), move || {
        while let Ok(prog) = rx.try_recv() {
            st_poll.progress_bar.set_fraction(prog.fraction);
            st_poll.progress_lbl.set_label(&prog.status);
            if let Some(err) = prog.error {
                st_poll.progress_lbl.set_label(&format!("Install error: {err}"));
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
            .label("NeoDesk OS is already installing in the background. Pick any extra apps to install in parallel, or continue straight to account setup.")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["inst-sub"])
            .build(),
    );

    page.append(&build_optional_software_card(state));

    let next_btn = gtk::Button::builder()
        .label("Continue to Account")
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
            .label("Passwordless sandboxed session for visitors; files are cleared automatically on reboot.")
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
    let name_entry = gtk::Entry::builder().placeholder_text("Full Name (e.g. Randy Northrup)").build();
    let user_entry = gtk::Entry::builder().placeholder_text("Username (lowercase, e.g. randy)").build();
    row.append(&name_entry);
    row.append(&user_entry);
    let pass_entry = gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).build();
    primary.append(&row);
    primary.append(&pass_entry);
    (primary, name_entry, user_entry, pass_entry)
}

fn build_account_card(state: &Rc<InstallerState>) -> gtk::Box {
    let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    let (primary, name_entry, user_entry, pass_entry) = build_primary_account_card();
    outer.append(&primary);

    // Additional Users card.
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
    outer.append(&extra_card);

    let extra_rows: Rc<RefCell<Vec<ExtraUserRow>>> = Rc::new(RefCell::new(Vec::new()));
    let next_id = Rc::new(Cell::new(1_usize));
    let list_ref = extra_list.clone();
    let rows_add = Rc::clone(&extra_rows);
    let id_ref = Rc::clone(&next_id);
    let empty_add = empty_lbl.clone();
    add_user_btn.connect_clicked(move |_| append_extra_user_row(&list_ref, &rows_add, &id_ref, &empty_add));

    // Guest Account card.
    let (guest_card, guest_sw) = build_guest_card();
    outer.append(&guest_card);

    let err_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["inst-warn"]).visible(false).build();
    outer.append(&err_lbl);

    let finish_btn = gtk::Button::builder()
        .label("Finish Setup & Complete Install")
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
    finish_btn.connect_clicked(move |btn| {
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
        if let Some(tx) = st.worker_tx.borrow().as_ref() {
            let _ = tx.send(WorkerCommand::CommitAccount {
                full_name: n_ref.text().trim().to_owned(),
                username,
                password,
                extra_users,
                enable_guest,
            });
            e_ref.set_visible(false);
            btn.set_sensitive(false);
            st.stack.set_visible_child_name("showcase");
        }
    });

    let actions = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let back_btn = gtk::Button::builder().label("Back to Software").css_classes(["inst-secondary"]).build();
    let st_back = Rc::clone(state);
    back_btn.connect_clicked(move |_| {
        st_back.stack.set_visible_child_name("apps");
    });
    actions.append(&back_btn);
    actions.append(&gtk::Box::builder().hexpand(true).build());
    actions.append(&finish_btn);
    outer.append(&actions);
    outer
}

fn build_showcase_slide_widget(slide: &ShowcaseSlide, idx: usize, total: usize) -> gtk::Box {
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

    // Right: category icon + eyebrow, title, concise description, and feature highlight pills.
    let copy_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();

    let eyebrow = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
    eyebrow.append(&gtk::Image::builder().icon_name(slide.icon_name).pixel_size(16).build());
    eyebrow.append(
        &gtk::Label::builder()
            .label(format!("{}  ·  {} OF {total}", slide.category, idx + 1))
            .halign(gtk::Align::Start)
            .css_classes(["inst-brand"])
            .build(),
    );
    copy_col.append(&eyebrow);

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
        slide_stack.add_named(&build_showcase_slide_widget(slide, idx, total), Some(&format!("slide-{idx}")));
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
    fn sand_overlay_css_renders_canonical_glass_sheet_and_scrim() {
        let css = build_sand_overlay_css();
        assert!(css.contains(".neodesk-glass"), "missing canonical .neodesk-glass rules");
        assert!(css.contains(".neodesk-scrim"), "missing Settings-style scrim");
        assert!(css.contains(".neodesk-sheet.inst-sheet"), "missing centred installer sheet rules");
        assert!(css.contains("#cdab7e"), "missing canonical Sand gold accent");
    }
}
