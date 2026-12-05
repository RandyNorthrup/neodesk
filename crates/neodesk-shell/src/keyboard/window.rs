//! Resizable, theme-matched frosted-glass On-Screen Keyboard (`neodesk keyboard`, `Super+Ctrl+K`)
//! with a 3D [`FlipCard`] back face revealing the Emoji & Symbol keyboard.
//!
//! Opens spanned full-width across the bottom of the active monitor by default as a normal floating Wayland window
//! (`no_focus = true` in Hyprland so keystrokes go straight to the active app), and can be dragged, resized from any
//! edge or corner, pinned across workspaces, or snapped back to the bottom at any time.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use neodesk_core::compositor::Backend;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::paths::XdgDirs;
use neodesk_services::compositor::Outputs;

use super::layout::{KeyAction, KeySpec, KeyboardState, Layer};
use super::virtual_kb::VirtualKeyboard;
use crate::emoji::catalog::{Category, RecentStore, SkinTone, find_by_glyph, render_glyph, search};
use crate::ui::{flip::FlipCard, style};

/// Exact window title matched by NeoDesk's Hyprland OSK window rule (`float`, `no_focus`, `no_blur = false`, `pin`).
pub const TITLE: &str = "NeoDesk On-Screen Keyboard";
/// Default keyboard height in logical pixels when spanned across the bottom of the screen.
pub const DEFAULT_HEIGHT: i32 = 318;
/// Minimum resizable width in logical pixels.
pub const MIN_WIDTH: i32 = 580;
/// Minimum resizable height in logical pixels.
pub const MIN_HEIGHT: i32 = 240;
/// Fallback monitor width when compositor output info is unavailable.
const FALLBACK_MONITOR_W: i32 = 1280;
/// Fallback monitor height when compositor output info is unavailable.
const FALLBACK_MONITOR_H: i32 = 800;
/// Interactive resize hit-band along each straight border (logical px).
const RESIZE_EDGE_PX: f64 = 8.0;
/// Interactive resize hit-band near each corner (logical px).
const RESIZE_CORNER_PX: f64 = 18.0;
/// Initial hold duration before a repeatable key starts auto-repeating.
const REPEAT_DELAY_MS: u64 = 420;
/// Auto-repeat cadence once held past [`REPEAT_DELAY_MS`].
const REPEAT_INTERVAL_MS: u64 = 45;
/// Delay after mapping before asking Hyprland to snap the new window to the default bottom span.
const INITIAL_PLACE_MS: u64 = 40;

const EVDEV_BACKSPACE: u32 = 14;
const EVDEV_RETURN: u32 = 28;
const EVDEV_SPACE: u32 = 57;

const CSS: &str = "
.neodesk-osk-shell {
  padding: 6px 12px 12px 12px;
  border-radius: 18px;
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
.neodesk-glass .neodesk-osk-key {
  min-height: 0;
  min-width: 0;
  padding: 2px 4px;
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
.neodesk-osk-emoji-top {
  margin-bottom: 6px;
}
.neodesk-glass .neodesk-osk-cat {
  border-radius: 999px;
  padding: 3px 10px;
  font-size: 11px;
  font-weight: 600;
  min-height: 24px;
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
  min-width: 44px;
  min-height: 42px;
  padding: 0;
  font-size: 22px;
  border-radius: 10px;
  background: transparent;
  border: 1px solid transparent;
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

struct Inner {
    window: gtk::Window,
    title_label: gtk::Label,
    status_label: gtk::Label,
    mod_badge: gtk::Label,
    layer_box: gtk::Box,
    layer_buttons: Vec<(Layer, gtk::Button)>,
    flip_button: gtk::Button,
    card: FlipCard,
    keys_grid: gtk::Grid,
    emoji_grid: gtk::FlowBox,
    recent: RefCell<RecentStore>,
    category: Cell<Category>,
    tone: Cell<SkinTone>,
    state: RefCell<KeyboardState>,
    vkb: RefCell<Option<VirtualKeyboard>>,
    outputs: Option<Outputs>,
    repeat_delay: RefCell<Option<glib::SourceId>>,
    repeat_tick: RefCell<Option<glib::SourceId>>,
    positioned_once: Cell<bool>,
    shown: Cell<bool>,
    _css: gtk::CssProvider,
}

/// Resident native On-Screen Keyboard window (`Super+Ctrl+K`, resizable normal floating window with 3D Emoji flip).
#[derive(Clone)]
pub struct OnScreenKeyboard {
    inner: Rc<Inner>,
}

struct GripWidgets {
    handle: gtk::WindowHandle,
    title_label: gtk::Label,
    status_label: gtk::Label,
    mod_badge: gtk::Label,
    layer_box: gtk::Box,
    layer_buttons: Vec<(Layer, gtk::Button)>,
    flip_button: gtk::Button,
    pin_button: gtk::ToggleButton,
    dock_button: gtk::Button,
    close_button: gtk::Button,
}

struct EmojiFaceWidgets {
    face: gtk::Box,
    grid: gtk::FlowBox,
    cat_buttons: Vec<(Category, gtk::ToggleButton)>,
    tone_buttons: Vec<(SkinTone, gtk::ToggleButton)>,
    abc_btn: gtk::Button,
    space_btn: gtk::Button,
    bs_btn: gtk::Button,
    enter_btn: gtk::Button,
}

fn build_grip_bar() -> GripWidgets {
    let grip = gtk::CenterBox::builder().hexpand(true).css_classes(["neodesk-osk-grip"]).build();
    let left_group =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).valign(gtk::Align::Center).build();
    let title_label = gtk::Label::builder().label("On-Screen Keyboard").css_classes(["neodesk-osk-title"]).build();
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
    center_group.append(&layer_box);
    grip.set_center_widget(Some(&center_group));

    let right_group =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let flip_button = gtk::Button::builder()
        .label("Emoji")
        .tooltip_text("Flip to Emoji & Symbol Keyboard")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    flip_button.update_property(&[gtk::accessible::Property::Label("Flip to Emoji Keyboard")]);

    let pin_button = gtk::ToggleButton::builder()
        .label("Pin")
        .active(true)
        .tooltip_text("Pin Across Workspaces")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    pin_button.update_property(&[gtk::accessible::Property::Label("Pin Across Workspaces")]);

    let dock_button = gtk::Button::builder()
        .label("Dock")
        .tooltip_text("Snap Full-Width Across Bottom")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    dock_button.update_property(&[gtk::accessible::Property::Label("Dock Keyboard to Bottom")]);

    let close_button = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Hide Keyboard (Super+Ctrl+K)")
        .can_focus(false)
        .focusable(false)
        .css_classes(["neodesk-osk-chrome-btn"])
        .build();
    close_button.update_property(&[gtk::accessible::Property::Label("Hide Keyboard")]);

    right_group.append(&flip_button);
    right_group.append(&pin_button);
    right_group.append(&dock_button);
    right_group.append(&close_button);
    grip.set_end_widget(Some(&right_group));

    let header = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
    let handle_pill = gtk::Box::builder().halign(gtk::Align::Center).css_classes(["neodesk-osk-handle-pill"]).build();
    header.append(&handle_pill);
    header.append(&grip);
    let handle = gtk::WindowHandle::builder().child(&header).hexpand(true).build();
    GripWidgets {
        handle,
        title_label,
        status_label,
        mod_badge,
        layer_box,
        layer_buttons,
        flip_button,
        pin_button,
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

        let window = gtk::Window::builder()
            .title(TITLE)
            .decorated(false)
            .resizable(true)
            .focusable(false)
            .can_focus(false)
            .icon_name("input-keyboard-symbolic")
            .default_width(init_w)
            .default_height(init_h)
            .build();
        window.set_size_request(MIN_WIDTH, MIN_HEIGHT);
        window.add_css_class("neodesk-surface");
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let shell = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["neodesk-glass", "neodesk-osk-shell"])
            .build();

        let grip = build_grip_bar();
        shell.append(&grip.handle);

        let keys_grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .row_spacing(6)
            .column_spacing(5)
            .hexpand(true)
            .vexpand(true)
            .build();

        let recent = RecentStore::load(&dirs.state_dir());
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
                title_label: grip.title_label,
                status_label: grip.status_label,
                mod_badge: grip.mod_badge,
                layer_box: grip.layer_box,
                layer_buttons: grip.layer_buttons,
                flip_button: grip.flip_button,
                card,
                keys_grid,
                emoji_grid: emoji.grid,
                recent: RefCell::new(recent),
                category: Cell::new(initial_cat),
                tone: Cell::new(SkinTone::Default),
                state: RefCell::new(KeyboardState::default()),
                vkb: RefCell::new(None),
                outputs,
                repeat_delay: RefCell::new(None),
                repeat_tick: RefCell::new(None),
                positioned_once: Cell::new(false),
                shown: Cell::new(false),
                _css: css,
            }),
        };

        osk.wire_window_resize();
        osk.wire_chrome(&grip.pin_button, &grip.dock_button, &grip.close_button);
        osk.wire_emoji_face(
            &emoji.cat_buttons,
            &emoji.tone_buttons,
            &emoji.abc_btn,
            &emoji.space_btn,
            &emoji.bs_btn,
            &emoji.enter_btn,
        );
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

    /// Snap the keyboard window back to full-width across the bottom of the active monitor.
    pub fn dock_to_bottom(&self) {
        let (x, y, w, h) = active_bottom_rect(self.inner.outputs.as_ref());
        self.inner.window.set_default_size(w, h);
        let _ =
            Hyprland::default().position_window_by_title(TITLE, i64::from(x), i64::from(y), i64::from(w), i64::from(h));
        self.inner.status_label.set_label("Docked to Bottom");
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

    /// Show the on-screen keyboard and connect its virtual keyboard device.
    pub fn open(&self) {
        let _ = Hyprland::default().ensure_osk_window_rule(TITLE);
        if self.inner.vkb.borrow().is_none() {
            match VirtualKeyboard::connect() {
                Ok(vkb) => {
                    self.inner.vkb.replace(Some(vkb));
                }
                Err(err) => {
                    glib::g_warning!("neodesk-shell", "on-screen keyboard virtual input unavailable: {err}");
                }
            }
        }
        self.rebuild_keys();
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();

        if !self.inner.positioned_once.replace(true) {
            let weak = Rc::downgrade(&self.inner);
            glib::timeout_add_local_once(Duration::from_millis(INITIAL_PLACE_MS), move || {
                Self::with(&weak, |this| {
                    let (x, y, w, h) = active_bottom_rect(this.inner.outputs.as_ref());
                    let _ = Hyprland::default().position_window_by_title(
                        TITLE,
                        i64::from(x),
                        i64::from(y),
                        i64::from(w),
                        i64::from(h),
                    );
                });
            });
        }
    }

    /// Hide the on-screen keyboard, cancel any auto-repeat, clear one-shot modifiers, and release virtual input.
    pub fn hide(&self) {
        self.cancel_repeat();
        self.inner.state.borrow_mut().reset_modifiers();
        self.inner.shown.set(false);
        self.inner.window.set_visible(false);
        self.inner.vkb.replace(None);
    }

    /// Underlying window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Handle a warm-socket `keyboard` request (`toggle`, `open`, `close`, `flip`, `emoji`, `dock`).
    ///
    /// # Errors
    /// Returns an error if the action is unknown.
    pub fn handle_request(&self, action: &str) -> Result<serde_json::Value, String> {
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
                self.dock_to_bottom();
                Ok(serde_json::json!({"open": true, "docked": true}))
            }
            other => Err(format!(
                "keyboard: unknown action {} (toggle, open, close, flip, emoji, dock)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }

    fn wire_window_resize(&self) {
        // Update hover cursor on borders & corners so users immediately see it resizes like any normal window.
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let win_motion = self.inner.window.clone();
        motion.connect_motion(move |_, x, y| {
            let w = f64::from(win_motion.width());
            let h = f64::from(win_motion.height());
            let cursor =
                resize_edge_at(x, y, w, h).map(|edge| gtk::gdk::Cursor::from_name(cursor_name_for_edge(edge), None));
            win_motion.set_cursor(cursor.flatten().as_ref());
        });
        let win_leave = self.inner.window.clone();
        motion.connect_leave(move |_| {
            win_leave.set_cursor(None);
        });
        self.inner.window.add_controller(motion);

        // Initiate interactive Wayland resize on primary press along any edge or corner.
        let resize_click =
            gtk::GestureClick::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let win_resize = self.inner.window.clone();
        resize_click.connect_pressed(move |gesture, _, x, y| {
            let w = f64::from(win_resize.width());
            let h = f64::from(win_resize.height());
            let Some(edge) = resize_edge_at(x, y, w, h) else { return };
            let Some(surface) = win_resize.surface() else { return };
            let Ok(toplevel) = surface.downcast::<gtk::gdk::Toplevel>() else { return };
            let device = gesture.current_event_device();
            let timestamp = gesture.current_event_time();
            gesture.set_state(gtk::EventSequenceState::Claimed);
            toplevel.begin_resize(edge, device.as_ref(), 1, x, y, timestamp);
        });
        self.inner.window.add_controller(resize_click);
    }

    fn wire_chrome(&self, pin_button: &gtk::ToggleButton, dock_button: &gtk::Button, close_button: &gtk::Button) {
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

        let weak = Rc::downgrade(&self.inner);
        pin_button.connect_toggled(move |btn| {
            let pinned = btn.is_active();
            Self::with(&weak, |this| {
                let _ = Hyprland::default().toggle_pin_by_title(TITLE);
                this.inner.status_label.set_label(if pinned { "Pinned Across Workspaces" } else { "Unpinned" });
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
        if showing_emoji {
            self.inner.title_label.set_label("Emoji & Symbols");
            self.inner.layer_box.set_visible(false);
            self.inner.flip_button.set_label("Keys");
            self.inner.flip_button.set_tooltip_text(Some("Flip Back to Keyboard"));
            self.inner.flip_button.update_property(&[gtk::accessible::Property::Label("Flip to Keyboard")]);
            self.inner.status_label.set_label("Tap Any Emoji to Type");
        } else {
            self.inner.title_label.set_label("On-Screen Keyboard");
            self.inner.layer_box.set_visible(true);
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
        let snapshot = self.inner.state.borrow().clone();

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

        for (row_idx, row_keys) in snapshot.rows().into_iter().enumerate() {
            let row_i32 = i32::try_from(row_idx).unwrap_or(0);
            let mut col = 0;
            for &spec in row_keys {
                let span = spec.weight();
                let label = snapshot.display_label(spec);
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
                let btn = gtk::Button::builder()
                    .label(&label)
                    .can_focus(false)
                    .focusable(false)
                    .hexpand(true)
                    .vexpand(true)
                    .css_classes(classes)
                    .build();
                btn.update_property(&[gtk::accessible::Property::Label(a11y)]);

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
        let action = self.inner.state.borrow_mut().press(spec);
        match action {
            KeyAction::Send { code, modifiers } => {
                self.tap_raw(code, modifiers);
                self.rebuild_keys();
            }
            KeyAction::Refresh => self.rebuild_keys(),
            KeyAction::FlipEmoji => {
                let _ = self.flip();
            }
            KeyAction::Hide => self.hide(),
        }
    }

    fn tap_raw(&self, code: u32, modifiers: u32) {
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
    let (cats_box, cat_buttons) = build_emoji_categories(initial);
    let (tones_box, tone_buttons) = build_emoji_tones();
    top.append(&cats_box);
    top.append(&tones_box);
    face.append(&top);

    let grid = gtk::FlowBox::builder()
        .homogeneous(true)
        .min_children_per_line(6)
        .max_children_per_line(24)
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

    EmojiFaceWidgets { face, grid, cat_buttons, tone_buttons, abc_btn, space_btn, bs_btn, enter_btn }
}

fn build_emoji_categories(initial: Category) -> (gtk::Box, Vec<(Category, gtk::ToggleButton)>) {
    let cats_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).hexpand(true).build();
    let mut cat_head: Option<gtk::ToggleButton> = None;
    let mut cat_buttons = Vec::with_capacity(Category::ALL.len());
    for cat in Category::ALL {
        let btn = gtk::ToggleButton::builder()
            .label(cat.label())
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
    }
    (cats_box, cat_buttons)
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
        .width_request(92)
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
        .width_request(76)
        .height_request(36)
        .css_classes(["neodesk-osk-key", "neodesk-osk-mod"])
        .build();
    bs_btn.update_property(&[gtk::accessible::Property::Label("Backspace")]);

    let enter_btn = gtk::Button::builder()
        .label("↵")
        .can_focus(false)
        .focusable(false)
        .width_request(88)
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

fn active_bottom_rect(outputs: Option<&Outputs>) -> (i32, i32, i32, i32) {
    if let Ok(monitors) = Hyprland::default().monitors()
        && let Some(mon) = monitors.iter().find(|m| m.focused).or_else(|| monitors.first())
    {
        let scale = mon.scale.max(0.5);
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let logical_w = (mon.mode.width as f64 / scale).round() as i32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let logical_h = (mon.mode.height as f64 / scale).round() as i32;
        let x = i32::try_from(mon.x).unwrap_or(0);
        let y = i32::try_from(mon.y).unwrap_or(0);
        return default_bottom_rect(x, y, logical_w, logical_h);
    }
    if let Some(mon) = outputs.and_then(Outputs::focused) {
        let (lw, lh) = mon.logical_size();
        return default_bottom_rect(
            i32::try_from(mon.x).unwrap_or(0),
            i32::try_from(mon.y).unwrap_or(0),
            i32::try_from(lw).unwrap_or(FALLBACK_MONITOR_W),
            i32::try_from(lh).unwrap_or(FALLBACK_MONITOR_H),
        );
    }
    default_bottom_rect(0, 0, FALLBACK_MONITOR_W, FALLBACK_MONITOR_H)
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
}
