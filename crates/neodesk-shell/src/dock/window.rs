// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Arc Burst dock and All applications, one surface.
//!
//! The orb sits at the bottom centre; clicking it (or Enter while it has focus) bursts the pinned apps out onto an
//! arc, and clicking a tile launches it and folds the dock back. At rest only a strip around the orb takes the
//! pointer (the rest of the surface lets clicks through), and the orb grows as the pointer approaches. Esc or leaving
//! the dock closes it. While it is open, the tiles near the pointer grow by the magnification setting (not with
//! reduced motion). The tile size setting sizes each tile as a whole: its glass, icon and running badge are built at
//! the tile's size and its corners, rim and glow scale with it ([`tile_scale`]), so they keep their proportions.
//!
//! The apps tile at the apex opens All applications on the same surface (agreed with the owner on 2026-11-21): the
//! glass sheet grows out of the apps tile, each pinned tile glides from the arc to its place in the grid, the other
//! apps fade in around them; closing runs it backwards and the arc gathers into the orb. The surface covers the
//! output only while the sheet is open. With reduced motion the sheet appears and goes at once.
//!
//! The arc also shows the open apps (owner, 2026-11-29; [`super::running`]): every app with a window has a tile while
//! it is open and carries the running badge, a short accent pill under its icon. A minimised window waits in the dock:
//! its app's tile brings it back onto the workspace shown now. The dock follows Hyprland's window events, and hides
//! into itself any window a client asks to have minimised ([`neodesk_core::compositor::hyprland::MINIMISE_EVENT`]).

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_core::compositor::hyprland::minimise_requested;
use neodesk_core::compositor::{Backend, Window};
use neodesk_core::config::DockConfig;
use neodesk_core::desktop_entries::App;
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model::Theme;

use super::layout::{self, Slot};
use super::motion::{self, FOLDED, Rect, TileFrame};
use super::pins::{self, Roles};
use super::running::{self, Click, DockApp};
use super::stage::{Place, ScaledFace, Stage};
use super::wake::{self, Look};
use crate::all_apps::sheet::AllApps;
use crate::apps::{Apps, Snapshot};
use crate::ui::warmup::Step;
use crate::ui::{a11y, glass, layer, orb, overlay, style};

/// Room around the arc in the surface.
pub const SURFACE_MARGIN_PX: f64 = 24.0;
/// All applications is drawn ahead in this many parts (one per step of the start-up work).
const QUARTERS: usize = 4;
/// The orb grows up from just above the screen edge.
pub const BOTTOM_MARGIN_PX: f64 = 4.0;
/// While the dock is closed it takes pointer input only in a strip along the bottom of the screen this tall (a
/// window's status line), so it never takes a click meant for a window's input line just above.
pub const WAKE_STRIP_PX: i32 = 44;
/// The open dock closes this long after the pointer left it.
pub const LEAVE_CLOSE: Duration = Duration::from_millis(1200);
/// A tile's icon is this much of the tile.
pub const ICON_FRACTION: f64 = 0.6;
/// The apps tile's icon.
pub const ALL_APPS_ICON: &str = "view-app-grid-symbolic";
/// The running badge's width, as a share of its tile (a short pill, as under a Windows taskbar button).
pub const BADGE_WIDTH_FRACTION: f64 = 0.25;
/// The running badge's height, as a share of its tile.
pub const BADGE_HEIGHT_FRACTION: f64 = 0.07;
/// The running badge is never thinner than this.
pub const BADGE_MIN_HEIGHT_PX: f64 = 3.0;
/// The badge sits this share of its tile above the tile's bottom edge (between the icon and the edge).
pub const BADGE_INSET_FRACTION: f64 = 0.08;
/// What a screen reader says of an app with a window open (its tile's description).
pub const OPEN_DESCRIPTION: &str = "Open";
/// What a screen reader says of an app whose windows are all minimised.
pub const MINIMISED_DESCRIPTION: &str = "Minimized";
/// Hyprland's events after which the open apps are read again (each matched as a prefix, so the v2 forms count).
pub const WINDOW_EVENTS: [&str; 3] = ["openwindow", "closewindow", "movewindow"];
const ORB_EASE_S: f64 = 0.12; // the orb covers ~95 % of a change in size or brightness in three of these
const SETTLED: f64 = 0.002; // close enough to the target to stop easing
const FALLBACK_FPS: f64 = 60.0; // the first eased frame has no previous frame to measure from
const US_PER_S: f64 = 1_000_000.0;
const US_PER_MS: f64 = 1000.0;
const WAKE_GRACE: Duration = Duration::from_millis(50);
/// A dock tile's corner radius at the default tile size (the growing sheet starts from it, scaled with the tile).
pub const TILE_RADIUS_PX: i32 = 16;

/// A dock tile's rim at the default tile size (the glass's own, `neodesk_css`).
pub const TILE_RIM_PX: f64 = 1.0;
/// The running badge's glow at the default tile size.
pub const BADGE_GLOW_PX: f64 = 4.0;
/// Sizes in the dock's stylesheet are written to this many decimals.
const CSS_DECIMALS: i32 = 2;

/// How the `[dock]` `tile_size` setting scales a tile's corners, rim and glow: the setting over the default size.
///
/// A tile is built at its size (its glass, icon and running badge, which are shares of it), and its corners, rim and
/// glow are the default size's scaled by this, so every part keeps its proportion to the tile (owner, 2026-11-30:
/// "the tiles in whole"). The tile is drawn at its size, not scaled: at rest it is as sharp as at the default size.
#[must_use]
#[allow(clippy::cast_precision_loss)] // a size setting of at most a few dozen pixels
pub fn tile_scale(tile_size: i64) -> f64 {
    tile_size as f64 / layout::TILE_PX
}

/// The corner radius, in whole pixels, of tiles at `scale` ([`tile_scale`]; the growing sheet starts from it).
#[must_use]
pub fn tile_radius(scale: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)] // a radius of a few dozen pixels
    let radius = (f64::from(TILE_RADIUS_PX) * scale).round() as i32;
    radius
}
const SHEET_RADII: std::ops::RangeInclusive<i32> = 6..=36;

/// A length for the stylesheet: rounded to [`CSS_DECIMALS`], written as Rust writes it (16, not 16.0).
fn css_px(length: f64) -> f64 {
    let unit = 10f64.powi(CSS_DECIMALS);
    (length * unit).round() / unit
}

/// The dock's own styling for tiles of `tile_size`, above the theme stylesheet: the reference's, and the
/// transition's growing glass.
#[must_use]
pub fn css(tile_size: i64) -> String {
    let scale = tile_scale(tile_size);
    let (radius, rim, glow) =
        (css_px(f64::from(TILE_RADIUS_PX) * scale), css_px(TILE_RIM_PX * scale), css_px(BADGE_GLOW_PX * scale));
    let mut css = format!(
        "
.dock-tile {{ border-radius: {radius}px; border-width: {rim}px; padding: 0; min-width: 0; min-height: 0; }}
.dock-animating .dock-tile {{ backdrop-filter: none; }}
.dock-tile:focus-visible {{ outline: 2px solid #ffffff; outline-offset: 2px; }}
.dock-orb {{ background: none; border: none; padding: 0; border-radius: 999px; }}
.dock-orb:focus-visible {{ box-shadow: 0 0 0 2px #ffffff; }}
.dock-catcher {{ background: {}; }}
.dock-ghost {{ padding: 0; min-width: 0; min-height: 0; }}
.dock-badge {{ background: var(--neodesk-accent); border-radius: 999px; min-width: 0; min-height: 0;
              box-shadow: 0 0 {glow}px var(--neodesk-accent); }}
popover.dock-tile-menu > contents {{ background: transparent; border: none; padding: 0; box-shadow: none; }}
popover.dock-tile-menu .neodesk-menu {{
  background: linear-gradient(170deg, var(--neodesk-glass) 0%, var(--neodesk-deep) 50%, var(--neodesk-bg) 100%);
  backdrop-filter: none;
}}
",
        layer::CATCHER_BACKGROUND
    );
    for radius in SHEET_RADII {
        let _ = writeln!(css, ".dock-ghost.dock-r{radius} {{ border-radius: {radius}px; }}");
    }
    css
}

/// A child transform centring a `2 * half` square at (x, y), scaled about its centre.
#[must_use]
pub fn placed(x: f64, y: f64, scale: f64, half: f64) -> gtk::gsk::Transform {
    #[allow(clippy::cast_possible_truncation)] // positions and scales handed to GSK as floats, as the reference did
    let (x, y, scale, half) = (x as f32, y as f32, scale as f32, half as f32);
    gtk::gsk::Transform::new()
        .translate(&gtk::graphene::Point::new(x, y))
        .scale(scale, scale)
        .translate(&gtk::graphene::Point::new(-half, -half))
}

/// Resolves the pins of these settings to these installed apps.
pub type Resolve = Rc<dyn Fn(&DockConfig, &[App]) -> Vec<App>>;

/// Secondary mouse button (right-click) for dock tile context menus.
const SECONDARY_BUTTON: u32 = 3;

/// What the dock needs from the rest of the desktop.
pub struct Env {
    /// Where config lives (for pinning / unpinning from the dock context menu).
    pub dirs: XdgDirs,
    /// Starts an app (its desktop file).
    pub launch: Rc<dyn Fn(&str)>,
    /// The apps installed now (GIO's list).
    pub installed: Rc<dyn Fn() -> Vec<App>>,
    /// The pinned apps for these settings and these installed apps.
    pub resolve: Resolve,
    /// Told the new pin list after Pin to dock / Remove from dock.
    pub on_pins_changed: Rc<dyn Fn(Vec<String>)>,
    /// The installed apps and every desktop entry under the window classes it names (who a window belongs to).
    pub apps: Rc<dyn Fn() -> Rc<Snapshot>>,
    /// The compositor: the open windows, and focusing, minimising, restoring and closing them.
    pub compositor: Rc<dyn Backend>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fold {
    /// No sheet: the dock rests or is open.
    None,
    /// The sheet shows, opens or closes.
    Sheet,
    /// The sheet has closed and the arc gathers into the orb.
    Gathering,
}

struct Tile {
    button: gtk::Button,
    image: gtk::Image,
    badge: gtk::Box,
    /// None: All applications.
    app: Option<App>,
    pinned: bool,
}

#[derive(Clone)]
struct FlyingIcon {
    index: usize,
    app_id: String,
    image: gtk::Image,
    target: Option<(Rect, bool)>,
    grid_tile: Option<gtk::Button>,
}

#[allow(clippy::struct_excessive_bools)] // independent states of one surface, as the reference kept them
struct State {
    settings: DockConfig,
    reduced_motion: bool,
    is_open: bool,
    slots: Vec<Slot>,
    apex: usize,
    tiles: Vec<Tile>,
    stacking: Vec<usize>,
    grown: Vec<f64>,
    frames: Vec<TileFrame>,
    pointer: Option<(f64, f64)>,
    awake_until: f64,
    look: Look,
    target: Look,
    look_tick: Option<gtk::TickCallbackId>,
    look_frame_us: i64,
    burst_tick: Option<gtk::TickCallbackId>,
    burst_start: Option<i64>,
    burst_from_ms: f64,
    finish: Option<glib::SourceId>,
    leave: Option<glib::SourceId>,
    catcher_paint: Option<glib::SignalHandlerId>,
    regrow_pending: bool,
    windows_refresh_pending: bool,
    /// The tiles are rebuilt when the dock rests again (the pins or the open apps changed while it was open).
    pins_stale: bool,
    /// The pinned apps.
    pins: Vec<App>,
    /// The open windows, most recently used first (as last read).
    windows: Vec<Window>,
    /// The open, unpinned apps' ids in the order they took their places on the arc.
    opened: Vec<String>,
    // The sheet.
    fold: Fold,
    sheet_p: f64,
    sheet_target: f64,
    sheet_tick: Option<gtk::TickCallbackId>,
    sheet_deadline: Option<glib::SourceId>,
    sheet_frame_us: Option<i64>,
    full_screen: bool,
    flying: Vec<FlyingIcon>,
    flying_resolved: bool,
    ghost_radius: Option<i32>,
    was_active: bool,
    sheet_radius: i32,
    forced_monitor: Option<String>,
    placed_monitor: Option<String>,
    /// Retained native compositor event subscription so `WindowOpened` / `WindowClosed` stay live.
    neodesk_comp: Option<neodesk_services::compositor::NeoDeskClient>,
}

struct Inner {
    env: Env,
    window: gtk::Window,
    stage: Stage,
    orb: orb::Orb,
    orb_button: gtk::Button,
    catcher: gtk::Window,
    scrim: gtk::Box,
    ghost: gtk::Box,
    sheet: AllApps,
    state: RefCell<State>,
    /// What can be seen of the outputs (the orb draws only while it can be seen).
    sight: RefCell<Option<neodesk_services::compositor::sight::Sight>>,
    /// The dock's stylesheet ([`css`]), loaded again when the tile size changes.
    provider: gtk::CssProvider,
}

/// The dock surface. [`Dock::set_pins`] rebuilds the tiles; [`Dock::toggle`] opens/closes; [`Dock::wake`] wakes the
/// orb; [`Dock::toggle_sheet`] opens and closes All applications.
#[derive(Clone)]
pub struct Dock {
    inner: Rc<Inner>,
}

fn monotonic_s() -> f64 {
    #[allow(clippy::cast_precision_loss)] // microseconds since boot
    let seconds = glib::monotonic_time() as f64 / US_PER_S;
    seconds
}

impl Dock {
    /// Build the dock for `settings` (call [`Dock::show`] to put it on screen); `sheet` is All applications.
    #[must_use]
    pub fn new(theme: Theme, settings: DockConfig, reduced_motion: bool, env: Env, sheet: AllApps) -> Self {
        // GUARD against a known GTK bug with an upstream fix (gtk/a11y/gtkatspiroot.c, GetChildAtIndex): asked
        // for a window index past the shown ones (a screen reader whose count is a moment old, as a window hides),
        // GTK 4.24.1 answers with the last window ever created, shown or not; a hidden window has no accessibility
        // path, and building the answer from it crashed the process (SIGSEGV in g_variant_new). Fixed in GTK after
        // 4.24.1 by commit 21d3eb76 "a11y: Return error for getChildAtIndex on the root" (on main and gtk-4-24);
        // remove the guard once the installed GTK has it (tests/ui/test_gtk_atspi_crash.py then fails). The click
        // catcher is created first so the last window is the dock, which is always shown.
        let catcher = Self::click_catcher();
        let window = gtk::Window::builder().title("Dock").build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, "neodesk-dock", Layer::Top, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Bottom], &[]);
        let provider = style::add_provider(&css(settings.tile_size), gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let stage = Stage::default();
        window.set_child(Some(&stage));
        let orb = orb::Orb::new(theme);
        orb.set_reduced_motion(reduced_motion);
        let orb_px = i32::try_from(settings.orb_size).unwrap_or(72);
        orb.widget().set_size_request(orb_px, orb_px);
        let orb_button = gtk::Button::builder().child(orb.widget()).build();
        orb_button.add_css_class("dock-orb");
        a11y::name(&orb_button, "NeoDesk dock", Some("Opens the pinned apps and All applications"));
        let scrim = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        scrim.add_css_class("neodesk-scrim");
        scrim.set_visible(false);
        let ghost = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for class in ["neodesk-glass", "neodesk-sheet", "dock-ghost"] {
            ghost.add_css_class(class);
        }
        ghost.set_visible(false);
        ghost.set_can_target(false);
        let card = sheet.card().clone();
        card.set_child_visible(false);
        let inner = Rc::new(Inner {
            env,
            window,
            stage,
            orb,
            orb_button,
            catcher,
            scrim,
            ghost,
            sheet,
            state: RefCell::new(State {
                settings,
                reduced_motion,
                is_open: false,
                slots: Vec::new(),
                apex: 0,
                tiles: Vec::new(),
                stacking: Vec::new(),
                grown: Vec::new(),
                frames: Vec::new(),
                pointer: None,
                awake_until: 0.0,
                look: wake::REST,
                target: wake::REST,
                look_tick: None,
                look_frame_us: 0,
                burst_tick: None,
                burst_start: None,
                burst_from_ms: 0.0,
                finish: None,
                leave: None,
                catcher_paint: None,
                regrow_pending: false,
                windows_refresh_pending: false,
                pins_stale: false,
                pins: Vec::new(),
                windows: Vec::new(),
                opened: Vec::new(),
                fold: Fold::None,
                sheet_p: 0.0,
                sheet_target: 0.0,
                sheet_tick: None,
                sheet_deadline: None,
                sheet_frame_us: None,
                full_screen: false,
                flying: Vec::new(),
                flying_resolved: false,
                ghost_radius: None,
                was_active: false,
                sheet_radius: 24,
                forced_monitor: None,
                placed_monitor: None,
                neodesk_comp: None,
            }),
            sight: RefCell::new(None),
            provider,
        });
        let dock = Self { inner };
        let stage = &dock.inner.stage;
        stage.put(&dock.inner.orb_button, Place::Transform(gtk::gsk::Transform::new()));
        stage.put(&dock.inner.scrim, Place::Fill);
        stage.put(&dock.inner.ghost, Place::Rect(0.0, 0.0, 1.0, 1.0));
        stage.put(&card, Place::Centre);
        dock.connect();
        dock.set_pins(&[]);
        dock.follow_display();
        dock
    }

    fn click_catcher() -> gtk::Window {
        let catcher = gtk::Window::builder().title("Dock outside").build();
        catcher.add_css_class("dock-catcher");
        layer::init(&catcher, "neodesk-dock-outside", Layer::Top, KeyboardMode::None);
        layer::anchor(&catcher, &layer::ALL_EDGES, &[]);
        layer::cover_others(&catcher);
        catcher.set_child(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        catcher
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    fn connect(&self) {
        let inner = &self.inner;
        let weak = self.weak();
        inner.orb_button.connect_clicked(move |_| {
            Self::with(&weak, |dock| {
                let _ = dock.toggle();
            });
        });
        let click = gtk::GestureClick::builder().button(0).build(); // any button
        let weak = self.weak();
        click.connect_pressed(move |_, _, _, _| {
            Self::with(&weak, |dock| {
                if !overlay::popover_open(&dock.inner.window) {
                    dock.close();
                }
            });
        });
        inner.catcher.add_controller(click);
        let motion = gtk::EventControllerMotion::new();
        let weak = self.weak();
        motion.connect_motion(move |_, x, y| Self::with(&weak, |dock| dock.moved(x, y)));
        let weak = self.weak();
        motion.connect_enter(move |_, x, y| Self::with(&weak, |dock| dock.entered(x, y)));
        let weak = self.weak();
        motion.connect_leave(move |_| Self::with(&weak, Self::left));
        inner.window.add_controller(motion);
        // Taken first (the capture phase): the sheet's focused search field would swallow Esc (fixed in both).
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = self.weak();
        keys.connect_key_pressed(move |_, keyval, _, _| {
            let mut handled = false;
            Self::with(&weak, |dock| handled = dock.key_pressed(keyval));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        inner.window.add_controller(keys);
        let weak = self.weak();
        layer::on_close(&inner.window, move || Self::with(&weak, Self::close));
        let sheet_click = gtk::GestureClick::new();
        let weak = self.weak();
        sheet_click
            .connect_released(move |gesture, _, x, y| Self::with(&weak, |dock| dock.sheet_clicked(gesture, x, y)));
        inner.window.add_controller(sheet_click);
        let weak = self.weak();
        inner.window.connect_is_active_notify(move |_| Self::with(&weak, Self::focus_changed));
        let weak = self.weak();
        overlay::leave_on_switching(&inner.window, move || Self::with(&weak, Self::close_sheet));
        let weak = self.weak();
        inner.window.connect_realize(move |window| {
            Self::with(&weak, Self::update_input_region);
            if let Some(surface) = window.surface() {
                let last = std::cell::Cell::new((0, 0));
                let weak_orb = weak.clone();
                surface.connect_layout(move |surf, w, h| {
                    // Use the monitor's logical geometry rather than the dock strip's folded surface size so
                    // All Applications is fitted to the full screen even before the surface expands to cover it.
                    let (mw, mh) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                        let g = mon.geometry();
                        (g.width(), g.height())
                    });
                    if last.replace((w, h)) != (w, h) {
                        // Force one EGL swap after Wayland configure resizes the layer surface so a still orb
                        // (animations off) never stays stretched in the previous buffer's dimensions, and keep
                        // the All Applications sheet fitted to the active monitor viewport.
                        let weak_orb = weak_orb.clone();
                        glib::idle_add_local_once(move || {
                            Self::with(&weak_orb, |dock| {
                                dock.inner.orb.widget().queue_render();
                                dock.inner.sheet.fit_to_viewport(mw, mh);
                            });
                        });
                    }
                });
            }
        });
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// The orb.
    #[must_use]
    pub fn orb(&self) -> &orb::Orb {
        &self.inner.orb
    }

    /// Whether the dock's arc is open (not the sheet).
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.state.borrow().is_open && self.inner.state.borrow().fold == Fold::None
    }

    /// Whether All applications is open or opening.
    #[must_use]
    pub fn sheet_open(&self) -> bool {
        let state = self.inner.state.borrow();
        state.fold == Fold::Sheet && state.sheet_target >= 1.0
    }

    /// The sheet's corner radius (the glass look's), which the growing glass ends with.
    pub fn set_sheet_radius(&self, radius: i64) {
        let radius = i32::try_from(radius).unwrap_or(24).clamp(*SHEET_RADII.start(), *SHEET_RADII.end());
        self.inner.state.borrow_mut().sheet_radius = radius;
    }

    /// Animations off (or on again) for the burst, the sheet and the orb, at once.
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.inner.state.borrow_mut().reduced_motion = reduced;
        self.inner.orb.set_reduced_motion(reduced);
    }

    /// Use new dock settings (sizes, spacing, magnification, wake behaviour, pins, monitor) at once.
    pub fn apply_settings(&self, settings: DockConfig, apps: &[App]) {
        if settings == self.inner.state.borrow().settings {
            return;
        }
        let orb_px = i32::try_from(settings.orb_size).unwrap_or(72);
        self.inner.orb.widget().set_size_request(orb_px, orb_px);
        let pins = (self.inner.env.resolve)(&settings, apps);
        if settings.tile_size != self.inner.state.borrow().settings.tile_size {
            self.inner.provider.load_from_string(&css(settings.tile_size)); // the corners, rim and glow
        }
        self.inner.state.borrow_mut().settings = settings;
        self.set_pins(&pins);
        self.update_input_region();
        self.place_on_monitor();
    }

    fn follow_display(&self) {
        let display = WidgetExt::display(&self.inner.window);
        let weak = self.weak();
        gtk::IconTheme::for_display(&display).connect_changed(move |_| Self::with(&weak, Self::refresh_icons));
        let weak = self.weak();
        self.inner.window.connect_scale_factor_notify(move |_| Self::with(&weak, Self::refresh_icons));
        let weak = self.weak();
        display.monitors().connect_items_changed(move |monitors, position, _removed, added| {
            Self::with(&weak, |dock| {
                // GTK lists a new monitor before it knows its name: place the dock again once it does
                for index in position..position + added {
                    if let Some(monitor) = monitors.item(index).and_downcast::<gtk::gdk::Monitor>()
                        && monitor.connector().is_none()
                    {
                        let weak = dock.weak();
                        monitor.connect_connector_notify(move |_| Self::with(&weak, Self::place_on_monitor));
                    }
                }
                dock.place_on_monitor();
            });
        });
        self.place_on_monitor();
    }

    /// Pin this dock instance to an explicit output connector (used for multi-monitor docks), or `None` to follow config.
    pub fn set_forced_monitor(&self, connector: Option<String>) {
        if self.inner.state.borrow().forced_monitor == connector {
            return;
        }
        self.inner.state.borrow_mut().forced_monitor = connector;
        self.place_on_monitor();
    }

    /// Hide and dismiss a secondary dock instance cleanly when its display is disabled or unplugged.
    pub fn hide_permanently(&self) {
        self.dismiss_sheet();
        self.inner.catcher.set_visible(false);
        self.inner.window.set_visible(false);
    }

    /// Show the dock on its assigned output (`forced_monitor`, or `[dock].monitor` / primary display when unset).
    /// When the target output changes while the surface is already mapped, briefly unmap and re-present so
    /// `gtk4-layer-shell` cleanly moves the layer surface onto the new output live.
    fn place_on_monitor(&self) {
        let (forced, configured, previous) = {
            let s = self.inner.state.borrow();
            (s.forced_monitor.clone(), s.settings.monitor.clone(), s.placed_monitor.clone())
        };
        let target = if let Some(conn) = forced {
            conn
        } else if !configured.is_empty() && !configured.eq_ignore_ascii_case("all") && configured != "*" {
            configured
        } else {
            layer::primary_connector().unwrap_or_default()
        };
        let monitor = layer::monitor_named(&target);
        let changed = previous.as_deref() != Some(target.as_str());
        let was_visible = self.inner.window.is_visible();
        if changed && was_visible {
            self.inner.catcher.set_visible(false);
            self.inner.window.set_visible(false);
        }
        for window in [&self.inner.window, &self.inner.catcher] {
            layer::set_monitor(window, monitor.as_ref());
        }
        self.inner.state.borrow_mut().placed_monitor = Some(target);
        if changed && was_visible {
            self.inner.window.present();
        }
    }

    // Geometry ----------------------------------------------------------------------------------------------

    /// How much the tile under the pointer grows: the setting, or 1 when magnify is off or motion reduced.
    fn magnification(state: &State) -> f64 {
        if state.reduced_motion || !state.settings.magnify { 1.0 } else { state.settings.magnification }
    }

    /// The resting surface's size: room for the arc above the orb, and for its tiles at their largest.
    fn size(state: &State) -> (i32, i32) {
        let (width, height) = layout::extent(&state.slots, Self::magnification(state));
        #[allow(clippy::cast_precision_loss)] // settings in pixels
        let (wake_distance, orb_px) = (state.settings.wake_distance as f64, state.settings.orb_size as f64);
        #[allow(clippy::cast_possible_truncation)] // a surface size in pixels
        let size = (
            (width.max(wake_distance * 2.0) + 2.0 * SURFACE_MARGIN_PX).ceil() as i32,
            (height + layout::ORB_TO_APEX_PX + orb_px / 2.0 + BOTTOM_MARGIN_PX + SURFACE_MARGIN_PX).ceil() as i32,
        );
        size
    }

    /// The orb's centre at `scale` in the dock's frame: it sits on the bottom margin and grows upwards.
    fn orb_centre_at(state: &State, scale: f64) -> (f64, f64) {
        let (width, height) = Self::size(state);
        #[allow(clippy::cast_precision_loss)] // the orb's size in pixels
        let orb_px = state.settings.orb_size as f64;
        (f64::from(width) / 2.0, f64::from(height) - BOTTOM_MARGIN_PX - scale * orb_px / 2.0)
    }

    /// A rectangle of the stage in the dock's frame.
    fn in_frame(&self, bounds: &gtk::graphene::Rect) -> Rect {
        let (ox, oy) = self.inner.stage.origin();
        Rect {
            x: f64::from(bounds.x()) - ox,
            y: f64::from(bounds.y()) - oy,
            width: f64::from(bounds.width()),
            height: f64::from(bounds.height()),
        }
    }

    /// Pin `apps`: rebuild the tiles for them and the open apps (All applications is added at the apex).
    pub fn set_pins(&self, apps: &[App]) {
        self.inner.state.borrow_mut().pins = apps.to_vec();
        let arranged = self.arranged();
        self.build(&arranged);
    }

    /// The arc's apps for the pins and the open windows now ([`running::arrange`]).
    fn arranged(&self) -> Vec<DockApp> {
        let snapshot = (self.inner.env.apps)();
        let mut state = self.inner.state.borrow_mut();
        let State { pins, windows, opened, .. } = &mut *state;
        running::arrange(pins, windows, opened, |window| {
            running::app_of(window, &snapshot.installed, &snapshot.by_window_class)
        })
    }

    /// Rebuild the tiles for `apps` (All applications is added at the apex).
    fn build(&self, apps: &[DockApp]) {
        let inner = &self.inner;
        for tile in std::mem::take(&mut inner.state.borrow_mut().tiles) {
            inner.stage.remove(&tile.button);
        }
        let (spacing, tile_size) = {
            let state = inner.state.borrow();
            (state.settings.arc_spacing, state.settings.tile_size)
        };
        #[allow(clippy::cast_precision_loss)] // a size setting of at most a few dozen pixels
        let full = tile_size as f64;
        let (slots, apex) = layout::arc(apps.len().min(layout::MAX_PINS), spacing, full).unwrap_or_else(|_| {
            layout::arc(0, 1.0, layout::TILE_PX)
                .unwrap_or((vec![Slot { x: 0.0, y: -layout::ORB_TO_APEX_PX, size: layout::TILE_PX, index: 0 }], 0))
        });
        let mut ordered: Vec<Option<&DockApp>> = apps.iter().take(apex).map(Some).collect();
        ordered.push(None);
        ordered.extend(apps.iter().skip(apex).take(slots.len().saturating_sub(apex + 1)).map(Some));
        let tiles: Vec<Tile> = slots.iter().zip(ordered).map(|(slot, app)| self.tile(app, slot.size)).collect();
        for tile in &tiles {
            inner.stage.put_below(&tile.button, &inner.orb_button, Place::Rect(0.0, 0.0, 1.0, 1.0));
        }
        let (width, height) = {
            let mut state = inner.state.borrow_mut();
            state.stacking = (0..tiles.len()).collect();
            state.frames = vec![FOLDED; tiles.len()];
            state.grown = vec![1.0; tiles.len()];
            state.tiles = tiles;
            state.slots = slots;
            state.apex = apex;
            Self::size(&state)
        };
        if !inner.state.borrow().full_screen {
            inner.window.set_default_size(width, height); // covering the output, it keeps the output's size
        }
        inner.stage.set_frame(width, height);
        let look = inner.state.borrow().look;
        self.show_look(look);
        self.place_orb();
        self.place_tiles(None);
    }

    /// Re-resolve the pins whenever an app is installed or removed.
    pub fn follow_installed_apps(&self, apps: &Apps) {
        let weak = self.weak();
        apps.connect_changed(move |_| Self::with(&weak, Self::apps_changed));
    }

    /// Rebuild the tiles if the pins now resolve to other apps, or the open apps are other apps (when open: never
    /// under the pointer).
    pub fn apps_changed(&self) {
        if self.busy() {
            self.inner.state.borrow_mut().pins_stale = true;
            return;
        }
        self.inner.state.borrow_mut().pins_stale = false;
        let settings = self.inner.state.borrow().settings.clone();
        let wanted = (self.inner.env.resolve)(&settings, &(self.inner.env.installed)());
        let ids = |apps: &[App]| apps.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
        let pins_changed = ids(&wanted) != ids(&self.inner.state.borrow().pins);
        if pins_changed {
            self.set_pins(&wanted);
        } else {
            self.rearrange();
        }
    }

    /// Whether the tiles may be under the pointer (the dock is open, or All applications shows).
    fn busy(&self) -> bool {
        let state = self.inner.state.borrow();
        state.is_open || state.fold != Fold::None
    }

    /// Show the open apps as they are now: the tiles are rebuilt if other apps are on the arc (once the dock rests,
    /// when it is open), else only their badges change.
    fn rearrange(&self) {
        let arranged = self.arranged();
        let shown: Vec<(Option<String>, bool)> = self
            .inner
            .state
            .borrow()
            .tiles
            .iter()
            .filter(|t| t.app.is_some())
            .map(|t| (t.app.as_ref().map(|a| a.id.clone()), t.pinned))
            .collect();
        let wanted: Vec<(Option<String>, bool)> = arranged.iter().map(|a| (Some(a.app.id.clone()), a.pinned)).collect();
        if shown != wanted && self.busy() {
            self.inner.state.borrow_mut().pins_stale = true;
        } else if shown != wanted {
            self.build(&arranged);
            return;
        }
        let tiles: Vec<(gtk::Button, gtk::Box, Option<String>)> = self
            .inner
            .state
            .borrow()
            .tiles
            .iter()
            .map(|t| (t.button.clone(), t.badge.clone(), t.app.as_ref().map(|a| a.id.clone())))
            .collect();
        for (button, badge, id) in tiles {
            let found = arranged.iter().find(|a| Some(&a.app.id) == id.as_ref());
            Self::show_running(&button, &badge, found);
        }
    }

    /// The running badge and what a screen reader says of it, for `app` (None: not an app, or no longer on the arc).
    fn show_running(button: &gtk::Button, badge: &gtk::Box, app: Option<&DockApp>) {
        badge.set_visible(app.is_some_and(DockApp::running));
        match app {
            Some(app) if app.minimised() => {
                button.update_property(&[gtk::accessible::Property::Description(MINIMISED_DESCRIPTION)]);
            }
            Some(app) if app.running() => {
                button.update_property(&[gtk::accessible::Property::Description(OPEN_DESCRIPTION)]);
            }
            _ => button.reset_property(gtk::AccessibleProperty::Description),
        }
    }

    /// Follow the open windows from Hyprland's events: the arc shows the open apps, and a window a client asks to
    /// have minimised hides into the dock.
    pub fn follow_windows(&self, hyprland: &neodesk_services::compositor::Hyprland) {
        let weak = self.weak();
        hyprland.listen(Rc::new(move |event, data| {
            if let Some(address) = minimise_requested(event, data) {
                Self::with(&weak, |dock| dock.minimise(&address));
            }
        }));
        let weak = self.weak();
        hyprland.watch(Rc::new(move || Self::with(&weak, Self::schedule_windows_changed)), &WINDOW_EVENTS);
        self.windows_changed();
    }

    /// Follow the open windows from native `neodesk-comp` events (no Hyprland required).
    pub fn follow_neodesk_comp(&self, comp: &neodesk_services::compositor::NeoDeskClient) {
        self.inner.state.borrow_mut().neodesk_comp = Some(comp.clone());
        let weak = self.weak();
        comp.listen(Rc::new(move |event| {
            if matches!(
                event,
                neodesk_core::compositor::neodesk::Event::WindowOpened { .. }
                    | neodesk_core::compositor::neodesk::Event::WindowClosed { .. }
                    | neodesk_core::compositor::neodesk::Event::ActiveWindowChanged { .. }
                    | neodesk_core::compositor::neodesk::Event::WorkspaceChanged { .. }
            ) {
                Self::with(&weak, Self::schedule_windows_changed);
            }
        }));
        self.windows_changed();
    }

    /// Coalesce rapid Hyprland window bursts into one idle refresh.
    fn schedule_windows_changed(&self) {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.windows_refresh_pending {
                return;
            }
            state.windows_refresh_pending = true;
        }
        let weak = self.weak();
        glib::idle_add_local_once(move || {
            Self::with(&weak, |dock| {
                dock.inner.state.borrow_mut().windows_refresh_pending = false;
                dock.windows_changed();
            });
        });
    }

    /// Read the open windows again and show them.
    fn windows_changed(&self) {
        match self.inner.env.compositor.windows() {
            Ok(windows) => self.inner.state.borrow_mut().windows = windows,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "the dock could not list the open windows: {err}");
                return;
            }
        }
        self.rearrange();
    }

    /// Hide the window at `address` into the dock (a client asked for it to be minimised).
    fn minimise(&self, address: &str) {
        let compositor = &self.inner.env.compositor;
        let found = compositor.windows().map(|all| all.into_iter().find(|w| w.address == address));
        let done = match found {
            Ok(Some(window)) => compositor.minimise_window(&window),
            Ok(None) => return, // closed meanwhile
            Err(err) => Err(err),
        };
        if let Err(err) = done {
            glib::g_warning!("neodesk-shell", "could not minimise the window {address}: {err}");
        }
    }

    /// A tile's icon, drawn at `size` but rendered for the tile at its largest, so a grown tile stays sharp.
    fn icon(&self, app: Option<&App>, size: f64) -> gtk::IconPaintable {
        let icon: gio::Icon = match app {
            Some(App { icon: Some(icon), .. }) => icon.clone(),
            Some(_) => gio::ThemedIcon::new(glass::FALLBACK_ICON).upcast(),
            None => gio::ThemedIcon::new(ALL_APPS_ICON).upcast(),
        };
        let magnification = Self::magnification(&self.inner.state.borrow());
        #[allow(clippy::cast_possible_truncation)] // an icon size in pixels
        let lookup = (size * ICON_FRACTION * magnification).round() as i32;
        gtk::IconTheme::for_display(&WidgetExt::display(&self.inner.window)).lookup_by_gicon(
            &icon,
            lookup,
            self.inner.window.scale_factor(),
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        )
    }

    /// Look the icons up again (another icon theme, another screen scale).
    fn refresh_icons(&self) {
        let pairs: Vec<(gtk::Image, Option<App>, f64)> = {
            let state = self.inner.state.borrow();
            state.tiles.iter().zip(&state.slots).map(|(t, s)| (t.image.clone(), t.app.clone(), s.size)).collect()
        };
        for (image, app, size) in pairs {
            image.set_paintable(Some(&self.icon(app.as_ref(), size)));
        }
    }

    fn tile(&self, placed: Option<&DockApp>, size: f64) -> Tile {
        let app = placed.map(|p| p.app.clone());
        let label = app.as_ref().map_or_else(|| "All applications".to_owned(), |a| a.name.clone());
        let image = gtk::Image::from_paintable(Some(&self.icon(app.as_ref(), size)));
        #[allow(clippy::cast_possible_truncation)] // pixel sizes
        let icon_px = (size * ICON_FRACTION).round() as i32;
        image.set_pixel_size(icon_px);
        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        badge.add_css_class("dock-badge");
        #[allow(clippy::cast_possible_truncation)] // pixel sizes
        let (badge_w, badge_h, inset) = (
            (size * BADGE_WIDTH_FRACTION).round() as i32,
            (size * BADGE_HEIGHT_FRACTION).round().max(BADGE_MIN_HEIGHT_PX) as i32,
            (size * BADGE_INSET_FRACTION).round() as i32,
        );
        badge.set_size_request(badge_w, badge_h);
        badge.set_halign(gtk::Align::Center);
        badge.set_valign(gtk::Align::End);
        badge.set_margin_bottom(inset);
        badge.set_can_target(false);
        let face = gtk::Overlay::new();
        face.set_child(Some(&image));
        face.add_overlay(&badge);
        let rim = (TILE_RIM_PX * tile_scale(self.inner.state.borrow().settings.tile_size)).round();
        let scaled = ScaledFace::new(&face, (size - 2.0 * rim).max(1.0));
        let button = gtk::Button::builder().child(&scaled).build();
        button.add_css_class("neodesk-glass");
        button.add_css_class("dock-tile");
        a11y::name(&button, &label, None);
        Self::show_running(&button, &badge, placed);
        button.set_tooltip_text(Some(&label));
        let weak = self.weak();
        let chosen = app.clone();
        button.connect_clicked(move |_| Self::with(&weak, |dock| dock.activated(chosen.as_ref())));
        if let Some(app_item) = &app {
            self.attach_tile_menu(&button, app_item);
        }
        Tile { button, image, badge, app, pinned: placed.is_some_and(|p| p.pinned) }
    }

    fn attach_tile_menu(&self, button: &gtk::Button, app: &App) {
        let click = gtk::GestureClick::builder().button(SECONDARY_BUTTON).build();
        let (weak, owner, app_item) = (self.weak(), button.downgrade(), app.clone());
        click.connect_released(move |_, _, _, _| {
            if let (Some(inner), Some(tile)) = (weak.upgrade(), owner.upgrade()) {
                Self { inner }.menu_for(&tile, &app_item).popup();
            }
        });
        button.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let (weak, owner, app_item) = (self.weak(), button.downgrade(), app.clone());
        keys.connect_key_pressed(move |_, keyval, _, state| {
            let shift_f10 = keyval == gtk::gdk::Key::F10 && state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            if (keyval == gtk::gdk::Key::Menu || shift_f10)
                && let (Some(inner), Some(tile)) = (weak.upgrade(), owner.upgrade())
            {
                Self { inner }.menu_for(&tile, &app_item).popup();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        button.add_controller(keys);
    }

    fn windows_of(&self, app: &App) -> Vec<Window> {
        let windows = self.inner.env.compositor.windows().unwrap_or_else(|_| self.inner.state.borrow().windows.clone());
        let snapshot = (self.inner.env.apps)();
        windows
            .into_iter()
            .filter(|w| running::app_of(w, &snapshot.installed, &snapshot.by_window_class).id == app.id)
            .collect()
    }

    fn menu_for(&self, tile: &gtk::Button, app: &App) -> gtk::Popover {
        let mine = self.windows_of(app);
        let is_running = !mine.is_empty();
        let installed = (self.inner.env.installed)();
        let roles = Roles { apps: &installed, config_home: &self.inner.env.dirs.config_home };
        let pinned_now = pins::read_pinned(&self.inner.env.dirs).is_some_and(|p| roles.is_pinned(&p, &app.id));
        let mut items: Vec<glass::MenuItem> = Vec::new();
        {
            let weak = self.weak();
            let chosen = app.clone();
            items.push(glass::MenuItem::new("Open", "document-open-symbolic", move || {
                Self::with(&weak, |dock| dock.activated(Some(&chosen)));
            }));
        }
        if is_running && !app.filename.is_empty() {
            let weak = self.weak();
            let filename = app.filename.clone();
            items.push(glass::MenuItem::new("New window", "window-new-symbolic", move || {
                Self::with(&weak, |dock| {
                    dock.close();
                    (dock.inner.env.launch)(&filename);
                });
            }));
        }
        {
            let weak = self.weak();
            let id = app.id.clone();
            let pin_label = if pinned_now { "Remove from dock" } else { "Pin to dock" };
            items.push(glass::MenuItem::new(pin_label, "view-pin-symbolic", move || {
                let weak = weak.clone();
                let id = id.clone();
                // Defer until the popover finishes popping down so rebuilding the tile does not destroy its parent mid-close.
                glib::idle_add_local_once(move || {
                    Self::with(&weak, |dock| dock.toggle_pin(&id, pinned_now));
                });
            }));
        }
        if is_running {
            let weak = self.weak();
            let to_close = mine;
            items.push(glass::MenuItem::new("Close", "window-close-symbolic", move || {
                Self::with(&weak, |dock| {
                    for window in &to_close {
                        if let Err(err) = dock.inner.env.compositor.close_window(window) {
                            glib::g_warning!("neodesk-shell", "could not close window {}: {err}", window.address);
                        }
                    }
                });
            }));
        }
        let popover = glass::context_menu(tile, &app.name, &items);
        popover.add_css_class("dock-tile-menu");
        popover.set_position(gtk::PositionType::Top);
        popover
    }

    fn toggle_pin(&self, app_id: &str, was_pinned: bool) {
        let Some(current) = pins::read_pinned(&self.inner.env.dirs) else { return };
        let installed = (self.inner.env.installed)();
        let roles = Roles { apps: &installed, config_home: &self.inner.env.dirs.config_home };
        let changed = if was_pinned { roles.unpin(&current, app_id) } else { roles.pin(&current, app_id) };
        match pins::write_pinned(&self.inner.env.dirs, &changed) {
            Ok(()) => (self.inner.env.on_pins_changed)(changed),
            Err(err) => glib::g_warning!("neodesk-shell", "the pins could not be saved: {err}"),
        }
    }

    fn place_orb(&self) {
        let (look, awake_changed, apply_now) = {
            let state = self.inner.state.borrow();
            let distance = Self::distance(&state);
            #[allow(clippy::cast_precision_loss)] // settings in pixels
            let mut look =
                wake::look(distance, state.settings.wake_distance as f64, state.settings.orb_size as f64 / 2.0);
            if (state.is_open && state.fold == Fold::None) || state.fold == Fold::Gathering || Self::awake(&state) {
                look = wake::AWAKE;
            }
            let awake = look.scale > wake::REST_SCALE + 0.1;
            let apply_now = state.reduced_motion || !self.inner.window.is_mapped();
            (look, awake != self.inner.orb.awake(), apply_now)
        };
        self.inner.state.borrow_mut().target = look;
        if awake_changed {
            self.inner.orb.set_awake(look.scale > wake::REST_SCALE + 0.1);
            self.update_input_region(); // the awake orb reaches above the strip and must take its clicks
        }
        let easing = self.inner.state.borrow().look_tick.is_some();
        let shown = self.inner.state.borrow().look;
        if apply_now {
            self.show_look(look);
        } else if !easing && look != shown {
            self.inner.state.borrow_mut().look_frame_us = 0;
            let weak = self.weak();
            let id = self.inner.window.add_tick_callback(move |_, clock| {
                let mut more = glib::ControlFlow::Break;
                Self::with(&weak, |dock| more = dock.ease_orb(clock.frame_time()));
                more
            });
            self.inner.state.borrow_mut().look_tick = Some(id);
        }
    }

    /// Move the shown look towards the target, a little every frame.
    fn ease_orb(&self, now: i64) -> glib::ControlFlow {
        let (next, settled) = {
            let mut state = self.inner.state.borrow_mut();
            #[allow(clippy::cast_precision_loss)] // microseconds between frames
            let dt_s = if state.look_frame_us == 0 {
                1.0 / FALLBACK_FPS
            } else {
                (now - state.look_frame_us) as f64 / US_PER_S
            };
            state.look_frame_us = now;
            let step = 1.0 - (-dt_s / ORB_EASE_S).exp();
            let (current, target) = (state.look, state.target);
            let scale = current.scale + (target.scale - current.scale) * step;
            let opacity = current.opacity + (target.opacity - current.opacity) * step;
            let settled = (target.scale - scale).abs() < SETTLED && (target.opacity - opacity).abs() < SETTLED;
            if settled {
                state.look_tick = None;
            }
            (if settled { target } else { Look { scale, opacity } }, settled)
        };
        self.show_look(next);
        if settled { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    }

    fn show_look(&self, look: Look) {
        let (cx, cy, half) = {
            let mut state = self.inner.state.borrow_mut();
            state.look = look;
            let (cx, cy) = Self::orb_centre_at(&state, look.scale);
            #[allow(clippy::cast_precision_loss)] // the orb's size in pixels
            let half = state.settings.orb_size as f64 / 2.0;
            (cx, cy, half)
        };
        self.inner.stage.place(&self.inner.orb_button, Place::Transform(placed(cx, cy, look.scale, half)));
        self.inner.orb_button.set_opacity(look.opacity);
    }

    /// How much each tile grows for the pointer where it is now (all 1 while the dock is closed).
    fn tile_scales(state: &State) -> Vec<f64> {
        let (cx, cy) = Self::orb_centre_at(state, 1.0);
        let open = state.is_open && state.fold == Fold::None;
        let pointer = state.pointer.filter(|_| open).map(|(x, y)| (x - cx, y - cy));
        layout::magnified(&state.slots, pointer, Self::magnification(state))
    }

    fn place_tiles(&self, elapsed_ms: Option<f64>) {
        let inner = &self.inner;
        let (placements, grown) = {
            let mut state = inner.state.borrow_mut();
            let (cx, cy) = Self::orb_centre_at(&state, 1.0);
            let grown = Self::tile_scales(&state);
            let speed = state.settings.animation_speed;
            let open = state.is_open;
            let sheet = if state.fold == Fold::Sheet { motion::glass_opacity(state.sheet_p) } else { 1.0 };
            let frames: Vec<TileFrame> = state
                .slots
                .iter()
                .map(|slot| match elapsed_ms {
                    None if open => motion::rest_frame(slot),
                    None => FOLDED,
                    Some(ms) => motion::burst_frame(slot, state.apex, ms, speed),
                })
                .collect();
            let placements: Vec<(gtk::Button, Place, f64)> = state
                .tiles
                .iter()
                .zip(&state.slots)
                .zip(frames.iter().zip(&grown))
                .map(|((tile, slot), (frame, grow))| {
                    let side = (slot.size * frame.scale * grow).round().max(1.0);
                    let place = Place::Rect(cx + frame.dx - side / 2.0, cy + frame.dy - side / 2.0, side, side);
                    (tile.button.clone(), place, frame.opacity * sheet)
                })
                .collect();
            state.frames = frames;
            state.grown.clone_from(&grown);
            (placements, grown)
        };
        let open = inner.state.borrow().is_open && inner.state.borrow().fold == Fold::None;
        let mut batch: Vec<(gtk::Button, Place)> = Vec::with_capacity(placements.len());
        for (button, place, opacity) in placements {
            if (button.opacity() - opacity).abs() > 1e-4 {
                button.set_opacity(opacity);
            }
            let vis = opacity > 0.0;
            if button.get_visible() != vis {
                button.set_visible(vis);
            }
            if button.can_target() != open {
                button.set_can_target(open);
            }
            batch.push((button, place));
        }
        inner.stage.place_many(batch);
        self.stack(&grown);
    }

    /// Draw larger tiles over smaller ones, so a grown tile is whole and takes the clicks on all of it.
    fn stack(&self, grown: &[f64]) {
        let mut order: Vec<usize> = (0..grown.len()).collect();
        order.sort_by(|a, b| grown[*a].partial_cmp(&grown[*b]).unwrap_or(std::cmp::Ordering::Equal));
        let buttons: Vec<gtk::Button> = {
            let state = self.inner.state.borrow();
            if order == state.stacking {
                return;
            }
            order.iter().map(|i| state.tiles[*i].button.clone()).collect()
        };
        for button in buttons {
            self.inner.stage.raise_below(&button, &self.inner.orb_button); // the orb stays on top
        }
        self.inner.state.borrow_mut().stacking = order;
    }

    fn update_input_region(&self) {
        let Some(surface) = self.inner.window.surface() else { return };
        let state = self.inner.state.borrow();
        let (width, height) = Self::size(&state);
        if state.full_screen {
            surface.set_input_region(None); // all of it, whatever size the compositor has made it yet
            return;
        }
        let region = if state.is_open || state.fold != Fold::None {
            gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(0, 0, width, height))
        } else {
            let (cx, _) = Self::orb_centre_at(&state, 1.0);
            #[allow(clippy::cast_precision_loss)] // settings in pixels
            let half = state.settings.orb_size as f64 / 2.0;
            #[allow(clippy::cast_precision_loss)]
            let reach = if state.settings.wake_on_approach { state.settings.wake_distance as f64 } else { half };
            #[allow(clippy::cast_possible_truncation)] // pixel positions
            let strip = gtk::cairo::RectangleInt::new(
                (cx - reach).round() as i32,
                height - WAKE_STRIP_PX,
                (2.0 * reach).round() as i32,
                WAKE_STRIP_PX,
            );
            let region = gtk::cairo::Region::create_rectangle(&strip);
            if self.inner.orb.awake() {
                #[allow(clippy::cast_possible_truncation)] // pixel positions
                let top = (f64::from(height) - BOTTOM_MARGIN_PX - 2.0 * half).round() as i32;
                #[allow(clippy::cast_possible_truncation)]
                let orb = gtk::cairo::RectangleInt::new(
                    (cx - half).round() as i32,
                    top,
                    (2.0 * half).round() as i32,
                    height - top,
                );
                let _ = region.union_rectangle(&orb);
            }
            region
        };
        surface.set_input_region(Some(&region));
    }

    // State --------------------------------------------------------------------------------------------------

    /// Put the dock on screen.
    pub fn show(&self) {
        self.inner.window.present();
    }

    fn awake(state: &State) -> bool {
        monotonic_s() < state.awake_until
    }

    /// Wake the orb (the wake key): full size for a moment and keyboard focus so Enter opens the dock.
    pub fn wake(&self) {
        if self.inner.state.borrow().fold != Fold::None {
            return; // All applications covers the orb
        }
        self.inner.state.borrow_mut().awake_until = monotonic_s() + wake::WAKE_HOLD_S;
        layer::set_keyboard(&self.inner.window, KeyboardMode::OnDemand);
        self.inner.window.set_focus_visible(true);
        self.inner.orb_button.grab_focus();
        self.place_orb();
        let weak = self.weak();
        glib::timeout_add_local_once(Duration::from_secs_f64(wake::WAKE_HOLD_S) + WAKE_GRACE, move || {
            Self::with(&weak, |dock| {
                let resting = {
                    let state = dock.inner.state.borrow();
                    !state.is_open && state.fold == Fold::None && !Self::awake(&state)
                };
                if resting {
                    dock.give_keyboard_back();
                    dock.place_orb();
                }
            });
        });
    }

    /// Rest without the keyboard, and without the ring of its focus: GTK would show it on the orb for seconds, and
    /// again with the next key in All applications.
    fn give_keyboard_back(&self) {
        layer::set_keyboard(&self.inner.window, KeyboardMode::None);
        self.inner.window.set_focus_visible(false);
    }

    /// Open or close the dock; returns whether it is now open (All applications showing: everything closes).
    #[must_use = "tells whether the dock is now open"]
    pub fn toggle(&self) -> bool {
        let fold = self.inner.state.borrow().fold;
        if fold == Fold::Sheet {
            self.close_sheet();
            return false;
        }
        if fold == Fold::Gathering {
            self.stop_gathering(); // the arc comes out again
            return true;
        }
        if self.is_open() {
            self.close();
        } else {
            self.open();
        }
        self.is_open()
    }

    /// [`Self::toggle`] for a key: the ring of the keyboard focus shows which tile Enter opens.
    #[must_use = "tells whether the dock is now open"]
    pub fn toggle_with_key(&self) -> bool {
        self.inner.window.set_focus_visible(true);
        self.toggle()
    }

    /// Burst the tiles out.
    pub fn open(&self) {
        if self.inner.state.borrow().is_open {
            return;
        }
        // Always refresh open windows right before bursting so the arc & running badges never
        // show a stale app even if a compositor event stream reconnected while resting.
        self.windows_changed();
        {
            let mut state = self.inner.state.borrow_mut();
            state.is_open = true;
            state.was_active = self.inner.window.is_active(); // the wake key gave it the keyboard already
        }
        layer::set_layer(&self.inner.window, Layer::Overlay); // above the catcher
        self.look_again(); // over a fullscreen window now
        layer::set_keyboard(&self.inner.window, KeyboardMode::OnDemand);
        self.update_input_region();
        self.animate(0.0);
        self.show_catcher_under();
        let apex = {
            let state = self.inner.state.borrow();
            state.tiles.get(state.apex).map(|t| t.button.clone())
        };
        if let Some(apex) = apex {
            apex.grab_focus();
        }
    }

    /// Show the click catcher once the dock's frame on the overlay layer is committed, so that it maps under the
    /// dock. Shown at once (as the dock's layer changed in the same turn, but committed with the dock's next frame),
    /// it mapped above the dock for a moment: a pointer resting on the dock left it for the catcher, and the open
    /// dock closed itself after [`LEAVE_CLOSE`] with the pointer still on it (the compositor sends no enter until
    /// the pointer moves).
    fn cancel_catcher_paint(&self) {
        if let Some(id) = self.inner.state.borrow_mut().catcher_paint.take()
            && let Some(clock) = self.inner.window.frame_clock()
        {
            clock.disconnect(id);
        }
    }

    fn show_catcher_under(&self) {
        self.cancel_catcher_paint();
        let Some(clock) = self.inner.window.frame_clock() else {
            self.inner.catcher.set_visible(true);
            return;
        };
        let weak = self.weak();
        let id = clock.connect_after_paint(move |clock| {
            Self::with(&weak, |dock| {
                if let Some(id) = dock.inner.state.borrow_mut().catcher_paint.take() {
                    clock.disconnect(id);
                }
                let state = dock.inner.state.borrow();
                if state.is_open && !state.full_screen {
                    dock.inner.catcher.set_visible(true);
                }
            });
        });
        self.inner.state.borrow_mut().catcher_paint = Some(id);
    }

    /// Hide the tiles at once (closing the arc is instant; only opening is animated).
    pub fn close(&self) {
        if !self.inner.state.borrow().is_open {
            return;
        }
        if self.inner.state.borrow().fold == Fold::Sheet {
            self.close_sheet();
            return;
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.is_open = false;
            state.fold = Fold::None;
        }
        self.cancel_catcher_paint();
        self.stop_animation();
        self.inner.catcher.set_visible(false);
        layer::set_layer(&self.inner.window, Layer::Top);
        self.give_keyboard_back();
        self.look_again(); // under a fullscreen window again
        self.place_tiles(None);
        self.place_orb();
        self.update_input_region();
        if self.inner.state.borrow().pins_stale {
            self.apps_changed();
        }
    }

    /// Run the burst on the frame clock from `from_ms` into it (the gathering runs it backwards).
    ///
    /// A timer guarantees the final state even if frames stop arriving (an output that sleeps, a compositor that
    /// throttles a surface), so the dock is never left half open.
    fn animate(&self, from_ms: f64) {
        self.place_orb();
        self.stop_animation();
        if self.inner.state.borrow().reduced_motion {
            self.place_tiles(None);
            return;
        }
        let total = {
            let mut state = self.inner.state.borrow_mut();
            state.burst_start = None;
            state.burst_from_ms = from_ms;
            motion::burst_total_ms(&state.slots, state.apex, state.settings.animation_speed)
        };
        self.inner.stage.add_css_class("dock-animating");
        let weak = self.weak();
        let id = self.inner.stage.add_tick_callback(move |_, clock| {
            Self::with(&weak, |dock| dock.burst_tick(clock.frame_time()));
            glib::ControlFlow::Continue
        });
        self.inner.state.borrow_mut().burst_tick = Some(id);
        let weak = self.weak();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a duration in milliseconds
        let left = Duration::from_millis((total - from_ms).max(0.0).round() as u64);
        let source = glib::timeout_add_local_once(left, move || {
            Self::with(&weak, |dock| {
                dock.inner.state.borrow_mut().finish = None;
                dock.stop_animation();
                dock.place_tiles(None);
            });
        });
        self.inner.state.borrow_mut().finish = Some(source);
    }

    fn burst_tick(&self, now: i64) {
        let elapsed = {
            let mut state = self.inner.state.borrow_mut();
            let start = *state.burst_start.get_or_insert(now);
            #[allow(clippy::cast_precision_loss)] // microseconds within an animation
            let elapsed = state.burst_from_ms + (now - start) as f64 / US_PER_MS;
            elapsed
        };
        self.place_tiles(Some(elapsed));
        if self.inner.state.borrow().sheet_tick.is_none() {
            self.sheet_frame();
        }
    }

    fn stop_animation(&self) {
        self.inner.stage.remove_css_class("dock-animating");
        let (tick, finish) = {
            let mut state = self.inner.state.borrow_mut();
            (state.burst_tick.take(), state.finish.take())
        };
        if let Some(tick) = tick {
            tick.remove();
        }
        if let Some(finish) = finish {
            finish.remove();
        }
    }

    fn activated(&self, app: Option<&App>) {
        let Some(app) = app else {
            self.open_sheet();
            return;
        };
        self.close(); // at once
        let compositor = &self.inner.env.compositor;
        // The windows as they are now (the most recently used first): the list kept for the badges may be a moment old
        let windows = compositor.windows().unwrap_or_else(|_| self.inner.state.borrow().windows.clone());
        let snapshot = (self.inner.env.apps)();
        let mine: Vec<Window> = windows
            .into_iter()
            .filter(|w| running::app_of(w, &snapshot.installed, &snapshot.by_window_class).id == app.id)
            .collect();
        let done = match running::click(&mine) {
            Click::Launch if app.filename.is_empty() => Ok(()), // an app without a desktop entry, closed meanwhile
            Click::Launch => {
                (self.inner.env.launch)(&app.filename);
                Ok(())
            }
            Click::Focus(window) => compositor.focus_window(&window),
            Click::Restore(window) => compositor.restore_window(&window),
        };
        if let Err(err) = done {
            glib::g_warning!("neodesk-shell", "could not bring {} forward: {err}", app.name);
        }
    }

    // All applications ---------------------------------------------------------------------------------------

    /// Open All applications if it is closed (or closing), close it otherwise; returns whether it is now open.
    #[must_use = "tells whether All applications is now open"]
    pub fn toggle_sheet(&self) -> bool {
        if self.sheet_open() {
            self.close_sheet();
            false
        } else {
            self.open_sheet();
            true
        }
    }

    /// Draw the orb only while it can be seen, as `sight` follows the outputs: not while the session is locked, its
    /// output is off, or a fullscreen window covers the resting dock there.
    pub fn follow_sight(&self, sight: neodesk_services::compositor::sight::Sight) {
        let weak = Rc::downgrade(&self.inner);
        sight.connect_changed(Rc::new(move || Self::with(&weak, Self::look_again)));
        self.inner.sight.replace(Some(sight));
        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_realize(move |window| {
            let Some(surface) = window.surface() else { return };
            let weak = weak.clone();
            surface.connect_enter_monitor(move |_, _| Self::with(&weak, Self::look_again));
        });
        if let Some(surface) = self.inner.window.surface() {
            let weak = Rc::downgrade(&self.inner);
            surface.connect_enter_monitor(move |_, _| Self::with(&weak, Self::look_again));
        }
        self.look_again();
    }

    /// Whether the orb can be seen now, and so drawn.
    fn look_again(&self) {
        let Some(sight) = self.inner.sight.borrow().clone() else { return };
        let output = self.output_name();
        let layer = {
            let state = self.inner.state.borrow();
            if state.is_open || state.full_screen { wake::DockLayer::Overlay } else { wake::DockLayer::Top }
        };
        let on = |test: &dyn Fn(&str) -> bool| output.as_deref().is_some_and(test);
        let seen =
            wake::orb_seen(sight.locked(), on(&|o| sight.powered_off(o)), on(&|o| sight.panels_covered(o)), layer);
        self.inner.orb.set_seen(seen);
    }

    /// The connector of the output the dock is on (None before it is shown).
    fn output_name(&self) -> Option<String> {
        let window = &self.inner.window;
        let surface = window.surface()?;
        let monitor = WidgetExt::display(window).monitor_at_surface(&surface)?;
        monitor.connector().map(|c| c.to_string())
    }

    /// The size of the output the dock is on (logical pixels), for the surface to cover it.
    fn output_size(&self) -> Option<(i32, i32)> {
        let window = &self.inner.window;
        let surface = window.surface()?;
        let monitor = WidgetExt::display(window).monitor_at_surface(&surface)?;
        let geometry = monitor.geometry();
        Some((geometry.width(), geometry.height()))
    }

    /// Cover the output (the sheet) or shrink back to the resting dock.
    ///
    /// The surface stays anchored to the bottom edge and changes only its size, which the client sets with the
    /// frame drawn at that size: the compositor never shows the old frame in the new place (changing the anchors
    /// instead showed the resting dock in the output's corner for a frame). The dock is drawn bottom-centred in
    /// whatever size the surface has, so nothing on screen moves.
    fn set_full_screen(&self, full: bool) {
        let window = &self.inner.window;
        if self.inner.state.borrow().full_screen == full {
            return;
        }
        self.inner.state.borrow_mut().full_screen = full;
        let (width, height) = Self::size(&self.inner.state.borrow());
        if full {
            self.inner.catcher.set_visible(false);
            let (out_w, out_h) = self.output_size().unwrap_or((width, height));
            layer::cover_others(window);
            layer::set_layer(window, Layer::Overlay);
            layer::set_keyboard(window, KeyboardMode::Exclusive);
            window.set_default_size(out_w.max(width), out_h.max(height));
        } else {
            layer::respect_others(window);
            window.set_default_size(width, height);
        }
        self.look_again();
        self.update_input_region();
    }

    /// Draw All applications once, off screen, so that its first opening is not the first time GTK and the GPU
    /// see it.
    ///
    /// Measured on the first opening after start without this: mapping the sheet took 7 ms (styles and the
    /// accessibility objects of every widget), its first layout 17 ms and its first frame 35 to 45 ms (the glyphs,
    /// the icons and the glass's shaders reaching the GPU), against 0.5, 2 and 5 ms on every later opening; the
    /// key-to-screen time was 85 to 130 ms and the transition dropped a frame. Here the sheet is mapped, laid out at
    /// its size and rendered to a texture with the dock's renderer (GTK shares the GPU's caches per display), then
    /// hidden again, all before the next frame: nothing shows, and the work is done while nobody waits. The first
    /// opening then takes 13 ms, as later ones do.
    #[must_use]
    pub fn rehearse_sheet(&self) -> Vec<Step> {
        let card = self.inner.sheet.card().clone().upcast::<gtk::Widget>();
        let parts = [card, self.inner.ghost.clone().upcast::<gtk::Widget>()];
        let node: Rc<RefCell<Option<gtk::gsk::RenderNode>>> = Rc::default();
        let put_away = |dock: &Self| {
            let state = dock.inner.state.borrow();
            !state.is_open && state.fold == Fold::None // not opened for real meanwhile
        };
        let mut steps: Vec<Step> = Vec::new();
        let (weak, drawn, laid_out) = (self.weak(), Rc::clone(&node), parts);
        steps.push(Box::new(move || {
            crate::ui::warmup::name("the dock: All applications laid out");
            Self::with(&weak, |dock| {
                if !put_away(dock) {
                    return;
                }
                let snapshot = gtk::Snapshot::new();
                for part in &laid_out {
                    part.set_visible(true);
                    part.set_child_visible(true);
                    let (_, natural) = part.preferred_size();
                    let (width, height) = (natural.width().max(1), natural.height().max(1));
                    part.allocate(width, height, -1, None);
                    dock.inner.stage.snapshot_child(part, &snapshot);
                }
                drawn.replace(snapshot.to_node());
                // Put away again at once (the drawing is kept): a dock opened before the drawings are done must not
                // show it. It stays visible to GTK but out of the layout and the drawing (child-visible off): its
                // styles are kept up to date while it is put away, so an opening does not restyle it in the frame
                // that shows it.
                let [card, ghost] = &laid_out;
                card.set_child_visible(false);
                ghost.set_visible(false);
            });
        }));
        // drawn a quarter at a time: all of it at once took 41 ms (crate::ui::warmup)
        for quarter in 0..QUARTERS {
            let (weak, drawn) = (self.weak(), Rc::clone(&node));
            steps.push(Box::new(move || {
                crate::ui::warmup::name(format!("the dock: All applications drawn, quarter {quarter}"));
                Self::with(&weak, |dock| {
                    let (Some(renderer), Some(node)) = (dock.inner.window.renderer(), drawn.borrow().clone()) else {
                        return;
                    };
                    if put_away(dock) {
                        let bounds = node.bounds();
                        let (width, height) = (bounds.width() / 2.0, bounds.height() / 2.0);
                        #[allow(clippy::cast_precision_loss)] // a quarter's column and row, 0 or 1
                        let (column, row) = ((quarter % 2) as f32, (quarter / 2) as f32);
                        let view = gtk::graphene::Rect::new(
                            bounds.x() + column * width,
                            bounds.y() + row * height,
                            width,
                            height,
                        );
                        crate::ui::rehearse::ahead(&renderer, &node, Some(&view));
                    }
                });
            }));
        }
        steps
    }

    /// Start (or turn round to) opening All applications.
    pub fn open_sheet(&self) {
        let reduced = self.inner.state.borrow().reduced_motion;
        let starting = self.inner.state.borrow().fold != Fold::Sheet;
        let turning_around = !starting && self.inner.state.borrow().sheet_target < 1.0;
        if starting {
            self.stop_gathering();
            if !self.inner.state.borrow().is_open {
                self.open(); // the arc bursts out while the sheet grows from it
                crate::trace::mark("all-apps: dock opened");
            }
            self.inner.sheet.prepare_to_open(reduced);
            crate::trace::mark("all-apps: app list and search ready");
            {
                let mut state = self.inner.state.borrow_mut();
                state.fold = Fold::Sheet;
                state.was_active = self.inner.window.is_active(); // opened from the open dock
                if let Some(source) = state.leave.take() {
                    source.remove();
                }
                state.pointer = None;
            }
            self.inner.sheet.set_showing(true);
            self.place_orb();
            crate::trace::mark("all-apps: orb placed");
        } else if turning_around {
            self.stop_flying();
            self.inner.sheet.prepare_to_open(reduced);
        }
        self.inner.state.borrow_mut().sheet_target = 1.0;
        self.set_full_screen(true);
        crate::trace::mark("all-apps: surface asked to cover the output");
        self.inner.scrim.set_visible(true);
        self.inner.sheet.card().set_child_visible(true);
        crate::trace::mark("all-apps: sheet shown");
        if reduced {
            self.inner.state.borrow_mut().sheet_p = 1.0;
            self.sheet_frame();
            self.sheet_settled();
        } else {
            self.inner.sheet.set_morphing(true);
            self.inner.stage.freeze_centre_measure(true);
            self.inner.ghost.set_visible(true);
            self.start_flying();
            crate::trace::mark("all-apps: glass and flying icons ready");
            self.sheet_frame();
            crate::trace::mark("all-apps: first transition frame placed");
            self.run_sheet();
        }
        self.inner.window.present();
        crate::trace::mark("all-apps: surface presented");
        self.inner.sheet.focus_search();
        crate::trace::mark("all-apps: search has the keyboard");
    }

    /// Start (or turn round to) closing All applications: the grid gathers back into the arc and the orb.
    pub fn close_sheet(&self) {
        if self.inner.state.borrow().fold != Fold::Sheet {
            return;
        }
        self.inner.state.borrow_mut().sheet_target = 0.0;
        if self.inner.state.borrow().reduced_motion {
            self.inner.state.borrow_mut().sheet_p = 0.0;
            self.sheet_settled();
            return;
        }
        self.inner.sheet.set_morphing(true);
        self.inner.stage.freeze_centre_measure(true);
        self.inner.ghost.set_visible(true);
        self.start_flying();
        self.sheet_frame();
        self.run_sheet();
    }

    /// Close All applications at once (an app was opened from it): the dock rests.
    pub fn dismiss_sheet(&self) {
        if self.inner.state.borrow().fold == Fold::None {
            return;
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.sheet_target = 0.0;
            state.sheet_p = 0.0;
            state.fold = Fold::Sheet;
        }
        self.end_sheet();
        self.close();
    }

    fn run_sheet(&self) {
        if self.inner.state.borrow().sheet_tick.is_some() {
            return;
        }
        self.inner.state.borrow_mut().sheet_frame_us = None;
        let weak = self.weak();
        let id = self.inner.window.add_tick_callback(move |_, clock| {
            let mut more = glib::ControlFlow::Break;
            Self::with(&weak, |dock| more = dock.sheet_tick(clock.frame_time()));
            more
        });
        self.inner.state.borrow_mut().sheet_tick = Some(id);
        self.arm_sheet_deadline();
    }

    /// Make sure the transition reaches its end on time even if frames stop arriving (an output that sleeps, a
    /// compositor that throttles the surface): when its time is up, the clock moves it on without a frame.
    fn arm_sheet_deadline(&self) {
        let left_ms = {
            let state = self.inner.state.borrow();
            (state.sheet_target - state.sheet_p).abs() * motion::sheet_ms(state.settings.animation_speed)
        };
        if let Some(old) = self.inner.state.borrow_mut().sheet_deadline.take() {
            old.remove();
        }
        let weak = self.weak();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // milliseconds of a transition
        let left = Duration::from_millis(left_ms.ceil() as u64);
        let source = glib::timeout_add_local_once(left, move || {
            Self::with(&weak, |dock| {
                dock.inner.state.borrow_mut().sheet_deadline = None;
                if dock.inner.state.borrow().sheet_tick.is_some()
                    && dock.sheet_tick(glib::monotonic_time()) == glib::ControlFlow::Continue
                {
                    dock.arm_sheet_deadline();
                }
            });
        });
        self.inner.state.borrow_mut().sheet_deadline = Some(source);
    }

    /// Whether the surface covers the output and the card has its place: the transition can move.
    fn sheet_ready(&self) -> bool {
        self.inner.stage.beyond_frame() && self.inner.sheet.card().width() > 0
    }

    fn sheet_tick(&self, now: i64) -> glib::ControlFlow {
        if !self.sheet_ready() {
            self.sheet_frame();
            return glib::ControlFlow::Continue; // the compositor has not given the surface the output yet
        }
        let done = {
            let mut state = self.inner.state.borrow_mut();
            let last = state.sheet_frame_us.replace(now);
            #[allow(clippy::cast_precision_loss)] // microseconds between frames
            let elapsed_ms = last.map_or(0.0, |last| (now - last) as f64 / US_PER_MS);
            state.sheet_p =
                motion::advance(state.sheet_p, state.sheet_target, elapsed_ms, state.settings.animation_speed);
            #[allow(clippy::float_cmp)] // advance() stops exactly on the target
            let arrived = state.sheet_p == state.sheet_target;
            arrived
        };
        self.sheet_frame();
        if done {
            let (tick, deadline) = {
                let mut state = self.inner.state.borrow_mut();
                (state.sheet_tick.take(), state.sheet_deadline.take())
            };
            if let Some(deadline) = deadline {
                deadline.remove();
            }
            drop(tick); // ending here: the frame clock drops it when this returns Break
            self.sheet_settled();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    /// The transition reached its end: the sheet shows, or it has gone and the arc gathers into the orb.
    fn sheet_settled(&self) {
        let (p, reduced) = {
            let state = self.inner.state.borrow();
            (state.sheet_p, state.reduced_motion)
        };
        if p >= 1.0 {
            self.stop_flying();
            self.inner.stage.freeze_centre_measure(false);
            self.inner.ghost.set_visible(false);
            self.inner.sheet.set_morphing(false);
            self.sheet_frame();
            return;
        }
        self.end_sheet();
        if reduced {
            self.close();
        } else {
            self.gather();
        }
    }

    fn end_sheet(&self) {
        let (tick, deadline) = {
            let mut state = self.inner.state.borrow_mut();
            (state.sheet_tick.take(), state.sheet_deadline.take())
        };
        if let Some(tick) = tick {
            tick.remove();
        }
        if let Some(deadline) = deadline {
            deadline.remove();
        }
        self.stop_flying();
        self.inner.stage.freeze_centre_measure(false);
        self.inner.ghost.set_visible(false);
        self.inner.scrim.set_visible(false);
        self.inner.sheet.card().set_child_visible(false);
        self.inner.sheet.set_morphing(false);
        self.inner.sheet.set_showing(false);
        for tile in self.inner.sheet.grid_tiles() {
            tile.set_opacity(1.0);
        }
        self.set_full_screen(false);
        self.inner.state.borrow_mut().fold = Fold::None;
        layer::set_keyboard(&self.inner.window, KeyboardMode::OnDemand);
        self.place_tiles(None);
    }

    /// The arc gathers into the orb (the burst run backwards), then the dock rests.
    fn gather(&self) {
        let total = {
            let mut state = self.inner.state.borrow_mut();
            state.fold = Fold::Gathering;
            motion::burst_total_ms(&state.slots, state.apex, state.settings.animation_speed)
        };
        self.place_orb();
        self.stop_animation();
        self.inner.stage.add_css_class("dock-animating");
        let weak = self.weak();
        let id = self.inner.stage.add_tick_callback(move |_, clock| {
            let mut more = glib::ControlFlow::Break;
            Self::with(&weak, |dock| {
                let elapsed = {
                    let mut state = dock.inner.state.borrow_mut();
                    let start = *state.burst_start.get_or_insert(clock.frame_time());
                    #[allow(clippy::cast_precision_loss)] // microseconds within an animation
                    let ms = (clock.frame_time() - start) as f64 / US_PER_MS;
                    ms
                };
                if elapsed >= total {
                    dock.inner.state.borrow_mut().burst_tick = None;
                    dock.finish_gathering();
                } else {
                    dock.place_tiles(Some(total - elapsed));
                    more = glib::ControlFlow::Continue;
                }
            });
            more
        });
        let weak = self.weak();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a duration in milliseconds
        let left = Duration::from_millis(total.ceil() as u64);
        // As the burst: the dock rests on time even if frames stop arriving.
        let finish = glib::timeout_add_local_once(left, move || {
            Self::with(&weak, |dock| {
                dock.inner.state.borrow_mut().finish = None;
                if dock.inner.state.borrow().fold == Fold::Gathering {
                    dock.finish_gathering();
                }
            });
        });
        let mut state = self.inner.state.borrow_mut();
        state.burst_start = None;
        state.burst_tick = Some(id);
        state.finish = Some(finish);
    }

    fn finish_gathering(&self) {
        self.inner.state.borrow_mut().fold = Fold::None;
        self.close();
    }

    fn stop_gathering(&self) {
        let gathering = self.inner.state.borrow().fold == Fold::Gathering;
        if gathering {
            self.stop_animation();
            self.inner.state.borrow_mut().fold = Fold::None;
            self.place_tiles(None);
            self.place_orb();
        }
    }

    /// One icon per pinned tile flies from the arc to the grid (the tile's glass stays behind and fades).
    fn start_flying(&self) {
        if !self.inner.state.borrow().flying.is_empty() {
            return;
        }
        let pinned: Vec<(usize, String, Option<gtk::gdk::Paintable>, Option<gio::Icon>)> = self
            .inner
            .state
            .borrow()
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.app.as_ref().map(|a| (i, a.id.clone(), t.image.paintable(), a.icon.clone())))
            .collect();
        let mut flying = Vec::with_capacity(pinned.len());
        for (index, app_id, paintable, icon) in pinned {
            let image = if let Some(paintable) = paintable {
                gtk::Image::from_paintable(Some(&paintable))
            } else {
                icon.as_ref().map_or_else(|| gtk::Image::from_icon_name(glass::FALLBACK_ICON), gtk::Image::from_gicon)
            };
            image.set_pixel_size(glass::TILE_ICON_PX);
            image.set_can_target(false);
            self.inner.stage.put(&image, Place::Transform(gtk::gsk::Transform::new()));
            flying.push(FlyingIcon { index, app_id, image, target: None, grid_tile: None });
        }
        let mut state = self.inner.state.borrow_mut();
        state.flying = flying;
        state.flying_resolved = false;
    }

    fn stop_flying(&self) {
        let items = {
            let mut state = self.inner.state.borrow_mut();
            state.flying_resolved = false;
            std::mem::take(&mut state.flying)
        };
        for item in items {
            if let Some(tile) = item.grid_tile {
                tile.set_opacity(1.0);
            }
            self.inner.stage.remove(&item.image);
        }
    }

    /// Resolve every flying icon's target rectangle in the grid once the sheet has been laid out.
    fn resolve_flying(&self) {
        let surface = &self.inner.stage;
        let items: Vec<(usize, String)> = {
            let state = self.inner.state.borrow();
            if state.flying_resolved || state.flying.is_empty() {
                return;
            }
            state.flying.iter().enumerate().map(|(pos, f)| (pos, f.app_id.clone())).collect()
        };
        let resolved: Vec<_> = items
            .into_iter()
            .map(|(pos, app_id)| {
                let found = self.inner.sheet.grid_tile(&app_id).and_then(|(tile, icon, in_view)| {
                    let bounds = icon.compute_bounds(surface)?;
                    Some(((self.in_frame(&bounds), in_view), tile))
                });
                match found {
                    Some((target, tile)) => {
                        tile.set_opacity(0.0);
                        (pos, Some(target), Some(tile))
                    }
                    None => (pos, None, None),
                }
            })
            .collect();
        let mut state = self.inner.state.borrow_mut();
        for (pos, target, grid_tile) in resolved {
            if let Some(item) = state.flying.get_mut(pos) {
                item.target = target;
                item.grid_tile = grid_tile;
            }
        }
        state.flying_resolved = true;
    }

    /// Draw the transition at its current progress.
    fn sheet_frame(&self) {
        let inner = &self.inner;
        let (fold, p) = {
            let state = inner.state.borrow();
            (state.fold, state.sheet_p)
        };
        if fold != Fold::Sheet {
            return;
        }
        let surface = &inner.stage;
        let card = inner.sheet.card();
        inner.scrim.set_opacity(motion::ease_in_out(p));
        card.set_opacity(motion::content_opacity(p));
        let card_rect = card.compute_bounds(surface).map(|b| self.in_frame(&b));
        if card_rect.is_some() && self.sheet_ready() {
            self.resolve_flying();
        }
        let (dock_tiles, frames, grown, slots, apex, centre, radius_to, scale, prev_radius) = {
            let state = inner.state.borrow();
            let pairs: Vec<gtk::Button> = state.tiles.iter().map(|t| t.button.clone()).collect();
            (
                pairs,
                state.frames.clone(),
                state.grown.clone(),
                state.slots.clone(),
                state.apex,
                Self::orb_centre_at(&state, 1.0),
                state.sheet_radius,
                tile_scale(state.settings.tile_size),
                state.ghost_radius,
            )
        };
        let tile_rect = |i: usize| -> Rect {
            let (frame, slot) = (frames.get(i).copied().unwrap_or(FOLDED), slots[i]);
            let size = slot.size * frame.scale * grown.get(i).copied().unwrap_or(1.0);
            let (x, y) = (centre.0 + frame.dx, centre.1 + frame.dy);
            Rect { x: x - size / 2.0, y: y - size / 2.0, width: size, height: size }
        };
        for (i, button) in dock_tiles.iter().enumerate() {
            let opacity = frames.get(i).map_or(0.0, |f| f.opacity) * motion::glass_opacity(p);
            button.set_opacity(opacity);
            button.set_visible(opacity > 0.0);
            button.set_can_target(false);
        }
        // The growing glass, from the apps tile to the sheet.
        if let Some(card_rect) = card_rect.filter(|_| apex < slots.len()) {
            let rect = motion::sheet_rect(tile_rect(apex), card_rect, p);
            surface.place(&inner.ghost, Place::Rect(rect.x, rect.y, rect.width, rect.height));
            let now = motion::sheet_radius(tile_radius(scale), radius_to, p);
            if prev_radius != Some(now) {
                if let Some(old) = prev_radius {
                    inner.ghost.remove_css_class(&format!("dock-r{old}"));
                }
                inner.ghost.add_css_class(&format!("dock-r{now}"));
                inner.state.borrow_mut().ghost_radius = Some(now);
            }
        }
        // The pinned apps: their icons fly from the arc to the grid; their grid tiles show once they land.
        let flying: Vec<FlyingIcon> = inner.state.borrow().flying.clone();
        for item in &flying {
            let from = {
                let rect = tile_rect(item.index);
                let grow =
                    frames.get(item.index).map_or(0.0, |f| f.scale) * grown.get(item.index).copied().unwrap_or(1.0);
                let icon = (slots[item.index].size * ICON_FRACTION).round() * grow;
                let (cx, cy) = rect.centre();
                Rect { x: cx - icon / 2.0, y: cy - icon / 2.0, width: icon, height: icon }
            };
            let (to, fade) = match item.target {
                Some((rect, true)) => (rect, 1.0),
                Some((rect, false)) => (rect, 1.0 - motion::ramp(p, 0.0, 0.5)),
                None => (from, 1.0 - motion::ramp(p, 0.0, 0.5)),
            };
            let now = motion::glide(from, to, p);
            let (cx, cy) = now.centre();
            let half = f64::from(glass::TILE_ICON_PX) / 2.0;
            let scale = now.width / f64::from(glass::TILE_ICON_PX);
            surface.place(&item.image, Place::Transform(placed(cx, cy, scale, half)));
            let shown = frames.get(item.index).map_or(0.0, |f| f.opacity) * fade;
            item.image.set_opacity(shown);
            item.image.set_visible(shown > 0.0 && p > 0.0 && p < 1.0);
        }
    }

    fn sheet_clicked(&self, gesture: &gtk::GestureClick, x: f64, y: f64) {
        if !self.sheet_open() {
            return;
        }
        #[allow(clippy::cast_possible_truncation)] // pointer positions in logical pixels
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let card = self.inner.sheet.card();
        let inside = card.compute_bounds(&self.inner.window).is_some_and(|bounds| bounds.contains_point(&point));
        if !inside {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            self.close_sheet();
        }
    }

    fn focus_changed(&self) {
        if !self.is_open() && !self.sheet_open() {
            return;
        }
        let window = &self.inner.window;
        if window.is_active() {
            self.inner.state.borrow_mut().was_active = true;
            // Redraw the focused widget when the window becomes active so non-blinking carets render immediately.
            if let Some(focused) = GtkWindowExt::focus(window) {
                focused.queue_draw();
            }
        } else if self.inner.state.borrow().was_active {
            // Focus went elsewhere: close, once the events that came with the loss are handled (a compositor that
            // re-focuses the surface sends the leave and the enter together; see ui::overlay).
            let weak = self.weak();
            glib::idle_add_local_once(move || Self::with(&weak, Self::focus_lost));
        }
    }

    fn focus_lost(&self) {
        let window = &self.inner.window;
        if window.is_active() || !self.inner.state.borrow().was_active || overlay::popover_open(window) {
            return; // it came back; one of our own menus taking the keyboard does not count
        }
        if self.sheet_open() {
            self.close_sheet();
        } else if self.is_open() {
            self.close();
        }
    }

    // Input --------------------------------------------------------------------------------------------------

    /// Re-place the open tiles if the pointer changed how much they grow (during the burst, its frames do).
    fn regrow(&self) {
        let changed = {
            let state = self.inner.state.borrow();
            state.is_open
                && state.fold == Fold::None
                && state.burst_tick.is_none()
                && Self::tile_scales(&state) != state.grown
        };
        if changed {
            self.place_tiles(None);
        }
    }

    /// Coalesce high-frequency pointer motion events to at most one tile magnification update per frame.
    fn schedule_regrow(&self) {
        if !self.inner.window.is_mapped() {
            self.regrow();
            return;
        }
        {
            let mut state = self.inner.state.borrow_mut();
            if !state.is_open || state.fold != Fold::None || state.burst_tick.is_some() || state.regrow_pending {
                return;
            }
            state.regrow_pending = true;
        }
        let weak = self.weak();
        self.inner.window.add_tick_callback(move |_, _| {
            Self::with(&weak, |dock| {
                dock.inner.state.borrow_mut().regrow_pending = false;
                dock.regrow();
            });
            glib::ControlFlow::Break
        });
    }

    fn distance(state: &State) -> Option<f64> {
        let pointer = state.pointer.filter(|_| state.settings.wake_on_approach && state.fold == Fold::None)?;
        let (cx, cy) = Self::orb_centre_at(state, wake::REST_SCALE); // from the resting orb, the one approached
        Some((pointer.0 - cx).hypot(pointer.1 - cy))
    }

    fn moved(&self, x: f64, y: f64) {
        if self.inner.state.borrow().fold != Fold::None {
            return; // All applications covers the dock: the orb rests
        }
        let (ox, oy) = self.inner.stage.origin();
        self.inner.state.borrow_mut().pointer = Some((x - ox, y - oy));
        self.place_orb();
        self.schedule_regrow();
    }

    fn entered(&self, x: f64, y: f64) {
        if let Some(source) = self.inner.state.borrow_mut().leave.take() {
            source.remove();
        }
        self.moved(x, y);
    }

    fn left(&self) {
        if overlay::popover_open(&self.inner.window) {
            return; // a tile's right-click menu is open: keep the dock open while choosing from it
        }
        self.inner.state.borrow_mut().pointer = None;
        self.place_orb();
        self.regrow();
        let waiting = {
            let state = self.inner.state.borrow();
            state.is_open && state.fold == Fold::None && state.leave.is_none()
        };
        if waiting {
            let weak = self.weak();
            let source = glib::timeout_add_local_once(LEAVE_CLOSE, move || {
                Self::with(&weak, |dock| {
                    let away = {
                        let mut state = dock.inner.state.borrow_mut();
                        state.leave = None;
                        state.pointer.is_none()
                            && state.fold == Fold::None
                            && !overlay::popover_open(&dock.inner.window)
                    };
                    if away {
                        dock.close();
                    }
                });
            });
            self.inner.state.borrow_mut().leave = Some(source);
        }
    }

    fn key_pressed(&self, keyval: gtk::gdk::Key) -> bool {
        if keyval == gtk::gdk::Key::Escape && overlay::popover_open(&self.inner.window) {
            return false; // let the open context menu dismiss itself first
        }
        if self.inner.state.borrow().fold == Fold::Sheet {
            if keyval == gtk::gdk::Key::Escape {
                self.close_sheet();
                return true;
            }
            return false;
        }
        let open = self.is_open();
        if keyval == gtk::gdk::Key::Escape && open {
            self.close();
            return true;
        }
        if open && (keyval == gtk::gdk::Key::Left || keyval == gtk::gdk::Key::Right) {
            let buttons: Vec<gtk::Button> = self.inner.state.borrow().tiles.iter().map(|t| t.button.clone()).collect();
            let apex = self.inner.state.borrow().apex;
            let focused = buttons.iter().position(gtk::Button::has_focus).unwrap_or(apex);
            let next = if keyval == gtk::gdk::Key::Left { focused.saturating_sub(1) } else { focused + 1 };
            if let Some(button) = buttons.get(next.min(buttons.len().saturating_sub(1))) {
                self.inner.window.set_focus_visible(true); // opened with the mouse, used with the keys
                button.grab_focus();
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tile_size_scales_the_corners_rim_and_glow_and_the_default_is_as_before() {
        let default = css(56);
        assert!(default.contains(".dock-tile { border-radius: 16px; border-width: 1px;"), "{default}");
        assert!(default.contains("box-shadow: 0 0 4px var(--neodesk-accent)"), "{default}");
        assert!(default.contains(".dock-tile:focus-visible { outline: 2px solid"), "the keys' place shows: {default}");
        let large = css(72); // 72 / 56 of each
        assert!(large.contains(".dock-tile { border-radius: 20.57px; border-width: 1.29px;"), "{large}");
        assert!(large.contains("box-shadow: 0 0 5.14px var(--neodesk-accent)"), "{large}");
        let small = css(40);
        assert!(small.contains(".dock-tile { border-radius: 11.43px; border-width: 0.71px;"), "{small}");
        let radii = [40, 56, 72].map(|size| tile_radius(tile_scale(size)));
        assert_eq!(radii, [11, 16, 21], "the growing sheet starts from the tile's corners");
        assert!(radii.iter().all(|r| SHEET_RADII.contains(r)), "and has a style for each");
    }
}
